---
name: nds-architecture
description: Nintendo DS hardware overview, memory maps, I/O map and how this Rust emulator's crates map onto them, plus where to look things up (GBATEK sections, reference emulators). Use before designing or adding any emulated component (CPU, buses, IRQ, timers, DMA, IPC, VRAM, 2D/3D, SPU, cartridge, SPI, RTC, BIOS) or when deciding which crate a change belongs in.
---

# DS architecture and project layout

Read `docs/architecture.md` first: it lists the hardware units, the crates
(existing and planned) and the main-loop design.

## ARM9 memory map

| Range | Contents |
|---|---|
| `0x0000_0000` | ITCM, 32 KiB, mirrored up to the size set in CP15 (movable in theory, fixed at 0 in practice) |
| DTCM base (CP15) | DTCM, 16 KiB; direct boot puts it at `0x0300_0000`, games usually at `0x027C_0000` or `0x0080_0000` |
| `0x0200_0000` | Main RAM, 4 MiB, mirrored over `0x02xx_xxxx` |
| `0x0300_0000` | Shared WRAM (WRAMCNT: 32 KiB, 16 KiB half, or none) |
| `0x0400_0000` | I/O |
| `0x0500_0000` | Palette RAM (2 KiB, engine A then B), mirrored |
| `0x0600_0000` | VRAM: engine A BG `0x0600`, B BG `0x0620`, A OBJ `0x0640`, B OBJ `0x0660`, LCDC `0x0680` |
| `0x0700_0000` | OAM (2 KiB, A then B) |
| `0x0800_0000` | GBA slot ROM / `0x0A00_0000` GBA slot RAM |
| `0xFFFF_0000` | ARM9 BIOS, 4 KiB used |

Palette, VRAM and OAM ignore 8-bit writes from the ARM9.

## ARM7 memory map

| Range | Contents |
|---|---|
| `0x0000_0000` | ARM7 BIOS, 16 KiB (readable only while executing inside it) |
| `0x0200_0000` | Main RAM |
| `0x0300_0000` | Shared WRAM (the ARM7's share; WRAMCNT 0 → mirrors ARM7 WRAM) |
| `0x0380_0000` | ARM7 WRAM, 64 KiB |
| `0x0400_0000` | I/O; `0x0480_0000` wireless |
| `0x0600_0000` | VRAM C/D when mapped to the ARM7 (MST = 2) |

## I/O (both CPUs unless noted)

| Address | Registers |
|---|---|
| `0x0400_0000..0x0400_006C` | Engine A 2D (ARM9); `0x0400_1000` engine B |
| `0x0400_0004/0006` | DISPSTAT, VCOUNT |
| `0x0400_00B0..0x0400_00E0` | DMA 0–3 (`0x0400_00E0` DMA fill, ARM9) |
| `0x0400_0100..0x0400_0110` | Timers 0–3 |
| `0x0400_0130/0136` | KEYINPUT, EXTKEYIN (ARM7) |
| `0x0400_0180/0184/0188` | IPCSYNC, IPCFIFOCNT, IPCFIFOSEND; `0x0410_0000` IPCFIFORECV |
| `0x0400_01A0..0x0400_01BC` | Cartridge (AUXSPI, ROMCTRL, command, KEY2 seeds) |
| `0x0400_01C0/01C2` | SPI (ARM7) |
| `0x0400_0204` | EXMEMCNT |
| `0x0400_0208/0210/0214` | IME, IE, IF |
| `0x0400_0240..0x0400_0249` | VRAMCNT A–I, WRAMCNT (ARM9); `0x0400_0241` WRAMSTAT (ARM7) |
| `0x0400_0280..0x0400_02BC` | Division and square-root units (ARM9) |
| `0x0400_0300/0304` | POSTFLG, POWCNT1 (ARM9) / POWCNT2 (ARM7) |
| `0x0400_0320..0x0400_06A4` | 3D engine (ARM9) |
| `0x0400_0400..0x0400_051C` | Sound (ARM7) |

## Interrupts

IRQ bits: 0 VBlank, 1 HBlank, 2 VCount, 3–6 timers, 7 RTC (ARM7),
8–11 DMA, 12 keypad, 13 GBA slot, 16 IPC sync, 17 IPC send FIFO empty,
18 IPC receive FIFO not empty, 19 cart transfer done, 20 cart IREQ_MC,
21 GXFIFO (ARM9), 22 hinge (ARM7), 23 SPI (ARM7), 24 Wifi (ARM7).
The BIOS IRQ handler jumps through `[DTCM+0x3FFC]` (ARM9) or
`[0x0380_FFFC]` (ARM7); IntrWait flags live at `[DTCM+0x3FF8]` /
`[0x0380_FFF8]`.

## Where to look things up

Fetch GBATEK once: `curl -sSL https://problemkaputt.de/gbatek.txt -o "$TMPDIR/gbatek.txt"`,
then `grep -n "^DS " gbatek.txt` lists the DS chapters.

| Topic | GBATEK section |
|---|---|
| Memory / I/O maps | "DS Memory Maps", "DS I/O Maps" |
| WRAM / VRAM banking | "DS Memory Control - WRAM", "DS Memory Control - VRAM" |
| CPU / CP15 | "ARM CPU Reference", "ARM CP15 System Control Coprocessor" |
| Interrupts / timers / DMA | "DS Interrupts", "DS Timers", "DS DMA Transfers" |
| IPC / maths | "DS Inter Process Communication (IPC)", "DS Maths" |
| 2D video | "DS Video BG Modes / Control", "DS Video OBJs", "DS Video Extended Palettes" |
| 3D | "DS 3D Overview", "DS 3D Geometry Commands", "DS 3D Rendering", "DS 3D Texture Formats" |
| Sound | "DS Sound", "DS Sound Channels", "DS Sound Capture" |
| Cartridge | "DS Cartridge Header", "DS Cartridge Protocol", "DS Cartridge Backup", "DS Encryption by Gamecode/Idcode (KEY1)" |
| SPI devices | "DS Firmware ...", "DS Touch Screen Controller (TSC)", "DS Power Management Device" |
| BIOS | "BIOS Functions", "BIOS Decompression Functions", "BIOS RAM Usage" |

Reference emulators, to learn from and never paste: `../PX86-NintendoDS`
(ours, C#; its `docs/` and `CLAUDE.md` record many pitfalls), melonDS
(accuracy, 3D, timing), NooDS (compact and readable), DeSmuME (breadth),
Dust (a Rust design). Confirm behaviour in GBATEK, then write it fresh in
idiomatic Rust.
