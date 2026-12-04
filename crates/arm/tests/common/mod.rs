//! Shared helpers for the CPU tests: a flat RAM bus and program setup.

#![allow(dead_code, unreachable_pub)]

use nds_arm::{Arm, Bus, Model};

/// Where test programs are loaded.
pub const PROGRAM_BASE: u32 = 0x1000;
/// Free memory for load/store tests.
pub const DATA_BASE: u32 = 0x8000;
const RAM_SIZE: usize = 1 << 20;

/// 1 MiB of little-endian RAM at address 0, mirrored over the address space.
pub struct TestBus {
    ram: Vec<u8>,
}

impl TestBus {
    pub fn new() -> Self {
        Self { ram: vec![0; RAM_SIZE] }
    }

    fn at(addr: u32) -> usize {
        addr as usize & (RAM_SIZE - 1)
    }

    pub fn word(&self, addr: u32) -> u32 {
        let a = Self::at(addr);
        u32::from_le_bytes(self.ram[a..a + 4].try_into().unwrap())
    }

    pub fn set_word(&mut self, addr: u32, value: u32) {
        let a = Self::at(addr);
        self.ram[a..a + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn byte(&self, addr: u32) -> u8 {
        self.ram[Self::at(addr)]
    }
}

impl Bus for TestBus {
    fn read8(&mut self, addr: u32) -> u8 {
        self.ram[Self::at(addr)]
    }
    fn read16(&mut self, addr: u32) -> u16 {
        assert_eq!(addr & 1, 0, "misaligned read16 reached the bus");
        let a = Self::at(addr);
        u16::from_le_bytes([self.ram[a], self.ram[a + 1]])
    }
    fn read32(&mut self, addr: u32) -> u32 {
        assert_eq!(addr & 3, 0, "misaligned read32 reached the bus");
        self.word(addr)
    }
    fn write8(&mut self, addr: u32, value: u8) {
        self.ram[Self::at(addr)] = value;
    }
    fn write16(&mut self, addr: u32, value: u16) {
        assert_eq!(addr & 1, 0, "misaligned write16 reached the bus");
        let a = Self::at(addr);
        self.ram[a..a + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn write32(&mut self, addr: u32, value: u32) {
        assert_eq!(addr & 3, 0, "misaligned write32 reached the bus");
        self.set_word(addr, value);
    }
}

/// System mode, ARM state, IRQs enabled.
pub const SYSTEM_MODE: u32 = 0x1F;

/// A core of `model` in System mode with `program` at `PROGRAM_BASE`.
pub fn setup(model: Model, program: &[u32]) -> (Arm, TestBus) {
    let mut bus = TestBus::new();
    for (i, &word) in program.iter().enumerate() {
        bus.set_word(PROGRAM_BASE + 4 * i as u32, word);
    }
    let mut cpu = Arm::new(model);
    cpu.set_cpsr(SYSTEM_MODE);
    cpu.set_reg(15, PROGRAM_BASE);
    (cpu, bus)
}

/// `setup`, then `prepare`, then `steps` instructions.
pub fn run_with(
    model: Model,
    program: &[u32],
    steps: usize,
    prepare: impl FnOnce(&mut Arm, &mut TestBus),
) -> (Arm, TestBus) {
    let (mut cpu, mut bus) = setup(model, program);
    prepare(&mut cpu, &mut bus);
    for _ in 0..steps {
        cpu.step(&mut bus).expect("instruction should be implemented");
    }
    (cpu, bus)
}

/// Runs one instruction on the ARM9 with registers preset as `(index, value)`.
pub fn exec(op: u32, regs: &[(usize, u32)]) -> Arm {
    exec_on(Model::Arm9, op, regs).0
}

/// Runs one instruction on `model` with preset registers.
pub fn exec_on(model: Model, op: u32, regs: &[(usize, u32)]) -> (Arm, TestBus) {
    run_with(model, &[op], 1, |cpu, _| {
        for &(r, v) in regs {
            cpu.set_reg(r, v);
        }
    })
}

/// System mode with the T bit: Thumb state.
pub const THUMB_MODE: u32 = SYSTEM_MODE | 1 << 5;

/// A core of `model` in Thumb state with the halfwords of `program` at
/// `PROGRAM_BASE`, run through `prepare` and then `steps` instructions.
pub fn run_thumb(
    model: Model,
    program: &[u16],
    steps: usize,
    prepare: impl FnOnce(&mut Arm, &mut TestBus),
) -> (Arm, TestBus) {
    let mut bus = TestBus::new();
    for (i, &half) in program.iter().enumerate() {
        let addr = PROGRAM_BASE + 2 * i as u32;
        bus.write16(addr, half);
    }
    let mut cpu = Arm::new(model);
    cpu.set_cpsr(THUMB_MODE);
    cpu.set_reg(15, PROGRAM_BASE);
    prepare(&mut cpu, &mut bus);
    for _ in 0..steps {
        cpu.step(&mut bus).expect("instruction should be implemented");
    }
    (cpu, bus)
}

/// One Thumb instruction on the ARM9 with preset registers.
pub fn thumb(op: u16, regs: &[(usize, u32)]) -> Arm {
    thumb_on(Model::Arm9, op, regs).0
}

/// One Thumb instruction on `model` with preset registers.
pub fn thumb_on(model: Model, op: u16, regs: &[(usize, u32)]) -> (Arm, TestBus) {
    run_thumb(model, &[op], 1, |cpu, _| {
        for &(r, v) in regs {
            cpu.set_reg(r, v);
        }
    })
}
