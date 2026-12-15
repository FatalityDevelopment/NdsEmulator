# Architecture

How the emulator's crates map onto the Nintendo DS. The layout copies
Ps2Emulator's (one crate per hardware unit, the system crate wiring them
together, the debugger as an opt-in server) and the behaviour follows
GBATEK, with PX86-NintendoDS (our C# DS emulator) as the closest reference.

## The hardware

| Unit | Role |
|---|---|
| ARM9 (ARM946E-S, ARMv5TE, 67.03 MHz) | Main CPU: game logic, 2D/3D setup. CP15 with ITCM (32 KiB) and DTCM (16 KiB) |
| ARM7 (ARM7TDMI, ARMv4T, 33.51 MHz) | Sound, touch screen, RTC, firmware, wireless, cartridge saves |
| 4 MiB main RAM | Shared by both CPUs |
| 32 KiB shared WRAM | Split between the CPUs by WRAMCNT |
| 656 KiB VRAM in 9 banks (A–I) | Mapped by VRAMCNT to BG/OBJ/texture/palette roles or LCDC |
| 2D engines A and B | GBA-style tiles, bitmaps, sprites; engine A also shows the 3D layer |
| 3D engine | Geometry engine (matrices, lighting, clipping) + rasterizer, 2048 polygons |
| SPU | 16 channels: PCM8/16, IMA-ADPCM, PSG, noise; 2 capture units |
| Cartridge slot | Card protocol, KEY1/KEY2 encryption, SPI backup memory |
| SPI bus | Firmware flash, touch screen controller, power management |
| IPC | SYNC register and two FIFOs between the CPUs |

## Crates

✱ = exists today; the rest is the plan, in the order it is likely to land.

| Crate | Package | Contents |
|---|---|---|
| `arm` ✱ | `nds-arm` | `Arm`: the interpreter for both cores (`Model::Arm9` / `Model::Arm7`), the `Bus` trait, ARM and Thumb state, CP15, modes and banked registers, exceptions, halting, the disassembler and the assembler (`asm`: ARM and Thumb, labels, literal pools) |
| `cds` ✱ | `nds-cds` | Code Designer Script (the DS dialect): preprocessor, statement lowering, two-pass assembly to Action Replay DS codes, patch words and debugger sidecars; `nds cds` and Studio's CDS editor use it |
| `cart` ✱ | `nds-cart` | `.nds` header, CRC16, NitroFS; later the card protocol, KEY1, backup memory and save-type detection |
| `state` ✱ | `nds-state` | Save state encoding: the `State` trait, a little-endian writer and reader with named, length-checked sections, image fingerprints |
| `system` | `nds-system` | `Nds`: both buses (ARM9 and ARM7 memory maps, I/O dispatch), the scheduler, IRQ, timers, DMA, IPC, maths, keypad, LCD timing, WRAM banking, the cartridge slot and its save chip, the SPI bus (firmware flash, touch screen, power manager), the RTC, direct boot, the HLE BIOS, save states of the whole console |
| `video` ✱ | `nds-video` | VRAM banking, the 2D engines, display capture, the 3D geometry engine and rasterizer |
| `spu` ✱ | `nds-spu` | `Spu`: the 16 sound channels (PCM8/16, IMA-ADPCM, PSG, noise), the mixer, the two capture units and the output buffer; it reads sample data through a `Memory` trait the system implements with the ARM7's map |
| `wifi` | `nds-wifi` | The wireless MAC/BB/RF registers, local and online play |
| `debug` ✱ | `nds-debug` | The debugger engine: execution control per CPU, breakpoints, memory spaces, registers, disassembly with control flow, watchpoints, conditions, call stacks, value searches, pointer chains, snapshots |
| `debug-server` ✱ | `nds-debug-server` | The opt-in gRPC server over `nds-debug`: the Console Debug Protocol (`proto/consoledbg/v1`) |
| `mcp` ✱ | `nds-mcp` | The emulator MCP server (`nds mcp`): debugger tools for AI assistants over stdio, a client of the debug server |
| `frontend` ✱ | `nds` | The CLI: `nds info`, `nds disasm`, `nds run` (headless, `--screenshot`, `--debug-server`), `nds mcp`, `nds cds`; later the window |

Dependencies point down the table: `system` uses `arm`, `cart`, `video`,
`spu`, `wifi` (and `state`, which those below `cart` use too); `debug` uses `system`; nothing below `debug-server` knows the
debugger exists.

## Main loop (planned)

Scheduler time is in ARM9 cycles. A slice runs the ARM9 up to the next
event (capped at a small slice length so the CPUs stay close), then the ARM7
over the same span (one ARM7 cycle = 2 ARM9 cycles), then fires the events
that are due: HBlank and line ends (scanline rendering, VCOUNT/VBlank IRQs,
DMA starts), timer overflows, cartridge words, SPU samples. Devices read the
exact time from the scheduler and schedule relative to it, so nothing runs
per instruction. A halted CPU (CP15 wait-for-interrupt on the ARM9, HALTCNT
on the ARM7) skips to the next event.

## Boot (planned)

- **Direct boot:** copy the header and both binaries where the header says,
  write the boot info and firmware user settings the BIOS would leave in
  RAM, set CP15, WRAMCNT, POWCNT and the stacks, and start both CPUs at
  their entry points. Needs no dumps.
- **HLE BIOS:** tiny generated BIOS images (vectors and the IRQ dispatcher)
  with the SWIs implemented in Rust.
- **Firmware:** a generated image with a header, MAC address and user
  settings (with their CRCs), or the user's dump (`nds run --firmware`).
  Direct boot copies its user settings to RAM.
- **Real BIOS:** the user's dumps; nothing is ever committed.
