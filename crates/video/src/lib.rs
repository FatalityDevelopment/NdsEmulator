//! The Nintendo DS's video hardware: VRAM and its banking ([`vram`]) and
//! the two 2D engines ([`Engine`]) and the 3D engine ([`Gpu3d`]), whose
//! picture is engine A's BG0.
//!
//! The system crate owns the memories and calls [`Engine::render_line`]
//! for each visible line at the start of its HBlank.
//!
//! Reference: GBATEK "DS Video".

mod engine;
mod gpu3d;
mod layers;
mod memory;
pub mod vram;

pub use engine::{Engine, HEIGHT, Memory};
pub use gpu3d::{Gpu3d, RENDER_LINE};

/// Pixels per line.
pub const WIDTH: usize = 256;
