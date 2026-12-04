//! The console: both CPUs, the hardware, and the loop that runs them.
//!
//! Time moves in slices of at most [`SLICE`] ARM9 cycles that never cross a
//! scheduled event. In a slice the ARM9 runs to its end, then the ARM7
//! (one ARM7 instruction counts two ARM9 cycles), then the due events
//! fire. Before each instruction the scheduler's clock is set to that
//! CPU's own time, so devices see the exact time of an access.
//!
//! An SWI is run by the HLE BIOS when the CPU arrives at the SWI vector.

use nds_arm::{Arm, Mode, Model};

use crate::{
    bus::{ARM7, ARM9, Arm7Bus, Arm9Bus, Hardware},
    hle::Hle,
    scheduler::Scheduler,
};

/// The longest slice, in ARM9 cycles.
pub const SLICE: u64 = 64;

/// Offset of the SWI vector.
const SWI_VECTOR: u32 = 0x08;

/// A Nintendo DS.
pub struct Nds {
    /// The ARM946E-S.
    pub arm9: Arm,
    /// The ARM7TDMI.
    pub arm7: Arm,
    /// Memory and devices.
    pub hw: Hardware,
    /// Each CPU's time, in ARM9 cycles.
    time: [u64; 2],
    hle: [Hle; 2],
}

impl Default for Nds {
    fn default() -> Self {
        Self::new()
    }
}

impl Nds {
    /// A console at power-on, without a cartridge: both CPUs at their reset
    /// vectors in the BIOS stubs.
    #[must_use]
    pub fn new() -> Self {
        let mut nds = Self {
            arm9: Arm::new(Model::Arm9),
            arm7: Arm::new(Model::Arm7),
            hw: Hardware::new(),
            time: [0; 2],
            hle: [Hle::default(); 2],
        };
        nds.hw.map_tcm(nds.arm9.cp15());
        nds
    }

    /// The current time in ARM9 cycles.
    #[must_use]
    pub fn now(&self) -> u64 {
        self.hw.scheduler.now()
    }

    /// The scheduler.
    #[must_use]
    pub fn scheduler(&self) -> &Scheduler {
        &self.hw.scheduler
    }

    /// Frames completed so far (VBlank starts).
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.hw.lcd.frames
    }

    /// Runs until the next VBlank starts (line 192), when a frame's picture
    /// is complete.
    pub fn run_frame(&mut self) {
        let frame = self.hw.lcd.frames;
        while self.hw.lcd.frames == frame {
            self.run_slice();
        }
    }

    /// Runs until the scheduler's clock reaches `time`.
    pub fn run_until(&mut self, time: u64) {
        while self.now() < time {
            self.run_slice();
        }
    }

    /// Runs one slice: up to [`SLICE`] cycles, never past the next event.
    pub fn run_slice(&mut self) {
        let start = self.now();
        let end = (start + SLICE).min(self.hw.scheduler.next_time()).max(start + 1);
        self.run_arm9(end);
        self.run_arm7(end);
        self.hw.scheduler.set_now(end);
        while let Some((time, event)) = self.hw.scheduler.pop_due(end) {
            self.hw.handle_event(event, time);
        }
    }

    fn run_arm9(&mut self, end: u64) {
        while self.time[ARM9] < end {
            let irq = &self.hw.irq[ARM9];
            self.arm9.set_irq_line(irq.line());
            if self.arm9.is_halted() {
                if !irq.wake() {
                    self.time[ARM9] = end;
                    break;
                }
                self.arm9.wake();
            }
            self.hw.scheduler.set_now(self.time[ARM9]);
            self.arm9.step(&mut Arm9Bus(&mut self.hw));
            self.time[ARM9] += 1;
            if self.arm9.pc() == self.arm9.vector_base() + SWI_VECTOR && in_supervisor(&self.arm9) {
                let outcome = self.hle[ARM9].swi(&mut self.arm9, &mut Arm9Bus(&mut self.hw));
                self.time[ARM9] += outcome.cycles;
                if outcome.halt {
                    self.arm9.halt();
                }
            }
        }
    }

    fn run_arm7(&mut self, end: u64) {
        while self.time[ARM7] < end {
            let irq = &self.hw.irq[ARM7];
            self.arm7.set_irq_line(irq.line());
            if self.arm7.is_halted() {
                if !irq.wake() {
                    self.time[ARM7] = end;
                    break;
                }
                self.arm7.wake();
            }
            self.hw.scheduler.set_now(self.time[ARM7]);
            self.arm7.step(&mut Arm7Bus(&mut self.hw));
            self.time[ARM7] += 2;
            if self.arm7.pc() == SWI_VECTOR && in_supervisor(&self.arm7) {
                let outcome = self.hle[ARM7].swi(&mut self.arm7, &mut Arm7Bus(&mut self.hw));
                self.time[ARM7] += outcome.cycles * 2;
                if outcome.halt {
                    self.arm7.halt();
                }
            }
            if self.hw.halt7 {
                self.hw.halt7 = false;
                self.arm7.halt();
            }
        }
    }

    /// The top and bottom screens, 256×192 `0xFFRRGGBB` pixels each.
    #[must_use]
    pub fn screens(&self) -> [&[u32]; 2] {
        self.hw.screens()
    }

    // ── Input ───────────────────────────────────────────────────────────

    /// Sets the pressed buttons (see [`keys`](crate::keys)).
    pub fn set_buttons(&mut self, pressed: u32) {
        let keyinput = !(pressed as u16) & 0x03FF;
        let extkeyin = !((pressed >> 10) as u16) & 0x03;
        self.hw.set_keys(keyinput, extkeyin);
    }
}

fn in_supervisor(cpu: &Arm) -> bool {
    cpu.cpsr().mode() == Some(Mode::Supervisor)
}
