//! The real-time clock (Seiko S-35180), which the ARM7 drives by toggling
//! three pins of one register.
//!
//! | Address | Register |
//! |---|---|
//! | `0x0400_0138` | RTC: bit 0 data, 1 clock (/SCK), 2 chip select; bits 4–6 the direction of bits 0–2 (1 = the CPU drives the pin) |
//!
//! A transfer: chip select high, a command byte, its parameter bytes,
//! chip select low. Bits go least significant first and are latched as the
//! clock rises; when reading, the chip puts its next bit out on the rising
//! edge and the CPU samples it after. The command byte is `0110 ccc r`
//! (fixed code, command, 1 = read), which software sends either most or
//! least significant bit first: both are recognised by the fixed code.
//! Commands are numbered here as they read with the fixed code in the low
//! nibble, `r ccc 0110` (libnds's constants: 0x86 reads status 1); GBATEK
//! numbers them with `ccc` reversed.
//!
//! | Command | Register |
//! |---|---|
//! | 0 | Status 1 (1 byte): bit 0 reset, 1 24-hour mode, 6 low battery, 7 power-on (both cleared by reading) |
//! | 4 | Status 2 (1 byte): interrupt modes |
//! | 2 | Date and time (7 bytes, BCD): year, month, day, day of week, hour (bit 6 PM), minute, second |
//! | 6 | Time (3 bytes) |
//! | 1, 5 | Alarms (stored, never fire) |
//! | 3 | Clock adjustment |
//! | 7 | Free register |
//!
//! The clock counts emulated time from the date it was set to, so it
//! stops when the console is paused and runs the same in every run of a
//! test. The frontend sets it to the host's time at start.
//!
//! Reference: GBATEK "DS Real-Time Clock (RTC)".

use crate::scheduler::ARM9_CLOCK;

/// Unix time of 2000-01-01 00:00:00, the RTC's epoch.
pub const EPOCH_2000: i64 = 946_684_800;

/// The clock chip and its pins.
#[derive(Clone, Debug)]
pub struct Rtc {
    /// The register as last written.
    pins: u16,
    selected: bool,
    /// Bits of the current byte so far.
    bit: u32,
    /// The byte being received.
    byte: u8,
    /// Parameter bytes so far.
    index: usize,
    /// The command (0–7), once its byte is in.
    command: Option<u8>,
    reading: bool,
    /// The bit the chip drives on the data pin.
    output: bool,
    buffer: [u8; 7],
    status1: u8,
    status2: u8,
    adjust: u8,
    free: u8,
    alarms: [[u8; 3]; 2],
    /// Unix time at emulated time 0.
    base: i64,
}

impl Default for Rtc {
    fn default() -> Self {
        Self::new()
    }
}

impl Rtc {
    /// A clock set to 2000-01-01 00:00:00 at time 0, in 24-hour mode.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pins: 0,
            selected: false,
            bit: 0,
            byte: 0,
            index: 0,
            command: None,
            reading: false,
            output: false,
            buffer: [0; 7],
            status1: 0x02,
            status2: 0,
            adjust: 0,
            free: 0,
            alarms: [[0; 3]; 2],
            base: EPOCH_2000,
        }
    }

    /// Sets the clock to Unix time `seconds` at emulated time `now`.
    pub fn set_time(&mut self, seconds: i64, now: u64) {
        self.base = seconds - (now / ARM9_CLOCK) as i64;
    }

    /// The clock's Unix time at emulated time `now`.
    #[must_use]
    pub fn time(&self, now: u64) -> i64 {
        self.base + (now / ARM9_CLOCK) as i64
    }

    /// Reads the register.
    #[must_use]
    pub fn read(&self) -> u16 {
        // A pin the CPU does not drive reads what the chip drives.
        if self.selected && self.reading && self.pins & 0x10 == 0 {
            (self.pins & !1) | u16::from(self.output)
        } else {
            self.pins
        }
    }

    /// Writes the register at emulated time `now`.
    pub fn write(&mut self, value: u16, now: u64) {
        let was_high = self.pins & 2 != 0;
        self.pins = value & 0x77;
        let select = value & 0x44 == 0x44;
        let clock = value & 2 != 0;
        if !select {
            if self.selected {
                self.finish(now);
            }
            self.selected = false;
            return;
        }
        if !self.selected {
            self.selected = true;
            self.bit = 0;
            self.byte = 0;
            self.index = 0;
            self.command = None;
            self.reading = false;
            return;
        }
        if was_high || !clock {
            return;
        }
        if self.reading {
            let byte = self.buffer[self.index.min(self.buffer.len() - 1)];
            self.output = byte >> self.bit & 1 != 0;
        } else {
            self.byte |= ((value & 1) as u8) << self.bit;
        }
        self.bit += 1;
        if self.bit < 8 {
            return;
        }
        self.bit = 0;
        let byte = std::mem::take(&mut self.byte);
        match self.command {
            None => self.start(byte, now),
            Some(_) if self.reading => self.index += 1,
            Some(_) => {
                if let Some(slot) = self.buffer.get_mut(self.index) {
                    *slot = byte;
                }
                self.index += 1;
            }
        }
    }

    fn start(&mut self, byte: u8, now: u64) {
        let command = if byte & 0x0F == 0x06 { byte } else { byte.reverse_bits() };
        let code = command >> 4 & 7;
        self.command = Some(code);
        self.reading = command & 0x80 != 0;
        self.index = 0;
        self.buffer = [0; 7];
        if !self.reading {
            return;
        }
        match code {
            0 => {
                self.buffer[0] = self.status1;
                self.status1 &= 0x0F;
            }
            1 | 5 => {
                let alarm = self.alarms[usize::from(code == 5)];
                self.buffer[..3].copy_from_slice(&alarm);
            }
            2 => {
                let date = Date::from_unix(self.time(now));
                self.buffer[..4].copy_from_slice(&[
                    bcd(date.year % 100),
                    bcd(date.month),
                    bcd(date.day),
                    date.weekday,
                ]);
                let time = self.time_bytes(&date);
                self.buffer[4..].copy_from_slice(&time);
            }
            3 => self.buffer[0] = self.adjust,
            4 => self.buffer[0] = self.status2,
            6 => {
                let date = Date::from_unix(self.time(now));
                let time = self.time_bytes(&date);
                self.buffer[..3].copy_from_slice(&time);
            }
            _ => self.buffer[0] = self.free,
        }
    }

    fn time_bytes(&self, date: &Date) -> [u8; 3] {
        let hour = if self.status1 & 2 != 0 { date.hour } else { date.hour % 12 };
        let pm = if date.hour >= 12 { 0x40 } else { 0 };
        [bcd(hour) | pm, bcd(date.minute), bcd(date.second)]
    }

    /// Applies a write command when its transfer ends.
    fn finish(&mut self, now: u64) {
        let Some(code) = self.command.filter(|_| !self.reading) else { return };
        let b = self.buffer;
        let n = self.index;
        match code {
            0 if n >= 1 => {
                if b[0] & 1 != 0 {
                    // Reset: the date goes back to 2000-01-01.
                    self.set_time(EPOCH_2000, now);
                    self.status2 = 0;
                    self.alarms = [[0; 3]; 2];
                }
                self.status1 = (self.status1 & 0xF0) | (b[0] & 0x0E);
            }
            1 | 5 if n >= 1 => {
                let alarm = &mut self.alarms[usize::from(code == 5)];
                alarm[..n.min(3)].copy_from_slice(&b[..n.min(3)]);
            }
            2 if n >= 7 => self.set_date(now, [b[0], b[1], b[2]], [b[4], b[5], b[6]]),
            3 if n >= 1 => self.adjust = b[0],
            4 if n >= 1 => self.status2 = b[0],
            6 if n >= 3 => {
                let date = Date::from_unix(self.time(now));
                let day = [bcd(date.year % 100), bcd(date.month), bcd(date.day)];
                self.set_date(now, day, [b[0], b[1], b[2]]);
            }
            7 if n >= 1 => self.free = b[0],
            _ => {}
        }
    }

    fn set_date(&mut self, now: u64, [year, month, day]: [u8; 3], [hour, minute, second]: [u8; 3]) {
        // The chip keeps whatever it is given; out of range values are
        // brought into range rather than rejected.
        let pm = hour & 0x40 != 0;
        let mut hour = from_bcd(hour & 0x3F) % 24;
        if self.status1 & 2 == 0 && pm && hour < 12 {
            hour += 12;
        }
        let date = Date {
            year: from_bcd(year),
            month: from_bcd(month & 0x1F).clamp(1, 12),
            day: from_bcd(day & 0x3F).clamp(1, 31),
            weekday: 0,
            hour,
            minute: from_bcd(minute & 0x7F) % 60,
            second: from_bcd(second & 0x7F) % 60,
        };
        self.set_time(date.to_unix(), now);
    }
}

fn bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

fn from_bcd(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

/// A date and time in 2000–2099, as the clock counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    /// Years since 2000.
    pub year: u8,
    /// 1–12.
    pub month: u8,
    /// 1–31.
    pub day: u8,
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: u8,
    /// 0–23.
    pub hour: u8,
    /// 0–59.
    pub minute: u8,
    /// 0–59.
    pub second: u8,
}

impl Date {
    /// The date of Unix time `seconds`, kept within 2000–2099.
    #[must_use]
    pub fn from_unix(seconds: i64) -> Self {
        let days = seconds.div_euclid(86_400);
        let time = seconds.rem_euclid(86_400);
        // Days since 2000-03-01, so that leap days end each year.
        let shifted = days - 11_017;
        let era_day = shifted.rem_euclid(146_097);
        let year_of_era = (era_day - era_day / 1_460 + era_day / 36_524 - era_day / 146_096) / 365;
        let day_of_year = era_day - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
        let year = year_of_era + i64::from(month <= 2);
        Self {
            year: year.rem_euclid(100) as u8,
            month: month as u8,
            day: day as u8,
            // 1970-01-01 was a Thursday.
            weekday: (days + 4).rem_euclid(7) as u8,
            hour: (time / 3600) as u8,
            minute: (time / 60 % 60) as u8,
            second: (time % 60) as u8,
        }
    }

    /// The Unix time of this date (the weekday is not used).
    #[must_use]
    pub fn to_unix(&self) -> i64 {
        let (month, day) = (i64::from(self.month), i64::from(self.day));
        let year = 2000 + i64::from(self.year) - i64::from(month <= 2);
        let month_index = if month > 2 { month - 3 } else { month + 9 };
        let year_of_era = year - 2000;
        let day_of_year = (153 * month_index + 2) / 5 + day - 1;
        let days = 365 * year_of_era + year_of_era.div_euclid(4) - year_of_era.div_euclid(100)
            + year_of_era.div_euclid(400)
            + day_of_year;
        // `days` counts from 2000-03-01.
        let unix_days = days + 11_017;
        unix_days * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
    }
}

nds_state::fields!(Rtc {
    pins,
    selected,
    bit,
    byte,
    index,
    command,
    reading,
    output,
    buffer,
    status1,
    status2,
    adjust,
    free,
    alarms,
    base,
});

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends `bytes` (LSB first) and returns what the chip sent back.
    fn transfer(rtc: &mut Rtc, bytes: &[u8], read: usize) -> Vec<u8> {
        let now = 0;
        rtc.write(0x0076, now); // pins out, CS low
        rtc.write(0x0076 | 4, now); // CS high
        let send = |rtc: &mut Rtc, bit: u16| {
            rtc.write(0x0074 | bit, now);
            rtc.write(0x0076 | bit, now);
        };
        for byte in bytes {
            for bit in 0..8 {
                send(rtc, u16::from(byte >> bit & 1));
            }
        }
        let mut out = Vec::new();
        for _ in 0..read {
            let mut byte = 0;
            for bit in 0..8 {
                rtc.write(0x0064, now);
                rtc.write(0x0066, now);
                byte |= ((rtc.read() & 1) as u8) << bit;
            }
            out.push(byte);
        }
        rtc.write(0x0072, now);
        out
    }

    #[test]
    fn dates_round_trip() {
        for (unix, date) in [
            (EPOCH_2000, (0, 1, 1, 6)),
            (951_782_400, (0, 2, 29, 2)), // a leap day
            (1_796_342_400, (26, 12, 4, 5)),
            (4_102_444_799, (99, 12, 31, 4)),
        ] {
            let d = Date::from_unix(unix);
            assert_eq!((d.year, d.month, d.day, d.weekday), date, "{unix}");
            assert_eq!(
                d.to_unix(),
                unix - unix.rem_euclid(86_400)
                    + i64::from(d.hour) * 3600
                    + i64::from(d.minute) * 60
                    + i64::from(d.second)
            );
        }
    }

    #[test]
    fn reads_and_sets_the_date() {
        let mut rtc = Rtc::new();
        // 2026-12-04 13:45:30, a Friday.
        rtc.set_time(1_796_391_930, 0);
        // Status 1 read, sent MSB first: 0x86 reversed.
        assert_eq!(transfer(&mut rtc, &[0x86u8.reverse_bits()], 1), [0x02]);
        let date = transfer(&mut rtc, &[0xA6], 7);
        assert_eq!(date, [0x26, 0x12, 0x04, 5, 0x13 | 0x40, 0x45, 0x30]);
        // Write 2010-06-15 08:00:00, then read the time back.
        transfer(&mut rtc, &[0x24, 0x10, 0x06, 0x15, 0, 0x08, 0x00, 0x00], 0);
        assert_eq!(transfer(&mut rtc, &[0xE6], 3), [0x08, 0, 0]);
        assert_eq!(Date::from_unix(rtc.time(ARM9_CLOCK * 61)).minute, 1);
        // The free register.
        transfer(&mut rtc, &[0x76, 0x5A], 0);
        assert_eq!(transfer(&mut rtc, &[0xF6], 1), [0x5A]);
    }
}
