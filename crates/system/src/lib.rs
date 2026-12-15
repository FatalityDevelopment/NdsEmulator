//! The Nintendo DS console: memory maps of both CPUs, the scheduler, the
//! I/O devices (IRQ, timers, DMA, IPC, maths, keypad, LCD timing, VRAM
//! banking, the cartridge slot and its save chip, the SPI bus with the firmware, touch
//! screen and power manager, the real-time clock), direct boot and the
//! HLE BIOS.
//!
//! [`Nds`] owns both [`nds_arm::Arm`] cores and the [`Hardware`]; each CPU
//! sees the hardware through its own [`nds_arm::Bus`] ([`Arm9Bus`],
//! [`Arm7Bus`]).
//!
//! Reference: GBATEK "DS Memory Maps", "DS I/O Maps".

pub mod backup;
mod bios;
mod boot;
mod bus;
pub mod cart;
pub mod debug_output;
pub mod dma;
pub mod firmware;
mod hle;
pub mod ipc;
pub mod irq;
pub mod lcd;
pub mod math;
mod memory;
mod nds;
pub mod rtc;
pub mod scheduler;
mod sound_tables;
pub mod spi;
mod state;
pub mod timers;

pub use boot::{HEADER_ADDRESS, USER_SETTINGS_ADDRESS};
pub use bus::{ARM7, ARM9, Arm7Bus, Arm9Bus, BIOS7_SIZE, BIOS9_SIZE, Hardware, MAIN_RAM_SIZE};
pub use firmware::user_settings;
pub use nds::{Access, Clock, Config, Nds, Probe, SLICE};
pub use nds_spu as spu;
pub use nds_video::{self as video, vram};
pub use state::{MAGIC as STATE_MAGIC, StateError, VERSION as STATE_VERSION};

/// Button bits for [`Nds::set_buttons`] (1 = pressed).
pub mod keys {
    /// A.
    pub const A: u32 = 1 << 0;
    /// B.
    pub const B: u32 = 1 << 1;
    /// Select.
    pub const SELECT: u32 = 1 << 2;
    /// Start.
    pub const START: u32 = 1 << 3;
    /// Right.
    pub const RIGHT: u32 = 1 << 4;
    /// Left.
    pub const LEFT: u32 = 1 << 5;
    /// Up.
    pub const UP: u32 = 1 << 6;
    /// Down.
    pub const DOWN: u32 = 1 << 7;
    /// R.
    pub const R: u32 = 1 << 8;
    /// L.
    pub const L: u32 = 1 << 9;
    /// X.
    pub const X: u32 = 1 << 10;
    /// Y.
    pub const Y: u32 = 1 << 11;
}
