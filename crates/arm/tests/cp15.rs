//! CP15 access through MRC/MCR, and halting.

mod common;

use common::*;
use nds_arm::{Arm, Bus, Cp15, MAIN_ID, Mode, Model, TCM_SIZE};

/// A bus that records TCM remaps.
struct RemapBus {
    ram: TestBus,
    remaps: Vec<(u32, u32, bool)>,
}

impl Bus for RemapBus {
    fn read8(&mut self, a: u32) -> u8 {
        self.ram.read8(a)
    }
    fn read16(&mut self, a: u32) -> u16 {
        self.ram.read16(a)
    }
    fn read32(&mut self, a: u32) -> u32 {
        self.ram.read32(a)
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.ram.write8(a, v);
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.ram.write16(a, v);
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.ram.write32(a, v);
    }
    fn tcm_changed(&mut self, cp15: &Cp15) {
        self.remaps.push((cp15.dtcm_base(), cp15.dtcm_size(), cp15.dtcm_enabled()));
    }
}

fn run_remap(program: &[u32], regs: &[(usize, u32)]) -> (Arm, RemapBus) {
    let (mut cpu, ram) = setup(Model::Arm9, program);
    let mut bus = RemapBus { ram, remaps: Vec::new() };
    for &(r, v) in regs {
        cpu.set_reg(r, v);
    }
    for _ in program {
        cpu.step(&mut bus);
    }
    (cpu, bus)
}

#[test]
fn identification_registers() {
    assert_eq!(exec(0xee10_0f10, &[]).reg(0), MAIN_ID); // mrc p15, 0, r0, c0, c0, 0
    assert_eq!(exec(0xee10_0f50, &[]).reg(0), TCM_SIZE); // mrc p15, 0, r0, c0, c0, 2
}

#[test]
fn control_register_moves_the_vectors() {
    // mcr p15, 0, r0, c1, c0, 0 ; mrc p15, 0, r1, c1, c0, 0
    let (cpu, _) = run_with(Model::Arm9, &[0xee01_0f10, 0xee11_1f10], 2, |cpu, _| {
        cpu.set_reg(0, 0x0005_0000); // DTCM and ITCM on, low vectors
    });
    assert_eq!(cpu.reg(1), 0x0005_0078);
    assert_eq!(cpu.vector_base(), 0);
    assert!(cpu.cp15().dtcm_enabled() && cpu.cp15().itcm_enabled());
}

#[test]
fn tcm_writes_notify_the_bus() {
    // mcr p15, 0, r0, c9, c1, 0 ; mcr p15, 0, r1, c1, c0, 0
    let (cpu, bus) = run_remap(&[0xee09_0f11, 0xee01_1f10], &[(0, 0x0300_000A), (1, 0x0001_0000)]);
    assert_eq!(cpu.cp15().dtcm_base(), 0x0300_0000);
    assert_eq!(bus.remaps, [(0x0300_0000, 0x4000, false), (0x0300_0000, 0x4000, true)]);
}

#[test]
fn itcm_region_sets_the_itcm_size() {
    let (cpu, _) = run_remap(&[0xee09_0f31], &[(0, 0x20)]); // mcr p15, 0, r0, c9, c1, 1
    assert_eq!(cpu.cp15().itcm_size(), 32 << 20);
}

#[test]
fn permissions_read_back_in_both_layouts() {
    // mcr p15, 0, r0, c5, c0, 0 ; mrc p15, 0, r1, c5, c0, 2
    let (cpu, _) = run_with(Model::Arm9, &[0xee05_0f10, 0xee15_1f50], 2, |cpu, _| {
        cpu.set_reg(0, 0b11_01);
    });
    assert_eq!(cpu.reg(1), 0x31);
}

#[test]
fn mrc_to_pc_sets_the_flags() {
    // mrc p15, 0, APSR_nzcv, c0, c0, 0: Main ID 0x41... → only Z set.
    let cpu = exec(0xee10_ff10, &[]);
    assert!(cpu.cpsr().z() && !cpu.cpsr().n() && !cpu.cpsr().c() && !cpu.cpsr().v());
    assert_eq!(cpu.pc(), PROGRAM_BASE + 4);
}

#[test]
fn wait_for_interrupt_halts_until_irq() {
    for op in [0xee07_0f90, 0xee07_0f58] {
        // mcr p15, 0, r0, c7, c0, 4 / c7, c8, 2 ; then mov r0, #1
        let (mut cpu, mut bus) = setup(Model::Arm9, &[op, 0xe3a0_0001]);
        cpu.set_cpsr(SYSTEM_MODE | 1 << 7); // IRQs masked: wakes without the IRQ
        cpu.step(&mut bus);
        assert!(cpu.is_halted());
        cpu.step(&mut bus);
        assert_eq!((cpu.pc(), cpu.reg(0)), (PROGRAM_BASE + 4, 0));
        cpu.set_irq_line(true);
        cpu.step(&mut bus);
        assert!(!cpu.is_halted());
        assert_eq!(cpu.reg(0), 1);
    }
}

#[test]
fn arm7_halt_waits_for_irq() {
    let (mut cpu, mut bus) = setup(Model::Arm7, &[0xe3a0_0001]); // mov r0, #1
    bus.set_word(0x18, 0xe3a0_1002); // IRQ vector: mov r1, #2
    cpu.halt();
    cpu.step(&mut bus);
    assert_eq!(cpu.reg(0), 0);
    cpu.set_irq_line(true);
    cpu.step(&mut bus);
    assert_eq!((cpu.cpsr().mode(), cpu.pc()), (Some(Mode::Irq), 0x18));
}

#[test]
fn cp15_is_privileged_and_arm9_only() {
    let (cpu, _) = run_with(Model::Arm9, &[0xee10_0f10], 1, |cpu, _| cpu.set_cpsr(0x10));
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
    let (cpu, _) = exec_on(Model::Arm7, 0xee10_0f10, &[]);
    assert_eq!(cpu.cpsr().mode(), Some(Mode::Undefined));
}

#[test]
fn other_coprocessor_instructions_are_undefined() {
    // mcr p14, ... ; ldc p15, c0, [r0] ; cdp p15, ...
    for op in [0xee00_0e10, 0xed90_0f00, 0xee00_0f00] {
        assert_eq!(exec(op, &[]).cpsr().mode(), Some(Mode::Undefined), "{op:#010x}");
    }
}
