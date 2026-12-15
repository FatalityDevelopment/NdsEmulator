//! The console: both CPUs, the hardware, and the loop that runs them.
//!
//! Time moves in slices of at most [`SLICE`] ARM9 cycles that never cross a
//! scheduled event. In a slice the ARM9 runs to its end, then the ARM7
//! (one ARM7 instruction counts two ARM9 cycles), then the due events
//! fire. Before each instruction the scheduler's clock is set to that
//! CPU's own time, so devices see the exact time of an access.
//!
//! An SWI is run by the HLE BIOS when the CPU arrives at the SWI vector.
//!
//! A debugger runs slices through [`Nds::run_slice_probed`]: a [`Probe`]
//! sees each instruction before it runs and can stop there. A stopped
//! slice is finished by the next call, so stopping changes no timing.
//! While the probe is [watching](Probe::watching), the instruction's bus
//! accesses (not its opcode fetch) are reported to it, and it can stop the
//! console after the instruction. Accesses the HLE BIOS and DMA make are
//! not reported.

use nds_arm::{Arm, Bus, Mode, Model};

use crate::{
    bus::{ARM7, ARM9, Arm7Bus, Arm9Bus, Hardware},
    debug_output::{Context, DebugLine},
    hle::Hle,
    scheduler::Scheduler,
};

/// The longest slice, in ARM9 cycles.
pub const SLICE: u64 = 64;

/// Offset of the SWI vector.
const SWI_VECTOR: u32 = 0x08;

/// Looks at each instruction before it runs, for a debugger.
pub trait Probe {
    /// Called before CPU `cpu` ([`ARM9`] or [`ARM7`]) runs the instruction
    /// at `arm.pc()` (or takes an IRQ there). Returning true stops the
    /// console before it; the instruction runs when the console next runs.
    fn stop(&mut self, cpu: usize, arm: &Arm) -> bool;

    /// Whether the next instruction's memory accesses go to
    /// [`Probe::access`] (they then go through a slower bus).
    fn watching(&self) -> bool {
        false
    }

    /// A memory access by the instruction at `pc` of CPU `cpu`, while
    /// [watching](Probe::watching).
    fn access(&mut self, _cpu: usize, _pc: u32, _access: Access) {}

    /// Called after a watched instruction ran. Returning true stops the
    /// console after it, before the next instruction.
    fn stop_after(&mut self, _cpu: usize, _arm: &Arm) -> bool {
        false
    }
}

/// A memory access an instruction made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    /// The (aligned) address.
    pub address: u32,
    /// 1, 2 or 4 bytes.
    pub size: u8,
    /// A write (else a read).
    pub write: bool,
    /// The value written or read.
    pub value: u32,
}

/// A bus that reports each access to a probe, except the opcode fetch
/// (the first access of the step, at the PC).
struct Watched<'p, B, P> {
    bus: B,
    probe: &'p mut P,
    cpu: usize,
    pc: u32,
    /// The fetch still to come: its address and size.
    fetch: Option<(u32, u8)>,
}

impl<B: Bus, P: Probe> Watched<'_, B, P> {
    fn report(&mut self, address: u32, size: u8, write: bool, value: u32) {
        if let Some(fetch) = self.fetch.take()
            && !write
            && fetch == (address, size)
        {
            return;
        }
        self.probe.access(self.cpu, self.pc, Access { address, size, write, value });
    }
}

impl<B: Bus, P: Probe> Bus for Watched<'_, B, P> {
    fn read8(&mut self, addr: u32) -> u8 {
        let value = self.bus.read8(addr);
        self.report(addr, 1, false, value.into());
        value
    }
    fn read16(&mut self, addr: u32) -> u16 {
        let value = self.bus.read16(addr);
        self.report(addr, 2, false, value.into());
        value
    }
    fn read32(&mut self, addr: u32) -> u32 {
        let value = self.bus.read32(addr);
        self.report(addr, 4, false, value);
        value
    }
    fn write8(&mut self, addr: u32, value: u8) {
        self.report(addr, 1, true, value.into());
        self.bus.write8(addr, value);
    }
    fn write16(&mut self, addr: u32, value: u16) {
        self.report(addr, 2, true, value.into());
        self.bus.write16(addr, value);
    }
    fn write32(&mut self, addr: u32, value: u32) {
        self.report(addr, 4, true, value);
        self.bus.write32(addr, value);
    }
    fn tcm_changed(&mut self, cp15: &nds_arm::Cp15) {
        self.bus.tcm_changed(cp15);
    }
}

/// One instruction with every data access reported to `probe`. Kept out
/// of line, so the plain loop compiles as if watching did not exist.
#[cold]
#[inline(never)]
fn step_watched<B: Bus, P: Probe>(arm: &mut Arm, bus: B, probe: &mut P, cpu: usize) {
    let (pc, fetch) = (arm.pc(), fetch(arm));
    arm.step(&mut Watched { bus, probe, cpu, pc, fetch: Some(fetch) });
}

/// Where the opcode fetch of `arm`'s next instruction reads.
fn fetch(arm: &Arm) -> (u32, u8) {
    if arm.cpsr().thumb() { (arm.pc() & !1, 2) } else { (arm.pc() & !3, 4) }
}

/// Where the real-time clock starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    /// At this Unix time (UTC), the same in every run.
    Fixed(i64),
    /// At the host's time (UTC) when the console is made.
    Host,
}

impl Default for Clock {
    fn default() -> Self {
        Self::Fixed(crate::rtc::EPOCH_2000)
    }
}

/// What a console is made with beyond its fixed hardware.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// The cartridge's save (a `.sav` file); `None` = a blank chip.
    pub save: Option<Vec<u8>>,
    /// The save chip's type; `None` = from the save's size, or detected
    /// from the game's first command.
    pub save_type: Option<crate::backup::SaveType>,
    /// A firmware dump (256 KiB) the user supplies; `None` uses the
    /// generated image.
    pub firmware: Option<Vec<u8>>,
    /// Where the clock starts.
    pub clock: Clock,
}

/// A Nintendo DS.
pub struct Nds {
    /// The ARM946E-S.
    pub arm9: Arm,
    /// The ARM7TDMI.
    pub arm7: Arm,
    /// Memory and devices.
    pub hw: Hardware,
    /// Each CPU's time, in ARM9 cycles.
    pub(crate) time: [u64; 2],
    pub(crate) hle: [Hle; 2],
    /// The end of a slice a probe stopped, to be finished first.
    pub(crate) slice_end: Option<u64>,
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
            slice_end: None,
        };
        nds.hw.map_tcm(nds.arm9.cp15());
        nds
    }

    /// A console at power-on made with `config`'s firmware and clock.
    #[must_use]
    pub fn with_config(config: &Config) -> Self {
        let mut nds = Self::new();
        if let Some(image) = &config.firmware {
            nds.hw.spi.firmware = crate::firmware::Firmware::from_image(image.clone());
        }
        let time = match config.clock {
            Clock::Fixed(time) => time,
            Clock::Host => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(crate::rtc::EPOCH_2000, |d| d.as_secs() as i64),
        };
        nds.hw.rtc.set_time(time, 0);
        nds.hw.slot.backup = match &config.save {
            Some(save) => crate::backup::Backup::with_data(save.clone(), config.save_type),
            None => crate::backup::Backup::new(config.save_type),
        };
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
        let end = self.slice_end();
        self.run_arm9_fast(end);
        self.run_arm7_fast(end);
        self.finish_slice(end);
    }

    /// The end of the slice to run: the one a probe stopped, or a new one.
    fn slice_end(&mut self) -> u64 {
        self.slice_end.take().unwrap_or_else(|| {
            let start = self.now();
            (start + SLICE).min(self.hw.scheduler.next_time()).max(start + 1)
        })
    }

    /// Moves the clock to the slice's end and fires the due events.
    fn finish_slice(&mut self, end: u64) {
        self.hw.scheduler.set_now(end);
        while let Some((time, event)) = self.hw.scheduler.pop_due(end) {
            self.hw.handle_event(event, time);
        }
    }

    /// Like [`Nds::run_slice`], asking `probe` before each instruction.
    /// Returns the CPU the probe stopped, which leaves the slice unfinished:
    /// the next slice run finishes it, starting with that instruction.
    pub fn run_slice_probed<P: Probe>(&mut self, probe: &mut P) -> Option<usize> {
        let end = self.slice_end();
        for cpu in [ARM9, ARM7] {
            let stopped =
                if cpu == ARM9 { self.run_arm9(end, probe) } else { self.run_arm7(end, probe) };
            if stopped {
                self.slice_end = Some(end);
                return Some(cpu);
            }
        }
        self.finish_slice(end);
        None
    }

    /// Runs the ARM9 to `end` in batches: [`Arm::run`] returns after an
    /// I/O access, a halt or an exception, which are looked at here as
    /// [`Nds::run_arm9`] does after every instruction.
    fn run_arm9_fast(&mut self, end: u64) {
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
            self.hw.run_start = self.time[ARM9];
            self.hw.io_touched = false;
            let ran = self.arm9.run(&mut Arm9Bus(&mut self.hw), end - self.time[ARM9]);
            self.time[ARM9] += ran;
            self.debug_registers(ARM9);
            if self.arm9.pc() == self.arm9.vector_base() + SWI_VECTOR && in_supervisor(&self.arm9) {
                self.hle_swi9();
            }
        }
    }

    /// Runs the ARM7 to `end` in batches, as [`Nds::run_arm9_fast`].
    fn run_arm7_fast(&mut self, end: u64) {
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
            self.hw.run_start = self.time[ARM7];
            self.hw.io_touched = false;
            let ran =
                self.arm7.run(&mut Arm7Bus(&mut self.hw), (end - self.time[ARM7]).div_ceil(2));
            self.time[ARM7] += ran * 2;
            self.debug_registers(ARM7);
            if self.arm7.pc() == SWI_VECTOR && in_supervisor(&self.arm7) {
                self.hle_swi7();
            }
            if self.hw.halt7 {
                self.hw.halt7 = false;
                self.arm7.halt();
            }
        }
    }

    /// Prints the debug-port strings CPU `cpu` wrote with `%param%`
    /// fields, now that its instruction has run. A batch ends after any
    /// I/O access, so that instruction is the last one: `pc` is its
    /// address.
    #[inline]
    fn debug_registers(&mut self, cpu: usize) {
        if !self.hw.debug_output.wants_registers(cpu) {
            return;
        }
        let arm = if cpu == ARM9 { &self.arm9 } else { &self.arm7 };
        let mut regs: [u32; 16] = std::array::from_fn(|i| arm.reg(i));
        regs[15] = arm.pc().wrapping_sub(if arm.cpsr().thumb() { 2 } else { 4 });
        let context = Context {
            regs,
            scanline: self.hw.lcd.vcount,
            frame: self.hw.lcd.frames,
            clocks: self.hw.cpu_clocks(cpu),
        };
        self.hw.debug_output.expand(cpu, &context);
    }

    /// Moves the lines programs printed through the emulator debug ports
    /// (see [`debug_output`](crate::debug_output)) since the last call to
    /// the end of `out`.
    pub fn take_debug_output(&mut self, out: &mut Vec<DebugLine>) {
        self.hw.debug_output.drain(out);
    }

    /// Runs the SWI the ARM9 just entered in the HLE BIOS.
    fn hle_swi9(&mut self) {
        let outcome = self.hle[ARM9].swi(&mut self.arm9, &mut Arm9Bus(&mut self.hw));
        self.time[ARM9] += outcome.cycles;
        if outcome.halt {
            self.arm9.halt();
        }
    }

    /// Runs the SWI the ARM7 just entered in the HLE BIOS.
    fn hle_swi7(&mut self) {
        let outcome = self.hle[ARM7].swi(&mut self.arm7, &mut Arm7Bus(&mut self.hw));
        self.time[ARM7] += outcome.cycles * 2;
        if outcome.halt {
            self.arm7.halt();
        }
    }

    /// Runs the ARM9 to `end`; true if `probe` stopped it.
    #[inline]
    fn run_arm9<P: Probe>(&mut self, end: u64, probe: &mut P) -> bool {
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
            if probe.stop(ARM9, &self.arm9) {
                return true;
            }
            self.hw.scheduler.set_now(self.time[ARM9]);
            let watching = probe.watching();
            if watching {
                step_watched(&mut self.arm9, Arm9Bus(&mut self.hw), probe, ARM9);
            } else {
                self.arm9.step(&mut Arm9Bus(&mut self.hw));
            }
            self.time[ARM9] += 1;
            self.debug_registers(ARM9);
            if self.arm9.pc() == self.arm9.vector_base() + SWI_VECTOR && in_supervisor(&self.arm9) {
                self.hle_swi9();
            }
            if watching && probe.stop_after(ARM9, &self.arm9) {
                return true;
            }
        }
        false
    }

    /// Runs the ARM7 to `end`; true if `probe` stopped it.
    #[inline]
    fn run_arm7<P: Probe>(&mut self, end: u64, probe: &mut P) -> bool {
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
            if probe.stop(ARM7, &self.arm7) {
                return true;
            }
            self.hw.scheduler.set_now(self.time[ARM7]);
            let watching = probe.watching();
            if watching {
                step_watched(&mut self.arm7, Arm7Bus(&mut self.hw), probe, ARM7);
            } else {
                self.arm7.step(&mut Arm7Bus(&mut self.hw));
            }
            self.time[ARM7] += 2;
            self.debug_registers(ARM7);
            if self.arm7.pc() == SWI_VECTOR && in_supervisor(&self.arm7) {
                self.hle_swi7();
            }
            if self.hw.halt7 {
                self.hw.halt7 = false;
                self.arm7.halt();
            }
            if watching && probe.stop_after(ARM7, &self.arm7) {
                return true;
            }
        }
        false
    }

    /// The top and bottom screens, 256×192 `0xFFRRGGBB` pixels each.
    #[must_use]
    pub fn screens(&self) -> [&[u32]; 2] {
        self.hw.screens()
    }

    /// Moves the sound made since the last call to the end of `out`:
    /// interleaved left/right 16-bit samples at
    /// [`SAMPLE_RATE`](nds_spu::SAMPLE_RATE). At most a second is kept.
    pub fn take_audio(&mut self, out: &mut Vec<i16>) {
        let now = self.hw.scheduler.now();
        self.hw.sync_sound(now);
        self.hw.spu.drain(out);
    }

    // ── Input ───────────────────────────────────────────────────────────

    /// Sets the pressed buttons (see [`keys`](crate::keys)).
    pub fn set_buttons(&mut self, pressed: u32) {
        let keyinput = !(pressed as u16) & 0x03FF;
        let extkeyin = !((pressed >> 10) as u16) & 0x03;
        self.hw.set_keys(keyinput, extkeyin);
    }

    /// Touches the bottom screen at pixel (x, y), or lifts the pen.
    pub fn set_touch(&mut self, pen: Option<(u8, u8)>) {
        self.hw.set_pen(pen);
    }
}

fn in_supervisor(cpu: &Arm) -> bool {
    cpu.cpsr().mode() == Some(Mode::Supervisor)
}
