//! One test per CDS construct (ported from Code Designer NDS's
//! TestCdsCompiler): what it compiles to, checked against the assembler's
//! own encoding of the expected instructions at each address.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use nds_arm::Model;
use nds_arm::asm::{Context, assemble_arm, assemble_thumb};
use nds_cds::{AssertOp, Compiled, Options, Severity, Sidecar, compile, compile_with};

fn diagnostics(r: &Compiled) -> String {
    r.diagnostics.iter().map(|d| format!("{d:?}")).collect::<Vec<_>>().join("\n")
}

fn ok(source: &str) -> Compiled {
    let r = compile(source, &Options::default());
    assert!(!r.has_errors(), "{}", diagnostics(&r));
    r
}

fn image(r: &Compiled) -> BTreeMap<u32, u8> {
    let mut bytes = BTreeMap::new();
    for w in &r.words {
        for i in 0..w.size {
            bytes.insert(w.address + i, (w.value >> (i * 8)) as u8);
        }
    }
    bytes
}

/// Checks that the code from `start` is `expected`, instruction by
/// instruction.
fn expect(r: &Compiled, start: u32, thumb: bool, expected: &[&str]) {
    let bytes = image(r);
    let mut address = start;
    for text in expected {
        let mut ctx = Context::new(r.cpu);
        let want = if thumb {
            assemble_thumb(text, address, &mut ctx)
        } else {
            assemble_arm(text, address, &mut ctx)
        }
        .unwrap_or_else(|e| panic!("{text}: {}", e.0));
        let got: Vec<u8> = (0..want.len() as u32)
            .map(|i| bytes.get(&(address + i)).copied().unwrap_or(0xEE))
            .collect();
        assert_eq!(got, want, "{text} at 0x{address:08X}");
        address += want.len() as u32;
    }
}

#[test]
fn instructions_become_action_replay_writes() {
    let r = ok(
        "address $02100000\nmov r0, #1        // comment\nadd r0, r0, r1    ; also a comment\nbx lr             @ gas style",
    );
    assert_eq!(r.code_text(), "02100000 E3A00001\n02100004 E0800001\n02100008 E12FFF1E\n");
    assert_eq!(r.codes[1].line, 3);
    assert_eq!(r.cpu, Model::Arm9);
}

#[test]
fn thumb_halfwords_are_packed_into_words() {
    let r = ok("address $02100000\nthumb\nmovs r0, #1\nadds r0, #2\nbx lr");
    assert_eq!(
        r.code_text(),
        "02100000 30022001\n12100004 00004770\n",
        "a lone halfword is a 16-bit write"
    );
    expect(&r, 0x0210_0000, true, &["movs r0, #1", "adds r0, #2", "bx lr"]);
}

#[test]
fn labels_resolve_forward_and_backward() {
    let r = ok(
        "address $02100000\nstart:\n    subs r0, r0, #1\n    bne :start\n    b :done\n    nop\ndone: bx lr",
    );
    expect(
        &r,
        0x0210_0000,
        false,
        &["subs r0, r0, #1", "bne 0x02100000", "b 0x02100010", "mov r0, r0", "bx lr"],
    );
    assert_eq!(r.labels["done"], 0x0210_0010);
}

#[test]
fn external_labels_can_be_called() {
    let labels = HashMap::from([("GameUpdate".to_owned(), 0x0200_4000)]);
    let r = compile("address $02100000\nbl :GameUpdate", &Options { labels, ..Options::default() });
    assert!(!r.has_errors(), "{}", diagnostics(&r));
    expect(&r, 0x0210_0000, false, &["bl 0x02004000"]);
}

#[test]
fn data_directives() {
    let r = ok(
        "address $02100000\nhexcode $DEADBEEF, 12345678\nhalfcode 0xABCD\nbytecode 1, 2\nstring \"Hi\\n\"",
    );
    assert_eq!(
        r.code_text(),
        "02100000 DEADBEEF\n02100004 12345678\n02100008 0201ABCD\n0210000C 000A6948\n"
    );
}

#[test]
fn literal_pools_hold_large_values() {
    let r = ok(
        "address $02100000\nldr r0, =0x12345678\nsetreg r1, $04000130\nla r2, :data\nbx lr\ndata:\nhexcode 1",
    );
    expect(
        &r,
        0x0210_0000,
        false,
        &[
            "ldr r0, [0x02100018]",
            "mov r1, #0x130",
            "orr r1, r1, #0x4000000",
            "ldr r2, [0x0210001C]",
        ],
    );
    let bytes = image(&r);
    let word = |a: u32| u32::from_le_bytes([0, 1, 2, 3].map(|i| bytes[&(a + i)]));
    assert_eq!(word(0x0210_0018), 0x1234_5678, "pool at the end of the block");
    assert_eq!(word(0x0210_001C), 0x0210_0014, "label address in the pool");
}

#[test]
fn setreg_picks_the_smallest_form() {
    let arm =
        ok("address $02100000\nsetreg r0, 5\nsetreg r1, $FFFFFFFF\nsetreg r2, $12345678\npool");
    expect(&arm, 0x0210_0000, false, &["mov r0, #5", "mvn r1, #0", "ldr r2, [0x0210000C]"]);
    let thumb = ok("address $02100000\nthumb\nsetreg r0, 200\nsetreg r1, 300\npool");
    expect(&thumb, 0x0210_0000, true, &["movs r0, #0xC8", "ldr r1, [0x02100004]"]);
}

#[test]
fn memory_shorthands() {
    let r = ok(
        "address $02100000\nload.w r0, mem[8] r1\nstore.h r2, mem[0x10] r3\nmem[4] r0 += 1\nmem.b[0] r1 = 7",
    );
    expect(
        &r,
        0x0210_0000,
        false,
        &[
            "ldr r0, [r1, #8]",
            "strh r2, [r3, #0x10]",
            "ldr r12, [r0, #4]",
            "add r12, r12, #1",
            "str r12, [r0, #4]",
            "mov r12, #7",
            "strb r12, [r1]",
        ],
    );
    assert!(
        r.diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("CDS0003") && d.message.contains("r12")),
        "scratch register warning"
    );
}

#[test]
fn pointer_chains_skip_null_pointers() {
    let r = ok("address $02100000\npointer $02200000 + $10 + 4 = 99");
    expect(&r, 0x0210_0000, false, &["mov r12, #0x2200000", "ldr r12, [r12]", "cmp r12, #0"]);
    let bytes = image(&r);
    let words: Vec<u32> = (0..bytes.len() as u32 / 4)
        .map(|i| u32::from_le_bytes([0, 1, 2, 3].map(|b| bytes[&(0x0210_0000 + i * 4 + b)])))
        .collect();
    assert_eq!(words[3] >> 24, 0x0A, "beq");
    let ldr = assemble_arm("ldr r12, [r12, #0x10]", 0, &mut Context::new(Model::Arm9)).unwrap();
    assert_eq!(words[4].to_le_bytes().to_vec(), ldr);
    let str = assemble_arm("str r11, [r12, #4]", 0, &mut Context::new(Model::Arm9)).unwrap();
    assert!(words.iter().any(|w| w.to_le_bytes().to_vec() == str));
}

#[test]
fn run_time_if_else_and_loops() {
    let r = ok("address $02100000
if r0 == 5
    mov r1, #1
else
    mov r1, #2
endif
while r2 <u 10
    add r2, r2, #1
endwhile
repeat 3
    nop
endrepeat");
    expect(
        &r,
        0x0210_0000,
        false,
        &[
            "cmp r0, #5",
            "bne 0x02100010",
            "mov r1, #1",
            "b 0x02100014",
            "mov r1, #2",
            "cmp r2, #0xA",
            "bcs 0x02100024",
            "add r2, r2, #1",
            "b 0x02100014",
            "mov r12, #3",
            "mov r0, r0",
            "subs r12, r12, #1",
            "bne 0x02100028",
        ],
    );
}

#[test]
fn thumb_conditions_reach_far_with_a_hop() {
    let r = ok("address $02100000\nthumb\nif r0 != 0\nnop\nendif");
    expect(&r, 0x0210_0000, true, &["cmp r0, #0", "bne 0x02100006", "b 0x02100008", "nop"]);
}

#[test]
fn functions_save_what_they_use_and_calls_set_arguments() {
    let r = ok("address $02100000
add3(r5, 2, 3)
b :end
function add3(a, b, c) {
    add r4, a, b
    add r0, r4, c
    return
}
end:");
    expect(
        &r,
        0x0210_0000,
        false,
        &[
            "mov r0, r5",
            "mov r1, #2",
            "mov r2, #3",
            "bl 0x02100014",
            "b 0x02100028",
            "push {r4, lr}",
            "add r4, r0, r1",
            "add r0, r4, r2",
            "b 0x02100024",
            "pop {r4, pc}",
        ],
    );
    assert_eq!(r.labels["add3"], 0x0210_0014);
}

#[test]
fn calls_between_arm_and_thumb_use_blx() {
    let r = ok("extern function draw(x) at $02005001\naddress $02100000\ndraw(1)");
    expect(&r, 0x0210_0000, false, &["mov r0, #1", "blx 0x02005000"]);
    let arm7 =
        ok("cpu arm7\nextern function draw(x) at $02005000 thumb\naddress $02380000\ndraw(r0)");
    assert_eq!(arm7.cpu, Model::Arm7);
    expect(&arm7, 0x0238_0004, false, &["mov lr, pc", "bx r12"]);
}

#[test]
fn preprocessor_const_macro_include_scope() {
    let read = |p: &Path| {
        (p.to_string_lossy().replace('\\', "/") == "/virtual/lib/util.cds")
            .then(|| "const SHIFT = 2\nmacro twice(reg)\n  add reg, reg, reg\nendmacro".to_owned())
    };
    let source = "include \"lib/util.cds\"
include \"lib/util.cds\"
const BASE = $02100000
alias counter = r3
address BASE
twice(counter)
mov r0, counter, lsl #SHIFT
scope Loop {
  top:
    b :top
}
b :Loop.top";
    let options = Options { base_dir: Some("/virtual".into()), ..Options::default() };
    let r = compile_with(source, &options, &read);
    assert!(!r.has_errors(), "{}", diagnostics(&r));
    expect(
        &r,
        0x0210_0000,
        false,
        &["add r3, r3, r3", "mov r0, r3, lsl #2", "b 0x02100008", "b 0x02100008"],
    );
    assert!(r.labels.contains_key("Loop.top"));
}

#[test]
fn compile_time_if() {
    let r = ok(
        "const DEBUG = 1\naddress $02100000\nif DEBUG\nmov r0, #1\nelse\nmov r0, #2\nendif\nif RELEASE\nmov r0, #3\nendif",
    );
    assert_eq!(r.code_text(), "02100000 E3A00001\n");
}

#[test]
fn cheats_and_sidecars() {
    let r = ok("freeze $02200000 = 3E7
freeze byte $02200010 = 63
cond mem[$02200020] == 1
    freeze half $02200030 = FFFF
endcond
timer 64
    freeze $02200040 = 1
endtimer
address $02100000
breakpoint
watchpoint rw $02200000 2
assert mem[$02100000] != 0
log \"patched\"
nop");
    assert_eq!(
        r.code_text(),
        "02100000 E1A00000\n\
         02200000 000003E7\n22200010 00000063\n\
         52200020 00000001\n12200030 0000FFFF\nD2000000 00000000\n\
         C5000000 0000003F\n02200040 00000001\nD2000000 00000000\n"
    );
    assert_eq!(
        r.sidecars,
        [
            Sidecar::Breakpoint { address: 0x0210_0000, line: 10 },
            Sidecar::Watchpoint {
                address: 0x0220_0000,
                size: 2,
                access: nds_cds::Access::ReadWrite,
                line: 11
            },
            Sidecar::Assert { address: 0x0210_0000, op: AssertOp::NotEqual, value: 0, line: 12 },
            Sidecar::Log { message: "patched".into(), line: 13 },
        ]
    );
    let json = r.to_json();
    assert_eq!(json["cpu"], "arm9");
    assert_eq!(json["sidecars"][2]["op"], "!=");
    assert_eq!(json["words"][0]["size"], 4);
}

#[test]
fn errors_have_stable_codes_and_lines() {
    for (source, code) in [
        ("address $02100000\nfoo r0", "CDS0002"),
        ("mov r0, r0", "CDS0016"),
        ("address $021000000", "CDS0014"),
        ("address $02100002\nnop", "CDS0015"),
        ("address $02100000\nb :nowhere", "CDS0022"),
        ("address $02100000\nx:\nx:", "CDS0021"),
        ("address $02100000\nthumb\nbeq $02200000", "CDS0019"),
        ("include \"missing.cds\"", "CDS0030"),
        ("address $02100000\nif r0 == 1\nnop", "CDS0031"),
        ("cpu arm7\naddress $02380000\nclz r0, r1", "CDS0033"),
        ("timer 3\nendtimer", "CDS0040"),
        ("macro m(a)\nnop\nendmacro\naddress $02100000\nm(1, 2)", "CDS0032"),
        ("freeze $12000000 = 1", "CDS0040"),
    ] {
        let r = compile(source, &Options::default());
        let d = r.diagnostics.iter().find(|d| d.code.as_deref() == Some(code));
        let d = d.unwrap_or_else(|| panic!("expected {code} for {source:?}: {}", diagnostics(&r)));
        assert!(d.line >= 1 && d.column >= 1);
    }
}

#[test]
fn an_error_does_not_stop_the_rest_of_the_file() {
    let r = compile(
        "address $02100000\nbogus\nmov r0, #1\nmov r1, #0x12345678\nmov r2, #2",
        &Options::default(),
    );
    let errors: Vec<usize> =
        r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.line).collect();
    assert_eq!(errors, [2, 4], "{}", diagnostics(&r));
    assert_eq!(
        r.code_text(),
        "02100004 E3A00001\n0210000C E3A02002\n",
        "failed lines keep their size and emit nothing"
    );
}

#[test]
fn errors_in_includes_name_the_file() {
    let read = |p: &Path| p.to_string_lossy().ends_with("bad.cds").then(|| "nop\nbogus".to_owned());
    let options = Options { base_dir: Some("/virtual".into()), ..Options::default() };
    let r = compile_with("address $02100000\ninclude \"bad.cds\"", &options, &read);
    let d = r.diagnostics.iter().find(|d| d.severity == Severity::Error).expect("an error");
    assert_eq!(d.line, 2);
    assert!(d.message.contains("bad.cds(2): "), "{}", d.message);
}

#[test]
fn stdlib_files_compile() {
    for file in nds_cds::stdlib::names() {
        let r = compile(&format!("address $02380000\ninclude \"{file}\""), &Options::default());
        assert!(!r.has_errors(), "{file}: {}", diagnostics(&r));
        assert!(!r.codes.is_empty(), "{file}");
        let r =
            compile(&format!("address $02380000\ninclude \"StdLib/{file}\""), &Options::default());
        assert!(!r.has_errors(), "StdLib/{file}: {}", diagnostics(&r));
    }
}
