//! Direct boot: starting a game in the state the firmware leaves the
//! console in after its menu, without running the BIOS or the firmware.
//!
//! - CP15 as the firmware sets it: control `0x0005_707D` (protection unit,
//!   caches, high vectors, both TCMs on), DTCM 16 KiB at `0x0300_0000`,
//!   ITCM 32 KiB mirrored over 32 MiB.
//! - WRAMCNT = 3 (all shared WRAM to the ARM7) before the binaries are
//!   copied: ARM7 binaries often load at `0x037F_8000`.
//! - The ARM9 and ARM7 binaries at their RAM addresses; the header
//!   (`0x170` bytes) at `0x027F_FE00`.
//! - Boot information at `0x027F_F800` and `0x027F_FC00`: the chip ID
//!   (twice), the header CRC and the secure area CRC; `0x027F_F850` and
//!   `0x027F_FC10` = `0x5835`, `0x027F_FC30` = `0xFFFF`, `0x027F_FC40` = 1
//!   (booted from a cartridge).
//! - The firmware's user settings (`0x70` bytes) at `0x027F_FC80`.
//! - POSTFLG = 1, POWCNT1 = `0x820F`, POWCNT2 = 1, SOUNDBIAS = `0x200`,
//!   the slot enabled.
//! - Both CPUs in System mode at their entry points (R12 = LR = entry) with
//!   the BIOS's stacks: ARM9 IRQ `0x0300_3F80`, SVC `0x0300_3FC0`, System
//!   `0x0300_2F7C`; ARM7 IRQ `0x0380_FF80`, SVC `0x0380_FFC0`, System
//!   `0x0380_FD80`.
//!
//! The secure area must already be decrypted in the image (true of most
//! dumps; decrypting it needs the KEY1 tables from the ARM7 BIOS).
//!
//! Reference: GBATEK "DS Cartridge Header", "BIOS RAM Usage",
//! "DS Firmware User Settings".

use nds_arm::{Arm, Mode};
use nds_cart::Rom;

use crate::{
    Nds,
    bus::{Arm9Bus, Hardware},
};

/// Where the header goes.
pub const HEADER_ADDRESS: u32 = 0x027F_FE00;
/// Where the user settings go.
pub const USER_SETTINGS_ADDRESS: u32 = 0x027F_FC80;

impl Nds {
    /// Inserts `rom` and starts it with direct boot.
    pub fn direct_boot(&mut self, rom: &Rom) {
        let header = rom.header();
        self.hw.slot.insert(rom.data().to_vec());

        let mut bus = Arm9Bus(&mut self.hw);
        self.arm9.write_cp15(&mut bus, 9, 1, 0, 0x0300_000A);
        self.arm9.write_cp15(&mut bus, 9, 1, 1, 0x0000_0020);
        self.arm9.write_cp15(&mut bus, 1, 0, 0, 0x0005_707D);
        self.hw.set_wramcnt(3);

        let arm9 = header.arm9();
        let arm7 = header.arm7();
        copy(&mut self.hw, rom.arm9_binary(), arm9.ram_address, false);
        copy(&mut self.hw, rom.arm7_binary(), arm7.ram_address, true);
        copy(&mut self.hw, &rom.data()[..0x170], HEADER_ADDRESS, false);

        let chip_id = self.hw.slot.chip_id();
        for base in [0x027F_F800, 0x027F_FC00] {
            self.hw.write9::<4>(base, chip_id);
            self.hw.write9::<4>(base + 4, chip_id);
            self.hw.write9::<2>(base + 8, header.header_crc().into());
            self.hw.write9::<2>(base + 10, header.secure_area_crc().into());
        }
        self.hw.write9::<2>(0x027F_F850, 0x5835);
        self.hw.write9::<2>(0x027F_FC10, 0x5835);
        self.hw.write9::<2>(0x027F_FC30, 0xFFFF);
        self.hw.write9::<2>(0x027F_FC40, 0x0001);
        copy(&mut self.hw, &user_settings(), USER_SETTINGS_ADDRESS, false);
        self.hw.set_boot_registers();

        start(&mut self.arm9, arm9.entry, [0x0300_3F80, 0x0300_3FC0, 0x0300_2F7C]);
        start(&mut self.arm7, arm7.entry, [0x0380_FF80, 0x0380_FFC0, 0x0380_FD80]);
    }
}

fn copy(hw: &mut Hardware, data: &[u8], address: u32, arm7: bool) {
    for (i, &byte) in data.iter().enumerate() {
        let at = address.wrapping_add(i as u32);
        if arm7 { hw.write7::<1>(at, byte.into()) } else { hw.write9::<1>(at, byte.into()) }
    }
}

/// Sets the IRQ, SVC and System stacks, then starts at `entry` in System
/// mode.
fn start(cpu: &mut Arm, entry: u32, [irq, svc, sys]: [u32; 3]) {
    const IF_DISABLED: u32 = 0xC0;
    cpu.set_cpsr(Mode::Irq.bits() | IF_DISABLED);
    cpu.set_reg(13, irq);
    cpu.set_cpsr(Mode::Supervisor.bits() | IF_DISABLED);
    cpu.set_reg(13, svc);
    cpu.set_cpsr(Mode::System.bits());
    cpu.set_reg(13, sys);
    cpu.set_reg(12, entry);
    cpu.set_reg(14, entry);
    cpu.set_reg(15, entry);
}

/// Default firmware user settings: version 5, nickname "NDS", birthday
/// 1 January, English, touch calibration points at (31, 31) and (223, 159)
/// on the line ADC = pixel × 16 (as the SPI touch screen will report).
#[must_use]
pub fn user_settings() -> [u8; 0x70] {
    let mut s = [0u8; 0x70];
    s[0x00] = 5;
    s[0x02] = 11; // favourite colour
    s[0x03] = 1; // birth month
    s[0x04] = 1; // birth day
    for (i, c) in "NDS".encode_utf16().enumerate() {
        s[0x06 + i * 2..0x08 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    s[0x1A] = 3; // nickname length
    for (offset, (x, y)) in [(0x58, (31u16, 31u16)), (0x5E, (223, 159))] {
        s[offset..offset + 2].copy_from_slice(&(x * 16).to_le_bytes());
        s[offset + 2..offset + 4].copy_from_slice(&(y * 16).to_le_bytes());
        s[offset + 4] = (x + 1) as u8;
        s[offset + 5] = (y + 1) as u8;
    }
    s[0x64..0x66].copy_from_slice(&(0xFC01u16).to_le_bytes()); // English
    s[0x66] = 26; // year (2026)
    s[0x6C..0x70].fill(0xFF);
    s
}
