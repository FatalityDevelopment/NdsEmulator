//! The disassembler's text for instructions of every class, on both cores.
//! Every line that has assembler syntax was checked with llvm-mc
//! (`scripts/disasm-roundtrip.py` does the same for random words).

use nds_arm::{Model, disassemble_arm, disassemble_thumb};

/// Instructions are disassembled as if at this address.
const AT: u32 = 0x1000;

fn check_arm(model: Model, cases: &[(u32, &str)]) {
    for &(op, text) in cases {
        assert_eq!(disassemble_arm(model, AT, op), text, "{op:#010x} on {model:?}");
    }
}

fn check_thumb(model: Model, cases: &[(u16, &str)]) {
    for &(op, text) in cases {
        let d = disassemble_thumb(model, AT, op, 0);
        assert_eq!((d.text.as_str(), d.size), (text, 2), "{op:#06x} on {model:?}");
    }
}

#[test]
fn arm_instructions_both_cores_agree_on() {
    let cases = [
        (0xe090_0001, "adds r0, r0, r1"),
        (0xe1b0_0021, "movs r0, r1, lsr #32"),
        (0xe1b0_0061, "movs r0, r1, rrx"),
        (0xe1b0_0211, "movs r0, r1, lsl r2"),
        (0xe28f_0000, "add r0, pc, #0x0"),
        (0xe3e0_0000, "mvn r0, #0x0"),
        (0xe1b0_f00e, "movs pc, lr"),
        (0xe25e_f004, "subs pc, lr, #0x4"),
        (0xe10f_0000, "mrs r0, cpsr"),
        (0xe14f_0000, "mrs r0, spsr"),
        (0xe121_f000, "msr cpsr_c, r0"),
        (0xe328_f20f, "msr cpsr_f, #0xF0000000"),
        (0xe16f_f000, "msr spsr_fsxc, r0"),
        (0xeaff_fffe, "b 0x00001000"),
        (0xeb00_0040, "bl 0x00001108"),
        (0xe12f_ff10, "bx r0"),
        (0xe000_0291, "mul r0, r1, r2"),
        (0xe030_3291, "mlas r0, r1, r2, r3"),
        (0xe081_0392, "umull r0, r1, r2, r3"),
        (0xe0c1_0392, "smull r0, r1, r2, r3"),
        (0xe591_0000, "ldr r0, [r1]"),
        (0xe5b1_0004, "ldr r0, [r1, #0x4]!"),
        (0xe411_0004, "ldr r0, [r1], #-0x4"),
        (0xe791_0102, "ldr r0, [r1, r2, lsl #2]"),
        (0xe5d1_0001, "ldrb r0, [r1, #0x1]"),
        (0xe521_0004, "str r0, [r1, #-0x4]!"),
        (0xe5c1_0000, "strb r0, [r1]"),
        (0xe591_f000, "ldr pc, [r1]"),
        (0xe1d1_00b0, "ldrh r0, [r1]"),
        (0xe1d1_00f0, "ldrsh r0, [r1]"),
        (0xe1d1_00d0, "ldrsb r0, [r1]"),
        (0xe1c1_00b2, "strh r0, [r1, #0x2]"),
        (0xe102_0091, "swp r0, r1, [r2]"),
        (0xe142_0091, "swpb r0, r1, [r2]"),
        (0xe8b0_000e, "ldmia r0!, {r1-r3}"),
        (0xe92d_4003, "push {r0, r1, lr}"),
        (0xe8bd_8003, "pop {r0, r1, pc}"),
        (0xe8c0_6000, "stmia r0, {sp, lr}^"),
        (0xe8fd_8000, "ldmia sp!, {pc}^"),
        (0xef12_3456, "swi 0x123456"),
        (0x03a0_0001, "moveq r0, #0x1"),
        (0xee11_0f10, "mrc p15, 0, r0, c1, c0, 0"),
        (0xee10_ff10, "mrc p15, 0, APSR_nzcv, c0, c0, 0"),
        (0xed90_0f00, "ldc p15, c0, [r0]"),
        (0xee00_0f00, "cdp p15, 0, c0, c0, c0, 0"),
        (0xe4b1_0004, "ldrt r0, [r1], #0x4"),
    ];
    check_arm(Model::Arm9, &cases);
    check_arm(Model::Arm7, &cases);
}

#[test]
fn armv5_instructions_are_undefined_on_the_arm7() {
    let cases = [
        (0xe12f_ff30, "blx r0", "undefined 0xE12FFF30"),
        (0xfa00_0040, "blx 0x00001108", "bnv 0x00001108"),
        (0xe16f_0f11, "clz r0, r1", "undefined 0xE16F0F11"),
        (0xe102_0051, "qadd r0, r1, r2", "undefined 0xE1020051"),
        (0xe162_0051, "qdsub r0, r1, r2", "undefined 0xE1620051"),
        (0xe160_0281, "smulbb r0, r1, r2", "undefined 0xE1600281"),
        (0xe100_32e1, "smlatt r0, r1, r2, r3", "undefined 0xE10032E1"),
        (0xe120_02a1, "smulwb r0, r1, r2", "undefined 0xE12002A1"),
        (0xe120_32c1, "smlawt r0, r1, r2, r3", "undefined 0xE12032C1"),
        (0xe141_03c2, "smlalbt r0, r1, r2, r3", "undefined 0xE14103C2"),
        (0xe1c1_20d0, "ldrd r2, r3, [r1]", "undefined 0xE1C120D0"),
        (0xe1e1_20f8, "strd r2, r3, [r1, #0x8]!", "undefined 0xE1E120F8"),
        (0xe120_0070, "bkpt 0x0", "undefined 0xE1200070"),
        (0xf5d0_f000, "pld [r0]", "ldrbnv pc, [r0]"),
    ];
    for (op, arm9, arm7) in cases {
        assert_eq!(disassemble_arm(Model::Arm9, AT, op), arm9, "{op:#010x}");
        assert_eq!(disassemble_arm(Model::Arm7, AT, op), arm7, "{op:#010x}");
    }
}

#[test]
fn thumb_instructions_both_cores_agree_on() {
    let cases = [
        (0x0088, "lsls r0, r1, #2"),
        (0x0808, "lsrs r0, r1, #32"),
        (0x1888, "adds r0, r1, r2"),
        (0x1ec8, "subs r0, r1, #0x3"),
        (0x20c8, "movs r0, #0xC8"),
        (0x2805, "cmp r0, #0x5"),
        (0x4008, "ands r0, r1"),
        (0x4248, "negs r0, r1"),
        (0x4348, "muls r0, r1"),
        (0x43c8, "mvns r0, r1"),
        (0x4440, "add r0, r8"),
        (0x4680, "mov r8, r0"),
        (0x4678, "mov r0, pc"),
        (0x46f7, "mov pc, lr"),
        (0x4700, "bx r0"),
        (0x4801, "ldr r0, [0x00001008]"),
        (0x5088, "str r0, [r1, r2]"),
        (0x5688, "ldrsb r0, [r1, r2]"),
        (0x5e88, "ldrsh r0, [r1, r2]"),
        (0x6048, "str r0, [r1, #0x4]"),
        (0x7848, "ldrb r0, [r1, #0x1]"),
        (0x8048, "strh r0, [r1, #0x2]"),
        (0x9802, "ldr r0, [sp, #0x8]"),
        (0xa002, "adr r0, #0x8"),
        (0xa802, "add r0, sp, #0x8"),
        (0xb004, "add sp, #0x10"),
        (0xb084, "add sp, #-0x10"),
        (0xb503, "push {r0, r1, lr}"),
        (0xbd03, "pop {r0, r1, pc}"),
        (0xc006, "stmia r0!, {r1, r2}"),
        (0xc803, "ldmia r0, {r0, r1}"),
        (0xd002, "beq 0x00001008"),
        (0xe7fe, "b 0x00001000"),
        (0xdf05, "swi 0x5"),
        (0x0008, "movs r0, r1"),
        (0xde00, "undefined 0xDE00"),
    ];
    check_thumb(Model::Arm9, &cases);
    check_thumb(Model::Arm7, &cases);
}

#[test]
fn thumb_armv5_instructions_are_undefined_on_the_arm7() {
    check_thumb(Model::Arm9, &[(0x4780, "blx r0"), (0xbe01, "bkpt 0x1")]);
    check_thumb(Model::Arm7, &[(0x4780, "undefined 0x4780"), (0xbe01, "undefined 0xBE01")]);
}

#[test]
fn thumb_bl_and_blx_pairs_print_as_one_instruction() {
    // bl #0x1000 and blx #0x1000 from llvm-mc: prefix 0xf001, then the suffix.
    let bl = disassemble_thumb(Model::Arm9, AT, 0xf001, 0xf800);
    assert_eq!((bl.text.as_str(), bl.size), ("bl 0x00002004", 4));
    let blx = disassemble_thumb(Model::Arm9, AT, 0xf001, 0xe800);
    assert_eq!((blx.text.as_str(), blx.size), ("blx 0x00002004", 4));
    // The ARM7 has no BLX: the prefix stands alone, setting LR.
    let alone = disassemble_thumb(Model::Arm7, AT, 0xf001, 0xe800);
    assert_eq!((alone.text.as_str(), alone.size), ("add lr, pc, #0x1000", 2));
    assert_eq!(disassemble_thumb(Model::Arm9, AT, 0xf800, 0).text, "bl lr, #0x0");
}

#[test]
fn every_word_disassembles_without_panicking() {
    let mut x: u32 = 0x9E37_79B9;
    for _ in 0..200_000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        for model in [Model::Arm9, Model::Arm7] {
            assert!(!disassemble_arm(model, x, x).is_empty());
            assert!(!disassemble_thumb(model, x, x as u16, (x >> 16) as u16).text.is_empty());
        }
    }
}
