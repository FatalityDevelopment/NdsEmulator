//! Branches, interworking, exceptions and interrupts.

mod common;

use common::*;
use nds_arm::{ArmError, Mode, Model};

#[test]
fn b_is_relative_to_pc_plus_8() {
    let cpu = exec(0xeaff_fffe, &[]); // b #-8: a branch to itself
    assert_eq!(cpu.pc(), PROGRAM_BASE);
}

#[test]
fn bl_links_the_next_instruction() {
    let cpu = exec(0xeb00_0040, &[]); // bl #0x100
    assert_eq!(cpu.pc(), PROGRAM_BASE + 8 + 0x100);
    assert_eq!(cpu.reg(14), PROGRAM_BASE + 4);
}

#[test]
fn bx_switches_to_thumb_on_bit_0() {
    let cpu = exec(0xe12f_ff10, &[(0, 0x2001)]); // bx r0
    assert_eq!(cpu.pc(), 0x2000);
    assert!(cpu.cpsr().thumb());
    let cpu = exec(0xe12f_ff10, &[(0, 0x2002)]);
    assert_eq!(cpu.pc(), 0x2000);
    assert!(!cpu.cpsr().thumb());
}

#[test]
fn blx_register_is_armv5_only() {
    let cpu = exec(0xe12f_ff30, &[(0, 0x3000)]); // blx r0
    assert_eq!((cpu.pc(), cpu.reg(14)), (0x3000, PROGRAM_BASE + 4));
    let (cpu, _) = exec_on(Model::Arm7, 0xe12f_ff30, &[(0, 0x3000)]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
    assert_eq!(cpu.pc(), 0x04);
}

#[test]
fn blx_immediate_enters_thumb_on_the_arm9_and_never_runs_on_the_arm7() {
    let cpu = exec(0xfa00_0040, &[]); // blx #0x100
    assert_eq!(cpu.pc(), PROGRAM_BASE + 8 + 0x100);
    assert!(cpu.cpsr().thumb());
    assert_eq!(cpu.reg(14), PROGRAM_BASE + 4);
    let (cpu, _) = exec_on(Model::Arm7, 0xfa00_0040, &[]);
    assert_eq!(cpu.pc(), PROGRAM_BASE + 4);
}

#[test]
fn swi_enters_supervisor_mode_at_the_vector() {
    let cpu = exec(0xef12_3456, &[]); // swi #0x123456
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Supervisor));
    assert!(cpu.cpsr().irq_disabled());
    assert_eq!(cpu.pc(), 0xFFFF_0008);
    assert_eq!(cpu.reg(14), PROGRAM_BASE + 4);
    assert_eq!(cpu.spsr().unwrap().0, SYSTEM_MODE);
    let (cpu, _) = exec_on(Model::Arm7, 0xef12_3456, &[]);
    assert_eq!(cpu.pc(), 0x08);
}

#[test]
fn bkpt_is_a_prefetch_abort_on_the_arm9() {
    let cpu = exec(0xe120_0070, &[]); // bkpt #0
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Abort));
    assert_eq!(cpu.pc(), 0xFFFF_000C);
}

#[test]
fn pld_does_nothing() {
    let cpu = exec(0xf5d0_f000, &[]); // pld [r0]
    assert_eq!(cpu.pc(), PROGRAM_BASE + 4);
}

#[test]
fn irq_is_taken_when_enabled_and_returns_with_subs() {
    // subs pc, lr, #4 at the IRQ vector (0x18).
    let (mut cpu, mut bus) = setup(Model::Arm7, &[0xe3a0_0001]); // mov r0, #1
    bus.set_word(0x18, 0xe25e_f004);
    cpu.set_irq_line(true);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Irq));
    assert_eq!(cpu.pc(), 0x18);
    assert_eq!(cpu.reg(14), PROGRAM_BASE + 4);
    cpu.set_irq_line(false);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), PROGRAM_BASE);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::System));
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.reg(0), 1);
}

#[test]
fn irq_waits_while_disabled() {
    let (mut cpu, mut bus) = setup(Model::Arm7, &[0xe3a0_0001]); // mov r0, #1
    cpu.set_cpsr(SYSTEM_MODE | 1 << 7);
    cpu.set_irq_line(true);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.reg(0), 1);
}

#[test]
fn banked_registers_survive_mode_switches() {
    let (mut cpu, _) = setup(Model::Arm9, &[]);
    cpu.set_reg(8, 8);
    cpu.set_reg(13, 13);
    cpu.set_cpsr(0x11); // FIQ banks r8-r14
    assert_eq!((cpu.reg(8), cpu.reg(13)), (0, 0));
    cpu.set_reg(8, 0x88);
    cpu.set_cpsr(0x13); // Supervisor: User r8, own r13
    assert_eq!((cpu.reg(8), cpu.reg(13)), (8, 0));
    cpu.set_cpsr(0x11);
    assert_eq!(cpu.reg(8), 0x88);
    cpu.set_cpsr(SYSTEM_MODE);
    assert_eq!((cpu.reg(8), cpu.reg(13)), (8, 13));
}

#[test]
fn cp15_access_is_reported_as_unimplemented_without_changing_state() {
    let (mut cpu, mut bus) = setup(Model::Arm9, &[0xee11_0f10]); // mrc p15, 0, r0, c1, c0, 0
    let err = cpu.step(&mut bus).unwrap_err();
    assert!(matches!(err, ArmError::Unimplemented { pc: PROGRAM_BASE, .. }));
    assert_eq!(cpu.pc(), PROGRAM_BASE);
    // The ARM7 has no CP15: the instruction is undefined.
    let (cpu, _) = exec_on(Model::Arm7, 0xee11_0f10, &[]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
}
