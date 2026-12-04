//! Devices driven through the ARM9 and ARM7 memory maps.

use nds_system::{Hardware, irq::source};

#[test]
fn immediate_dma_copies_and_raises_its_irq() {
    let mut hw = Hardware::new();
    for i in 0..8 {
        hw.write9::<4>(0x0200_1000 + i * 4, 0x1111_0000 + i);
    }
    hw.write9::<4>(0x0400_00BC, 0x0200_1000); // DMA1SAD
    hw.write9::<4>(0x0400_00C0, 0x0200_2000); // DMA1DAD
    hw.write9::<4>(0x0400_0210, source::dma(1)); // IE
    hw.write9::<4>(0x0400_00C4, 0xC400_0008); // enable, IRQ, 32-bit, 8 words
    for i in 0..8 {
        assert_eq!(hw.read9::<4>(0x0200_2000 + i * 4), 0x1111_0000 + i);
    }
    assert_eq!(hw.read9::<4>(0x0400_00C4) >> 31, 0, "done");
    assert_eq!(hw.irq[0].flags, source::dma(1));
}

#[test]
fn shared_wram_follows_wramcnt() {
    let mut hw = Hardware::new();
    hw.write9::<1>(0x0400_0247, 1); // ARM9: second half, ARM7: first half
    hw.write9::<4>(0x0300_0000, 0xAAAA_AAAA);
    hw.write7::<4>(0x0300_0000, 0x7777_7777);
    assert_eq!(hw.read9::<4>(0x0300_4000), 0xAAAA_AAAA, "16K mirror");
    assert_eq!(hw.read7::<4>(0x0300_4000), 0x7777_7777);
    assert_eq!(hw.read7::<1>(0x0400_0241), 1, "WRAMSTAT");
    hw.write9::<1>(0x0400_0247, 0);
    assert_eq!(hw.read9::<4>(0x0300_4000), 0xAAAA_AAAA);
    assert_eq!(hw.read9::<4>(0x0300_0000), 0x7777_7777);
    hw.write7::<4>(0x0300_0000, 5);
    assert_eq!(hw.read7::<4>(0x0380_0000), 5, "ARM7 WRAM when it has no shared WRAM");
}

#[test]
fn ipc_fifo_through_the_buses() {
    let mut hw = Hardware::new();
    hw.write9::<2>(0x0400_0184, 0x8000);
    hw.write7::<2>(0x0400_0184, 0x8400);
    hw.write7::<4>(0x0400_0210, source::IPC_RECV_NOT_EMPTY);
    hw.write9::<4>(0x0400_0188, 0xCAFE_F00D);
    assert_eq!(hw.irq[1].flags, source::IPC_RECV_NOT_EMPTY);
    assert_eq!(hw.read7::<4>(0x0410_0000), 0xCAFE_F00D);
    assert_eq!(hw.read7::<2>(0x0400_0184) & 0x100, 0x100, "receive FIFO empty");
}

#[test]
fn divider_and_square_root_registers() {
    let mut hw = Hardware::new();
    hw.write9::<2>(0x0400_0280, 0);
    hw.write9::<4>(0x0400_0290, (-100i32) as u32);
    hw.write9::<4>(0x0400_0294, u32::MAX);
    hw.write9::<4>(0x0400_0298, 7);
    hw.write9::<4>(0x0400_029C, 0);
    assert_eq!(hw.read9::<4>(0x0400_02A0) as i32, -14);
    assert_eq!(hw.read9::<4>(0x0400_02A8) as i32, -2);
    hw.write9::<4>(0x0400_02B8, 1_000_000);
    assert_eq!(hw.read9::<4>(0x0400_02B4), 1000);
}

#[test]
fn cartridge_reads_through_dma() {
    let mut hw = Hardware::new();
    hw.slot.insert((0..0x1_0000u32).map(|i| (i >> 2) as u8).collect());
    // ARM9 DMA0: from the card data port to main RAM, one word per
    // ready word, repeating, DS cartridge timing.
    hw.write9::<4>(0x0400_00B0, 0x0410_0010);
    hw.write9::<4>(0x0400_00B4, 0x0200_0000);
    hw.write9::<4>(0x0400_00B8, 0xAF00_0001);
    hw.write9::<4>(0x0400_01A8, 0x9000_00B7); // B7 00 00 90: read from 0x9000
    hw.write9::<4>(0x0400_01AC, 0);
    hw.write9::<4>(0x0400_01A4, 0xA100_0000); // start, 0x200 bytes
    hw.write9::<4>(0x0200_0004, 0xDEAD_BEEF);
    hw.advance(10 * 12);
    assert_eq!(hw.read9::<4>(0x0200_0004), 0xDEAD_BEEF, "one word in: the card takes its time");
    assert_eq!(hw.read9::<4>(0x0400_01A4) >> 31, 1, "still busy");
    hw.advance(10 * 4 * 128);
    assert_eq!(hw.read9::<4>(0x0200_0000), 0x0000_0000);
    assert_eq!(hw.read9::<4>(0x0200_0004), 0x0101_0101);
    assert_eq!(hw.read9::<4>(0x0200_01FC), 0x7F7F_7F7F);
    assert_eq!(hw.read9::<4>(0x0200_0200), 0, "nothing past the block");
    assert_eq!(hw.read9::<4>(0x0400_01A4) >> 31, 0, "transfer finished");
}
