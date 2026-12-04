---
name: emulator-testing
description: How to test emulator components in this repo — the TestBus RAM, getting opcodes from llvm-mc, program setup helpers, synthetic ROM images and what edge cases to cover. Use when adding tests for ARM/Thumb instructions, cartridge parsing or any device, or when debugging a failing test.
---

# Testing the emulator

## Commands

```sh
cargo test --workspace                     # everything
cargo test -p nds-arm --test data_processing   # one integration test file
cargo test -p nds-arm adc                  # tests whose name contains "adc"
```

## Opcodes come from llvm-mc — never hand-encode

```sh
echo 'adds r0, r1, r2, lsl #3' | llvm-mc -triple=armv5te -show-encoding
echo 'adds r0, r1, r2' | llvm-mc -triple=thumbv5te -show-encoding
echo 'mov r0, #1' | llvm-mc -triple=armv4t -show-encoding    # ARM7-only checks
```

The encoding is printed little-endian (`[0x82,0x01,0x91,0xe0]` → `0xe0910182`).
Write the word in the test with the assembly as a trailing comment:
`0xe091_0182, // adds r0, r1, r2, lsl #3`.

## Layout (`crates/arm/tests/`)

| File | Covers |
|---|---|
| `common/mod.rs` | `TestBus` (flat little-endian RAM), `setup`, `run` |
| `data_processing.rs` | ALU ops, shifter operands and carry-out, flags, PC as operand/destination |
| `branch.rs` | B/BL/BX/BLX, conditions |
| `multiply.rs` | MUL/MLA, long multiplies, DSP multiplies, QADD family, CLZ |
| `cp15.rs` | MRC/MCR, TCM remap notifications, wait for interrupt, privilege checks |
| `thumb.rs` | every Thumb format, BL/BLX pairs, IRQs in Thumb state |
| `disasm.rs` | disassembly text per class and per core, BL pairs, a no-panic sweep |
| `load_store.rs` | LDR/STR/LDRB/LDRH/LDRSB/LDRSH, LDRD/STRD, SWP, LDM/STM, writeback, misaligned access |

Each integration test file starts with `mod common;` and `use common::*;`.

## Helpers

- `TestBus` — 1 MiB RAM at address 0, mirrored; `bus.word(a)` /
  `bus.set_word(a, v)`.
- `setup(model, &program)` — loads words at `PROGRAM_BASE` (`0x1000`),
  puts the core in System mode, ARM state, at the first word.
- `run_with(model, &program, steps, |cpu, bus| ..)` — `setup`, preset state,
  then `steps` instructions.
- `run_thumb(model, &halfwords, steps, |cpu, bus| ..)` and `thumb(op, &regs)` —
  the same in Thumb state. 32-bit Thumb encodings (BL, BLX) are two
  halfwords: llvm-mc's `[0x01,0xf0,0x00,0xf8]` is `&[0xf001, 0xf800]`.
- `exec(op, &[(reg, value)])` — one ARM9 instruction with preset registers;
  `exec_on(model, ..)` for either core.
- `DATA_BASE` (`0x8000`) — free memory for load/store tests.

## Writing a test

```rust
#[test]
fn adds_sets_carry_and_zero() {
    let cpu = exec(0xe090_0001, &[(0, 0xFFFF_FFFF), (1, 1)]); // adds r0, r0, r1
    assert_eq!(cpu.reg(0), 0);
    assert!(cpu.cpsr().z() && cpu.cpsr().c());
}
```

- Preload registers with `set_reg` instead of long setup programs.
- Name tests after the behaviour, not the opcode number.
- Test both `Model::Arm9` and `Model::Arm7` where the architectures differ.

## Edge cases to always cover

- Shifter carry-out: `LSL #0` keeps C, `LSR #32`/`ASR #32`, register shifts
  by 0, 32 and > 32, `ROR #0` = RRX.
- PC as an operand (+8, or +12 for a register-specified shift) and as a
  destination (`MOVS pc, lr` restores CPSR from SPSR).
- Misaligned `LDR` rotates; misaligned `LDRH` rotates on ARMv4 only;
  `LDRSH` on an odd address loads a signed byte on ARMv4.
- LDM/STM with the base in the list, empty lists, user-bank transfer (`^`).
- Writeback suppressed when the base is loaded.
- ARMv5-only instructions are undefined on the ARM7.

## Machine-level tests

Hardware behaviour that needs the whole console is covered by test ROMs we
build ourselves (`tools/testroms/`, clang + ld.lld, sources in C). The ROMs
go in `tests/roms/`; never commit commercial software. Cartridge tests build
synthetic images in code (see `crates/system/tests/boot.rs`), never with
Nintendo's logo bytes.

To add one:

1. Write `tools/testroms/src/<name>9.c` (and `<name>7.c` if the ARM7 has a
   part; otherwise it idles). `nds.h` has the registers, SWI wrappers and
   the results mailbox.
2. Store results in `RESULT9(n)` / `RESULT7(n)` (main RAM `0x0230_0000` /
   `0x0230_0100`) and finish with `RESULT9(0) = DONE_MAGIC`.
3. Run `tools/testroms/build.sh` and commit the source and the `.nds`.
4. Add a test to `crates/system/tests/roms.rs` with
   `run_to_completion("<name>", frames)` and assert on the results.

Small CPU-level programs for `Nds` (not worth a C file) can be assembled
with `llvm-mc -filetype=obj` + `llvm-objcopy -O binary` and embedded as
words with the source in comments, as `VBLANK9` in `tests/boot.rs` is.
