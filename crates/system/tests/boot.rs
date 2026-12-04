//! Boots synthetic cartridge images built here (no game, BIOS or Nintendo
//! data) and checks the console's state and behaviour.

use nds_cart::{Rom, crc16};
use nds_system::{Nds, lcd};

fn put32(image: &mut [u8], at: usize, value: u32) {
    image[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// An image whose ARM9 binary (at ROM 0x4000) runs at 0x0200_0000 and
/// whose ARM7 binary (at ROM 0x8000) runs at 0x037F_8000 (shared WRAM,
/// which direct boot gives to the ARM7).
fn image(arm9: &[u32], arm7: &[u32]) -> Rom {
    let mut data = vec![0u8; 0x1_0000];
    data[..4].copy_from_slice(b"TEST");
    data[0x0C..0x10].copy_from_slice(b"ATSE");
    for (at, rom_offset, ram, code) in
        [(0x20, 0x4000, 0x0200_0000, arm9), (0x30, 0x8000, 0x037F_8000, arm7)]
    {
        put32(&mut data, at, rom_offset);
        put32(&mut data, at + 4, ram);
        put32(&mut data, at + 8, ram);
        put32(&mut data, at + 12, (code.len() * 4) as u32);
        for (i, word) in code.iter().enumerate() {
            put32(&mut data, rom_offset as usize + i * 4, *word);
        }
    }
    let crc = crc16(&data[..0x15E]);
    data[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    Rom::new(data).unwrap()
}

/// ARM7: `swi 0x06` (Halt) forever. Nothing enables an interrupt, so it
/// sleeps through the test.
const HALT7: [u32; 2] = [
    0xEF06_0000, // svc #0x60000
    0xEAFF_FFFD, // b 0
];

fn read32(nds: &mut Nds, addr: u32) -> u32 {
    nds.hw.read9::<4>(addr)
}

#[test]
fn direct_boot_state() {
    let rom = image(&[0xEAFF_FFFE], &HALT7);
    let mut nds = Nds::new();
    nds.direct_boot(&rom);
    assert_eq!(nds.arm9.pc(), 0x0200_0000);
    assert_eq!(nds.arm7.pc(), 0x037F_8000);
    assert_eq!(nds.arm9.reg(13), 0x0300_2F7C);
    assert_eq!(nds.arm7.reg(13), 0x0380_FD80);
    assert_eq!(nds.arm9.cp15().dtcm_base(), 0x0300_0000);
    assert_eq!(nds.hw.wramcnt(), 3);
    // The ARM7 binary landed in shared WRAM, which the ARM7 sees.
    assert_eq!(nds.hw.read7::<4>(0x037F_8000), HALT7[0]);
    // Header copy and boot information.
    assert_eq!(read32(&mut nds, 0x027F_FE00), u32::from_le_bytes(*b"TEST"));
    assert_eq!(read32(&mut nds, 0x027F_FC40) & 0xFFFF, 1);
    assert_eq!(read32(&mut nds, 0x027F_F800), nds.hw.slot.chip_id());
    // 0x0300_0000 is the DTCM now, not shared WRAM.
    nds.hw.write9::<4>(0x0300_0010, 0x1234_5678);
    assert_eq!(nds.hw.read7::<4>(0x0300_0010), 0);
}

#[test]
fn frame_timing() {
    let rom = image(&[0xEAFF_FFFE], &HALT7);
    let mut nds = Nds::new();
    nds.direct_boot(&rom);
    nds.run_frame();
    assert_eq!(nds.hw.lcd.vcount, 192);
    let first = nds.now();
    assert_eq!(first, 192 * lcd::LINE_CYCLES);
    nds.run_frame();
    assert_eq!(nds.now() - first, lcd::FRAME_CYCLES);
    assert!(nds.arm7.is_halted());
}

/// ARM9: install an IRQ handler, enable the VBlank IRQ, call
/// VBlankIntrWait three times, then store the count and VCOUNT at
/// 0x0230_0000. The handler acknowledges IF, sets the BIOS check bits at
/// [DTCM + 0x3FF8] and counts its calls at 0x0230_0008.
const VBLANK9: [u32; 36] = [
    0xE59F_0078, // ldr r0, =0x03003FFC
    0xE28F_1044, // adr r1, handler
    0xE580_1000, // str r1, [r0]
    0xE3A0_0301, // mov r0, #0x04000000
    0xE3A0_1008, // mov r1, #8              (DISPSTAT: VBlank IRQ)
    0xE1C0_10B4, // strh r1, [r0, #4]
    0xE3A0_1001, // mov r1, #1
    0xE580_1210, // str r1, [r0, #0x210]    (IE)
    0xE580_1208, // str r1, [r0, #0x208]    (IME)
    0xE3A0_4000, // mov r4, #0
    0xEF05_0000, // 1: svc #0x50000         (VBlankIntrWait)
    0xE284_4001, // add r4, r4, #1
    0xE354_0003, // cmp r4, #3
    0x1AFF_FFFB, // bne 1b
    0xE3A0_0623, // mov r0, #0x02300000
    0xE580_4000, // str r4, [r0]
    0xE59F_103C, // ldr r1, =0x04000006
    0xE1D1_10B0, // ldrh r1, [r1]
    0xE580_1004, // str r1, [r0, #4]
    0xEAFF_FFFE, // b .
    0xE3A0_0301, // handler: mov r0, #0x04000000
    0xE590_1214, // ldr r1, [r0, #0x214]
    0xE580_1214, // str r1, [r0, #0x214]
    0xE59F_2024, // ldr r2, =0x03003FF8
    0xE592_3000, // ldr r3, [r2]
    0xE183_3001, // orr r3, r3, r1
    0xE582_3000, // str r3, [r2]
    0xE59F_2018, // ldr r2, =0x02300008
    0xE592_3000, // ldr r3, [r2]
    0xE283_3001, // add r3, r3, #1
    0xE582_3000, // str r3, [r2]
    0xE12F_FF1E, // bx lr
    0x0300_3FFC,
    0x0400_0006,
    0x0300_3FF8,
    0x0230_0008,
];

#[test]
fn vblank_intr_wait_through_the_bios_irq_dispatcher() {
    let rom = image(&VBLANK9, &HALT7);
    let mut nds = Nds::new();
    nds.direct_boot(&rom);
    for _ in 0..4 {
        nds.run_frame();
    }
    assert_eq!(read32(&mut nds, 0x0230_0000), 3, "three waits returned");
    assert_eq!(read32(&mut nds, 0x0230_0004), 192, "each right after VBlank started");
    assert_eq!(read32(&mut nds, 0x0230_0008), 3, "one IRQ per frame");
    assert!(nds.arm9.cpsr().mode() == Some(nds_arm::Mode::System));
}
