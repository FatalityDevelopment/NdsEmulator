//! What the emulation thread owns, and handing requests to it.
//!
//! The gRPC handlers run on the server's runtime; the [`Machine`] lives on
//! the emulation thread. A handler wraps its work in a [`Job`], queues it
//! and awaits the result, which the emulation thread produces the next
//! time it calls [`crate::Server::serve`].

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::Sender,
    },
    thread::JoinHandle,
};

use nds_cart::Rom;
use nds_debug::{
    Debugger,
    search::{Search, Snapshots},
};
use nds_system::{Config, Nds};
use tokio::sync::{broadcast, oneshot, watch};
use tonic::Status;

use crate::proto::event;

/// A changed save is written once the game has left it alone this long
/// (a second): a game saves in many small writes, and a file written in
/// the middle of them holds half a save.
const SAVE_QUIET_FRAMES: u32 = 60;
/// A save the game keeps changing is written this often all the same (ten
/// seconds).
const SAVE_LONGEST_FRAMES: u32 = 600;

/// A game the console runs.
pub struct Game {
    /// Its image.
    pub rom: Rom,
    /// Where it was loaded from.
    pub path: PathBuf,
}

/// The console under the debugger, owned by the emulation thread.
pub struct Machine {
    /// The console.
    pub nds: Nds,
    /// What each boot makes the console with (firmware, clock, save).
    pub config: Config,
    /// Whether games keep their saves in `.sav` files beside them.
    pub save_files: bool,
    /// Where the save chip is written.
    pub save_path: Option<PathBuf>,
    /// The debugger clients control.
    pub debugger: Debugger,
    /// The running game, if any.
    pub game: Option<Game>,
    /// Buttons clients hold.
    pub(crate) input: HeldInput,
    /// The value search clients share, if one was started.
    pub(crate) search: Option<Search>,
    /// Copies of memory clients took.
    pub(crate) snapshots: Snapshots,
    /// The cheats clients added, run each frame.
    pub(crate) cheats: nds_debug::cheats::Cheats,
    /// The save chip's change count when last looked at.
    save_seen: u64,
    /// Frames since the save last changed, and since it was last written.
    save_quiet: u32,
    save_unwritten: u32,
    /// The save being written off the emulation thread.
    save_writing: Option<JoinHandle<io::Result<()>>>,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine {
    /// A console without a game, not paused.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nds: Nds::new(),
            config: Config::default(),
            save_files: false,
            save_path: None,
            debugger: Debugger::new(),
            game: None,
            input: HeldInput::default(),
            search: None,
            snapshots: Snapshots::default(),
            cheats: nds_debug::cheats::Cheats::default(),
            save_seen: 0,
            save_quiet: 0,
            save_unwritten: 0,
            save_writing: None,
        }
    }

    /// Direct-boots `rom` (loaded from `path`) on a fresh console.
    /// Breakpoints stay. With [`Machine::save_files`], the game's save is
    /// `path` with the extension `.sav`, read if it exists.
    pub fn boot(&mut self, rom: Rom, path: PathBuf) {
        if self.save_files {
            let save_path = path.with_extension("sav");
            self.config.save = std::fs::read(&save_path).ok();
            self.save_path = Some(save_path);
        }
        self.start(rom, path);
    }

    fn start(&mut self, rom: Rom, path: PathBuf) {
        self.nds = Nds::with_config(&self.config);
        self.nds.direct_boot(&rom);
        self.game = Some(Game { rom, path });
        self.debugger.console_reset(&self.nds);
    }

    /// Writes the save chip to [`Machine::save_path`] if it changed since
    /// it was last written, now. Returns whether it wrote.
    pub fn flush_save(&mut self) -> io::Result<bool> {
        self.finish_save_write()?;
        let backup = &mut self.nds.hw.slot.backup;
        let Some(path) = &self.save_path else { return Ok(false) };
        if !backup.dirty {
            return Ok(false);
        }
        write_whole(path, backup.data())?;
        backup.dirty = false;
        self.save_unwritten = 0;
        Ok(true)
    }

    /// Called once a frame: writes a changed save once the game has
    /// stopped changing it for a second (or every ten seconds while it
    /// keeps on), on a thread of its own so the game does not wait for the
    /// disk. Returns whether it started a write.
    pub fn autosave(&mut self) -> io::Result<bool> {
        let backup = &self.nds.hw.slot.backup;
        let Some(path) = self.save_path.clone().filter(|_| backup.dirty) else {
            self.save_unwritten = 0;
            return Ok(false);
        };
        self.save_unwritten += 1;
        if backup.changes == self.save_seen {
            self.save_quiet += 1;
        } else {
            self.save_seen = backup.changes;
            self.save_quiet = 0;
        }
        if self.save_quiet < SAVE_QUIET_FRAMES && self.save_unwritten < SAVE_LONGEST_FRAMES {
            return Ok(false);
        }
        let data = backup.data().to_vec();
        self.finish_save_write()?;
        self.nds.hw.slot.backup.dirty = false;
        self.save_unwritten = 0;
        self.save_writing = Some(std::thread::spawn(move || write_whole(&path, &data)));
        Ok(true)
    }

    /// Waits for the save being written, if any.
    fn finish_save_write(&mut self) -> io::Result<()> {
        match self.save_writing.take() {
            Some(writing) => {
                writing.join().unwrap_or_else(|_| Err(io::Error::other("the save writer failed")))
            }
            None => Ok(()),
        }
    }

    /// Reads and boots the game at `path`.
    pub fn load(&mut self, path: PathBuf) -> Result<(), String> {
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let rom = Rom::new(data).map_err(|e| format!("{}: {e}", path.display()))?;
        self.boot(rom, path);
        Ok(())
    }

    /// Powers the console off and on again: the game restarts.
    /// The save chip is the cartridge's: it keeps its contents.
    pub fn reset(&mut self) {
        match self.game.take() {
            Some(game) => {
                let backup = std::mem::take(&mut self.nds.hw.slot.backup);
                self.start(game.rom, game.path);
                self.nds.hw.slot.backup = backup;
            }
            None => self.unload(),
        }
    }

    /// The whole console as a save state ([`Nds::save_state`]).
    #[must_use]
    pub fn save_state(&mut self) -> Vec<u8> {
        self.nds.save_state()
    }

    /// Replaces the console with a save state ([`Nds::load_state`]),
    /// between instructions. A paused console stays paused, at the loaded
    /// moment; breakpoints, cheats and snapshots stay. A save chip the
    /// state changes is written to the game's save file as any change is.
    ///
    /// # Errors
    ///
    /// The state is not one of this game, firmware and emulator version,
    /// or is corrupt; the console is then left as it was.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), nds_system::StateError> {
        self.nds.load_state(data)?;
        self.debugger.console_reset(&self.nds);
        Ok(())
    }

    /// Removes the game: a console with no cartridge.
    pub fn unload(&mut self) {
        self.nds = Nds::with_config(&self.config);
        self.game = None;
        self.debugger.console_reset(&self.nds);
    }
}

/// Buttons and the pen held by clients (`Input.Set`).
///
/// A press always lasts through one whole frame, however soon it is
/// released: a client's press and release can both arrive before the game
/// next reads the keys (a quick tap, a click on a virtual button), and a
/// game reading once a frame would miss it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HeldInput {
    /// Pressed buttons ([`nds_system::keys`]).
    pub(crate) buttons: u32,
    /// Where the pen touches the bottom screen.
    pub(crate) pen: Option<(u8, u8)>,
    /// Frames left to hold them (0: until changed).
    pub(crate) frames: u32,
    /// Buttons pressed and the pen's last touch during this frame, then
    /// during the last one: both still count.
    tapped: (u32, Option<(u8, u8)>),
    tapped_before: (u32, Option<(u8, u8)>),
}

impl HeldInput {
    /// A client's new state.
    pub(crate) fn set(&mut self, buttons: u32, pen: Option<(u8, u8)>, frames: u32) {
        self.tapped.0 |= buttons & !self.buttons;
        if pen.is_some() {
            self.tapped.1 = pen;
        }
        self.buttons = buttons;
        self.pen = pen;
        self.frames = frames;
    }

    /// The buttons and pen the console sees now.
    pub(crate) fn effective(&self) -> (u32, Option<(u8, u8)>) {
        let buttons = self.buttons | self.tapped.0 | self.tapped_before.0;
        (buttons, self.pen.or(self.tapped.1).or(self.tapped_before.1))
    }

    /// A frame ended: counts down a timed hold, and taps age.
    pub(crate) fn frame_done(&mut self) {
        self.tapped_before = std::mem::take(&mut self.tapped);
        if self.frames > 0 {
            self.frames -= 1;
            if self.frames == 0 {
                self.buttons = 0;
                self.pen = None;
            }
        }
    }
}

/// Work for the emulation thread.
pub(crate) type Job = Box<dyn FnOnce(&mut Machine) + Send>;

/// Both screens of one frame, as RGBA8.
pub(crate) struct Frames {
    pub(crate) frame: u64,
    pub(crate) emulated_ns: u64,
    /// Top, then bottom: 256×192 `0xFFRRGGBB`.
    pub(crate) screens: [Vec<u32>; 2],
}

/// One frame's sound: interleaved left/right 16-bit samples.
pub(crate) struct Audio {
    pub(crate) frame: u64,
    pub(crate) samples: Vec<i16>,
}

/// State shared by the handlers and the emulation thread.
pub(crate) struct Shared {
    pub(crate) events: broadcast::Sender<event::Kind>,
    pub(crate) frames: watch::Sender<Option<Arc<Frames>>>,
    /// Open `Frames` streams; frames are only captured while there are some.
    pub(crate) frame_subscribers: AtomicUsize,
    /// Each frame's sound, while an `Audio` stream is open.
    pub(crate) audio: broadcast::Sender<Arc<Audio>>,
    /// Frames completed, as of the last time the emulation thread said.
    pub(crate) frame: AtomicU64,
    /// Increases whenever `Describe` would answer differently.
    pub(crate) revision: AtomicU64,
    /// Save states kept in numbered slots.
    pub(crate) states: crate::cdp::states::Slots,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            events: broadcast::channel(4096).0,
            frames: watch::channel(None).0,
            frame_subscribers: AtomicUsize::new(0),
            audio: broadcast::channel(64).0,
            frame: AtomicU64::new(0),
            revision: AtomicU64::new(1),
            states: crate::cdp::states::Slots::default(),
        }
    }

    pub(crate) fn frame(&self) -> u64 {
        self.frame.load(Ordering::Relaxed)
    }

    /// Tells subscribers the description changed.
    pub(crate) fn description_changed(&self) {
        let revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self
            .events
            .send(event::Kind::DescriptionChanged(crate::proto::DescriptionChanged { revision }));
    }
}

/// The handlers' side of the job queue.
#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) jobs: Sender<Job>,
    /// Jobs queued and not yet taken, so the emulation thread can shorten
    /// its slices while someone waits.
    pub(crate) pending: Arc<AtomicUsize>,
}

impl Host {
    /// Runs `work` on the emulation thread and returns its result.
    pub(crate) async fn call<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Machine) -> R + Send + 'static,
    ) -> Result<R, Status> {
        let (reply, result) = oneshot::channel();
        self.pending.fetch_add(1, Ordering::Relaxed);
        let job: Job = Box::new(move |machine| {
            // The client may have gone; its answer is then not needed.
            let _ = reply.send(work(machine));
        });
        if self.jobs.send(job).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return Err(stopped());
        }
        result.await.map_err(|_| stopped())
    }
}

fn stopped() -> Status {
    Status::unavailable("the emulator has stopped")
}

/// Writes `data` to `path` whole: to a new file, then renamed over the old
/// one, so a process stopped in the middle leaves the last save as it was.
fn write_whole(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    std::fs::write(&temp, data)?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::HeldInput;

    #[test]
    fn timed_holds_release() {
        let mut held = HeldInput::default();
        held.set(1, None, 2);
        held.frame_done();
        assert_eq!(held.buttons, 1);
        held.frame_done();
        assert_eq!(held.buttons, 0);
        let mut forever = HeldInput::default();
        forever.set(1, None, 0);
        forever.frame_done();
        assert_eq!(forever.buttons, 1);
    }

    #[test]
    fn a_quick_tap_lasts_a_whole_frame() {
        let mut held = HeldInput::default();
        // Pressed and released between two key reads.
        held.set(1, Some((10, 20)), 0);
        held.set(0, None, 0);
        assert_eq!(held.effective(), (1, Some((10, 20))), "for the rest of this frame");
        held.frame_done();
        assert_eq!(held.effective(), (1, Some((10, 20))), "and the whole of the next");
        held.frame_done();
        assert_eq!(held.effective(), (0, None));
        // A held button is not a tap again.
        held.set(2, None, 0);
        held.frame_done();
        held.frame_done();
        held.set(2, None, 0);
        held.set(0, None, 0);
        assert_eq!(held.effective(), (0, None));
    }

    #[test]
    fn saves_are_written_once_the_game_stops_writing() {
        use super::{Machine, SAVE_LONGEST_FRAMES, SAVE_QUIET_FRAMES};

        let dir = std::env::temp_dir().join(format!("nds-autosave-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("game.sav");
        let mut machine = Machine::new();
        machine.nds.hw.slot.backup = nds_system::backup::Backup::with_data(vec![0; 512], None);
        machine.save_path = Some(path.clone());
        let write = |machine: &mut Machine, byte: u8| {
            let backup = &mut machine.nds.hw.slot.backup;
            backup.data_mut()[0] = byte;
            backup.dirty = true;
            backup.changes += 1;
        };

        // Written a second after the last change, not before.
        for frame in 0..30 {
            write(&mut machine, frame);
            assert!(!machine.autosave().unwrap());
        }
        for _ in 0..SAVE_QUIET_FRAMES - 1 {
            assert!(!machine.autosave().unwrap());
        }
        assert!(machine.autosave().unwrap());
        assert!(!machine.autosave().unwrap(), "nothing new to write");
        machine.flush_save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap()[0], 29);

        // A save that never settles is still written now and then.
        let started = (0..SAVE_LONGEST_FRAMES)
            .filter(|&frame| {
                write(&mut machine, frame as u8);
                machine.autosave().unwrap()
            })
            .count();
        assert_eq!(started, 1);
        machine.flush_save().unwrap();
        assert!(!path.with_extension("sav.tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
