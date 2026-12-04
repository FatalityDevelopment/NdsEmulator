//! Execution control, breakpoints and watchpoints.
//!
//! The debugger runs the console on behalf of clients. With nothing armed
//! (no breakpoint, watchpoint, run-to address or step) [`Debugger::run`]
//! runs the console's plain slices; otherwise each slice goes through a
//! probe that looks at every instruction before it runs and stops the
//! console there when a client asked. A stop leaves the console exactly
//! before that instruction: resuming finishes the slice it was in, so
//! debugging changes no timing.
//!
//! While watchpoints exist the probe also sees each instruction's memory
//! accesses, and a watchpoint hit stops the console after the instruction
//! that made the access. Main RAM's mirrors count as main RAM, so a
//! watchpoint on `0x0200_1000` sees an access at `0x0240_1000` too.
//! Accesses by DMA and the HLE BIOS are not seen.
//!
//! Stepping, stepping over a call and frame advance run to completion
//! inside the call (with a budget, so a CPU halted with no interrupt to
//! wake it cannot hang the caller); run-to returns at once and pauses when
//! reached.

use std::collections::BTreeMap;

use nds_arm::Arm;
use nds_system::{Access, Nds, Probe, lcd::FRAME_CYCLES, scheduler::ARM9_CLOCK};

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

/// What a breakpoint watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Running the instruction at its address.
    Execute,
    /// Reads of its range.
    Read,
    /// Writes to its range.
    Write,
    /// Reads and writes.
    Access,
}

/// A breakpoint or watchpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    /// Assigned by [`Debugger::set_breakpoint`].
    pub id: u64,
    /// What it watches.
    pub kind: Kind,
    /// The CPU: whose instruction (execute), or whose accesses (`None`:
    /// either CPU's; watchpoints only).
    pub cpu: Option<Cpu>,
    /// The instruction's address, or the watched range's start, on the
    /// CPU's bus.
    pub address: u32,
    /// Watchpoints: the range's length in bytes.
    pub length: u32,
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
    /// For [`Action::Log`]: the message. Breakpoints replace `{r0}`…`{r15}`,
    /// `{sp}`, `{lr}`, `{pc}` and `{cpsr}` with their values; watchpoints
    /// `{pc}`, `{address}`, `{value}` and `{size}`.
    pub log_format: String,
    /// A name for lists.
    pub label: String,
}

impl Breakpoint {
    /// A pausing execution breakpoint on `cpu` at `address`.
    #[must_use]
    pub fn new(cpu: Cpu, address: u32) -> Self {
        Self {
            id: 0,
            kind: Kind::Execute,
            cpu: Some(cpu),
            address,
            length: 0,
            enabled: true,
            temporary: false,
            hits: 0,
            hit_target: 0,
            action: Action::Pause,
            log_format: String::new(),
            label: String::new(),
        }
    }

    /// A pausing watchpoint on `length` bytes from `address`, for `cpu`'s
    /// accesses (`None`: either CPU's).
    #[must_use]
    pub fn watch(kind: Kind, cpu: Option<Cpu>, address: u32, length: u32) -> Self {
        Self { kind, cpu, length, ..Self::new(Cpu::Arm9, address) }
    }

    /// Whether `access` by `cpu` hits this watchpoint.
    fn watches(&self, cpu: Cpu, access: &Access) -> bool {
        let kind = match self.kind {
            Kind::Execute => false,
            Kind::Read => !access.write,
            Kind::Write => access.write,
            Kind::Access => true,
        };
        let start = u64::from(canonical(self.address));
        let at = u64::from(canonical(access.address));
        kind && self.enabled
            && self.cpu.is_none_or(|c| c == cpu)
            && at < start + u64::from(self.length)
            && start < at + u64::from(access.size)
    }
}

/// An address with main RAM's mirrors folded onto `0x0200_0000`–`0x023F_FFFF`
/// (the same on both CPUs).
fn canonical(address: u32) -> u32 {
    if address >> 24 == 0x02 { 0x0200_0000 | (address & 0x3F_FFFF) } else { address }
}

/// A memory access that hit a watchpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchHit {
    /// The CPU that made it.
    pub cpu: Cpu,
    /// The instruction that made it.
    pub pc: u32,
    /// The access.
    pub access: Access,
}

/// Why the console paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// A client asked.
    Requested,
    /// A breakpoint (its id) was hit.
    Breakpoint(u64),
    /// A watchpoint (its id) was hit.
    Watchpoint(u64),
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
    /// For a watchpoint: the access that hit it.
    pub access: Option<WatchHit>,
}

/// Something clients are told about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The console paused.
    Paused(Pause),
    /// The console runs again.
    Resumed,
    /// A logging breakpoint or watchpoint was hit.
    Logged {
        /// The breakpoint.
        id: u64,
        /// Its CPU.
        cpu: Cpu,
        /// The instruction's address.
        pc: u32,
        /// Its formatted message.
        message: String,
        /// For a watchpoint: the access.
        access: Option<WatchHit>,
    },
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugError {
    /// The request needs the console paused.
    NotPaused,
    /// No breakpoint has this id.
    NoSuchBreakpoint(u64),
    /// The breakpoint cannot be set: what is wrong with it.
    BadBreakpoint(&'static str),
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPaused => f.write_str("execution is not paused"),
            Self::NoSuchBreakpoint(id) => write!(f, "no breakpoint {id}"),
            Self::BadBreakpoint(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for DebugError {}

/// What stopped the console, before it becomes a [`Pause`].
#[derive(Clone, Debug)]
struct Stop {
    reason: StopReason,
    cpu: Option<Cpu>,
    message: String,
    access: Option<WatchHit>,
}

impl Stop {
    fn new(reason: StopReason, cpu: Option<Cpu>) -> Self {
        Self { reason, cpu, message: String::new(), access: None }
    }
}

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
    /// Execution breakpoint ids by address, per CPU.
    by_address: [BTreeMap<u32, Vec<u64>>; 2],
    /// Watchpoint ids.
    watches: Vec<u64>,
    /// A watchpoint hit in the instruction that just ran.
    watch_stop: Option<Stop>,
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

    fn stop(&mut self, nds: &Nds, stop: Stop) -> Pause {
        self.run_to = [None; 2];
        self.steps = [None; 2];
        self.watch_stop = None;
        let Stop { reason, cpu, message, access } = stop;
        let pause = Pause { reason, cpu, pcs: pcs(nds), message, access };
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
                let stop = check.stop.take().unwrap_or(Stop::new(StopReason::Requested, None));
                self.stop(nds, stop);
                return true;
            }
        }
        false
    }

    /// Pauses (if running) and says where.
    pub fn pause(&mut self, nds: &Nds) -> Pause {
        match &self.paused {
            Some(pause) => pause.clone(),
            None => self.stop(nds, Stop::new(StopReason::Requested, None)),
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
            self.stop(nds, Stop { message, ..Stop::new(StopReason::Step, Some(cpu)) });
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
            self.stop(nds, Stop::new(StopReason::FrameAdvance, None));
        }
        self.paused.clone().unwrap_or_else(|| unreachable_pause(nds))
    }

    /// Forgets the pause and one-shot stops, for a console that was reset
    /// or replaced. Breakpoints stay; the console stays paused if it was.
    pub fn console_reset(&mut self, nds: &Nds) {
        self.run_to = [None; 2];
        self.steps = [None; 2];
        self.skip = [None; 2];
        self.watch_stop = None;
        if let Some(pause) = &mut self.paused {
            pause.pcs = pcs(nds);
        }
    }

    // ── Breakpoints ─────────────────────────────────────────────────────

    /// Adds a breakpoint or watchpoint (its `id` and `hits` are ignored)
    /// and returns it as set.
    pub fn set_breakpoint(&mut self, mut breakpoint: Breakpoint) -> Result<Breakpoint, DebugError> {
        match (breakpoint.kind, breakpoint.cpu) {
            (Kind::Execute, None) => {
                return Err(DebugError::BadBreakpoint("an execution breakpoint needs a CPU"));
            }
            (Kind::Execute, Some(_)) => {}
            _ if breakpoint.length == 0 => {
                return Err(DebugError::BadBreakpoint("a watchpoint needs a length"));
            }
            _ => {}
        }
        self.next_id += 1;
        breakpoint.id = self.next_id;
        breakpoint.hits = 0;
        match breakpoint.cpu {
            Some(cpu) if breakpoint.kind == Kind::Execute => self.by_address[cpu.index()]
                .entry(breakpoint.address)
                .or_default()
                .push(breakpoint.id),
            _ => self.watches.push(breakpoint.id),
        }
        self.breakpoints.insert(breakpoint.id, breakpoint.clone());
        Ok(breakpoint)
    }

    /// Removes a breakpoint or watchpoint.
    pub fn remove_breakpoint(&mut self, id: u64) -> Result<(), DebugError> {
        let breakpoint = self.breakpoints.remove(&id).ok_or(DebugError::NoSuchBreakpoint(id))?;
        match breakpoint.cpu {
            Some(cpu) if breakpoint.kind == Kind::Execute => {
                let by_address = &mut self.by_address[cpu.index()];
                if let Some(ids) = by_address.get_mut(&breakpoint.address) {
                    ids.retain(|&other| other != id);
                    if ids.is_empty() {
                        by_address.remove(&breakpoint.address);
                    }
                }
            }
            _ => self.watches.retain(|&other| other != id),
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
    fn check(&mut self, cpu: Cpu, arm: &Arm) -> Option<Stop> {
        let c = cpu.index();
        let pc = arm.pc();
        let skip = self.skip[c].take() == Some(pc);
        if let Some(left) = self.steps[c] {
            if left == 0 {
                return Some(Stop::new(StopReason::Step, Some(cpu)));
            }
            self.steps[c] = Some(left - 1);
        }
        if skip {
            return None;
        }
        if self.run_to[c] == Some(pc) {
            return Some(Stop::new(StopReason::RunTo, Some(cpu)));
        }
        let ids = self.by_address[c].get(&pc)?.clone();
        let mut stop = None;
        for id in ids {
            let Some(breakpoint) = self.hit(id) else { continue };
            match breakpoint.action {
                Action::Pause => stop = stop.or(Some(id)),
                Action::Log => {
                    let message = format_log(&breakpoint.log_format, arm);
                    self.events.push(Event::Logged { id, cpu, pc, message, access: None });
                }
            }
        }
        stop.map(|id| Stop::new(StopReason::Breakpoint(id), Some(cpu)))
    }

    /// Counts a hit of enabled breakpoint `id`; returns it when it acts on
    /// this hit (removing it if temporary).
    fn hit(&mut self, id: u64) -> Option<Breakpoint> {
        let breakpoint = self.breakpoints.get_mut(&id)?;
        if !breakpoint.enabled {
            return None;
        }
        breakpoint.hits += 1;
        if breakpoint.hit_target != 0 && breakpoint.hits != breakpoint.hit_target {
            return None;
        }
        let breakpoint = breakpoint.clone();
        if breakpoint.temporary {
            let _ = self.remove_breakpoint(id);
        }
        Some(breakpoint)
    }

    /// Checks an access by the instruction at `pc` against the watchpoints.
    fn check_access(&mut self, cpu: Cpu, pc: u32, access: Access) {
        let hits: Vec<u64> = self
            .watches
            .iter()
            .copied()
            .filter(|id| self.breakpoints.get(id).is_some_and(|w| w.watches(cpu, &access)))
            .collect();
        for id in hits {
            let Some(watch) = self.hit(id) else { continue };
            let hit = WatchHit { cpu, pc, access };
            match watch.action {
                Action::Pause => {
                    if self.watch_stop.is_none() {
                        let stop = Stop::new(StopReason::Watchpoint(id), Some(cpu));
                        self.watch_stop = Some(Stop { access: Some(hit), ..stop });
                    }
                }
                Action::Log => {
                    let message = format_access(&watch.log_format, &hit);
                    self.events.push(Event::Logged { id, cpu, pc, message, access: Some(hit) });
                }
            }
        }
    }
}

/// The probe: the debugger's checks, and what stopped the console.
struct Check<'a> {
    debugger: &'a mut Debugger,
    stop: Option<Stop>,
}

impl Probe for Check<'_> {
    fn stop(&mut self, cpu: usize, arm: &Arm) -> bool {
        self.stop = self.debugger.check(Cpu::from_index(cpu), arm);
        self.stop.is_some()
    }

    fn watching(&self) -> bool {
        !self.debugger.watches.is_empty()
    }

    fn access(&mut self, cpu: usize, pc: u32, access: Access) {
        self.debugger.check_access(Cpu::from_index(cpu), pc, access);
    }

    fn stop_after(&mut self, _: usize, _: &Arm) -> bool {
        self.stop = self.debugger.watch_stop.take();
        self.stop.is_some()
    }
}

fn pcs(nds: &Nds) -> [u32; 2] {
    [nds.arm9.pc(), nds.arm7.pc()]
}

/// A pause that should exist; stands in if it does not.
fn unreachable_pause(nds: &Nds) -> Pause {
    let Stop { reason, cpu, message, access } = Stop::new(StopReason::Requested, None);
    Pause { reason, cpu, pcs: pcs(nds), message, access }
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

/// Replaces `{pc}`, `{address}`, `{value}` (8 hex digits) and `{size}` in
/// a watchpoint's log message.
fn format_access(format: &str, hit: &WatchHit) -> String {
    let access = &hit.access;
    if format.is_empty() {
        let verb = if access.write { "write" } else { "read" };
        return format!(
            "{verb} of {} bytes at 0x{:08X} = 0x{:X} by 0x{:08X}",
            access.size, access.address, access.value, hit.pc
        );
    }
    format
        .replace("{pc}", &format!("{:08X}", hit.pc))
        .replace("{address}", &format!("{:08X}", access.address))
        .replace("{value}", &format!("{:08X}", access.value))
        .replace("{size}", &access.size.to_string())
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
        let a = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x100)).unwrap();
        let b = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x100)).unwrap();
        assert_ne!(a.id, b.id);
        assert!(debugger.armed());
        debugger.remove_breakpoint(a.id).unwrap();
        assert_eq!(debugger.remove_breakpoint(a.id), Err(DebugError::NoSuchBreakpoint(a.id)));
        assert_eq!(debugger.by_address[0][&0x100], [b.id]);
        debugger.remove_breakpoint(b.id).unwrap();
        assert!(debugger.by_address[0].is_empty());
        assert!(!debugger.armed());
    }

    #[test]
    fn watchpoints_match_ranges_kinds_cpus_and_mirrors() {
        let access = |address, size, write| Access { address, size, write, value: 0 };
        let w = Breakpoint::watch(Kind::Write, Some(Cpu::Arm9), 0x0200_1000, 4);
        assert!(w.watches(Cpu::Arm9, &access(0x0200_1000, 4, true)));
        assert!(w.watches(Cpu::Arm9, &access(0x0200_0FFE, 4, true)), "overlaps the start");
        assert!(w.watches(Cpu::Arm9, &access(0x0240_1003, 1, true)), "a mirror");
        assert!(!w.watches(Cpu::Arm9, &access(0x0200_1004, 4, true)));
        assert!(!w.watches(Cpu::Arm9, &access(0x0200_1000, 4, false)), "a read");
        assert!(!w.watches(Cpu::Arm7, &access(0x0200_1000, 4, true)), "the other CPU");
        let any = Breakpoint::watch(Kind::Access, None, 0x0200_1000, 1);
        assert!(any.watches(Cpu::Arm7, &access(0x0200_1000, 2, false)));

        let mut debugger = Debugger::new();
        let bad = Breakpoint::watch(Kind::Read, None, 0, 0);
        assert!(debugger.set_breakpoint(bad).is_err());
        let bad = Breakpoint { cpu: None, ..Breakpoint::new(Cpu::Arm9, 0) };
        assert!(debugger.set_breakpoint(bad).is_err());
        let id = debugger.set_breakpoint(any).unwrap().id;
        assert_eq!(debugger.watches, [id]);
        debugger.remove_breakpoint(id).unwrap();
        assert!(debugger.watches.is_empty());
    }
}
