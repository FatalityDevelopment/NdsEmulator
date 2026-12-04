//! ALU instructions, the barrel shifter and PSR transfers.

mod common;

use common::*;
use nds_arm::{Mode, Model};

#[test]
fn adds_sets_carry_and_zero() {
    let cpu = exec(0xe090_0001, &[(0, 0xFFFF_FFFF), (1, 1)]); // adds r0, r0, r1
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().z() && cpu.cpsr().c() && !cpu.cpsr().v() && !cpu.cpsr().n());
}

#[test]
fn adds_sets_signed_overflow() {
    let cpu = exec(0xe090_0001, &[(0, 0x7FFF_FFFF), (1, 1)]); // adds r0, r0, r1
    assert_eq!(cpu.reg(0), 0x8000_0000);
    assert!(cpu.cpsr().v() && cpu.cpsr().n() && !cpu.cpsr().c());
}

#[test]
fn subs_carry_means_no_borrow() {
    let cpu = exec(0xe051_0002, &[(1, 5), (2, 3)]); // subs r0, r1, r2
    assert_eq!(cpu.reg(0), 2);
    assert!(cpu.cpsr().c());
    let cpu = exec(0xe051_0002, &[(1, 3), (2, 5)]);
    assert_eq!(cpu.reg(0), (-2i32) as u32);
    assert!(!cpu.cpsr().c() && cpu.cpsr().n());
}

#[test]
fn rsbs_negates() {
    let cpu = exec(0xe271_0000, &[(1, 7)]); // rsbs r0, r1, #0
    assert_eq!(cpu.reg(0), (-7i32) as u32);
}

#[test]
fn adc_and_sbc_use_the_carry() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe0b1_0002], 1, |cpu, _| {
        // adcs r0, r1, r2 with C set
        cpu.set_cpsr(SYSTEM_MODE | 1 << 29);
        cpu.set_reg(1, 1);
        cpu.set_reg(2, 2);
    });
    assert_eq!(cpu.reg(0), 4);
    // sbcs r0, r1, r2 with C clear subtracts one more.
    let cpu = exec(0xe0d1_0002, &[(1, 10), (2, 3)]);
    assert_eq!(cpu.reg(0), 6);
}

#[test]
fn cmp_only_sets_flags() {
    let cpu = exec(0xe150_0001, &[(0, 4), (1, 4)]); // cmp r0, r1
    assert_eq!(cpu.reg(0), 4);
    assert!(cpu.cpsr().z() && cpu.cpsr().c());
}

#[test]
fn tst_takes_carry_from_a_rotated_immediate() {
    let cpu = exec(0xe310_0102, &[(0, 0x8000_0000)]); // tst r0, #0x80000000
    assert!(cpu.cpsr().n() && cpu.cpsr().c() && !cpu.cpsr().z());
}

#[test]
fn mvn_and_bic() {
    assert_eq!(exec(0xe3e0_0000, &[]).reg(0), 0xFFFF_FFFF); // mvn r0, #0
    assert_eq!(exec(0xe3c0_00ff, &[(0, 0x1234)]).reg(0), 0x1200); // bic r0, r0, #0xff
}

#[test]
fn lsl_zero_keeps_carry() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe1b0_0001], 1, |cpu, _| {
        cpu.set_cpsr(SYSTEM_MODE | 1 << 29); // C set
        cpu.set_reg(1, 0x8000_0000);
    }); // movs r0, r1, lsl #0
    assert_eq!(cpu.reg(0), 0x8000_0000);
    assert!(cpu.cpsr().c());
}

#[test]
fn immediate_lsr_and_asr_zero_mean_32() {
    let cpu = exec(0xe1b0_0021, &[(1, 0x8000_0000)]); // movs r0, r1, lsr #32
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().c() && cpu.cpsr().z());
    let cpu = exec(0xe1b0_0041, &[(1, 0x8000_0000)]); // movs r0, r1, asr #32
    assert_eq!(cpu.reg(0), 0xFFFF_FFFF);
    assert!(cpu.cpsr().c());
}

#[test]
fn ror_zero_is_rrx() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe1b0_0061], 1, |cpu, _| {
        cpu.set_cpsr(SYSTEM_MODE | 1 << 29);
        cpu.set_reg(1, 3);
    }); // movs r0, r1, rrx
    assert_eq!(cpu.reg(0), 0x8000_0001);
    assert!(cpu.cpsr().c());
}

#[test]
fn register_shifts_of_32_and_more() {
    let lsl = |amount| exec(0xe1b0_0211, &[(1, 1), (2, amount)]); // movs r0, r1, lsl r2
    assert_eq!((lsl(32).reg(0), lsl(32).cpsr().c()), (0, true));
    assert_eq!((lsl(33).reg(0), lsl(33).cpsr().c()), (0, false));
    let lsr = exec(0xe1b0_0231, &[(1, 0x8000_0000), (2, 32)]); // movs r0, r1, lsr r2
    assert_eq!((lsr.reg(0), lsr.cpsr().c()), (0, true));
    // Only the low byte counts: 0x100 is a shift by 0 (value and C kept).
    let zero = exec(0xe1b0_0211, &[(1, 5), (2, 0x100)]);
    assert_eq!((zero.reg(0), zero.cpsr().c()), (5, false));
    let ror = exec(0xe1b0_0271, &[(1, 0x8000_0001), (2, 32)]); // movs r0, r1, ror r2
    assert_eq!((ror.reg(0), ror.cpsr().c()), (0x8000_0001, true));
}

#[test]
fn pc_reads_plus_8_or_plus_12_with_a_register_shift() {
    assert_eq!(exec(0xe28f_0000, &[]).reg(0), PROGRAM_BASE + 8); // add r0, pc, #0
    // add r0, pc, r1, lsl r2
    assert_eq!(exec(0xe08f_0211, &[(1, 0), (2, 0)]).reg(0), PROGRAM_BASE + 12);
}

#[test]
fn conditions_skip_instructions() {
    // moveq r0, #1 ; movne r0, #2 with Z clear
    let (cpu, _) = run_with(Model::Arm9, &[0x03a0_0001, 0x13a0_0002], 2, |_, _| {});
    assert_eq!(cpu.reg(0), 2);
    assert_eq!(cpu.pc(), PROGRAM_BASE + 8);
}

#[test]
fn movs_pc_lr_returns_from_an_exception() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe1b0_f00e], 1, |cpu, _| {
        cpu.set_cpsr(0x13 | 1 << 7); // Supervisor, IRQs off
        cpu.set_spsr(SYSTEM_MODE | 1 << 30);
        cpu.set_reg(14, 0x2000);
    }); // movs pc, lr
    assert_eq!(cpu.pc(), 0x2000);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::System));
    assert!(cpu.cpsr().z() && !cpu.cpsr().irq_disabled());
}

#[test]
fn mrs_and_msr() {
    let cpu = exec(0xe10f_0000, &[]); // mrs r0, cpsr
    assert_eq!(cpu.reg(0), SYSTEM_MODE);
    // msr cpsr_c, r0: switch to IRQ mode, which banks r13.
    let (cpu, _) = run_with(Model::Arm9, &[0xe121_f000], 1, |cpu, _| {
        cpu.set_reg(13, 0x1111);
        cpu.set_reg(0, 0x92);
    });
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Irq));
    assert!(cpu.cpsr().irq_disabled());
    assert_eq!(cpu.reg(13), 0);
    let cpu = exec(0xe328_f20f, &[]); // msr cpsr_f, #0xf0000000
    assert!(cpu.cpsr().n() && cpu.cpsr().z() && cpu.cpsr().c() && cpu.cpsr().v());
}

#[test]
fn msr_cannot_change_the_t_bit_or_user_mode_control() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe121_f000], 1, |cpu, _| {
        cpu.set_cpsr(0x10); // User
        cpu.set_reg(0, 0x3F);
    }); // msr cpsr_c, r0
    assert_eq!(cpu.cpsr().0, 0x10);
}

#[test]
fn msr_spsr_and_mrs_spsr() {
    let (cpu, _) = run_with(Model::Arm9, &[0xe16f_f000, 0xe14f_1000], 2, |cpu, _| {
        cpu.set_cpsr(0x13);
        cpu.set_reg(0, 0x6000_001F);
    }); // msr spsr_fsxc, r0 ; mrs r1, spsr
    assert_eq!(cpu.reg(1), 0x6000_001F);
}
