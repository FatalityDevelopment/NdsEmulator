//! Running the emulator under the debug server: the loop a frontend calls
//! instead of [`Nds::run_frame`](nds_system::Nds::run_frame) when
//! `--debug-server` is given.

use std::{
    io,
    net::SocketAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use nds_system::lcd::FRAME_CYCLES;

use crate::{Machine, Server};

/// Slices per frame while a client is active: its requests wait at most
/// this fraction of a frame of emulated time to be served.
const SLICES_PER_FRAME: u64 = 256;
/// A client counts as active this long after its last request. Without an
/// active client a frame runs in one go (as without a server), so a
/// listening server costs nothing; the first request after a quiet spell
/// waits for the frame to end.
const ACTIVE_WINDOW: Duration = Duration::from_millis(250);
/// How long a paused emulator waits for a request before checking whether
/// it should stop.
const PAUSED_WAIT: Duration = Duration::from_millis(20);

/// A debug server and the console it drives.
pub struct Session {
    /// The server.
    pub server: Server,
    /// The console, its debugger and game.
    pub machine: Machine,
}

impl Session {
    /// Starts a server on `addr` over a console without a game.
    pub fn start(addr: SocketAddr) -> io::Result<Self> {
        Ok(Self { server: Server::start(addr)?, machine: Machine::new() })
    }

    /// Runs one frame, serving requests between slices: the whole frame
    /// while no client is active, a 256th of it while one is. While paused
    /// it waits for requests instead, until resumed or `stop` is set.
    /// Returns whether a frame was completed (false when stopped).
    pub fn run_frame(&mut self, stop: &AtomicBool) -> bool {
        let machine = &mut self.machine;
        let (buttons, pen) = machine.input.effective();
        machine.nds.set_buttons(buttons);
        machine.nds.set_touch(pen);
        let frame = machine.nds.frames();
        loop {
            self.server.serve(&mut self.machine);
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let machine = &mut self.machine;
            if machine.debugger.paused().is_some() {
                self.server.serve_waiting(machine, PAUSED_WAIT);
                continue;
            }
            if machine.nds.frames() != frame {
                break;
            }
            let slice = if self.server.active(ACTIVE_WINDOW) {
                FRAME_CYCLES / SLICES_PER_FRAME
            } else {
                FRAME_CYCLES
            };
            machine.debugger.run(&mut machine.nds, slice);
        }
        self.machine.input.frame_done();
        // The cheats run at the end of each frame, as the Action Replay's handler does at VBlank.
        let machine = &mut self.machine;
        if machine.game.is_some() {
            machine.cheats.run(&mut machine.nds);
        }
        if let Err(error) = self.machine.autosave() {
            eprintln!("saving the game: {error}");
        }
        self.server.publish(&mut self.machine);
        true
    }
}
