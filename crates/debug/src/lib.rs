//! The debugger engine: what remote debuggers (the debug server, the MCP
//! server) do to a running [`Nds`](nds_system::Nds), without any protocol.
//!
//! - [`Debugger`]: pause, resume, step (into, over, out), run to an
//!   address, advance frames, breakpoints and watchpoints (pausing or
//!   logging, with conditions) on either CPU. With nothing
//!   armed it runs the console's plain loop; while something is, it runs
//!   slices through a [`Probe`](nds_system::Probe) that checks each
//!   instruction before it runs.
//! - [`space`]: every memory of the console as an addressable space (both
//!   CPUs' buses, RAMs, VRAM, palettes, OAM, BIOS, the cartridge).
//! - [`registers`]: each CPU's registers by name.
//! - [`disasm`]: disassembly with control flow and branch targets.
//! - [`hints`]: analysis hints for a disassembly's comment column.
//! - [`stack`]: call stacks, from the functions' prologues.
//! - [`search`]: value scans, pointer chains and memory snapshots.
//! - [`png`]: a small PNG encoder for screenshots.
//! - [`cheats`]: the cheat engine (Action Replay DS and raw codes).
//! - [`trace`]: execution and memory access traces, and coverage.

pub mod cheats;
mod cpu;
mod debugger;
pub mod disasm;
mod expr;
pub mod hints;
pub mod png;
pub mod registers;
pub mod search;
pub mod space;
pub mod stack;
pub mod trace;

pub use cpu::Cpu;
pub use debugger::{
    Action, Breakpoint, DebugError, Debugger, Event, Kind, MAX_FRAME_ADVANCE, Pause, StopReason,
    WatchHit, emulated_ns,
};
