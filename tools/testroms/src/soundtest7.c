/* ARM7 half of the sound test. Results go to RESULT7(n):
 *   1 a one-shot PCM16 channel stops by itself (1) and its busy bit was set while it played (2 = both)
 *   2, 3 of 8 samples capture 0 recorded from the mixer while PSG channel 8 played a duty-3 square
 *        wave panned left: how many were low (-7FFFh) and how many high (7FFFh)
 *   4 a looping IMA-ADPCM channel is still busy long after its data ended
 *   5 SOUNDBIAS (200h after boot)
 *   6 SOUNDCNT read back
 * Channel 8 keeps playing at the end, so the output is a square wave. */
#include "../nds.h"

#define SOUNDCNT(n) REG32(0x04000400 + (n) * 16)
#define SOUNDSAD(n) REG32(0x04000404 + (n) * 16)
#define SOUNDTMR(n) REG16(0x04000408 + (n) * 16)
#define SOUNDPNT(n) REG16(0x0400040A + (n) * 16)
#define SOUNDLEN(n) REG32(0x0400040C + (n) * 16)
#define SOUND_CONTROL REG16(0x04000500)
#define SOUND_BIAS  REG16(0x04000504)
#define SNDCAP0CNT  REG8(0x04000508)
#define SNDCAP0DAD  REG32(0x04000510)
#define SNDCAP0LEN  REG16(0x04000514)

#define START       (1u << 31)
#define PCM16       (1u << 29)
#define ADPCM       (2u << 29)
#define PSG         (3u << 29)
#define LOOP        (1u << 27)
#define ONE_SHOT    (2u << 27)
#define PAN(p)      ((u32)(p) << 16)
#define RATE_32K    (0x10000 - 512)   /* one sample per output sample */

#define CAPTURE ((volatile short *)0x02300400)

static short pcm[16] = { 0x1000, 0x2000, 0x3000, 0x4000, 0x3000, 0x2000, 0x1000, 0,
                         -0x1000, -0x2000, -0x3000, -0x4000, -0x3000, -0x2000, -0x1000, 0 };
/* Header (value 0, index 0), then 8 bytes of rising nibbles. */
static u32 adpcm[3] = { 0, 0x77777777, 0x77777777 };

static void wait_samples(int n)
{
    /* About 1000 ARM7 cycles per output sample; a loop pass takes a few. */
    for (volatile int i = 0; i < n * 400; i++) {}
}

int main(void)
{
    RESULT7(5) = SOUND_BIAS;
    SOUND_CONTROL = 0x807F;
    RESULT7(6) = SOUND_CONTROL;

    /* A one-shot PCM16 sample: 16 samples, then it stops. */
    SOUNDSAD(0) = (u32)pcm;
    SOUNDTMR(0) = RATE_32K;
    SOUNDPNT(0) = 0;
    SOUNDLEN(0) = sizeof pcm / 4;
    SOUNDCNT(0) = START | PCM16 | ONE_SHOT | PAN(64) | 127;
    int busy = (SOUNDCNT(0) & START) != 0;
    int stopped = 0;
    for (int i = 0; i < 100000 && !stopped; i++)
        stopped = (SOUNDCNT(0) & START) == 0;
    RESULT7(1) = busy + stopped;

    /* A square wave on channel 8, captured from the left mixer by capture 0. */
    SOUNDTMR(8) = RATE_32K;
    SOUNDCNT(8) = START | PSG | 3 << 24 | PAN(0) | 127;
    SOUNDTMR(1) = RATE_32K;       /* capture 0's timer */
    SNDCAP0DAD = (u32)CAPTURE;
    SNDCAP0LEN = 4;                /* 8 16-bit samples */
    SNDCAP0CNT = 0x80 | 0x04;      /* start, one-shot, 16-bit, from the mixer */
    for (int i = 0; i < 100000 && (SNDCAP0CNT & 0x80); i++) {}
    int low = 0, high = 0;
    for (int i = 0; i < 8; i++) {
        low += CAPTURE[i] == -0x7FFF;
        high += CAPTURE[i] == 0x7FFF;
    }
    RESULT7(2) = low;
    RESULT7(3) = high;

    /* A looping ADPCM channel: 16 nibbles after the header, looped forever. */
    SOUNDSAD(2) = (u32)adpcm;
    SOUNDTMR(2) = RATE_32K;
    SOUNDPNT(2) = 1;
    SOUNDLEN(2) = 2;
    SOUNDCNT(2) = START | ADPCM | LOOP | PAN(64) | 127;
    wait_samples(100);
    RESULT7(4) = (SOUNDCNT(2) & START) != 0;
    SOUNDCNT(2) = 0;

    RESULT7(0) = DONE_MAGIC;
    for (;;) {}
}
