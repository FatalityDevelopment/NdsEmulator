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
| ARM CPU | Both cores (ARMv5TE ARM9, ARMv4T ARM7): every ARM and Thumb instruction, CP15, modes and banking, exceptions, IRQs, halting |
| Disassembler | ARM and Thumb, per core, in unified syntax (checked against llvm-mc) |
| System | Both memory maps, scheduler, IRQ, timers, DMA, IPC, maths, keypad, LCD timing, cartridge reads, direct boot, HLE BIOS |
| 2D video | VRAM banking; both engines: every BG mode, sprites, windows, blending, master brightness |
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
```

(`cargo run --release -p nds -- <args>` during development.)

## Code Designer Studio

The emulator will expose an opt-in gRPC debug server, like Ps2Emulator's,
and Code Designer Studio gets a DS feature on top of it: see
[docs/codedesigner-plugin.md](docs/codedesigner-plugin.md).

## Legal

No BIOS, firmware or game is included or needed for the tests. The
emulator boots games directly with its own HLE BIOS; real dumps are
optional and must come from your own console.

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE).
