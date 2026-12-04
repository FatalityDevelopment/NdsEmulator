---
name: arm-interpreter
description: How to add, fix or review ARM and Thumb instructions in crates/arm (ARM9 ARMv5TE and ARM7 ARMv4T) — decode, the PC and register-write rules, flags, exceptions, model differences, tests from llvm-mc. Use for any change under crates/arm/src.
---

# Working on the ARM interpreter

## Where things live

| File | Contents |
|---|---|
| `crates/arm/src/cpu.rs` | `Arm` state, `Model`, mode banking, `run` (batches of instructions) and `step`, `raise` (exception entry), `branch`/`branch_exchange`/`write_result` |
| `crates/arm/src/psr.rs` | `Psr` flags, `Mode`, the condition table |
| `crates/arm/src/bus.rs` | the `Bus` trait (aligned accesses only, `tcm_changed` hook) |
| `crates/arm/src/cp15.rs` | CP15 registers, TCM regions, the effects of a write |
| `crates/arm/src/disasm/` | ARM and Thumb disassembly; its decode mirrors the interpreter's per model |
| `crates/arm/src/table.rs` | the decode tables: 4096 ARM entries (bits 27–20, 7–4) and 1024 Thumb entries (bits 15–6), each running `decode_arm`/`decode_thumb` with its class's bits constant, so the compiler specializes the handler |
| `crates/arm/src/arm/mod.rs` | ARM-state decode (`decode_arm`): groups by bits 27–25, the miscellaneous encodings, coprocessors, unconditional (cond = 0xF) space |
| `arm/alu.rs` | barrel shifter, data processing, MRS/MSR |
| `arm/multiply.rs` | MUL/MLA, long multiplies, DSP multiplies, QADD family, CLZ |
| `arm/transfer.rs` | LDR/STR(B), halfword/signed, LDRD/STRD, SWP, LDM/STM |
| `crates/arm/src/thumb.rs` | Thumb decode; most formats translate to the ARM encoding and run the ARM handler, the rest (PC-relative, SP adjust, LDMIA/STMIA, branches, BL pairs) run directly |

## Execution model

- `r[15]` = next instruction between steps; during execution it reads as the
  instruction's address + 8 (ARM) / + 4 (Thumb). `step` advances to pc + 4
  unless a handler branched.
- Register-specified shifts read R15 as + 12; stored R15 (STR, STM) is + 12.
- Any write to R15 goes through `branch` (keeps state), `branch_exchange`
  (bit 0 selects Thumb) or `write_result(rd, value, interwork)`. Never assign
  `r[15]` in a handler.
- Interworking: BX/BLX always; LDR/LDM/POP into PC only on ARMv5
  (`self.v5()`); data processing into PC never.
- `S` with Rd = 15 (`MOVS pc, lr`, `SUBS pc, lr, #4`, `LDM {..pc}^`) copies
  SPSR to CPSR — use `restore_cpsr`, which switches banks.

## Model differences (check `self.v5()` / `self.model`)

| Behaviour | ARM9 (v5TE) | ARM7 (v4T) |
|---|---|---|
| BLX, CLZ, QADD…, SMLAxy…, LDRD/STRD, PLD, BKPT | yes | undefined |
| cond = 0xF | BLX imm / PLD / undefined | never executes |
| Load into PC | interworks | word-aligned, state kept |
| Misaligned LDRH | bit 0 ignored | rotated right by 8 |
| Misaligned LDRSH | bit 0 ignored | signed byte load |
| STM, base in list (not first) | old base | new base |
| LDM, base in list | writeback unless base is the highest of several | loaded value, no writeback |
| Exception vectors | `0xFFFF_0000` (CP15 V) | `0` |
| LDM/STM, empty list | nothing transferred, base ± 0x40 | R15 transferred, base ± 0x40 |
| Thumb BLX (register and `11101` suffix), BKPT | yes | undefined |

## Exceptions vs. errors

- Guest-visible: `self.undefined(pc)`, `self.raise(Exception::X, return_address)`.
- There is no "unimplemented" path: every encoding either executes or
  raises the undefined-instruction exception, as on hardware. Never
  `panic!` or silently ignore an instruction.
- Coprocessors: only MRC/MCR to CP15 on the ARM9, from privileged modes
  (`op_mrc_mcr`, `cp15.rs`). LDC/STC/CDP and every other coprocessor are
  undefined. CP15 writes go through `Arm::write_cp15`, which updates the
  vector base, halts, and calls `Bus::tcm_changed` after TCM changes.

## Adding an instruction — checklist

1. Find its encoding class in `arm/mod.rs` (or `thumb.rs`). A Thumb
   instruction that is exactly an ARM one should translate to that ARM
   encoding rather than get its own handler. Keep the
   fixed-bit checks ordered from most to least specific. Decode only on
   the table's index bits (ARM 27–20 and 7–4, Thumb 15–6) plus the
   condition; then check `fixed_mask`/`thumb_mask` in `table.rs`: a class
   whose entry fixes bits must not depend on bits outside the mask for
   its decode. Hot handlers are `#[inline(always)]` so they specialize;
   rare ones stay out of line.
2. Semantics: ARM ARM pseudocode → GBATEK "ARM Opcodes …" / "THUMB Opcodes …"
   → PX86-NintendoDS (`../PX86-NintendoDS/Px86.NintendoDS.Common/Cpu/`) for
   DS-specific quirks. Note any deliberate divergence in a doc comment.
3. Handler: `op_<mnemonic>` in the matching module, `///` naming the
   instruction(s) and their flag behaviour.
4. Tests (see `emulator-testing`): encode with
   `llvm-mc -triple=armv5te -show-encoding` (`thumbv5te`, `armv4t`), cover
   the normal case and every edge case, on both models where they differ.
5. Disassembler: make `disasm/` decode it the same way (unified syntax, condition
   last), add a case to `tests/disasm.rs`, and run `scripts/disasm-roundtrip.py`
   for the instruction set (`arm|thumb`, `7|9`): it must report 0 mismatched.
6. `cargo fmt && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
7. Hot path? Measure (see `performance`).

## Known gaps (good next tasks)

- Cycle timing: one cycle per instruction for now; needs waitstates from the
  bus and the internal cycles of multiplies, loads and branches.
- An assembler (for patching from the debugger and Code Designer Studio)
  that reads the disassembler's text.
- Data/prefetch aborts from the protection unit (the DS games rarely rely on them).
