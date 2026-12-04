//! Prints disassembly for `scripts/disasm-roundtrip.py`.
//!
//! `disasm_words <arm|thumb> <7|9> <count>`: `count` pseudo-random words,
//! one `hex<TAB>text` line each (Thumb: single-halfword instructions only).
//! `disasm_words <arm|thumb> <7|9> words`: disassembles the hex words read
//! from standard input, one text line each.

use std::io::BufRead;

use nds_arm::{Model, disassemble_arm, disassemble_thumb};

fn text(thumb: bool, model: Model, word: u32) -> String {
    if thumb {
        disassemble_thumb(model, 0x1000, word as u16, 0).text
    } else {
        disassemble_arm(model, 0x1000, word)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: disasm_words <arm|thumb> <7|9> <count|words>");
        std::process::exit(2);
    }
    let thumb = args[1] == "thumb";
    let model = if args[2] == "7" { Model::Arm7 } else { Model::Arm9 };
    if args[3] == "words" {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let word = u32::from_str_radix(line.trim(), 16).unwrap_or(0);
            println!("{}", text(thumb, model, word));
        }
        return;
    }
    let count: usize = args[3].parse().unwrap_or(1000);
    let mut x: u64 = 0x1234_5678_9ABC_DEF1;
    for _ in 0..count {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let word = x as u32;
        if thumb {
            let d = disassemble_thumb(model, 0x1000, word as u16, (word >> 16) as u16);
            if d.size == 2 {
                println!("{:04x}\t{}", word as u16, d.text);
            }
        } else {
            println!("{word:08x}\t{}", disassemble_arm(model, 0x1000, word));
        }
    }
}
