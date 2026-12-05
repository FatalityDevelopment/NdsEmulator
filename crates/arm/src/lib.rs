//! The ARM CPU core shared by the DS's two processors.
//!
//! The ARM9 is an ARM946E-S (architecture ARMv5TE) and the ARM7 an
//! ARM7TDMI (ARMv4T). One interpreter, [`Arm`], runs both; [`Model`] selects
//! the architecture-specific behaviour (the ARMv5 instructions, interworking
//! loads, and the different rules for misaligned halfword loads and for
//! LDM/STM with the base register in the list).
//!
//! Both instruction sets are implemented: ARM state in `arm/`, Thumb state
//! in `thumb.rs` (mostly by translation to the equivalent ARM encoding).
//!
//! The core reaches memory through the [`Bus`] trait; the system crate
//! implements it once per CPU with that CPU's memory map.
//!
//! Reference: GBATEK "ARM CPU Reference"; ARM Architecture Reference Manual
//! (ARMv5TE).

mod arm;
pub mod asm;
mod bus;
mod cp15;
mod cpu;
mod disasm;
mod psr;
mod table;
mod thumb;

pub use bus::Bus;
pub use cp15::{CACHE_TYPE, Cp15, MAIN_ID, TCM_SIZE, control};
pub use cpu::{Arm, Exception, Model};
pub use disasm::{ThumbDisassembly, disassemble_arm, disassemble_thumb};
pub use psr::{Mode, Psr};
