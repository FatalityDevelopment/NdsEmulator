//! Disassemblers for ARM and Thumb code, for traces and the debugger.
//!
//! The syntax is ARM's unified syntax (UAL), which llvm-mc and GNU as
//! read back: the condition comes last (`addseq`, `ldrbne`, `ldmdbcs`),
//! immediates are hexadecimal (`#0x10`, `#-0x4`), and R13–R15 are
//! `sp`/`lr`/`pc`. Two forms are for reading rather than assembling:
//! branch targets are absolute addresses (`bl 0x02000100`) and PC-relative
//! literals show the address they load (`ldr r0, [0x02000108]`).
//!
//! Decoding mirrors the interpreter's, per [`Model`]: an encoding the
//! interpreter treats as undefined prints as `undefined 0x...`. Coprocessor
//! instructions print as written even where they trap.

mod arm;
mod thumb;

pub use arm::disassemble_arm;
pub use thumb::{ThumbDisassembly, disassemble_thumb};

/// Register names.
const REGS: [&str; 16] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr",
    "pc",
];

/// Condition suffixes; AL prints as nothing.
const CONDITIONS: [&str; 16] =
    ["eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "", "nv"];

fn reg(index: u32) -> &'static str {
    REGS[(index & 0xF) as usize]
}

/// `#0x1F`, or `#-0x1F` when `negative`.
fn imm(value: u32, negative: bool) -> String {
    format!("#{}0x{value:X}", if negative { "-" } else { "" })
}

/// `{r0-r3, r5, lr}`: runs of three or more registers collapse to a range.
fn register_list(list: u32) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < 16 {
        if list & (1 << i) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < 16 && list & (1 << i) != 0 {
            i += 1;
        }
        let end = i - 1;
        match end - start {
            0 => parts.push(reg(start).to_owned()),
            1 => parts.push(format!("{}, {}", reg(start), reg(end))),
            _ => parts.push(format!("{}-{}", reg(start), reg(end))),
        }
    }
    format!("{{{}}}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::register_list;

    #[test]
    fn register_lists_collapse_runs() {
        assert_eq!(register_list(0b1011_1111), "{r0-r5, r7}");
        assert_eq!(register_list(0x4003), "{r0, r1, lr}");
        assert_eq!(register_list(0), "{}");
    }
}
