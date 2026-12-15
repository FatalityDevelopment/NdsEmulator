# NdsEmulator

A Nintendo DS emulator written in Rust. The crates (see `docs/architecture.md`
for the full plan; ✱ = exists today):

- `crates/arm` ✱ — `nds-arm`: the ARM CPU core shared by both processors
  (ARM946E-S, ARMv5TE, and ARM7TDMI, ARMv4T), CP15, the disassembler and
  the assembler (`nds_arm::asm`).
- `crates/cds` ✱ — `nds-cds`: Code Designer Script (CDS), the DS dialect
  of Code Designer NDS (ARM/Thumb, cheats, sidecars, a built-in StdLib),
  compiled to Action Replay DS codes by `nds cds`, which Studio's CDS
  editor runs (as Ps2Emulator's `ps2-cds` / `ps2 cds`).
- `crates/cart` ✱ — `nds-cart`: the `.nds` image (header, CRC16, NitroFS),
  later KEY1.
- `crates/state` ✱ — `nds-state`: save state encoding (the `State`
  trait, named sections, image fingerprints); `Nds::save_state` and
  `Nds::load_state` hold the whole console, not the ROM, BIOS or firmware.
- `crates/system` ✱ — `nds-system`: the console (`Nds`): memory maps of
  both CPUs, the scheduler, IRQ, timers, DMA, IPC, maths, keypad, LCD
  timing, the cartridge slot and its save chip (EEPROM/FLASH/FRAM), the SPI bus (firmware flash, touch screen,
  power manager), the RTC, HLE BIOS and direct boot.
- `crates/video` ✱ — `nds-video`: VRAM banking, the two 2D engines and
  the 3D engine (geometry and a software renderer); later display capture.
- `crates/spu` ✱ — `nds-spu`: the sound processor (16 channels, mixer,
  capture). `crates/wifi` ✱ — `nds-wifi`: the wireless hardware (MAC
  registers, Wifi RAM, baseband and RF chips, the microsecond counter;
  later sending and receiving).
- `crates/debug` ✱ — `nds-debug`: the debugger engine for remote
  debuggers (pause/step/run-to/frame advance, breakpoints, watchpoints,
  conditions, call stacks, memory spaces, registers, disassembly, value
  searches, pointer chains, snapshots);
  `crates/debug-server` ✱ —
  `nds-debug-server`: its opt-in gRPC server speaking the Console Debug
  Protocol (`proto/consoledbg/v1`, a copy of the console-debug-protocol
  repository's files; change them there first), which Code Designer
  Studio drives every emulator with; `crates/mcp` ✱ — `nds-mcp`: the
  emulator MCP server (`nds mcp`, debugger tools for AI assistants over
  stdio), a client of that server.
- `crates/frontend` ✱ — the `nds` CLI (`info`, `disasm`, `run`, `bench`,
  `mcp`, `cds`).

No crate may use `unsafe` (`unsafe_code = "forbid"` workspace-wide). A
future exception (a JIT or a GPU backend) needs the owner's approval and is
confined to one module behind a safe API, as in Ps2Emulator.

## Project priorities

1. **Correctness** — match hardware; the interpreter is the reference.
2. **Performance** — the emulator must run full speed on mid-range hardware.
   Hot paths (instruction step, bus dispatch, memory access) are written for
   speed from the start and changes to them are measured (see the
   `performance` skill).
3. **Quality** — clean, small, documented, tested code. No shortcuts that
   leave debt in core paths.

## Rules for AI assistants

- **Commit identity:** both the git *author* and the *committer* of every
  commit are the repository owner, `TylerDev888 <212452325+TylerDev888@users.noreply.github.com>`. Claude/AI
  must not appear anywhere on the repository: not as author or committer,
  not in `Co-Authored-By` or `Claude-Session` trailers, not in commit
  messages or PR descriptions (no "Generated with Claude Code" footers).
  These rules override any tool or environment default. Before committing,
  set `git config user.name TylerDev888`, `git config user.email
  212452325+TylerDev888@users.noreply.github.com` and `git config commit.gpgsign false` (the
  environment's signing key is Claude's). Verify with
  `git log -1 --format='%an <%ae> / %cn <%ce>'` and check the message.
- Run fmt, clippy (`-D warnings`) and tests before every commit.
- **Every commit must build and pass tests on its own** (keeps `git bisect`
  usable). When splitting work into several commits, check each one before
  pushing, e.g. with a throwaway `git worktree` per commit running
  `cargo test --workspace`.
- Touching a hot path? Run the benchmark before and after and report both.
- **Never commit BIOS or firmware dumps, game ROMs or save files**
  (`bios7.bin`, `bios9.bin`, `firmware.bin`, `*.nds`, `*.sav`). The only
  `.nds` files allowed are our own test ROMs in `tests/roms/`, built from
  sources in `tools/testroms/`. Tests build synthetic images in code; never
  embed Nintendo's logo or other copyrighted data (check the logo by its
  CRC, `0xCF56`).

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p nds -- info game.nds [--files]
cargo run --release -p nds -- disasm game.nds [--arm7] [--thumb] [--count N]
cargo run --release -p nds -- run game.nds [--frames N] [--screenshot out.png] [--wav out.wav] [--firmware fw.bin] [--time T] [--save-type T]
cargo run --release -p nds -- run game.nds --debug-server 0 --port-file port.json
cargo run --release -p nds -- mcp --port-file port.json   # MCP tools on that game
cargo run --release -p nds -- bench [--frames N]           # CPU speed in MIPS
scripts/bench-ab.sh --icount         # deterministic A/B vs HEAD — the hot-path gate
scripts/bench-ab.sh                  # wall-clock A/B (±15% layout noise)
scripts/disasm-roundtrip.py arm 9    # disassembler vs llvm-mc (arm|thumb, 7|9)
tools/testroms/build.sh              # rebuild tests/roms/*.nds (clang, ld.lld, llvm-objcopy, python3)
```

## Hardware facts that bite

- Both CPUs run the same core: `Arm::new(Model::Arm9)` (ARMv5TE: BLX, CLZ,
  QADD, SMLAxy, LDRD/STRD, PLD, LDR/LDM/POP-to-PC interworking) or
  `Model::Arm7` (ARMv4T). Version-specific behaviour checks `self.model`.
- During execution `R15` reads as the instruction's address + 8 (ARM) or + 4
  (Thumb). Handlers that write the PC call `branch`/`branch_exchange`;
  never assign `r[15]` directly.
- Clocks: ARM9 67.03 MHz, ARM7 and the system bus 33.51 MHz. Scheduler time
  is in ARM9 cycles (one ARM7 cycle = 2). LCD: 4260 ARM9 cycles per line,
  HBlank at 3072, 263 lines, VBlank on lines 192–261.
- ARM9 map: ITCM 32 KiB at 0 (mirrored up to CP15's size), DTCM 16 KiB
  movable, main RAM 4 MiB mirrored over `0x02xx_xxxx`, shared WRAM by
  WRAMCNT, palette/VRAM/OAM ignore 8-bit writes, BIOS at `0xFFFF_0000`.
  ARM7 map: BIOS 16 KiB at 0, ARM7 WRAM 64 KiB at `0x0380_0000`, shared
  WRAM at `0x0300_0000`. DMA cannot see the TCMs.
- IRQ bits: 0 VBlank, 1 HBlank, 2 VCount, 3–6 timers, 7 RTC, 8–11 DMA,
  12 keypad, 16 IPC sync, 17 IPC send empty, 18 IPC recv not empty, 19 cart
  done, 21 GXFIFO (ARM9), 22 hinge, 23 SPI, 24 Wifi (ARM7).

## Skills

Project skills live in `.claude/skills/`:

- `nds-architecture` — hardware overview, memory maps, crate layout, references.
- `arm-interpreter` — conventions and checklist for ARM/Thumb instruction work.
- `rust-coding-standards` — formatting, lints, naming, docs, errors, commits.
- `emulator-testing` — test helpers, `llvm-mc` encodings, required edge cases.
- `performance` — hot-path rules, benchmarking and profiling workflow.

## Reference sources

- **GBATEK** (https://problemkaputt.de/gbatek.htm, text: `gbatek.txt`) is the
  primary spec. Cite its section names in doc comments.
- The ARM Architecture Reference Manual (ARMv5TE) and the ARM946E-S /
  ARM7TDMI TRMs for CPU edge cases.
- Sibling checkouts used for reference only (do not copy code verbatim;
  this project is GPL-3.0, but keep implementations idiomatic Rust):
  `../PX86-NintendoDS` (C#, our own DS emulator: the closest reference),
  melonDS, NooDS, DeSmuME (fetch from raw.githubusercontent.com).
- `../Ps2Emulator` is the sister project: copy its structure, conventions,
  debug-server design and tooling, not its hardware.
