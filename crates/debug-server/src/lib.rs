//! The emulator's debug server: the Console Debug Protocol (CDP,
//! `proto/consoledbg/v1`, gRPC package `consoledbg.v1`) over the
//! [`nds_debug`] engine. CDP is what Code Designer Studio speaks to every
//! emulator; it is self-describing (`Target.Describe` lists the CPUs,
//! memory spaces, screens and controls), so a client written for it needs
//! nothing DS-specific.
//!
//! It is opt-in. A frontend that wants it starts a [`Session`] and runs
//! frames through it; without one nothing here runs and the emulator's run
//! path is unchanged.
//!
//! The server runs on a thread of its own (a small Tokio runtime).
//! Requests become jobs that the emulation thread runs between slices of
//! emulation ([`Server::serve`]), so the [`Machine`] has one owner and
//! needs no locks. [`Session::run_frame`] runs a frame in short slices
//! while a client is active, so requests are answered promptly, and waits
//! for requests while paused.
//!
//! Events are pushed to subscribers in order; frames latest-only (a slow
//! viewer gets fewer frames, emulation never waits for it).

mod cdp;
mod host;
mod server;
mod session;

/// Types and services generated from `proto/consoledbg/v1`.
#[allow(missing_docs, unreachable_pub, clippy::all, clippy::pedantic)]
pub mod proto {
    tonic::include_proto!("consoledbg.v1");
}

pub use host::{Game, Machine};
pub use server::{MAX_MESSAGE_BYTES, Server};
pub use session::Session;
