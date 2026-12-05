//! `nds`: command-line frontend for the Nintendo DS emulator.

mod args;
mod bench;
mod debugging;
mod wav;

use std::process::ExitCode;

use args::Command;
use nds_arm::{Model, disassemble_arm, disassemble_thumb};
use nds_cart::{Region, Rom};
use nds_debug::png;
use nds_system::{Clock, Config, Nds, backup::SaveType, firmware::FIRMWARE_SIZE};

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
        Command::Disasm { rom, arm7, thumb, count } => disasm(&rom, arm7, thumb, count),
        Command::Run {
            rom,
            frames,
            screenshot,
            wav,
            debug_server,
            port_file,
            firmware,
            time,
            save_type,
        } => {
            let options = RunOptions {
                frames,
                screenshot,
                wav,
                debug_server,
                port_file,
                firmware,
                time,
                save_type,
            };
            run(&rom, &options)
        }
        Command::Bench { frames } => {
            bench::run(frames);
            Ok(())
        }
        Command::Mcp { attach, readonly } => debugging::mcp(&attach, readonly),
        Command::Cds { compile, path, json, labels } => {
            cds(compile, &path, json, labels.as_deref())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// `nds run`: direct-boots the game, runs `frames` frames (as fast as it
/// can, or in real time under a debug server) and prints where both CPUs
/// are and how fast the emulation went; optionally saves both screens as
/// a PNG.
fn run(path: &str, options: &RunOptions) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("reading {path}: {e}"))?;
    let rom = Rom::new(data).map_err(|e| format!("{path}: {e}"))?;
    let mut config = config(options)?;
    let save_path = std::path::Path::new(path).with_extension("sav");
    let start = std::time::Instant::now();
    let (nds, frames) = match options.debug_server {
        Some(addr) => {
            debugging::run(rom, path, options.frames, addr, options.port_file.as_deref(), config)?
        }
        None => {
            config.save = match std::fs::read(&save_path) {
                Ok(save) => Some(save),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("reading {}: {e}", save_path.display())),
            };
            let frames = options.frames.unwrap_or(60);
            let mut nds = Nds::with_config(&config);
            nds.direct_boot(&rom);
            let mut audio = Vec::new();
            let mut lines = Vec::new();
            for _ in 0..frames {
                nds.run_frame();
                if options.wav.is_some() {
                    nds.take_audio(&mut audio);
                }
                // What the game prints through the emulator debug ports.
                nds.take_debug_output(&mut lines);
                for line in lines.drain(..) {
                    println!("{}", line.text);
                }
            }
            if let Some(out) = &options.wav {
                std::fs::write(out, wav::encode(nds_system::spu::SAMPLE_RATE, &audio))
                    .map_err(|e| format!("writing {out}: {e}"))?;
                println!(
                    "Saved {out} ({:.2} s of sound)",
                    audio.len() as f64 / 2.0 / f64::from(nds_system::spu::SAMPLE_RATE)
                );
            }
            let backup = &nds.hw.slot.backup;
            if backup.dirty {
                std::fs::write(&save_path, backup.data())
                    .map_err(|e| format!("writing {}: {e}", save_path.display()))?;
                println!("Saved the game to {}", save_path.display());
            }
            (nds, frames)
        }
    };
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "Ran {frames} frames in {elapsed:.2} s ({:.1} fps)",
        frames as f64 / elapsed.max(1e-9)
    );
    for (name, cpu) in [("ARM9", &nds.arm9), ("ARM7", &nds.arm7)] {
        let state = if cpu.is_halted() { "halted" } else { "running" };
        let cpsr = cpu.cpsr();
        println!("{name}  pc {:08X}  cpsr {:08X}  {state}", cpu.pc(), cpsr.0);
        for row in 0..4 {
            let regs: Vec<String> =
                (row * 4..row * 4 + 4).map(|i| format!("r{i:<2} {:08X}", cpu.reg(i))).collect();
            println!("      {}", regs.join("  "));
        }
    }
    if let Some(out) = &options.screenshot {
        let [top, bottom] = nds.screens();
        let pixels: Vec<u32> = top.iter().chain(bottom).copied().collect();
        std::fs::write(out, png::encode(256, 384, &pixels))
            .map_err(|e| format!("writing {out}: {e}"))?;
        println!("Saved {out}");
    }
    Ok(())
}

/// `nds run`'s options.
struct RunOptions {
    frames: Option<u64>,
    screenshot: Option<String>,
    wav: Option<String>,
    debug_server: Option<std::net::SocketAddr>,
    port_file: Option<String>,
    firmware: Option<String>,
    time: Option<i64>,
    save_type: Option<SaveType>,
}

/// The console's firmware and clock from `nds run`'s options.
fn config(options: &RunOptions) -> Result<Config, String> {
    let firmware = match &options.firmware {
        Some(path) => {
            let data = std::fs::read(path).map_err(|e| format!("reading {path}: {e}"))?;
            if data.len() != FIRMWARE_SIZE {
                return Err(format!(
                    "{path}: a DS firmware dump is {FIRMWARE_SIZE} bytes, not {}",
                    data.len()
                ));
            }
            Some(data)
        }
        None => None,
    };
    let clock = options.time.map_or(Clock::Host, Clock::Fixed);
    Ok(Config { firmware, clock, save: None, save_type: options.save_type })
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

/// `nds disasm`: lists `count` instructions of a CPU binary from its entry
/// point, as that CPU decodes them.
fn disasm(path: &str, arm7: bool, thumb: bool, count: usize) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("reading {path}: {e}"))?;
    let rom = Rom::new(data).map_err(|e| format!("{path}: {e}"))?;
    let (model, info, code) = if arm7 {
        (Model::Arm7, rom.header().arm7(), rom.arm7_binary())
    } else {
        (Model::Arm9, rom.header().arm9(), rom.arm9_binary())
    };
    let half = |offset: usize| {
        code.get(offset..offset + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    };
    let mut addr = info.entry;
    for _ in 0..count {
        let Some(offset) = addr.checked_sub(info.ram_address).map(|o| o as usize) else { break };
        if offset >= code.len() {
            break;
        }
        if thumb {
            let d = disassemble_thumb(model, addr, half(offset), half(offset + 2));
            let raw = if d.size == 4 {
                format!("{:04X} {:04X}", half(offset), half(offset + 2))
            } else {
                format!("{:04X}     ", half(offset))
            };
            println!("{addr:08X}  {raw}  {}", d.text);
            addr = addr.wrapping_add(d.size);
        } else {
            let op = u32::from(half(offset)) | u32::from(half(offset + 2)) << 16;
            println!("{addr:08X}  {op:08X}  {}", disassemble_arm(model, addr, op));
            addr = addr.wrapping_add(4);
        }
    }
    Ok(())
}

/// `nds cds`: compiles a CDS script (`-`: standard input) and prints its
/// diagnostics and, for `compile`, its codes; or the whole result as JSON.
fn cds(compile: bool, path: &str, json: bool, labels: Option<&str>) -> Result<(), String> {
    let labels =
        labels.map(|dir| nds_cds::load_labels(std::path::Path::new(dir))).unwrap_or_default();
    let compiled = if path == "-" {
        // An editor's unsaved text: includes are relative to the working folder.
        use std::io::Read;
        let mut source = String::new();
        std::io::stdin()
            .read_to_string(&mut source)
            .map_err(|e| format!("reading standard input: {e}"))?;
        let options = nds_cds::Options { base_dir: std::env::current_dir().ok(), labels };
        nds_cds::compile(&source, &options)
    } else {
        nds_cds::compile_file(std::path::Path::new(path), labels)
            .map_err(|e| format!("{path}: {e}"))?
    };
    if json {
        let mut value = compiled.to_json();
        if !compile {
            for key in ["codes", "words", "sidecars"] {
                value.as_object_mut().expect("an object").remove(key);
            }
        }
        println!("{value}");
    } else {
        for d in &compiled.diagnostics {
            let severity = match d.severity {
                nds_cds::Severity::Error => "error",
                nds_cds::Severity::Warning => "warning",
            };
            let code = d.code.as_deref().map(|c| format!(" {c}")).unwrap_or_default();
            eprintln!("{path}:{}:{}: {severity}{code}: {}", d.line, d.column, d.message);
        }
        if compile {
            print!("{}", compiled.code_text());
        }
    }
    if compiled.has_errors() {
        return Err(format!("{path} has errors"));
    }
    Ok(())
}
