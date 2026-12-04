//! Running under the debug server (`nds run --debug-server`) and the MCP
//! tools (`nds mcp`), or stand-ins refusing them when the `debug-server`
//! feature is off. The rest of the
//! frontend uses only this module, so the feature is checked in one place.

use std::net::SocketAddr;

use crate::args::Attach;

use nds_cart::Rom;
use nds_system::{Config, Nds};

/// Serves the debug server on `addr` while running `rom` in real time:
/// `frames` frames, or until the process is stopped. With `port_file`,
/// writes where it listens there (see [`port_file_json`]). Returns the
/// console and the frames run.
#[cfg(feature = "debug-server")]
pub(crate) fn run(
    rom: Rom,
    path: &str,
    frames: Option<u64>,
    addr: SocketAddr,
    port_file: Option<&str>,
    config: Config,
) -> Result<(Nds, u64), String> {
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    use nds_debug_server::Session;
    use nds_system::{lcd::FRAME_CYCLES, scheduler::ARM9_CLOCK};

    let mut session = Session::start(addr).map_err(|e| format!("debug server on {addr}: {e}"))?;
    session.machine.config = config;
    session.machine.save_files = true;
    session.server.echo_console = true;
    session.machine.boot(rom, path.into());
    let local = session.server.local_addr();
    if let Some(file) = port_file {
        std::fs::write(file, port_file_json(local.port(), std::process::id()))
            .map_err(|e| format!("--port-file {file}: {e}"))?;
    }
    println!("debug server: listening on {local}");

    // Nothing stops the loop from inside; the process is stopped from
    // outside (Ctrl+C, or the debugger that launched it).
    let stop = AtomicBool::new(false);
    let frame_time = Duration::from_nanos(FRAME_CYCLES * 1_000_000_000 / ARM9_CLOCK);
    let mut next = Instant::now();
    let mut ran = 0;
    while frames.is_none_or(|n| ran < n) {
        if !session.run_frame(&stop) {
            break;
        }
        ran += 1;
        // Real time: wait for the frame's time, but never try to catch up
        // after falling behind (a pause, a slow frame).
        next += frame_time;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    session.machine.flush_save().map_err(|e| format!("saving the game: {e}"))?;
    Ok((std::mem::take(&mut session.machine.nds), ran))
}

/// What `--port-file` holds, as the Console Debug Protocol asks of every
/// emulator: the port (on the loopback interface, or the address
/// `--debug-server` named), the process and the protocol served.
#[cfg(feature = "debug-server")]
fn port_file_json(port: u16, pid: u32) -> String {
    format!(
        r#"{{"port":{port},"pid":{pid},"protocol":"1.0","emulator":"NdsEmulator","services":["consoledbg.v1"]}}"#
    )
}

/// `nds mcp`: serves the MCP tools over stdio until the host closes it.
#[cfg(feature = "debug-server")]
pub(crate) fn mcp(attach: &Attach, readonly: bool) -> Result<(), String> {
    let addr = match attach {
        Attach::Address(addr) => addr.to_string(),
        Attach::PortFile(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}"))?;
            let port = port_from_json(&text).ok_or_else(|| format!("{path} names no port"))?;
            format!("127.0.0.1:{port}")
        }
    };
    nds_mcp::run_stdio(&addr, readonly)
}

/// The `port` of a port file (the JSON [`port_file_json`] writes).
#[cfg(feature = "debug-server")]
fn port_from_json(text: &str) -> Option<u16> {
    let rest = &text[text.find("\"port\"")? + 6..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Refuses: this build has no debug server.
#[cfg(not(feature = "debug-server"))]
pub(crate) fn mcp(_attach: &Attach, _readonly: bool) -> Result<(), String> {
    Err("this nds was built without the `debug-server` feature".into())
}

/// Refuses: this build has no debug server.
#[cfg(not(feature = "debug-server"))]
pub(crate) fn run(
    _rom: Rom,
    _path: &str,
    _frames: Option<u64>,
    _addr: SocketAddr,
    _port_file: Option<&str>,
    _config: Config,
) -> Result<(Nds, u64), String> {
    Err("this nds was built without the `debug-server` feature".into())
}

#[cfg(all(test, feature = "debug-server"))]
mod tests {
    use super::{port_file_json, port_from_json};

    #[test]
    fn port_files_are_json() {
        assert_eq!(
            port_file_json(28100, 7),
            r#"{"port":28100,"pid":7,"protocol":"1.0","emulator":"NdsEmulator","services":["consoledbg.v1"]}"#
        );
        assert_eq!(port_from_json(&port_file_json(28100, 7)), Some(28100));
        assert_eq!(port_from_json(r#"{ "pid": 1, "port" : 5 }"#), Some(5));
        assert_eq!(port_from_json(r#"{"pid":1}"#), None);
    }
}
