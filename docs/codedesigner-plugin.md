# Code Designer Studio integration (plan)

Code Designer Studio debugs Ps2Emulator through `crates/debug-server`, a
gRPC server the emulator only starts when asked (`--debug-server <addr>`),
described by `proto/ps2debug.proto`. The DS emulator gets the same thing,
and Studio gets a DS feature that talks to it.

## In this repository

1. **`crates/debug`** — the debugger engine, no networking: pause/resume/step
   per CPU (ARM9, ARM7, or both in lockstep), breakpoints (execute, with
   conditions and hit counts) and watchpoints (read/write ranges), memory
   access by address space without side effects, registers (R0–R15, CPSR,
   banked registers, SPSRs, CP15), disassembly (ARM and Thumb), symbols.
   It costs nothing when no debugger is attached: the CPU loop checks one
   flag, as in Ps2Emulator.
2. **`proto/ndsdebug.proto`** — package `ndsdebug.v1`, shaped like
   `ps2debug.v1` so Studio can reuse its client code: the same services
   (`Session` with Hello/Status/Events, `Execution`, `Points`, `Memory`,
   `Registers`, `Disassembly`, `Media` for frames and screenshots,
   `Symbols`, `Search` for memory scans, `Patches` for cheats, `Input`).
   What differs is the DS:
   - CPUs: `CPU_ARM9`, `CPU_ARM7` on every execution, point and register
     call.
   - Address spaces: `ARM9_BUS`, `ARM7_BUS` (as each CPU sees memory),
     `MAIN_RAM`, `SHARED_WRAM`, `ARM7_WRAM`, `ITCM`, `DTCM`, `VRAM_A`…`VRAM_I`,
     `PALETTE`, `OAM`, `BIOS9`, `BIOS7`, `FIRMWARE`, `CART_ROM`, `CART_SAVE`.
   - Registers: the ARM register file per mode, CPSR/SPSR flags, Thumb state.
   - Media: both screens (top and bottom, or one 256×384 image), touch input.
   - Files: NitroFS listing and file reads from the cartridge (`nds-cart`).
3. **`crates/debug-server`** — tonic/prost server, loopback by default.
4. **`crates/mcp`** — `nds mcp`, so an assistant can drive the debugger too.

## In Code Designer Studio

A new feature folder, `web/src/contrib/nds/` (plus a host route in
`server/src/emulators/` to install and start the emulator), that only uses
the `platform/` registries, as the rules there require:

- A **Run and Debug** view container for the DS: CPU selector (ARM9/ARM7),
  registers, call stack, breakpoints and watchpoints.
- **Memory** editors per address space (the existing hex view), a VRAM
  bank viewer, a NitroFS browser.
- A **disassembly** editor with ARM/Thumb switching and the Code Designer
  assembler for patching.
- A **screens** view (top + bottom, touch by mouse).
- Commands and keybindings with VS Code's debug ids (`workbench.action.debug.pause`,
  F5/F10/F11...).

## Order

1. ARM + Thumb interpreter, disassembler, system crate, direct boot (the
   emulator has to run code before there is anything to debug).
2. `nds-debug` and `ndsdebug.proto` v1 (session, execution, points, memory,
   registers, disassembly, screenshots).
3. The Studio feature on top of v1.
4. Scans, patches, symbols, traces, the MCP server.
