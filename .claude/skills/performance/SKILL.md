---
name: performance
description: Performance rules and measurement workflow for this Nintendo DS emulator — hot-path coding rules, the benchmark, profiling and how to report results. Use whenever changing the CPU step loop, instruction handlers, bus dispatch, memory access, the scheduler, or anything that runs per instruction, per memory access or per pixel.
---

# Performance

Full speed means about 67 million ARM9 cycles and 33 million ARM7 cycles
per second, plus two 2D engines and a 3D rasterizer producing 60 frames of
256×192×2 pixels, on mid-range hardware. Correctness comes first, but
performance is a first-class requirement, not a later phase.

## Hot paths

| Path | Where |
|---|---|
| Fetch/decode/execute | `crates/arm/src/cpu.rs` (`step`), `crates/arm/src/arm/`, `crates/arm/src/thumb.rs` |
| Bus dispatch | `crates/system/src/bus.rs` (`read9`, `write9`, `read7`, `write7`) |
| The slice loop | `crates/system/src/nds.rs` (`run_arm9`, `run_arm7`) |
| Scanline rendering | `crates/video` 2D engines, 3D renderer (once per frame, at VBlank) |

## Rules for hot paths

- No heap allocation, `String` formatting, `Rc`/`RefCell`, locks or
  `dyn Trait` per instruction, per access or per pixel. Use generics
  (`B: Bus`).
- Check the most common case first: main RAM and the TCMs before I/O in bus
  dispatch. Split dispatch into an `#[inline(always)]` fast path for RAM and
  an `#[inline(never)]` slow path for everything else; new devices only
  touch the slow path.
- Keep memories power-of-two sized so masks replace bounds checks and
  mirroring is free. Load a word with one slice (`mem[o..o + 4]`), not
  four indexed bytes: that is four bounds checks.
- Logging of unknown I/O goes through a `#[cold]` function.
- Per-instruction device work is forbidden: devices are driven by the
  scheduler and evaluated lazily (timers compute their counter from the
  scheduler time when read). The CPUs run in batches (`Arm::run`) that
  end at the slice's end or after an I/O access, a halt or an exception;
  between instructions the loop checks only those and the IRQ line.
- Decode goes through the tables in `crates/arm/src/table.rs`; the
  condition check comes first (AL skips it) and is a table lookup on
  `(cond, NZCV)`.
- Don't trade away readability for unmeasured gains. Every "optimization"
  needs numbers.

## Measuring

`nds bench [--frames N]` runs a fixed ARM and Thumb loop on both CPUs (loads
and stores of every size, ALU ops with shifts, a multiply, a call with
PUSH/POP, LDM/STM, an ARM↔Thumb round trip) on a console without a
cartridge, for N frames of console time (default 600), and prints MIPS.
Full speed is about 100 MIPS (each instruction counts as one cycle: 67 M
ARM9 + 33 M ARM7 a second).

Workflow for a hot-path change (`scripts/bench-ab.sh`):

1. `scripts/bench-ab.sh --icount [base-ref]`: host instructions per
   emulated instruction, counted with cachegrind (deterministic). This is
   the gate; an increase > 1% needs a justification.
2. `scripts/bench-ab.sh [base-ref]`: wall clock, best of 5 interleaved
   runs. Code placement alone moves it ±15%.
3. For anything that also touches devices or rendering, compare
   `nds run tests/roms/gfxtest.nds --frames 30` under callgrind too.
4. Put the numbers in the commit message.
5. If it regresses, check inlining first (`nm -C --size-sort target/release/nds`).

## Profiling

`perf record -g target/release/nds ...` then `perf report`, or
`valgrind --tool=callgrind`. Build with the release profile (it keeps
`debug = 1` for symbols).
