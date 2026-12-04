/* The emulator debug ports (no$gba's), ARM9 side: the ID, character and
 * string output, %param% fields and the clock counter. The ARM7 prints too
 * (debugout7.c). The test reads the lines the console collected. */
#include "../nds.h"

#define NOCASH_ID(i)       REG8(0x04FFFA00 + (i))
#define NOCASH_STRING      REG32(0x04FFFA10)
#define NOCASH_PARAMS      REG32(0x04FFFA14)
#define NOCASH_LINE        REG32(0x04FFFA18)
#define NOCASH_CHAR        REG8(0x04FFFA1C)
#define NOCASH_CLOCKS_LOW  REG32(0x04FFFA20)

static void puts_chars(const char *text)
{
    while (*text)
        NOCASH_CHAR = *text++;
}

int main(void)
{
    /* Libraries look for this prefix before using the ports. */
    int nocash = NOCASH_ID(0) == 'n' && NOCASH_ID(1) == 'o' && NOCASH_ID(2) == '$';
    RESULT9(1) = nocash;

    puts_chars("chars from the ARM9\n");
    NOCASH_STRING = (u32)"a string, ";
    NOCASH_STRING = (u32)"then its end\n";
    __asm__ volatile("mov r0, #0x2A\n"
                     "str %0, [%1]"
                     :: "r"("r0=%r0% at %pc%"), "r"(&NOCASH_LINE) : "r0", "memory");
    NOCASH_PARAMS = (u32)"%zeroclks%";

    u32 before = NOCASH_CLOCKS_LOW;
    for (volatile int i = 0; i < 100; i++) {}
    u32 after = NOCASH_CLOCKS_LOW;
    RESULT9(2) = after - before;

    RESULT9(0) = DONE_MAGIC;
    for (;;) {}
}
