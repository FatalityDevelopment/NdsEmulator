//! `Arm::run`: batches of instructions and where they stop.

mod common;

use common::{PROGRAM_BASE, TestBus, setup};
use nds_arm::{Bus, Cp15, Model};

/// `add r0, r0, #1`.
const ADD: u32 = 0xE280_0001;
/// `svc #0`.
const SVC: u32 = 0xEF00_0000;
/// `str r0, [r1]`.
const STR: u32 = 0xE581_0000;
/// `mcr p15, 0, r0, c7, c0, 4`: wait for interrupt.
const HALT: u32 = 0xEE07_0F90;

#[test]
fn runs_the_count_it_is_given() {
    let (mut cpu, mut bus) = setup(Model::Arm9, &[ADD; 8]);
    assert_eq!(cpu.run(&mut bus, 5), 5);
    assert_eq!(cpu.reg(0), 5);
    assert_eq!(cpu.pc(), PROGRAM_BASE + 20);
    assert_eq!(cpu.cycles(), 5);
}

#[test]
fn stops_after_entering_an_exception() {
    for (model, vector) in [(Model::Arm9, 0xFFFF_0008), (Model::Arm7, 0x08)] {
        let (mut cpu, mut bus) = setup(model, &[ADD, SVC, ADD]);
        assert_eq!(cpu.run(&mut bus, 10), 2, "{model:?}");
        assert_eq!(cpu.pc(), vector);
        assert_eq!(cpu.reg(0), 1);
    }
}

#[test]
fn stops_at_a_halt_and_waits_for_an_irq() {
    let (mut cpu, mut bus) = setup(Model::Arm9, &[HALT, ADD, ADD]);
    assert_eq!(cpu.run(&mut bus, 10), 1);
    assert!(cpu.is_halted());
    assert_eq!(cpu.run(&mut bus, 10), 0, "halted with the IRQ line low");
    // IRQs are masked: the line ends the halt without taking the IRQ.
    cpu.set_cpsr(cpu.cpsr().0 | 0x80);
    cpu.set_irq_line(true);
    assert_eq!(cpu.run(&mut bus, 2), 2);
    assert_eq!(cpu.reg(0), 2);
}

/// A bus that asks the run to stop after any write, and records the
/// instruction counts `clock` hears.
struct StopOnWrite {
    ram: TestBus,
    wrote: bool,
    clocks: Vec<u64>,
}

impl Bus for StopOnWrite {
    fn read8(&mut self, addr: u32) -> u8 {
        self.ram.read8(addr)
    }
    fn read16(&mut self, addr: u32) -> u16 {
        self.ram.read16(addr)
    }
    fn read32(&mut self, addr: u32) -> u32 {
        self.ram.read32(addr)
    }
    fn write8(&mut self, addr: u32, value: u8) {
        self.wrote = true;
        self.ram.write8(addr, value);
    }
    fn write16(&mut self, addr: u32, value: u16) {
        self.wrote = true;
        self.ram.write16(addr, value);
    }
    fn write32(&mut self, addr: u32, value: u32) {
        self.wrote = true;
        self.ram.write32(addr, value);
    }
    fn tcm_changed(&mut self, _: &Cp15) {}
    fn clock(&mut self, instructions: u64) {
        self.clocks.push(instructions);
    }
    fn should_stop(&mut self) -> bool {
        std::mem::take(&mut self.wrote)
    }
}

#[test]
fn stops_when_the_bus_asks() {
    let (mut cpu, ram) = setup(Model::Arm7, &[ADD, ADD, STR, ADD, ADD]);
    let mut bus = StopOnWrite { ram, wrote: false, clocks: Vec::new() };
    cpu.set_reg(1, 0x100);
    assert_eq!(cpu.run(&mut bus, 10), 3);
    assert_eq!(bus.ram.word(0x100), 2);
    assert_eq!(bus.clocks, [0, 1, 2]);
    assert_eq!(cpu.run(&mut bus, 2), 2);
    assert_eq!(cpu.reg(0), 4);
}
