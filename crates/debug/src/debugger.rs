//! Execution control and breakpoints.
//!
//! The debugger runs the console on behalf of clients. With nothing armed
//! (no breakpoint, run-to address or step) [`Debugger::run`] runs the
//! console's plain slices; otherwise each slice goes through a probe that
//! looks at every instruction before it runs and stops the console there
//! when a client asked. A stop leaves the console exactly before that
//! instruction: resuming finishes the slice it was in, so debugging changes
//! no timing.
//!
//! Stepping, stepping over a call and frame advance run to completion
//! inside the call (with a budget, so a CPU halted with no interrupt to
//! wake it cannot hang the caller); run-to returns at once and pauses when
//! reached.

use std::collections::BTreeMap;

use nds_arm::Arm;
use nds_system::{Nds, Probe, lcd::FRAME_CYCLES, scheduler::ARM9_CLOCK};

use crate::{Cpu, disasm};

/// How long a step may run before giving up: a CPU halted until VBlank
/// wakes within a frame.
const STEP_BUDGET: u64 = 2 * FRAME_CYCLES;
/// How long a step over a call waits for it to return before letting it
/// run on (it then pauses when it returns).
const STEP_OVER_BUDGET: u64 = 60 * FRAME_CYCLES;
/// The most frames one frame advance runs.
pub const MAX_FRAME_ADVANCE: u32 = 600;

/// What a breakpoint does when hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Pause the console.
    Pause,
    /// Keep running and send an [`Event::Logged`].
    Log,
}

/// An execution breakpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    /// Assigned by [`Debugger::set_breakpoint`].
    pub id: u64,
    /// The CPU whose instruction it is.
    pub cpu: Cpu,
    /// The instruction's address.
    pub address: u32,
    /// Whether it is checked.
    pub enabled: bool,
    /// Removed after its first hit.
    pub temporary: bool,
    /// Times hit since set.
    pub hits: u64,
    /// Act only on this hit (0: every hit).
    pub hit_target: u64,
    /// What a hit does.
    pub action: Action,
    /// For [`Action::Log`]: the message, with `{r0}`…`{r15}`, `{sp}`,
    /// `{lr}`, `{pc}` and `{cpsr}` replaced by their values.
    pub log_format: String,
    /// A name for lists.
    pub label: String,
}

impl Breakpoint {
    /// A pausing breakpoint on `cpu` at `address`.
    #[must_use]
    pub fn new(cpu: Cpu, address: u32) -> Self {
        Self {
            id: 0,
            cpu,
            address,
            enabled: true,
            temporary: false,
            hits: 0,
            hit_target: 0,
            action: Action::Pause,
            log_format: String::new(),
            label: String::new(),
        }
    }
}

/// Why the console paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// A client asked.
    Requested,
    /// A breakpoint (its id) was hit.
    Breakpoint(u64),
    /// A step finished.
    Step,
    /// The run-to address was reached.
    RunTo,
    /// A frame advance finished.
    FrameAdvance,
}

/// A pause: why, and where both CPUs are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pause {
    /// Why.
    pub reason: StopReason,
    /// The CPU that caused it, if one did.
    pub cpu: Option<Cpu>,
    /// The next instruction of the ARM9 and the ARM7.
    pub pcs: [u32; 2],
    /// More to say (a step that ran out of time).
    pub message: String,
}

/// Something clients are told about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The console paused.
    Paused(Pause),
    /// The console runs again.
    Resumed,
    /// A logging breakpoint was hit.
    Logged {
        /// The breakpoint.
        id: u64,
        /// Its CPU.
        cpu: Cpu,
        /// The instruction's address.
        pc: u32,
        /// Its formatted message.
        message: String,
    },
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugError {
    /// The request needs the console paused.
    NotPaused,
    /// No breakpoint has this id.
    NoSuchBreakpoint(u64),
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPaused => f.write_str("execution is not paused"),
            Self::NoSuchBreakpoint(id) => write!(f, "no breakpoint {id}"),
        }
    }
}

impl std::error::Error for DebugError {}

/// Emulated time since power-on, in nanoseconds.
#[must_use]
pub fn emulated_ns(nds: &Nds) -> u64 {
    (u128::from(nds.now()) * 1_000_000_000 / u128::from(ARM9_CLOCK)) as u64
}

/// Debugger state for one console.
#[derive(Debug, Default)]
pub struct Debugger {
    paused: Option<Pause>,
    breakpoints: BTreeMap<u64, Breakpoint>,
    /// Breakpoint ids by address, per CPU.
    by_address: [BTreeMap<u32, Vec<u64>>; 2],
    /// One-shot stops (run to, step over), per CPU.
    run_to: [Option<u32>; 2],
    /// Instructions left to run before a step stops, per CPU.
    steps: [Option<u64>; 2],
    /// The instruction each CPU is not to stop at: the first one after
    /// resuming, so a breakpoint there does not hit again at once.
    skip: [Option<u32>; 2],
    next_id: u64,
    events: Vec<Event>,
}

impl Debugger {
    /// A debugger with nothing set, not paused.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    // ── State ───────────────────────────────────────────────────────────

    /// The current pause, if paused.
    #[must_use]
    pub fn paused(&self) -> Option<&Pause> {
        self.paused.as_ref()
    }

    /// Takes the events that happened since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Whether instructions must be checked one by one.
    fn armed(&self) -> bool {
        !self.breakpoints.is_empty()
            || self.run_to.iter().any(Option::is_some)
            || self.steps.iter().any(Option::is_some)
    }

    fn stop(&mut self, nds: &Nds, reason: StopReason, cpu: Option<Cpu>, message: String) -> Pause {
        self.run_to = [None; 2];
        self.steps = [None; 2];
        let pause = Pause { reason, cpu, pcs: pcs(nds), message };
        self.paused = Some(pause.clone());
        self.events.push(Event::Paused(pause.clone()));
        pause
    }

    /// Leaves the pause (without an event), not stopping again where each
    /// CPU is now.
    fn leave_pause(&mut self, nds: &Nds) {
        self.paused = None;
        self.skip = pcs(nds).map(Some);
    }

    // ── Running ─────────────────────────────────────────────────────────

    /// Runs up to `cycles` ARM9 cycles, stopping early at the end of a
    /// frame or when something armed stops the console. Does nothing while
    /// paused.
    pub fn run(&mut self, nds: &mut Nds, cycles: u64) {
        if self.paused.is_some() {
            return;
        }
        let frame = nds.frames();
        self.run_checked(nds, nds.now() + cycles, frame + 1);
    }

    /// Runs until the clock reaches `until`, frame `frame` starts or the
    /// probe stops the console (then pauses and returns true).
    fn run_checked(&mut self, nds: &mut Nds, until: u64, frame: u64) -> bool {
        while nds.now() < until && nds.frames() < frame {
            if !self.armed() {
                self.skip = [None; 2];
                nds.run_slice();
                continue;
            }
            let mut check = Check { debugger: self, stop: None };
            if nds.run_slice_probed(&mut check).is_some() {
                let (reason, cpu, message) =
                    check.stop.take().unwrap_or((StopReason::Requested, None, String::new()));
                self.stop(nds, reason, cpu, message);
                return true;
            }
        }
        false
    }

    /// Pauses (if running) and says where.
    pub fn pause(&mut self, nds: &Nds) -> Pause {
        match &self.paused {
            Some(pause) => pause.clone(),
            None => self.stop(nds, StopReason::Requested, None, String::new()),
        }
    }

    /// Runs again (if paused).
    pub fn resume(&mut self, nds: &Nds) {
        if self.paused.is_some() {
            self.leave_pause(nds);
            self.events.push(Event::Resumed);
        }
    }

    /// Runs `count` instructions of `cpu` (the other CPU keeps pace), then
    /// pauses. A breakpoint on the way stops it early.
    pub fn step(&mut self, nds: &mut Nds, cpu: Cpu, count: u64) -> Result<Pause, DebugError> {
        if self.paused.is_none() {
            return Err(DebugError::NotPaused);
        }
        self.leave_pause(nds);
        self.steps[cpu.index()] = Some(count.max(1));
        let frames = nds.frames();
        if !self.run_checked(nds, nds.now() + STEP_BUDGET, frames + 3) {
            let message = format!("the {} is halted, waiting for an interrupt", cpu.id());
            self.stop(nds, StopReason::Step, Some(cpu), message);
        }
        Ok(self.paused.clone().unwrap_or_else(|| unreachable_pause(nds)))
    }

    /// Steps over a call: runs until the instruction after it, or steps
    /// into anything else. A call that does not return within
    /// [`STEP_OVER_BUDGET`] keeps running (and pauses when it returns):
    /// then returns `None`.
    pub fn step_over(&mut self, nds: &mut Nds, cpu: Cpu) -> Result<Option<Pause>, DebugError> {
        if self.paused.is_none() {
            return Err(DebugError::NotPaused);
        }
        let next = disasm::at_pc(nds, cpu);
        if next.flow != disasm::Flow::Call {
            return self.step(nds, cpu, 1).map(Some);
        }
        let after = next.address.wrapping_add(next.size());
        self.leave_pause(nds);
        self.run_to[cpu.index()] = Some(after);
        let frames = nds.frames();
        if self.run_checked(nds, nds.now() + STEP_OVER_BUDGET, frames + 61) {
            let mut pause = self.paused.clone().unwrap_or_else(|| unreachable_pause(nds));
            if pause.reason == StopReason::RunTo {
                pause.reason = StopReason::Step;
                self.paused = Some(pause.clone());
                if let Some(Event::Paused(p)) = self.events.last_mut() {
                    p.reason = StopReason::Step;
                }
            }
            return Ok(Some(pause));
        }
        self.events.push(Event::Resumed);
        Ok(None)
    }

    /// Runs until `cpu` reaches `address` (or a breakpoint stops it first),
    /// then pauses with [`StopReason::RunTo`]. Returns at once.
    pub fn run_to(&mut self, nds: &Nds, cpu: Cpu, address: u32) {
        self.resume(nds);
        self.run_to[cpu.index()] = Some(address);
    }

    /// Runs `count` frames (at most [`MAX_FRAME_ADVANCE`]), then pauses. A
    /// breakpoint on the way stops it early.
    pub fn frame_advance(&mut self, nds: &mut Nds, count: u32) -> Pause {
        let was_paused = self.paused.is_some();
        self.leave_pause(nds);
        if !was_paused {
            self.skip = [None; 2];
        }
        let end = nds.frames() + u64::from(count.clamp(1, MAX_FRAME_ADVANCE));
        if !self.run_checked(nds, u64::MAX, end) {
            self.stop(nds, StopReason::FrameAdvance, None, String::new());
        }
        self.paused.clone().unwrap_or_else(|| unreachable_pause(nds))
    }

    /// Forgets the pause and one-shot stops, for a console that was reset
    /// or replaced. Breakpoints stay; the console stays paused if it was.
    pub fn console_reset(&mut self, nds: &Nds) {
        self.run_to = [None; 2];
        self.steps = [None; 2];
        self.skip = [None; 2];
        if let Some(pause) = &mut self.paused {
            pause.pcs = pcs(nds);
        }
    }

    // ── Breakpoints ─────────────────────────────────────────────────────

    /// Adds a breakpoint (its `id` and `hits` are ignored) and returns it
    /// as set.
    pub fn set_breakpoint(&mut self, mut breakpoint: Breakpoint) -> Breakpoint {
        self.next_id += 1;
        breakpoint.id = self.next_id;
        breakpoint.hits = 0;
        self.by_address[breakpoint.cpu.index()]
            .entry(breakpoint.address)
            .or_default()
            .push(breakpoint.id);
        self.breakpoints.insert(breakpoint.id, breakpoint.clone());
        breakpoint
    }

    /// Removes a breakpoint.
    pub fn remove_breakpoint(&mut self, id: u64) -> Result<(), DebugError> {
        let breakpoint = self.breakpoints.remove(&id).ok_or(DebugError::NoSuchBreakpoint(id))?;
        let by_address = &mut self.by_address[breakpoint.cpu.index()];
        if let Some(ids) = by_address.get_mut(&breakpoint.address) {
            ids.retain(|&other| other != id);
            if ids.is_empty() {
                by_address.remove(&breakpoint.address);
            }
        }
        Ok(())
    }

    /// Enables or disables a breakpoint.
    pub fn set_breakpoint_enabled(&mut self, id: u64, enabled: bool) -> Result<(), DebugError> {
        let breakpoint = self.breakpoints.get_mut(&id).ok_or(DebugError::NoSuchBreakpoint(id))?;
        breakpoint.enabled = enabled;
        Ok(())
    }

    /// The breakpoints, by id.
    pub fn breakpoints(&self) -> impl Iterator<Item = &Breakpoint> {
        self.breakpoints.values()
    }

    /// Checks `cpu`'s next instruction; what stops there, if anything.
    fn check(&mut self, cpu: Cpu, arm: &Arm) -> Option<(StopReason, Option<Cpu>, String)> {
        let c = cpu.index();
        let pc = arm.pc();
        let skip = self.skip[c].take() == Some(pc);
        if let Some(left) = self.steps[c] {
            if left == 0 {
                return Some((StopReason::Step, Some(cpu), String::new()));
            }
            self.steps[c] = Some(left - 1);
        }
        if skip {
            return None;
        }
        if self.run_to[c] == Some(pc) {
            return Some((StopReason::RunTo, Some(cpu), String::new()));
        }
        let ids = self.by_address[c].get(&pc)?.clone();
        let mut stop = None;
        for id in ids {
            let Some(breakpoint) = self.breakpoints.get_mut(&id) else { continue };
            if !breakpoint.enabled {
                continue;
            }
            breakpoint.hits += 1;
            if breakpoint.hit_target != 0 && breakpoint.hits != breakpoint.hit_target {
                continue;
            }
            match breakpoint.action {
                Action::Pause => stop = stop.or(Some(id)),
                Action::Log => {
                    let message = format_log(&breakpoint.log_format, arm);
                    self.events.push(Event::Logged { id, cpu, pc, message });
                }
            }
            if breakpoint.temporary {
                let _ = self.remove_breakpoint(id);
            }
        }
        stop.map(|id| (StopReason::Breakpoint(id), Some(cpu), String::new()))
    }
}

/// The probe: the debugger's checks, and what stopped the console.
struct Check<'a> {
    debugger: &'a mut Debugger,
    stop: Option<(StopReason, Option<Cpu>, String)>,
}

impl Probe for Check<'_> {
    fn stop(&mut self, cpu: usize, arm: &Arm) -> bool {
        self.stop = self.debugger.check(Cpu::from_index(cpu), arm);
        self.stop.is_some()
    }
}

fn pcs(nds: &Nds) -> [u32; 2] {
    [nds.arm9.pc(), nds.arm7.pc()]
}

/// A pause that should exist; stands in if it does not.
fn unreachable_pause(nds: &Nds) -> Pause {
    Pause { reason: StopReason::Requested, cpu: None, pcs: pcs(nds), message: String::new() }
}

/// Replaces `{r0}`…`{r15}`, `{sp}`, `{lr}`, `{pc}` and `{cpsr}` with their
/// values (8 hex digits); other text, and unknown names, stay as written.
fn format_log(format: &str, arm: &Arm) -> String {
    if format.is_empty() {
        return format!("hit at 0x{:08X}", arm.pc());
    }
    let mut out = String::with_capacity(format.len());
    let mut rest = format;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            rest = &rest[open..];
            break;
        };
        let name = &rest[open + 1..open + close];
        let value = match name {
            "sp" => Some(arm.reg(13)),
            "lr" => Some(arm.reg(14)),
            "pc" => Some(arm.pc()),
            "cpsr" => Some(arm.cpsr().0),
            _ => name
                .strip_prefix('r')
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|&n| n < 16)
                .map(|n| if n == 15 { arm.pc() } else { arm.reg(n) }),
        };
        match value {
            Some(value) => out.push_str(&format!("{value:08X}")),
            None => out.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use nds_arm::Model;

    use super::*;

    #[test]
    fn log_messages_name_registers() {
        let mut arm = Arm::new(Model::Arm9);
        arm.set_reg(0, 0x1234);
        arm.set_reg(15, 0x0200_0000);
        assert_eq!(
            format_log("r0={r0} at {pc} {x} {r16", &arm),
            "r0=00001234 at 02000000 {x} {r16"
        );
        assert_eq!(format_log("", &arm), "hit at 0x02000000");
    }

    #[test]
    fn breakpoints_are_added_and_removed() {
        let mut debugger = Debugger::new();
        let a = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x100));
        let b = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x100));
        assert_ne!(a.id, b.id);
        assert!(debugger.armed());
        debugger.remove_breakpoint(a.id).unwrap();
        assert_eq!(debugger.remove_breakpoint(a.id), Err(DebugError::NoSuchBreakpoint(a.id)));
        assert_eq!(debugger.by_address[0][&0x100], [b.id]);
        debugger.remove_breakpoint(b.id).unwrap();
        assert!(debugger.by_address[0].is_empty());
        assert!(!debugger.armed());
    }
}
