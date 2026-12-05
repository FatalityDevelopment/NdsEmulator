# NdsEmulator

A Nintendo DS emulator written in Rust.

## Status

Early: the workspace, its rules and tooling are in place, cartridge images
can be read, the ARM CPU core runs ARM and Thumb code, and the console
direct-boots a cartridge with its memory maps, core devices and HLE BIOS. See
[docs/roadmap.md](docs/roadmap.md) for what is done and what is next, and
[docs/architecture.md](docs/architecture.md) for how the crates map onto the
hardware.

| Component | State |
|---|---|
| Cartridge image | Header (title, codes, binaries, tables), CRC16 checks, NitroFS listing |
| ARM CPU | Both cores (ARMv5TE ARM9, ARMv4T ARM7): every ARM and Thumb instruction, CP15, modes and banking, exceptions, IRQs, halting; decode tables specialized at compile time, about 170 MIPS (`nds bench`) |
| Disassembler | ARM and Thumb, per core, in unified syntax (checked against llvm-mc) |
| System | Both memory maps, scheduler, IRQ, timers, DMA, IPC, maths, keypad, LCD timing, cartridge reads, direct boot, HLE BIOS; the no$gba debug ports (game output printed by `nds run` and sent to debuggers) |
| 2D video | VRAM banking; both engines: every BG mode, sprites, windows, blending, master brightness |
| Sound | 16 channels (PCM8/16, IMA-ADPCM, PSG, noise), mixer, capture; `nds run --wav`, streamed by the debug server |
| 3D video | Geometry engine (matrices, lighting, clipping, tests, GXFIFO and its DMA) and a software renderer (every texture format, blending modes, translucency, edge marking, fog) on engine A's BG0 |
| Everything else | Planned |

## Building

Requires a stable Rust toolchain (1.85+).

```sh
cargo build --release
cargo test --workspace
```

## Usage

```sh
nds info <game.nds> [--files]    # print the cartridge header (and NitroFS files)
nds disasm <game.nds> [--arm7] [--thumb] [--count N]
                                 # disassemble a CPU binary from its entry point
nds run <game.nds> [--frames N] [--screenshot out.png]
                                 # direct-boot and run N frames headless, print
                                 # both CPUs' registers, save both screens
nds mcp --port-file port.json [--readonly]
                                 # debugger tools for AI assistants (MCP, stdio)
nds bench [--frames N]           # CPU speed: a fixed loop on both CPUs, in MIPS
nds cds check|compile <mod.cds | -> [--json] [--labels <dir>]
                                 # compile a Code Designer Script to Action
                                 # Replay DS codes
```

(`cargo run --release -p nds -- <args>` during development.)

## Code Designer Studio

`nds run game.nds --debug-server 0 --port-file port.json` runs the game
under an opt-in gRPC debug server speaking the Console Debug Protocol, the
protocol Code Designer Studio drives every emulator with (as Ps2Emulator
does): pause, step, breakpoints, memory, registers, disassembly, both
screens and the buttons. See
[docs/codedesigner-plugin.md](docs/codedesigner-plugin.md).

`nds mcp --port-file port.json` (or `--attach <port>`) serves the same
debugger as Model Context Protocol tools over stdio, so an AI assistant can
pause, step, set breakpoints and watchpoints, read memory and registers,
disassemble, search memory, take screenshots, press buttons and touch the
screen on that game.

`nds cds compile mod.cds` compiles a Code Designer Script, the DS dialect
of Code Designer NDS (ARM and Thumb code, `freeze` / `cond` / `timer`
cheats, asserts, breakpoints, watchpoints and logs, a built-in StdLib), to
Action Replay DS codes. Studio's CDS editor runs it (`--json`, the script
on standard input) to check and apply `.cds` files for the DS.

## Legal

No BIOS, firmware or game is included or needed for the tests. The
emulator boots games directly with its own HLE BIOS; real dumps are
optional and must come from your own console.

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE).
