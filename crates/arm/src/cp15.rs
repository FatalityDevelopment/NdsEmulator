//! CP15, the ARM946E-S system control coprocessor (ARM9 only), reached
//! with MRC/MCR `p15, 0, Rd, CRn, CRm, opc2` from privileged modes.
//!
//! | CRn, CRm, opc2 | Register |
//! |---|---|
//! | `c0, c0, 0` | Main ID, `0x4105_9461` (read-only) |
//! | `c0, c0, 1` | Cache type, `0x0F0D_2112` (read-only) |
//! | `c0, c0, 2` | TCM size, `0x0014_0180`: ITCM 32 KiB, DTCM 16 KiB (read-only) |
//! | `c1, c0, 0` | Control: bit 0 protection unit, 2 data cache, 3–6 fixed 1, 7 big-endian (fixed 0 on the DS), 12 instruction cache, 13 vectors at `0xFFFF_0000`, 14 round-robin replacement, 15 pre-ARMv5 mode (ignored), 16/17 DTCM enable/load mode, 18/19 ITCM enable/load mode |
//! | `c2, c0, 0/1` | Cachability bits, data / instruction |
//! | `c3, c0, 0` | Write-buffer bits |
//! | `c5, c0, 0–3` | Access permissions: data/instruction, 2 bits per region (opc2 0/1) or 4 bits (opc2 2/3) |
//! | `c6, c0–c7, 0` | Protection regions: base, size, enable |
//! | `c7, *, *` | Cache maintenance (no effect: caches are not modelled); `c7, c0, 4` and `c7, c8, 2` wait for interrupt |
//! | `c9, c0, 0/1` | Cache lockdown, data / instruction |
//! | `c9, c1, 0` | DTCM region: base = bits 31–12, size = 512 << bits 5–1 |
//! | `c9, c1, 1` | ITCM region: size = 512 << bits 5–1 (the base is fixed at 0 on the DS) |
//! | `c13, c0/c1, 1` | Process ID |
//!
//! Unlisted registers read as 0 and ignore writes. The protection unit's
//! settings are kept but not enforced: no DS game is known to rely on its
//! aborts.
//!
//! Reference: GBATEK "ARM CP15 System Control Coprocessor" and its
//! subsections.

/// Main ID register value of the ARM946E-S revision in the DS.
pub const MAIN_ID: u32 = 0x4105_9461;
/// Cache type: 8 KiB data cache, 4 KiB instruction cache, 4-way, 32-byte lines.
pub const CACHE_TYPE: u32 = 0x0F0D_2112;
/// TCM size: 32 KiB ITCM, 16 KiB DTCM.
pub const TCM_SIZE: u32 = 0x0014_0180;

/// Control register bits.
pub mod control {
    /// Protection unit enable.
    pub const PROTECTION: u32 = 1 << 0;
    /// Bits 3–6 always read as 1.
    pub const FIXED_ONES: u32 = 0x78;
    /// Exception vectors at `0xFFFF_0000` instead of 0.
    pub const HIGH_VECTORS: u32 = 1 << 13;
    /// DTCM enable.
    pub const DTCM_ENABLE: u32 = 1 << 16;
    /// DTCM load mode: the DTCM only takes writes; reads go to the bus.
    pub const DTCM_LOAD: u32 = 1 << 17;
    /// ITCM enable.
    pub const ITCM_ENABLE: u32 = 1 << 18;
    /// ITCM load mode.
    pub const ITCM_LOAD: u32 = 1 << 19;
    /// The bits software can change.
    pub(crate) const WRITABLE: u32 = 0x000F_F085;
}

/// What a CP15 write asks of the CPU or the memory system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Nothing beyond the register value.
    None,
    /// The control register changed (vectors, TCM enables/load modes) or a
    /// TCM region moved: the bus must rebuild its TCM mapping.
    Remap,
    /// Wait for interrupt.
    Halt,
}

/// The CP15 register file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cp15 {
    control: u32,
    data_cache_bits: u32,
    instruction_cache_bits: u32,
    write_buffer_bits: u32,
    /// Access permissions, 4 bits per region (the opc2 2/3 layout).
    data_permissions: u32,
    instruction_permissions: u32,
    regions: [u32; 8],
    data_lockdown: u32,
    instruction_lockdown: u32,
    dtcm_region: u32,
    itcm_region: u32,
    process_id: u32,
}

impl Default for Cp15 {
    fn default() -> Self {
        Self::new()
    }
}

/// `512 << n` bytes for a TCM or region size field `n` (bits 5–1). TCMs
/// smaller than 4 KiB are not possible; the size is clamped there.
fn region_size(region: u32) -> u32 {
    let n = ((region >> 1) & 0x1F).max(3);
    (512u64 << n).min(1 << 31) as u32
}

/// Spreads 2-bit permissions (opc2 0/1) to the 4-bit layout.
fn expand_permissions(compact: u32) -> u32 {
    (0..8).fold(0, |acc, i| acc | ((compact >> (i * 2)) & 3) << (i * 4))
}

/// Packs 4-bit permissions into the 2-bit layout (high bits dropped).
fn compact_permissions(wide: u32) -> u32 {
    (0..8).fold(0, |acc, i| acc | ((wide >> (i * 4)) & 3) << (i * 2))
}

impl Cp15 {
    /// The reset state: high vectors (the ARM9 BIOS is at `0xFFFF_0000`),
    /// protection unit, caches and TCMs off.
    #[must_use]
    pub fn new() -> Self {
        Self {
            control: control::FIXED_ONES | control::HIGH_VECTORS,
            data_cache_bits: 0,
            instruction_cache_bits: 0,
            write_buffer_bits: 0,
            data_permissions: 0,
            instruction_permissions: 0,
            regions: [0; 8],
            data_lockdown: 0,
            instruction_lockdown: 0,
            dtcm_region: 0,
            itcm_region: 0,
            process_id: 0,
        }
    }

    /// Reads a register, as MRC does.
    #[must_use]
    pub fn read(&self, crn: u32, crm: u32, opc2: u32) -> u32 {
        match (crn, crm, opc2) {
            (0, _, 1) => CACHE_TYPE,
            (0, _, 2) => TCM_SIZE,
            (0, _, _) => MAIN_ID,
            (1, _, _) => self.control,
            (2, _, 1) => self.instruction_cache_bits,
            (2, _, _) => self.data_cache_bits,
            (3, _, _) => self.write_buffer_bits,
            (5, _, 0) => compact_permissions(self.data_permissions),
            (5, _, 1) => compact_permissions(self.instruction_permissions),
            (5, _, 2) => self.data_permissions,
            (5, _, 3) => self.instruction_permissions,
            (6, _, _) => self.regions[(crm & 7) as usize],
            (9, 0, 0) => self.data_lockdown,
            (9, 0, 1) => self.instruction_lockdown,
            (9, 1, 0) => self.dtcm_region,
            (9, 1, 1) => self.itcm_region,
            (13, _, 1) => self.process_id,
            _ => 0,
        }
    }

    /// Writes a register, as MCR does.
    pub(crate) fn write(&mut self, crn: u32, crm: u32, opc2: u32, value: u32) -> Effect {
        match (crn, crm, opc2) {
            (1, _, _) => {
                self.control = (value & control::WRITABLE) | control::FIXED_ONES;
                return Effect::Remap;
            }
            (2, _, 1) => self.instruction_cache_bits = value,
            (2, _, _) => self.data_cache_bits = value,
            (3, _, _) => self.write_buffer_bits = value,
            (5, _, 0) => self.data_permissions = expand_permissions(value),
            (5, _, 1) => self.instruction_permissions = expand_permissions(value),
            (5, _, 2) => self.data_permissions = value,
            (5, _, 3) => self.instruction_permissions = value,
            (6, _, _) => self.regions[(crm & 7) as usize] = value,
            (7, 0, 4) | (7, 8, 2) => return Effect::Halt,
            (9, 0, 0) => self.data_lockdown = value,
            (9, 0, 1) => self.instruction_lockdown = value,
            (9, 1, 0) => {
                self.dtcm_region = value;
                return Effect::Remap;
            }
            (9, 1, 1) => {
                self.itcm_region = value;
                return Effect::Remap;
            }
            (13, _, 1) => self.process_id = value,
            _ => {}
        }
        Effect::None
    }

    /// The control register.
    #[must_use]
    pub fn control(&self) -> u32 {
        self.control
    }

    /// Where the exception vectors are.
    #[must_use]
    pub fn vector_base(&self) -> u32 {
        if self.control & control::HIGH_VECTORS != 0 { 0xFFFF_0000 } else { 0 }
    }

    /// Whether the DTCM is mapped.
    #[must_use]
    pub fn dtcm_enabled(&self) -> bool {
        self.control & control::DTCM_ENABLE != 0
    }

    /// Whether the DTCM is in load mode (written, never read).
    #[must_use]
    pub fn dtcm_load_mode(&self) -> bool {
        self.control & control::DTCM_LOAD != 0
    }

    /// The DTCM's base address (bits 31–12 of its region register).
    #[must_use]
    pub fn dtcm_base(&self) -> u32 {
        self.dtcm_region & 0xFFFF_F000
    }

    /// The size of the DTCM's address range; the 16 KiB of DTCM mirror
    /// across it.
    #[must_use]
    pub fn dtcm_size(&self) -> u32 {
        region_size(self.dtcm_region)
    }

    /// Whether the ITCM is mapped.
    #[must_use]
    pub fn itcm_enabled(&self) -> bool {
        self.control & control::ITCM_ENABLE != 0
    }

    /// Whether the ITCM is in load mode.
    #[must_use]
    pub fn itcm_load_mode(&self) -> bool {
        self.control & control::ITCM_LOAD != 0
    }

    /// The size of the ITCM's address range from 0; the 32 KiB of ITCM
    /// mirror across it.
    #[must_use]
    pub fn itcm_size(&self) -> u32 {
        region_size(self.itcm_region)
    }

    /// Protection region `n` (0–7): base, size and enable bit as written.
    #[must_use]
    pub fn region(&self, n: usize) -> u32 {
        self.regions[n & 7]
    }
}

nds_state::fields!(Cp15 {
    control,
    data_cache_bits,
    instruction_cache_bits,
    write_buffer_bits,
    data_permissions,
    instruction_permissions,
    regions,
    data_lockdown,
    instruction_lockdown,
    dtcm_region,
    itcm_region,
    process_id,
});

#[cfg(test)]
mod tests {
    use super::{Cp15, Effect, compact_permissions, expand_permissions, region_size};

    #[test]
    fn region_sizes() {
        assert_eq!(region_size(0x0A << 1), 512 << 10); // 512 KiB
        assert_eq!(region_size(0x0300_000A), 16 * 1024); // n = 5
        assert_eq!(region_size(0), 4096); // clamped
        assert_eq!(region_size(0x1F << 1), 1 << 31);
    }

    #[test]
    fn permissions_round_trip() {
        assert_eq!(compact_permissions(expand_permissions(0xFFFF)), 0xFFFF);
        assert_eq!(expand_permissions(0b11_01), 0x31);
    }

    #[test]
    fn control_keeps_fixed_bits_and_masks_the_rest() {
        let mut cp15 = Cp15::new();
        assert_eq!(cp15.write(1, 0, 0, 0xFFFF_FFFF), Effect::Remap);
        assert_eq!(cp15.control(), 0x000F_F0FD);
        assert_eq!(cp15.write(1, 0, 0, 0), Effect::Remap);
        assert_eq!(cp15.control(), 0x78);
        assert_eq!(cp15.vector_base(), 0);
    }
}
