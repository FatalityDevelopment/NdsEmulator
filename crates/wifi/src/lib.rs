//! The DS's wireless hardware, as the ARM7 sees it at `0x0480_0000`: the
//! MAC's registers, the 8 KiB Wifi RAM, and the baseband (BB) and RF chips
//! behind their access ports.
//!
//! | Offset (in each 32 KiB window) | Contents |
//! |---|---|
//! | `0x0000`–`0x0FFF` | Registers (and a mirror at `0x1000`) |
//! | `0x4000`–`0x5FFF` | Wifi RAM (halfwords; byte writes are ignored) |
//!
//! What is emulated: registers read back what was written (the wireless
//! driver tests that at start-up), with the hardware's reset values and
//! read-only registers (`W_ID`, `W_RANDOM`, the busy flags); the BB and RF
//! register files through `W_BB_CNT` and `W_RF_DATA1/2`; the microsecond
//! counter; the TX and RX buffer ports into Wifi RAM; the power state; and
//! the interrupt flags. Nothing is transmitted or received: the air is
//! empty, so scans find no one.
//!
//! Reference: GBATEK "DS Wireless Communications" (I/O map, baseband,
//! RF, power-down and timer registers).

/// Registers, as halfword offsets.
mod reg {
    pub(crate) const ID: usize = 0x000;
    pub(crate) const IF: usize = 0x010;
    pub(crate) const IE: usize = 0x012;
    pub(crate) const POWER_US: usize = 0x036;
    pub(crate) const POWERSTATE: usize = 0x03C;
    pub(crate) const POWERFORCE: usize = 0x040;
    pub(crate) const RANDOM: usize = 0x044;
    pub(crate) const RXBUF_BEGIN: usize = 0x050;
    pub(crate) const RXBUF_END: usize = 0x052;
    pub(crate) const RXBUF_RD_ADDR: usize = 0x058;
    pub(crate) const RXBUF_RD_DATA: usize = 0x060;
    pub(crate) const RXBUF_GAP: usize = 0x062;
    pub(crate) const RXBUF_GAPDISP: usize = 0x064;
    pub(crate) const TXBUF_WR_ADDR: usize = 0x068;
    pub(crate) const TXBUF_COUNT: usize = 0x06C;
    pub(crate) const TXBUF_WR_DATA: usize = 0x070;
    pub(crate) const TXBUF_GAP: usize = 0x074;
    pub(crate) const TXBUF_GAPDISP: usize = 0x076;
    pub(crate) const TXREQ_RESET: usize = 0x0AC;
    pub(crate) const TXREQ_SET: usize = 0x0AE;
    pub(crate) const TXREQ_READ: usize = 0x0B0;
    pub(crate) const TXBUSY: usize = 0x0B6;
    pub(crate) const US_COUNTCNT: usize = 0x0E8;
    pub(crate) const US_COUNT0: usize = 0x0F8;
    pub(crate) const BB_CNT: usize = 0x158;
    pub(crate) const BB_WRITE: usize = 0x15A;
    pub(crate) const BB_READ: usize = 0x15C;
    pub(crate) const BB_BUSY: usize = 0x15E;
    pub(crate) const RF_DATA2: usize = 0x17C;
    pub(crate) const RF_DATA1: usize = 0x17E;
    pub(crate) const RF_BUSY: usize = 0x180;
    pub(crate) const IF_SET: usize = 0x21C;
    pub(crate) const CONFIG_254: usize = 0x254;
}

/// The chip ID of an original DS (a DS Lite reads `0xC340`).
const CHIP_ID: u16 = 0x1440;
/// Wifi RAM's size.
const RAM_SIZE: usize = 0x2000;

/// Reset values (GBATEK "DS Wifi I/O Map"); the rest reset to 0.
const RESET: &[(usize, u16)] = &[
    (0x02C, 0x0707),
    (0x036, 0x0001),
    (0x038, 0x0003),
    (0x03C, 0x0200),
    (0x050, 0x4000),
    (0x052, 0x4800),
    (0x08C, 0x0064),
    (0x09C, 0x0050),
    (0x0AC, 0x0050),
    (0x0AE, 0x0050),
    (0x0B0, 0x0010),
    (0x0BC, 0x0001),
    (0x0D0, 0x0401),
    (0x0D4, 0x0001),
    (0x0D8, 0x0004),
    (0x0DA, 0x0602),
    (0x0E0, 0x0008),
    (0x0EC, 0x3F03),
    (0x0EE, 0x0001),
    (0x0F0, 0xFC00),
    (0x0F2, 0xFFFF),
    (0x0F4, 0xFFFF),
    (0x0F6, 0xFFFF),
    (0x120, 0x0048),
    (0x122, 0x4840),
    (0x126, 0x0080),
    (0x12A, 0x1000),
    (0x130, 0x0142),
    (0x132, 0x8064),
    (0x134, 0xFFFF),
    (0x142, 0x2443),
    (0x144, 0x0042),
    (0x146, 0x0016),
    (0x148, 0x0016),
    (0x14A, 0x0016),
    (0x14C, 0x162C),
    (0x150, 0x0204),
    (0x154, 0x0058),
    (0x158, 0x00B5),
    (0x15C, 0x00B5),
    (0x160, 0x0100),
    (0x168, 0x800D),
    (0x16A, 0x0001),
    (0x178, 0x0800),
    (0x17C, 0x0800),
    (0x17E, 0xC008),
    (0x184, 0x0018),
    (0x19C, 0x0004),
    (0x1A2, 0x0001),
    (0x20C, 0x0050),
    (0x214, 0x0009),
    (0x224, 0x0003),
    (0x230, 0x0047),
    (0x234, 0x0EFF),
    (0x260, 0x0FEF),
    (0x268, 0x0005),
    (0x274, 0x0001),
    (0x278, 0x000F),
    (0x27C, 0x000A),
    (0x290, 0xFFFF),
    (0x2A2, 0x7FFF),
    (0x2AC, 0x0038),
    (0x2C4, 0x000A),
];

/// The wireless hardware.
#[derive(Clone, Debug)]
pub struct Wifi {
    /// The registers, by halfword (`0x000`–`0xFFF`).
    regs: Box<[u16]>,
    ram: Box<[u8]>,
    /// The baseband chip's registers.
    bb: [u8; 0x100],
    /// The RF chip's registers (24 bits each).
    rf: [u32; 0x20],
    random: u16,
    /// The microsecond counter: its value at `since` (in microseconds of
    /// emulated time), counting while enabled.
    count: u64,
    since: u64,
}

impl Default for Wifi {
    fn default() -> Self {
        Self::new()
    }
}

impl Wifi {
    /// The hardware after power-on.
    #[must_use]
    pub fn new() -> Self {
        let mut regs = vec![0u16; 0x800].into_boxed_slice();
        for &(offset, value) in RESET {
            regs[offset / 2] = value;
        }
        let mut bb = [0u8; 0x100];
        bb[0x01] = 0x9E;
        bb[0x1E] = 0xBB;
        bb[0x35] = 0x1F;
        Self {
            regs,
            ram: vec![0u8; RAM_SIZE].into_boxed_slice(),
            bb,
            rf: [0; 0x20],
            random: 1,
            count: 0,
            since: 0,
        }
    }

    fn get(&self, offset: usize) -> u16 {
        self.regs[offset / 2]
    }

    fn set(&mut self, offset: usize, value: u16) {
        self.regs[offset / 2] = value;
    }

    /// Whether an enabled interrupt is pending (ARM7 IRQ 24).
    #[must_use]
    pub fn irq(&self) -> bool {
        self.get(reg::IF) & self.get(reg::IE) != 0
    }

    /// Wifi RAM.
    #[must_use]
    pub fn ram(&self) -> &[u8] {
        &self.ram
    }

    /// The baseband register `index` as software reads it.
    #[must_use]
    pub fn bb(&self, index: u8) -> u8 {
        match index {
            0x00 => 0x6D,
            0x5D => 0x01,
            0x64 => 0xFF,
            0x4D => 0x00,
            0x0D..=0x12 | 0x16..=0x1A | 0x27 | 0x5E..=0x61 | 0x66 | 0x69..=0xFF => 0,
            _ => self.bb[usize::from(index)],
        }
    }

    // ── Bus ─────────────────────────────────────────────────────────────

    /// Reads the halfword at `address` (`0x0480_0000` and up; bit 0
    /// ignored) at `now_us` microseconds of emulated time.
    pub fn read16(&mut self, address: u32, now_us: u64) -> u16 {
        let offset = (address & 0x7FFE) as usize;
        match offset {
            0x0000..0x2000 => self.read_register(offset & 0xFFF, now_us),
            0x4000..0x6000 => {
                let at = offset - 0x4000;
                u16::from_le_bytes([self.ram[at], self.ram[at + 1]])
            }
            _ => 0xFFFF,
        }
    }

    /// Writes the halfword at `address` (see [`Wifi::read16`]).
    pub fn write16(&mut self, address: u32, value: u16, now_us: u64) {
        let offset = (address & 0x7FFE) as usize;
        match offset {
            0x0000..0x2000 => self.write_register(offset & 0xFFF, value, now_us),
            0x4000..0x6000 => self.ram_write(offset - 0x4000, value),
            _ => {}
        }
    }

    fn ram_write(&mut self, at: usize, value: u16) {
        let at = at & (RAM_SIZE - 2);
        self.ram[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn read_register(&mut self, offset: usize, now_us: u64) -> u16 {
        match offset {
            reg::ID => CHIP_ID,
            reg::RANDOM => {
                // An 11-bit generator stepped on every read.
                let x = self.random;
                self.random = (x & 1) ^ (((x & 0x3FF) << 1) | (x >> 10));
                x
            }
            reg::US_COUNT0..=0x0FE => {
                let count = self.counter(now_us);
                (count >> ((offset - reg::US_COUNT0) * 8)) as u16
            }
            reg::RXBUF_RD_DATA => {
                let at = usize::from(self.get(reg::RXBUF_RD_ADDR)) & (RAM_SIZE - 2);
                let value = u16::from_le_bytes([self.ram[at], self.ram[at + 1]]);
                self.advance_rx_read();
                value
            }
            reg::TXBUSY | reg::BB_BUSY | reg::RF_BUSY => 0,
            reg::CONFIG_254 => 0xFFFF,
            _ => self.get(offset),
        }
    }

    fn write_register(&mut self, offset: usize, value: u16, now_us: u64) {
        match offset {
            reg::ID
            | reg::RANDOM
            | reg::TXREQ_READ
            | reg::TXBUSY
            | reg::BB_READ
            | reg::BB_BUSY
            | reg::RF_BUSY
            | reg::CONFIG_254 => {}
            reg::IF => self.set(reg::IF, self.get(reg::IF) & !value),
            reg::IF_SET => self.set(reg::IF, self.get(reg::IF) | value),
            reg::POWER_US => {
                self.set(offset, value & 3);
                self.set_powered(value & 1 == 0);
            }
            reg::POWERFORCE => {
                self.set(offset, value & 0x8001);
                if value & 0x8000 != 0 {
                    self.set_powered(value & 1 == 0);
                }
            }
            reg::TXREQ_RESET => {
                self.set(reg::TXREQ_READ, self.get(reg::TXREQ_READ) & !value | 0x10);
            }
            reg::TXREQ_SET => {
                self.set(reg::TXREQ_READ, self.get(reg::TXREQ_READ) | (value & 0xF));
            }
            reg::TXBUF_WR_DATA => {
                let at = usize::from(self.get(reg::TXBUF_WR_ADDR)) & (RAM_SIZE - 2);
                self.ram_write(at, value);
                let mut next = (at + 2) as u16;
                if next == self.get(reg::TXBUF_GAP) & 0x1FFE {
                    next = next.wrapping_add(self.get(reg::TXBUF_GAPDISP).wrapping_mul(2));
                }
                self.set(reg::TXBUF_WR_ADDR, next & 0x1FFE);
                self.set(reg::TXBUF_COUNT, self.get(reg::TXBUF_COUNT).wrapping_sub(1));
            }
            reg::US_COUNTCNT => {
                let count = self.counter(now_us);
                self.count = count;
                self.since = now_us;
                self.set(offset, value & 1);
            }
            reg::US_COUNT0..=0x0FE => {
                let shift = (offset - reg::US_COUNT0) * 8;
                let count = self.counter(now_us) & !(0xFFFF << shift);
                self.count = count | u64::from(value) << shift;
                self.since = now_us;
            }
            reg::BB_CNT => {
                self.set(offset, value);
                let index = value as u8;
                match value >> 12 {
                    5 => self.bb[usize::from(index)] = self.get(reg::BB_WRITE) as u8,
                    6 => self.set(reg::BB_READ, self.bb(index).into()),
                    _ => {}
                }
            }
            reg::RF_DATA2 => {
                self.set(offset, value);
                let index = usize::from((value >> 2) & 0x1F);
                if value & 0x80 != 0 {
                    let data = self.rf[index];
                    self.set(reg::RF_DATA1, data as u16);
                    self.set(reg::RF_DATA2, (value & 0xFC) | ((data >> 16) & 3) as u16);
                } else {
                    let low = u32::from(self.get(reg::RF_DATA1));
                    self.rf[index] = u32::from(value & 3) << 16 | low;
                }
            }
            _ => self.set(offset, value),
        }
    }

    /// The microsecond counter's value at `now_us`.
    fn counter(&self, now_us: u64) -> u64 {
        if self.get(reg::US_COUNTCNT) & 1 != 0 {
            self.count.wrapping_add(now_us.saturating_sub(self.since))
        } else {
            self.count
        }
    }

    /// W_POWERSTATE bit 9 reads set while the chip is powered down.
    fn set_powered(&mut self, on: bool) {
        let state = self.get(reg::POWERSTATE);
        self.set(reg::POWERSTATE, if on { state & !0x0200 } else { state | 0x0200 });
    }

    /// Steps the RX read address, wrapping at the gap and at the end of
    /// the RX buffer.
    fn advance_rx_read(&mut self) {
        let begin = self.get(reg::RXBUF_BEGIN) & 0x1FFE;
        let end = self.get(reg::RXBUF_END) & 0x1FFE;
        let mut next = (self.get(reg::RXBUF_RD_ADDR) & 0x1FFE).wrapping_add(2);
        if next == self.get(reg::RXBUF_GAP) & 0x1FFE {
            next = next.wrapping_add(self.get(reg::RXBUF_GAPDISP).wrapping_mul(2));
        }
        if end > begin && next >= end {
            next = begin + (next - end);
        }
        self.set(reg::RXBUF_RD_ADDR, next & 0x1FFE);
    }
}

nds_state::fields!(Wifi { regs, ram, bb, rf, random, count, since });

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u32 = 0x0480_8000;

    #[test]
    fn registers_read_back_and_ids_hold() {
        let mut wifi = Wifi::new();
        assert_eq!(wifi.read16(BASE, 0), CHIP_ID);
        wifi.write16(BASE, 0, 0);
        assert_eq!(wifi.read16(BASE, 0), CHIP_ID, "W_ID is read-only");
        for (offset, value) in [(0x018, 0xFFFF), (0x006, 0x003F), (0x058, 0x1FFE)] {
            wifi.write16(BASE + offset, value, 0);
            assert_eq!(wifi.read16(BASE + offset, 0), value);
            // The other window and the mirror.
            assert_eq!(wifi.read16(0x0480_0000 + offset, 0), value);
            assert_eq!(wifi.read16(BASE + 0x1000 + offset, 0), value);
        }
        assert_eq!(wifi.read16(BASE + 0x03C, 0), 0x0200, "powered down");
        wifi.write16(BASE + 0x036, 0, 0);
        assert_eq!(wifi.read16(BASE + 0x03C, 0), 0);
    }

    #[test]
    fn ram_takes_halfwords() {
        let mut wifi = Wifi::new();
        wifi.write16(0x0480_4000, 0xBEEF, 0);
        wifi.write16(0x0480_5FFE, 0x1234, 0);
        assert_eq!(wifi.read16(0x0480_C000, 0), 0xBEEF);
        assert_eq!(wifi.read16(0x0480_DFFE, 0), 0x1234);
        // Through the TX write port.
        wifi.write16(BASE + 0x068, 0x0100, 0);
        wifi.write16(BASE + 0x070, 0xCAFE, 0);
        assert_eq!(wifi.read16(0x0480_4100, 0), 0xCAFE);
        assert_eq!(wifi.read16(BASE + 0x068, 0), 0x0102);
    }

    #[test]
    fn baseband_and_rf_ports() {
        let mut wifi = Wifi::new();
        wifi.write16(BASE + 0x158, 0x6000, 0);
        assert_eq!(wifi.read16(BASE + 0x15C, 0), 0x6D, "chip ID");
        wifi.write16(BASE + 0x15A, 0x42, 0);
        wifi.write16(BASE + 0x158, 0x5013, 0);
        wifi.write16(BASE + 0x158, 0x6013, 0);
        assert_eq!(wifi.read16(BASE + 0x15C, 0), 0x42);
        wifi.write16(BASE + 0x158, 0x5000, 0);
        wifi.write16(BASE + 0x158, 0x6000, 0);
        assert_eq!(wifi.read16(BASE + 0x15C, 0), 0x6D, "read-only");
        // RF[5] = 0x1_2345, then read back.
        wifi.write16(BASE + 0x17E, 0x2345, 0);
        wifi.write16(BASE + 0x17C, 5 << 2 | 1, 0);
        wifi.write16(BASE + 0x17C, 0x80 | 5 << 2, 0);
        assert_eq!(wifi.read16(BASE + 0x17E, 0), 0x2345);
        assert_eq!(wifi.read16(BASE + 0x17C, 0) & 3, 1);
    }

    #[test]
    fn the_microsecond_counter_counts_while_enabled() {
        let mut wifi = Wifi::new();
        wifi.write16(BASE + 0x0F8, 100, 0);
        assert_eq!(wifi.read16(BASE + 0x0F8, 50), 100, "stopped");
        wifi.write16(BASE + 0x0E8, 1, 50);
        assert_eq!(wifi.read16(BASE + 0x0F8, 80), 130);
        wifi.write16(BASE + 0x0E8, 0, 90);
        assert_eq!(wifi.read16(BASE + 0x0F8, 1000), 140);
    }

    #[test]
    fn interrupts_are_acknowledged_by_writing_ones() {
        let mut wifi = Wifi::new();
        wifi.write16(BASE + 0x012, 0x0001, 0);
        wifi.write16(BASE + 0x21C, 0x0003, 0);
        assert!(wifi.irq());
        wifi.write16(BASE + 0x010, 0x0001, 0);
        assert!(!wifi.irq());
        assert_eq!(wifi.read16(BASE + 0x010, 0), 0x0002);
    }
}
