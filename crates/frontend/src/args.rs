//! Command-line parsing. Hand-written: the commands are few and a parser
//! dependency would cost more build time than it saves.

use std::net::SocketAddr;

use nds_system::backup::SaveType;

/// What `nds` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Print the usage text.
    Help,
    /// Print a cartridge's header (and its files).
    Info {
        /// The `.nds` image.
        rom: String,
        /// Also list NitroFS.
        files: bool,
    },
    /// Disassemble a CPU binary from its entry point.
    Disasm {
        /// The `.nds` image.
        rom: String,
        /// The ARM7 binary instead of the ARM9's.
        arm7: bool,
        /// Decode as Thumb instead of ARM.
        thumb: bool,
        /// How many instructions.
        count: usize,
    },
    /// Direct-boot a game and run it headless.
    Run {
        /// The `.nds` image.
        rom: String,
        /// How many frames (`None`: 60, or until stopped with a debug
        /// server).
        frames: Option<u64>,
        /// Save both screens (top above bottom) as a PNG here at the end.
        screenshot: Option<String>,
        /// Record the sound to this WAV file.
        wav: Option<String>,
        /// Serve the debug server here.
        debug_server: Option<SocketAddr>,
        /// With a debug server: write where it listens here.
        port_file: Option<String>,
        /// A firmware dump to use instead of the generated image.
        firmware: Option<String>,
        /// Start the clock at this Unix time instead of the host's.
        time: Option<i64>,
        /// The save chip's type, instead of the save's size or detection.
        save_type: Option<SaveType>,
    },
    /// Run the CPU benchmark.
    Bench {
        /// How many frames of console time.
        frames: u64,
    },
    /// Serve the MCP debugger tools over stdio for a running debug server.
    Mcp {
        /// Where the debug server is.
        attach: Attach,
        /// Leave out the tools that change the game's state.
        readonly: bool,
    },
    /// Compiles a CDS script: `check` reports its diagnostics, `compile`
    /// also prints its Action Replay DS codes.
    Cds {
        /// `compile` rather than `check`.
        compile: bool,
        /// The script, or `-` for standard input.
        path: String,
        /// Print the result as JSON (for Code Designer Studio).
        json: bool,
        /// A folder of Studio label sets whose names `:refs` may use.
        labels: Option<String>,
    },
}

/// How `nds mcp` finds the debug server.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Attach {
    /// At this address.
    Address(SocketAddr),
    /// At the port `nds run --port-file` wrote here (on loopback).
    PortFile(String),
}

/// The usage text.
pub(crate) const USAGE: &str = "\
usage:
  nds info <game.nds> [--files]   print the cartridge header (and NitroFS files)
  nds disasm <game.nds> [--arm7] [--thumb] [--count N]
                                  disassemble the ARM9 (or ARM7) binary from its
                                  entry point (default 32 instructions)
  nds run <game.nds> [--frames N] [--screenshot out.png] [--wav out.wav]
          [--debug-server <port | address:port> [--port-file <path>]]
          [--firmware <firmware.bin>] [--time <unix time>] [--save-type <type>]
                                  direct-boot the game and run N frames headless
                                  (default 60), print both CPUs' state and save
                                  both screens as a 256x384 PNG; --wav records
                                  the sound (16-bit stereo, 32728 Hz).
                                  --firmware uses your console's firmware dump
                                  (user settings, touch calibration) instead of
                                  the generated one; the clock starts at the
                                  host's time (UTC) or at --time. The game's
                                  save is <game>.sav beside it, written when
                                  it changes; its chip comes from the file's
                                  size or the game's first command, or
                                  --save-type (none, eeprom-512, eeprom-8k,
                                  eeprom-64k, eeprom-128k, fram-32k,
                                  flash-256k, flash-512k, flash-1m, flash-8m)
                                  --debug-server serves the Console Debug
                                  Protocol (gRPC) for Code Designer Studio and
                                  other debuggers; a bare port listens on
                                  127.0.0.1 (0 picks a free one). The game then
                                  runs in real time until stopped (or N frames).
                                  --port-file writes the port and process id
                                  there (JSON) once listening
  nds bench [--frames N]          run a fixed ARM and Thumb loop on both CPUs for
                                  N frames of console time (default 600) and
                                  print the speed in MIPS
  nds mcp (--attach <port | address:port> | --port-file <path>) [--readonly]
                                  serve debugger tools for AI assistants (the
                                  Model Context Protocol, over stdio) on a game
                                  running under --debug-server; --readonly
                                  leaves out the tools that write memory,
                                  registers or buttons
  nds cds check|compile <script.cds | -> [--json] [--labels <dir>]
                                  compile a Code Designer Script (the DS dialect:
                                  ARM/Thumb, cheats, sidecars) to Action Replay
                                  DS codes; check only reports its diagnostics.
                                  - reads the script from standard input
                                  (includes are then relative to the working
                                  folder); --labels reads a folder of label sets
                                  (Studio's labels/<game>) whose names :refs may
                                  use; --json prints errors, cpu, codes, words,
                                  sidecars and diagnostics for Code Designer
                                  Studio
  nds help                        this text";

/// Parses the arguments after the program name.
pub(crate) fn parse(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(command) = args.next() else { return Ok(Command::Help) };
    match command.as_str() {
        "help" | "-h" | "--help" => Ok(Command::Help),
        "info" => {
            let mut rom = None;
            let mut files = false;
            for arg in args {
                match arg.as_str() {
                    "--files" => files = true,
                    flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                    _ if rom.is_some() => return Err(format!("unexpected argument {arg}")),
                    _ => rom = Some(arg),
                }
            }
            let rom = rom.ok_or("info needs a ROM image")?;
            Ok(Command::Info { rom, files })
        }
        "disasm" => {
            let mut rom = None;
            let (mut arm7, mut thumb, mut count) = (false, false, 32);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--arm7" => arm7 = true,
                    "--thumb" => thumb = true,
                    "--count" => {
                        let value = args.next().ok_or("--count needs a number")?;
                        count = value.parse().map_err(|_| format!("bad count {value}"))?;
                    }
                    flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                    _ if rom.is_some() => return Err(format!("unexpected argument {arg}")),
                    _ => rom = Some(arg),
                }
            }
            let rom = rom.ok_or("disasm needs a ROM image")?;
            Ok(Command::Disasm { rom, arm7, thumb, count })
        }
        "run" => {
            let mut rom = None;
            let mut frames = None;
            let mut screenshot = None;
            let mut wav = None;
            let mut debug_server = None;
            let mut port_file = None;
            let mut firmware = None;
            let mut time = None;
            let mut save_type = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--screenshot" => {
                        screenshot = Some(args.next().ok_or("--screenshot needs a file name")?);
                    }
                    "--wav" => wav = Some(args.next().ok_or("--wav needs a file name")?),
                    "--frames" => {
                        let value = args.next().ok_or("--frames needs a number")?;
                        let count =
                            value.parse().map_err(|_| format!("bad frame count {value}"))?;
                        frames = Some(count);
                    }
                    "--debug-server" => {
                        let value = args.next().ok_or("--debug-server needs a port")?;
                        debug_server = Some(server_address(&value)?);
                    }
                    "--port-file" => {
                        port_file = Some(args.next().ok_or("--port-file needs a file name")?);
                    }
                    "--firmware" => {
                        firmware = Some(args.next().ok_or("--firmware needs a file name")?);
                    }
                    "--save-type" => {
                        let value = args.next().ok_or("--save-type needs a type")?;
                        let names: Vec<&str> = SaveType::ALL.iter().map(|t| t.name()).collect();
                        save_type = Some(SaveType::from_name(&value).ok_or_else(|| {
                            format!("unknown save type {value} ({})", names.join(", "))
                        })?);
                    }
                    "--time" => {
                        let value = args.next().ok_or("--time needs a Unix time")?;
                        time = Some(value.parse().map_err(|_| format!("bad Unix time {value}"))?);
                    }
                    flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                    _ if rom.is_some() => return Err(format!("unexpected argument {arg}")),
                    _ => rom = Some(arg),
                }
            }
            let rom = rom.ok_or("run needs a ROM image")?;
            if port_file.is_some() && debug_server.is_none() {
                return Err("--port-file works with --debug-server".into());
            }
            if wav.is_some() && debug_server.is_some() {
                return Err("--wav records plain runs (debuggers stream the sound)".into());
            }
            Ok(Command::Run {
                rom,
                frames,
                screenshot,
                wav,
                debug_server,
                port_file,
                firmware,
                time,
                save_type,
            })
        }
        "bench" => {
            let mut frames = 600;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--frames" => {
                        let value = args.next().ok_or("--frames needs a number")?;
                        frames = value.parse().map_err(|_| format!("bad frame count {value}"))?;
                    }
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            Ok(Command::Bench { frames })
        }
        "mcp" => {
            let (mut attach, mut readonly) = (None, false);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--attach" => {
                        let value = args.next().ok_or("--attach needs a port")?;
                        attach = Some(Attach::Address(server_address(&value)?));
                    }
                    "--port-file" => {
                        let value = args.next().ok_or("--port-file needs a file name")?;
                        attach = Some(Attach::PortFile(value));
                    }
                    "--readonly" => readonly = true,
                    other => return Err(format!("unexpected argument {other}")),
                }
            }
            let attach = attach.ok_or("mcp needs --attach or --port-file")?;
            Ok(Command::Mcp { attach, readonly })
        }
        "cds" => {
            let usage = "usage: nds cds check|compile <file | -> [--json] [--labels <dir>]";
            let compile = match args.next().as_deref() {
                Some("check") => false,
                Some("compile") => true,
                _ => return Err(usage.into()),
            };
            let (mut path, mut json, mut labels) = (None, false, None);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--json" => json = true,
                    "--labels" => labels = Some(args.next().ok_or("--labels needs a folder")?),
                    flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                    _ if path.is_some() => return Err(format!("unexpected argument {arg}")),
                    _ => path = Some(arg),
                }
            }
            let path = path.ok_or(usage)?;
            Ok(Command::Cds { compile, path, json, labels })
        }
        other => Err(format!("unknown command {other}")),
    }
}

/// A `--debug-server` value: a port on the loopback interface, or an
/// address and port.
fn server_address(text: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = text.parse::<u16>() {
        return Ok(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    text.parse().map_err(|_| format!("--debug-server takes a port or address:port, not `{text}`"))
}

#[cfg(test)]
mod tests {
    use super::{Attach, Command, SocketAddr, parse};

    fn parse_str(s: &str) -> Result<Command, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_bench() {
        assert_eq!(parse_str("bench"), Ok(Command::Bench { frames: 600 }));
        assert_eq!(parse_str("bench --frames 30"), Ok(Command::Bench { frames: 30 }));
        assert!(parse_str("bench --fast").is_err());
    }

    #[test]
    fn parses_info() {
        assert_eq!(
            parse_str("info game.nds --files"),
            Ok(Command::Info { rom: "game.nds".into(), files: true })
        );
    }

    #[test]
    fn info_needs_a_rom() {
        assert!(parse_str("info").is_err());
        assert!(parse_str("info a.nds b.nds").is_err());
    }

    #[test]
    fn parses_disasm() {
        assert_eq!(
            parse_str("disasm game.nds --arm7 --thumb --count 8"),
            Ok(Command::Disasm { rom: "game.nds".into(), arm7: true, thumb: true, count: 8 })
        );
        assert!(parse_str("disasm game.nds --count").is_err());
    }

    #[test]
    fn parses_run() {
        assert_eq!(
            parse_str("run game.nds --frames 600 --screenshot out.png"),
            Ok(Command::Run {
                rom: "game.nds".into(),
                frames: Some(600),
                screenshot: Some("out.png".into()),
                wav: None,
                debug_server: None,
                port_file: None,
                firmware: None,
                time: None,
                save_type: None,
            })
        );
        assert_eq!(
            parse_str("run game.nds"),
            Ok(Command::Run {
                rom: "game.nds".into(),
                frames: None,
                screenshot: None,
                wav: None,
                debug_server: None,
                port_file: None,
                firmware: None,
                time: None,
                save_type: None,
            })
        );
        assert!(parse_str("run game.nds --screenshot").is_err());
        let Ok(Command::Run { wav, .. }) = parse_str("run game.nds --wav out.wav") else {
            panic!()
        };
        assert_eq!(wav.as_deref(), Some("out.wav"));
        assert!(parse_str("run game.nds --wav out.wav --debug-server 0").is_err());
        assert!(parse_str("run --frames 5").is_err());
    }

    #[test]
    fn parses_debug_server() {
        let Ok(Command::Run { debug_server, port_file, .. }) =
            parse_str("run game.nds --debug-server 0 --port-file p.json")
        else {
            panic!()
        };
        assert_eq!(debug_server, Some(SocketAddr::from(([127, 0, 0, 1], 0))));
        assert_eq!(port_file.as_deref(), Some("p.json"));
        let Ok(Command::Run { debug_server, .. }) =
            parse_str("run game.nds --debug-server 0.0.0.0:28200")
        else {
            panic!()
        };
        assert_eq!(debug_server, Some(SocketAddr::from(([0, 0, 0, 0], 28200))));
        assert!(parse_str("run game.nds --port-file p.json").is_err());
        let Ok(Command::Run { firmware, time, .. }) =
            parse_str("run game.nds --firmware fw.bin --time 1796391930")
        else {
            panic!()
        };
        assert_eq!((firmware.as_deref(), time), (Some("fw.bin"), Some(1_796_391_930)));
        assert!(parse_str("run game.nds --time soon").is_err());
        let Ok(Command::Run { save_type, .. }) = parse_str("run game.nds --save-type flash-1m")
        else {
            panic!()
        };
        assert_eq!(save_type, Some(nds_system::backup::SaveType::Flash1M));
        assert!(parse_str("run game.nds --save-type sram").is_err());
        assert!(parse_str("run game.nds --debug-server nowhere").is_err());
    }

    #[test]
    fn parses_mcp() {
        assert_eq!(
            parse_str("mcp --attach 28200 --readonly"),
            Ok(Command::Mcp {
                attach: Attach::Address(SocketAddr::from(([127, 0, 0, 1], 28200))),
                readonly: true,
            })
        );
        assert_eq!(
            parse_str("mcp --port-file p.json"),
            Ok(Command::Mcp { attach: Attach::PortFile("p.json".into()), readonly: false })
        );
        assert!(parse_str("mcp").is_err());
        assert!(parse_str("mcp --attach").is_err());
        assert!(parse_str("mcp game.nds").is_err());
    }

    #[test]
    fn no_arguments_prints_help() {
        assert_eq!(parse_str(""), Ok(Command::Help));
    }

    #[test]
    fn parses_cds() {
        assert_eq!(
            parse_str("cds compile mod.cds --json --labels labels/ADME"),
            Ok(Command::Cds {
                compile: true,
                path: "mod.cds".into(),
                json: true,
                labels: Some("labels/ADME".into()),
            })
        );
        assert_eq!(
            parse_str("cds check -"),
            Ok(Command::Cds { compile: false, path: "-".into(), json: false, labels: None })
        );
        assert!(parse_str("cds build mod.cds").is_err());
        assert!(parse_str("cds mod.cds").is_err());
        assert!(parse_str("cds check").is_err());
        assert!(parse_str("cds check a.cds b.cds").is_err());
    }
}
