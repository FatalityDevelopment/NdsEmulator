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
| System: buses, scheduler, IRQ, timers, DMA, IPC, maths | ✅ Done | Plus keypad, LCD timing, VRAM banking, the cartridge slot (B7 reads, chip ID, card DMA). Transfers complete instantly; no wait states yet |
| Direct boot + HLE BIOS | ✅ Done | Every DS SWI incl. decompression with callbacks and the sound tables; IRQs go through a tiny BIOS stub's dispatcher |
| SPI (firmware, touch, power), RTC | ✅ Done | A generated firmware image (header, MAC, user settings with CRCs) or the user's dump (`--firmware`); the touch screen inverts the firmware's calibration so a touch lands on its pixel; the RTC counts emulated time from the host's (or `--time`). `spitest` drives them all from ARM7 code. Transfers finish at once; the microphone is silent |
| Backup memory (EEPROM, FLASH, FRAM) | ✅ Done | Every chip type and its commands; the type from the `.sav` file's size, `--save-type`, or the game's first command (FLASH-only commands, or the address width read from the timing of the SDK's two loops). Saves go to `<game>.sav` beside the game; `savetest` checks detection and the data |
| Test ROM toolchain (`tools/testroms`) | ✅ Done | clang + ld.lld, as in PX86-NintendoDS; `systest` checks IRQs, timers, DMA, IPC, maths, HLE SWIs, cartridge reads |
| 2D engines | ✅ Done | Every BG mode (text, affine, extended, bitmaps, large bitmap), sprites (normal, affine, bitmap, OBJ window), windows, blending, mosaic on text BGs, master brightness, VRAM display mode; `nds run --screenshot`. Display capture, the main-memory FIFO and sprite mosaic are not done |
| CPU speed | ✅ Done | `nds bench` and `scripts/bench-ab.sh`. Decode tables specialized at compile time (4096 ARM, 1024 Thumb entries), CPUs run in batches between I/O accesses, RAM inlined into the CPU: 210 → 99 host instructions per emulated instruction, 75 → about 170 MIPS (full speed needs about 100). Next: cycle timing (waitstates), then a JIT if needed |
| Debugger engine + gRPC debug server | ✅ Done | The Console Debug Protocol for Code Designer Studio (`nds run --debug-server`): execution control, breakpoints, watchpoints, memory, registers, disassembly, frames, input. Conditions, step out, call stacks, value searches, pointer chains and memory snapshots. `nds mcp` serves debugger tools to AI assistants. Game output through the no$gba debug ports (both CPUs, `%param%` fields) on stdout and as console events. Cheats next; see `codedesigner-plugin.md` |
| Window frontend, input | ⏳ | Touch works through the debug server (`Input.Set` pointers, `nds_touch`) |
| Cartridge protocol (KEY1, encrypted secure area) | ⏳ | Direct boot needs decrypted secure areas meanwhile |
| 3D engine | ✅ Done | Every geometry command (matrices and stacks, lighting, texture coordinate modes, all primitives, culling, clipping, box/position/vector tests), GXFIFO packing, the command ports, GXSTAT and its IRQ, GXFIFO DMA (112 words a start); a software renderer drawn at VBlank: perspective-correct attributes, every texture format, modulation/decal/toon/highlight/shadow, alpha test and blending, translucent sorting, the clear image, edge marking, fog; shown as engine A's BG0 with its own alpha blending. `gfx3d` checks it. Commands run at once (no geometry timing), no anti-aliasing, 1-dot culling or polygon-line limits, no display capture yet |
| SPU | ✅ Done | 16 channels (PCM8, PCM16, IMA-ADPCM with the loop state kept, PSG square waves on 8–13, noise on 14–15), volume/divider/panning/hold, one-shot and looping, the mixer with SOUNDCNT's routing and master volume, the 10-bit DAC with SOUNDBIAS, both capture units; 32728 Hz stereo out through `nds run --wav` and the debug server's `Media.Audio`. Samples are made in batches of 32 and caught up before every sound register access. `soundtest` checks it. The capture add mode and the channels' start delay are not emulated; no host audio playback until the window frontend |
| Wifi | ⏳ | |
| JIT | ⏳ | Only after the interpreter is complete; needs the owner's `unsafe` approval |
