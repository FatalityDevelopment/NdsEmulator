//! The interrupt controller, one per CPU.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0208` | IME: bit 0 enables interrupts |
//! | `0x0400_0210` | IE: enabled sources |
//! | `0x0400_0214` | IF: requested sources; writing 1 acknowledges |
//!
//! Sources: 0 VBlank, 1 HBlank, 2 VCount, 3–6 timers, 7 RTC (ARM7),
//! 8–11 DMA, 12 keypad, 13 GBA slot, 16 IPC sync, 17 IPC send FIFO empty,
//! 18 IPC receive FIFO not empty, 19 cartridge transfer done, 20 cartridge
//! IREQ, 21 geometry FIFO (ARM9), 22 hinge, 23 SPI, 24 wifi (ARM7).
//!
//! Reference: GBATEK "DS Interrupts".

/// Interrupt source bits.
pub mod source {
    /// VBlank.
    pub const VBLANK: u32 = 1 << 0;
    /// HBlank.
    pub const HBLANK: u32 = 1 << 1;
    /// VCOUNT match.
    pub const VCOUNT: u32 = 1 << 2;
    /// Timer `n` overflow.
    #[must_use]
    pub const fn timer(n: usize) -> u32 {
        1 << (3 + n)
    }
    /// DMA channel `n` finished.
    #[must_use]
    pub const fn dma(n: usize) -> u32 {
        1 << (8 + n)
    }
    /// Keypad.
    pub const KEYPAD: u32 = 1 << 12;
    /// The real-time clock (ARM7).
    pub const RTC: u32 = 1 << 7;
    /// An SPI transfer finished (ARM7).
    pub const SPI: u32 = 1 << 23;
    /// IPC sync request from the other CPU.
    pub const IPC_SYNC: u32 = 1 << 16;
    /// IPC send FIFO became empty.
    pub const IPC_SEND_EMPTY: u32 = 1 << 17;
    /// IPC receive FIFO became not empty.
    pub const IPC_RECV_NOT_EMPTY: u32 = 1 << 18;
    /// The geometry FIFO's condition from GXSTAT (ARM9).
    pub const GXFIFO: u32 = 1 << 21;
}

/// One CPU's interrupt registers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Irq {
    /// IME.
    pub ime: u32,
    /// IE.
    pub ie: u32,
    /// IF.
    pub flags: u32,
}

impl Irq {
    /// Requests the interrupts in `bits`.
    #[inline]
    pub fn request(&mut self, bits: u32) {
        self.flags |= bits;
    }

    /// Writing IF acknowledges the bits written as 1.
    pub fn acknowledge(&mut self, bits: u32) {
        self.flags &= !bits;
    }

    /// The CPU's IRQ input: IME on and an enabled source requested.
    #[inline]
    #[must_use]
    pub fn line(&self) -> bool {
        self.ime & 1 != 0 && self.ie & self.flags != 0
    }

    /// Whether a halted CPU wakes up: an enabled source is requested,
    /// whatever IME says.
    #[inline]
    #[must_use]
    pub fn wake(&self) -> bool {
        self.ie & self.flags != 0
    }
}

nds_state::fields!(Irq { ime, ie, flags });
