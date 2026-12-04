//! Thumb-state instructions. Opcodes come from
//! `llvm-mc -triple=thumbv5te -show-encoding`.

mod common;

use common::*;
use nds_arm::{Mode, Model};

const T: u32 = PROGRAM_BASE;

#[test]
fn shifts_by_immediate() {
    let cpu = thumb(0x0088, &[(1, 3)]); // lsls r0, r1, #2
    assert_eq!(cpu.reg(0), 12);
    let cpu = thumb(0x0808, &[(1, 0x8000_0000)]); // lsrs r0, r1, #32
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().c() && cpu.cpsr().z());
    let cpu = thumb(0x1008, &[(1, 0x8000_0000)]); // asrs r0, r1, #32
    assert_eq!(cpu.reg(0), 0xFFFF_FFFF);
}

#[test]
fn add_and_subtract() {
    assert_eq!(thumb(0x1888, &[(1, 2), (2, 3)]).reg(0), 5); // adds r0, r1, r2
    let cpu = thumb(0x1ec8, &[(1, 3)]); // subs r0, r1, #3
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().z() && cpu.cpsr().c());
}

#[test]
fn immediate_operations() {
    let cpu = thumb(0x20c8, &[(0, 1)]); // movs r0, #200
    assert_eq!(cpu.reg(0), 200);
    let cpu = thumb(0x2805, &[(0, 4)]); // cmp r0, #5
    assert!(cpu.cpsr().n() && !cpu.cpsr().c());
    assert_eq!(thumb(0x3001, &[(0, 0xFFFF_FFFF)]).reg(0), 0); // adds r0, #1
    assert_eq!(thumb(0x3801, &[(0, 1)]).reg(0), 0); // subs r0, #1
}

#[test]
fn alu_operations() {
    let rr = |op, a, b| thumb(op, &[(0, a), (1, b)]);
    assert_eq!(rr(0x4008, 0b1100, 0b1010).reg(0), 0b1000); // ands r0, r1
    assert_eq!(rr(0x4048, 0b1100, 0b1010).reg(0), 0b0110); // eors r0, r1
    assert_eq!(rr(0x4088, 1, 4).reg(0), 16); // lsls r0, r1
    assert_eq!(rr(0x40c8, 16, 4).reg(0), 1); // lsrs r0, r1
    assert_eq!(rr(0x4108, 0x8000_0000, 31).reg(0), 0xFFFF_FFFF); // asrs r0, r1
    assert_eq!(rr(0x41c8, 1, 1).reg(0), 0x8000_0000); // rors r0, r1
    assert_eq!(rr(0x4148, 1, 2).reg(0), 3); // adcs r0, r1 (C clear)
    assert_eq!(rr(0x4188, 5, 2).reg(0), 2); // sbcs r0, r1 (C clear: one more)
    assert!(rr(0x4208, 0b01, 0b10).cpsr().z()); // tst r0, r1
    assert_eq!(rr(0x4248, 0, 5).reg(0), (-5i32) as u32); // rsbs r0, r1, #0
    assert!(rr(0x4288, 3, 3).cpsr().z()); // cmp r0, r1
    assert!(rr(0x42c8, 1, 0xFFFF_FFFF).cpsr().z()); // cmn r0, r1
    assert_eq!(rr(0x4308, 0b01, 0b10).reg(0), 0b11); // orrs r0, r1
    assert_eq!(rr(0x4348, 6, 7).reg(0), 42); // muls r0, r1, r0
    assert_eq!(rr(0x4388, 0b11, 0b01).reg(0), 0b10); // bics r0, r1
    assert_eq!(rr(0x43c8, 0, 0).reg(0), 0xFFFF_FFFF); // mvns r0, r1
}

#[test]
fn register_shift_by_zero_keeps_value_and_carry() {
    let (cpu, _) = run_thumb(Model::Arm9, &[0x4088], 1, |cpu, _| {
        cpu.set_cpsr(THUMB_MODE | 1 << 29);
        cpu.set_reg(0, 7);
        cpu.set_reg(1, 0);
    }); // lsls r0, r1
    assert_eq!(cpu.reg(0), 7);
    assert!(cpu.cpsr().c());
}

#[test]
fn high_register_operations_leave_flags() {
    assert_eq!(thumb(0x4440, &[(0, 1), (8, 2)]).reg(0), 3); // add r0, r8
    assert_eq!(thumb(0x4480, &[(0, 1), (8, 2)]).reg(8), 3); // add r8, r0
    assert!(thumb(0x4580, &[(0, 2), (8, 2)]).cpsr().z()); // cmp r8, r0
    let cpu = thumb(0x4680, &[(0, 0)]); // mov r8, r0
    assert_eq!(cpu.reg(8), 0);
    assert!(!cpu.cpsr().z());
    assert_eq!(thumb(0x4678, &[]).reg(0), T + 4); // mov r0, pc
}

#[test]
fn writes_to_pc_stay_in_thumb() {
    let cpu = thumb(0x4487, &[(0, 0x11)]); // add pc, r0
    assert_eq!(cpu.pc(), T + 4 + 0x10);
    assert!(cpu.cpsr().thumb());
    let cpu = thumb(0x46f7, &[(14, 0x2001)]); // mov pc, lr
    assert_eq!(cpu.pc(), 0x2000);
    assert!(cpu.cpsr().thumb());
}

#[test]
fn bx_and_blx() {
    let cpu = thumb(0x4700, &[(0, 0x2000)]); // bx r0
    assert_eq!(cpu.pc(), 0x2000);
    assert!(!cpu.cpsr().thumb());
    let cpu = thumb(0x4780, &[(0, 0x2001)]); // blx r0
    assert_eq!((cpu.pc(), cpu.reg(14)), (0x2000, T + 3));
    assert!(cpu.cpsr().thumb());
    let (cpu, _) = thumb_on(Model::Arm7, 0x4780, &[(0, 0x2001)]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
    assert_eq!(cpu.reg(14), T + 2);
}

#[test]
fn pc_relative_load_and_address_use_an_aligned_pc() {
    // At T + 2 the PC reads T + 6, aligned down to T + 4.
    let (cpu, _) = run_thumb(Model::Arm9, &[0x46c0, 0x4801], 2, |_, bus| {
        bus.set_word(T + 8, 0xCAFE);
    }); // nop (mov r8, r8) ; ldr r0, [pc, #4]
    assert_eq!(cpu.reg(0), 0xCAFE);
    let (cpu, _) = run_thumb(Model::Arm9, &[0x46c0, 0xa002], 2, |_, _| {}); // adr r0, #8
    assert_eq!(cpu.reg(0), T + 4 + 8);
    assert_eq!(thumb(0xa802, &[(13, 0x100)]).reg(0), 0x108); // add r0, sp, #8
}

#[test]
fn register_offset_transfers() {
    let data = |op, regs: &[(usize, u32)]| {
        run_thumb(Model::Arm9, &[op], 1, |cpu, bus| {
            bus.set_word(DATA_BASE, 0x8180_7F7E);
            cpu.set_reg(1, DATA_BASE);
            for &(r, v) in regs {
                cpu.set_reg(r, v);
            }
        })
    };
    assert_eq!(data(0x5888, &[(2, 0)]).0.reg(0), 0x8180_7F7E); // ldr r0, [r1, r2]
    assert_eq!(data(0x5c88, &[(2, 3)]).0.reg(0), 0x81); // ldrb r0, [r1, r2]
    assert_eq!(data(0x5a88, &[(2, 2)]).0.reg(0), 0x8180); // ldrh r0, [r1, r2]
    assert_eq!(data(0x5688, &[(2, 3)]).0.reg(0), 0xFFFF_FF81); // ldrsb r0, [r1, r2]
    assert_eq!(data(0x5e88, &[(2, 2)]).0.reg(0), 0xFFFF_8180); // ldrsh r0, [r1, r2]
    let (_, bus) = data(0x5088, &[(0, 7), (2, 4)]); // str r0, [r1, r2]
    assert_eq!(bus.word(DATA_BASE + 4), 7);
    let (_, bus) = data(0x5488, &[(0, 0x1FF), (2, 0)]); // strb r0, [r1, r2]
    assert_eq!(bus.word(DATA_BASE), 0x8180_7FFF);
    let (_, bus) = data(0x5288, &[(0, 0x1234), (2, 2)]); // strh r0, [r1, r2]
    assert_eq!(bus.word(DATA_BASE), 0x1234_7F7E);
}

#[test]
fn immediate_offset_transfers() {
    let run = |op, r0| {
        run_thumb(Model::Arm9, &[op], 1, |cpu, bus| {
            bus.set_word(DATA_BASE, 0x4433_2211);
            bus.set_word(DATA_BASE + 4, 0x8877_6655);
            cpu.set_reg(0, r0);
            cpu.set_reg(1, DATA_BASE);
            cpu.set_reg(13, DATA_BASE);
        })
    };
    assert_eq!(run(0x6848, 0).0.reg(0), 0x8877_6655); // ldr r0, [r1, #4]
    assert_eq!(run(0x7848, 0).0.reg(0), 0x22); // ldrb r0, [r1, #1]
    assert_eq!(run(0x8848, 0).0.reg(0), 0x4433); // ldrh r0, [r1, #2]
    assert_eq!(run(0x9802, 0).0.reg(0), 0); // ldr r0, [sp, #8]
    assert_eq!(run(0x6048, 9).1.word(DATA_BASE + 4), 9); // str r0, [r1, #4]
    assert_eq!(run(0x7048, 0xAB).1.word(DATA_BASE), 0x4433_AB11); // strb r0, [r1, #1]
    assert_eq!(run(0x8048, 0xBEEF).1.word(DATA_BASE), 0xBEEF_2211); // strh r0, [r1, #2]
    assert_eq!(run(0x9002, 5).1.word(DATA_BASE + 8), 5); // str r0, [sp, #8]
}

#[test]
fn stack_pointer_adjustment() {
    assert_eq!(thumb(0xb004, &[(13, 0x100)]).reg(13), 0x110); // add sp, #16
    assert_eq!(thumb(0xb084, &[(13, 0x100)]).reg(13), 0xF0); // sub sp, #16
}

#[test]
fn push_and_pop() {
    let (cpu, bus) = run_thumb(Model::Arm9, &[0xb503], 1, |cpu, _| {
        cpu.set_reg(0, 1);
        cpu.set_reg(1, 2);
        cpu.set_reg(14, 0x3001);
        cpu.set_reg(13, DATA_BASE + 12);
    }); // push {r0, r1, lr}
    assert_eq!(cpu.reg(13), DATA_BASE);
    assert_eq!(
        [bus.word(DATA_BASE), bus.word(DATA_BASE + 4), bus.word(DATA_BASE + 8)],
        [1, 2, 0x3001]
    );
    // pop {r0, r1, pc} to an ARM address: interworks on the ARM9 only.
    let pop = |model| {
        run_thumb(model, &[0xbd03], 1, |cpu, bus| {
            cpu.set_reg(13, DATA_BASE);
            bus.set_word(DATA_BASE + 8, 0x3000);
        })
        .0
    };
    let cpu = pop(Model::Arm9);
    assert_eq!((cpu.pc(), cpu.cpsr().thumb(), cpu.reg(13)), (0x3000, false, DATA_BASE + 12));
    let cpu = pop(Model::Arm7);
    assert_eq!((cpu.pc(), cpu.cpsr().thumb()), (0x3000, true));
}

#[test]
fn ldmia_and_stmia() {
    let (cpu, _) = run_thumb(Model::Arm9, &[0xc806], 1, |cpu, bus| {
        cpu.set_reg(0, DATA_BASE);
        bus.set_word(DATA_BASE, 5);
        bus.set_word(DATA_BASE + 4, 6);
    }); // ldmia r0!, {r1, r2}
    assert_eq!((cpu.reg(1), cpu.reg(2), cpu.reg(0)), (5, 6, DATA_BASE + 8));
    // ldmia r0, {r0, r1}: base in the list, no writeback on either core.
    for model in [Model::Arm7, Model::Arm9] {
        let (cpu, _) = run_thumb(model, &[0xc803], 1, |cpu, bus| {
            cpu.set_reg(0, DATA_BASE);
            bus.set_word(DATA_BASE, 0xAA);
        });
        assert_eq!(cpu.reg(0), 0xAA);
    }
    // stmia r1!, {r0, r1}: base not first: ARMv4 stores the new base.
    let stm = |model| {
        run_thumb(model, &[0xc103], 1, |cpu, _| cpu.set_reg(1, DATA_BASE)).1.word(DATA_BASE + 4)
    };
    assert_eq!(stm(Model::Arm7), DATA_BASE + 8);
    assert_eq!(stm(Model::Arm9), DATA_BASE);
}

#[test]
fn conditional_and_unconditional_branches() {
    let (cpu, _) = run_thumb(Model::Arm9, &[0xd002], 1, |cpu, _| {
        cpu.set_cpsr(THUMB_MODE | 1 << 30);
    }); // beq #4
    assert_eq!(cpu.pc(), T + 4 + 4);
    assert_eq!(thumb(0xd002, &[]).pc(), T + 2); // not taken
    assert_eq!(thumb(0xd102, &[]).pc(), T + 8); // bne #4
    assert_eq!(thumb(0xe7fe, &[]).pc(), T); // b #-4: a branch to itself
}

#[test]
fn bl_and_blx_pairs() {
    let (cpu, _) = run_thumb(Model::Arm9, &[0xf001, 0xf800], 2, |_, _| {}); // bl #0x1000
    assert_eq!(cpu.pc(), T + 4 + 0x1000);
    assert_eq!(cpu.reg(14), (T + 4) | 1);
    assert!(cpu.cpsr().thumb());
    let (cpu, _) = run_thumb(Model::Arm9, &[0xf001, 0xe800], 2, |_, _| {}); // blx #0x1000
    assert_eq!(cpu.pc(), (T + 4 + 0x1000) & !3);
    assert!(!cpu.cpsr().thumb());
    let (cpu, _) = run_thumb(Model::Arm7, &[0xf001, 0xe800], 2, |_, _| {});
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
}

#[test]
fn swi_and_bkpt() {
    let cpu = thumb(0xdf05, &[]); // svc #5
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Supervisor));
    assert!(!cpu.cpsr().thumb());
    assert_eq!(cpu.reg(14), T + 2);
    assert!(cpu.spsr().unwrap().thumb());
    let cpu = thumb(0xbe01, &[]); // bkpt #1
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Abort));
    let (cpu, _) = thumb_on(Model::Arm7, 0xbe01, &[]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
}

#[test]
fn irq_in_thumb_state_returns_to_the_right_instruction() {
    // The handler at 0x18 returns with `subs pc, lr, #4` (ARM).
    let (mut cpu, mut bus) = run_thumb(Model::Arm7, &[0x2001, 0x2102], 0, |_, bus| {
        bus.set_word(0x18, 0xe25e_f004);
    }); // movs r0, #1 ; movs r1, #2
    cpu.step(&mut bus).unwrap();
    cpu.set_irq_line(true);
    cpu.step(&mut bus).unwrap();
    cpu.set_irq_line(false);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), T + 2);
    assert!(cpu.cpsr().thumb());
    cpu.step(&mut bus).unwrap();
    assert_eq!((cpu.reg(0), cpu.reg(1)), (1, 2));
}
