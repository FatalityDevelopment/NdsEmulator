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
}

/// The usage text.
pub(crate) const USAGE: &str = "\
usage:
  nds info <game.nds> [--files]   print the cartridge header (and NitroFS files)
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
    fn no_arguments_prints_help() {
        assert_eq!(parse_str(""), Ok(Command::Help));
    }
}
