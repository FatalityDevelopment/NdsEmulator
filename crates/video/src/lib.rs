//! The Nintendo DS's video hardware: VRAM and its banking ([`vram`]) and
//! the two 2D engines ([`Engine`]). The 3D engine will join them.
//!
//! The system crate owns the memories and calls [`Engine::render_line`]
//! for each visible line at the start of its HBlank.
//!
//! Reference: GBATEK "DS Video".

mod engine;
mod layers;
mod memory;
pub mod vram;

pub use engine::{Engine, HEIGHT, Memory};

/// Pixels per line.
pub const WIDTH: usize = 256;
