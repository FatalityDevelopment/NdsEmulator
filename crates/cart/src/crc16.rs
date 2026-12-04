//! The CRC16 used by the DS: the header, the logo and the secure area are
//! checked with it, and the firmware uses it for its user settings.
//!
//! Reference: GBATEK "BIOS Misc Functions" (GetCRC16). It is the reflected
//! polynomial 0xA001 (CRC-16/MODBUS) started at 0xFFFF.

/// Byte-wise lookup table for the reflected polynomial 0xA001.
const TABLE: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// The DS CRC16 of `data`, starting from 0xFFFF as the cartridge header does.
#[must_use]
pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |crc, &b| (crc >> 8) ^ TABLE[usize::from((crc as u8) ^ b)])
}

#[cfg(test)]
mod tests {
    use super::crc16;

    #[test]
    fn matches_the_crc16_modbus_check_value() {
        assert_eq!(crc16(b"123456789"), 0x4B37);
    }

    #[test]
    fn empty_input_is_the_initial_value() {
        assert_eq!(crc16(&[]), 0xFFFF);
    }
}
