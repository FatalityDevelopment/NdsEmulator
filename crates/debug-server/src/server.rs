//! The server: its runtime thread, and the emulation thread's side of the
//! job queue and the push channels.

use std::{
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use nds_debug::emulated_ns;
use tokio::sync::oneshot;
use tonic::transport::server::TcpIncoming;

use crate::{
    cdp::{self, Cdp},
    host::{Frames, Host, Job, Shared},
    proto::event,
};

/// Largest request or reply message (a whole main RAM read fits).
pub const MAX_MESSAGE_BYTES: usize = 64 << 20;
/// How long open streams may hold up stopping the server.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// A running debug server.
pub struct Server {
    jobs: Receiver<Job>,
    pending: Arc<AtomicUsize>,
    shared: Arc<Shared>,
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    /// When the last request was served.
    last_request: Option<Instant>,
    /// The last frame sent to `Frames` streams.
    published_frame: Option<u64>,
    /// Also write what the game prints to stdout. A debugger that launched
    /// the emulator reads its output from the start, before it subscribes
    /// to events (Code Designer Studio shows a line it gets both ways once).
    pub echo_console: bool,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("addr", &self.addr).finish_non_exhaustive()
    }
}

impl Server {
    /// Starts serving on `addr` (port 0 picks a free port; see
    /// [`Server::local_addr`]). Fails if the address cannot be bound.
    pub fn start(addr: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let (jobs_in, jobs) = channel();
        let pending = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(Shared::new());
        let service = Cdp {
            host: Host { jobs: jobs_in, pending: Arc::clone(&pending) },
            shared: Arc::clone(&shared),
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (shutdown, stop) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new().name("debug-server".into()).spawn(move || {
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        eprintln!("debug server: {error}");
                        return;
                    }
                };
                let incoming = TcpIncoming::from(listener).with_nodelay(Some(true));
                let (finish, finished) = oneshot::channel::<()>();
                let router = tonic::transport::Server::builder().add_routes(service.routes());
                let served = tokio::spawn(router.serve_with_incoming_shutdown(incoming, async {
                    let _ = finished.await;
                }));
                let _ = stop.await;
                let _ = finish.send(());
                // Open streams (events, frames) would keep a graceful
                // shutdown waiting; they are cut after a short grace.
                if let Ok(Ok(Err(error))) = tokio::time::timeout(SHUTDOWN_GRACE, served).await {
                    eprintln!("debug server: {error}");
                }
            });
            runtime.shutdown_background();
        })?;
        Ok(Self {
            jobs,
            pending,
            shared,
            addr,
            shutdown: Some(shutdown),
            thread: Some(thread),
            last_request: None,
            published_frame: None,
            echo_console: false,
        })
    }

    /// Where the server listens.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether a request is waiting to be served.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::Relaxed) != 0
    }

    /// Whether a request was served within `window`, or one is waiting: a
    /// client is active and more requests are likely.
    #[must_use]
    pub fn active(&self, window: Duration) -> bool {
        self.pending() || self.last_request.is_some_and(|at| at.elapsed() < window)
    }

    /// Runs every waiting request, then publishes what changed (debugger
    /// events, a new frame).
    pub fn serve(&mut self, machine: &mut crate::Machine) {
        while let Ok(job) = self.jobs.try_recv() {
            self.run(job, machine);
        }
        self.publish(machine);
    }

    /// Like [`Server::serve`], first waiting up to `timeout` for a request
    /// (while paused, so a paused emulator answers at once without
    /// spinning).
    pub fn serve_waiting(&mut self, machine: &mut crate::Machine, timeout: Duration) {
        match self.jobs.recv_timeout(timeout) {
            Ok(job) => self.run(job, machine),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
        self.serve(machine);
    }

    fn run(&mut self, job: Job, machine: &mut crate::Machine) {
        self.pending.fetch_sub(1, Ordering::Relaxed);
        job(machine);
        self.last_request = Some(Instant::now());
    }

    /// Sends the debugger's events to `Events` subscribers and, when a new
    /// frame is complete and `Frames` streams are open, the frame.
    pub fn publish(&mut self, machine: &mut crate::Machine) {
        for event in machine.debugger.take_events() {
            // No subscriber is not an error.
            let _ = self.shared.events.send(cdp::event_kind(&event));
        }
        // What the game printed through the emulator debug ports, as
        // console output from its CPU.
        let mut lines = Vec::new();
        machine.nds.take_debug_output(&mut lines);
        for line in lines {
            let source = if line.cpu == nds_system::ARM9 { "arm9" } else { "arm7" };
            let text = format!("{}\n", line.text);
            if self.echo_console {
                // Best effort: a closed stdout must not stop emulation.
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
            }
            self.console(source, &text);
        }
        let frame = machine.nds.frames();
        self.shared.frame.store(frame, Ordering::Relaxed);
        // The sound is taken every frame, so a stream opened later starts
        // with fresh samples.
        let mut samples = Vec::new();
        machine.nds.take_audio(&mut samples);
        if self.shared.audio.receiver_count() > 0 && !samples.is_empty() {
            let _ = self.shared.audio.send(Arc::new(crate::host::Audio { frame, samples }));
        }
        if self.published_frame == Some(frame)
            || self.shared.frame_subscribers.load(Ordering::Relaxed) == 0
        {
            return;
        }
        self.published_frame = Some(frame);
        let [top, bottom] = machine.nds.screens();
        let frames = Frames {
            frame,
            emulated_ns: emulated_ns(&machine.nds),
            screens: [top.to_vec(), bottom.to_vec()],
        };
        self.shared.frames.send_replace(Some(Arc::new(frames)));
    }

    /// Tells clients that `Describe` changed (a game was loaded by the
    /// frontend).
    pub fn description_changed(&self) {
        self.shared.description_changed();
    }

    /// Sends text to `Events` subscribers as console output.
    pub fn console(&self, source: &str, text: &str) {
        let _ = self.shared.events.send(event::Kind::Console(crate::proto::ConsoleOutput {
            source: source.into(),
            text: text.into(),
            level: crate::proto::ConsoleLevel::Info.into(),
        }));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
