//! `nds bench`: the CPU benchmark. Both CPUs run the same fixed loop on a
//! console without a cartridge: word, halfword and byte loads and stores
//! to main RAM, ALU operations with shifted operands, a multiply, a call
//! that pushes and pops, LDM/STM, and an ARM↔Thumb round trip into a
//! Thumb loop. The ARM9 runs from main RAM, the ARM7 from its WRAM, with
//! interrupts off, so the run measures the step loop, decode and the bus.

use std::time::Instant;

use nds_system::{MAIN_RAM_SIZE, Nds};

/// The program (position-independent; `r4` points at its data, `sp` at a
/// stack). From `clang --target=armv4t-none-eabi` and `ld.lld`.
const PROGRAM: [u32; 24] = [
    0xE3A0_0040, // loop:  mov r0, #64
    0xE794_1100, // inner: ldr r1, [r4, r0, lsl #2]
    0xE081_1000, //        add r1, r1, r0
    0xE021_21A1, //        eor r2, r1, r1, lsr #3
    0xE784_2100, //        str r2, [r4, r0, lsl #2]
    0xE1D4_30B2, //        ldrh r3, [r4, #2]
    0xE5C4_3001, //        strb r3, [r4, #1]
    0xE250_0001, //        subs r0, r0, #1
    0x1AFF_FFF7, //        bne inner
    0xEB00_0000, //        bl func
    0xEAFF_FFF4, //        b loop
    0xE92D_4070, // func:  push {r4-r6, lr}
    0xE005_0490, //        mul r5, r0, r4
    0xE894_000F, //        ldm r4, {r0-r3}
    0xE884_000F, //        stm r4, {r0-r3}
    0xE28F_600D, //        add r6, pc, #13     ; thumbfn + 1
    0xE1A0_E00F, //        mov lr, pc
    0xE12F_FF16, //        bx r6
    0xE8BD_8070, //        pop {r4-r6, pc}
    0xE1A0_0000, //        nop
    0x0081_2008, // thumbfn: movs r0, #8 / 1: lsls r1, r0, #2
    0x1C52_5862, //        ldr r2, [r4, r1] / adds r2, r2, #1
    0x3801_5062, //        str r2, [r4, r1] / subs r0, #1
    0x4770_D1F9, //        bne 1b / bx lr
];

/// System mode, IRQs and FIQs off, ARM state.
const SYSTEM_MODE: u32 = 0xDF;

/// Where each CPU's program, data and stack go: (code, data, stack top).
const ARM9_LAYOUT: (u32, u32, u32) = (0x0200_0000, 0x0210_0000, 0x0230_0000);
const ARM7_LAYOUT: (u32, u32, u32) = (0x0380_0000, 0x0220_0000, 0x0380_F000);

/// A console with the program loaded for both CPUs.
pub(crate) fn console() -> Nds {
    let mut nds = Nds::new();
    for (cpu, (code, data, stack)) in [ARM9_LAYOUT, ARM7_LAYOUT].into_iter().enumerate() {
        for (i, word) in PROGRAM.iter().enumerate() {
            let at = code as usize + i * 4;
            let bytes = word.to_le_bytes();
            if cpu == 0 {
                let offset = at & (MAIN_RAM_SIZE - 1);
                nds.hw.main_ram[offset..offset + 4].copy_from_slice(&bytes);
            } else {
                let offset = at & 0xFFFF;
                nds.hw.arm7_wram[offset..offset + 4].copy_from_slice(&bytes);
            }
        }
        let arm = if cpu == 0 { &mut nds.arm9 } else { &mut nds.arm7 };
        arm.set_cpsr(SYSTEM_MODE);
        arm.set_reg(4, data);
        arm.set_reg(13, stack);
        arm.set_reg(15, code);
    }
    nds
}

/// Runs the benchmark for `frames` frames and prints the speed.
pub(crate) fn run(frames: u64) {
    let mut nds = console();
    let start = Instant::now();
    for _ in 0..frames {
        nds.run_frame();
    }
    let elapsed = start.elapsed().as_secs_f64().max(1e-9);
    let (arm9, arm7) = (nds.arm9.cycles(), nds.arm7.cycles());
    let total = (arm9 + arm7) as f64;
    println!(
        "{frames} frames in {elapsed:.3} s ({:.1} fps): {arm9} ARM9 + {arm7} ARM7 instructions, {:.1} MIPS",
        frames as f64 / elapsed,
        total / elapsed / 1e6
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_cpus_run_the_loop() {
        let mut nds = console();
        for _ in 0..2 {
            nds.run_frame();
        }
        for arm in [&nds.arm9, &nds.arm7] {
            // Still inside the program, in System mode: nothing went astray.
            assert_eq!(arm.cpsr().0 & 0x1F, 0x1F);
            let pc = arm.pc() & 0xFFFF;
            assert!(pc < PROGRAM.len() as u32 * 4, "pc {:#x}", arm.pc());
        }
        // The Thumb loop ran: its words were incremented.
        let data = (ARM9_LAYOUT.1 & 0x3F_FFFF) as usize;
        assert_ne!(nds.hw.main_ram[data + 4..data + 36], [0; 32]);
    }
}
