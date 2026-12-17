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
//! A breakpoint or watchpoint may have a condition (see [`crate::expr`]
//! for the language): it acts only when the condition holds, and only
//! those hits count. A hit, conditional or logging, breaks the slice so
//! the condition and the log message can read anything (memory included);
//! when nothing stops there, the slice goes on as if never broken.
//! Watchpoint conditions see the registers after the instruction, and
//! `address`, `value` and `size` of the access.
//!
//! Stepping, stepping over or out of a call and frame advance run to
//! completion inside the call (with a budget, so a CPU halted with no interrupt to
//! wake it cannot hang the caller); run-to returns at once and pauses when
//! reached.

use std::collections::BTreeMap;

use nds_arm::Arm;
use nds_system::{Access, Nds, Probe, lcd::FRAME_CYCLES, scheduler::ARM9_CLOCK};

use crate::{
    Cpu, disasm,
    expr::Env,
    expr::Expr,
    registers, space, stack,
    trace::{Trace, TraceKind},
};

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
    /// Act only when this expression is not 0 (empty: always). See
    /// [`crate::expr`].
    pub condition: String,
    /// What a hit does.
    pub action: Action,
    /// For [`Action::Log`]: the message. Each `{expression}` becomes its
    /// value (8 hex digits): registers (`{r0}`, `{lr}`), memory
    /// (`{u16[r4]}`), and for watchpoints `{address}`, `{value}`, `{size}`
    /// and `{pc}` (the accessing instruction's).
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
            condition: String::new(),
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugError {
    /// The request needs the console paused.
    NotPaused,
    /// No breakpoint has this id.
    NoSuchBreakpoint(u64),
    /// The breakpoint cannot be set: what is wrong with it.
    BadBreakpoint(String),
    /// Step out cannot tell where the function returns to.
    NoCaller,
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPaused => f.write_str("execution is not paused"),
            Self::NoSuchBreakpoint(id) => write!(f, "no breakpoint {id}"),
            Self::BadBreakpoint(why) => f.write_str(why),
            Self::NoCaller => f.write_str("cannot tell where this function returns to"),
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
    /// Parsed conditions, by breakpoint id.
    conditions: BTreeMap<u64, Expr>,
    /// Watchpoint hits in the instruction that just ran, not yet weighed.
    watch_hits: Vec<(u64, WatchHit)>,
    /// One-shot stops (run to, step over and out), per CPU: the address,
    /// and the lowest stack pointer to stop at (a recursive call's return
    /// to the same address, deeper in the stack, runs on).
    run_to: [Option<(u32, u32)>; 2],
    /// Instructions left to run before a step stops, per CPU.
    steps: [Option<u64>; 2],
    /// The instruction each CPU is not to stop at: the first one after
    /// resuming, so a breakpoint there does not hit again at once.
    skip: [Option<u32>; 2],
    /// The instruction each CPU's step count has already counted: one
    /// whose breakpoints were weighed and did not stop it.
    counted: [Option<u32>; 2],
    next_id: u64,
    events: Vec<Event>,
    /// The trace, if one was started (see [`crate::trace`]).
    trace: Option<Trace>,
    /// The frame the slice being run started in, for trace records.
    frame: u64,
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
            || self.trace.as_ref().is_some_and(|t| t.running)
    }

    fn stop(&mut self, nds: &Nds, stop: Stop) -> Pause {
        self.run_to = [None; 2];
        self.steps = [None; 2];
        self.counted = [None; 2];
        self.watch_hits.clear();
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
        self.counted = [None; 2];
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
            self.frame = nds.frames();
            let mut check = Check { debugger: self, verdict: None };
            if nds.run_slice_probed(&mut check).is_some() {
                let stop = match check.verdict.take() {
                    Some(Verdict::Stop(stop)) => Some(stop),
                    Some(Verdict::Breakpoints(cpu)) => self.weigh_breakpoints(nds, cpu),
                    Some(Verdict::Watchpoints) => self.weigh_watchpoints(nds),
                    None => Some(Stop::new(StopReason::Requested, None)),
                };
                if let Some(stop) = stop {
                    self.stop(nds, stop);
                    return true;
                }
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
        self.run_until_return(nds, cpu, after, 0)
    }

    /// Steps out of the function `cpu` is in: runs until it returns to its
    /// caller (found as [`call_stack`](crate::stack::call_stack) finds
    /// it). Like [`Debugger::step_over`], a function that does not return
    /// within [`STEP_OVER_BUDGET`] keeps running and pauses when it does.
    pub fn step_out(&mut self, nds: &mut Nds, cpu: Cpu) -> Result<Option<Pause>, DebugError> {
        if self.paused.is_none() {
            return Err(DebugError::NotPaused);
        }
        let ret = stack::return_of(nds, cpu).ok_or(DebugError::NoCaller)?;
        self.run_until_return(nds, cpu, ret.address & !1, ret.sp)
    }

    /// Runs until `cpu` reaches `address` with its stack pointer at least
    /// `sp`; pauses there as a step.
    fn run_until_return(
        &mut self,
        nds: &mut Nds,
        cpu: Cpu,
        address: u32,
        sp: u32,
    ) -> Result<Option<Pause>, DebugError> {
        self.leave_pause(nds);
        self.run_to[cpu.index()] = Some((address, sp));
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
        self.run_to[cpu.index()] = Some((address, 0));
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
        self.counted = [None; 2];
        self.watch_hits.clear();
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
                return Err(DebugError::BadBreakpoint(
                    "an execution breakpoint needs a CPU".into(),
                ));
            }
            (Kind::Execute, Some(_)) => {}
            _ if breakpoint.length == 0 => {
                return Err(DebugError::BadBreakpoint("a watchpoint needs a length".into()));
            }
            _ => {}
        }
        let condition = match breakpoint.condition.trim() {
            "" => None,
            text => Some(compile(text, &breakpoint)?),
        };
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
        if let Some(condition) = condition {
            self.conditions.insert(breakpoint.id, condition);
        }
        self.breakpoints.insert(breakpoint.id, breakpoint.clone());
        Ok(breakpoint)
    }

    /// Removes a breakpoint or watchpoint.
    pub fn remove_breakpoint(&mut self, id: u64) -> Result<(), DebugError> {
        let breakpoint = self.breakpoints.remove(&id).ok_or(DebugError::NoSuchBreakpoint(id))?;
        self.conditions.remove(&id);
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

    // ── Traces ──────────────────────────────────────────────────────────

    /// Starts a trace of `cpus` (both when empty), ending any other;
    /// returns its id. An access trace records the accesses to `ranges`;
    /// an execution trace the instructions run in them (all when empty).
    pub fn start_trace(
        &mut self,
        kind: TraceKind,
        cpus: &[Cpu],
        ranges: Vec<(u32, u32)>,
        limit: usize,
    ) -> u64 {
        self.next_id += 1;
        self.trace = Some(Trace::new(self.next_id, kind, cpus, ranges, limit));
        self.next_id
    }

    /// Stops trace `id`; how many records it kept, or `None` for no such
    /// trace.
    pub fn stop_trace(&mut self, id: u64) -> Option<usize> {
        let t = self.trace.as_mut().filter(|t| t.id == id)?;
        t.running = false;
        Some(t.records.len())
    }

    /// Trace `id`.
    #[must_use]
    pub fn trace(&self, id: u64) -> Option<&Trace> {
        self.trace.as_ref().filter(|t| t.id == id)
    }

    /// Checks `cpu`'s next instruction: whether to stop there, or weigh
    /// its breakpoints first.
    fn check(&mut self, cpu: Cpu, arm: &Arm) -> Option<Verdict> {
        let c = cpu.index();
        let pc = arm.pc();
        let skip = self.skip[c].take() == Some(pc);
        // An instruction checked again after a stop or a weighing was
        // recorded the first time.
        if !skip && let Some(t) = &mut self.trace {
            t.instruction(cpu, pc, self.frame);
        }
        if self.counted[c].take() != Some(pc)
            && let Some(left) = self.steps[c]
        {
            if left == 0 {
                return Some(Verdict::Stop(Stop::new(StopReason::Step, Some(cpu))));
            }
            self.steps[c] = Some(left - 1);
        }
        if skip {
            return None;
        }
        if let Some((address, sp)) = self.run_to[c]
            && address == pc
            && arm.reg(13) >= sp
        {
            return Some(Verdict::Stop(Stop::new(StopReason::RunTo, Some(cpu))));
        }
        let ids = self.by_address[c].get(&pc)?;
        ids.iter()
            .any(|id| self.breakpoints.get(id).is_some_and(|b| b.enabled))
            .then_some(Verdict::Breakpoints(cpu))
    }

    /// Weighs the breakpoints at `cpu`'s PC: counts the hits whose
    /// condition holds, logs, and says whether one stops the console. If
    /// none does, the CPU runs the instruction when the slice goes on.
    fn weigh_breakpoints(&mut self, nds: &mut Nds, cpu: Cpu) -> Option<Stop> {
        let c = cpu.index();
        let pc = cpu.arm(nds).pc();
        let ids = self.by_address[c].get(&pc).cloned().unwrap_or_default();
        let mut stop = None;
        for id in ids {
            let mut scope = Scope { nds: &mut *nds, cpu, hit: None };
            let Some((breakpoint, message)) = self.hit(id, &mut scope) else { continue };
            match breakpoint.action {
                Action::Pause => {
                    if stop.is_none() {
                        stop = Some(Stop {
                            message,
                            ..Stop::new(StopReason::Breakpoint(id), Some(cpu))
                        });
                    }
                }
                Action::Log => {
                    let message = format_log(&breakpoint.log_format, &mut scope);
                    self.events.push(Event::Logged { id, cpu, pc, message, access: None });
                }
            }
        }
        if stop.is_none() {
            self.skip[c] = Some(pc);
            self.counted[c] = Some(pc);
        }
        stop
    }

    /// Weighs the watchpoint hits of the instruction that just ran.
    fn weigh_watchpoints(&mut self, nds: &mut Nds) -> Option<Stop> {
        let mut stop = None;
        for (id, hit) in std::mem::take(&mut self.watch_hits) {
            let mut scope = Scope { nds: &mut *nds, cpu: hit.cpu, hit: Some(hit) };
            let Some((watch, message)) = self.hit(id, &mut scope) else { continue };
            match watch.action {
                Action::Pause => {
                    if stop.is_none() {
                        let reason = StopReason::Watchpoint(id);
                        stop = Some(Stop {
                            message,
                            access: Some(hit),
                            ..Stop::new(reason, Some(hit.cpu))
                        });
                    }
                }
                Action::Log => {
                    let message = format_log(&watch.log_format, &mut scope);
                    let (cpu, pc) = (hit.cpu, hit.pc);
                    self.events.push(Event::Logged { id, cpu, pc, message, access: Some(hit) });
                }
            }
        }
        stop
    }

    /// Counts a hit of enabled breakpoint `id` whose condition holds in
    /// `scope`; returns it when it acts on this hit (removing it if
    /// temporary), with a note if its condition could not be evaluated
    /// (it then acts, so the problem is seen).
    fn hit(&mut self, id: u64, scope: &mut Scope<'_>) -> Option<(Breakpoint, String)> {
        if !self.breakpoints.get(&id)?.enabled {
            return None;
        }
        let mut note = String::new();
        if let Some(condition) = self.conditions.get(&id) {
            match condition.eval(scope) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(error) => note = format!("its condition failed: {error}"),
            }
        }
        let breakpoint = self.breakpoints.get_mut(&id)?;
        breakpoint.hits += 1;
        if breakpoint.hit_target != 0 && breakpoint.hits != breakpoint.hit_target {
            return None;
        }
        let breakpoint = breakpoint.clone();
        if breakpoint.temporary {
            let _ = self.remove_breakpoint(id);
        }
        Some((breakpoint, note))
    }

    /// Records the watchpoints an access by the instruction at `pc` hits,
    /// to weigh once the instruction has run.
    fn check_access(&mut self, cpu: Cpu, pc: u32, access: Access) {
        if let Some(t) = &mut self.trace {
            t.access(cpu, pc, access, self.frame);
        }
        for &id in &self.watches {
            if self.breakpoints.get(&id).is_some_and(|w| w.watches(cpu, &access)) {
                self.watch_hits.push((id, WatchHit { cpu, pc, access }));
            }
        }
    }
}

/// Parses `text`, the condition of `breakpoint`, checking its names: the
/// CPU's registers, and for watchpoints the access's.
fn compile(text: &str, breakpoint: &Breakpoint) -> Result<Expr, DebugError> {
    let bad = |why: String| DebugError::BadBreakpoint(format!("condition `{text}`: {why}"));
    let expr = Expr::parse(text).map_err(bad)?;
    let (names, spaces) = expr.names();
    let cpu = breakpoint.cpu.unwrap_or(Cpu::Arm9);
    let watch = breakpoint.kind != Kind::Execute;
    for name in names {
        let known = registers::find(cpu, name).is_some()
            || (watch && ["address", "value", "size"].contains(&name));
        if !known {
            return Err(bad(format!("no register `{name}`")));
        }
    }
    if let Some(space) = spaces.into_iter().find(|s| space::find(s).is_none()) {
        return Err(bad(format!("no memory space `{space}`")));
    }
    Ok(expr)
}

/// What conditions and log messages see: a CPU's registers and memory,
/// and for a watchpoint the access.
struct Scope<'a> {
    nds: &'a mut Nds,
    cpu: Cpu,
    hit: Option<WatchHit>,
}

impl Env for Scope<'_> {
    fn name(&mut self, name: &str) -> Option<i64> {
        if let Some(hit) = &self.hit {
            match name {
                "address" => return Some(i64::from(hit.access.address)),
                "value" => return Some(i64::from(hit.access.value)),
                "size" => return Some(i64::from(hit.access.size)),
                "pc" | "r15" => return Some(i64::from(hit.pc)),
                _ => {}
            }
        }
        registers::read(self.nds, self.cpu, name).map(i64::from)
    }

    fn load(&mut self, space: Option<&str>, address: u64, size: u8) -> Result<u64, String> {
        let id = space.unwrap_or(self.cpu.id());
        let space = space::find(id).ok_or_else(|| format!("no memory space `{id}`"))?;
        let (bytes, unreadable) = space::read(self.nds, space, address, usize::from(size), true);
        if !unreadable.is_empty() {
            return Err(format!("{id}:{address:#x} cannot be read"));
        }
        Ok(bytes.iter().rev().fold(0, |value, &b| value << 8 | u64::from(b)))
    }
}

/// What the probe found at an instruction.
enum Verdict {
    /// Stop here.
    Stop(Stop),
    /// Weigh the breakpoints at this CPU's PC.
    Breakpoints(Cpu),
    /// Weigh the watchpoint hits of the instruction that ran.
    Watchpoints,
}

/// The probe: the debugger's checks, and what stopped the console.
struct Check<'a> {
    debugger: &'a mut Debugger,
    verdict: Option<Verdict>,
}

impl Probe for Check<'_> {
    fn stop(&mut self, cpu: usize, arm: &Arm) -> bool {
        self.verdict = self.debugger.check(Cpu::from_index(cpu), arm);
        self.verdict.is_some()
    }

    fn watching(&self) -> bool {
        !self.debugger.watches.is_empty()
            || self.debugger.trace.as_ref().is_some_and(|t| t.recording(TraceKind::Access))
    }

    fn access(&mut self, cpu: usize, pc: u32, access: Access) {
        self.debugger.check_access(Cpu::from_index(cpu), pc, access);
    }

    fn stop_after(&mut self, _: usize, _: &Arm) -> bool {
        if self.debugger.watch_hits.is_empty() {
            return false;
        }
        self.verdict = Some(Verdict::Watchpoints);
        true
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

/// A log message: each `{expression}` in `format` becomes its value in
/// `scope` (8 hex digits, or 16 when it needs them); text that does not
/// parse stays as written, and a failed evaluation shows as `{?}`. An
/// empty format says where, and for a watchpoint what, was hit.
fn format_log(format: &str, scope: &mut Scope<'_>) -> String {
    if format.is_empty() {
        let pc = scope.name("pc").unwrap_or_default();
        return match scope.hit {
            None => format!("hit at 0x{pc:08X}"),
            Some(WatchHit { access, .. }) => format!(
                "{} of {} bytes at 0x{:08X} = 0x{:X} by 0x{pc:08X}",
                if access.write { "write" } else { "read" },
                access.size,
                access.address,
                access.value
            ),
        };
    }
    let mut out = String::with_capacity(format.len());
    let mut rest = format;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            rest = &rest[open..];
            break;
        };
        let text = &rest[open + 1..open + close];
        match Expr::parse(text).map(|e| e.eval(scope)) {
            Ok(Ok(value)) => out.push_str(&hex(value)),
            Ok(Err(_)) => out.push_str("{?}"),
            Err(_) => out.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

/// A value as 8 hex digits, or 16 when it does not fit 32 bits.
fn hex(value: i64) -> String {
    if (-(1 << 31)..1 << 32).contains(&value) {
        format!("{:08X}", value as u32)
    } else {
        format!("{:016X}", value as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_messages_evaluate_expressions() {
        let mut nds = Nds::new();
        nds.arm9.set_reg(0, 0x1234);
        nds.arm9.set_reg(15, 0x0200_0000);
        space::write(&mut nds, space::find("main-ram").unwrap(), 0x10, &[0xFE, 0xFF]);
        let mut scope = Scope { nds: &mut nds, cpu: Cpu::Arm9, hit: None };
        assert_eq!(
            format_log("r0={r0} at {pc} {r0 + 1} {s16[0x02000010]} {x} {1 +} {r16", &mut scope),
            "r0=00001234 at 02000000 00001235 FFFFFFFE {?} {1 +} {r16"
        );
        assert_eq!(format_log("", &mut scope), "hit at 0x02000000");
        let access = Access { address: 0x0200_0010, size: 2, write: true, value: 0xFFFE };
        scope.hit = Some(WatchHit { cpu: Cpu::Arm9, pc: 0x0200_0100, access });
        assert_eq!(format_log("{pc}: {value} {size}", &mut scope), "02000100: 0000FFFE 00000002");
        assert_eq!(
            format_log("", &mut scope),
            "write of 2 bytes at 0x02000010 = 0xFFFE by 0x02000100"
        );
        assert_eq!(hex(-1), "FFFFFFFF");
        assert_eq!(hex(1 << 40), "0000010000000000");
    }

    #[test]
    fn conditions_are_checked_when_set() {
        let mut debugger = Debugger::new();
        let with = |condition: &str, kind| Breakpoint {
            condition: condition.into(),
            ..Breakpoint::watch(kind, Some(Cpu::Arm9), 0x0200_0000, 4)
        };
        assert!(
            debugger.set_breakpoint(with("r0 == 1 && u32[main-ram:4] > 2", Kind::Execute)).is_ok()
        );
        assert!(debugger.set_breakpoint(with("value == 3", Kind::Write)).is_ok());
        for (bad, kind) in
            [("value == 3", Kind::Execute), ("r0 ==", Kind::Execute), ("u8[nope:0]", Kind::Read)]
        {
            let error = debugger.set_breakpoint(with(bad, kind)).unwrap_err();
            assert!(matches!(error, DebugError::BadBreakpoint(_)), "{bad}: {error}");
        }
        assert_eq!(debugger.conditions.len(), 2);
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
