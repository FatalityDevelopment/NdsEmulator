//! The CPU's view of memory.

use crate::Cp15;

/// Memory as one CPU sees it. Addresses are aligned by the caller: `read16`
/// and `write16` get even addresses, `read32` and `write32` multiples of
/// four. The CPU applies the architecture's rules for misaligned accesses
/// (rotated word loads, ignored low bits on stores) itself.
pub trait Bus {
    /// Reads a byte.
    fn read8(&mut self, addr: u32) -> u8;
    /// Reads a halfword from an even address.
    fn read16(&mut self, addr: u32) -> u16;
    /// Reads a word from a word-aligned address.
    fn read32(&mut self, addr: u32) -> u32;
    /// Writes a byte.
    fn write8(&mut self, addr: u32, value: u8);
    /// Writes a halfword to an even address.
    fn write16(&mut self, addr: u32, value: u16);
    /// Writes a word to a word-aligned address.
    fn write32(&mut self, addr: u32, value: u32);

    /// Called after the ARM9 changes CP15's control register or a TCM
    /// region, so the bus can remap ITCM and DTCM. The ARM7 never calls it.
    fn tcm_changed(&mut self, _cp15: &Cp15) {}

    /// Called by [`Arm::run`](crate::Arm::run) before each instruction
    /// with the number of instructions it ran before it, so the bus knows
    /// the time of each access.
    #[inline]
    fn clock(&mut self, _instructions: u64) {}

    /// Whether [`Arm::run`](crate::Arm::run) should stop after the
    /// instruction that just ran, because it may have changed something the
    /// system has to look at (an interrupt line, a halt).
    #[inline]
    fn should_stop(&mut self) -> bool {
        false
    }
}
