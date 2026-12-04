//! Little-endian access to the console's memories (`Box<[u8]>` of a
//! power-of-two size, so callers mirror with a mask).

/// A zero-filled memory of `size` bytes.
pub(crate) fn zeroed(size: usize) -> Box<[u8]> {
    vec![0; size].into_boxed_slice()
}

#[inline]
pub(crate) fn read16(mem: &[u8], offset: usize) -> u16 {
    // One bounds check for the slice, none per byte.
    u16::from_le_bytes(mem[offset..offset + 2].try_into().unwrap_or_default())
}

#[inline]
pub(crate) fn read32(mem: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(mem[offset..offset + 4].try_into().unwrap_or_default())
}

#[inline]
pub(crate) fn write16(mem: &mut [u8], offset: usize, value: u16) {
    mem[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

#[inline]
pub(crate) fn write32(mem: &mut [u8], offset: usize, value: u32) {
    mem[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
