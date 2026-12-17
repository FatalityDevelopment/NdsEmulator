//! The Console Debug Protocol services over the debugger engine.
//!
//! Served: Target, Session, Execution, Breakpoints, Memory, Registers,
//! Code, Threads (call stacks), Search, Snapshots, Media, Input and
//! Storage (the save chip), State (save states of the whole console),
//! Cheats and Trace (execution and access traces). Methods for features the DS does not have yet
//! (the assembler, audio) answer UNIMPLEMENTED, and Describe's
//! capabilities leave them out so clients grey them out.

mod cheats;
mod debug;
pub(crate) mod describe;
mod media;
mod search;
pub(crate) mod states;
mod storage;
mod threads;
mod trace;

use std::{path::PathBuf, sync::Arc, sync::atomic::Ordering};

use nds_debug::{Cpu, DebugError, Event, Pause, StopReason, WatchHit};
use tokio_stream::{
    StreamExt, wrappers::BroadcastStream, wrappers::errors::BroadcastStreamRecvError,
};
use tonic::{Request, Response, Status};

use crate::{
    MAX_MESSAGE_BYTES, Machine,
    host::{Host, Shared},
    proto::{
        self as cdp,
        breakpoints_server::BreakpointsServer,
        cheats_server::CheatsServer,
        code_server::CodeServer,
        event,
        execution_server::{Execution, ExecutionServer},
        input_server::InputServer,
        media_server::MediaServer,
        memory_server::MemoryServer,
        registers_server::RegistersServer,
        search_server::SearchServer,
        session_server::{Session, SessionServer},
        snapshots_server::SnapshotsServer,
        state_server::StateServer,
        storage_server::StorageServer,
        target_server::{Target, TargetServer},
        threads_server::ThreadsServer,
        trace_server::TraceServer,
    },
};

/// The protocol version this server speaks.
const VERSION: &str = "1.0";

/// The services served, for `Hello`.
const SERVICES: [&str; 16] = [
    "consoledbg.v1.Target",
    "consoledbg.v1.Session",
    "consoledbg.v1.Execution",
    "consoledbg.v1.Breakpoints",
    "consoledbg.v1.Memory",
    "consoledbg.v1.Registers",
    "consoledbg.v1.Code",
    "consoledbg.v1.Threads",
    "consoledbg.v1.Search",
    "consoledbg.v1.Snapshots",
    "consoledbg.v1.Media",
    "consoledbg.v1.Input",
    "consoledbg.v1.Storage",
    "consoledbg.v1.State",
    "consoledbg.v1.Cheats",
    "consoledbg.v1.Trace",
];

/// Optional features implemented (see the protocol's capabilities.md).
/// Every one holds for both CPUs.
pub(crate) const CAPABILITIES: [&str; 26] = [
    "breakpoints.exec",
    "breakpoints.memory",
    "breakpoints.condition",
    "breakpoints.log",
    "execution.step-over",
    "execution.step-out",
    "execution.run-to",
    "execution.frame-advance",
    "execution.reset",
    "memory.peek",
    "code.disassemble",
    "code.hints",
    "code.search",
    "call-stack",
    "search",
    "snapshots",
    "snapshots.history",
    "input.inject",
    "media.audio",
    "media.frames.png",
    "storage.create",
    "state.save",
    "state.load",
    "cheats.native",
    "trace.execution",
    "trace.access",
];

/// The CDP services.
#[derive(Clone)]
pub(crate) struct Cdp {
    pub(crate) host: Host,
    pub(crate) shared: Arc<Shared>,
}

type Reply<T> = Result<Response<T>, Status>;
type Streamed<T> = std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<T, Status>> + Send>>;

macro_rules! limited {
    ($server:ident, $service:expr) => {
        $server::new($service)
            .max_decoding_message_size(MAX_MESSAGE_BYTES)
            .max_encoding_message_size(MAX_MESSAGE_BYTES)
    };
}

impl Cdp {
    pub(crate) fn routes(self) -> tonic::service::Routes {
        let mut routes = tonic::service::RoutesBuilder::default();
        routes
            .add_service(limited!(TargetServer, self.clone()))
            .add_service(limited!(SessionServer, self.clone()))
            .add_service(limited!(ExecutionServer, self.clone()))
            .add_service(limited!(BreakpointsServer, self.clone()))
            .add_service(limited!(MemoryServer, self.clone()))
            .add_service(limited!(RegistersServer, self.clone()))
            .add_service(limited!(CodeServer, self.clone()))
            .add_service(limited!(ThreadsServer, self.clone()))
            .add_service(limited!(SearchServer, self.clone()))
            .add_service(limited!(SnapshotsServer, self.clone()))
            .add_service(limited!(MediaServer, self.clone()))
            .add_service(limited!(InputServer, self.clone()))
            .add_service(limited!(StorageServer, self.clone()))
            .add_service(limited!(StateServer, self.clone()))
            .add_service(limited!(CheatsServer, self.clone()))
            .add_service(limited!(TraceServer, self));
        routes.routes()
    }
}

// ── Conversions ─────────────────────────────────────────────────────────

/// A CPU id; empty means the ARM9.
pub(crate) fn cpu(id: &str) -> Result<Cpu, Status> {
    if id.is_empty() {
        return Ok(Cpu::Arm9);
    }
    Cpu::from_id(id).ok_or_else(|| Status::not_found(format!("no CPU {id:?} (arm9, arm7)")))
}

pub(crate) fn debug_error(error: DebugError) -> Status {
    match error {
        DebugError::NotPaused => Status::failed_precondition(error.to_string()),
        DebugError::NoSuchBreakpoint(_) => Status::not_found(error.to_string()),
        DebugError::BadBreakpoint(_) => Status::invalid_argument(error.to_string()),
        DebugError::NoCaller => Status::failed_precondition(error.to_string()),
    }
}

pub(crate) fn pause_info(pause: &Pause) -> cdp::PauseInfo {
    let (reason, breakpoint_id) = match pause.reason {
        StopReason::Requested => (cdp::PauseReason::Requested, None),
        StopReason::Breakpoint(id) => (cdp::PauseReason::Breakpoint, Some(id)),
        StopReason::Watchpoint(id) => (cdp::PauseReason::Watchpoint, Some(id)),
        StopReason::Step => (cdp::PauseReason::Step, None),
        StopReason::RunTo => (cdp::PauseReason::RunTo, None),
        StopReason::FrameAdvance => (cdp::PauseReason::FrameAdvance, None),
    };
    cdp::PauseInfo {
        reason: reason.into(),
        cpu: pause.cpu.map(|c| c.id().to_string()).unwrap_or_default(),
        pcs: Cpu::ALL
            .into_iter()
            .map(|c| (c.id().to_string(), u64::from(pause.pcs[c.index()])))
            .collect(),
        breakpoint_id,
        access: pause.access.as_ref().map(memory_access),
        message: pause.message.clone(),
    }
}

/// A watchpoint hit as CDP's: the address on the accessing CPU's bus.
fn memory_access(hit: &WatchHit) -> cdp::MemoryAccess {
    let value = hit.access.value;
    let bytes = value.to_le_bytes()[..usize::from(hit.access.size)].to_vec();
    cdp::MemoryAccess {
        address: Some(cdp::Address {
            space: hit.cpu.id().into(),
            address: u64::from(hit.access.address),
        }),
        length: u32::from(hit.access.size),
        write: hit.access.write,
        value: Some(cdp::Value { bytes, u64: Some(u64::from(value)) }),
        cpu: hit.cpu.id().into(),
        pc: u64::from(hit.pc),
    }
}

/// A debugger event as CDP's (without sequence numbers, which are per
/// stream).
pub(crate) fn event_kind(event: &Event) -> event::Kind {
    match event {
        Event::Paused(pause) => event::Kind::Paused(pause_info(pause)),
        Event::Resumed => event::Kind::Resumed(cdp::Resumed {}),
        Event::Logged { id, cpu, pc, message, access } => {
            event::Kind::BreakpointLogged(cdp::BreakpointLogged {
                breakpoint_id: *id,
                cpu: cpu.id().into(),
                pc: u64::from(*pc),
                message: message.clone(),
                access: access.as_ref().map(memory_access),
            })
        }
    }
}

/// Where both CPUs are, for a pause the debugger did not make.
fn pcs_now(machine: &Machine) -> [u32; 2] {
    [machine.nds.arm9.pc(), machine.nds.arm7.pc()]
}

// ── Target ──────────────────────────────────────────────────────────────

#[tonic::async_trait]
impl Target for Cdp {
    async fn hello(&self, request: Request<cdp::HelloRequest>) -> Reply<cdp::HelloReply> {
        let asked = request.into_inner().protocol_versions;
        if !asked.is_empty() && !asked.iter().any(|v| v.split('.').next() == Some("1")) {
            return Err(Status::failed_precondition(format!(
                "this server speaks CDP {VERSION}, not {}",
                asked.join(", ")
            )));
        }
        Ok(Response::new(cdp::HelloReply {
            protocol_version: VERSION.into(),
            emulator_name: "NdsEmulator".into(),
            emulator_version: env!("CARGO_PKG_VERSION").into(),
            max_message_bytes: MAX_MESSAGE_BYTES as u64,
            services: SERVICES.iter().map(|&s| s.into()).collect(),
        }))
    }

    async fn describe(&self, _: Request<cdp::DescribeRequest>) -> Reply<cdp::TargetDescription> {
        let revision = self.shared.revision.load(Ordering::Relaxed);
        let description =
            self.host.call(move |machine| describe::describe(machine, revision)).await?;
        Ok(Response::new(description))
    }

    async fn list_systems(
        &self,
        _: Request<cdp::ListSystemsRequest>,
    ) -> Reply<cdp::ListSystemsReply> {
        Ok(Response::new(cdp::ListSystemsReply {
            systems: vec![cdp::SystemEntry {
                system: Some(describe::system()),
                available: true,
                extensions: vec![".nds".into()],
            }],
            current: "nds".into(),
        }))
    }

    async fn select_system(
        &self,
        request: Request<cdp::SelectSystemRequest>,
    ) -> Reply<cdp::SelectSystemReply> {
        match request.into_inner().system.as_str() {
            "nds" => Ok(Response::new(cdp::SelectSystemReply {})),
            other => Err(Status::not_found(format!("NdsEmulator runs the DS, not {other:?}"))),
        }
    }

    async fn load_game(&self, request: Request<cdp::LoadGameRequest>) -> Reply<cdp::LoadGameReply> {
        let request = request.into_inner();
        if !matches!(request.system.as_str(), "" | "nds") {
            return Err(Status::not_found(format!(
                "NdsEmulator runs the DS, not {:?}",
                request.system
            )));
        }
        let path = PathBuf::from(request.path);
        let paused = request.start_paused;
        let game = self
            .host
            .call(move |machine| {
                machine.load(path)?;
                if paused {
                    machine.debugger.pause(&machine.nds);
                } else {
                    machine.debugger.resume(&machine.nds);
                }
                Ok::<_, String>(describe::game(machine))
            })
            .await?
            .map_err(Status::invalid_argument)?;
        self.shared.description_changed();
        Ok(Response::new(cdp::LoadGameReply { game }))
    }

    async fn unload_game(&self, _: Request<cdp::UnloadGameRequest>) -> Reply<cdp::UnloadGameReply> {
        self.host.call(Machine::unload).await?;
        self.shared.description_changed();
        Ok(Response::new(cdp::UnloadGameReply {}))
    }
}

// ── Session ─────────────────────────────────────────────────────────────

#[tonic::async_trait]
impl Session for Cdp {
    async fn status(&self, _: Request<cdp::StatusRequest>) -> Reply<cdp::StatusReply> {
        let (pause, game_loaded, frame, emulated_ns) = self
            .host
            .call(|machine| {
                (
                    machine.debugger.paused().cloned(),
                    machine.game.is_some(),
                    machine.nds.frames(),
                    nds_debug::emulated_ns(&machine.nds),
                )
            })
            .await?;
        let state = match (&pause, game_loaded) {
            (_, false) => cdp::RunState::NoGame,
            (Some(_), true) => cdp::RunState::Paused,
            (None, true) => cdp::RunState::Running,
        };
        Ok(Response::new(cdp::StatusReply {
            state: state.into(),
            pause: pause.as_ref().map(pause_info),
            frame,
            emulated_ns,
            game_loaded,
            description_revision: self.shared.revision.load(Ordering::Relaxed),
        }))
    }

    type EventsStream = Streamed<cdp::Event>;

    async fn events(&self, _: Request<cdp::EventsRequest>) -> Reply<Self::EventsStream> {
        let shared = Arc::clone(&self.shared);
        let mut sequence = 0u64;
        let mut dropped = 0u64;
        let events = BroadcastStream::new(shared.events.subscribe()).filter_map(move |item| {
            let kind = match item {
                Ok(kind) => kind,
                Err(BroadcastStreamRecvError::Lagged(lost)) => {
                    dropped += lost;
                    return None;
                }
            };
            sequence += 1;
            Some(Ok(cdp::Event {
                sequence,
                dropped: std::mem::take(&mut dropped),
                frame: shared.frame(),
                kind: Some(kind),
            }))
        });
        Ok(Response::new(Box::pin(events)))
    }
}

// ── Execution ───────────────────────────────────────────────────────────

#[tonic::async_trait]
impl Execution for Cdp {
    async fn pause(&self, _: Request<cdp::PauseRequest>) -> Reply<cdp::PauseReply> {
        let pause = self.host.call(|m| m.debugger.pause(&m.nds)).await?;
        Ok(Response::new(cdp::PauseReply { pause: Some(pause_info(&pause)) }))
    }

    async fn resume(&self, _: Request<cdp::ResumeRequest>) -> Reply<cdp::ResumeReply> {
        self.host.call(|m| m.debugger.resume(&m.nds)).await?;
        Ok(Response::new(cdp::ResumeReply {}))
    }

    async fn step(&self, request: Request<cdp::StepRequest>) -> Reply<cdp::StepReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        let count = request.count.max(1);
        let kind = cdp::StepKind::try_from(request.kind).unwrap_or(cdp::StepKind::Into);
        let pause = match kind {
            cdp::StepKind::Into | cdp::StepKind::Unspecified => self
                .host
                .call(move |m| m.debugger.step(&mut m.nds, cpu, u64::from(count)))
                .await?
                .map_err(debug_error)?,
            cdp::StepKind::Over | cdp::StepKind::Out => self
                .host
                .call(move |m| {
                    let out = kind == cdp::StepKind::Out;
                    let mut pause = None;
                    for _ in 0..count {
                        pause = if out {
                            m.debugger.step_out(&mut m.nds, cpu)?
                        } else {
                            m.debugger.step_over(&mut m.nds, cpu)?
                        };
                        // A call still running, or a breakpoint, ends the steps.
                        match &pause {
                            Some(p) if p.reason == StopReason::Step => {}
                            _ => break,
                        }
                    }
                    Ok(pause.unwrap_or_else(|| Pause {
                        reason: StopReason::Step,
                        cpu: Some(cpu),
                        pcs: pcs_now(m),
                        message: "the function has not returned yet; it pauses when it does".into(),
                        access: None,
                    }))
                })
                .await?
                .map_err(debug_error)?,
        };
        Ok(Response::new(cdp::StepReply { pause: Some(pause_info(&pause)) }))
    }

    async fn run_to(&self, request: Request<cdp::RunToRequest>) -> Reply<cdp::RunToReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        let address = u32::try_from(request.address)
            .map_err(|_| Status::invalid_argument("DS addresses are 32-bit"))?;
        self.host.call(move |m| m.debugger.run_to(&m.nds, cpu, address)).await?;
        Ok(Response::new(cdp::RunToReply {}))
    }

    async fn frame_advance(
        &self,
        request: Request<cdp::FrameAdvanceRequest>,
    ) -> Reply<cdp::FrameAdvanceReply> {
        let count = request.into_inner().count.max(1);
        let pause = self.host.call(move |m| m.debugger.frame_advance(&mut m.nds, count)).await?;
        Ok(Response::new(cdp::FrameAdvanceReply { pause: Some(pause_info(&pause)) }))
    }

    async fn reset(&self, _: Request<cdp::ResetRequest>) -> Reply<cdp::ResetReply> {
        // Without a BIOS there is no reset button to emulate: both resets
        // restart the game.
        self.host.call(Machine::reset).await?;
        Ok(Response::new(cdp::ResetReply {}))
    }
}
