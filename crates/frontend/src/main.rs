//! `nds`: command-line frontend for the Nintendo DS emulator.

mod args;

use std::process::ExitCode;

use args::Command;
use nds_cart::{Region, Rom};

fn main() -> ExitCode {
    let command = match args::parse(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("error: {message}\n\n{}", args::USAGE);
            return ExitCode::FAILURE;
        }
    };
    let result = match command {
        Command::Help => {
            println!("{}", args::USAGE);
            Ok(())
        }
        Command::Info { rom, files } => info(&rom, files),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// `nds info`: prints the cartridge header and, with `--files`, NitroFS.
fn info(path: &str, files: bool) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("reading {path}: {e}"))?;
    let rom = Rom::new(data).map_err(|e| format!("{path}: {e}"))?;
    let h = rom.header();
    let check = |ok: bool| if ok { "ok" } else { "BAD" };
    println!("Title       {}", h.title());
    println!("Game code   {}  maker {}  version {}", h.game_code(), h.maker_code(), h.version());
    let unit = match h.unit_code() {
        0 => "NDS",
        2 => "NDS + DSi",
        3 => "DSi only",
        _ => "unknown",
    };
    let region = match h.region() {
        Region::Normal => "normal",
        Region::Korea => "Korea",
        Region::China => "China",
    };
    println!("Unit        {unit}  region {region}");
    match h.capacity() {
        Some(bytes) => {
            println!("Chip        {} KiB, {} bytes used", bytes / 1024, h.used_rom_size());
        }
        None => println!("Chip        invalid capacity code"),
    }
    for (cpu, bin) in [("ARM9", h.arm9()), ("ARM7", h.arm7())] {
        println!(
            "{cpu}        rom {:#010x}  ram {:#010x}  entry {:#010x}  size {:#x}",
            bin.rom_offset, bin.ram_address, bin.entry, bin.size
        );
    }
    println!("Logo        {}", check(h.logo_valid()));
    println!("Header CRC  {:#06x} {}", h.header_crc(), check(h.header_crc_valid()));
    if files {
        let fs = rom.file_system().map_err(|e| format!("{path}: {e}"))?;
        println!("\n{} files", fs.files().len());
        for f in fs.files() {
            println!("{:5}  {:#010x}  {:>9}  {}", f.id, f.start, f.size(), f.path);
        }
    }
    Ok(())
}
