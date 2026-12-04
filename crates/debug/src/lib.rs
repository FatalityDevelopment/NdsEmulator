//! The debugger engine: what remote debuggers (the debug server, the MCP
//! server) do to a running [`Nds`](nds_system::Nds), without any protocol.
//!
//! - [`Debugger`]: pause, resume, step, run to an address, advance frames,
//!   execution breakpoints (pausing or logging) on either CPU. With nothing
//!   armed it runs the console's plain loop; while something is, it runs
//!   slices through a [`Probe`](nds_system::Probe) that checks each
//!   instruction before it runs.
//! - [`space`]: every memory of the console as an addressable space (both
//!   CPUs' buses, RAMs, VRAM, palettes, OAM, BIOS, the cartridge).
//! - [`registers`]: each CPU's registers by name.
//! - [`disasm`]: disassembly with control flow and branch targets.
//! - [`png`]: a small PNG encoder for screenshots.

mod cpu;
mod debugger;
pub mod disasm;
pub mod png;
pub mod registers;
pub mod space;

pub use cpu::Cpu;
pub use debugger::{
    Action, Breakpoint, DebugError, Debugger, Event, Kind, MAX_FRAME_ADVANCE, Pause, StopReason,
    WatchHit, emulated_ns,
};
