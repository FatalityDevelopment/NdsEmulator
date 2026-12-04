/* The emulator debug ports, ARM7 side: they sit above the ARM7's I/O
 * mirror, at 0x04FFFA00 as on the ARM9. */
#include "../nds.h"

#define NOCASH_LINE  REG32(0x04FFFA18)

int main(void)
{
    NOCASH_LINE = (u32)"hello from the ARM7";
    RESULT7(0) = DONE_MAGIC;
    for (;;) {}
}
