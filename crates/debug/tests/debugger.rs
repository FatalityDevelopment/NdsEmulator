//! The debugger driving a real program: `tests/roms/systest.nds` (built
//! from `tools/testroms/src/systest9.c` and `systest7.c`).

use std::path::Path;

use nds_cart::Rom;
use nds_debug::{
    Action, Breakpoint, Cpu, Debugger, Event, Kind, StopReason,
    disasm::{self, Flow},
    stack,
    trace::TraceKind,
};
use nds_system::{Nds, lcd::FRAME_CYCLES};

fn boot() -> (Nds, Rom) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/roms/systest.nds");
    let rom = Rom::new(std::fs::read(&path).unwrap()).unwrap();
    let mut nds = Nds::new();
    nds.direct_boot(&rom);
    (nds, rom)
}

/// Runs whole frames (as the debug server does) until paused.
fn run_until_paused(debugger: &mut Debugger, nds: &mut Nds) {
    for _ in 0..600 {
        if debugger.paused().is_some() {
            return;
        }
        debugger.run(nds, FRAME_CYCLES);
    }
    panic!("never paused");
}

#[test]
fn breakpoint_step_run_to_and_step_over() {
    let (mut nds, rom) = boot();
    let entry = rom.header().arm9().entry;
    let mut debugger = Debugger::new();

    let breakpoint = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, entry)).unwrap();
    run_until_paused(&mut debugger, &mut nds);
    let pause = debugger.paused().unwrap().clone();
    assert_eq!(pause.reason, StopReason::Breakpoint(breakpoint.id));
    assert_eq!((pause.cpu, pause.pcs[0]), (Some(Cpu::Arm9), entry));
    assert_eq!(debugger.breakpoints().next().unwrap().hits, 1);

    // Stepping leaves the breakpoint behind.
    let first = disasm::at_pc(&mut nds, Cpu::Arm9);
    assert_eq!(first.flow, Flow::Normal, "crt0 starts with plain instructions");
    let pause = debugger.step(&mut nds, Cpu::Arm9, 1).unwrap();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::Step, entry + 4));
    let pause = debugger.step(&mut nds, Cpu::Arm9, 2).unwrap();
    assert_eq!(pause.pcs[0], entry + 12);
    debugger.remove_breakpoint(breakpoint.id).unwrap();

    // crt0 calls main with `bx r0`: run to it, step into main, run to
    // main's first call and step over it.
    let bx = (entry..entry + 0x80)
        .step_by(4)
        .find(|&a| disasm::at(&mut nds, Cpu::Arm9, a, false).text() == "bx r0")
        .unwrap();
    debugger.run_to(&nds, Cpu::Arm9, bx);
    assert!(debugger.paused().is_none());
    run_until_paused(&mut debugger, &mut nds);
    let pause = debugger.paused().unwrap().clone();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::RunTo, bx));
    let main = nds.arm9.reg(0);
    let pause = debugger.step(&mut nds, Cpu::Arm9, 1).unwrap();
    assert_eq!(pause.pcs[0], main & !1);
    assert_eq!(nds.arm9.cpsr().thumb(), main & 1 != 0);

    // Stepping over a plain instruction is stepping into it.
    let next = disasm::at_pc(&mut nds, Cpu::Arm9);
    assert_eq!(next.flow, Flow::Normal);
    let pause = debugger.step_over(&mut nds, Cpu::Arm9).unwrap().unwrap();
    assert_eq!(pause.pcs[0], next.address + 4);

    let events = debugger.take_events();
    assert!(matches!(events[0], Event::Paused(_)));
    assert!(events.contains(&Event::Resumed));
}

#[test]
fn frame_advance_and_requested_pause() {
    let (mut nds, _) = boot();
    let mut debugger = Debugger::new();
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.pause(&nds);
    assert_eq!(pause.reason, StopReason::Requested);
    assert_eq!(pause.pcs, [nds.arm9.pc(), nds.arm7.pc()]);

    // Nothing runs while paused.
    let now = nds.now();
    debugger.run(&mut nds, FRAME_CYCLES);
    assert_eq!(nds.now(), now);

    let frames = nds.frames();
    let pause = debugger.frame_advance(&mut nds, 3);
    assert_eq!(pause.reason, StopReason::FrameAdvance);
    assert_eq!(nds.frames(), frames + 3);
    assert!(debugger.paused().is_some());

    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    assert!(nds.now() > now);
    assert!(matches!(debugger.step(&mut nds, Cpu::Arm7, 1), Err(nds_debug::DebugError::NotPaused)));
}

#[test]
fn logging_breakpoints_keep_running() {
    let (mut nds, _) = boot();
    let mut debugger = Debugger::new();
    // The ARM9's IRQ vector (high vectors): every interrupt passes here.
    let mut breakpoint = Breakpoint::new(Cpu::Arm9, 0xFFFF_0018);
    breakpoint.action = Action::Log;
    breakpoint.log_format = "irq from {lr}".into();
    let breakpoint = debugger.set_breakpoint(breakpoint).unwrap();
    for _ in 0..10 {
        debugger.run(&mut nds, FRAME_CYCLES);
    }
    assert!(debugger.paused().is_none());
    let logged: Vec<_> = debugger
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Logged { id, cpu, pc, message, .. } => Some((id, cpu, pc, message)),
            _ => None,
        })
        .collect();
    assert!(logged.len() >= 5, "{logged:?}");
    let (id, cpu, pc, message) = &logged[0];
    assert_eq!((*id, *cpu, *pc), (breakpoint.id, Cpu::Arm9, 0xFFFF_0018));
    assert!(message.starts_with("irq from 0"), "{message}");
}

#[test]
fn a_breakpoint_hit_target_and_temporary_breakpoints() {
    let (mut nds, _) = boot();
    let mut debugger = Debugger::new();
    let mut breakpoint = Breakpoint::new(Cpu::Arm9, 0xFFFF_0018);
    breakpoint.hit_target = 3;
    breakpoint.temporary = true;
    let breakpoint = debugger.set_breakpoint(breakpoint).unwrap();
    run_until_paused(&mut debugger, &mut nds);
    assert_eq!(debugger.paused().unwrap().reason, StopReason::Breakpoint(breakpoint.id));
    assert_eq!(debugger.breakpoints().count(), 0, "temporary: removed when it acted");
}

#[test]
fn step_over_runs_a_call_to_its_return() {
    // At 0x0200_0000: bl 0x0200_0100; b . -- at 0x0200_0100: mov r0, #1;
    // bx lr. (llvm-mc -triple=armv5te: `bl #0xf8` = eb00003e.)
    let mut nds = Nds::new();
    let program =
        [(0x000, 0xEB00_003E), (0x004, 0xEAFF_FFFE), (0x100, 0xE3A0_0001), (0x104, 0xE12F_FF1E)];
    for (offset, op) in program {
        nds.hw.write9::<4>(0x0200_0000 + offset, op);
    }
    nds.arm9.set_cpsr(0xDF); // System mode, IRQ and FIQ off
    nds.arm9.set_reg(15, 0x0200_0000);
    let mut debugger = Debugger::new();
    debugger.pause(&nds);

    let call = disasm::at_pc(&mut nds, Cpu::Arm9);
    assert_eq!((call.flow, call.target), (Flow::Call, Some(0x0200_0100)));
    let pause = debugger.step_over(&mut nds, Cpu::Arm9).unwrap().unwrap();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::Step, 0x0200_0004));
    assert_eq!(nds.arm9.reg(0), 1, "the call ran");

    // Into the call instead.
    nds.arm9.set_reg(15, 0x0200_0000);
    let pause = debugger.step(&mut nds, Cpu::Arm9, 1).unwrap();
    assert_eq!(pause.pcs[0], 0x0200_0100);
}

/// A console whose ARM9 runs `program` (opcode words) from `0x0200_0000`
/// in System mode with interrupts off, paused before the first.
fn program(words: &[u32]) -> (Nds, Debugger) {
    let mut nds = Nds::new();
    for (i, &op) in words.iter().enumerate() {
        nds.hw.write9::<4>(0x0200_0000 + 4 * i as u32, op);
    }
    nds.arm9.set_cpsr(0xDF);
    nds.arm9.set_reg(15, 0x0200_0000);
    let mut debugger = Debugger::new();
    debugger.pause(&nds);
    (nds, debugger)
}

#[test]
fn watchpoints_stop_after_the_access() {
    // ldrh r2, [r0, #2]; str r1, [r0]; strb r1, [r0, #1]; b .
    // (llvm-mc -triple=armv5te: e1d020b2, e5801000, e5c01001, eafffffe)
    let (mut nds, mut debugger) = program(&[0xE1D0_20B2, 0xE580_1000, 0xE5C0_1001, 0xEAFF_FFFE]);
    nds.arm9.set_reg(0, 0x0240_0100); // a mirror of 0x0200_0100
    nds.arm9.set_reg(1, 0x1234_5678);
    let watch = Breakpoint::watch(Kind::Write, Some(Cpu::Arm9), 0x0200_0100, 4);
    let write = debugger.set_breakpoint(watch).unwrap();
    let mut log = Breakpoint::watch(Kind::Read, None, 0x0200_0102, 2);
    log.action = Action::Log;
    let read = debugger.set_breakpoint(log).unwrap();

    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.paused().unwrap().clone();
    assert_eq!(pause.reason, StopReason::Watchpoint(write.id));
    assert_eq!(pause.pcs[0], 0x0200_0008, "stopped after the str");
    let hit = pause.access.unwrap();
    assert_eq!((hit.cpu, hit.pc), (Cpu::Arm9, 0x0200_0004));
    assert_eq!(
        hit.access,
        nds_system::Access { address: 0x0240_0100, size: 4, write: true, value: 0x1234_5678 }
    );
    let logged: Vec<_> = debugger
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Logged { id, access, message, .. } => Some((id, access, message)),
            _ => None,
        })
        .collect();
    assert_eq!(logged.len(), 1, "the opcode fetches are not reads");
    assert_eq!(logged[0].0, read.id);
    assert_eq!(logged[0].1.unwrap().pc, 0x0200_0000);
    assert!(logged[0].2.starts_with("read of 2 bytes at 0x02400102"), "{}", logged[0].2);

    // The byte write hits it again; resuming does not stop at once.
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.paused().unwrap();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::Watchpoint(write.id), 0x0200_000C));
    assert_eq!(pause.access.unwrap().access.size, 1);
}

/// At 0x0200_0000 (ARM; llvm-mc -triple=armv5te, `bl` as `bl #offset`):
/// ```text
/// 000 main:  mov r0, #0
/// 004 loop:  bl outer
/// 008        add r0, r0, #1
/// 00c        str r0, [r5]
/// 010        b loop
/// 014 outer: push {r4, lr}
/// 018        sub sp, sp, #8
/// 01c        mov r4, r0
/// 020        bl inner
/// 024        add sp, sp, #8
/// 028        pop {r4, pc}
/// 02c inner: mov r1, r4
/// 030        bx lr
/// ```
const CALLS: [u32; 13] = [
    0xE3A0_0000,
    0xEB00_0002,
    0xE280_0001,
    0xE585_0000,
    0xEAFF_FFFB,
    0xE92D_4010,
    0xE24D_D008,
    0xE1A0_4000,
    0xEB00_0001,
    0xE28D_D008,
    0xE8BD_8010,
    0xE1A0_1004,
    0xE12F_FF1E,
];
const STACK: u32 = 0x0230_0000;
const COUNTER: u32 = 0x0210_0000;

fn calls() -> (Nds, Debugger) {
    let (mut nds, debugger) = program(&CALLS);
    nds.arm9.set_reg(13, STACK);
    nds.arm9.set_reg(5, COUNTER);
    (nds, debugger)
}

#[test]
fn conditions_choose_which_hits_count() {
    let (mut nds, mut debugger) = calls();
    // Stop in `inner` on its fourth call only.
    let mut inner = Breakpoint::new(Cpu::Arm9, 0x0200_002C);
    inner.condition = "r4 == 3".into();
    let inner = debugger.set_breakpoint(inner).unwrap();
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.paused().unwrap().clone();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::Breakpoint(inner.id), 0x0200_002C));
    assert_eq!(nds.arm9.reg(4), 3);
    assert_eq!(debugger.breakpoints().next().unwrap().hits, 1, "only true hits count");
    debugger.remove_breakpoint(inner.id).unwrap();

    // A logging breakpoint reading memory, and a watchpoint on a value.
    let mut log = Breakpoint::new(Cpu::Arm9, 0x0200_0008);
    log.condition = "u32[r5] >= 4 && u32[main-ram:0x100000] < 6".into();
    log.action = Action::Log;
    log.log_format = "counter {u32[r5]}, r0 + 1 = {r0 + 1}".into();
    let log = debugger.set_breakpoint(log).unwrap();
    let mut watch = Breakpoint::watch(Kind::Write, Some(Cpu::Arm9), COUNTER, 4);
    watch.condition = "value == 7 && size == 4 && r0 == value".into();
    let watch = debugger.set_breakpoint(watch).unwrap();
    debugger.take_events();
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.paused().unwrap().clone();
    assert_eq!(pause.reason, StopReason::Watchpoint(watch.id));
    assert_eq!((pause.pcs[0], pause.access.unwrap().access.value), (0x0200_0010, 7));
    let logged: Vec<_> = debugger
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Logged { id, message, .. } => Some((id, message)),
            _ => None,
        })
        .collect();
    assert_eq!(
        logged,
        [
            (log.id, "counter 00000004, r0 + 1 = 00000005".to_string()),
            (log.id, "counter 00000005, r0 + 1 = 00000006".to_string()),
        ]
    );
    let counts: Vec<_> = debugger.breakpoints().map(|b| b.hits).collect();
    assert_eq!(counts, [2, 1]);

    // A condition that cannot be evaluated stops, saying why.
    debugger.remove_breakpoint(log.id).unwrap();
    debugger.remove_breakpoint(watch.id).unwrap();
    let mut broken = Breakpoint::new(Cpu::Arm9, 0x0200_0008);
    broken.condition = "u32[0x0410_0000] == 1".into();
    debugger.set_breakpoint(broken).unwrap();
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    let pause = debugger.paused().unwrap();
    assert!(pause.message.contains("cannot be read"), "{}", pause.message);
}

#[test]
fn call_stacks_and_step_out() {
    let (mut nds, mut debugger) = calls();
    let inner = debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x0200_002C)).unwrap();
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    assert_eq!(debugger.paused().unwrap().pcs[0], 0x0200_002C);
    debugger.remove_breakpoint(inner.id).unwrap();

    let frames = stack::call_stack(&mut nds, Cpu::Arm9);
    let summary: Vec<_> = frames.iter().map(|f| (f.pc, f.sp, f.function, f.size)).collect();
    assert_eq!(
        summary,
        [
            (0x0200_002C, STACK - 16, None, 0),
            (0x0200_0024, STACK - 16, Some(0x0200_0014), 16),
            (0x0200_0008, STACK, None, 0),
        ]
    );

    // Out of `inner` to `outer`, then out of `outer` to `main`.
    let pause = debugger.step_out(&mut nds, Cpu::Arm9).unwrap().unwrap();
    assert_eq!((pause.reason, pause.pcs[0]), (StopReason::Step, 0x0200_0024));
    let pause = debugger.step_out(&mut nds, Cpu::Arm9).unwrap().unwrap();
    assert_eq!(pause.pcs[0], 0x0200_0008);
    assert_eq!(nds.arm9.reg(13), STACK);
    // `main` has no caller.
    assert_eq!(debugger.step_out(&mut nds, Cpu::Arm9), Err(nds_debug::DebugError::NoCaller));
}

#[test]
fn thumb_call_stacks() {
    // Thumb at 0x0200_0000 (llvm-mc -triple=thumbv5te):
    // 000 main: bl outer; 004 b main; 006 outer: push {r4, lr};
    // 008 bl inner; 00c pop {r4, pc}; 00e inner: movs r1, #1; 010 bx lr
    let halves: [u16; 10] =
        [0xF000, 0xF801, 0xE7FC, 0xB510, 0xF000, 0xF801, 0xBD10, 0x2101, 0x4770, 0];
    let words: Vec<u32> =
        halves.chunks(2).map(|h| u32::from(h[0]) | u32::from(h[1]) << 16).collect();
    let (mut nds, mut debugger) = program(&words);
    nds.arm9.set_cpsr(0xFF); // Thumb, System mode, interrupts off
    nds.arm9.set_reg(15, 0x0200_0000);
    nds.arm9.set_reg(13, STACK);
    debugger.set_breakpoint(Breakpoint::new(Cpu::Arm9, 0x0200_000E)).unwrap();
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    assert_eq!(debugger.paused().unwrap().pcs[0], 0x0200_000E);

    let frames = stack::call_stack(&mut nds, Cpu::Arm9);
    let summary: Vec<_> = frames.iter().map(|f| (f.pc, f.thumb, f.function)).collect();
    assert_eq!(
        summary,
        [
            (0x0200_000E, true, None),
            (0x0200_000C, true, Some(0x0200_0006)),
            (0x0200_0004, true, None)
        ]
    );
}

#[test]
fn traces_record_accesses_and_instructions_without_stopping() {
    // ldrh r2, [r0, #2]; str r1, [r0]; strb r1, [r0, #1]; b .
    let (mut nds, mut debugger) = program(&[0xE1D0_20B2, 0xE580_1000, 0xE5C0_1001, 0xEAFF_FFFE]);
    nds.arm9.set_reg(0, 0x0240_0100); // a mirror of 0x0200_0100
    nds.arm9.set_reg(1, 0x1234_5678);
    let id =
        debugger.start_trace(TraceKind::Access, &[Cpu::Arm9], vec![(0x0200_0100, 0x0200_0104)], 0);
    debugger.resume(&nds);
    debugger.run(&mut nds, FRAME_CYCLES);
    assert!(debugger.paused().is_none(), "a trace never stops the console");
    let t = debugger.trace(id).unwrap();
    let seen: Vec<_> =
        t.records.iter().map(|r| (r.pc, r.access.unwrap().write, r.access.unwrap().size)).collect();
    assert_eq!(seen, [(0x0200_0000, false, 2), (0x0200_0004, true, 4), (0x0200_0008, true, 1)]);
    assert_eq!(debugger.stop_trace(id), Some(3));

    // An execution trace counts the loop at the end.
    let id = debugger.start_trace(
        TraceKind::Execution,
        &[Cpu::Arm9],
        vec![(0x0200_0000, 0x0200_0010)],
        0,
    );
    debugger.run(&mut nds, FRAME_CYCLES);
    let t = debugger.trace(id).unwrap();
    assert!(t.coverage[&(Cpu::Arm9, 0x0200_000C)] > 100);
    assert!(t.records.iter().all(|r| r.cpu == Cpu::Arm9 && r.access.is_none()));
}
