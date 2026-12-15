//! Save states: a console loaded from a state runs on exactly as the saved
//! one did, with the test ROMs from `tests/roms/` (our own, built from
//! `tools/testroms/src`).

use std::path::Path;

use nds_arm::Arm;
use nds_cart::Rom;
use nds_system::{ARM7, Config, Nds, Probe, STATE_MAGIC, lcd::LINE_CYCLES};

/// Frames run after the save, and again after each load (few: the tests
/// run unoptimised).
const FRAMES: u32 = 6;

fn rom(name: &str) -> Rom {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/roms/{name}.nds"));
    Rom::new(std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

fn boot(rom: &Rom) -> Nds {
    let mut nds = Nds::with_config(&Config::default());
    nds.direct_boot(rom);
    nds
}

/// 64-bit FNV-1a.
fn hash(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// What the console shows, plays and holds: both screens, the sound made,
/// every RAM, VRAM, both CPUs' registers and the clock.
fn fingerprint(nds: &mut Nds) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325;
    for screen in nds.screens() {
        h = screen.iter().fold(h, |h, pixel| hash(h, &pixel.to_le_bytes()));
    }
    let mut audio = Vec::new();
    nds.take_audio(&mut audio);
    h = audio.iter().fold(h, |h, sample| hash(h, &sample.to_le_bytes()));
    let hw = &nds.hw;
    for memory in [&hw.main_ram, &hw.shared_wram, &hw.arm7_wram, &hw.itcm, &hw.dtcm] {
        h = hash(h, memory);
    }
    h = hash(h, hw.vram.data());
    h = hash(h, &hw.palette);
    h = hash(h, &hw.oam);
    h = hash(h, hw.slot.backup.data());
    for arm in [&nds.arm9, &nds.arm7] {
        for r in 0..16 {
            h = hash(h, &arm.reg(r).to_le_bytes());
        }
        h = hash(h, &arm.cpsr().0.to_le_bytes());
    }
    hash(h, &nds.now().to_le_bytes())
}

fn run(nds: &mut Nds, frames: u32) -> u64 {
    for _ in 0..frames {
        nds.run_frame();
    }
    fingerprint(nds)
}

/// Runs `name` to the middle of a frame (part way through a line), saves,
/// runs on; then loads into the same console and into a freshly booted
/// one, and both must run on identically.
fn loads_run_on_as_saved(name: &str) {
    let rom = rom(name);
    let mut nds = boot(&rom);
    run(&mut nds, 2);
    nds.run_until(nds.now() + 100 * LINE_CYCLES + 1234);
    let mut discard = Vec::new();
    nds.take_audio(&mut discard);

    let state = nds.save_state();
    assert!(state.starts_with(STATE_MAGIC));
    let expected = run(&mut nds, FRAMES);

    nds.load_state(&state).unwrap();
    assert_eq!(nds.save_state(), state, "{name}: a loaded state saves the same");
    assert_eq!(run(&mut nds, FRAMES), expected, "{name}: loaded into the same console");

    let mut fresh = boot(&rom);
    fresh.load_state(&state).unwrap();
    assert_eq!(run(&mut fresh, FRAMES), expected, "{name}: loaded into a new console");
}

// Between them the ROMs draw 2D and 3D, play and capture sound, talk over
// IPC and SPI, use timers, DMA, the maths unit, the save chip and the
// debug ports.
macro_rules! roms {
    ($($name:ident),*) => {$(
        #[test]
        fn $name() {
            loads_run_on_as_saved(stringify!($name));
        }
    )*};
}

roms!(systest, gfxtest, gfx3d, soundtest, savetest, spitest, debugout);

/// Stops the ARM7 once at its next instruction, part way through a slice.
struct StopOnce(bool);

impl Probe for StopOnce {
    fn stop(&mut self, cpu: usize, _: &Arm) -> bool {
        cpu == ARM7 && !std::mem::replace(&mut self.0, true)
    }
}

#[test]
fn a_slice_stopped_by_a_debugger_is_saved_unfinished() {
    let rom = rom("systest");
    let mut nds = boot(&rom);
    run(&mut nds, 2);
    assert_eq!(nds.run_slice_probed(&mut StopOnce(false)), Some(ARM7));
    let state = nds.save_state();
    let expected = run(&mut nds, 5);

    let mut fresh = boot(&rom);
    fresh.load_state(&state).unwrap();
    assert_eq!(run(&mut fresh, 5), expected);
}

#[test]
fn states_that_do_not_fit_are_refused_and_change_nothing() {
    let mut nds = boot(&rom("systest"));
    run(&mut nds, 2);
    let state = nds.save_state();

    let mut other = boot(&rom("gfxtest"));
    run(&mut other, 2);
    let other_before = other.save_state();
    let error = other.load_state(&state).unwrap_err();
    assert!(error.to_string().contains("another game"), "{error}");
    assert_eq!(other.save_state(), other_before);

    let firmware = Config { firmware: Some(vec![0xFF; 0x4_0000]), ..Config::default() };
    let mut other_firmware = Nds::with_config(&firmware);
    other_firmware.direct_boot(&rom("systest"));
    let error = other_firmware.load_state(&state).unwrap_err();
    assert!(error.to_string().contains("firmware"), "{error}");

    assert!(nds.load_state(b"not a state").unwrap_err().to_string().contains("not a DS"));
    let mut newer = state.clone();
    newer[STATE_MAGIC.len()] += 1;
    assert!(nds.load_state(&newer).unwrap_err().to_string().contains("version"));
    // Cut short in its last part: found only after the earlier parts loaded.
    let error = nds.load_state(&state[..state.len() - 3]).unwrap_err();
    assert!(error.to_string().contains("debug-output"), "{error}");
    assert_eq!(nds.save_state(), state, "a refused state changes nothing");
}
