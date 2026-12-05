//! The assemblers against llvm-mc (`-triple=armv5te` / `thumbv5te`
//! `-show-encoding`): the table Px86's assembler tests use, plus labels,
//! literal pools, ranges, errors and the ARMv4T limits.

use nds_arm::Model;
use nds_arm::asm::{Context, assemble_arm, assemble_thumb};

const ARM: &[(&str, &str)] = &[
    ("add r0, r1, r2", "020081E0"),
    ("adds r0, r1, #255", "FF0091E2"),
    ("addeq r0, r1, #0x3FC00", "FF0B8102"),
    ("sub r3, r4, r5, lsl #3", "853144E0"),
    ("rsb r0, r0, #0", "000060E2"),
    ("subs r1, r1, r2, lsr r3", "321351E0"),
    ("and r0, r1, #0xFF000000", "FF0401E2"),
    ("orr r2, r2, r3, ror #8", "632482E1"),
    ("eor r0, r0, r0, asr #32", "400020E0"),
    ("bic r0, r0, #0xF", "0F00C0E3"),
    ("mov r0, #0x400", "010BA0E3"),
    ("mvn r0, #0", "0000E0E3"),
    ("mov r0, #0xFFFFFFFF", "0000E0E3"),
    ("mov r0, r1, rrx", "6100A0E1"),
    ("movs pc, lr", "0EF0B0E1"),
    ("cmp r0, #1", "010050E3"),
    ("cmn r0, #1", "010070E3"),
    ("cmp r0, #-1", "010070E3"),
    ("tst r1, #0x80000000", "020111E3"),
    ("teq r2, r3", "030032E1"),
    ("add r0, r0, #-4", "040040E2"),
    ("sub r0, r0, #-4", "040080E2"),
    ("and r0, r0, #0xFFFFFF00", "FF00C0E3"),
    ("lsl r0, r1, #2", "0101A0E1"),
    ("lsr r0, r1, r2", "3102A0E1"),
    ("asr r0, r1, #31", "C10FA0E1"),
    ("ror r0, r0, #4", "6002A0E1"),
    ("mul r0, r1, r2", "910200E0"),
    ("mla r0, r1, r2, r3", "913220E0"),
    ("muls r0, r1, r2", "910210E0"),
    ("umull r0, r1, r2, r3", "920381E0"),
    ("smlal r0, r1, r2, r3", "9203E1E0"),
    ("smullne r4, r5, r6, r7", "9647C510"),
    ("smlabb r0, r1, r2, r3", "813200E1"),
    ("smlatb r0, r1, r2, r3", "A13200E1"),
    ("smulbt r0, r1, r2", "C10260E1"),
    ("smultt r0, r1, r2", "E10260E1"),
    ("smlawb r0, r1, r2, r3", "813220E1"),
    ("smulwt r0, r1, r2", "E10220E1"),
    ("smlalbb r0, r1, r2, r3", "820341E1"),
    ("qadd r0, r1, r2", "510002E1"),
    ("qdsub r0, r1, r2", "510062E1"),
    ("clz r0, r1", "110F6FE1"),
    ("ldr r0, [r1]", "000091E5"),
    ("ldr r0, [r1, #4]", "040091E5"),
    ("ldr r0, [r1, #-4]!", "040031E5"),
    ("ldr r0, [r1], #4", "040091E4"),
    ("ldr r0, [r1, r2]", "020091E7"),
    ("ldr r0, [r1, -r2, lsl #2]", "020111E7"),
    ("ldr r0, [r1], r2, asr #1", "C20091E6"),
    ("ldrb r0, [r1, #0xFFF]", "FF0FD1E5"),
    ("strb r0, [r1, #-1]", "010041E5"),
    ("str r0, [sp, #-4]!", "04002DE5"),
    ("ldrt r0, [r1], #4", "0400B1E4"),
    ("strbt r0, [r1]", "0000E1E4"),
    ("ldrh r0, [r1, #2]", "B200D1E1"),
    ("ldrsh r0, [r1, #-2]", "F20051E1"),
    ("ldrsb r0, [r1, r2]", "D20091E1"),
    ("strh r0, [r1], #-8", "B80041E0"),
    ("ldrd r0, r1, [r2, #8]", "D800C2E1"),
    ("strd r2, r3, [sp, #-16]!", "F0216DE1"),
    ("ldrh r0, [r1, -r2]!", "B20031E1"),
    ("ldmia r0!, {r1, r2, r3}", "0E00B0E8"),
    ("ldmfd sp!, {r4-r11, pc}", "F08FBDE8"),
    ("stmdb sp!, {r4, lr}", "10402DE9"),
    ("stmia r0, {r0, r1}", "030080E8"),
    ("ldmib r0, {r1}", "020090E9"),
    ("stmda r1, {r2}", "040001E8"),
    ("push {r4, r5, lr}", "30402DE9"),
    ("pop {r4, r5, pc}", "3080BDE8"),
    ("ldm r0, {r1}^", "0200D0E8"),
    ("swp r0, r1, [r2]", "910002E1"),
    ("swpb r0, r1, [r2]", "910042E1"),
    ("mrs r0, cpsr", "00000FE1"),
    ("mrs r0, spsr", "00004FE1"),
    ("msr cpsr_fc, r0", "00F029E1"),
    ("msr cpsr_f, #0xF0000000", "0FF228E3"),
    ("msr spsr_fsxc, r1", "01F06FE1"),
    ("msr cpsr_c, #0x1F", "1FF021E3"),
    ("mrc p15, 0, r0, c1, c0, 0", "100F11EE"),
    ("mcr p15, 0, r0, c7, c10, 4", "9A0F07EE"),
    ("mcr p15, 0, r0, c9, c1, 0", "110F09EE"),
    ("cdp p14, 1, c2, c3, c4, 5", "A42E13EE"),
    ("bx lr", "1EFF2FE1"),
    ("blx r3", "33FF2FE1"),
    ("bxeq r0", "10FF2F01"),
    ("swi 0x123456", "563412EF"),
    ("svc 5", "050000EF"),
    ("bkpt #0x1234", "742321E1"),
    ("nop", "0000A0E1"),
    ("pld [r0, #32]", "20F0D0F5"),
];

const THUMB: &[(&str, &str)] = &[
    ("lsls r0, r1, #2", "8800"),
    ("lsrs r2, r3, #32", "1A08"),
    ("asrs r4, r5, #1", "6C10"),
    ("adds r0, r1, r2", "8818"),
    ("subs r0, r1, #7", "C81F"),
    ("adds r0, #200", "C830"),
    ("movs r7, #255", "FF27"),
    ("cmp r3, #0", "002B"),
    ("subs r1, #1", "0139"),
    ("ands r0, r1", "0840"),
    ("eors r2, r3", "5A40"),
    ("lsls r0, r1", "8840"),
    ("lsrs r0, r1", "C840"),
    ("asrs r0, r1", "0841"),
    ("adcs r0, r1", "4841"),
    ("sbcs r0, r1", "8841"),
    ("rors r0, r1", "C841"),
    ("tst r0, r1", "0842"),
    ("negs r0, r1", "4842"),
    ("cmp r0, r1", "8842"),
    ("cmn r0, r1", "C842"),
    ("orrs r0, r1", "0843"),
    ("muls r0, r1, r0", "4843"),
    ("bics r0, r1", "8843"),
    ("mvns r0, r1", "C843"),
    ("add r8, r9", "C844"),
    ("add r0, r8", "4044"),
    ("cmp r8, r0", "8045"),
    ("mov r8, r0", "8046"),
    ("mov sp, r0", "8546"),
    ("bx lr", "7047"),
    ("blx r2", "9047"),
    ("ldr r0, [sp, #1020]", "FF98"),
    ("str r1, [sp, #4]", "0191"),
    ("ldr r0, [r1, r2]", "8858"),
    ("strb r0, [r1, r2]", "8854"),
    ("strh r0, [r1, r2]", "8852"),
    ("ldrsb r0, [r1, r2]", "8856"),
    ("ldrsh r0, [r1, r2]", "885E"),
    ("ldrb r0, [r1, r2]", "885C"),
    ("ldrh r0, [r1, r2]", "885A"),
    ("ldr r0, [r1, #124]", "C86F"),
    ("str r0, [r1]", "0860"),
    ("ldrb r0, [r1, #31]", "C87F"),
    ("strb r0, [r1, #1]", "4870"),
    ("ldrh r0, [r1, #62]", "C88F"),
    ("strh r0, [r1, #2]", "4880"),
    ("add r0, sp, #8", "02A8"),
    ("add sp, #508", "7FB0"),
    ("sub sp, #16", "84B0"),
    ("add sp, sp, #4", "01B0"),
    ("push {r0, r1, lr}", "03B5"),
    ("pop {r4-r7, pc}", "F0BD"),
    ("push {r0}", "01B4"),
    ("stmia r0!, {r1, r2}", "06C0"),
    ("ldmia r1!, {r0, r2}", "05C9"),
    ("swi 0x10", "10DF"),
    ("svc 6", "06DF"),
    ("bkpt 0xAB", "ABBE"),
    ("nop", "C046"),
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn arm(line: &str, address: u32) -> Result<Vec<u8>, String> {
    assemble_arm(line, address, &mut Context::new(Model::Arm9)).map_err(|e| e.0)
}

fn thumb(line: &str, address: u32) -> Result<Vec<u8>, String> {
    assemble_thumb(line, address, &mut Context::new(Model::Arm9)).map_err(|e| e.0)
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn half(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes[..2].try_into().unwrap())
}

#[test]
fn matches_llvm_mc() {
    for &(text, bytes) in ARM {
        assert_eq!(hex(&arm(text, 0x0200_0000).unwrap()), bytes, "{text}");
    }
    for &(text, bytes) in THUMB {
        assert_eq!(hex(&thumb(text, 0x0200_0000).unwrap()), bytes, "{text}");
    }
}

#[test]
fn reads_back_what_the_disassembler_prints() {
    for &(text, _) in ARM {
        let op = word(&arm(text, 0x0200_0000).unwrap());
        let printed = nds_arm::disassemble_arm(Model::Arm9, 0x0200_0000, op);
        assert_eq!(word(&arm(&printed, 0x0200_0000).unwrap()), op, "{text} -> {printed}");
    }
    for &(text, _) in THUMB {
        let bytes = thumb(text, 0x0200_0000).unwrap();
        let printed = nds_arm::disassemble_thumb(Model::Arm9, 0x0200_0000, half(&bytes), 0).text;
        assert_eq!(thumb(&printed, 0x0200_0000).unwrap(), bytes, "{text} -> {printed}");
    }
}

#[test]
fn branches_use_absolute_targets_and_labels() {
    let resolve = |name: &str| match name {
        ":loop" => Some(0x0200_0000),
        "far" => Some(0x0210_0000),
        _ => None,
    };
    let mut ctx = Context { resolve: Some(&resolve), ..Context::new(Model::Arm9) };
    assert_eq!(word(&assemble_arm("b :loop", 0x0200_0000, &mut ctx).unwrap()), 0xEAFF_FFFE);
    assert_eq!(word(&assemble_arm("bleq far", 0x0200_0000, &mut ctx).unwrap()), 0x0B03_FFFE);
    assert_eq!(
        word(&arm("blx 0x0200000A", 0x0200_0000).unwrap()),
        0xFB00_0000,
        "blx to Thumb sets H"
    );
    assert_eq!(half(&thumb("b 0x02000000", 0x0200_0000).unwrap()), 0xE7FE);
    assert_eq!(half(&assemble_thumb("beq :loop", 0x0200_0000, &mut ctx).unwrap()), 0xD0FE);
    assert_eq!(hex(&thumb("bl 0x02000000", 0x0200_0000).unwrap()), "FFF7FEFF");
    // blx from a halfword address counts from the word-aligned PC.
    let blx = thumb("blx 0x02000100", 0x0200_0002).unwrap();
    let printed = nds_arm::disassemble_thumb(Model::Arm9, 0x0200_0002, half(&blx), half(&blx[2..]));
    assert_eq!((printed.text.as_str(), printed.size), ("blx 0x02000100", 4));
}

#[test]
fn range_and_alignment_errors_explain_themselves() {
    let cases: [(Result<Vec<u8>, String>, &str); 9] = [
        (thumb("beq 0x02001000", 0x0200_0000), "out of range"),
        (thumb("b 0x02000001", 0x0200_0000), "aligned"),
        (arm("b 0x08000000", 0x0200_0000), "out of range"),
        (arm("mov r0, #0x12345678", 0), "ldr rX, =value"),
        (arm("ldr r0, [r1, #5000]", 0), "out of range"),
        (arm("bogus r0", 0), "Unknown ARM instruction"),
        (arm("b nowhere", 0), "Unknown label"),
        (thumb("ldr r8, [r0]", 0), "low register"),
        (thumb("add r0, r1, #9", 0), "0-7"),
    ];
    for (result, expected) in cases {
        let error = result.expect_err(expected);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn literals_use_the_pool_or_an_immediate() {
    assert_eq!(word(&arm("ldr r0, =0xFFFFFFFF", 0).unwrap()), 0xE3E0_0000, "no pool: mvn");
    assert_eq!(half(&thumb("ldr r0, =5", 0).unwrap()), 0x2005, "no pool: movs");
    let mut pool = Vec::new();
    let mut allocate = |v: u32| {
        pool.push(v);
        0x0200_0100
    };
    let mut ctx = Context { literal: Some(&mut allocate), ..Context::new(Model::Arm9) };
    assert_eq!(
        word(&assemble_arm("ldr r0, =0x12345678", 0x0200_0000, &mut ctx).unwrap()),
        0xE59F_00F8
    );
    assert_eq!(
        half(&assemble_thumb("ldr r0, =0x12345678", 0x0200_0000, &mut ctx).unwrap()),
        0x483F
    );
    assert_eq!(pool, [0x1234_5678, 0x1234_5678]);
    assert_eq!(word(&arm("ldr r0, [0x02000100]", 0x0200_0000).unwrap()), 0xE59F_00F8);
    assert_eq!(word(&arm("adr r0, 0x02000100", 0x0200_0000).unwrap()), 0xE28F_00F8);
}

#[test]
fn the_size_pass_accepts_unknown_labels() {
    let mut ctx = Context { allow_unresolved: true, ..Context::new(Model::Arm9) };
    assert!(assemble_arm("bl :later", 0x0200_0000, &mut ctx).is_ok());
    assert_eq!(assemble_thumb("bl :later", 0x0200_0000, &mut ctx).unwrap().len(), 4);
}

#[test]
fn the_arm7_refuses_armv5_instructions() {
    let v4 = |line: &str| assemble_arm(line, 0, &mut Context::new(Model::Arm7));
    for line in [
        "clz r0, r1",
        "blx r0",
        "qadd r0, r1, r2",
        "smulbb r0, r1, r2",
        "ldrd r0, r1, [r2]",
        "bkpt 1",
    ] {
        assert!(v4(line).unwrap_err().0.contains("ARMv5"), "{line}");
    }
    let error = assemble_thumb("blx r0", 0, &mut Context::new(Model::Arm7)).unwrap_err();
    assert!(error.0.contains("ARMv5"));
    assert!(v4("bx lr").is_ok());
}

#[test]
fn suffix_order_and_spellings_are_flexible() {
    let same = |a: &str, b: &str| assert_eq!(arm(a, 0).unwrap(), arm(b, 0).unwrap(), "{a} / {b}");
    same("addseq r0, r1, r2", "addeqs r0, r1, r2");
    same("ldrbeq r0, [r1]", "ldreqb r0, [r1]");
    same("ldmiaeq r0, {r1}", "ldmeqia r0, {r1}");
    same("mov r0, #0x10", "MOV R0, $10");
    same("add r0, r0, #4", "add r0, #4");
    assert_eq!(word(&arm("bx ip", 0).unwrap()), 0xE12F_FF1C);
    assert_eq!(word(&arm("undefined 0xE7FFDEFE", 0).unwrap()), 0xE7FF_DEFE);
}
