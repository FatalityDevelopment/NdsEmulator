//! Call stacks, found the way a debugger without symbols finds them: by
//! reading each function's prologue.
//!
//! DS code keeps no frame pointer. From a PC this scans back for the push
//! that saved `lr` (`push {…, lr}` / `stmdb sp!, {…, lr}`), adds up what
//! the function then reserved (more pushes, `sub sp, #n`) and reads the
//! return address from its slot. Reaching a return instruction first
//! means the PC is in a leaf, or before its function's prologue: `lr`
//! still holds the return address. A return address counts only when the
//! instruction before it is a call. This is a heuristic: code that
//! adjusts `sp` in other ways, or a function with an early return in the
//! middle, can stop the walk or mislead it.

use nds_system::Nds;

use crate::{Cpu, space};

/// How far back a prologue is looked for, in bytes.
const MAX_SCAN: u32 = 4096;
/// The most frames a call stack lists.
pub const MAX_FRAMES: usize = 64;

/// One function's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Where it is: the PC for the innermost frame, the return address
    /// into it for the others.
    pub pc: u32,
    /// The stack pointer at `pc`.
    pub sp: u32,
    /// Whether it runs Thumb code.
    pub thumb: bool,
    /// Where its function starts (its prologue), when found.
    pub function: Option<u32>,
    /// Bytes it takes on the stack.
    pub size: u32,
}

/// Where a frame's function returns to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Return {
    /// The function's prologue, if it has one before the PC.
    pub(crate) function: Option<u32>,
    /// Bytes its frame takes.
    pub(crate) size: u32,
    /// The return address, with bit 0 set for Thumb.
    pub(crate) address: u32,
    /// The stack pointer after returning.
    pub(crate) sp: u32,
}

/// The calls `cpu` is in, innermost first.
pub fn call_stack(nds: &mut Nds, cpu: Cpu) -> Vec<Frame> {
    let arm = cpu.arm(nds);
    let (mut pc, mut sp, mut thumb) = (arm.pc(), arm.reg(13), arm.cpsr().thumb());
    let mut lr = Some(arm.reg(14));
    let mut frames = Vec::new();
    while frames.len() < MAX_FRAMES {
        let ret = unwind(nds, cpu, pc, sp, thumb, lr);
        frames.push(Frame {
            pc,
            sp,
            thumb,
            function: ret.and_then(|r| r.function),
            size: ret.map_or(0, |r| r.size),
        });
        let Some(ret) = ret else { break };
        // Only the innermost frame can be a leaf; past it, `lr` is gone.
        lr = None;
        (pc, thumb, sp) = (ret.address & !1, ret.address & 1 == 1, ret.sp);
    }
    frames
}

/// Where the function `cpu` is in returns to (for step out).
pub(crate) fn return_of(nds: &mut Nds, cpu: Cpu) -> Option<Return> {
    let arm = cpu.arm(nds);
    let (pc, sp, thumb, lr) = (arm.pc(), arm.reg(13), arm.cpsr().thumb(), arm.reg(14));
    unwind(nds, cpu, pc, sp, thumb, Some(lr))
}

/// Where the function at `pc` (with `sp`) returns to. `lr` is the link
/// register, for the innermost frame, which may be a leaf.
fn unwind(
    nds: &mut Nds,
    cpu: Cpu,
    pc: u32,
    sp: u32,
    thumb: bool,
    lr: Option<u32>,
) -> Option<Return> {
    let step = if thumb { 2 } else { 4 };
    let decode = |op: u32| if thumb { thumb_op(op as u16) } else { arm_op(op) };
    let mut prologue = None;
    let mut at = pc;
    while pc - at < MAX_SCAN && at >= step {
        at -= step;
        match decode(peek(nds, cpu, at, step)) {
            Op::Push { lr: true, .. } => {
                prologue = Some(at);
                break;
            }
            Op::Return => break,
            _ => {}
        }
    }
    // Without a prologue, the function starts after `at` (the return
    // that ends the code before it, or as far as the scan went).
    let floor = at;
    let ret = match prologue {
        Some(start) => {
            // Walk the prologue forward to the PC, adding up the frame.
            let mut size = 0;
            let mut at = start;
            while at < pc {
                match decode(peek(nds, cpu, at, step)) {
                    Op::Push { registers, .. } => size += 4 * registers,
                    Op::Reserve(bytes) => size += bytes,
                    _ => {}
                }
                at += step;
            }
            // The first push is the first thing on the stack, and `lr` is
            // the highest register it saves: the top word.
            let entry = sp.wrapping_add(size);
            let address = peek(nds, cpu, entry.wrapping_sub(4), 4);
            Return { function: Some(start), size, address, sp: entry }
        }
        None => {
            let ret = Return { function: None, size: 0, address: lr?, sp };
            // `lr` may be stale (left by a call this function made and
            // that returned). A direct call through it must have called
            // the function the PC is in.
            if call_target(nds, cpu, ret.address).is_some_and(|t| t <= floor || t > pc) {
                return None;
            }
            ret
        }
    };
    // A stale `lr` can point back at the PC (the call that just returned
    // here): a function does not return to itself.
    let plausible = ret.address & !1 != pc && is_call_return(nds, cpu, ret.address);
    plausible.then_some(ret)
}

/// Whether the instruction before `address` (bit 0: Thumb) is a call.
fn is_call_return(nds: &mut Nds, cpu: Cpu, address: u32) -> bool {
    let target = address & !1;
    if target < 4 {
        return false;
    }
    if address & 1 == 1 {
        let before = peek(nds, cpu, target - 2, 2) as u16;
        // The second half of BL / BLX (immediate), or BLX register.
        before & 0xE800 == 0xE800 || before & 0xFF87 == 0x4780
    } else {
        let before = peek(nds, cpu, target - 4, 4);
        before & 0x0F00_0000 == 0x0B00_0000 // BL
            || before & 0xFE00_0000 == 0xFA00_0000 // BLX immediate
            || before & 0x0FFF_FFF0 == 0x012F_FF30 // BLX register
            // ARMv4 calls: `mov lr, pc` then `bx rN`, `mov pc, rN` or
            // `ldr pc, [...]`.
            || before & 0x0FFF_FFF0 == 0x012F_FF10
            || before & 0x0FFF_FFF0 == 0x01A0_F000
            || before & 0x0C10_F000 == 0x0410_F000
    }
}

/// Where the direct call before `address` (bit 0: Thumb) went; `None`
/// for calls through a register.
fn call_target(nds: &mut Nds, cpu: Cpu, address: u32) -> Option<u32> {
    let at = (address & !1).checked_sub(4)?;
    if address & 1 == 1 {
        let (high, low) = (peek(nds, cpu, at, 2), peek(nds, cpu, at + 2, 2));
        if high & 0xF800 != 0xF000 || low & 0xE800 != 0xE800 {
            return None;
        }
        // The first half's 11 bits, sign-extended, are the top of the
        // offset; the second half's the bottom (in halfwords).
        let offset = ((high << 21) as i32 >> 9) as u32 | (low & 0x7FF) << 1;
        Some(at.wrapping_add(4).wrapping_add(offset) & !1)
    } else {
        let op = peek(nds, cpu, at, 4);
        let offset = ((op << 8) as i32 >> 6) as u32;
        match op >> 24 {
            0xFA | 0xFB => Some(at.wrapping_add(8).wrapping_add(offset) | (op >> 23 & 2)),
            _ if op & 0x0F00_0000 == 0x0B00_0000 => Some(at.wrapping_add(8).wrapping_add(offset)),
            _ => None,
        }
    }
}

/// What a prologue scan cares about in an instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// Saves `registers` registers on the stack, `lr` among them or not.
    Push {
        registers: u32,
        lr: bool,
    },
    /// Reserves bytes on the stack.
    Reserve(u32),
    /// Returns from a function, whatever the flags.
    Return,
    Other,
}

fn arm_op(op: u32) -> Op {
    let always = op >> 28 == 0xE;
    if op & 0x0FFF_0000 == 0x092D_0000 && always {
        // stmdb sp!, {...}
        Op::Push { registers: (op & 0xFFFF).count_ones(), lr: op & 1 << 14 != 0 }
    } else if op & 0x0FFF_0FFF == 0x052D_0004 && always {
        // str rN, [sp, #-4]!
        Op::Push { registers: 1, lr: op >> 12 & 0xF == 14 }
    } else if op & 0x0FFF_F000 == 0x024D_D000 && always {
        // sub sp, sp, #imm (an 8-bit value rotated right by twice 4 bits)
        Op::Reserve((op & 0xFF).rotate_right(2 * (op >> 8 & 0xF)))
    } else if always
        && (op & 0x0FFF_FFFF == 0x012F_FF1E // bx lr
            || op & 0x0FFF_8000 == 0x08BD_8000 // ldmia sp!, {..., pc}
            || op & 0x0FFF_FFFF == 0x01A0_F00E // mov pc, lr
            || op & 0x0FFF_FFFF == 0x049D_F004)
    // ldr pc, [sp], #4
    {
        Op::Return
    } else {
        Op::Other
    }
}

fn thumb_op(op: u16) -> Op {
    if op & 0xFE00 == 0xB400 {
        // push {rlist[, lr]}
        let lr = op & 0x100 != 0;
        Op::Push { registers: u32::from(op & 0xFF).count_ones() + u32::from(lr), lr }
    } else if op & 0xFF80 == 0xB080 {
        // sub sp, #imm7 * 4
        Op::Reserve(u32::from(op & 0x7F) * 4)
    } else if op == 0x4770 || op & 0xFF00 == 0xBD00 {
        // bx lr, pop {..., pc}
        Op::Return
    } else {
        Op::Other
    }
}

/// `size` (2 or 4) bytes at `address` on `cpu`'s bus, without side
/// effects.
fn peek(nds: &mut Nds, cpu: Cpu, address: u32, size: u32) -> u32 {
    let bus = space::find(cpu.id()).expect("each CPU has a bus space");
    let (bytes, _) = space::read(nds, bus, u64::from(address), size as usize, true);
    bytes.iter().rev().fold(0, |value, &b| value << 8 | u32::from(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prologues_and_returns_decode() {
        // llvm-mc -triple=armv5te: push {r4, lr}; sub sp, sp, #8; bx lr;
        // pop {r4, pc}; str lr, [sp, #-4]!; sub sp, sp, #0x400
        assert_eq!(arm_op(0xE92D_4010), Op::Push { registers: 2, lr: true });
        assert_eq!(arm_op(0xE24D_D008), Op::Reserve(8));
        assert_eq!(arm_op(0xE12F_FF1E), Op::Return);
        assert_eq!(arm_op(0xE8BD_8010), Op::Return);
        assert_eq!(arm_op(0xE52D_E004), Op::Push { registers: 1, lr: true });
        assert_eq!(arm_op(0xE24D_DB01), Op::Reserve(0x400));
        assert_eq!(arm_op(0x012F_FF1E), Op::Other, "bxeq lr is not the function's end");
        // thumbv5te: push {r4-r7, lr}; push {r4}; sub sp, #16; bx lr; pop {r4, pc}
        assert_eq!(thumb_op(0xB5F0), Op::Push { registers: 5, lr: true });
        assert_eq!(thumb_op(0xB410), Op::Push { registers: 1, lr: false });
        assert_eq!(thumb_op(0xB084), Op::Reserve(16));
        assert_eq!(thumb_op(0x4770), Op::Return);
        assert_eq!(thumb_op(0xBD10), Op::Return);
    }
}
