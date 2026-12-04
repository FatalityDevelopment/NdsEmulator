# Roadmap

| Area | Status | Notes |
|---|---|---|
| Workspace, CI, rules, skills | ✅ Done | Same rules as Ps2Emulator |
| Cartridge image (header, CRC16, NitroFS) | ✅ Done | `nds info --files` |
| ARM interpreter, ARM state | ✅ Done | ARMv4T + ARMv5TE instructions (no coprocessors), modes, exceptions, IRQ; 1 cycle per instruction |
| Thumb state | ✅ Done | Translated to ARM encodings where the semantics match | |
| CP15 | ✅ Done | Every register; TCM layout reported to the bus; wait for interrupt. Protection unit stored, not enforced |
| Disassembler | ✅ Done | ARM and Thumb, unified syntax; `scripts/disasm-roundtrip.py` checks it against llvm-mc |
| Assembler | ⏳ | For patching from the debugger; reads the disassembler's text |
| System: buses, scheduler, IRQ, timers, DMA, IPC, maths | ⏳ | |
| Direct boot + HLE BIOS | ⏳ | First milestone that runs homebrew |
| Test ROM toolchain (`tools/testroms`) | ⏳ | clang + ld.lld, as in PX86-NintendoDS |
| 2D engines, LCD timing | ⏳ | |
| Debugger engine + gRPC debug server | ⏳ | For Code Designer Studio, see `codedesigner-plugin.md` |
| Window frontend, input, touch | ⏳ | |
| Cartridge protocol, saves | ⏳ | |
| 3D engine | ⏳ | |
| SPU | ⏳ | |
| Wifi | ⏳ | |
| JIT | ⏳ | Only after the interpreter is complete; needs the owner's `unsafe` approval |
