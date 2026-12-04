//! Runs the test ROMs built from `tools/testroms/src` (our own C sources;
//! rebuild them with `tools/testroms/build.sh`). Each ROM writes its results
//! to `RESULT9(n)` = `0x0230_0000 + 4n` and `RESULT7(n)` = `0x0230_0100 + 4n`
//! and finally `DONE_MAGIC` to `RESULT9(0)`.

use std::path::Path;

use nds_arm::Arm;
use nds_cart::Rom;
use nds_system::{Clock, Config, Nds, Probe, backup::SaveType};

const DONE_MAGIC: u32 = 0x600D_F00D;

/// Boots `tests/roms/<name>.nds` and runs it until RESULT9(0) is
/// `DONE_MAGIC` (at most `frames` frames).
fn run_to_completion(name: &str, frames: u32) -> Nds {
    let mut nds = boot(name);
    for _ in 0..frames {
        nds.run_frame();
        if result9(&mut nds, 0) == DONE_MAGIC {
            return nds;
        }
    }
    panic!("{name} did not finish in {frames} frames (ARM9 at {:#010X})", nds.arm9.pc());
}

fn boot(name: &str) -> Nds {
    boot_with(
        name,
        &Config {
            clock: Clock::default(),
            save_type: Some(SaveType::None),
            save: None,
            firmware: None,
        },
    )
}

fn boot_with(name: &str, config: &Config) -> Nds {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/roms/{name}.nds"));
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let rom = Rom::new(data).unwrap();
    let mut nds = Nds::with_config(config);
    nds.direct_boot(&rom);
    nds
}

fn result9(nds: &mut Nds, n: u32) -> u32 {
    nds.hw.read9::<4>(0x0230_0000 + n * 4)
}

fn result7(nds: &mut Nds, n: u32) -> u32 {
    nds.hw.read9::<4>(0x0230_0100 + n * 4)
}

#[test]
fn systest() {
    let mut nds = run_to_completion("systest", 30);
    assert_eq!(result9(&mut nds, 1), 3, "VBlankIntrWait ×3");
    assert_eq!(result9(&mut nds, 2) as i32, -14, "divider quotient");
    assert_eq!(result9(&mut nds, 3) as i32, -2, "divider remainder");
    assert_eq!(result9(&mut nds, 4), 1000, "square root");
    // F/64 ticks are 128 ARM9 cycles: an overflow every 128 000 cycles,
    // 17.5 per two frames.
    assert!((17..=18).contains(&result9(&mut nds, 5)), "timer overflows: {}", result9(&mut nds, 5));
    assert_eq!(result9(&mut nds, 6), 0x100F, "immediate DMA");
    assert_eq!(result9(&mut nds, 7), 7, "HLE Div, CpuSet, LZ77");
    assert_eq!(result9(&mut nds, 8), 0x1235, "IPC FIFO echo");
    assert_eq!(result9(&mut nds, 9), 7, "IPCSYNC from the ARM7");
    let rom_word = nds.hw.read7::<4>(0x0238_0000);
    assert_eq!(result9(&mut nds, 10), rom_word, "cartridge B7 read of the ARM7 binary");
    assert_eq!(result9(&mut nds, 11), 128, "words in a 0x200-byte block");
    assert_eq!(result7(&mut nds, 0), DONE_MAGIC);
    assert_eq!(result7(&mut nds, 1), 0x1234);
}

#[test]
fn spitest() {
    // The ARM7 reads the MAC from the firmware, waits for the pen, turns
    // the touch screen's readings into pixels with the user settings'
    // calibration, reads the power manager, takes an SPI IRQ and reads the
    // date from the RTC.
    let mut nds = boot("spitest");
    nds.hw.rtc.set_time(1_796_391_930, 0); // 2026-12-04 13:45:30, a Friday
    nds.run_frame();
    nds.set_touch(Some((100, 50)));
    for _ in 0..10 {
        nds.run_frame();
        if result9(&mut nds, 0) == DONE_MAGIC {
            break;
        }
    }
    assert_eq!(result7(&mut nds, 0), DONE_MAGIC);
    assert_eq!(result7(&mut nds, 1), 0x12BF_0900, "MAC 00:09:BF:12");
    assert_eq!(result7(&mut nds, 2), 0x5634, "MAC :34:56");
    assert_eq!(result7(&mut nds, 3), 100 | 50 << 16, "touch at (100, 50)");
    assert_eq!(result7(&mut nds, 4), 0x0D, "power manager control");
    assert_eq!(result7(&mut nds, 5), 1, "SPI IRQ");
    assert_eq!(result7(&mut nds, 6), 0x0504_1226, "26-12-04, Friday");
    assert_eq!(result7(&mut nds, 7), 0x30_4553, "13:45:30, the hour with the PM flag");
}

#[test]
fn savetest() {
    // The ARM9 writes 4 bytes at 0x40 of the save chip and reads them
    // back, with RESULT9(1) address bytes; the chip's type is detected
    // from the first write.
    for (width, save_type) in
        [(1, SaveType::Eeprom512), (2, SaveType::Eeprom64K), (3, SaveType::Flash512K)]
    {
        let mut nds = boot_with("savetest", &Config::default());
        assert!(nds.hw.slot.backup.detecting());
        nds.hw.write9::<4>(0x0230_0004, width);
        for _ in 0..10 {
            nds.run_frame();
            if result9(&mut nds, 0) == DONE_MAGIC {
                break;
            }
        }
        assert_eq!(result9(&mut nds, 0), DONE_MAGIC);
        let backup = &nds.hw.slot.backup;
        assert_eq!(backup.save_type(), Some(save_type), "{width} address bytes");
        assert_eq!(&backup.data()[0x40..0x44], [0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(backup.dirty);
        assert_eq!(result9(&mut nds, 3), 0xEFBE_ADDE, "read back");
    }
    // A save file decides the chip, and the game reads it.
    let mut save = vec![0xFF; 512];
    save[0x40..0x44].copy_from_slice(&[1, 2, 3, 4]);
    let config = Config { save: Some(save), ..Config::default() };
    let mut nds = boot_with("savetest", &config);
    nds.hw.write9::<4>(0x0230_0004, 1);
    nds.run_frame();
    assert_eq!(nds.hw.slot.backup.save_type(), Some(SaveType::Eeprom512));
    assert_eq!(result9(&mut nds, 3), 0xEFBE_ADDE);
}

/// A pixel of `screen` (0 = top) as `0xRRGGBB`.
fn pixel(nds: &Nds, screen: usize, x: usize, y: usize) -> u32 {
    nds.screens()[screen][y * 256 + x] & 0xFF_FFFF
}

#[test]
fn gfxtest() {
    // Engine A (top: POWCNT1 bit 15): a red/green checkerboard of 8×8 tiles
    // on BG0 and a 16×16 blue sprite at (100, 50). Engine B (bottom): a
    // direct-colour bitmap whose red rises every 8 pixels.
    let mut nds = run_to_completion("gfxtest", 10);
    nds.run_frame(); // a whole frame drawn after the set-up finished
    assert_eq!(pixel(&nds, 0, 0, 0), 0x00FF00, "tile (0, 0): colour 2");
    assert_eq!(pixel(&nds, 0, 8, 0), 0xFF0000, "tile (1, 0): colour 1");
    assert_eq!(pixel(&nds, 0, 8, 8), 0x00FF00);
    assert_eq!(pixel(&nds, 0, 100, 50), 0x0000FF, "sprite");
    assert_eq!(pixel(&nds, 0, 115, 65), 0x0000FF, "sprite's last pixel");
    assert_ne!(pixel(&nds, 0, 116, 65), 0x0000FF);
    assert_eq!(pixel(&nds, 1, 0, 10), 0x000000);
    assert_eq!(pixel(&nds, 1, 255, 10), 0xFF0000, "x / 8 = 31: full red");
    assert_eq!(pixel(&nds, 1, 128, 100), 0x860000, "red 16 → 6-bit 33 → 8-bit 0x86");
}

#[test]
fn soundtest() {
    let mut nds = run_to_completion("soundtest", 30);
    assert_eq!(result7(&mut nds, 1), 2, "PCM16 one-shot: busy, then stopped");
    assert_eq!(
        (result7(&mut nds, 2), result7(&mut nds, 3)),
        (4, 4),
        "capture: a duty-3 square wave is half low, half high"
    );
    assert_eq!(result7(&mut nds, 4), 1, "a looping ADPCM channel keeps playing");
    assert_eq!(result7(&mut nds, 5), 0x200, "SOUNDBIAS");
    assert_eq!(result7(&mut nds, 6), 0x807F, "SOUNDCNT");
    // Channel 8 still plays, panned left: the left output swings between
    // the DAC's ends, the right stays at the bias.
    let mut audio = Vec::new();
    nds.take_audio(&mut audio);
    nds.run_frame();
    audio.clear();
    nds.take_audio(&mut audio);
    assert!((540..=560).contains(&(audio.len() / 2)), "one frame is about 549 samples");
    let left: Vec<i16> = audio.iter().step_by(2).copied().collect();
    assert!(left.iter().all(|&s| s == -0x8000 || s == 0x7FC0), "{:?}", &left[..16]);
    assert_eq!(left.iter().filter(|&&s| s < 0).count(), left.len() / 2);
    assert!(audio.iter().skip(1).step_by(2).all(|&s| s == 0));
}

#[test]
fn gfx3d() {
    // A red triangle, a translucent blue band in front of it and a
    // textured quad (green left half, yellow right half) over a grey clear
    // colour, on engine A's BG0 (top screen).
    let mut nds = run_to_completion("gfx3d", 10);
    assert_eq!(result9(&mut nds, 1), 0x000B_0003, "RAM_COUNT: 3 polygons, 11 vertices");
    assert_eq!(
        result9(&mut nds, 2),
        1 << 27 | 1 << 25 | 1 << 16,
        "GXSTAT: busy, one command waiting for VBlank"
    );
    assert_eq!(result9(&mut nds, 3), 0x2000, "POS_RESULT y");
    assert_eq!(result9(&mut nds, 4), 0x0800, "VEC_RESULT x");
    assert_eq!(result9(&mut nds, 5) >> 31, 0, "the GXFIFO DMA finished");
    // Drawn at the VBlank after the swap, shown during the next frame.
    nds.run_frame();
    nds.run_frame();
    assert_eq!(nds.hw.gpu3d.read32(0x600) >> 24 & 0xF, 0b0110, "FIFO empty again");
    assert_eq!(pixel(&nds, 0, 200, 20), 0x86_8686, "clear colour");
    assert_eq!(pixel(&nds, 0, 64, 120), 0xFF_0000, "triangle");
    assert_eq!(pixel(&nds, 0, 64, 50), 0xFF_0000, "near the apex");
    assert_eq!(pixel(&nds, 0, 20, 60), 0x86_8686, "beside the triangle");
    assert_eq!(pixel(&nds, 0, 64, 96), 0x75_0086, "the band over the triangle: 17/32 blue");
    assert_eq!(pixel(&nds, 0, 5, 96), 0x3C_3CC7, "the band over the clear colour");
    assert_eq!(pixel(&nds, 0, 160, 96), 0x00_FF00, "texels 0–3");
    assert_eq!(pixel(&nds, 0, 230, 96), 0xFF_FF00, "texels 4–7");
    assert_eq!(pixel(&nds, 0, 250, 96), 0x86_8686, "right of the quad");
}

/// Stops every `every` instructions, on either CPU.
struct StopEvery {
    every: u64,
    seen: u64,
    stops: [u64; 2],
}

impl Probe for StopEvery {
    fn stop(&mut self, cpu: usize, _: &Arm) -> bool {
        self.seen += 1;
        if self.seen % self.every == 0 {
            self.stops[cpu] += 1;
            return true;
        }
        false
    }
}

#[test]
fn a_probe_stopping_changes_nothing() {
    // The same run, plain and stopped hundreds of thousands of times
    // mid-slice, must end in the same state at the same time.
    let mut plain = boot("systest");
    let mut probed = boot("systest");
    let mut probe = StopEvery { every: 7, seen: 0, stops: [0; 2] };
    for _ in 0..4 {
        plain.run_frame();
        let frame = probed.frames();
        while probed.frames() == frame {
            probed.run_slice_probed(&mut probe);
        }
    }
    assert!(probe.stops[0] > 100 && probe.stops[1] > 1000, "{:?}", probe.stops);
    assert_eq!(plain.now(), probed.now());
    for (a, b) in [(&plain.arm9, &probed.arm9), (&plain.arm7, &probed.arm7)] {
        assert_eq!(a.pc(), b.pc());
        assert_eq!(a.cpsr(), b.cpsr());
        assert_eq!(a.cycles(), b.cycles());
        assert_eq!(
            (0..16).map(|i| a.reg(i)).collect::<Vec<_>>(),
            (0..16).map(|i| b.reg(i)).collect::<Vec<_>>()
        );
    }
    assert!(plain.hw.main_ram == probed.hw.main_ram);
}

#[test]
fn debugout() {
    // Both CPUs print through the emulator debug ports: characters, plain
    // strings, a line with %param% fields, and the ARM7 through its own
    // view of 0x04FFFA00. The ARM9 also reads the ID and the clocks.
    let mut nds = run_to_completion("debugout", 10);
    for _ in 0..2 {
        nds.run_frame(); // the ARM7 runs after the ARM9 in each slice
    }
    assert_eq!(result7(&mut nds, 0), DONE_MAGIC);
    assert_eq!(result9(&mut nds, 1), 1, "the ID starts with no$");
    let clocks = result9(&mut nds, 2);
    assert!((100..100_000).contains(&clocks), "clocks across a loop: {clocks}");

    let mut lines = Vec::new();
    nds.take_debug_output(&mut lines);
    let printed = |cpu| -> Vec<&str> {
        lines.iter().filter(|l| l.cpu == cpu).map(|l| l.text.as_str()).collect()
    };
    let arm9 = printed(nds_system::ARM9);
    assert_eq!(arm9[..2], ["chars from the ARM9", "a string, then its end"]);
    // %r0% is the 0x2A set just before the store; %pc% the store itself.
    let pc = arm9[2].strip_prefix("r0=0000002A at ").expect(arm9[2]);
    let pc = u32::from_str_radix(pc, 16).unwrap();
    let store = nds.hw.read9::<4>(pc);
    assert_eq!(store & 0x0E10_0000, 0x0400_0000, "an STR at {pc:#010X}: {store:#010X}");
    assert_eq!(arm9.len(), 3, "%zeroclks% prints nothing and ends no line");
    assert_eq!(printed(nds_system::ARM7), ["hello from the ARM7"]);
    assert_eq!(nds.hw.debug_output.unfinished(nds_system::ARM9), "");
}
