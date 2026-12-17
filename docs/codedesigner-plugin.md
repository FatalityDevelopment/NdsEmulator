# Code Designer Studio integration

Code Designer Studio drives every emulator through one protocol, the
**Console Debug Protocol** (CDP, gRPC package `consoledbg.v1`), and learns
each console from a **console pack** (`packs/<console>/console.json` in
Studio): which emulators run it and how to launch them. CDP is
self-describing: `Target.Describe` lists the CPUs and their registers, the
memory spaces, screens, controls and which optional features the emulator
has, so Studio needs no DS-specific code to debug the DS.

So this emulator serves CDP, exactly as Ps2Emulator does, and Studio's DS
pack lists it as an emulator.

## In this repository (done)

- **`crates/debug`** (`nds-debug`): the debugger engine, no networking.
  - Execution: pause, resume, step into, over and out per CPU (the other
    CPU keeps pace), run to an address, frame advance.
  - Execution breakpoints per CPU, pausing or logging, with hit targets
    and temporary breakpoints.
  - Watchpoints: read, write or any access to a range, on one CPU or
    either, pausing after the instruction or logging (`{pc}`, `{address}`,
    `{value}`, `{size}`). Main RAM's mirrors count as one address. The
    CPUs' own accesses are seen; DMA and the HLE BIOS's are not.
  - Conditions on both, in the protocol's expression language: registers
    (`r0`, `sp`, `cpsr`), memory (`u32[0x02000000]`, `u8[main-ram:0x100]`,
    signed `s16[…]`), numbers and C operators; watchpoints add the
    access's `address`, `value` and `size`. Only hits whose condition
    holds count. Log messages take `{expression}`s the same way. A
    condition that cannot be evaluated (unreadable memory) stops the
    console and says why.
  - Call stacks, from each function's prologue (DS code keeps no frame
    pointer): the push that saved `lr` and the stack it reserved give the
    return address; a return address counts only after a call. Step out
    runs to the caller's return address, at the caller's stack depth (so
    recursion does not stop it early).
  - Memory spaces: `arm9` and `arm7` (each CPU's bus), `main-ram`,
    `shared-wram`, `arm7-wram`, `itcm`, `dtcm`, `vram` (banks A–I),
    `palette`, `oam`, `bios9`, `bios7`, `firmware` (the SPI flash, read
    only), `cart-rom`, `cart-save` (the save chip, writable). Reads can peek (the
    FIFO registers that pop are skipped).
  - Registers by name, CPSR/SPSR with their fields, the ARM9's CP15.
  - Disassembly with control flow and branch targets.
  - Value searches (`search.rs`): a first scan over up to 16 MiB of a
    space (integers, floats, bytes or text; equal, not equal, greater,
    less, between or unknown), then scans that narrow it against a value
    or the last scan (changed, unchanged, increased, decreased, by an
    amount), with undo. Pointer chains through main RAM that lead to an
    address. Snapshots of memory (16 kept) and their differences, as
    changed runs.

  It costs nothing while nothing is armed: the console then runs its
  plain loop. Armed, slices go through a probe that checks each
  instruction (`Nds::run_slice_probed`); a stop leaves the slice to be
  finished later, so debugging changes no timing. With watchpoints set,
  each CPU's bus is wrapped so its accesses (not its opcode fetches)
  reach the probe.
- **`crates/debug-server`** (`nds-debug-server`): CDP over tonic/prost
  (protox compiles `proto/consoledbg/v1`, a copy of the
  console-debug-protocol repository's files, so no `protoc` is needed).
  It serves Target, Session, Execution, Breakpoints, Memory, Registers,
  Code, Threads (call stacks), Search, Snapshots, Media (screenshots and
  frame streams of both screens, RGBA8 or PNG) and Input (the buttons, and
  the bottom screen's `touch` pointer) and Storage (the save chip as the
  slot `cart-save`: its formats are the chip types, stored as `.sav`
  files; Create, Insert while paused, Flush; the chip cannot be ejected)
  and State (save states of the whole console, `Nds::save_state`: both
  CPUs, every memory and device, the save chip; in slots 0–9 kept for the
  session, in files, or inline; the ROM, firmware and BIOS are checked by
  fingerprint, not stored). Saves are `<game>.sav` beside the game, written every second when they
  change. Requests become jobs that the emulation
  thread runs between slices; the console has one owner and no locks.
- **`nds run game.nds --debug-server <port | address:port> [--port-file f]`**:
  the game runs in real time under the server until stopped; a bare port
  listens on 127.0.0.1 (0 picks one). `--port-file` writes
  `{"port":…,"pid":…,"protocol":"1.0","emulator":"NdsEmulator","services":["consoledbg.v1"]}`,
  which is how Studio finds the port. The `debug-server` cargo feature
  (on by default) builds it.
- **`crates/mcp`** (`nds-mcp`) and **`nds mcp (--attach <port> | --port-file
  f) [--readonly]`**: the debugger as MCP tools over stdio, for AI
  assistants, as a CDP client of that server (so Studio and an assistant
  can debug the same game together). Tools: `nds_describe`, `nds_status`,
  `nds_pause`, `nds_resume`, `nds_step`, `nds_run_to`, `nds_frame_advance`,
  `nds_wait_for_pause`, `nds_read_memory`, `nds_write_memory`,
  `nds_registers`, `nds_set_register`, `nds_disassemble`,
  `nds_set_breakpoint`, `nds_set_watchpoint` (both with conditions),
  `nds_list_breakpoints`, `nds_remove_breakpoint`, `nds_call_stack`,
  `nds_search_start`, `nds_search_next`, `nds_search_undo`,
  `nds_search_results`, `nds_find_pointers`, `nds_snapshot`,
  `nds_snapshots`, `nds_snapshot_diff`, `nds_drop_snapshot`,
  `nds_save_state`, `nds_load_state`, `nds_states`, `nds_search_code`
  (text or calls into an address, ARM and Thumb), `nds_trace_start`,
  `nds_trace_stop`, `nds_trace_records`, `nds_cheats`, `nds_add_cheat`,
  `nds_remove_cheat`, `nds_enable_cheat`,
  `nds_screenshot` (PNG), `nds_press` and `nds_touch`; `nds_step` steps
  into, over or out.
  `--readonly` leaves out the eight that change the game.

Capabilities claimed in `Describe`: `breakpoints.exec`,
`breakpoints.memory`, `breakpoints.condition`, `breakpoints.log`,
`execution.step-over`, `execution.step-out`, `execution.run-to`,
`execution.frame-advance`, `execution.reset`, `memory.peek`,
`code.disassemble`, `code.search`, `call-stack`, `search`, `snapshots`,
`snapshots.history`, `input.inject`, `media.audio`, `media.frames.png`,
`storage.create`, `state.save`, `state.load`. `Media.Audio` streams the sound as one chunk per frame
(16-bit stereo, 32728 Hz).

Game output: what a program prints through the emulator debug ports
no$gba defined (`0x04FF_FA10`–`0x04FF_FA1C`, both CPUs; libnds and
BlocksDS `nocashMessage`, `fprintf(stderr, …)` after
`consoleDebugInit(DebugDevice_NOCASH)`) goes out line by line as
`ConsoleOutput` events from source `arm9` or `arm7`. `nds run` also writes
it to stdout, so a debugger that launched the emulator has the lines from
before it subscribed (Studio shows a line it gets both ways once). See
`crates/system/src/debug_output.rs` for the ports and `%param%` fields.
Methods for what
is missing answer UNIMPLEMENTED.

## In Code Designer Studio

`packs/nds/console.json` lists NdsEmulator as an emulator, launched as
`nds run ${game} --debug-server 0 --port-file ${portFile}`. The workbench's
console features (Run and Debug, memory, disassembly, screens) then work
on the DS as they do on the PS2. The game's debug output shows in the
Output panel's **Emulator** channel.

Code Designer Scripts (`.cds`) for the DS compile here, as the PS2's do in
Ps2Emulator: Studio's CDS editor runs `nds cds check|compile - --json
[--labels <dir>]` with the script on standard input (from the script's
folder, so includes resolve) and reads `{errors, cpu, codes, words,
sidecars, diagnostics}`. `codes` are Action Replay DS codes, which Studio
sends to the Cheats service as `nds-ar`; `cpu` is `arm9` or `arm7` (the
script's `cpu` directive); `words` carry their size (1, 2 or 4); an assert
carries its `op` (`==`, `!=`, `<`, `>`).

## Next

1. `Code.Assemble` on the debug server (the assembler is `nds_arm::asm`);
   MCP over HTTP on the debug server's port, as Ps2Emulator serves it.
