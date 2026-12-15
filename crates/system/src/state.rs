//! Save states: the whole console between instructions.
//!
//! [`Nds::save_state`] encodes both CPUs (registers of every mode, CP15,
//! halts), every memory (main RAM, shared and ARM7 WRAM, the TCMs,
//! palettes, OAM, VRAM and its bank control, Wifi RAM), every device
//! (interrupt controllers, the scheduler's pending events and each CPU's
//! own time, timers, DMA, IPC FIFOs, maths, LCD timing, keypad, power
//! control, the 2D engines with their pictures, the 3D engine's geometry
//! FIFO, matrix stacks, polygon RAM and picture, the sound channels and
//! capture units, the wireless registers, the cartridge's transfer in
//! progress and its save chip, the SPI bus with the power manager,
//! firmware chip and touch screen, the real-time clock) and the HLE
//! BIOS's state. [`Nds::load_state`] puts it back, and the console then
//! runs on exactly as the saved one would have.
//!
//! Not in a state: the game's ROM image, the firmware image and the BIOS
//! images. Their [fingerprints](nds_state::fingerprint) are, and a state
//! saved with another game, firmware or BIOS is refused. Nor are tables
//! derived from registers (rebuilt on load), scratch line buffers, sound
//! not yet taken by the host (dropped on load) and lines printed to the
//! debug ports not yet taken.
//!
//! The format is a header (magic, version) followed by one named section
//! per part, so a state from another build fails with the name of the
//! part that no longer matches.

use nds_state::{Error, Reader, State, Writer, fingerprint};

use crate::Nds;

/// Identifies a save state.
pub const MAGIC: &[u8; 8] = b"NDSSTATE";
/// Format version, raised whenever a part's state changes shape.
pub const VERSION: u32 = 1;

/// Why a save state cannot be loaded; the console is left as it was.
pub type StateError = Error;

/// What the console holds that a state does not, by fingerprint: the game
/// (and its size), the firmware, the ARM9 and ARM7 BIOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Images {
    rom: (u64, u64),
    firmware: u64,
    bios: (u64, u64),
}

nds_state::fields!(Images { rom, firmware, bios });

impl Images {
    fn of(nds: &Nds) -> Self {
        let hw = &nds.hw;
        Self {
            rom: (hw.slot.rom_fingerprint(), hw.slot.rom().len() as u64),
            firmware: fingerprint(hw.spi.firmware.data()),
            bios: (fingerprint(&hw.bios9), fingerprint(&hw.bios7)),
        }
    }

    /// Why a state saved with `saved` does not fit a console with these.
    fn mismatch(&self, saved: &Self) -> Option<&'static str> {
        if saved.rom != self.rom {
            Some("the state was saved with another game")
        } else if saved.firmware != self.firmware {
            Some("the state was saved with another firmware image")
        } else if saved.bios != self.bios {
            Some("the state was saved with another BIOS")
        } else {
            None
        }
    }
}

impl Nds {
    /// Encodes the whole console (see the [module](self) docs for what a
    /// state holds). Call it between slices; a slice a debugger's probe
    /// stopped is saved unfinished and finished after a load.
    ///
    /// The sound due by now is made first (as taking the sound does), so
    /// the same moment always gives the same bytes.
    #[must_use]
    pub fn save_state(&mut self) -> Vec<u8> {
        let now = self.hw.scheduler.now();
        self.hw.sync_sound(now);
        let mut w = Writer::new();
        w.bytes(MAGIC);
        VERSION.save(&mut w);
        w.section("images", |w| Images::of(self).save(w));
        w.section("cpus", |w| {
            self.time.save(w);
            self.hle.save(w);
            self.slice_end.save(w);
        });
        w.section("arm9", |w| self.arm9.save(w));
        w.section("arm7", |w| self.arm7.save(w));
        self.hw.save_state(&mut w);
        w.into_bytes()
    }

    /// Replaces the console with a state from [`Nds::save_state`]. On
    /// error nothing changes.
    ///
    /// # Errors
    ///
    /// Not a DS save state, another version, saved with another game,
    /// firmware or BIOS, or corrupt.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        let body = state_body(bytes)?;
        // The images first: nothing loads into a console with others.
        let mut saved = Images::default();
        Reader::new(body).section("images", |r| saved.load(r))?;
        if let Some(why) = Images::of(self).mismatch(&saved) {
            return Err(Error::invalid(why));
        }
        // Anything else wrong shows part way: what was there is put back.
        let backup = self.save_state();
        if let Err(error) = self.load_body(body) {
            state_body(&backup)
                .and_then(|backup| self.load_body(backup))
                .expect("a state just saved loads");
            return Err(error);
        }
        Ok(())
    }

    fn load_body(&mut self, body: &[u8]) -> Result<(), StateError> {
        let mut r = Reader::new(body);
        r.section("images", |r| Images::default().load(r))?;
        r.section("cpus", |r| {
            self.time.load(r)?;
            self.hle.load(r)?;
            self.slice_end.load(r)
        })?;
        r.section("arm9", |r| self.arm9.load(r))?;
        r.section("arm7", |r| self.arm7.load(r))?;
        self.hw.load_state(&mut r)?;
        if r.remaining() != 0 {
            return Err(Error::invalid("data past the last part"));
        }
        self.hw.map_tcm(self.arm9.cp15());
        Ok(())
    }
}

/// What follows the header of a state, if it is one this build reads.
fn state_body(bytes: &[u8]) -> Result<&[u8], StateError> {
    let mut r = Reader::new(bytes);
    if r.bytes(MAGIC.len()).ok() != Some(MAGIC.as_slice()) {
        return Err(Error::invalid("not a DS save state"));
    }
    let mut version = 0u32;
    version.load(&mut r)?;
    if version != VERSION {
        return Err(Error::invalid(format!(
            "a version {version} state; this emulator reads version {VERSION}"
        )));
    }
    let header = MAGIC.len() + 4;
    Ok(&bytes[header..])
}
