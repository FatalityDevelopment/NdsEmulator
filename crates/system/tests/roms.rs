//! Runs the test ROMs built from `tools/testroms/src` (our own C sources;
//! rebuild them with `tools/testroms/build.sh`). Each ROM writes its results
//! to `RESULT9(n)` = `0x0230_0000 + 4n` and `RESULT7(n)` = `0x0230_0100 + 4n`
//! and finally `DONE_MAGIC` to `RESULT9(0)`.

use std::path::Path;

use nds_cart::Rom;
use nds_system::Nds;

const DONE_MAGIC: u32 = 0x600D_F00D;

/// Boots `tests/roms/<name>.nds` and runs it until RESULT9(0) is
/// `DONE_MAGIC` (at most `frames` frames).
fn run_to_completion(name: &str, frames: u32) -> Nds {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/roms/{name}.nds"));
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let rom = Rom::new(data).unwrap();
    let mut nds = Nds::new();
    nds.direct_boot(&rom);
    for _ in 0..frames {
        nds.run_frame();
        if result9(&mut nds, 0) == DONE_MAGIC {
            return nds;
        }
    }
    panic!("{name} did not finish in {frames} frames (ARM9 at {:#010X})", nds.arm9.pc());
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
