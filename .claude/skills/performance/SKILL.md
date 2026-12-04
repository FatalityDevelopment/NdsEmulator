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
| Fetch/decode/execute | `crates/arm/src/cpu.rs` (`step`), `crates/arm/src/arm/`, `crates/arm/src/thumb/` |
| Bus dispatch | the ARM9 and ARM7 buses in `crates/system` (planned) |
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
  mirroring is free.
- Logging of unknown I/O goes through a `#[cold]` function.
- Per-instruction device work is forbidden: devices are driven by the
  scheduler and evaluated lazily (timers compute their counter from the
  scheduler time when read). The step loop checks one deadline and one
  "interrupt pending" flag.
- Decode with `match` on integers or a const table; the condition check
  comes first and is a table lookup on `(cond, NZCV)`.
- Don't trade away readability for unmeasured gains. Every "optimization"
  needs numbers.

## Measuring

The `nds bench` command (to be added with the system crate) runs a fixed
ARM/Thumb loop on the full bus and prints MIPS. Until then, use a
`#[test] #[ignore]` timing loop or `cargo bench`-free `std::time::Instant`
measurements in the frontend.

Workflow for a hot-path change, once `scripts/bench-ab.sh` exists (copy
Ps2Emulator's: deterministic host-instruction counts with cachegrind, plus
wall clock best of N interleaved runs):

1. Gate on the deterministic instruction count; an increase > 1% needs a
   justification.
2. Also report wall clock, knowing code placement alone moves it ±15%.
3. Put both numbers in the commit message.
4. If it regresses, check inlining first (`nm -C --size-sort target/release/nds`).

## Profiling

`perf record -g target/release/nds ...` then `perf report`, or
`valgrind --tool=callgrind`. Build with the release profile (it keeps
`debug = 1` for symbols).
