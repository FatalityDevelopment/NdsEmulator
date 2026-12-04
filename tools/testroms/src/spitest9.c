/* ARM9 half of the SPI and RTC test: wait for the ARM7's results. */
#include "../nds.h"

int main(void)
{
    while (RESULT7(0) != DONE_MAGIC) {}
    RESULT9(0) = DONE_MAGIC;
    for (;;) {}
}
