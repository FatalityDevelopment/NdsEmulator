//! Command-line parsing. Hand-written: the commands are few and a parser
//! dependency would cost more build time than it saves.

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
        /// How many frames.
        frames: u64,
        /// Save both screens (top above bottom) as a PNG here at the end.
        screenshot: Option<String>,
    },
}

/// The usage text.
pub(crate) const USAGE: &str = "\
usage:
  nds info <game.nds> [--files]   print the cartridge header (and NitroFS files)
  nds disasm <game.nds> [--arm7] [--thumb] [--count N]
                                  disassemble the ARM9 (or ARM7) binary from its
                                  entry point (default 32 instructions)
  nds run <game.nds> [--frames N] [--screenshot out.png]
                                  direct-boot the game and run N frames headless
                                  (default 60), print both CPUs' state and save
                                  both screens as a 256x384 PNG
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
            let mut frames = 60;
            let mut screenshot = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--screenshot" => {
                        screenshot = Some(args.next().ok_or("--screenshot needs a file name")?);
                    }
                    "--frames" => {
                        let value = args.next().ok_or("--frames needs a number")?;
                        frames = value.parse().map_err(|_| format!("bad frame count {value}"))?;
                    }
                    flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                    _ if rom.is_some() => return Err(format!("unexpected argument {arg}")),
                    _ => rom = Some(arg),
                }
            }
            let rom = rom.ok_or("run needs a ROM image")?;
            Ok(Command::Run { rom, frames, screenshot })
        }
        other => Err(format!("unknown command {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, parse};

    fn parse_str(s: &str) -> Result<Command, String> {
        parse(s.split_whitespace().map(String::from))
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
                frames: 600,
                screenshot: Some("out.png".into())
            })
        );
        assert_eq!(
            parse_str("run game.nds"),
            Ok(Command::Run { rom: "game.nds".into(), frames: 60, screenshot: None })
        );
        assert!(parse_str("run game.nds --screenshot").is_err());
        assert!(parse_str("run --frames 5").is_err());
    }

    #[test]
    fn no_arguments_prints_help() {
        assert_eq!(parse_str(""), Ok(Command::Help));
    }
}
