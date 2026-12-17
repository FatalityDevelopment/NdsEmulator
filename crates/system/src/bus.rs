//! The console's memory and devices, and the two CPUs' views of them.
//!
//! ARM9 map:
//!
//! | Address | Memory |
//! |---|---|
//! | `0x0000_0000` | ITCM, 32 KiB mirrored up to CP15's ITCM size (when enabled) |
//! | DTCM base | DTCM, 16 KiB mirrored over CP15's DTCM size (when enabled) |
//! | `0x0200_0000` | Main RAM, 4 MiB mirrored over `0x02xx_xxxx` |
//! | `0x0300_0000` | Shared WRAM as WRAMCNT gives it to the ARM9 |
//! | `0x0400_0000` | I/O |
//! | `0x0500_0000` | Palettes, 2 KiB mirrored |
//! | `0x0600_0000` | VRAM (see [`Vram`]) |
//! | `0x0700_0000` | OAM, 2 KiB mirrored |
//! | `0x0800_0000` | GBA slot: no cartridge, reads 0xFF |
//! | `0xFFFF_0000` | BIOS |
//!
//! ARM7 map: BIOS (16 KiB) at 0, main RAM, shared WRAM at `0x0300_0000`
//! (ARM7 WRAM when WRAMCNT gives it none), ARM7 WRAM (64 KiB) mirrored over
//! `0x0380_0000`–`0x03FF_FFFF`, I/O, VRAM banks C/D at `0x0600_0000`, the
//! GBA slot.
//!
//! WRAMCNT (`0x0400_0247`, ARM9; the ARM7 reads it as WRAMSTAT at
//! `0x0400_0241`): 0 = all 32 KiB to the ARM9, 1 = second half to the ARM9
//! and first half to the ARM7, 2 = the reverse, 3 = all to the ARM7.
//!
//! The ARM9 ignores byte writes to palettes, VRAM and OAM. DMA cannot see
//! the TCMs.
//!
//! Reference: GBATEK "DS Memory Maps", "DS Memory Control - WRAM",
//! "DS I/O Maps".

use nds_arm::{Bus, Cp15};
use nds_spu::Spu;
use nds_video::{Engine, Gpu3d, Memory, RENDER_LINE, vram::Vram};
use nds_wifi::Wifi;

use crate::{
    cart::Slot,
    debug_output::{self, DebugOutput, port},
    dma::{Dma, Timing},
    ipc::Ipc,
    irq::{Irq, source},
    lcd::{self, Lcd},
    math::Maths,
    memory::{self, read16, read32, write16, write32},
    rtc::Rtc,
    scheduler::{ARM9_CLOCK, Event, Scheduler},
    spi::Spi,
    timers::Timers,
};

/// Main RAM size.
pub const MAIN_RAM_SIZE: usize = 4 << 20;
/// Size of the ARM9 BIOS image.
pub const BIOS9_SIZE: usize = 0x1000;
/// Size of the ARM7 BIOS image.
pub const BIOS7_SIZE: usize = 0x4000;

/// Index of the ARM9 in per-CPU arrays.
pub const ARM9: usize = 0;
/// Index of the ARM7 in per-CPU arrays.
pub const ARM7: usize = 1;

/// Where the ITCM and DTCM are visible.
#[derive(Clone, Copy, Debug, Default)]
struct TcmMap {
    /// Reads below this address go to the ITCM (0: none).
    itcm_read_end: u32,
    /// Writes below this address go to the ITCM.
    itcm_write_end: u32,
    dtcm_base: u32,
    dtcm_size: u32,
    dtcm_read: bool,
    dtcm_write: bool,
}

/// Loads `N` bytes, little-endian.
#[inline]
fn load<const N: usize>(mem: &[u8], offset: usize) -> u32 {
    match N {
        1 => u32::from(mem[offset]),
        2 => u32::from(read16(mem, offset)),
        _ => read32(mem, offset),
    }
}

/// Stores `N` bytes, little-endian.
#[inline]
fn store<const N: usize>(mem: &mut [u8], offset: usize, value: u32) {
    match N {
        1 => mem[offset] = value as u8,
        2 => write16(mem, offset, value as u16),
        _ => write32(mem, offset, value),
    }
}

/// The byte lanes an `N`-byte access at `addr` covers in its word.
#[inline]
fn lanes<const N: usize>(addr: u32) -> u32 {
    let width = match N {
        1 => 0xFF,
        2 => 0xFFFF,
        _ => 0xFFFF_FFFF,
    };
    width << ((addr & 3) * 8)
}

#[inline]
fn merge(old: u32, value: u32, mask: u32) -> u32 {
    (old & !mask) | (value & mask)
}

#[inline]
fn merge16(old: u16, value: u32, mask: u32) -> u16 {
    merge(u32::from(old), value, mask) as u16
}

/// Everything but the CPUs.
pub struct Hardware {
    /// Main RAM.
    pub main_ram: Box<[u8]>,
    /// The 32 KiB of shared WRAM.
    pub shared_wram: Box<[u8]>,
    /// The ARM7's 64 KiB of WRAM.
    pub arm7_wram: Box<[u8]>,
    /// The ARM9's 32 KiB instruction TCM.
    pub itcm: Box<[u8]>,
    /// The ARM9's 16 KiB data TCM.
    pub dtcm: Box<[u8]>,
    /// The ARM9 BIOS.
    pub bios9: Box<[u8]>,
    /// The ARM7 BIOS.
    pub bios7: Box<[u8]>,
    /// Both engines' palettes (engine A at 0, B at 0x400).
    pub palette: Box<[u8]>,
    /// Both engines' OAM (engine A at 0, B at 0x400).
    pub oam: Box<[u8]>,
    /// VRAM.
    pub vram: Vram,
    /// The 2D engines, A and B (registers at `0x0400_0000` and
    /// `0x0400_1000`).
    pub engines: [Engine; 2],
    /// The 3D engine (ARM9 `0x0400_0060`, `0x0400_0320`–`0x0400_06A3`).
    pub gpu3d: Gpu3d,
    /// The sound processor (ARM7 `0x0400_0400`–`0x0400_051F`).
    pub spu: Spu,
    /// The wireless hardware (ARM7, `0x0480_0000`).
    pub wifi: Wifi,
    /// When the sound processor's next sample is due.
    sound_time: u64,
    /// The interrupt controllers.
    pub irq: [Irq; 2],
    /// The event scheduler.
    pub scheduler: Scheduler,
    /// The timers.
    pub timers: [Timers; 2],
    /// The DMA controllers.
    pub dma: [Dma; 2],
    /// IPC.
    pub ipc: Ipc,
    /// The ARM9's maths unit.
    pub maths: Maths,
    /// The cartridge slot.
    pub slot: Slot,
    /// The SPI bus: power manager, firmware, touch screen (ARM7).
    pub spi: Spi,
    /// The real-time clock (ARM7).
    pub rtc: Rtc,
    /// LCD timing.
    pub lcd: Lcd,
    /// KEYINPUT: bits 0–9 A, B, Select, Start, Right, Left, Up, Down, R, L;
    /// 0 = pressed.
    pub keyinput: u16,
    /// EXTKEYIN (ARM7): bit 0 X, 1 Y, 6 pen down (0 = touching), 7 hinge
    /// closed.
    pub extkeyin: u16,
    keycnt: [u16; 2],
    rcnt: u16,
    exmemcnt: u16,
    wramcnt: u8,
    postflg: [u8; 2],
    powcnt1: u16,
    powcnt2: u16,
    /// The ARM7 asked to halt through HALTCNT; the run loop applies it.
    pub(crate) halt7: bool,
    /// The emulator debug ports' text (`0x04FF_FA00`).
    pub debug_output: DebugOutput,
    /// The time the running CPU's batch of instructions started at.
    pub(crate) run_start: u64,
    /// The running CPU touched I/O: its batch ends after the instruction,
    /// so the run loop sees new interrupt lines and halts.
    pub(crate) io_touched: bool,
    tcm: TcmMap,
    /// A DMA transfer is running (it cannot see the TCMs).
    dma_active: bool,
    /// Shared WRAM as (offset, mask) for each CPU; `None` = not mapped.
    wram_map: [Option<(usize, usize)>; 2],
}

impl Default for Hardware {
    fn default() -> Self {
        Self::new()
    }
}

impl Hardware {
    /// Powered-on hardware with zeroed memories and the BIOS stubs.
    #[must_use]
    pub fn new() -> Self {
        let mut hw = Self {
            main_ram: memory::zeroed(MAIN_RAM_SIZE),
            shared_wram: memory::zeroed(0x8000),
            arm7_wram: memory::zeroed(0x1_0000),
            itcm: memory::zeroed(0x8000),
            dtcm: memory::zeroed(0x4000),
            bios9: crate::bios::arm9_stub(),
            bios7: crate::bios::arm7_stub(),
            palette: memory::zeroed(0x800),
            oam: memory::zeroed(0x800),
            vram: Vram::new(),
            engines: [Engine::new(true), Engine::new(false)],
            gpu3d: Gpu3d::new(),
            spu: Spu::new(),
            wifi: Wifi::new(),
            sound_time: SOUND_CYCLES,
            irq: [Irq::default(), Irq::default()],
            scheduler: Scheduler::new(),
            timers: [Timers::new(false), Timers::new(true)],
            dma: [Dma::new(false), Dma::new(true)],
            ipc: Ipc::default(),
            maths: Maths::default(),
            slot: Slot::default(),
            spi: Spi::default(),
            rtc: Rtc::new(),
            lcd: Lcd::default(),
            keyinput: 0x03FF,
            extkeyin: 0x007F,
            keycnt: [0; 2],
            rcnt: 0,
            exmemcnt: 0,
            wramcnt: 0,
            postflg: [0; 2],
            powcnt1: 0,
            powcnt2: 0,
            halt7: false,
            debug_output: DebugOutput::default(),
            run_start: 0,
            io_touched: false,
            tcm: TcmMap::default(),
            dma_active: false,
            wram_map: [None; 2],
        };
        hw.set_wramcnt(0);
        hw.scheduler.schedule(Event::HBlank, lcd::HBLANK_START);
        hw.scheduler.schedule(Event::LineEnd, lcd::LINE_CYCLES);
        hw.scheduler.schedule(Event::Sound, SOUND_CYCLES * SOUND_BATCH);
        hw
    }

    /// Rebuilds the TCM mapping from CP15.
    pub fn map_tcm(&mut self, cp15: &Cp15) {
        let itcm_end = if cp15.itcm_enabled() { cp15.itcm_size() } else { 0 };
        self.tcm = TcmMap {
            itcm_read_end: if cp15.itcm_load_mode() { 0 } else { itcm_end },
            itcm_write_end: itcm_end,
            dtcm_base: cp15.dtcm_base(),
            dtcm_size: cp15.dtcm_size(),
            dtcm_read: cp15.dtcm_enabled() && !cp15.dtcm_load_mode(),
            dtcm_write: cp15.dtcm_enabled(),
        };
    }

    /// WRAMCNT.
    #[must_use]
    pub fn wramcnt(&self) -> u8 {
        self.wramcnt
    }

    /// Writes WRAMCNT.
    pub fn set_wramcnt(&mut self, value: u8) {
        self.wramcnt = value & 3;
        self.wram_map = match self.wramcnt {
            0 => [Some((0, 0x7FFF)), None],
            1 => [Some((0x4000, 0x3FFF)), Some((0, 0x3FFF))],
            2 => [Some((0, 0x3FFF)), Some((0x4000, 0x3FFF))],
            _ => [None, Some((0, 0x7FFF))],
        };
    }

    /// POWCNT1.
    #[must_use]
    pub fn powcnt1(&self) -> u16 {
        self.powcnt1
    }

    /// Puts the pen on the bottom screen at a pixel, or lifts it
    /// (EXTKEYIN bit 6 and the touch screen controller).
    pub fn set_pen(&mut self, pen: Option<(u8, u8)>) {
        self.spi.touch.pen = pen.map(|(x, y)| (x, y.min(191)));
        self.extkeyin = (self.extkeyin & !0x40) | if pen.is_some() { 0 } else { 0x40 };
    }

    /// Sets the pressed keys: KEYINPUT bits 0–9 and EXTKEYIN bits 0–1 (X,
    /// Y), active low as the hardware has them. Raises keypad IRQs.
    pub fn set_keys(&mut self, keyinput: u16, extkeyin: u16) {
        self.keyinput = keyinput & 0x03FF;
        self.extkeyin = (self.extkeyin & !0x03) | (extkeyin & 0x03);
        self.check_keypad_irq(ARM9);
        self.check_keypad_irq(ARM7);
    }

    fn check_keypad_irq(&mut self, cpu: usize) {
        let control = self.keycnt[cpu];
        if control & (1 << 14) == 0 {
            return;
        }
        let selected = control & 0x03FF;
        let pressed = !self.keyinput & 0x03FF & selected;
        let fire = if control & (1 << 15) != 0 { pressed == selected } else { pressed != 0 };
        if fire {
            self.irq[cpu].request(source::KEYPAD);
        }
    }

    // ── Events ──────────────────────────────────────────────────────────

    /// Moves the clock on by `cycles` with the CPUs stopped, handling the
    /// events that fall due (for tests and tools that drive the hardware
    /// directly).
    pub fn advance(&mut self, cycles: u64) {
        let end = self.scheduler.now() + cycles;
        loop {
            // Event by event, so those an event schedules can fall due too.
            let next = self.scheduler.next_time().min(end);
            self.scheduler.set_now(next);
            while let Some((time, event)) = self.scheduler.pop_due(next) {
                self.handle_event(event, time);
            }
            if next == end {
                break;
            }
        }
    }

    /// Handles a scheduler event due at `time`.
    pub(crate) fn handle_event(&mut self, event: Event, time: u64) {
        match event {
            Event::HBlank => {
                self.lcd.hblank = true;
                if self.lcd.vcount < lcd::VISIBLE_LINES {
                    self.render_line(usize::from(self.lcd.vcount));
                }
                for cpu in [ARM9, ARM7] {
                    if self.lcd.dispstat[cpu] & (1 << 4) != 0 {
                        self.irq[cpu].request(source::HBLANK);
                    }
                }
                if self.lcd.vcount < lcd::VISIBLE_LINES {
                    self.trigger_dma(ARM9, Timing::HBlank);
                }
                self.scheduler.schedule(Event::HBlank, time + lcd::LINE_CYCLES);
            }
            Event::LineEnd => {
                self.lcd.hblank = false;
                self.lcd.vcount = (self.lcd.vcount + 1) % lcd::LINES;
                if self.lcd.vcount == lcd::VISIBLE_LINES {
                    self.lcd.frames += 1;
                    self.engines.iter_mut().for_each(Engine::vblank);
                    self.gpu3d.vblank();
                    self.run_geometry_dma();
                    for cpu in [ARM9, ARM7] {
                        if self.lcd.dispstat[cpu] & (1 << 3) != 0 {
                            self.irq[cpu].request(source::VBLANK);
                        }
                        self.trigger_dma(cpu, Timing::VBlank);
                    }
                } else if self.lcd.vcount == RENDER_LINE {
                    // POWCNT1 bits 2 and 3 power the rendering and geometry
                    // engines.
                    self.gpu3d.render(&self.vram, self.powcnt1 & 0xC == 0xC);
                }
                self.check_gxfifo_irq();
                for cpu in [ARM9, ARM7] {
                    if self.lcd.dispstat[cpu] & (1 << 5) != 0
                        && self.lcd.vcount == self.lcd.vcount_setting(cpu)
                    {
                        self.irq[cpu].request(source::VCOUNT);
                    }
                }
                self.scheduler.schedule(Event::LineEnd, time + lcd::LINE_CYCLES);
            }
            Event::Timer9(n) => {
                let bits = self.timers[ARM9].overflow(n.into(), time, &mut self.scheduler);
                self.irq[ARM9].request(bits);
            }
            Event::Timer7(n) => {
                let bits = self.timers[ARM7].overflow(n.into(), time, &mut self.scheduler);
                self.irq[ARM7].request(bits);
            }
            Event::CartWord => {
                self.slot.word_ready();
                self.run_cartridge_dma();
            }
            Event::Sound => {
                self.sync_sound(time);
                self.scheduler.schedule(Event::Sound, time + SOUND_CYCLES * SOUND_BATCH);
            }
        }
    }

    // ── Video ───────────────────────────────────────────────────────────

    /// Draws visible line `line` on both engines. POWCNT1 bit 0 powers the
    /// LCDs, bits 1 and 9 the engines.
    fn render_line(&mut self, line: usize) {
        let lcd_on = self.powcnt1 & 1 != 0;
        for (i, engine) in self.engines.iter_mut().enumerate() {
            let powered = lcd_on && self.powcnt1 & [1 << 1, 1 << 9][i] != 0;
            let half = i * 0x400..(i + 1) * 0x400;
            let memory = Memory {
                vram: &self.vram,
                palette: &self.palette[half.clone()],
                oam: &self.oam[half],
                gpu3d: (i == 0).then_some(&self.gpu3d),
            };
            engine.render_line(line, powered, &memory);
        }
    }

    /// The top and bottom screens' pictures (POWCNT1 bit 15 puts engine A
    /// on top), 256×192 `0xFFRRGGBB` pixels each.
    #[must_use]
    pub fn screens(&self) -> [&[u32]; 2] {
        let [a, b] = &self.engines;
        if self.powcnt1 & (1 << 15) != 0 {
            [a.framebuffer(), b.framebuffer()]
        } else {
            [b.framebuffer(), a.framebuffer()]
        }
    }

    // ── Sound ───────────────────────────────────────────────────────────

    /// Makes the sound samples due by `now`. Samples are made in batches
    /// (an event every [`SOUND_BATCH`] samples) and before every access to
    /// the sound registers, so the registers read as if made on time.
    pub(crate) fn sync_sound(&mut self, now: u64) {
        // POWCNT2 bit 0 powers the speakers.
        let powered = self.powcnt2 & 1 != 0;
        while self.sound_time <= now {
            let (spu, mut memory) = self.sound();
            spu.sample(powered, &mut memory);
            self.sound_time += SOUND_CYCLES;
        }
    }

    /// The sound processor and the memory it reads and captures into.
    fn sound(&mut self) -> (&mut Spu, SoundMemory<'_>) {
        let memory = SoundMemory {
            bios7: &self.bios7,
            main_ram: &mut self.main_ram,
            shared_wram: &mut self.shared_wram,
            arm7_wram: &mut self.arm7_wram,
            vram: &mut self.vram,
            wram: self.wram_map[ARM7],
        };
        (&mut self.spu, memory)
    }

    // ── DMA ─────────────────────────────────────────────────────────────

    fn trigger_dma(&mut self, cpu: usize, timing: Timing) {
        let waiting = self.dma[cpu].waiting_for(timing);
        for n in 0..4 {
            if waiting & (1 << n) != 0 {
                self.run_dma(cpu, n);
            }
        }
    }

    /// Runs one start of channel `n` of CPU `cpu`.
    fn run_dma(&mut self, cpu: usize, n: usize) {
        let timing = self.dma[cpu].timing(n);
        let channel = self.dma[cpu].channels[n];
        // A geometry FIFO transfer moves its count 112 words at a time.
        let (count, last) = if timing == Timing::GeometryFifo {
            (channel.remaining.min(112), channel.remaining <= 112)
        } else {
            (self.dma[cpu].count(n), true)
        };
        let control = channel.control;
        let wide = control & (1 << 26) != 0;
        let unit = if wide { 4 } else { 2 };
        let step = |ctrl: u32| -> u32 {
            match ctrl & 3 {
                0 | 3 => unit,
                1 => unit.wrapping_neg(),
                _ => 0,
            }
        };
        let (src_step, dst_step) = (step(control >> 23), step(control >> 21));
        let (mut src, mut dst) = (channel.src, channel.dst);
        self.dma_active = true;
        for _ in 0..count {
            if wide {
                let value = self.read_for::<4>(cpu, src & !3);
                self.write_for::<4>(cpu, dst & !3, value);
            } else {
                let value = self.read_for::<2>(cpu, src & !1);
                self.write_for::<2>(cpu, dst & !1, value);
            }
            src = src.wrapping_add(src_step);
            dst = dst.wrapping_add(dst_step);
        }
        self.dma_active = false;
        let dest_mask = self.dma[cpu].dest_mask(n);
        let ch = &mut self.dma[cpu].channels[n];
        ch.src = src;
        ch.dst = if (control >> 21) & 3 == 3 { ch.dest & dest_mask } else { dst };
        if timing == Timing::GeometryFifo {
            ch.remaining -= count;
            if !last {
                return;
            }
            ch.control &= !(1 << 31);
        } else if control & (1 << 25) == 0 || timing == Timing::Immediate {
            ch.control &= !(1 << 31);
        }
        if control & (1 << 30) != 0 {
            self.irq[cpu].request(source::dma(n));
        }
    }

    /// Feeds the geometry FIFO from GXFIFO DMA while it is less than half
    /// full. Every start moves words or ends the channel, so this ends.
    fn run_geometry_dma(&mut self) {
        if self.dma_active {
            return;
        }
        while self.gpu3d.wants_data() {
            let waiting = self.dma[ARM9].waiting_for(Timing::GeometryFifo);
            let Some(n) = (0..4).find(|n| waiting & (1 << n) != 0) else { break };
            self.run_dma(ARM9, n);
        }
        self.check_gxfifo_irq();
    }

    /// Raises the GXFIFO IRQ while its condition holds.
    fn check_gxfifo_irq(&mut self) {
        if self.gpu3d.irq() {
            self.irq[ARM9].request(source::GXFIFO);
        }
    }

    /// Feeds the cartridge's ready words to the owner's cartridge DMA.
    fn run_cartridge_dma(&mut self) {
        let cpu = self.slot_owner();
        // Each start moves the channel's count of words; stop when the card
        // or the channel is done (bounded by the largest transfer).
        for _ in 0..0x1000 {
            if !self.slot.data_ready() {
                break;
            }
            let waiting = self.dma[cpu].waiting_for(Timing::Cartridge);
            let Some(n) = (0..4).find(|n| waiting & (1 << n) != 0) else { break };
            self.run_dma(cpu, n);
        }
    }

    /// Which CPU the DS slot belongs to (EXMEMCNT bit 11).
    fn slot_owner(&self) -> usize {
        if self.exmemcnt & (1 << 11) != 0 { ARM7 } else { ARM9 }
    }

    fn read_card_data(&mut self) -> u32 {
        let (value, done) = self.slot.read_data();
        if done {
            if self.slot.spi_control & (1 << 14) != 0 {
                let owner = self.slot_owner();
                self.irq[owner].request(1 << 19);
            }
        } else if self.scheduler.time_of(Event::CartWord).is_none() {
            self.scheduler.schedule_in(Event::CartWord, self.slot.word_delay());
        }
        value
    }

    // ── Memory access ───────────────────────────────────────────────────

    #[inline]
    fn read_for<const N: usize>(&mut self, cpu: usize, addr: u32) -> u32 {
        if cpu == ARM9 { self.read9::<N>(addr) } else { self.read7::<N>(addr) }
    }

    #[inline]
    fn write_for<const N: usize>(&mut self, cpu: usize, addr: u32, value: u32) {
        if cpu == ARM9 { self.write9::<N>(addr, value) } else { self.write7::<N>(addr, value) }
    }

    /// An ARM9 read of `N` bytes from an aligned address. The TCMs and
    /// main RAM are inlined into the CPU; the rest is a call.
    #[inline(always)]
    pub fn read9<const N: usize>(&mut self, addr: u32) -> u32 {
        if !self.dma_active {
            if addr < self.tcm.itcm_read_end {
                return load::<N>(&self.itcm, (addr & 0x7FFF) as usize);
            }
            let offset = addr.wrapping_sub(self.tcm.dtcm_base);
            if self.tcm.dtcm_read && offset < self.tcm.dtcm_size {
                return load::<N>(&self.dtcm, (offset & 0x3FFF) as usize);
            }
        }
        if addr >> 24 == 0x02 {
            return load::<N>(&self.main_ram, (addr & 0x3F_FFFF) as usize);
        }
        self.read9_slow::<N>(addr)
    }

    /// [`Hardware::read9`] past the TCMs and main RAM.
    #[inline(never)]
    fn read9_slow<const N: usize>(&mut self, addr: u32) -> u32 {
        match addr >> 24 {
            0x03 => match self.wram_map[ARM9] {
                Some((base, mask)) => load::<N>(&self.shared_wram, base + (addr as usize & mask)),
                None => 0,
            },
            0x04 => self.io_read::<N>(ARM9, addr),
            0x05 => load::<N>(&self.palette, (addr & 0x7FF) as usize),
            0x06 => match N {
                1 => self.vram.cpu_read8(addr, false).into(),
                2 => self.vram.cpu_read16(addr, false).into(),
                _ => self.vram.cpu_read32(addr, false),
            },
            0x07 => load::<N>(&self.oam, (addr & 0x7FF) as usize),
            0x08..=0x0A => lanes::<N>(0),
            0xFF if addr >= 0xFFFF_0000 => load::<N>(&self.bios9, (addr & 0xFFF) as usize),
            _ => 0,
        }
    }

    /// An ARM9 write of `N` bytes to an aligned address. The TCMs and
    /// main RAM are inlined into the CPU; the rest is a call.
    #[inline(always)]
    pub fn write9<const N: usize>(&mut self, addr: u32, value: u32) {
        if !self.dma_active {
            if addr < self.tcm.itcm_write_end {
                store::<N>(&mut self.itcm, (addr & 0x7FFF) as usize, value);
                return;
            }
            let offset = addr.wrapping_sub(self.tcm.dtcm_base);
            if self.tcm.dtcm_write && offset < self.tcm.dtcm_size {
                store::<N>(&mut self.dtcm, (offset & 0x3FFF) as usize, value);
                return;
            }
        }
        if addr >> 24 == 0x02 {
            store::<N>(&mut self.main_ram, (addr & 0x3F_FFFF) as usize, value);
            return;
        }
        self.write9_slow::<N>(addr, value);
    }

    /// [`Hardware::write9`] past the TCMs and main RAM.
    #[inline(never)]
    fn write9_slow<const N: usize>(&mut self, addr: u32, value: u32) {
        match addr >> 24 {
            0x03 => {
                if let Some((base, mask)) = self.wram_map[ARM9] {
                    store::<N>(&mut self.shared_wram, base + (addr as usize & mask), value);
                }
            }
            0x04 => self.io_write::<N>(ARM9, addr, value),
            // Byte writes to palettes, VRAM and OAM are ignored.
            0x05 if N > 1 => store::<N>(&mut self.palette, (addr & 0x7FF) as usize, value),
            0x06 if N == 2 => self.vram.cpu_write16(addr, false, value as u16),
            0x06 if N == 4 => self.vram.cpu_write32(addr, false, value),
            0x07 if N > 1 => store::<N>(&mut self.oam, (addr & 0x7FF) as usize, value),
            _ => {}
        }
    }

    /// An ARM7 read of `N` bytes from an aligned address. Main RAM and
    /// ARM7 WRAM are inlined into the CPU; the rest is a call.
    #[inline(always)]
    pub fn read7<const N: usize>(&mut self, addr: u32) -> u32 {
        match addr >> 23 {
            0x04..=0x05 => load::<N>(&self.main_ram, (addr & 0x3F_FFFF) as usize),
            0x07 => load::<N>(&self.arm7_wram, (addr & 0xFFFF) as usize),
            _ => self.read7_slow::<N>(addr),
        }
    }

    /// [`Hardware::read7`] past main RAM and ARM7 WRAM.
    #[inline(never)]
    fn read7_slow<const N: usize>(&mut self, addr: u32) -> u32 {
        match addr >> 23 {
            0x00 if addr < BIOS7_SIZE as u32 => load::<N>(&self.bios7, addr as usize),
            0x06 => match self.wram_map[ARM7] {
                Some((base, mask)) => load::<N>(&self.shared_wram, base + (addr as usize & mask)),
                None => load::<N>(&self.arm7_wram, (addr & 0xFFFF) as usize),
            },
            0x08 => self.io_read::<N>(ARM7, addr),
            0x09 if addr >= port::ID => self.io_read::<N>(ARM7, addr),
            0x0C..=0x0D => match N {
                1 => self.vram.cpu_read8(addr, true).into(),
                2 => self.vram.cpu_read16(addr, true).into(),
                _ => self.vram.cpu_read32(addr, true),
            },
            0x09 => self.wifi_read::<N>(addr),
            0x10..=0x13 => lanes::<N>(0),
            _ => 0,
        }
    }

    /// An ARM7 write of `N` bytes to an aligned address. Main RAM and
    /// ARM7 WRAM are inlined into the CPU; the rest is a call.
    #[inline(always)]
    pub fn write7<const N: usize>(&mut self, addr: u32, value: u32) {
        match addr >> 23 {
            0x04..=0x05 => store::<N>(&mut self.main_ram, (addr & 0x3F_FFFF) as usize, value),
            0x07 => store::<N>(&mut self.arm7_wram, (addr & 0xFFFF) as usize, value),
            _ => self.write7_slow::<N>(addr, value),
        }
    }

    /// [`Hardware::write7`] past main RAM and ARM7 WRAM.
    #[inline(never)]
    fn write7_slow<const N: usize>(&mut self, addr: u32, value: u32) {
        match addr >> 23 {
            0x06 => match self.wram_map[ARM7] {
                Some((base, mask)) => {
                    store::<N>(&mut self.shared_wram, base + (addr as usize & mask), value);
                }
                None => store::<N>(&mut self.arm7_wram, (addr & 0xFFFF) as usize, value),
            },
            0x08 => self.io_write::<N>(ARM7, addr, value),
            0x09 if addr >= port::ID => self.io_write::<N>(ARM7, addr, value),
            0x0C..=0x0D => match N {
                1 => self.vram.cpu_write8(addr, true, value as u8),
                2 => self.vram.cpu_write16(addr, true, value as u16),
                _ => self.vram.cpu_write32(addr, true, value),
            },
            0x09 => self.wifi_write::<N>(addr, value),
            _ => {}
        }
    }

    // ── Wifi ────────────────────────────────────────────────────────────

    /// Emulated time in microseconds, the wifi counter's clock.
    fn now_us(&self) -> u64 {
        (u128::from(self.scheduler.now()) * 1_000_000 / u128::from(ARM9_CLOCK)) as u64
    }

    /// An ARM7 read of `N` bytes from the wireless hardware.
    fn wifi_read<const N: usize>(&mut self, addr: u32) -> u32 {
        let now = self.now_us();
        let low = u32::from(self.wifi.read16(addr, now));
        match N {
            1 => (low >> ((addr & 1) * 8)) & 0xFF,
            2 => low,
            _ => low | u32::from(self.wifi.read16(addr + 2, now)) << 16,
        }
    }

    /// An ARM7 write of `N` bytes to the wireless hardware (byte writes
    /// are ignored, as on hardware).
    fn wifi_write<const N: usize>(&mut self, addr: u32, value: u32) {
        let now = self.now_us();
        match N {
            1 => return,
            2 => self.wifi.write16(addr, value as u16, now),
            _ => {
                self.wifi.write16(addr, value as u16, now);
                self.wifi.write16(addr + 2, (value >> 16) as u16, now);
            }
        }
        if self.wifi.irq() {
            self.irq[ARM7].request(1 << 24);
        }
    }

    // ── Debug ports ─────────────────────────────────────────────────────

    /// CPU `cpu`'s clock cycles so far (the ARM7 runs at half the ARM9's
    /// clock).
    pub(crate) fn cpu_clocks(&self, cpu: usize) -> u64 {
        let now = self.scheduler.now();
        if cpu == ARM9 { now } else { now / 2 }
    }

    /// A write to the debug ports (see [`debug_output`]). The string ports
    /// take a whole word: the string's address.
    fn debug_port_write(&mut self, cpu: usize, addr: u32, value: u32, mask: u32) {
        let frame = self.lcd.frames;
        if addr == port::CHAR {
            let byte = (value >> (mask.trailing_zeros() & !7)) as u8;
            self.debug_output.print(cpu, frame, &char::from(byte).to_string());
            return;
        }
        if mask != 0xFFFF_FFFF {
            return;
        }
        let text = debug_output::read_string(|at| self.peek8(cpu, at), value);
        match addr {
            port::STRING => self.debug_output.print(cpu, frame, &text),
            port::STRING_PARAMS => self.debug_output.print_later(cpu, text),
            port::STRING_LINE => self.debug_output.print_later(cpu, text + "\n"),
            _ => {}
        }
    }

    /// A byte of CPU `cpu`'s memory, read without side effects: I/O reads
    /// as 0.
    fn peek8(&mut self, cpu: usize, addr: u32) -> u8 {
        if addr >> 24 == 0x04 {
            0
        } else if cpu == ARM9 {
            self.read9::<1>(addr) as u8
        } else {
            self.read7::<1>(addr) as u8
        }
    }

    // ── I/O ─────────────────────────────────────────────────────────────

    fn io_read<const N: usize>(&mut self, cpu: usize, addr: u32) -> u32 {
        self.io_touched = true;
        let word = self.io_read32(cpu, addr & !3);
        let value = word >> ((addr & 3) * 8);
        match N {
            1 => value & 0xFF,
            2 => value & 0xFFFF,
            _ => value,
        }
    }

    fn io_write<const N: usize>(&mut self, cpu: usize, addr: u32, value: u32) {
        self.io_touched = true;
        let shift = (addr & 3) * 8;
        self.io_write32(cpu, addr & !3, value << shift, lanes::<N>(addr));
    }

    /// Reads the I/O word at `addr` (word-aligned) as CPU `cpu`.
    fn io_read32(&mut self, cpu: usize, addr: u32) -> u32 {
        let arm9 = cpu == ARM9;
        match addr {
            port::ID..=0x04FF_FA0C => DebugOutput::id_word(addr - port::ID),
            port::CLOCKS => self.cpu_clocks(cpu) as u32,
            0x04FF_FA24 => (self.cpu_clocks(cpu) >> 32) as u32,
            0x0400_0004 => u32::from(self.lcd.status(cpu)) | u32::from(self.lcd.vcount) << 16,
            0x0400_0060 if arm9 => self.gpu3d.disp3dcnt().into(),
            0x0400_0000..=0x0400_006C if arm9 => self.engines[0].read32(addr),
            0x0400_0320..=0x0400_06A0 if arm9 => self.gpu3d.read32(addr & 0xFFF),
            0x0400_1000..=0x0400_106C if arm9 => self.engines[1].read32(addr),
            0x0400_00B0..=0x0400_00DC => {
                let (n, reg) = (((addr - 0x0400_00B0) / 12) as usize, (addr - 0x0400_00B0) % 12);
                let ch = &self.dma[cpu].channels[n];
                match reg {
                    0 => ch.source,
                    4 => ch.dest,
                    _ => ch.control,
                }
            }
            0x0400_00E0..=0x0400_00EC if arm9 => self.dma[ARM9].fill[((addr >> 2) & 3) as usize],
            0x0400_0100..=0x0400_010C => {
                let n = ((addr >> 2) & 3) as usize;
                let now = self.scheduler.now();
                let timers = &self.timers[cpu];
                u32::from(timers.counter(n, now)) | u32::from(timers.control(n)) << 16
            }
            0x0400_0130 => u32::from(self.keyinput) | u32::from(self.keycnt[cpu]) << 16,
            0x0400_0134 if !arm9 => u32::from(self.rcnt) | u32::from(self.extkeyin) << 16,
            0x0400_0138 if !arm9 => self.rtc.read().into(),
            0x0400_0180 => self.ipc.sync(cpu).into(),
            0x0400_0184 => self.ipc.control(cpu).into(),
            0x0400_01A0 => u32::from(self.slot.spi_control) | u32::from(self.slot.spi_data) << 16,
            0x0400_01A4 => self.slot.rom_control,
            0x0400_01A8 => {
                u32::from_le_bytes(self.slot.command[0..4].try_into().unwrap_or_default())
            }
            0x0400_01AC => {
                u32::from_le_bytes(self.slot.command[4..8].try_into().unwrap_or_default())
            }
            0x0400_01C0 if !arm9 => {
                u32::from(self.spi.control()) | u32::from(self.spi.data()) << 16
            }
            0x0400_0204 => {
                // One register: the ARM7 owns bits 0–6 (its GBA slot
                // timing), the ARM9 the rest; bit 13 always reads 1.
                u32::from(self.exmemcnt | 1 << 13)
            }
            0x0400_0208 => self.irq[cpu].ime,
            0x0400_0210 => self.irq[cpu].ie,
            0x0400_0214 => self.irq[cpu].flags,
            0x0400_0240 if arm9 => u32::from_le_bytes([
                self.vram.control(0),
                self.vram.control(1),
                self.vram.control(2),
                self.vram.control(3),
            ]),
            0x0400_0244 if arm9 => u32::from_le_bytes([
                self.vram.control(4),
                self.vram.control(5),
                self.vram.control(6),
                self.wramcnt,
            ]),
            0x0400_0248 if arm9 => {
                u32::from(self.vram.control(7)) | u32::from(self.vram.control(8)) << 8
            }
            0x0400_0240 => u32::from(self.vram.arm7_status()) | u32::from(self.wramcnt) << 8,
            0x0400_0280 if arm9 => self.maths.div_control.into(),
            0x0400_0290 if arm9 => self.maths.numerator as u32,
            0x0400_0294 if arm9 => (self.maths.numerator >> 32) as u32,
            0x0400_0298 if arm9 => self.maths.denominator as u32,
            0x0400_029C if arm9 => (self.maths.denominator >> 32) as u32,
            0x0400_02A0 if arm9 => self.maths.quotient as u32,
            0x0400_02A4 if arm9 => (self.maths.quotient >> 32) as u32,
            0x0400_02A8 if arm9 => self.maths.remainder as u32,
            0x0400_02AC if arm9 => (self.maths.remainder >> 32) as u32,
            0x0400_02B0 if arm9 => self.maths.sqrt_control.into(),
            0x0400_02B4 if arm9 => self.maths.sqrt_result,
            0x0400_02B8 if arm9 => self.maths.sqrt_param as u32,
            0x0400_02BC if arm9 => (self.maths.sqrt_param >> 32) as u32,
            0x0400_0300 => u32::from(self.postflg[cpu]),
            0x0400_0304 => u32::from(if arm9 { self.powcnt1 } else { self.powcnt2 }),
            0x0400_0400..=0x0400_051C if !arm9 => {
                self.sync_sound(self.scheduler.now());
                self.spu.read32(addr - 0x0400_0400)
            }
            0x0410_0000 => {
                let (value, irq) = self.ipc.receive(cpu);
                self.raise_ipc(irq);
                value
            }
            0x0410_0010 => self.read_card_data(),
            _ => 0,
        }
    }

    /// Writes the bytes of `value` selected by `mask` to the I/O word at
    /// `addr` (word-aligned) as CPU `cpu`.
    fn io_write32(&mut self, cpu: usize, addr: u32, value: u32, mask: u32) {
        let arm9 = cpu == ARM9;
        let low = mask & 0xFFFF != 0;
        let high = mask & 0xFFFF_0000 != 0;
        match addr {
            port::STRING..=port::CHAR => self.debug_port_write(cpu, addr, value, mask),
            0x0400_0004 => {
                if low {
                    let status = merge16(self.lcd.dispstat[cpu], value, mask);
                    self.lcd.set_status(cpu, status);
                }
            }
            0x0400_0060 if arm9 => self.gpu3d.set_disp3dcnt(value as u16, mask as u16),
            0x0400_0000..=0x0400_006C if arm9 => self.engines[0].write32(addr, value, mask),
            0x0400_0320..=0x0400_06A0 if arm9 => {
                self.gpu3d.write32(addr & 0xFFF, value, mask);
                self.check_gxfifo_irq();
            }
            0x0400_1000..=0x0400_106C if arm9 => self.engines[1].write32(addr, value, mask),
            0x0400_00B0..=0x0400_00DC => {
                let (n, reg) = (((addr - 0x0400_00B0) / 12) as usize, (addr - 0x0400_00B0) % 12);
                let ch = &mut self.dma[cpu].channels[n];
                match reg {
                    0 => ch.source = merge(ch.source, value, mask),
                    4 => ch.dest = merge(ch.dest, value, mask),
                    _ => {
                        let control = merge(ch.control, value, mask);
                        if self.dma[cpu].set_control(n, control) {
                            self.run_dma(cpu, n);
                        } else {
                            match self.dma[cpu].timing(n) {
                                Timing::Cartridge => self.run_cartridge_dma(),
                                Timing::GeometryFifo if arm9 => self.run_geometry_dma(),
                                _ => {}
                            }
                        }
                    }
                }
            }
            0x0400_00E0..=0x0400_00EC if arm9 => {
                let fill = &mut self.dma[ARM9].fill[((addr >> 2) & 3) as usize];
                *fill = merge(*fill, value, mask);
            }
            0x0400_0100..=0x0400_010C => {
                let n = ((addr >> 2) & 3) as usize;
                if low {
                    self.timers[cpu].set_reload(n, value as u16);
                }
                if high {
                    let control = merge16(self.timers[cpu].control(n), value >> 16, mask >> 16);
                    self.timers[cpu].set_control(n, control, &mut self.scheduler);
                }
            }
            0x0400_0130 => {
                if high {
                    self.keycnt[cpu] = merge16(self.keycnt[cpu], value >> 16, mask >> 16) & 0xC3FF;
                    self.check_keypad_irq(cpu);
                }
            }
            0x0400_0134 if !arm9 => {
                if low {
                    self.rcnt = merge16(self.rcnt, value, mask);
                }
            }
            0x0400_0138 if !arm9 => {
                if low {
                    let pins = merge16(self.rtc.read(), value, mask);
                    self.rtc.write(pins, self.scheduler.now());
                }
            }
            0x0400_01C0 if !arm9 => {
                if low {
                    self.spi.set_control(merge16(self.spi.control(), value, mask));
                }
                if mask & 0x00FF_0000 != 0 && self.spi.transfer((value >> 16) as u8) {
                    self.irq[ARM7].request(source::SPI);
                }
            }
            0x0400_0180 => {
                if low {
                    let sync = merge16(self.ipc.sync(cpu), value, mask);
                    let irq = self.ipc.set_sync(cpu, sync);
                    self.raise_ipc(irq);
                }
            }
            0x0400_0184 => {
                if low {
                    let control = merge16(self.ipc.control(cpu), value, mask);
                    let irq = self.ipc.set_control(cpu, control);
                    self.raise_ipc(irq);
                }
            }
            0x0400_0188 => {
                let irq = self.ipc.send(cpu, value & mask);
                self.raise_ipc(irq);
            }
            0x0400_01A0 => {
                if low {
                    self.slot.set_spi_control(merge16(self.slot.spi_control, value, mask));
                }
                if mask & 0x00FF_0000 != 0 {
                    self.slot.spi_transfer((value >> 16) as u8, self.scheduler.now());
                }
            }
            0x0400_01A4 => {
                let control = merge(self.slot.rom_control, value, mask);
                match self.slot.set_rom_control(control) {
                    Some(delay) => self.scheduler.schedule_in(Event::CartWord, delay),
                    None => self.scheduler.cancel(Event::CartWord),
                }
            }
            0x0400_01A8 | 0x0400_01AC => {
                let at = (addr & 4) as usize;
                for i in 0..4 {
                    if mask & (0xFF << (i * 8)) != 0 {
                        self.slot.command[at + i] = (value >> (i * 8)) as u8;
                    }
                }
            }
            0x0400_0204 => {
                if low {
                    let old = u32::from(self.exmemcnt);
                    let writable = if arm9 { 0xFF80 } else { 0x7F };
                    self.exmemcnt = merge(old, value, mask & writable) as u16;
                }
            }
            0x0400_0208 => self.irq[cpu].ime = merge(self.irq[cpu].ime, value, mask) & 1,
            0x0400_0210 => self.irq[cpu].ie = merge(self.irq[cpu].ie, value, mask),
            0x0400_0214 => self.irq[cpu].acknowledge(value & mask),
            0x0400_0240..=0x0400_0248 if arm9 => {
                for i in 0..4u32 {
                    if mask & (0xFF << (i * 8)) == 0 {
                        continue;
                    }
                    let byte = (value >> (i * 8)) as u8;
                    match addr - 0x0400_0240 + i {
                        7 => self.set_wramcnt(byte),
                        bank @ 0..=6 => self.vram.set_control(bank as usize, byte),
                        bank @ 8..=9 => self.vram.set_control(bank as usize - 1, byte),
                        _ => {}
                    }
                }
            }
            0x0400_0280..=0x0400_02BC if arm9 => self.write_maths(addr, value, mask),
            0x0400_0300 => {
                if mask & 0xFF != 0 {
                    // POSTFLG bit 0 can only be set; the ARM9's bit 1 is plain.
                    let byte = value as u8;
                    let old = self.postflg[cpu];
                    self.postflg[cpu] =
                        if arm9 { (old | byte) & 1 | byte & 2 } else { old | byte & 1 };
                }
                if !arm9 && mask & 0xFF00 != 0 && (value >> 14) & 3 >= 2 {
                    // HALTCNT: 2 = halt, 3 = sleep (treated as halt).
                    self.halt7 = true;
                }
            }
            0x0400_0304 => {
                if low {
                    if arm9 {
                        self.powcnt1 = merge16(self.powcnt1, value, mask) & 0x820F;
                    } else {
                        self.powcnt2 = merge16(self.powcnt2, value, mask) & 3;
                    }
                }
            }
            0x0400_0400..=0x0400_051C if !arm9 => {
                self.sync_sound(self.scheduler.now());
                let (spu, mut memory) = self.sound();
                spu.write32(addr - 0x0400_0400, value, mask, &mut memory);
            }
            _ => {}
        }
    }

    fn write_maths(&mut self, addr: u32, value: u32, mask: u32) {
        let m = &mut self.maths;
        let set_half = |old: u64, high: bool| -> u64 {
            let shift = if high { 32 } else { 0 };
            let part = merge((old >> shift) as u32, value, mask);
            (old & !(0xFFFF_FFFF << shift)) | u64::from(part) << shift
        };
        match addr {
            0x0400_0280 => {
                m.div_control = merge16(m.div_control, value, mask & 3);
                m.divide();
            }
            0x0400_0290 | 0x0400_0294 => {
                m.numerator = set_half(m.numerator, addr & 4 != 0);
                m.divide();
            }
            0x0400_0298 | 0x0400_029C => {
                m.denominator = set_half(m.denominator, addr & 4 != 0);
                m.divide();
            }
            0x0400_02B0 => {
                m.sqrt_control = merge16(m.sqrt_control, value, mask & 1);
                m.square_root();
            }
            0x0400_02B8 | 0x0400_02BC => {
                m.sqrt_param = set_half(m.sqrt_param, addr & 4 != 0);
                m.square_root();
            }
            _ => {}
        }
    }

    fn raise_ipc(&mut self, irq: [u32; 2]) {
        self.irq[ARM9].request(irq[ARM9]);
        self.irq[ARM7].request(irq[ARM7]);
    }

    /// Writes POSTFLG for both CPUs and the power registers as the firmware
    /// leaves them (direct boot).
    pub(crate) fn set_boot_registers(&mut self) {
        self.postflg = [1, 1];
        self.powcnt1 = 0x820F;
        self.powcnt2 = 1;
        let (spu, mut memory) = self.sound();
        spu.write32(0x104, 0x0200, 0xFFFF, &mut memory); // SOUNDBIAS
        self.slot.spi_control = 0x8000;
    }

    // ── Save states ─────────────────────────────────────────────────────

    /// Appends the memories and devices to a save state, one section per
    /// part (see [`Nds::save_state`](crate::Nds::save_state)). The BIOS
    /// images are not in it, and nor are the tables derived from
    /// registers (the TCM and WRAM maps, VRAM's mapping).
    pub(crate) fn save_state(&self, w: &mut nds_state::Writer) {
        use nds_state::State;
        w.section("memory", |w| {
            self.main_ram.save(w);
            self.shared_wram.save(w);
            self.arm7_wram.save(w);
            self.itcm.save(w);
            self.dtcm.save(w);
            self.palette.save(w);
            self.oam.save(w);
        });
        w.section("vram", |w| self.vram.save(w));
        w.section("2d", |w| self.engines.save(w));
        w.section("3d", |w| self.gpu3d.save(w));
        w.section("sound", |w| {
            self.spu.save(w);
            self.sound_time.save(w);
        });
        w.section("wifi", |w| self.wifi.save(w));
        w.section("scheduler", |w| self.scheduler.save(w));
        w.section("irq", |w| self.irq.save(w));
        w.section("timers", |w| self.timers.save(w));
        w.section("dma", |w| self.dma.save(w));
        w.section("ipc", |w| self.ipc.save(w));
        w.section("maths", |w| self.maths.save(w));
        w.section("lcd", |w| self.lcd.save(w));
        w.section("control", |w| {
            (self.keyinput, self.extkeyin, self.keycnt, self.rcnt).save(w);
            (self.exmemcnt, self.wramcnt, self.postflg).save(w);
            (self.powcnt1, self.powcnt2).save(w);
        });
        w.section("slot", |w| self.slot.save(w));
        w.section("spi", |w| self.spi.save(w));
        w.section("rtc", |w| self.rtc.save(w));
        w.section("debug-output", |w| self.debug_output.save(w));
    }

    /// Loads what [`Hardware::save_state`] wrote and rebuilds the tables
    /// derived from registers. The TCM map follows CP15, which is the
    /// ARM9's: the caller maps it once the ARM9 is loaded.
    pub(crate) fn load_state(
        &mut self,
        r: &mut nds_state::Reader<'_>,
    ) -> Result<(), nds_state::Error> {
        use nds_state::State;
        r.section("memory", |r| {
            self.main_ram.load(r)?;
            self.shared_wram.load(r)?;
            self.arm7_wram.load(r)?;
            self.itcm.load(r)?;
            self.dtcm.load(r)?;
            self.palette.load(r)?;
            self.oam.load(r)
        })?;
        r.section("vram", |r| self.vram.load(r))?;
        r.section("2d", |r| self.engines.load(r))?;
        r.section("3d", |r| self.gpu3d.load(r))?;
        r.section("sound", |r| {
            self.spu.load(r)?;
            self.sound_time.load(r)
        })?;
        r.section("wifi", |r| self.wifi.load(r))?;
        r.section("scheduler", |r| self.scheduler.load(r))?;
        r.section("irq", |r| self.irq.load(r))?;
        r.section("timers", |r| self.timers.load(r))?;
        r.section("dma", |r| self.dma.load(r))?;
        r.section("ipc", |r| self.ipc.load(r))?;
        r.section("maths", |r| self.maths.load(r))?;
        r.section("lcd", |r| self.lcd.load(r))?;
        r.section("control", |r| {
            let mut keys = (self.keyinput, self.extkeyin, self.keycnt, self.rcnt);
            keys.load(r)?;
            (self.keyinput, self.extkeyin, self.keycnt, self.rcnt) = keys;
            let mut memory = (self.exmemcnt, self.wramcnt, self.postflg);
            memory.load(r)?;
            (self.exmemcnt, self.wramcnt, self.postflg) = memory;
            let mut power = (self.powcnt1, self.powcnt2);
            power.load(r)?;
            (self.powcnt1, self.powcnt2) = power;
            Ok(())
        })?;
        r.section("slot", |r| self.slot.load(r))?;
        r.section("spi", |r| self.spi.load(r))?;
        r.section("rtc", |r| self.rtc.load(r))?;
        r.section("debug-output", |r| self.debug_output.load(r))?;
        self.set_wramcnt(self.wramcnt);
        // Between instructions, outside any transfer.
        self.halt7 = false;
        self.io_touched = false;
        self.dma_active = false;
        Ok(())
    }
}

/// ARM9 cycles per sound sample: 1024 system cycles.
const SOUND_CYCLES: u64 = nds_spu::CYCLES_PER_SAMPLE * 2;
/// Sound samples made per scheduler event (about 1 ms). Captured data
/// reaches memory up to this late, unless the sound registers are read.
const SOUND_BATCH: u64 = 32;

/// The ARM7's memory as the sound processor sees it: the ARM7's map
/// without I/O and the GBA slot (they read 0).
struct SoundMemory<'a> {
    bios7: &'a [u8],
    main_ram: &'a mut [u8],
    shared_wram: &'a mut [u8],
    arm7_wram: &'a mut [u8],
    vram: &'a mut Vram,
    wram: Option<(usize, usize)>,
}

impl SoundMemory<'_> {
    fn read<const N: usize>(&mut self, addr: u32) -> u32 {
        match addr >> 23 {
            0x00 if addr < BIOS7_SIZE as u32 => load::<N>(self.bios7, addr as usize),
            0x04..=0x05 => load::<N>(self.main_ram, (addr & 0x3F_FFFF) as usize),
            0x06 => match self.wram {
                Some((base, mask)) => load::<N>(self.shared_wram, base + (addr as usize & mask)),
                None => load::<N>(self.arm7_wram, (addr & 0xFFFF) as usize),
            },
            0x07 => load::<N>(self.arm7_wram, (addr & 0xFFFF) as usize),
            0x0C..=0x0D if N == 1 => self.vram.cpu_read8(addr, true).into(),
            0x0C..=0x0D => self.vram.cpu_read16(addr, true).into(),
            _ => 0,
        }
    }

    fn write<const N: usize>(&mut self, addr: u32, value: u32) {
        match addr >> 23 {
            0x04..=0x05 => store::<N>(self.main_ram, (addr & 0x3F_FFFF) as usize, value),
            0x06 => match self.wram {
                Some((base, mask)) => {
                    store::<N>(self.shared_wram, base + (addr as usize & mask), value);
                }
                None => store::<N>(self.arm7_wram, (addr & 0xFFFF) as usize, value),
            },
            0x07 => store::<N>(self.arm7_wram, (addr & 0xFFFF) as usize, value),
            0x0C..=0x0D if N == 1 => self.vram.cpu_write8(addr, true, value as u8),
            0x0C..=0x0D => self.vram.cpu_write16(addr, true, value as u16),
            _ => {}
        }
    }
}

impl nds_spu::Memory for SoundMemory<'_> {
    fn read8(&mut self, addr: u32) -> u8 {
        self.read::<1>(addr) as u8
    }
    fn read16(&mut self, addr: u32) -> u16 {
        self.read::<2>(addr & !1) as u16
    }
    fn write8(&mut self, addr: u32, value: u8) {
        self.write::<1>(addr, value.into());
    }
    fn write16(&mut self, addr: u32, value: u16) {
        self.write::<2>(addr & !1, value.into());
    }
}

/// The ARM9's view of the hardware.
pub struct Arm9Bus<'a>(pub &'a mut Hardware);

/// The ARM7's view of the hardware.
pub struct Arm7Bus<'a>(pub &'a mut Hardware);

impl Bus for Arm9Bus<'_> {
    #[inline(always)]
    fn read8(&mut self, addr: u32) -> u8 {
        self.0.read9::<1>(addr) as u8
    }
    #[inline(always)]
    fn read16(&mut self, addr: u32) -> u16 {
        self.0.read9::<2>(addr) as u16
    }
    #[inline(always)]
    fn read32(&mut self, addr: u32) -> u32 {
        self.0.read9::<4>(addr)
    }
    #[inline(always)]
    fn write8(&mut self, addr: u32, value: u8) {
        self.0.write9::<1>(addr, value.into());
    }
    #[inline(always)]
    fn write16(&mut self, addr: u32, value: u16) {
        self.0.write9::<2>(addr, value.into());
    }
    #[inline(always)]
    fn write32(&mut self, addr: u32, value: u32) {
        self.0.write9::<4>(addr, value);
    }
    fn tcm_changed(&mut self, cp15: &Cp15) {
        self.0.map_tcm(cp15);
    }
    #[inline(always)]
    fn clock(&mut self, instructions: u64) {
        self.0.scheduler.set_now(self.0.run_start + instructions);
    }
    #[inline(always)]
    fn should_stop(&mut self) -> bool {
        self.0.io_touched
    }
}

impl Bus for Arm7Bus<'_> {
    #[inline(always)]
    fn read8(&mut self, addr: u32) -> u8 {
        self.0.read7::<1>(addr) as u8
    }
    #[inline(always)]
    fn read16(&mut self, addr: u32) -> u16 {
        self.0.read7::<2>(addr) as u16
    }
    #[inline(always)]
    fn read32(&mut self, addr: u32) -> u32 {
        self.0.read7::<4>(addr)
    }
    #[inline(always)]
    fn write8(&mut self, addr: u32, value: u8) {
        self.0.write7::<1>(addr, value.into());
    }
    #[inline(always)]
    fn write16(&mut self, addr: u32, value: u16) {
        self.0.write7::<2>(addr, value.into());
    }
    #[inline(always)]
    fn write32(&mut self, addr: u32, value: u32) {
        self.0.write7::<4>(addr, value);
    }
    #[inline(always)]
    fn clock(&mut self, instructions: u64) {
        self.0.scheduler.set_now(self.0.run_start + instructions * 2);
    }
    #[inline(always)]
    fn should_stop(&mut self) -> bool {
        self.0.io_touched
    }
}
