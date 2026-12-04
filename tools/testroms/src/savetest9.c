/* Save memory test: writes and reads the cartridge's save chip as
 * Nintendo's SDK does, the command and address bytes from one loop and the
 * data from another, so an emulator can tell the address width. The
 * address width comes from RESULT9(1) as the test sets it up (default 2:
 * an EEPROM). Results go to RESULT9(n). */
#include "../nds.h"

#define SPI_MODE   0xA040 /* slot enable, SPI mode, hold */
#define SPI_LAST   0xA000 /* the same without hold: deselect after */

static void wait(void)
{
    while (AUXSPICNT & 0x80) {}
}

/* Sends n bytes; the last one deselects when `last`. */
__attribute__((noinline)) static void send(const u8 *bytes, int n, int last)
{
#pragma clang loop unroll(disable)
    for (int i = 0; i < n; i++) {
        AUXSPICNT = (last && i == n - 1) ? SPI_LAST : SPI_MODE;
        AUXSPIDATA = bytes[i];
        wait();
    }
}

/* The data phase of a write, from a loop of its own. */
__attribute__((noinline)) static void send_data(const u8 *bytes, int n)
{
#pragma clang loop unroll(disable)
    for (int i = 0; i < n; i++) {
        AUXSPICNT = i == n - 1 ? SPI_LAST : SPI_MODE;
        AUXSPIDATA = bytes[i];
        wait();
    }
}

__attribute__((noinline)) static void receive(u8 *bytes, int n)
{
#pragma clang loop unroll(disable)
    for (int i = 0; i < n; i++) {
        AUXSPICNT = i == n - 1 ? SPI_LAST : SPI_MODE;
        AUXSPIDATA = 0;
        wait();
        bytes[i] = (u8)AUXSPIDATA;
    }
}

/* A command and its big-endian address, holding the chip select. */
static void command(u8 op, u32 address, int width)
{
    u8 bytes[4] = { op };
    for (int i = 0; i < width; i++)
        bytes[1 + i] = address >> (8 * (width - 1 - i));
    send(bytes, 1 + width, 0);
}

int main(void)
{
    int width = RESULT9(1);
    static const u8 data[4] = { 0xDE, 0xAD, 0xBE, 0xEF };
    static const u8 status[1] = { 0x05 };
    static const u8 enable[1] = { 0x06 };
    u8 got[4] = { 0 };
    u8 st[1];

    /* Status first, as the SDK does: decides nothing. */
    send(status, 1, 0);
    receive(st, 1);
    RESULT9(2) = st[0];

    send(enable, 1, 1);
    command(0x02, 0x40, width);
    send_data(data, 4);
    while (1) { /* wait for the write to finish */
        send(status, 1, 0);
        receive(st, 1);
        if (!(st[0] & 1))
            break;
    }

    command(0x03, 0x40, width);
    receive(got, 4);
    RESULT9(3) = got[0] | got[1] << 8 | got[2] << 16 | got[3] << 24;
    RESULT9(0) = DONE_MAGIC;
    for (;;) {}
}
