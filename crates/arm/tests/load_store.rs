//! Single, halfword, doubleword and block transfers, and SWP.

mod common;

use common::*;
use nds_arm::{Mode, Model};

fn with_data(
    model: Model,
    op: u32,
    regs: &[(usize, u32)],
    data: &[u32],
) -> (nds_arm::Arm, TestBus) {
    run_with(model, &[op], 1, |cpu, bus| {
        for &(r, v) in regs {
            cpu.set_reg(r, v);
        }
        for (i, &w) in data.iter().enumerate() {
            bus.set_word(DATA_BASE + 4 * i as u32, w);
        }
    })
}

#[test]
fn ldr_with_pre_and_post_indexing() {
    let data = [0x11, 0x22];
    let (cpu, _) = with_data(Model::Arm9, 0xe5b1_0004, &[(1, DATA_BASE)], &data); // ldr r0, [r1, #4]!
    assert_eq!((cpu.reg(0), cpu.reg(1)), (0x22, DATA_BASE + 4));
    let (cpu, _) = with_data(Model::Arm9, 0xe411_0004, &[(1, DATA_BASE)], &data); // ldr r0, [r1], #-4
    assert_eq!((cpu.reg(0), cpu.reg(1)), (0x11, DATA_BASE - 4));
    // ldr r0, [r1, r2, lsl #2]
    let (cpu, _) = with_data(Model::Arm9, 0xe791_0102, &[(1, DATA_BASE), (2, 1)], &data);
    assert_eq!((cpu.reg(0), cpu.reg(1)), (0x22, DATA_BASE));
}

#[test]
fn misaligned_ldr_rotates() {
    let (cpu, _) = with_data(Model::Arm7, 0xe591_0000, &[(1, DATA_BASE + 1)], &[0x4433_2211]); // ldr r0, [r1]
    assert_eq!(cpu.reg(0), 0x1144_3322);
}

#[test]
fn byte_transfers() {
    let (cpu, _) = with_data(Model::Arm9, 0xe5d1_0001, &[(1, DATA_BASE)], &[0x4433_2211]); // ldrb r0, [r1, #1]
    assert_eq!(cpu.reg(0), 0x22);
    let (_, bus) = with_data(Model::Arm9, 0xe5c1_0000, &[(0, 0x1FF), (1, DATA_BASE + 3)], &[0]); // strb r0, [r1]
    assert_eq!(bus.word(DATA_BASE), 0xFF00_0000);
}

#[test]
fn str_with_writeback_and_pc_plus_12() {
    let (cpu, bus) = with_data(Model::Arm9, 0xe521_0004, &[(0, 7), (1, DATA_BASE + 4)], &[]); // str r0, [r1, #-4]!
    assert_eq!((bus.word(DATA_BASE), cpu.reg(1)), (7, DATA_BASE));
    let (_, bus) = with_data(Model::Arm9, 0xe581_f000, &[(1, DATA_BASE)], &[]); // str pc, [r1]
    assert_eq!(bus.word(DATA_BASE), PROGRAM_BASE + 12);
}

#[test]
fn ldr_pc_interworks_on_the_arm9_only() {
    let (cpu, _) = with_data(Model::Arm9, 0xe591_f000, &[(1, DATA_BASE)], &[0x2001]); // ldr pc, [r1]
    assert_eq!((cpu.pc(), cpu.cpsr().thumb()), (0x2000, true));
    let (cpu, _) = with_data(Model::Arm7, 0xe591_f000, &[(1, DATA_BASE)], &[0x2001]);
    assert_eq!((cpu.pc(), cpu.cpsr().thumb()), (0x2000, false));
}

#[test]
fn halfword_loads_and_misalignment() {
    let data = [0x8180_7F7E];
    let (cpu, _) = with_data(Model::Arm9, 0xe1d1_00b0, &[(1, DATA_BASE + 2)], &data); // ldrh r0, [r1]
    assert_eq!(cpu.reg(0), 0x8180);
    let (cpu, _) = with_data(Model::Arm9, 0xe1d1_00f0, &[(1, DATA_BASE + 2)], &data); // ldrsh r0, [r1]
    assert_eq!(cpu.reg(0), 0xFFFF_8180);
    let (cpu, _) = with_data(Model::Arm9, 0xe1d1_00d0, &[(1, DATA_BASE + 3)], &data); // ldrsb r0, [r1]
    assert_eq!(cpu.reg(0), 0xFFFF_FF81);
    // Odd addresses: the ARM9 ignores bit 0...
    let (cpu, _) = with_data(Model::Arm9, 0xe1d1_00b0, &[(1, DATA_BASE + 1)], &data);
    assert_eq!(cpu.reg(0), 0x7F7E);
    let (cpu, _) = with_data(Model::Arm9, 0xe1d1_00f0, &[(1, DATA_BASE + 1)], &data);
    assert_eq!(cpu.reg(0), 0x7F7E);
    // ...the ARM7 rotates LDRH and loads a signed byte for LDRSH.
    let (cpu, _) = with_data(Model::Arm7, 0xe1d1_00b0, &[(1, DATA_BASE + 1)], &data);
    assert_eq!(cpu.reg(0), 0x7E00_007F);
    let (cpu, _) = with_data(Model::Arm7, 0xe1d1_00f0, &[(1, DATA_BASE + 1)], &data);
    assert_eq!(cpu.reg(0), 0x7F);
}

#[test]
fn strh_stores_the_low_half() {
    let (_, bus) = with_data(Model::Arm9, 0xe1c1_00b2, &[(0, 0x1234_5678), (1, DATA_BASE)], &[]); // strh r0, [r1, #2]
    assert_eq!(bus.word(DATA_BASE), 0x5678_0000);
}

#[test]
fn ldrd_and_strd() {
    let (cpu, _) = with_data(Model::Arm9, 0xe1c1_20d0, &[(1, DATA_BASE)], &[5, 6]); // ldrd r2, r3, [r1]
    assert_eq!((cpu.reg(2), cpu.reg(3)), (5, 6));
    // strd r2, r3, [r1, #8]!
    let (cpu, bus) = with_data(Model::Arm9, 0xe1e1_20f8, &[(1, DATA_BASE), (2, 7), (3, 8)], &[]);
    assert_eq!((bus.word(DATA_BASE + 8), bus.word(DATA_BASE + 12)), (7, 8));
    assert_eq!(cpu.reg(1), DATA_BASE + 8);
    let (cpu, _) = with_data(Model::Arm7, 0xe1c1_20d0, &[(1, DATA_BASE)], &[5, 6]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
}

#[test]
fn swp_exchanges() {
    // swp r0, r1, [r2]
    let (cpu, bus) = with_data(Model::Arm9, 0xe102_0091, &[(1, 9), (2, DATA_BASE)], &[3]);
    assert_eq!((cpu.reg(0), bus.word(DATA_BASE)), (3, 9));
    // swpb r0, r1, [r2]
    let (cpu, bus) = with_data(Model::Arm9, 0xe142_0091, &[(1, 0x1AB), (2, DATA_BASE)], &[0x1234]);
    assert_eq!((cpu.reg(0), bus.word(DATA_BASE)), (0x34, 0x12AB));
}

#[test]
fn ldm_and_stm_addressing_modes() {
    // ldmia r0!, {r1, r2, r3}
    let (cpu, _) = with_data(Model::Arm9, 0xe8b0_000e, &[(0, DATA_BASE)], &[1, 2, 3]);
    assert_eq!((cpu.reg(1), cpu.reg(2), cpu.reg(3), cpu.reg(0)), (1, 2, 3, DATA_BASE + 12));
    // ldmib r0, {r1, r2}
    let (cpu, _) = with_data(Model::Arm9, 0xe990_0006, &[(0, DATA_BASE)], &[1, 2, 3]);
    assert_eq!((cpu.reg(1), cpu.reg(2), cpu.reg(0)), (2, 3, DATA_BASE));
    // stmda r0, {r1, r2}: r2 at the base, r1 just below
    let (_, bus) = with_data(Model::Arm9, 0xe800_0006, &[(0, DATA_BASE + 4), (1, 1), (2, 2)], &[]);
    assert_eq!((bus.word(DATA_BASE), bus.word(DATA_BASE + 4)), (1, 2));
}

#[test]
fn push_and_pop_with_pc() {
    // stmdb sp!, {r0, r1, lr}
    let (cpu, bus) = with_data(
        Model::Arm9,
        0xe92d_4003,
        &[(0, 1), (1, 2), (14, 0x3001), (13, DATA_BASE + 12)],
        &[],
    );
    assert_eq!(cpu.reg(13), DATA_BASE);
    assert_eq!([bus.word(DATA_BASE), bus.word(DATA_BASE + 4)], [1, 2]);
    // ldmia sp!, {r0, r1, pc}: POP into PC interworks on the ARM9 only.
    let (cpu, _) = with_data(Model::Arm9, 0xe8bd_8003, &[(13, DATA_BASE)], &[1, 2, 0x3001]);
    assert_eq!((cpu.pc(), cpu.cpsr().thumb(), cpu.reg(13)), (0x3000, true, DATA_BASE + 12));
    let (cpu, _) = with_data(Model::Arm7, 0xe8bd_8003, &[(13, DATA_BASE)], &[1, 2, 0x3001]);
    assert_eq!((cpu.pc(), cpu.cpsr().thumb()), (0x3000, false));
}

#[test]
fn stm_with_the_base_in_the_list() {
    // stmia r0!, {r0, r1}: base first → old base on both cores.
    for model in [Model::Arm7, Model::Arm9] {
        let (_, bus) = with_data(model, 0xe8a0_0003, &[(0, DATA_BASE)], &[]);
        assert_eq!(bus.word(DATA_BASE), DATA_BASE);
    }
    // stmia r1!, {r0, r1}: base not first → ARMv4 stores the new base.
    let (_, bus) = with_data(Model::Arm7, 0xe8a1_0003, &[(1, DATA_BASE)], &[]);
    assert_eq!(bus.word(DATA_BASE + 4), DATA_BASE + 8);
    let (_, bus) = with_data(Model::Arm9, 0xe8a1_0003, &[(1, DATA_BASE)], &[]);
    assert_eq!(bus.word(DATA_BASE + 4), DATA_BASE);
}

#[test]
fn ldm_with_the_base_in_the_list() {
    let data = [0xAA, 0xBB];
    // ldmia r1!, {r0, r1}: base is the highest → the loaded value on both.
    for model in [Model::Arm7, Model::Arm9] {
        let (cpu, _) = with_data(model, 0xe8b1_0003, &[(1, DATA_BASE)], &data);
        assert_eq!(cpu.reg(1), 0xBB);
    }
    // ldmia r0!, {r0, r1}: base not the highest → ARMv5 writes back.
    let (cpu, _) = with_data(Model::Arm9, 0xe8b0_0003, &[(0, DATA_BASE)], &data);
    assert_eq!(cpu.reg(0), DATA_BASE + 8);
    let (cpu, _) = with_data(Model::Arm7, 0xe8b0_0003, &[(0, DATA_BASE)], &data);
    assert_eq!(cpu.reg(0), 0xAA);
}

#[test]
fn user_bank_transfers() {
    let (mut cpu, mut bus) = setup(Model::Arm9, &[0xe8c0_6000, 0xe8d0_6000]);
    // stmia r0, {r13, r14}^ ; ldmia r0, {r13, r14}^ from IRQ mode
    cpu.set_reg(13, 0x1313);
    cpu.set_reg(14, 0x1414);
    cpu.set_cpsr(0x92);
    cpu.set_reg(0, DATA_BASE);
    cpu.set_reg(13, 0xAAAA);
    cpu.step(&mut bus).unwrap();
    assert_eq!([bus.word(DATA_BASE), bus.word(DATA_BASE + 4)], [0x1313, 0x1414]);
    bus.set_word(DATA_BASE, 0x5555);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.reg(13), 0xAAAA);
    cpu.set_cpsr(SYSTEM_MODE);
    assert_eq!(cpu.reg(13), 0x5555);
}

#[test]
fn ldm_with_pc_and_s_bit_returns_from_an_exception() {
    // ldmfd sp!, {pc}^ in Supervisor mode with a Thumb System-mode SPSR.
    let (cpu, _) = run_with(Model::Arm9, &[0xe8fd_8000], 1, |cpu, bus| {
        cpu.set_cpsr(0x13);
        cpu.set_spsr(SYSTEM_MODE | 1 << 5);
        cpu.set_reg(13, DATA_BASE);
        bus.set_word(DATA_BASE, 0x4003);
    });
    assert_eq!(cpu.cpsr().mode(), Some(Mode::System));
    assert!(cpu.cpsr().thumb());
    assert_eq!(cpu.pc(), 0x4002);
}

#[test]
fn empty_register_list_moves_the_base_by_0x40() {
    // ldmia r0!, {} — not encodable by llvm-mc, so 0xe8b0_0000 by hand.
    // The ARM7 loads PC; the ARM9 transfers nothing.
    let (cpu, _) = with_data(Model::Arm7, 0xe8b0_0000, &[(0, DATA_BASE)], &[0x2000]);
    assert_eq!((cpu.pc(), cpu.reg(0)), (0x2000, DATA_BASE + 0x40));
    let (cpu, _) = with_data(Model::Arm9, 0xe8b0_0000, &[(0, DATA_BASE)], &[0x2000]);
    assert_eq!((cpu.pc(), cpu.reg(0)), (PROGRAM_BASE + 4, DATA_BASE + 0x40));
}
