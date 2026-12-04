//! Multiplies and the ARMv5TE DSP instructions.

mod common;

use common::*;
use nds_arm::{Mode, Model};

#[test]
fn mul_and_mla() {
    assert_eq!(exec(0xe000_0291, &[(1, 6), (2, 7)]).reg(0), 42); // mul r0, r1, r2
    let cpu = exec(0xe030_3291, &[(1, 0xFFFF_FFFF), (2, 1), (3, 1)]); // mlas r0, r1, r2, r3
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().z());
}

#[test]
fn long_multiplies() {
    let cpu = exec(0xe081_0392, &[(2, 0xFFFF_FFFF), (3, 2)]); // umull r0, r1, r2, r3
    assert_eq!((cpu.reg(0), cpu.reg(1)), (0xFFFF_FFFE, 1));
    let cpu = exec(0xe0c1_0392, &[(2, (-3i32) as u32), (3, 2)]); // smull r0, r1, r2, r3
    assert_eq!((cpu.reg(0), cpu.reg(1)), ((-6i32) as u32, 0xFFFF_FFFF));
    // smlal r0, r1, r2, r3: 10 + (-1 * 1)
    let cpu = exec(0xe0e1_0392, &[(0, 10), (1, 0), (2, 0xFFFF_FFFF), (3, 1)]);
    assert_eq!((cpu.reg(0), cpu.reg(1)), (9, 0));
}

#[test]
fn clz_counts_leading_zeros() {
    assert_eq!(exec(0xe16f_0f11, &[(1, 1)]).reg(0), 31); // clz r0, r1
    assert_eq!(exec(0xe16f_0f11, &[(1, 0)]).reg(0), 32);
}

#[test]
fn qadd_saturates_and_sets_q() {
    let cpu = exec(0xe102_0051, &[(1, 0x7FFF_FFFF), (2, 1)]); // qadd r0, r1, r2
    assert_eq!(cpu.reg(0), 0x7FFF_FFFF);
    assert!(cpu.cpsr().q());
    let cpu = exec(0xe102_0051, &[(1, 1), (2, 2)]);
    assert_eq!(cpu.reg(0), 3);
    assert!(!cpu.cpsr().q());
}

#[test]
fn qdsub_doubles_with_saturation_first() {
    // qdsub r0, r1, r2: r1 - sat(2 * r2) = 0 - 0x7FFFFFFF
    let cpu = exec(0xe162_0051, &[(1, 0), (2, 0x4000_0000)]);
    assert_eq!(cpu.reg(0), 0x8000_0001);
    assert!(cpu.cpsr().q());
}

#[test]
fn halfword_multiplies() {
    // smulbb r0, r1, r2: low halves, signed
    assert_eq!(exec(0xe160_0281, &[(1, 0x0001_FFFE), (2, 3)]).reg(0), (-6i32) as u32);
    // smlatt r0, r1, r2, r3: high halves + r3
    assert_eq!(exec(0xe100_32e1, &[(1, 0x0002_0000), (2, 0x0003_0000), (3, 4)]).reg(0), 10);
    // smulwb r0, r1, r2: (r1 * r2.bottom) >> 16
    assert_eq!(exec(0xe120_02a1, &[(1, 0x0001_0000), (2, 5)]).reg(0), 5);
    // smlawt r0, r1, r2, r3 overflowing the accumulate sets Q.
    let cpu = exec(0xe120_32c1, &[(1, 0x0001_0000), (2, 0x0001_0000), (3, 0x7FFF_FFFF)]);
    assert_eq!(cpu.reg(0), 0x8000_0000);
    assert!(cpu.cpsr().q());
    // smlalbt r0, r1, r2, r3: r1:r0 += r2.bottom * r3.top
    let cpu = exec(0xe141_03c2, &[(0, 1), (1, 0), (2, 0xFFFF), (3, 0x0002_0000)]);
    assert_eq!((cpu.reg(0), cpu.reg(1)), ((-1i32) as u32, 0xFFFF_FFFF));
}

#[test]
fn dsp_instructions_are_undefined_on_the_arm7() {
    for op in [0xe160_0281, 0xe102_0051, 0xe16f_0f11] {
        let (cpu, _) = exec_on(Model::Arm7, op, &[]);
        assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined), "{op:#010x}");
    }
}
