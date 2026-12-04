//! The BIOS images used with the HLE BIOS: tiny stubs that hold just what
//! must exist as code, the exception vectors and the IRQ dispatcher. SWIs
//! never run here; the system traps the SWI vector and runs them in Rust
//! (see `hle.rs`).
//!
//! Layout of both stubs:
//!
//! | Offset | Contents |
//! |---|---|
//! | `0x00`–`0x1C` | Vectors: `b .`, except IRQ, which branches to `0x20` |
//! | `0x20` | IRQ dispatcher: save r0–r3, r12, lr; call the handler whose address is at `[DTCM + 0x3FFC]` (ARM9) or `[0x0380_FFFC]` (ARM7) with r0 = `0x0400_0000`… return with `subs pc, lr, #4` |
//! | `0xF00` | `b .`: the return address for guest callbacks made by HLE functions |
//!
//! Reference: GBATEK "BIOS RAM Usage", "DS Interrupts" (the user IRQ handler).

use crate::memory::{self, write32};

/// Where guest callbacks return to (offset in the stub).
pub(crate) const CALLBACK_RETURN: u32 = 0xF00;

/// `b .`
const LOOP: u32 = 0xEAFF_FFFE;
/// `b 0x20` from the IRQ vector at 0x18.
const BRANCH_TO_DISPATCHER: u32 = 0xEA00_0000;

/// ARM9 dispatcher (llvm-mc, armv5te):
const ARM9_DISPATCHER: [u32; 9] = [
    0xE92D_500F, // push {r0, r1, r2, r3, r12, lr}
    0xEE19_0F11, // mrc p15, #0, r0, c9, c1, #0   (DTCM region)
    0xE1A0_0620, // lsr r0, r0, #12
    0xE1A0_0600, // lsl r0, r0, #12
    0xE280_0901, // add r0, r0, #0x4000
    0xE28F_E000, // add lr, pc, #0                (returns to the pop)
    0xE510_F004, // ldr pc, [r0, #-4]
    0xE8BD_500F, // pop {r0, r1, r2, r3, r12, lr}
    0xE25E_F004, // subs pc, lr, #4
];

/// ARM7 dispatcher: the handler pointer at `0x0400_0000 - 4` mirrors
/// `0x0380_FFFC` (ARM7 WRAM repeats up to `0x03FF_FFFF`).
const ARM7_DISPATCHER: [u32; 6] = [
    0xE92D_500F, // push {r0, r1, r2, r3, r12, lr}
    0xE3A0_0301, // mov r0, #0x4000000
    0xE28F_E000, // add lr, pc, #0
    0xE510_F004, // ldr pc, [r0, #-4]
    0xE8BD_500F, // pop {r0, r1, r2, r3, r12, lr}
    0xE25E_F004, // subs pc, lr, #4
];

fn stub(size: usize, dispatcher: &[u32]) -> Box<[u8]> {
    let mut image = memory::zeroed(size);
    for vector in 0..8 {
        write32(&mut image, vector * 4, LOOP);
    }
    write32(&mut image, 0x18, BRANCH_TO_DISPATCHER);
    for (i, &op) in dispatcher.iter().enumerate() {
        write32(&mut image, 0x20 + i * 4, op);
    }
    write32(&mut image, CALLBACK_RETURN as usize, LOOP);
    image
}

/// The ARM9 stub (4 KiB, at `0xFFFF_0000`).
#[must_use]
pub(crate) fn arm9_stub() -> Box<[u8]> {
    stub(crate::bus::BIOS9_SIZE, &ARM9_DISPATCHER)
}

/// The ARM7 stub (16 KiB, at 0).
#[must_use]
pub(crate) fn arm7_stub() -> Box<[u8]> {
    stub(crate::bus::BIOS7_SIZE, &ARM7_DISPATCHER)
}
