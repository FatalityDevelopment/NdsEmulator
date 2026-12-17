//! CPU state: the register file with its mode banks, the status registers,
//! the step loop and exception entry.
//!
//! `r[15]` holds the address of the next instruction between steps. While
//! an instruction executes it reads as that instruction's address + 8 (ARM)
//! or + 4 (Thumb), as the pipeline makes it on hardware. Handlers that
//! change the flow call [`Arm::branch`] or [`Arm::branch_exchange`], never
//! write `r[15]` directly.

use std::fmt;

use crate::{
    Bus,
    cp15::{Cp15, Effect},
    psr::{Mode, Psr, bits},
};

/// Which processor this core is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// ARM946E-S, ARMv5TE: the DS's main CPU.
    Arm9,
    /// ARM7TDMI, ARMv4T: the DS's sub CPU.
    Arm7,
}

/// The CPU exceptions, with their vector offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exception {
    /// Vector `0x00`, Supervisor mode.
    Reset,
    /// Vector `0x04`, Undefined mode.
    Undefined,
    /// Vector `0x08`, Supervisor mode.
    SoftwareInterrupt,
    /// Vector `0x0C`, Abort mode (also BKPT).
    PrefetchAbort,
    /// Vector `0x10`, Abort mode.
    DataAbort,
    /// Vector `0x18`, IRQ mode.
    Irq,
    /// Vector `0x1C`, FIQ mode.
    Fiq,
}

impl Exception {
    fn vector(self) -> u32 {
        match self {
            Self::Reset => 0x00,
            Self::Undefined => 0x04,
            Self::SoftwareInterrupt => 0x08,
            Self::PrefetchAbort => 0x0C,
            Self::DataAbort => 0x10,
            Self::Irq => 0x18,
            Self::Fiq => 0x1C,
        }
    }

    fn mode(self) -> Mode {
        match self {
            Self::Reset | Self::SoftwareInterrupt => Mode::Supervisor,
            Self::Undefined => Mode::Undefined,
            Self::PrefetchAbort | Self::DataAbort => Mode::Abort,
            Self::Irq => Mode::Irq,
            Self::Fiq => Mode::Fiq,
        }
    }
}

/// One ARM core.
#[derive(Clone)]
pub struct Arm {
    pub(crate) model: Model,
    /// The visible registers of the current mode.
    pub(crate) r: [u32; 16],
    pub(crate) cpsr: Psr,
    /// Banked R8–R12 of User/System (index 0) and FIQ (index 1).
    hi_regs: [[u32; 5]; 2],
    /// Banked R13–R14 per bank (see `Mode::bank`).
    sp_lr: [[u32; 2]; 6],
    /// SPSR per bank; index 0 (User/System) has none and is never read.
    spsr: [Psr; 6],
    /// Set by a handler that changed the flow, so `step` does not advance.
    branched: bool,
    /// Set by exception entry and halts, so [`Arm::run`] returns to the
    /// system (for the HLE BIOS at the SWI vector, or to wait).
    stop_run: bool,
    /// Where the exception vectors are (CP15 selects 0 or `0xFFFF_0000` on
    /// the ARM9; the ARM7's are at 0).
    vector_base: u32,
    irq_line: bool,
    /// Waiting for an interrupt (CP15 on the ARM9, HALTCNT on the ARM7).
    halted: bool,
    /// The ARM9's system control coprocessor; unused on the ARM7.
    cp15: Cp15,
    /// Instructions executed.
    cycles: u64,
}

impl fmt::Debug for Arm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arm")
            .field("model", &self.model)
            .field("r", &self.r)
            .field("cpsr", &format_args!("{:#010x}", self.cpsr.0))
            .finish_non_exhaustive()
    }
}

impl Arm {
    /// A core in its reset state: Supervisor mode, IRQs and FIQs disabled,
    /// ARM state, executing from the reset vector (`0xFFFF_0000` on the
    /// ARM9, whose CP15 starts with high vectors; 0 on the ARM7).
    #[must_use]
    pub fn new(model: Model) -> Self {
        let vector_base = match model {
            Model::Arm9 => 0xFFFF_0000,
            Model::Arm7 => 0,
        };
        let mut cpu = Self {
            model,
            r: [0; 16],
            cpsr: Psr(Mode::Supervisor.bits() | bits::I | bits::F),
            hi_regs: [[0; 5]; 2],
            sp_lr: [[0; 2]; 6],
            spsr: [Psr::default(); 6],
            branched: false,
            stop_run: false,
            vector_base,
            irq_line: false,
            halted: false,
            cp15: Cp15::new(),
            cycles: 0,
        };
        cpu.r[15] = vector_base;
        cpu
    }

    // ── State access ────────────────────────────────────────────────────

    /// Which processor this is.
    #[must_use]
    pub fn model(&self) -> Model {
        self.model
    }

    /// Whether ARMv5TE behaviour applies (the ARM9).
    #[inline]
    pub(crate) fn v5(&self) -> bool {
        self.model == Model::Arm9
    }

    /// A register of the current mode. R15 is the next instruction's address.
    #[must_use]
    pub fn reg(&self, index: usize) -> u32 {
        self.r[index]
    }

    /// Sets a register of the current mode. Setting R15 jumps there (bit 0
    /// is ignored; the state does not change).
    pub fn set_reg(&mut self, index: usize, value: u32) {
        self.r[index] = if index == 15 { value & !1 } else { value };
    }

    /// The address of the next instruction.
    #[must_use]
    pub fn pc(&self) -> u32 {
        self.r[15]
    }

    /// The current program status register.
    #[must_use]
    pub fn cpsr(&self) -> Psr {
        self.cpsr
    }

    /// Writes the whole CPSR, switching register banks if the mode changes.
    pub fn set_cpsr(&mut self, value: u32) {
        self.switch_mode(value & bits::MODE);
        self.cpsr = Psr(value);
    }

    /// The current mode's SPSR, or `None` in User and System mode.
    #[must_use]
    pub fn spsr(&self) -> Option<Psr> {
        let bank = Mode::bank(self.cpsr.0);
        (bank != 0).then_some(self.spsr[bank])
    }

    /// Sets the current mode's SPSR; ignored in User and System mode.
    pub fn set_spsr(&mut self, value: u32) {
        let bank = Mode::bank(self.cpsr.0);
        if bank != 0 {
            self.spsr[bank] = Psr(value);
        }
    }

    /// Instructions executed so far. Real cycle timing (bus waitstates,
    /// internal cycles) is not modelled yet: each instruction counts as one.
    #[must_use]
    pub fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Where the exception vectors start (`0` or `0xFFFF_0000`).
    #[must_use]
    pub fn vector_base(&self) -> u32 {
        self.vector_base
    }

    /// Moves the exception vectors (CP15 control register bit 13 on the ARM9).
    pub fn set_vector_base(&mut self, base: u32) {
        self.vector_base = base;
    }

    /// Stops executing until the IRQ line goes high (the ARM7's HALTCNT;
    /// the ARM9 halts itself through CP15).
    pub fn halt(&mut self) {
        self.halted = true;
        self.stop_run = true;
    }

    /// Ends a halt. The system calls it when an enabled interrupt is
    /// requested (IE AND IF), which wakes the CPU even with IME or CPSR.I
    /// keeping the IRQ itself from being taken.
    pub fn wake(&mut self) {
        self.halted = false;
    }

    /// Whether the CPU waits for an interrupt. `step` does nothing while it
    /// does; the system skips the time to its next event.
    #[must_use]
    pub fn is_halted(&self) -> bool {
        self.halted
    }

    /// The ARM9's CP15 registers.
    #[must_use]
    pub fn cp15(&self) -> &Cp15 {
        &self.cp15
    }

    /// Writes a CP15 register as MCR would, applying its effects (vector
    /// base, TCM remapping, halt). Direct boot uses it to set up what the
    /// BIOS leaves behind.
    pub fn write_cp15<B: Bus>(&mut self, bus: &mut B, crn: u32, crm: u32, opc2: u32, value: u32) {
        match self.cp15.write(crn, crm, opc2, value) {
            Effect::None => {}
            Effect::Halt => self.halt(),
            Effect::Remap => {
                self.vector_base = self.cp15.vector_base();
                bus.tcm_changed(&self.cp15);
            }
        }
    }

    /// Drives the IRQ input. While it is high and CPSR.I is clear, the next
    /// `step` takes the interrupt instead of executing an instruction. It
    /// also ends a halt, whatever CPSR.I says.
    pub fn set_irq_line(&mut self, high: bool) {
        self.irq_line = high;
    }

    // ── Mode banking ────────────────────────────────────────────────────

    /// Swaps the banked registers for a mode change. Does not touch CPSR.
    pub(crate) fn switch_mode(&mut self, new_mode: u32) {
        let old = Mode::bank(self.cpsr.0);
        let new = Mode::bank(new_mode);
        if old == new {
            return;
        }
        // R8–R12 are banked only between FIQ and everything else.
        let (old_hi, new_hi) = (usize::from(old == 1), usize::from(new == 1));
        if old_hi != new_hi {
            self.hi_regs[old_hi].copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(&self.hi_regs[new_hi]);
        }
        self.sp_lr[old] = [self.r[13], self.r[14]];
        [self.r[13], self.r[14]] = self.sp_lr[new];
    }

    /// A User-mode register, whatever the current mode (LDM/STM with `^`).
    pub(crate) fn user_reg(&self, index: usize) -> u32 {
        let bank = Mode::bank(self.cpsr.0);
        match index {
            8..=12 if bank == 1 => self.hi_regs[0][index - 8],
            13 | 14 if bank != 0 => self.sp_lr[0][index - 13],
            _ => self.r[index],
        }
    }

    /// Writes a User-mode register, whatever the current mode.
    pub(crate) fn set_user_reg(&mut self, index: usize, value: u32) {
        let bank = Mode::bank(self.cpsr.0);
        match index {
            8..=12 if bank == 1 => self.hi_regs[0][index - 8] = value,
            13 | 14 if bank != 0 => self.sp_lr[0][index - 13] = value,
            _ => self.r[index] = value,
        }
    }

    /// Copies the SPSR to the CPSR (exception return). Without an SPSR
    /// (User/System mode) the result is unpredictable; the CPSR is kept.
    pub(crate) fn restore_cpsr(&mut self) {
        if let Some(spsr) = self.spsr() {
            self.set_cpsr(spsr.0);
        }
    }

    // ── Control flow ────────────────────────────────────────────────────

    /// Jumps within the current state.
    #[inline]
    pub(crate) fn branch(&mut self, target: u32) {
        let align = if self.cpsr.thumb() { !1 } else { !3 };
        self.r[15] = target & align;
        self.branched = true;
    }

    /// Jumps and selects the state from bit 0 (BX, BLX and, on ARMv5,
    /// loads into PC).
    #[inline]
    pub(crate) fn branch_exchange(&mut self, target: u32) {
        self.cpsr.set(bits::T, target & 1 != 0);
        self.branch(target);
    }

    /// Writes a data-processing or load result to a register. A write to
    /// R15 jumps; `interwork` selects bit 0 as the state (ARMv5 loads).
    #[inline]
    pub(crate) fn write_result(&mut self, rd: usize, value: u32, interwork: bool) {
        if rd == 15 {
            if interwork { self.branch_exchange(value) } else { self.branch(value) }
        } else {
            self.r[rd] = value;
        }
    }

    /// Enters an exception. `return_address` goes to the new mode's LR.
    pub fn raise(&mut self, exception: Exception, return_address: u32) {
        let old = self.cpsr;
        self.switch_mode(exception.mode().bits());
        let mut cpsr = (old.0 & !(bits::MODE | bits::T)) | exception.mode().bits() | bits::I;
        if matches!(exception, Exception::Reset | Exception::Fiq) {
            cpsr |= bits::F;
        }
        self.cpsr = Psr(cpsr);
        self.spsr[Mode::bank(cpsr)] = old;
        self.r[14] = return_address;
        self.r[15] = self.vector_base.wrapping_add(exception.vector());
        self.branched = true;
        self.stop_run = true;
    }

    /// Raises the undefined-instruction exception for the instruction at
    /// `pc` (LR = the next instruction).
    pub(crate) fn undefined(&mut self, pc: u32) {
        let size = if self.cpsr.thumb() { 2 } else { 4 };
        self.raise(Exception::Undefined, pc.wrapping_add(size));
    }

    // ── Execution ───────────────────────────────────────────────────────

    /// Runs up to `count` instructions (an IRQ taken counts as one) and
    /// returns how many ran. It returns early, after the instruction that
    /// caused it, when the core halts or enters an exception, or when the
    /// bus [asks](Bus::should_stop). The loop is the same as calling
    /// [`Arm::step`] `count` times; it exists so a long run does not pay a
    /// call per instruction.
    pub fn run<B: Bus>(&mut self, bus: &mut B, count: u64) -> u64 {
        if self.halted {
            if !self.irq_line {
                return 0;
            }
            self.halted = false;
        }
        self.stop_run = false;
        let mut done = 0;
        while done < count {
            bus.clock(done);
            self.execute(bus);
            done += 1;
            if self.stop_run | bus.should_stop() {
                break;
            }
        }
        self.cycles += done;
        done
    }

    /// Executes one instruction, or takes a pending IRQ. Does nothing
    /// while halted and the IRQ line is low.
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        if self.halted {
            if !self.irq_line {
                return;
            }
            self.halted = false;
        }
        self.execute(bus);
        self.cycles += 1;
    }

    /// One instruction or IRQ entry on a running core.
    #[inline(always)]
    fn execute<B: Bus>(&mut self, bus: &mut B) {
        if self.irq_line && !self.cpsr.irq_disabled() {
            // LR_irq = next instruction + 4, so `SUBS pc, lr, #4` returns.
            self.raise(Exception::Irq, self.r[15].wrapping_add(4));
            self.branched = false;
            return;
        }
        let pc = self.r[15];
        self.branched = false;
        let size = if self.cpsr.thumb() {
            let opcode = u32::from(bus.read16(pc & !1));
            self.r[15] = pc.wrapping_add(4);
            self.execute_thumb(bus, opcode, pc);
            2
        } else {
            let opcode = bus.read32(pc & !3);
            self.r[15] = pc.wrapping_add(8);
            self.execute_arm(bus, opcode, pc);
            4
        };
        if !self.branched {
            self.r[15] = pc.wrapping_add(size);
        }
    }
}

// The core between instructions; the model is the console's to check.
nds_state::fields!(Arm {
    r,
    cpsr,
    hi_regs,
    sp_lr,
    spsr,
    branched,
    stop_run,
    vector_base,
    irq_line,
    halted,
    cp15,
    cycles,
});
