//! The emulator's MCP server: debugger tools for AI assistants.
//!
//! The tools are a client of the debug server (`nds run game.nds
//! --debug-server …`): `nds mcp --attach <address>` serves them over stdio
//! for MCP hosts that launch a command, and adds nothing to the emulator
//! process. They speak the Console Debug Protocol, as Code Designer Studio
//! does, so both can debug the same game at once.
//!
//! Tools take addresses as text (`0x0200_0000` or decimal) and answer in
//! text an assistant can read: hex dumps, register files, disassembly;
//! screenshots are images.
//!
//! [`NdsTools::new`] with `readonly` leaves out the tools that change the
//! game's state (memory, registers, buttons, loading a save state). Execution control (pause,
//! step, breakpoints) stays: it changes when the game runs, not what it
//! does.

mod text;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use nds_debug_server::{
    MAX_MESSAGE_BYTES,
    proto::{
        self as cdp, breakpoints_client::BreakpointsClient, cheats_client::CheatsClient,
        code_client::CodeClient, event, execution_client::ExecutionClient,
        input_client::InputClient, media_client::MediaClient, memory_client::MemoryClient,
        registers_client::RegistersClient, search_client::SearchClient,
        session_client::SessionClient, snapshots_client::SnapshotsClient,
        state_client::StateClient, target_client::TargetClient, threads_client::ThreadsClient,
        trace_client::TraceClient,
    },
};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_stream::StreamExt;
use tonic::transport::{Channel, Endpoint};

/// Most bytes `nds_read_memory` shows.
const MAX_DUMP: u64 = 4096;
/// Most instructions `nds_disassemble` shows.
const MAX_LINES: u32 = 512;
/// How long tools that run the console wait for it to stop by default.
const DEFAULT_WAIT_MS: u64 = 5000;
/// Tools left out with `readonly`.
const WRITE_TOOLS: [&str; 8] = [
    "nds_write_memory",
    "nds_set_register",
    "nds_press",
    "nds_touch",
    "nds_load_state",
    "nds_add_cheat",
    "nds_remove_cheat",
    "nds_enable_cheat",
];
/// The registers `nds_registers` shows, in order.
const REGISTERS: [&str; 16] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr",
    "pc",
];

type ToolResult = Result<CallToolResult, ErrorData>;

/// The tools, connected (lazily) to one debug server.
#[derive(Clone)]
pub struct NdsTools {
    channel: Channel,
    /// Where the debug server is, for error messages.
    addr: String,
    /// The value type of the search this server started, so later scans
    /// read their values the same way (`u32` for a search started
    /// elsewhere).
    search_type: Arc<Mutex<cdp::ScanValueType>>,
    tool_router: ToolRouter<Self>,
}

impl std::fmt::Debug for NdsTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NdsTools").field("addr", &self.addr).finish_non_exhaustive()
    }
}

/// [`serve_stdio`] on a runtime of its own, for callers without one.
pub fn run_stdio(addr: &str, readonly: bool) -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(serve_stdio(addr, readonly))
}

/// Serves the tools over stdio until the host closes it.
pub async fn serve_stdio(addr: &str, readonly: bool) -> Result<(), String> {
    let tools = NdsTools::new(addr, readonly)?;
    let running = tools.serve(rmcp::transport::stdio()).await.map_err(|e| e.to_string())?;
    running.waiting().await.map_err(|e| e.to_string())?;
    Ok(())
}

fn ok(text: impl Into<String>) -> ToolResult {
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

fn fail(text: impl Into<String>) -> ToolResult {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
}

/// Turns argument errors and gRPC failures into tool errors (shown to the
/// assistant) rather than protocol errors.
macro_rules! tri {
    ($self:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => return fail($self.explain(error)),
        }
    };
}

/// Something a tool call can fail with.
enum Problem {
    Argument(String),
    Rpc(tonic::Status),
}

impl From<String> for Problem {
    fn from(text: String) -> Self {
        Self::Argument(text)
    }
}

impl From<tonic::Status> for Problem {
    fn from(status: tonic::Status) -> Self {
        Self::Rpc(status)
    }
}

impl NdsTools {
    /// Tools for the debug server at `addr` (`host:port`). Nothing connects
    /// until a tool is called, so the emulator may start later.
    pub fn new(addr: &str, readonly: bool) -> Result<Self, String> {
        let channel = Endpoint::from_shared(format!("http://{addr}"))
            .map_err(|e| format!("bad debug server address {addr}: {e}"))?
            .connect_lazy();
        let mut tool_router = Self::tool_router();
        if readonly {
            for name in WRITE_TOOLS {
                tool_router.remove_route(name);
            }
        }
        Ok(Self {
            channel,
            addr: addr.into(),
            search_type: Arc::new(Mutex::new(cdp::ScanValueType::U32)),
            tool_router,
        })
    }

    fn explain(&self, problem: impl Into<Problem>) -> String {
        match problem.into() {
            Problem::Argument(text) => text,
            Problem::Rpc(status) if status.code() == tonic::Code::Unavailable => format!(
                "cannot reach the emulator's debug server at {}: start it with \
                 `nds run game.nds --debug-server {}` ({})",
                self.addr,
                self.addr,
                status.message()
            ),
            Problem::Rpc(status) => format!("{:?}: {}", status.code(), status.message()),
        }
    }

    fn session(&self) -> SessionClient<Channel> {
        SessionClient::new(self.channel.clone())
    }

    fn execution(&self) -> ExecutionClient<Channel> {
        ExecutionClient::new(self.channel.clone())
    }

    fn breakpoints(&self) -> BreakpointsClient<Channel> {
        BreakpointsClient::new(self.channel.clone())
    }

    /// Subscribes to events, runs `start`, then waits up to `wait_ms` for
    /// the console to pause; describes where it stopped.
    async fn run_until_paused<F>(&self, wait_ms: Option<u64>, start: F) -> Result<String, Problem>
    where
        F: Future<Output = Result<(), tonic::Status>>,
    {
        let events = self.session().events(cdp::EventsRequest { after: 0 }).await?.into_inner();
        start.await?;
        self.next_pause(events, wait_ms).await
    }

    /// The next pause `events` (subscribed already) report, within `wait_ms`.
    async fn next_pause(
        &self,
        mut events: tonic::Streaming<cdp::Event>,
        wait_ms: Option<u64>,
    ) -> Result<String, Problem> {
        let wait = Duration::from_millis(wait_ms.unwrap_or(DEFAULT_WAIT_MS));
        let paused = tokio::time::timeout(wait, async {
            while let Some(event) = events.next().await {
                if let Some(event::Kind::Paused(pause)) = event?.kind {
                    return Ok(Some(pause));
                }
            }
            Ok::<_, tonic::Status>(None)
        })
        .await;
        match paused {
            Ok(Ok(Some(pause))) => Ok(describe_pause(&pause)),
            Ok(Ok(None)) => Ok("the event stream ended before a pause".into()),
            Ok(Err(status)) => Err(status.into()),
            Err(_) => Ok(format!("still running after {} ms", wait.as_millis())),
        }
    }

    /// The `gpr` and `status` registers of `cpu`.
    async fn registers(&self, cpu: &str) -> Result<cdp::ReadRegistersReply, Problem> {
        let request = cdp::ReadRegistersRequest {
            cpu: cpu.into(),
            groups: vec!["gpr".into(), "status".into()],
        };
        Ok(RegistersClient::new(self.channel.clone()).read(request).await?.into_inner())
    }
}

/// Both CPUs' program counters: `arm9 02000800, arm7 037f8000`.
fn pcs(pcs: &std::collections::HashMap<String, u64>) -> String {
    ["arm9", "arm7"]
        .iter()
        .filter_map(|&cpu| pcs.get(cpu).map(|pc| format!("{cpu} {pc:08x}")))
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_pause(pause: &cdp::PauseInfo) -> String {
    use cdp::PauseReason as R;
    let id = pause.breakpoint_id.unwrap_or_default();
    let mut why = match R::try_from(pause.reason).unwrap_or(R::Unspecified) {
        R::Requested => "paused on request".into(),
        R::Breakpoint => format!("{} stopped at breakpoint {id}", pause.cpu),
        R::Watchpoint => match &pause.access {
            Some(access) => format!(
                "stopped by watchpoint {id}: the {} instruction at {:08x} {} {} bytes at {:08x} \
                 (value {:x})",
                access.cpu,
                access.pc,
                if access.write { "wrote" } else { "read" },
                access.length,
                access.address.as_ref().map_or(0, |a| a.address),
                access.value.as_ref().and_then(|v| v.u64).unwrap_or_default()
            ),
            None => format!("stopped by watchpoint {id}"),
        },
        R::Step => format!("{} stepped", pause.cpu),
        R::RunTo => format!("{} reached the run-to address", pause.cpu),
        R::FrameAdvance => "frame advance done".into(),
        R::Exception => format!("{} stopped by an exception", pause.cpu),
        R::GameLoaded => "a game was loaded".into(),
        R::Unspecified => "paused".into(),
    };
    if !pause.message.is_empty() {
        why.push_str(&format!(" ({})", pause.message));
    }
    format!("{why}; pc {}", pcs(&pause.pcs))
}

fn breakpoint_line(b: &cdp::Breakpoint) -> String {
    use cdp::BreakpointKind as K;
    let address = b.address.as_ref().map_or(0, |a| a.address);
    let cpu = if b.cpu.is_empty() { "either CPU" } else { b.cpu.as_str() };
    let what = match K::try_from(b.kind).unwrap_or(K::Execute) {
        K::Read => format!("read watchpoint on {address:08x}+{} ({cpu})", b.length),
        K::Write => format!("write watchpoint on {address:08x}+{} ({cpu})", b.length),
        K::Access => format!("access watchpoint on {address:08x}+{} ({cpu})", b.length),
        _ => format!("breakpoint at {address:08x} ({cpu})"),
    };
    let mut notes = vec![format!("{} hits", b.hits)];
    if b.action == cdp::BreakpointAction::Log as i32 {
        notes.push("logs".into());
    }
    if b.hit_target > 0 {
        notes.push(format!("stops from hit {}", b.hit_target));
    }
    if !b.condition.is_empty() {
        notes.push(format!("if {}", b.condition));
    }
    if b.temporary {
        notes.push("temporary".into());
    }
    if !b.enabled {
        notes.push("disabled".into());
    }
    format!("{} {what}: {}", b.id, notes.join(", "))
}

// ── Arguments ───────────────────────────────────────────────────────────

/// A CPU only.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CpuArgs {
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
}

/// `nds_step`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct StepArgs {
    /// `arm9` (default) or `arm7`; the other CPU keeps pace.
    pub cpu: Option<String>,
    /// `into` (default: instructions), `over` (run a call to its return)
    /// or `out` (run until the current function returns).
    pub kind: Option<String>,
    /// For `into`: how many instructions (default 1).
    pub count: Option<u32>,
}

/// `nds_run_to`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunToArgs {
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// The address on that CPU's bus to run to (`0x...` or decimal).
    pub address: String,
    /// How long to wait for it, in ms (default 5000).
    pub wait_ms: Option<u64>,
}

/// `nds_frame_advance`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct FrameArgs {
    /// Frames to run, then pause (default 1, at most 600).
    pub count: Option<u32>,
}

/// `nds_wait_for_pause`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitArgs {
    /// How long to wait, in ms (default 5000).
    pub wait_ms: Option<u64>,
}

/// `nds_read_memory`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadArgs {
    /// Memory space (see `nds_describe`): `arm9` (default) or `arm7` for a
    /// CPU's bus, or a memory such as `main-ram`, `vram`, `cart-rom`.
    pub space: Option<String>,
    /// Offset in the space (`0x...` or decimal).
    pub address: String,
    /// Bytes to show (at most 4096, default 256).
    pub length: Option<u64>,
}

/// `nds_write_memory`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WriteArgs {
    /// Memory space (default `arm9`).
    pub space: Option<String>,
    /// Offset in the space (`0x...` or decimal).
    pub address: String,
    /// Bytes to write as hex, e.g. `00 00 a0 e3` or `0000a0e3`.
    pub hex: String,
}

/// `nds_set_register`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetRegisterArgs {
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// `r0`–`r12`, `sp`, `lr`, `pc` (or `r13`–`r15`), `cpsr`, `spsr`.
    pub register: String,
    /// The value (`0x...` or decimal).
    pub value: String,
}

/// `nds_disassemble`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DisassembleArgs {
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// Address of the first instruction; default the CPU's PC.
    pub address: Option<String>,
    /// Instructions to show (at most 512, default 32).
    pub count: Option<u32>,
    /// Instructions to show before `address` too (default 0).
    pub before: Option<u32>,
    /// `arm` or `thumb`; default the CPU's current state.
    pub isa: Option<String>,
}

/// `nds_set_breakpoint`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct BreakpointArgs {
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// Address of the instruction on that CPU's bus.
    pub address: String,
    /// Stop from the nth hit on (default: the first).
    pub hit_count: Option<u64>,
    /// Remove it after it stops the console once.
    pub temporary: Option<bool>,
    /// Only act when this expression is true: registers (`r0`, `sp`,
    /// `cpsr`), memory (`u32[0x02000000]`, `u8[main-ram:0x100]`, signed
    /// `s16[...]`), C operators (`r0 == 3 && u16[r1] != 0`).
    pub condition: Option<String>,
    /// Record each hit as an event and keep running instead of stopping.
    pub log: Option<bool>,
}

/// `nds_set_watchpoint`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WatchArgs {
    /// `arm9` or `arm7`; default either CPU (then only buses' addresses
    /// and `main-ram`).
    pub cpu: Option<String>,
    /// Space of `address` (default the CPU's bus, `arm9` for either).
    pub space: Option<String>,
    /// Start of the range.
    pub address: String,
    /// Bytes watched (default 4).
    pub length: Option<u64>,
    /// `read`, `write` (default) or `access` (either).
    pub access: Option<String>,
    /// Only act when this expression is true; besides registers and
    /// memory it can use the access's `address`, `value` and `size`
    /// (`value == 0x63`).
    pub condition: Option<String>,
    /// Record each hit as an event and keep running instead of stopping.
    pub log: Option<bool>,
}

/// `nds_remove_breakpoint`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdArgs {
    /// Breakpoint or watchpoint id.
    pub id: u64,
}

/// `nds_screenshot`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScreenshotArgs {
    /// `top`, `bottom` or `both` (default: top above bottom).
    pub screen: Option<String>,
}

/// `nds_press`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PressArgs {
    /// Buttons to hold: a, b, x, y, l, r, start, select, up, down, left,
    /// right. Empty releases them all.
    pub buttons: Vec<String>,
    /// Frames to hold them (default 6); 0 holds until changed.
    pub frames: Option<u32>,
}

/// `nds_touch`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TouchArgs {
    /// The pixel to touch on the bottom screen, 0–255.
    pub x: u32,
    /// 0–191.
    pub y: u32,
    /// Frames to hold the pen down (default 6); 0 holds until changed.
    pub frames: Option<u32>,
    /// Buttons to hold at the same time (input replaces what nds_press
    /// held).
    pub buttons: Option<Vec<String>>,
}

/// `nds_search_start`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchStartArgs {
    /// Memory space to search (default `main-ram`).
    pub space: Option<String>,
    /// Where to start in it (default 0).
    pub address: Option<String>,
    /// Bytes to search (default: to the end of the space; at most 16 MiB).
    pub length: Option<String>,
    /// `u8`, `u16`, `u32` (default), `u64`, `i8`…`i64`, `f32`, `f64`,
    /// `bytes` (hex) or `string`.
    pub r#type: Option<String>,
    /// `equal` (default), `not_equal`, `greater`, `less`, `between` or
    /// `unknown` (every address, to compare in later scans).
    pub comparison: Option<String>,
    /// The value (decimal, `0x` hex, negative, a float, hex bytes or text,
    /// by type).
    pub value: Option<String>,
    /// For `between`: the upper bound.
    pub value_to: Option<String>,
    /// Only addresses aligned to the value's size (default true).
    pub aligned: Option<bool>,
}

/// `nds_search_next`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchNextArgs {
    /// `equal`, `not_equal`, `greater`, `less`, `between`, or against the
    /// last scan: `changed`, `unchanged`, `increased`, `decreased`,
    /// `increased_by`, `decreased_by`.
    pub comparison: String,
    /// The value, written as for the first scan's type.
    pub value: Option<String>,
    /// For `between`: the upper bound.
    pub value_to: Option<String>,
}

/// `nds_search_results`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchResultsArgs {
    /// The first result to show (default 0).
    pub offset: Option<u64>,
    /// How many (default 50, at most 1000).
    pub limit: Option<u32>,
}

/// `nds_find_pointers`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PointersArgs {
    /// The address to reach (in main RAM, as a bus address or a main-ram
    /// offset with `space`).
    pub address: String,
    /// `arm9` (default: a bus address) or `main-ram`.
    pub space: Option<String>,
    /// Most pointer reads per chain (default 3, at most 6).
    pub max_depth: Option<u32>,
    /// Largest offset added after a read (default 0x1000).
    pub max_offset: Option<String>,
    /// Most chains (default 20).
    pub limit: Option<u32>,
}

/// `nds_snapshot`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SnapshotArgs {
    /// A name to recognise it by.
    pub name: Option<String>,
    /// Memory space (default `main-ram`).
    pub space: Option<String>,
    /// Where to start (default 0).
    pub address: Option<String>,
    /// Bytes (default: to the end of the space; at most 16 MiB).
    pub length: Option<String>,
}

/// `nds_snapshot_diff`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiffArgs {
    /// The earlier snapshot's id.
    pub from: String,
    /// The later snapshot's id (default: memory now).
    pub to: Option<String>,
    /// Most changes to show (default 50).
    pub limit: Option<u32>,
}

/// `nds_drop_snapshot`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SnapshotIdArgs {
    /// The snapshot's id.
    pub id: String,
}

/// `nds_save_state` and `nds_load_state`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct StateArgs {
    /// A slot the emulator keeps, 0-9 (default 0 when no path is given).
    pub slot: Option<u32>,
    /// A file on the emulator's machine instead of a slot.
    pub path: Option<String>,
}

impl StateArgs {
    /// The slot or file, as `(slot, path)`; never both.
    fn place(self) -> Result<(Option<u32>, Option<String>), String> {
        match (self.slot, self.path) {
            (Some(_), Some(_)) => Err("give a slot or a path, not both".into()),
            (slot, None) => Ok((Some(slot.unwrap_or(0)), None)),
            (None, path) => Ok((None, path)),
        }
    }
}

/// `nds_search_code`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CodeSearchArgs {
    /// Text to find in each instruction's line (`<address> <mnemonic>
    /// <operands>`), ignoring case: `bl 0x02012345`, `ldr r0, [r4, #0x20]`.
    /// Empty to find only calls and branches to `to`.
    pub pattern: Option<String>,
    /// The pattern is a regular expression.
    pub regex: Option<bool>,
    /// Calls and branches into this address count as matches too (who
    /// calls this function?).
    pub to: Option<String>,
    /// The CPU whose code it is: `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// Where to start (default 0x02000000, main RAM).
    pub address: Option<String>,
    /// Bytes to search (default 4 MiB, at most 64 MiB).
    pub length: Option<String>,
    /// Most matches (default 100).
    pub limit: Option<u32>,
}

/// `nds_trace_start`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TraceArgs {
    /// `access` (the instructions reading or writing the range) or
    /// `execution` (every instruction run in the range; all when no
    /// range).
    pub kind: String,
    /// Start of the range (a bus address of the CPU).
    pub address: Option<String>,
    /// Bytes (default 4).
    pub length: Option<u64>,
    /// `arm9` (default) or `arm7`.
    pub cpu: Option<String>,
    /// Most records (default 1000).
    pub limit: Option<u64>,
}

/// `nds_trace_stop` and `nds_trace_records`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TraceIdArgs {
    /// The trace's id.
    pub id: String,
    /// For records: the first to show (default 0).
    pub offset: Option<u64>,
    /// For records: how many (default 50).
    pub limit: Option<u64>,
}

/// `nds_add_cheat`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheatArgs {
    /// Its name (adding one with a name in use replaces it).
    pub name: String,
    /// The code: Action Replay DS lines `XXXXXXXX YYYYYYYY` (0/1/2 write
    /// 32/16/8 bits of Y at X, 3-A tests that open a block closed by D0,
    /// B and D3 set the offset, C0 loops, D4-DB the data register, E
    /// writes bytes, F copies). Other lines are notes.
    pub code: String,
    /// `nds-ar` (default) or `nds-raw` (CodeBreaker's plain writes and
    /// tests).
    pub format: Option<String>,
    /// Run it from now on (default true).
    pub enabled: Option<bool>,
}

/// `nds_remove_cheat` and `nds_enable_cheat`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheatIdArgs {
    /// The cheat's id (its name).
    pub id: String,
    /// For `nds_enable_cheat`: on (default) or off.
    pub enabled: Option<bool>,
}

// ── Tools ───────────────────────────────────────────────────────────────

#[tool_router]
impl NdsTools {
    #[tool(description = "The emulated DS: game, CPUs, memory spaces (ids and sizes, for the \
        memory tools), screens and buttons.")]
    async fn nds_describe(&self) -> ToolResult {
        let mut target = TargetClient::new(self.channel.clone());
        let d = tri!(self, target.describe(cdp::DescribeRequest {}).await).into_inner();
        let mut out = String::new();
        if let Some(game) = &d.game {
            out.push_str(&format!("game: {} ({}, {})\n", game.title, game.serial, game.path));
        } else {
            out.push_str("no game loaded\n");
        }
        for cpu in &d.cpus {
            out.push_str(&format!("cpu {}: {} ({})\n", cpu.id, cpu.name, cpu.isa));
        }
        out.push_str("memory spaces:\n");
        for s in &d.spaces {
            out.push_str(&format!(
                "  {:12} {:>10} bytes  {}{}\n",
                s.id,
                s.size,
                s.name,
                if s.writable { "" } else { " (read-only)" }
            ));
        }
        let screens: Vec<_> = d.screens.iter().map(|s| s.id.as_str()).collect();
        out.push_str(&format!("screens: {}\n", screens.join(", ")));
        let buttons: Vec<_> = d
            .input_ports
            .iter()
            .flat_map(|p| &p.devices)
            .flat_map(|d| &d.controls)
            .map(|c| c.id.as_str())
            .collect();
        out.push_str(&format!("buttons: {}\n", buttons.join(", ")));
        out.push_str(&format!("capabilities: {}", d.capabilities.join(", ")));
        ok(out)
    }

    #[tool(description = "Run state (running or paused, and why), frame count, both CPUs' \
        program counters.")]
    async fn nds_status(&self) -> ToolResult {
        let status = tri!(self, self.session().status(cdp::StatusRequest {}).await).into_inner();
        let state = match cdp::RunState::try_from(status.state) {
            Ok(cdp::RunState::NoGame) => return ok("no game loaded"),
            Ok(cdp::RunState::Paused) => match &status.pause {
                Some(pause) => describe_pause(pause),
                None => "paused".into(),
            },
            _ => "running".into(),
        };
        ok(format!("{state}; frame {}", status.frame))
    }

    #[tool(description = "Pause the console (both CPUs) and say where.")]
    async fn nds_pause(&self) -> ToolResult {
        let reply = tri!(self, self.execution().pause(cdp::PauseRequest {}).await).into_inner();
        ok(reply.pause.as_ref().map_or_else(|| "paused".into(), describe_pause))
    }

    #[tool(description = "Resume the console.")]
    async fn nds_resume(&self) -> ToolResult {
        tri!(self, self.execution().resume(cdp::ResumeRequest {}).await);
        ok("running")
    }

    #[tool(description = "Step a paused CPU (the other keeps pace): into (instructions), \
        over (run a call to its return) or out (run until the function returns). Returns \
        where it stopped.")]
    async fn nds_step(&self, Parameters(args): Parameters<StepArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let kind = match args.kind.as_deref().unwrap_or("into") {
            "into" => cdp::StepKind::Into,
            "over" => cdp::StepKind::Over,
            "out" => cdp::StepKind::Out,
            other => return fail(format!("step kind is into, over or out, not `{other}`")),
        };
        let request =
            cdp::StepRequest { cpu: cpu.into(), kind: kind.into(), count: args.count.unwrap_or(1) };
        let reply = tri!(self, self.execution().step(request).await).into_inner();
        ok(reply.pause.as_ref().map_or_else(|| "stepped".into(), describe_pause))
    }

    #[tool(description = "Resume until a CPU reaches an address (or something else stops it), \
        waiting for the stop.")]
    async fn nds_run_to(&self, Parameters(args): Parameters<RunToArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let address = u64::from(tri!(self, text::address(&args.address)));
        let mut execution = self.execution();
        let stopped = self
            .run_until_paused(args.wait_ms, async move {
                execution.run_to(cdp::RunToRequest { cpu: cpu.into(), address }).await.map(drop)
            })
            .await;
        ok(tri!(self, stopped))
    }

    #[tool(description = "Run whole frames, then pause.")]
    async fn nds_frame_advance(&self, Parameters(args): Parameters<FrameArgs>) -> ToolResult {
        let request = cdp::FrameAdvanceRequest { count: args.count.unwrap_or(1) };
        let reply = tri!(self, self.execution().frame_advance(request).await).into_inner();
        ok(reply.pause.as_ref().map_or_else(|| "advanced".into(), describe_pause))
    }

    #[tool(description = "Wait for the running console to pause (a breakpoint or watchpoint \
        firing) and say why it stopped.")]
    async fn nds_wait_for_pause(&self, Parameters(args): Parameters<WaitArgs>) -> ToolResult {
        // Subscribe before looking: a pause in between is then an event.
        let mut session = self.session();
        let events = tri!(self, session.events(cdp::EventsRequest { after: 0 }).await).into_inner();
        let status = tri!(self, session.status(cdp::StatusRequest {}).await).into_inner();
        if status.state == cdp::RunState::Paused as i32 {
            let pause = status.pause.as_ref().map_or_else(|| "paused".into(), describe_pause);
            return ok(format!("already {pause}"));
        }
        ok(tri!(self, self.next_pause(events, args.wait_ms).await))
    }

    #[tool(description = "Hex dump of memory (with ASCII), without side effects (reading \
        FIFO registers does not pop them). Spaces: arm9 and arm7 (each CPU's bus, the \
        default arm9), main-ram, shared-wram, arm7-wram, itcm, dtcm, vram, palette, oam, \
        bios9, bios7, cart-rom.")]
    async fn nds_read_memory(&self, Parameters(args): Parameters<ReadArgs>) -> ToolResult {
        let space = args.space.unwrap_or_else(|| "arm9".into());
        let address = tri!(self, text::number(&args.address));
        let length = args.length.unwrap_or(256).min(MAX_DUMP);
        let request = cdp::ReadMemoryRequest {
            range: Some(cdp::AddressRange { space, address, length }),
            peek: true,
        };
        let mut memory =
            MemoryClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE_BYTES);
        let reply = tri!(self, memory.read(request).await).into_inner();
        let mut out = text::hex_dump(address, &reply.data);
        for span in &reply.unreadable {
            out.push_str(&format!(
                "(unreadable: {:08x}+{} shows as zeros)\n",
                address + span.offset,
                span.length
            ));
        }
        ok(out)
    }

    #[tool(description = "Write bytes to memory (any space nds_read_memory takes; bus writes \
        go through the hardware, so I/O registers act on them).")]
    async fn nds_write_memory(&self, Parameters(args): Parameters<WriteArgs>) -> ToolResult {
        let space = args.space.unwrap_or_else(|| "arm9".into());
        let address = tri!(self, text::number(&args.address));
        let data = tri!(self, text::bytes(&args.hex));
        let length = data.len();
        let request = cdp::WriteMemoryRequest {
            address: Some(cdp::Address { space: space.clone(), address }),
            data,
        };
        tri!(self, MemoryClient::new(self.channel.clone()).write(request).await);
        ok(format!("wrote {length} bytes at {space}:{address:08x}"))
    }

    #[tool(description = "A CPU's registers: r0-r15 and the CPSR (flags, mode, ARM or \
        Thumb), plus the SPSR outside User and System modes.")]
    async fn nds_registers(&self, Parameters(args): Parameters<CpuArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let reply = tri!(self, self.registers(cpu).await);
        let value = |id: &str| reply.values.get(id).and_then(|v| v.u64).map(|v| v as u32);
        let mut out = format!("{cpu} ({})\n", reply.isa);
        for row in REGISTERS.chunks(4) {
            let cells: Vec<String> = row
                .iter()
                .map(|&id| format!("{id:>3} {:08x}", value(id).unwrap_or_default()))
                .collect();
            out.push_str(&cells.join("  "));
            out.push('\n');
        }
        if let Some(cpsr) = value("cpsr") {
            out.push_str(&format!("cpsr {cpsr:08x}  {}\n", text::psr(cpsr)));
        }
        if let Some(spsr) = value("spsr") {
            out.push_str(&format!("spsr {spsr:08x}  {}\n", text::psr(spsr)));
        }
        ok(out)
    }

    #[tool(description = "Set a register of a paused CPU. Writing pc moves execution; the \
        CPSR's T bit switches ARM and Thumb.")]
    async fn nds_set_register(&self, Parameters(args): Parameters<SetRegisterArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let value = tri!(self, text::address(&args.value));
        let request = cdp::WriteRegisterRequest {
            cpu: cpu.into(),
            register: args.register.to_ascii_lowercase(),
            value: Some(cdp::Value {
                bytes: value.to_le_bytes().to_vec(),
                u64: Some(u64::from(value)),
            }),
        };
        tri!(self, RegistersClient::new(self.channel.clone()).write(request).await);
        ok(format!("{cpu} {} = {value:08x}", args.register))
    }

    #[tool(description = "Disassemble ARM or Thumb code, by default from the CPU's PC in its \
        current state. Shows each instruction's bytes, text and branch target.")]
    async fn nds_disassemble(&self, Parameters(args): Parameters<DisassembleArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let address = match &args.address {
            Some(text) => Some(cdp::Address {
                space: cpu.into(),
                address: u64::from(tri!(self, text::address(text))),
            }),
            None => None,
        };
        let isa = match args.isa.as_deref() {
            None | Some("") => String::new(),
            Some("arm") => "arm".into(),
            Some("thumb") => "thumb".into(),
            Some(other) => return fail(format!("isa is arm or thumb, not `{other}`")),
        };
        let request = cdp::DisassembleRequest {
            cpu: cpu.into(),
            address,
            count: args.count.unwrap_or(32).min(MAX_LINES),
            isa,
            before: args.before.unwrap_or(0).min(MAX_LINES),
            ..Default::default()
        };
        let listing = tri!(self, CodeClient::new(self.channel.clone()).disassemble(request).await)
            .into_inner();
        let lines: Vec<String> = listing
            .instructions
            .iter()
            .map(|i| {
                let bytes: String = i.bytes.iter().rev().map(|b| format!("{b:02x}")).collect();
                let mut line = format!("{:08x}: {bytes:8}  {}", i.address, i.text);
                if let Some(target) = i.target {
                    line.push_str(&format!("    ; -> {target:08x}"));
                }
                line
            })
            .collect();
        ok(lines.join("\n"))
    }

    #[tool(description = "Set an execution breakpoint on a CPU; the console pauses when it is \
        about to run the instruction (use nds_wait_for_pause). With log it records an event \
        and keeps running. Slows emulation while any breakpoint exists.")]
    async fn nds_set_breakpoint(&self, Parameters(args): Parameters<BreakpointArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let address = u64::from(tri!(self, text::address(&args.address)));
        let breakpoint = cdp::Breakpoint {
            kind: cdp::BreakpointKind::Execute.into(),
            cpu: cpu.into(),
            address: Some(cdp::Address { space: cpu.into(), address }),
            action: action(args.log).into(),
            enabled: true,
            temporary: args.temporary.unwrap_or(false),
            hit_target: args.hit_count.unwrap_or(0),
            condition: args.condition.unwrap_or_default(),
            ..Default::default()
        };
        let request = cdp::SetBreakpointRequest { breakpoint: Some(breakpoint) };
        let set = tri!(self, self.breakpoints().set(request).await).into_inner().breakpoint;
        ok(set.as_ref().map_or_else(|| "set".into(), breakpoint_line))
    }

    #[tool(description = "Set a watchpoint: pause (or log) after an instruction reads or \
        writes a range. Main RAM's mirrors count as one address; DMA is not seen. Slows \
        emulation while any watchpoint exists.")]
    async fn nds_set_watchpoint(&self, Parameters(args): Parameters<WatchArgs>) -> ToolResult {
        let cpu = match args.cpu.as_deref() {
            None | Some("") => "",
            some => tri!(self, text::cpu(some)),
        };
        let kind = match args.access.as_deref().unwrap_or("write") {
            "read" => cdp::BreakpointKind::Read,
            "write" => cdp::BreakpointKind::Write,
            "access" | "read_write" => cdp::BreakpointKind::Access,
            other => return fail(format!("access is read, write or access, not `{other}`")),
        };
        let space = args.space.unwrap_or_else(|| if cpu.is_empty() { "arm9" } else { cpu }.into());
        let address = tri!(self, text::number(&args.address));
        let breakpoint = cdp::Breakpoint {
            kind: kind.into(),
            cpu: cpu.into(),
            address: Some(cdp::Address { space, address }),
            length: args.length.unwrap_or(4),
            condition: args.condition.unwrap_or_default(),
            action: action(args.log).into(),
            enabled: true,
            ..Default::default()
        };
        let request = cdp::SetBreakpointRequest { breakpoint: Some(breakpoint) };
        let set = tri!(self, self.breakpoints().set(request).await).into_inner().breakpoint;
        ok(set.as_ref().map_or_else(|| "set".into(), breakpoint_line))
    }

    #[tool(description = "The calls a CPU is in, innermost first: each frame's PC (the \
        return address for callers), stack pointer, function start and frame size. Found \
        from the functions' prologues (DS code keeps no frame pointer), so unusual code can \
        cut it short.")]
    async fn nds_call_stack(&self, Parameters(args): Parameters<CpuArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let request = cdp::CallStackRequest { cpu: cpu.into(), thread: String::new() };
        let frames = tri!(self, ThreadsClient::new(self.channel.clone()).call_stack(request).await)
            .into_inner()
            .frames;
        let lines: Vec<String> = frames
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let function = f.function.map_or_else(|| "?".into(), |a| format!("{a:08x}"));
                format!(
                    "#{k} pc {:08x}  sp {:08x}  function {function}  frame {} bytes",
                    f.pc, f.sp, f.frame_size
                )
            })
            .collect();
        ok(lines.join("\n"))
    }

    #[tool(description = "Start a value search (a cheat search) over memory, by default all \
        of main RAM for 32-bit values: equal to a value, in a range, or unknown (every \
        address) to narrow later with nds_search_next. Replaces any search in progress.")]
    async fn nds_search_start(&self, Parameters(args): Parameters<SearchStartArgs>) -> ToolResult {
        let value_type = tri!(self, text::value_type(args.r#type.as_deref()));
        let comparison = tri!(self, text::comparison(args.comparison.as_deref()));
        let value = tri!(self, search_value(value_type, args.value.as_deref()));
        let value_to = tri!(self, search_value(value_type, args.value_to.as_deref()));
        let number = |text: Option<&String>| text.map_or(Ok(0), |t| text::number(t));
        let range = cdp::AddressRange {
            space: args.space.unwrap_or_else(|| "main-ram".into()),
            address: tri!(self, number(args.address.as_ref())),
            length: tri!(self, number(args.length.as_ref())),
        };
        let request = cdp::StartSearchRequest {
            ranges: vec![range],
            r#type: value_type.into(),
            comparison: comparison.into(),
            value,
            value_to,
            aligned: args.aligned.unwrap_or(true),
            big_endian: None,
        };
        let status = tri!(self, SearchClient::new(self.channel.clone()).start(request).await);
        *self.search_type.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = value_type;
        ok(search_status(&status.into_inner()))
    }

    #[tool(description = "Narrow the value search: keep the addresses whose value now \
        compares as asked, with a value or with the last scan (changed, increased_by…).")]
    async fn nds_search_next(&self, Parameters(args): Parameters<SearchNextArgs>) -> ToolResult {
        let comparison = tri!(self, text::comparison(Some(&args.comparison)));
        let value_type =
            *self.search_type.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut search = SearchClient::new(self.channel.clone());
        let request = cdp::NextSearchRequest {
            comparison: comparison.into(),
            value: tri!(self, search_value(value_type, args.value.as_deref())),
            value_to: tri!(self, search_value(value_type, args.value_to.as_deref())),
        };
        let status = tri!(self, search.next(request).await);
        ok(search_status(&status.into_inner()))
    }

    #[tool(description = "Undo the last nds_search_next.")]
    async fn nds_search_undo(&self) -> ToolResult {
        let request = cdp::UndoSearchRequest {};
        let status = tri!(self, SearchClient::new(self.channel.clone()).undo(request).await);
        ok(search_status(&status.into_inner()))
    }

    #[tool(description = "The value search's results: each address with its value now and \
        at the last scan.")]
    async fn nds_search_results(
        &self,
        Parameters(args): Parameters<SearchResultsArgs>,
    ) -> ToolResult {
        let request = cdp::SearchResultsRequest {
            offset: args.offset.unwrap_or(0),
            limit: args.limit.unwrap_or(50).min(1000),
        };
        let reply =
            tri!(self, SearchClient::new(self.channel.clone()).results(request).await).into_inner();
        let hex = |v: Option<&cdp::Value>| {
            v.map_or_else(String::new, |v| {
                v.bytes.iter().rev().map(|b| format!("{b:02x}")).collect()
            })
        };
        let mut lines: Vec<String> = reply
            .results
            .iter()
            .map(|r| {
                let at = r.address.as_ref().map_or(0, |a| a.address);
                format!("{at:08x}: {} (was {})", hex(r.value.as_ref()), hex(r.previous.as_ref()))
            })
            .collect();
        lines.push(format!("{} results in all", reply.total));
        ok(lines.join("\n"))
    }

    #[tool(description = "Pointer chains in main RAM that lead to an address: read the word \
        at the base, add the first offset, read again, and so on. Useful when a value moves \
        between runs but a pointer to it does not.")]
    async fn nds_find_pointers(&self, Parameters(args): Parameters<PointersArgs>) -> ToolResult {
        let address = tri!(self, text::number(&args.address));
        let max_offset = match &args.max_offset {
            Some(text) => tri!(self, text::number(text)),
            None => 0,
        };
        let request = cdp::FindPointersRequest {
            target: Some(cdp::Address {
                space: args.space.unwrap_or_else(|| "arm9".into()),
                address,
            }),
            ranges: Vec::new(),
            max_depth: args.max_depth.unwrap_or(0),
            max_offset,
            limit: args.limit.unwrap_or(20),
        };
        let chains =
            tri!(self, SearchClient::new(self.channel.clone()).find_pointers(request).await)
                .into_inner()
                .chains;
        if chains.is_empty() {
            return ok("no pointer chains found");
        }
        let lines: Vec<String> = chains
            .iter()
            .map(|c| {
                let mut text = format!("[{:08x}]", c.base.as_ref().map_or(0, |b| b.address));
                for (k, offset) in c.offsets.iter().enumerate() {
                    text = if k + 1 < c.offsets.len() {
                        format!("[{text} + {offset:#x}]")
                    } else {
                        format!("{text} + {offset:#x}")
                    };
                }
                text
            })
            .collect();
        ok(lines.join("\n"))
    }

    #[tool(description = "Copy a range of memory (default all of main RAM) to compare later \
        with nds_snapshot_diff.")]
    async fn nds_snapshot(&self, Parameters(args): Parameters<SnapshotArgs>) -> ToolResult {
        let number = |text: Option<&String>| text.map_or(Ok(0), |t| text::number(t));
        let range = cdp::AddressRange {
            space: args.space.unwrap_or_else(|| "main-ram".into()),
            address: tri!(self, number(args.address.as_ref())),
            length: tri!(self, number(args.length.as_ref())),
        };
        let request =
            cdp::TakeSnapshotRequest { ranges: vec![range], name: args.name.unwrap_or_default() };
        let info =
            tri!(self, SnapshotsClient::new(self.channel.clone()).take(request).await).into_inner();
        ok(format!("snapshot {} ({} bytes, frame {})", info.id, info.bytes, info.frame))
    }

    #[tool(description = "The snapshots taken: id, name, size and frame.")]
    async fn nds_snapshots(&self) -> ToolResult {
        let request = cdp::ListSnapshotsRequest {};
        let list = tri!(self, SnapshotsClient::new(self.channel.clone()).list(request).await)
            .into_inner()
            .snapshots;
        if list.is_empty() {
            return ok("no snapshots");
        }
        let lines: Vec<String> = list
            .iter()
            .map(|s| format!("{} {:?}: {} bytes, frame {}", s.id, s.name, s.bytes, s.frame))
            .collect();
        ok(lines.join("\n"))
    }

    #[tool(description = "Where memory changed between two snapshots, or since one: each \
        changed run's address, length and bytes before and after.")]
    async fn nds_snapshot_diff(&self, Parameters(args): Parameters<DiffArgs>) -> ToolResult {
        let request = cdp::DiffSnapshotsRequest {
            from: args.from,
            to: args.to.unwrap_or_default(),
            limit: args.limit.unwrap_or(50),
        };
        let diff =
            tri!(self, SnapshotsClient::new(self.channel.clone()).diff(request).await).into_inner();
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
        let mut lines: Vec<String> = diff
            .changes
            .iter()
            .map(|c| {
                let r = c.range.as_ref().cloned().unwrap_or_default();
                format!(
                    "{}:{:08x}+{}: {} -> {}",
                    r.space,
                    r.address,
                    r.length,
                    hex(&c.before),
                    hex(&c.after)
                )
            })
            .collect();
        lines.push(format!("{} changed runs in all", diff.total));
        ok(lines.join("\n"))
    }

    #[tool(description = "Drop a snapshot (16 are kept at most).")]
    async fn nds_drop_snapshot(&self, Parameters(args): Parameters<SnapshotIdArgs>) -> ToolResult {
        let request = cdp::DropSnapshotRequest { id: args.id.clone() };
        tri!(self, SnapshotsClient::new(self.channel.clone()).drop(request).await);
        ok(format!("dropped snapshot {}", args.id))
    }

    #[tool(description = "Save the whole console (both CPUs, all memory, every device, the \
        save chip) to a slot (0-9, kept while the emulator runs) or a file, to come back to \
        with nds_load_state.")]
    async fn nds_save_state(&self, Parameters(args): Parameters<StateArgs>) -> ToolResult {
        use cdp::save_state_request::Target;
        let target = match tri!(self, args.place()) {
            (Some(slot), _) => Target::Slot(slot),
            (_, path) => Target::Path(path.unwrap_or_default()),
        };
        let request = cdp::SaveStateRequest { target: Some(target), with_screenshot: false };
        let saved = tri!(self, StateClient::new(self.channel.clone()).save(request).await)
            .into_inner()
            .state
            .unwrap_or_default();
        ok(match saved.slot {
            Some(slot) => format!("saved slot {slot} ({} bytes)", saved.size),
            None => format!("saved {} ({} bytes)", saved.path, saved.size),
        })
    }

    #[tool(description = "Load a save state from a slot (0-9) or a file: the console goes back \
        to that moment exactly, paused if it is paused. Breakpoints and snapshots stay.")]
    async fn nds_load_state(&self, Parameters(args): Parameters<StateArgs>) -> ToolResult {
        use cdp::load_state_request::Source;
        let (source, what) = match tri!(self, args.place()) {
            (Some(slot), _) => (Source::Slot(slot), format!("slot {slot}")),
            (_, path) => {
                let path = path.unwrap_or_default();
                (Source::Path(path.clone()), path)
            }
        };
        let request = cdp::LoadStateRequest { source: Some(source) };
        tri!(self, StateClient::new(self.channel.clone()).load(request).await);
        ok(format!("loaded {what}"))
    }

    #[tool(description = "The save states in slots: slot, size and when saved (Unix ms).")]
    async fn nds_states(&self) -> ToolResult {
        let request = cdp::ListStatesRequest {};
        let states = tri!(self, StateClient::new(self.channel.clone()).list(request).await)
            .into_inner()
            .states;
        if states.is_empty() {
            return ok("no save states in slots");
        }
        let lines: Vec<String> = states
            .iter()
            .map(|s| {
                let slot = s.slot.map_or_else(|| "-".into(), |n| n.to_string());
                format!("slot {slot}: {} bytes, saved at {}", s.size, s.created_unix_ms)
            })
            .collect();
        ok(lines.join("\n"))
    }

    #[tool(description = "List breakpoints and watchpoints with their hit counts.")]
    async fn nds_list_breakpoints(&self) -> ToolResult {
        let list = tri!(self, self.breakpoints().list(cdp::ListBreakpointsRequest {}).await)
            .into_inner()
            .breakpoints;
        if list.is_empty() {
            return ok("no breakpoints or watchpoints");
        }
        ok(list.iter().map(breakpoint_line).collect::<Vec<_>>().join("\n"))
    }

    #[tool(description = "Remove a breakpoint or watchpoint by id.")]
    async fn nds_remove_breakpoint(&self, Parameters(args): Parameters<IdArgs>) -> ToolResult {
        let request = cdp::RemoveBreakpointRequest { id: args.id };
        tri!(self, self.breakpoints().remove(request).await);
        ok(format!("removed {}", args.id))
    }

    #[tool(description = "A screenshot (PNG) of the top, bottom or both screens (256x192 \
        each; both: top above bottom).")]
    async fn nds_screenshot(&self, Parameters(args): Parameters<ScreenshotArgs>) -> ToolResult {
        let screen = match args.screen.as_deref().unwrap_or("both") {
            "both" | "" => String::new(),
            screen => screen.into(),
        };
        let request = cdp::ScreenshotRequest { screen, format: cdp::ImageFormat::Png.into() };
        let mut media =
            MediaClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE_BYTES);
        let frame = tri!(self, media.screenshot(request).await).into_inner();
        let data = base64::engine::general_purpose::STANDARD.encode(&frame.data);
        Ok(CallToolResult::success(vec![
            ContentBlock::text(format!("frame {}, {}x{}", frame.frame, frame.width, frame.height)),
            ContentBlock::image(data, "image/png"),
        ]))
    }

    #[tool(description = "Hold buttons for some frames (default 6), as a player would; an \
        empty list releases them.")]
    async fn nds_press(&self, Parameters(args): Parameters<PressArgs>) -> ToolResult {
        let controls = args.buttons.iter().map(|b| (b.to_ascii_lowercase(), 1.0)).collect();
        let frames = args.frames.unwrap_or(6);
        let request = cdp::SetInputRequest { controls, frames, ..Default::default() };
        tri!(self, InputClient::new(self.channel.clone()).set(request).await);
        if args.buttons.is_empty() {
            return ok("released");
        }
        ok(format!("holding {} for {frames} frames", args.buttons.join("+")))
    }

    #[tool(description = "Find instructions in a CPU's code by text or regular expression, \
        matched against `<address> <mnemonic> <operands>` lines (`bl 0x0201`, `ldr r0, \
        \\[r4, #0x20\\]`), and calls and branches into `to` (who calls this function?). DS code \
        mixes ARM and Thumb, so both are searched. Returns the addresses.")]
    async fn nds_search_code(&self, Parameters(args): Parameters<CodeSearchArgs>) -> ToolResult {
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let number = |text: Option<&String>, default| text.map_or(Ok(default), |t| text::number(t));
        let range = cdp::AddressRange {
            space: cpu.into(),
            address: tri!(self, number(args.address.as_ref(), 0x0200_0000)),
            length: tri!(self, number(args.length.as_ref(), 4 << 20)),
        };
        let targets = match &args.to {
            Some(to) => vec![cdp::AddressRange {
                space: cpu.into(),
                address: u64::from(tri!(self, text::address(to))),
                length: 2,
            }],
            None => Vec::new(),
        };
        let pattern = args.pattern.unwrap_or_default();
        if pattern.is_empty() && targets.is_empty() {
            return fail("give a pattern, or `to` for calls and branches into an address");
        }
        let request = cdp::CodeSearchRequest {
            cpu: cpu.into(),
            range: Some(range),
            pattern,
            regex: args.regex.unwrap_or(false),
            targets,
            limit: args.limit.unwrap_or(100),
        };
        let reply =
            tri!(self, CodeClient::new(self.channel.clone()).search(request).await).into_inner();
        if reply.addresses.is_empty() {
            return ok("no matches");
        }
        let mut lines: Vec<String> = reply.addresses.iter().map(|a| format!("{a:08x}")).collect();
        if reply.truncated {
            lines.push("(more: raise limit or narrow the range)".into());
        }
        ok(lines.join("\n"))
    }

    #[tool(description = "Start a trace, recorded without pausing: `access` records each \
        instruction that reads or writes a range (what touches this value?); `execution` \
        records each instruction run in a range. Stop it when done. Returns its id.")]
    async fn nds_trace_start(&self, Parameters(args): Parameters<TraceArgs>) -> ToolResult {
        let kind = match args.kind.as_str() {
            "access" => cdp::TraceKind::Access,
            "execution" => cdp::TraceKind::Execution,
            other => return fail(format!("kind is access or execution, not `{other}`")),
        };
        let cpu = tri!(self, text::cpu(args.cpu.as_deref()));
        let ranges = match &args.address {
            Some(a) => vec![cdp::AddressRange {
                space: cpu.into(),
                address: u64::from(tri!(self, text::address(a))),
                length: args.length.unwrap_or(4),
            }],
            None => Vec::new(),
        };
        let request = cdp::StartTraceRequest {
            kind: kind.into(),
            cpus: vec![cpu.into()],
            ranges,
            limit: args.limit.unwrap_or(1000),
        };
        let reply =
            tri!(self, TraceClient::new(self.channel.clone()).start(request).await).into_inner();
        ok(format!("trace {} started", reply.id))
    }

    #[tool(description = "Stop a trace; says how many records it kept.")]
    async fn nds_trace_stop(&self, Parameters(args): Parameters<TraceIdArgs>) -> ToolResult {
        let request = cdp::StopTraceRequest { id: args.id.clone() };
        let reply =
            tri!(self, TraceClient::new(self.channel.clone()).stop(request).await).into_inner();
        ok(format!("trace {} stopped: {} records", args.id, reply.records))
    }

    #[tool(description = "A trace's records: each instruction (and for access traces the \
        address, value and whether it wrote).")]
    async fn nds_trace_records(&self, Parameters(args): Parameters<TraceIdArgs>) -> ToolResult {
        let request = cdp::TraceRecordsRequest {
            id: args.id,
            offset: args.offset.unwrap_or(0),
            limit: args.limit.unwrap_or(50),
        };
        let mut stream =
            tri!(self, TraceClient::new(self.channel.clone()).records(request).await).into_inner();
        let mut lines = Vec::new();
        while let Some(record) = stream.next().await {
            let r = tri!(self, record);
            let access = r.access.map_or_else(String::new, |a| {
                format!(
                    "  {} {:08x} = {:x}",
                    if a.write { "write" } else { "read" },
                    a.address.map_or(0, |x| x.address),
                    a.value.and_then(|v| v.u64).unwrap_or_default()
                )
            });
            lines.push(format!("#{} frame {} {} pc {:08x}{access}", r.index, r.frame, r.cpu, r.pc));
        }
        ok(if lines.is_empty() { "no records".into() } else { lines.join("\n") })
    }

    #[tool(description = "Add (or replace, by name) a cheat the emulator runs every frame on the \
        ARM9's bus: Action Replay DS codes (nds-ar, the default) or CodeBreaker's raw codes \
        (nds-raw).")]
    async fn nds_add_cheat(&self, Parameters(args): Parameters<CheatArgs>) -> ToolResult {
        let request = cdp::AddCheatRequest {
            cheat: Some(cdp::Cheat {
                name: args.name.clone(),
                format: args.format.unwrap_or_else(|| "nds-ar".into()),
                code: args.code,
                enabled: args.enabled.unwrap_or(true),
                ..Default::default()
            }),
        };
        let reply =
            tri!(self, CheatsClient::new(self.channel.clone()).add(request).await).into_inner();
        if !reply.errors.is_empty() {
            let mut errors: Vec<_> = reply.errors.into_iter().collect();
            errors.sort();
            let lines: Vec<String> =
                errors.iter().map(|(line, e)| format!("line {line}: {e}")).collect();
            return fail(lines.join("\n"));
        }
        ok(format!("cheat {:?} added", args.name))
    }

    #[tool(description = "The cheats: id, whether on, and the code.")]
    async fn nds_cheats(&self) -> ToolResult {
        let request = cdp::ListCheatsRequest {};
        let cheats = tri!(self, CheatsClient::new(self.channel.clone()).list(request).await)
            .into_inner()
            .cheats;
        if cheats.is_empty() {
            return ok("no cheats");
        }
        let lines: Vec<String> = cheats
            .iter()
            .map(|c| {
                let on = if c.enabled { "on" } else { "off" };
                format!("{} ({on}, {}):\n{}", c.id, c.format, c.code)
            })
            .collect();
        ok(lines.join("\n\n"))
    }

    #[tool(description = "Remove a cheat by id.")]
    async fn nds_remove_cheat(&self, Parameters(args): Parameters<CheatIdArgs>) -> ToolResult {
        let request = cdp::RemoveCheatRequest { id: args.id.clone() };
        tri!(self, CheatsClient::new(self.channel.clone()).remove(request).await);
        ok(format!("removed cheat {:?}", args.id))
    }

    #[tool(description = "Turn a cheat on (default) or off.")]
    async fn nds_enable_cheat(&self, Parameters(args): Parameters<CheatIdArgs>) -> ToolResult {
        let enabled = args.enabled.unwrap_or(true);
        let request = cdp::SetCheatEnabledRequest { id: args.id.clone(), enabled };
        tri!(self, CheatsClient::new(self.channel.clone()).set_enabled(request).await);
        ok(format!("cheat {:?} {}", args.id, if enabled { "on" } else { "off" }))
    }

    #[tool(description = "Touch the bottom screen at a pixel with the stylus for some frames \
        (default 6), optionally holding buttons too.")]
    async fn nds_touch(&self, Parameters(args): Parameters<TouchArgs>) -> ToolResult {
        if args.x > 255 || args.y > 191 {
            return fail(format!("({}, {}) is off the 256x192 screen", args.x, args.y));
        }
        let buttons = args.buttons.unwrap_or_default();
        let controls = buttons.iter().map(|b| (b.to_ascii_lowercase(), 1.0)).collect();
        let pen = cdp::Pointer {
            screen: "bottom".into(),
            x: f64::from(args.x),
            y: f64::from(args.y),
            pressed: true,
        };
        let frames = args.frames.unwrap_or(6);
        let request = cdp::SetInputRequest {
            controls,
            pointers: [("touch".to_string(), pen)].into(),
            frames,
            ..Default::default()
        };
        tri!(self, InputClient::new(self.channel.clone()).set(request).await);
        ok(format!("touching ({}, {}) for {frames} frames", args.x, args.y))
    }
}

/// A search value from text, as bytes of `value_type`; `None` when not
/// given.
fn search_value(
    value_type: cdp::ScanValueType,
    text: Option<&str>,
) -> Result<Option<cdp::Value>, String> {
    text.map(|t| text::value(value_type, t).map(|bytes| cdp::Value { bytes, u64: None }))
        .transpose()
}

fn search_status(status: &cdp::SearchStatus) -> String {
    format!("{} results after {} scans", status.results, status.scans)
}

fn action(log: Option<bool>) -> cdp::BreakpointAction {
    if log.unwrap_or(false) { cdp::BreakpointAction::Log } else { cdp::BreakpointAction::Pause }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for NdsTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("nds-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Debugger tools for a running Nintendo DS emulator (`nds run game.nds \
                 --debug-server`). Two CPUs: arm9 (the game's main CPU, the default) and arm7 \
                 (sound, Wi-Fi, touch). Addresses are text: 0x hex or decimal. nds_describe \
                 lists the memory spaces. Breakpoints and watchpoints slow emulation while they \
                 exist; remove them when done.",
            )
    }
}
