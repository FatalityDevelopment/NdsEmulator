//! The ARM7 BIOS's sound tables (SWI 0x1A–0x1C), computed from their
//! definitions rather than copied from a BIOS image.
//!
//! | Table | Entries | Value |
//! |---|---|---|
//! | Sine | 64 | sin(i × 90° / 64) × 0x8000 |
//! | Pitch | 768 | 0x10000 × (2^(i/768) − 1) |
//! | Volume | 724 | 127 × 10^((i − 723) / 200), ×2/×4/×16 below −6/−12/−24 dB to pair with the SPU's volume divider, at most 127 |
//!
//! Reference: GBATEK "BIOS Misc Functions" (GetSineTable, GetPitchTable,
//! GetVolumeTable).

/// GetSineTable: entry `index & 0x3F`.
#[must_use]
pub(crate) fn sine(index: u32) -> u32 {
    let i = f64::from(index & 0x3F);
    ((i * std::f64::consts::PI / 128.0).sin() * 32768.0).round() as u32
}

/// GetPitchTable: entry `index` (at most 767).
#[must_use]
pub(crate) fn pitch(index: u32) -> u32 {
    let i = f64::from(index.min(767));
    (65536.0 * ((i / 768.0).exp2() - 1.0)).round() as u32
}

/// GetVolumeTable: entry `index` (at most 723).
#[must_use]
pub(crate) fn volume(index: u32) -> u32 {
    let i = index.min(723);
    let decibels = (f64::from(i) - 723.0) / 10.0;
    let amplitude = 127.0 * 10f64.powf(decibels / 20.0);
    let scale = match i {
        0..483 => 16.0,
        483..603 => 4.0,
        603..663 => 2.0,
        _ => 1.0,
    };
    (amplitude * scale).round().min(127.0) as u32
}

#[cfg(test)]
mod tests {
    use super::{pitch, sine, volume};

    #[test]
    fn table_ends() {
        assert_eq!(sine(0), 0);
        assert_eq!(sine(63), 0x7FF6);
        assert_eq!(pitch(0), 0);
        assert_eq!(pitch(767), 0xFF8A);
        assert_eq!(volume(723), 127);
        assert_eq!(volume(0), 0);
    }
}
