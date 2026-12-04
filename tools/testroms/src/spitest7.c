/* ARM7 half of the SPI and RTC test, talking to the devices the way libnds
 * does: the firmware's MAC address, a touch turned into pixels with the
 * user settings' calibration, the power manager, the SPI IRQ and the RTC's
 * date and time. Results go to RESULT7(n). */
#include "../nds.h"

#define SPI_ENABLE  0x8000
#define SPI_IRQ     0x4000
#define SPI_HOLD    0x0800
#define SPI_POWER   (0 << 8)
#define SPI_FIRMWARE (1 << 8)
#define SPI_TOUCH   (2 << 8)

#define USER_SETTINGS ((volatile u8 *)0x027FFC80)

static u8 spi(u16 control, u8 value)
{
    SPICNT = control;
    SPIDATA = value;
    while (SPICNT & 0x80) {}
    return (u8)SPIDATA;
}

static void firmware_read(u32 address, u8 *out, int length)
{
    u16 hold = SPI_ENABLE | SPI_HOLD | SPI_FIRMWARE;
    spi(hold, 0x03);
    spi(hold, address >> 16);
    spi(hold, address >> 8);
    spi(hold, address);
    for (int i = 0; i < length; i++)
        out[i] = spi(i + 1 < length ? hold : SPI_ENABLE | SPI_FIRMWARE, 0);
}

static int touch_read(int channel)
{
    spi(SPI_ENABLE | SPI_HOLD | SPI_TOUCH, 0x80 | channel << 4);
    int high = spi(SPI_ENABLE | SPI_HOLD | SPI_TOUCH, 0);
    int low = spi(SPI_ENABLE | SPI_TOUCH, 0);
    return (high << 5 | low >> 3) & 0xFFF;
}

static u16 setting16(int offset)
{
    return USER_SETTINGS[offset] | USER_SETTINGS[offset + 1] << 8;
}

/* GBATEK "DS Touch Screen Controller": pixel from the two calibration points. */
static int to_pixel(int adc, int adc1, int scr1, int adc2, int scr2)
{
    return (adc - adc1) * (scr2 - scr1) / (adc2 - adc1) + (scr1 - 1);
}

static void rtc_send(u8 byte, int msb_first)
{
    for (int i = 0; i < 8; i++) {
        int bit = msb_first ? byte >> (7 - i) & 1 : byte >> i & 1;
        RTC = 0x74 | bit;
        RTC = 0x76 | bit;
    }
}

static u8 rtc_receive(void)
{
    u8 byte = 0;
    for (int i = 0; i < 8; i++) {
        RTC = 0x64;
        RTC = 0x66;
        byte |= (RTC & 1) << i;
    }
    return byte;
}

int main(void)
{
    u8 mac[6];
    firmware_read(0x36, mac, 6);
    RESULT7(1) = mac[0] | mac[1] << 8 | mac[2] << 16 | mac[3] << 24;
    RESULT7(2) = mac[4] | mac[5] << 8;

    while (EXTKEYIN & 0x40) {}
    int x = to_pixel(touch_read(5), setting16(0x58) & 0xFFF, USER_SETTINGS[0x5C],
                     setting16(0x5E) & 0xFFF, USER_SETTINGS[0x62]);
    int y = to_pixel(touch_read(1), setting16(0x5A) & 0xFFF, USER_SETTINGS[0x5D],
                     setting16(0x60) & 0xFFF, USER_SETTINGS[0x63]);
    RESULT7(3) = x | y << 16;

    spi(SPI_ENABLE | SPI_HOLD | SPI_POWER, 0x80);
    RESULT7(4) = spi(SPI_ENABLE | SPI_POWER, 0);

    IF = IRQ_SPI;
    spi(SPI_ENABLE | SPI_IRQ | SPI_POWER, 0x80);
    RESULT7(5) = (IF & IRQ_SPI) != 0;
    spi(SPI_ENABLE | SPI_POWER, 0);

    /* Date and time, command sent most significant bit first as libnds does. */
    RTC = 0x72;
    RTC = 0x76;
    rtc_send(0xA6, 1);
    u8 date[7];
    for (int i = 0; i < 7; i++)
        date[i] = rtc_receive();
    RTC = 0x72;
    RESULT7(6) = date[0] | date[1] << 8 | date[2] << 16 | date[3] << 24;
    RESULT7(7) = date[4] | date[5] << 8 | date[6] << 16;

    RESULT7(0) = DONE_MAGIC;
    for (;;) {}
}
