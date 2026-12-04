---
name: rust-coding-standards
description: Coding standards for this Rust Nintendo DS emulator — formatting, lints, naming, documentation, error handling, unsafe policy, module structure and commit hygiene. Use whenever writing or reviewing Rust code in this repository.
---

# Rust coding standards

## Tooling (must pass before every commit)

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI (`.github/workflows/ci.yml`) runs the same commands. Lints are configured
once in the root `Cargo.toml` under `[workspace.lints]`; every crate opts in
with `[lints] workspace = true`. Do not silence lints locally unless the
reason is documented on the same line.

## Language rules

- Edition 2024, `unsafe_code = "forbid"` for the whole workspace. Any
  exception (a JIT that maps executable memory, a GPU backend) needs the
  owner's approval first, is confined to one module behind a safe API, and
  every block carries a `// SAFETY:` comment — the same policy as
  Ps2Emulator's `crates/jit`.
- No global mutable state. Components own their state and communicate through
  traits (`Bus`) or explicit method calls.
- Prefer static dispatch (`fn step<B: Bus>(&mut self, bus: &mut B)`) on hot
  paths; avoid `Box<dyn Trait>` per instruction.
- No `unwrap()`/`expect()` in library code except for invariants that are
  impossible to violate (state the invariant in the `expect` message).
- Host-side failures are typed errors (`HeaderError`, `RomError`);
  guest-visible faults are emulated exceptions (undefined instruction,
  data/prefetch abort). Never `panic!` on guest behaviour. The CPU has no
  error path: every encoding is either executed or undefined.
- Integer casts (`as`) are expected in emulation code; when widening without
  sign change prefer `u32::from(x)` (`clippy::cast_lossless`).

## Naming and structure

- Modules map to hardware units (`cp15`, `timers`, `dma`, `gpu2d`).
  Instruction handlers are named `op_<mnemonic>` (`op_ldm`, `op_smlaxy`);
  decode groups are named after the encoding class (`data_processing`,
  `block_transfer`).
- Register offsets and bit constants live in small `mod reg { ... }` /
  `mod cpsr { ... }` blocks with doc comments, never as magic numbers in
  logic. I/O offsets are absolute (`0x0400_0208`) and named after GBATEK
  (`IME`, `IE`, `IF`).
- Keep functions short; a decode table arm should fit on one line.
- Visibility: as narrow as possible (`pub(super)`, `pub(crate)`). Public API
  is re-exported from `lib.rs`.

## Documentation

- Every public item has a `///` doc comment (`missing_docs` is on).
- Every module starts with a `//!` comment describing the hardware it models,
  its register map where it has one, and the GBATEK section it follows
  (`Reference: GBATEK "DS Timers"`).
- Document *why* for hardware quirks and any divergence from references
  (PX86-NintendoDS, melonDS), e.g. "the ARM9 ignores 8-bit writes to VRAM".
- No commented-out code, no debug `println!`.

## Tests

- Unit tests for pure helpers in a `#[cfg(test)] mod tests` at the bottom of
  the file; behaviour tests that execute instructions in `crates/<crate>/tests/`.
- See the `emulator-testing` skill for helpers.

## Performance is a requirement

- Hot paths (`Arm::step`, decode, `Bus` dispatch, RAM access) must not
  allocate, lock, use dynamic dispatch, or format strings.
- Mark small hot helpers `#[inline]`; keep cold paths (unimplemented,
  logging, exception entry) out of line with `#[cold]` where it helps.
- Measure, don't guess: follow the `performance` skill for any hot-path change.

## Commits and PRs

- **Author *and* commit as `TylerDev888 <212452325+TylerDev888@users.noreply.github.com>`** — never as an AI.
  No `Co-Authored-By`/`Claude-Session` trailers or AI footers in commits or
  PRs; nothing on the repository may show Claude. See CLAUDE.md for the git
  config to set. Verify with `git log -1 --format='%an <%ae> / %cn <%ce>'`.
- Small, focused commits with an imperative subject (`arm: implement SMLAxy`).
- Each commit builds and passes `cargo test --workspace` by itself. A change
  to a shared API and its callers belong in the same commit.
- Prefix with the crate/area: `arm:`, `cart:`, `system:`, `video:`, `ci:`, `docs:`.
- Never commit BIOS/firmware dumps, game ROMs or save files.
