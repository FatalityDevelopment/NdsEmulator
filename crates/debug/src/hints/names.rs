//! Names for hints: the DS I/O registers and the BIOS calls.
//!
//! Reference: GBATEK "DS I/O Map", "BIOS Function Summary".

use crate::Cpu;

/// Which CPU sees a register.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Both,
    Arm9,
    Arm7,
}

use Side::{Arm7 as A7, Arm9 as A9, Both};

/// I/O registers: address, size in bytes, name, which CPU has it. The 2D
/// engine B registers are engine A's plus 0x1000 (named `DB_…`), and the
/// ARM7's sound channels are [`sound_name`]'s.
const IO: &[(u32, u32, &str, Side)] = &[
    // Display engine A.
    (0x0400_0000, 4, "DISPCNT", A9),
    (0x0400_0004, 2, "DISPSTAT", Both),
    (0x0400_0006, 2, "VCOUNT", Both),
    (0x0400_0008, 2, "BG0CNT", A9),
    (0x0400_000A, 2, "BG1CNT", A9),
    (0x0400_000C, 2, "BG2CNT", A9),
    (0x0400_000E, 2, "BG3CNT", A9),
    (0x0400_0010, 2, "BG0HOFS", A9),
    (0x0400_0012, 2, "BG0VOFS", A9),
    (0x0400_0014, 2, "BG1HOFS", A9),
    (0x0400_0016, 2, "BG1VOFS", A9),
    (0x0400_0018, 2, "BG2HOFS", A9),
    (0x0400_001A, 2, "BG2VOFS", A9),
    (0x0400_001C, 2, "BG3HOFS", A9),
    (0x0400_001E, 2, "BG3VOFS", A9),
    (0x0400_0020, 2, "BG2PA", A9),
    (0x0400_0022, 2, "BG2PB", A9),
    (0x0400_0024, 2, "BG2PC", A9),
    (0x0400_0026, 2, "BG2PD", A9),
    (0x0400_0028, 4, "BG2X", A9),
    (0x0400_002C, 4, "BG2Y", A9),
    (0x0400_0030, 2, "BG3PA", A9),
    (0x0400_0032, 2, "BG3PB", A9),
    (0x0400_0034, 2, "BG3PC", A9),
    (0x0400_0036, 2, "BG3PD", A9),
    (0x0400_0038, 4, "BG3X", A9),
    (0x0400_003C, 4, "BG3Y", A9),
    (0x0400_0040, 2, "WIN0H", A9),
    (0x0400_0042, 2, "WIN1H", A9),
    (0x0400_0044, 2, "WIN0V", A9),
    (0x0400_0046, 2, "WIN1V", A9),
    (0x0400_0048, 2, "WININ", A9),
    (0x0400_004A, 2, "WINOUT", A9),
    (0x0400_004C, 2, "MOSAIC", A9),
    (0x0400_0050, 2, "BLDCNT", A9),
    (0x0400_0052, 2, "BLDALPHA", A9),
    (0x0400_0054, 2, "BLDY", A9),
    (0x0400_0060, 2, "DISP3DCNT", A9),
    (0x0400_0064, 4, "DISPCAPCNT", A9),
    (0x0400_0068, 4, "DISP_MMEM_FIFO", A9),
    (0x0400_006C, 2, "MASTER_BRIGHT", A9),
    // DMA.
    (0x0400_00B0, 4, "DMA0SAD", Both),
    (0x0400_00B4, 4, "DMA0DAD", Both),
    (0x0400_00B8, 4, "DMA0CNT", Both),
    (0x0400_00BC, 4, "DMA1SAD", Both),
    (0x0400_00C0, 4, "DMA1DAD", Both),
    (0x0400_00C4, 4, "DMA1CNT", Both),
    (0x0400_00C8, 4, "DMA2SAD", Both),
    (0x0400_00CC, 4, "DMA2DAD", Both),
    (0x0400_00D0, 4, "DMA2CNT", Both),
    (0x0400_00D4, 4, "DMA3SAD", Both),
    (0x0400_00D8, 4, "DMA3DAD", Both),
    (0x0400_00DC, 4, "DMA3CNT", Both),
    (0x0400_00E0, 4, "DMA0FILL", A9),
    (0x0400_00E4, 4, "DMA1FILL", A9),
    (0x0400_00E8, 4, "DMA2FILL", A9),
    (0x0400_00EC, 4, "DMA3FILL", A9),
    // Timers.
    (0x0400_0100, 2, "TM0CNT_L", Both),
    (0x0400_0102, 2, "TM0CNT_H", Both),
    (0x0400_0104, 2, "TM1CNT_L", Both),
    (0x0400_0106, 2, "TM1CNT_H", Both),
    (0x0400_0108, 2, "TM2CNT_L", Both),
    (0x0400_010A, 2, "TM2CNT_H", Both),
    (0x0400_010C, 2, "TM3CNT_L", Both),
    (0x0400_010E, 2, "TM3CNT_H", Both),
    // Keypad, RTC.
    (0x0400_0130, 2, "KEYINPUT", Both),
    (0x0400_0132, 2, "KEYCNT", Both),
    (0x0400_0134, 2, "RCNT", A7),
    (0x0400_0136, 2, "EXTKEYIN", A7),
    (0x0400_0138, 1, "RTC", A7),
    // IPC, cartridge.
    (0x0400_0180, 4, "IPCSYNC", Both),
    (0x0400_0184, 4, "IPCFIFOCNT", Both),
    (0x0400_0188, 4, "IPCFIFOSEND", Both),
    (0x0400_01A0, 2, "AUXSPICNT", Both),
    (0x0400_01A2, 2, "AUXSPIDATA", Both),
    (0x0400_01A4, 4, "ROMCTRL", Both),
    (0x0400_01A8, 8, "CARDCMD", Both),
    (0x0400_01B0, 4, "CARD_SEED0_L", Both),
    (0x0400_01B4, 4, "CARD_SEED1_L", Both),
    (0x0400_01B8, 2, "CARD_SEED0_H", Both),
    (0x0400_01BA, 2, "CARD_SEED1_H", Both),
    (0x0400_01C0, 2, "SPICNT", A7),
    (0x0400_01C2, 2, "SPIDATA", A7),
    // Memory and IRQ control.
    (0x0400_0204, 2, "EXMEMCNT", Both),
    (0x0400_0206, 2, "WIFIWAITCNT", A7),
    (0x0400_0208, 4, "IME", Both),
    (0x0400_0210, 4, "IE", Both),
    (0x0400_0214, 4, "IF", Both),
    (0x0400_0240, 1, "VRAMCNT_A", A9),
    (0x0400_0241, 1, "VRAMCNT_B", A9),
    (0x0400_0242, 1, "VRAMCNT_C", A9),
    (0x0400_0243, 1, "VRAMCNT_D", A9),
    (0x0400_0244, 1, "VRAMCNT_E", A9),
    (0x0400_0245, 1, "VRAMCNT_F", A9),
    (0x0400_0246, 1, "VRAMCNT_G", A9),
    (0x0400_0247, 1, "WRAMCNT", A9),
    (0x0400_0248, 1, "VRAMCNT_H", A9),
    (0x0400_0249, 1, "VRAMCNT_I", A9),
    (0x0400_0240, 1, "VRAMSTAT", A7),
    (0x0400_0241, 1, "WRAMSTAT", A7),
    // Maths.
    (0x0400_0280, 2, "DIVCNT", A9),
    (0x0400_0290, 8, "DIV_NUMER", A9),
    (0x0400_0298, 8, "DIV_DENOM", A9),
    (0x0400_02A0, 8, "DIV_RESULT", A9),
    (0x0400_02A8, 8, "DIVREM_RESULT", A9),
    (0x0400_02B0, 2, "SQRTCNT", A9),
    (0x0400_02B4, 4, "SQRT_RESULT", A9),
    (0x0400_02B8, 8, "SQRT_PARAM", A9),
    // Power.
    (0x0400_0300, 1, "POSTFLG", Both),
    (0x0400_0301, 1, "HALTCNT", A7),
    (0x0400_0304, 2, "POWCNT1", A9),
    (0x0400_0304, 2, "POWCNT2", A7),
    (0x0400_0308, 4, "BIOSPROT", A7),
    // 3D.
    (0x0400_0320, 1, "RDLINES_COUNT", A9),
    (0x0400_0330, 16, "EDGE_COLOR", A9),
    (0x0400_0340, 1, "ALPHA_TEST_REF", A9),
    (0x0400_0350, 4, "CLEAR_COLOR", A9),
    (0x0400_0354, 2, "CLEAR_DEPTH", A9),
    (0x0400_0356, 2, "CLRIMAGE_OFFSET", A9),
    (0x0400_0358, 4, "FOG_COLOR", A9),
    (0x0400_035C, 2, "FOG_OFFSET", A9),
    (0x0400_0360, 32, "FOG_TABLE", A9),
    (0x0400_0380, 64, "TOON_TABLE", A9),
    (0x0400_0400, 64, "GXFIFO", A9),
    (0x0400_0440, 4, "MTX_MODE", A9),
    (0x0400_0444, 4, "MTX_PUSH", A9),
    (0x0400_0448, 4, "MTX_POP", A9),
    (0x0400_044C, 4, "MTX_STORE", A9),
    (0x0400_0450, 4, "MTX_RESTORE", A9),
    (0x0400_0454, 4, "MTX_IDENTITY", A9),
    (0x0400_0458, 4, "MTX_LOAD_4x4", A9),
    (0x0400_045C, 4, "MTX_LOAD_4x3", A9),
    (0x0400_0460, 4, "MTX_MULT_4x4", A9),
    (0x0400_0464, 4, "MTX_MULT_4x3", A9),
    (0x0400_0468, 4, "MTX_MULT_3x3", A9),
    (0x0400_046C, 4, "MTX_SCALE", A9),
    (0x0400_0470, 4, "MTX_TRANS", A9),
    (0x0400_0480, 4, "COLOR", A9),
    (0x0400_0484, 4, "NORMAL", A9),
    (0x0400_0488, 4, "TEXCOORD", A9),
    (0x0400_048C, 4, "VTX_16", A9),
    (0x0400_0490, 4, "VTX_10", A9),
    (0x0400_0494, 4, "VTX_XY", A9),
    (0x0400_0498, 4, "VTX_XZ", A9),
    (0x0400_049C, 4, "VTX_YZ", A9),
    (0x0400_04A0, 4, "VTX_DIFF", A9),
    (0x0400_04A4, 4, "POLYGON_ATTR", A9),
    (0x0400_04A8, 4, "TEXIMAGE_PARAM", A9),
    (0x0400_04AC, 4, "PLTT_BASE", A9),
    (0x0400_04C0, 4, "DIF_AMB", A9),
    (0x0400_04C4, 4, "SPE_EMI", A9),
    (0x0400_04C8, 4, "LIGHT_VECTOR", A9),
    (0x0400_04CC, 4, "LIGHT_COLOR", A9),
    (0x0400_04D0, 4, "SHININESS", A9),
    (0x0400_0500, 4, "BEGIN_VTXS", A9),
    (0x0400_0504, 4, "END_VTXS", A9),
    (0x0400_0540, 4, "SWAP_BUFFERS", A9),
    (0x0400_0580, 4, "VIEWPORT", A9),
    (0x0400_05C0, 4, "BOX_TEST", A9),
    (0x0400_05C4, 4, "POS_TEST", A9),
    (0x0400_05C8, 4, "VEC_TEST", A9),
    (0x0400_0600, 4, "GXSTAT", A9),
    (0x0400_0604, 4, "RAM_COUNT", A9),
    (0x0400_0610, 2, "DISP_1DOT_DEPTH", A9),
    (0x0400_0620, 16, "POS_RESULT", A9),
    (0x0400_0630, 6, "VEC_RESULT", A9),
    (0x0400_0640, 64, "CLIPMTX_RESULT", A9),
    (0x0400_0680, 36, "VECMTX_RESULT", A9),
    // Sound (the channels are sound_name's).
    (0x0400_0500, 2, "SOUNDCNT", A7),
    (0x0400_0504, 2, "SOUNDBIAS", A7),
    (0x0400_0508, 1, "SNDCAP0CNT", A7),
    (0x0400_0509, 1, "SNDCAP1CNT", A7),
    (0x0400_0510, 4, "SNDCAP0DAD", A7),
    (0x0400_0514, 2, "SNDCAP0LEN", A7),
    (0x0400_0518, 4, "SNDCAP1DAD", A7),
    (0x0400_051C, 2, "SNDCAP1LEN", A7),
    // Ports that read from FIFOs.
    (0x0410_0000, 4, "IPCFIFORECV", Both),
    (0x0410_0010, 4, "ROMDATA", Both),
];

/// The 2D registers engine B repeats at +0x1000 (DISPCNT to MASTER_BRIGHT,
/// less DISPSTAT, VCOUNT and the engine-A-only 3D and capture registers).
const ENGINE_B: std::ops::Range<u32> = 0x0400_1000..0x0400_1070;

fn side_has(side: Side, cpu: Cpu) -> bool {
    match side {
        Both => true,
        A9 => cpu == Cpu::Arm9,
        A7 => cpu == Cpu::Arm7,
    }
}

fn lookup(cpu: Cpu, address: u32) -> Option<(u32, &'static str)> {
    IO.iter()
        .find(|&&(start, size, _, side)| {
            side_has(side, cpu) && (start..start + size).contains(&address)
        })
        .map(|&(start, _, name, _)| (start, name))
}

/// The ARM7's sound channel registers (0x0400_0400 + 0x10 per channel).
fn sound_name(address: u32) -> Option<String> {
    let offset = address.checked_sub(0x0400_0400)?;
    if offset >= 0x100 {
        return None;
    }
    let (channel, field) = (offset / 0x10, offset % 0x10);
    let (name, start) = match field {
        0..4 => ("CNT", 0),
        4..8 => ("SAD", 4),
        8..10 => ("TMR", 8),
        10..12 => ("PNT", 10),
        _ => ("LEN", 12),
    };
    Some(with_offset(&format!("SOUND{channel}{name}"), field - start))
}

fn with_offset(name: &str, offset: u32) -> String {
    if offset == 0 { name.into() } else { format!("{name}+{offset}") }
}

/// The name of the I/O register at `address` as `cpu` sees it
/// (`"VRAMCNT_A"`, `"BG2X+2"` inside a register), if it has one.
#[must_use]
pub fn io_name(cpu: Cpu, address: u32) -> Option<String> {
    if cpu == Cpu::Arm7
        && let Some(name) = sound_name(address)
    {
        return Some(name);
    }
    if cpu == Cpu::Arm9 && ENGINE_B.contains(&address) {
        let (start, name) = lookup(cpu, address - 0x1000)?;
        if matches!(name, "DISPSTAT" | "VCOUNT" | "DISP3DCNT" | "DISPCAPCNT" | "DISP_MMEM_FIFO") {
            return None;
        }
        return Some(with_offset(&format!("DB_{name}"), address - 0x1000 - start));
    }
    let (start, name) = lookup(cpu, address)?;
    Some(with_offset(name, address - start))
}

/// The name of BIOS call `number` on `cpu` (`"CpuSet"`).
#[must_use]
pub fn swi_name(cpu: Cpu, number: u32) -> Option<&'static str> {
    let arm9 = cpu == Cpu::Arm9;
    Some(match number {
        0x00 => "SoftReset",
        0x03 => "WaitByLoop",
        0x04 => "IntrWait",
        0x05 => "VBlankIntrWait",
        0x06 => "Halt",
        0x07 if !arm9 => "Sleep",
        0x08 if !arm9 => "SoundBias",
        0x09 => "Div",
        0x0B => "CpuSet",
        0x0C => "CpuFastSet",
        0x0D => "Sqrt",
        0x0E => "GetCRC16",
        0x0F => "IsDebugger",
        0x10 => "BitUnPack",
        0x11 => "LZ77UnCompReadNormalWrite8bit",
        0x12 => "LZ77UnCompReadByCallbackWrite16bit",
        0x13 => "HuffUnCompReadByCallback",
        0x14 => "RLUnCompReadNormalWrite8bit",
        0x15 => "RLUnCompReadByCallbackWrite16bit",
        0x16 if arm9 => "Diff8bitUnFilterWrite8bit",
        0x18 if arm9 => "Diff16bitUnFilter",
        0x1A if !arm9 => "GetSineTable",
        0x1B if !arm9 => "GetPitchTable",
        0x1C if !arm9 => "GetVolumeTable",
        0x1D if !arm9 => "GetBootProcs",
        0x1F if arm9 => "CustomPost",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_are_named_per_cpu() {
        assert_eq!(io_name(Cpu::Arm9, 0x0400_0240).as_deref(), Some("VRAMCNT_A"));
        assert_eq!(io_name(Cpu::Arm7, 0x0400_0240).as_deref(), Some("VRAMSTAT"));
        assert_eq!(io_name(Cpu::Arm9, 0x0400_002A).as_deref(), Some("BG2X+2"));
        assert_eq!(io_name(Cpu::Arm9, 0x0400_1000).as_deref(), Some("DB_DISPCNT"));
        assert_eq!(io_name(Cpu::Arm9, 0x0400_1004), None);
        assert_eq!(io_name(Cpu::Arm7, 0x0400_0434).as_deref(), Some("SOUND3SAD"));
        assert_eq!(io_name(Cpu::Arm7, 0x0400_0500).as_deref(), Some("SOUNDCNT"));
        assert_eq!(io_name(Cpu::Arm9, 0x0400_0500).as_deref(), Some("BEGIN_VTXS"));
        assert_eq!(io_name(Cpu::Arm9, 0x0400_0090), None);
        assert_eq!(swi_name(Cpu::Arm9, 0x0B), Some("CpuSet"));
        assert_eq!(swi_name(Cpu::Arm9, 0x1A), None);
        assert_eq!(swi_name(Cpu::Arm7, 0x1A), Some("GetSineTable"));
    }
}
