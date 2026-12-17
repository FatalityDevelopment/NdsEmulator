//! Program status registers (CPSR and the SPSRs) and processor modes.
//!
//! | Bits | Meaning |
//! |---|---|
//! | 31–28 | N, Z, C, V condition flags |
//! | 27 | Q, sticky saturation flag (ARMv5TE only) |
//! | 7 | I: IRQs disabled |
//! | 6 | F: FIQs disabled |
//! | 5 | T: Thumb state |
//! | 4–0 | Mode |
//!
//! Reference: GBATEK "ARM CPU Flags & Condition Field (cond)".

/// Bit positions in a PSR.
pub(crate) mod bits {
    pub(crate) const N: u32 = 1 << 31;
    pub(crate) const Z: u32 = 1 << 30;
    pub(crate) const C: u32 = 1 << 29;
    pub(crate) const V: u32 = 1 << 28;
    pub(crate) const Q: u32 = 1 << 27;
    pub(crate) const I: u32 = 1 << 7;
    pub(crate) const F: u32 = 1 << 6;
    pub(crate) const T: u32 = 1 << 5;
    pub(crate) const MODE: u32 = 0x1F;
}

/// A processor mode. The mode selects which R8–R14 and SPSR are visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `0x10`: unprivileged.
    User,
    /// `0x11`: fast interrupt; banks R8–R14.
    Fiq,
    /// `0x12`: interrupt.
    Irq,
    /// `0x13`: supervisor (reset, SWI).
    Supervisor,
    /// `0x17`: abort (prefetch and data aborts, BKPT).
    Abort,
    /// `0x1B`: undefined instruction.
    Undefined,
    /// `0x1F`: privileged, with the User registers.
    System,
}

impl Mode {
    /// The mode for the low five PSR bits, or `None` for a reserved value.
    #[must_use]
    pub fn from_bits(bits: u32) -> Option<Self> {
        Some(match bits & bits::MODE {
            0x10 => Self::User,
            0x11 => Self::Fiq,
            0x12 => Self::Irq,
            0x13 => Self::Supervisor,
            0x17 => Self::Abort,
            0x1B => Self::Undefined,
            0x1F => Self::System,
            _ => return None,
        })
    }

    /// The mode's five PSR bits.
    #[must_use]
    pub fn bits(self) -> u32 {
        match self {
            Self::User => 0x10,
            Self::Fiq => 0x11,
            Self::Irq => 0x12,
            Self::Supervisor => 0x13,
            Self::Abort => 0x17,
            Self::Undefined => 0x1B,
            Self::System => 0x1F,
        }
    }

    /// The register bank: 0 = User/System, then FIQ, IRQ, SVC, ABT, UND.
    /// Reserved modes use the User bank (their behaviour is unpredictable).
    pub(crate) fn bank(bits: u32) -> usize {
        match Self::from_bits(bits) {
            None | Some(Self::User | Self::System) => 0,
            Some(Self::Fiq) => 1,
            Some(Self::Irq) => 2,
            Some(Self::Supervisor) => 3,
            Some(Self::Abort) => 4,
            Some(Self::Undefined) => 5,
        }
    }
}

/// A program status register value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Psr(pub u32);

impl Psr {
    /// Negative flag.
    #[must_use]
    pub fn n(self) -> bool {
        self.0 & bits::N != 0
    }
    /// Zero flag.
    #[must_use]
    pub fn z(self) -> bool {
        self.0 & bits::Z != 0
    }
    /// Carry flag.
    #[must_use]
    pub fn c(self) -> bool {
        self.0 & bits::C != 0
    }
    /// Overflow flag.
    #[must_use]
    pub fn v(self) -> bool {
        self.0 & bits::V != 0
    }
    /// Sticky saturation flag (ARMv5TE).
    #[must_use]
    pub fn q(self) -> bool {
        self.0 & bits::Q != 0
    }
    /// IRQs disabled.
    #[must_use]
    pub fn irq_disabled(self) -> bool {
        self.0 & bits::I != 0
    }
    /// FIQs disabled.
    #[must_use]
    pub fn fiq_disabled(self) -> bool {
        self.0 & bits::F != 0
    }
    /// Thumb state.
    #[must_use]
    pub fn thumb(self) -> bool {
        self.0 & bits::T != 0
    }
    /// The mode, or `None` for a reserved mode value.
    #[must_use]
    pub fn mode(self) -> Option<Mode> {
        Mode::from_bits(self.0)
    }

    pub(crate) fn set(&mut self, bit: u32, on: bool) {
        if on {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    /// Sets N and Z from a result.
    #[inline]
    pub(crate) fn set_nz(&mut self, result: u32) {
        self.0 = (self.0 & !(bits::N | bits::Z))
            | (result & bits::N)
            | if result == 0 { bits::Z } else { 0 };
    }

    /// Sets N, Z and C.
    #[inline]
    pub(crate) fn set_nzc(&mut self, result: u32, carry: bool) {
        self.set_nz(result);
        self.set(bits::C, carry);
    }

    /// Sets all four condition flags.
    #[inline]
    pub(crate) fn set_nzcv(&mut self, result: u32, carry: bool, overflow: bool) {
        self.set_nzc(result, carry);
        self.set(bits::V, overflow);
    }
}

/// For each condition code, a 16-bit set indexed by NZCV: bit `nzcv` is set
/// when the condition passes with those flags.
const CONDITIONS: [u16; 16] = {
    let mut table = [0u16; 16];
    let mut cond = 0;
    while cond < 16 {
        let mut flags = 0;
        while flags < 16 {
            let (n, z, c, v) = (flags & 8 != 0, flags & 4 != 0, flags & 2 != 0, flags & 1 != 0);
            let pass = match cond {
                0x0 => z,
                0x1 => !z,
                0x2 => c,
                0x3 => !c,
                0x4 => n,
                0x5 => !n,
                0x6 => v,
                0x7 => !v,
                0x8 => c && !z,
                0x9 => !c || z,
                0xA => n == v,
                0xB => n != v,
                0xC => !z && n == v,
                0xD => z || n != v,
                0xE => true,
                _ => false, // NV: never on ARMv4; ARMv5 decodes it separately
            };
            if pass {
                table[cond] |= 1 << flags;
            }
            flags += 1;
        }
        cond += 1;
    }
    table
};

impl Psr {
    /// Whether condition `cond` (0–15) passes with these flags.
    #[inline]
    #[must_use]
    pub fn condition(self, cond: u32) -> bool {
        CONDITIONS[(cond & 0xF) as usize] >> (self.0 >> 28) & 1 != 0
    }
}

nds_state::fields!(Psr { 0 });

#[cfg(test)]
mod tests {
    use super::{Mode, Psr, bits};

    #[test]
    fn conditions_follow_the_flags() {
        let zero = Psr(bits::Z);
        assert!(zero.condition(0x0) && !zero.condition(0x1));
        let lt = Psr(bits::N); // N != V
        assert!(lt.condition(0xB) && !lt.condition(0xA) && lt.condition(0xD));
        let hi = Psr(bits::C);
        assert!(hi.condition(0x8) && !hi.condition(0x9));
        assert!(Psr(0).condition(0xE) && !Psr(0).condition(0xF));
    }

    #[test]
    fn modes_round_trip() {
        for bits in [0x10, 0x11, 0x12, 0x13, 0x17, 0x1B, 0x1F] {
            assert_eq!(Mode::from_bits(bits).map(Mode::bits), Some(bits));
        }
        assert_eq!(Mode::from_bits(0x14), None);
    }
}
