/* 3D test. Engine A (top) shows the 3D layer as BG0 over a grey clear colour:
 *   a red triangle on the left (command ports),
 *   a translucent blue band (alpha 16) across it (packed GXFIFO writes),
 *   a textured quad on the right: an 8x8 16-colour texture, green left half, yellow right half
 *   (a display list fed by GXFIFO DMA).
 * Results: 1 RAM_COUNT after the swap, 2 GXSTAT after the swap, 3 POS_RESULT x, 4 VEC_RESULT x,
 *          5 the DMA channel's control after the list went in. */
#include "../nds.h"

#define BG0CNT        REG16(0x04000008)
#define VRAMCNT_E     REG8(0x04000244)
#define DISP3DCNT     REG16(0x04000060)
#define CLEAR_COLOR   REG32(0x04000350)
#define CLEAR_DEPTH   REG16(0x04000354)
#define GXFIFO        REG32(0x04000400)
#define GXSTAT        REG32(0x04000600)
#define RAM_COUNT     REG32(0x04000604)
#define POS_RESULT(i) REG32(0x04000620 + (i) * 4)
#define VEC_RESULT(i) REG16(0x04000630 + (i) * 2)
#define GX(cmd)       REG32(0x04000400 + (cmd) * 4)

#define TEX_VRAM ((volatile u16 *)0x06800000) /* bank A, LCDC */
#define PAL_VRAM ((volatile u16 *)0x06880000) /* bank E, LCDC */

#define V(x)  ((u32)(x) & 0xFFFF)             /* a 4.12 coordinate */
#define XY(x, y) (V(x) | V(y) << 16)
#define ONE 0x1000

static u32 list[] = {
    0x2B2A2920,                              /* COLOR, POLYGON_ATTR, TEXIMAGE_PARAM, PLTT_BASE */
    0x7FFF,                                  /* white */
    0x001F00C0 | 2 << 24,                    /* opaque, both sides, ID 2 */
    3u << 26 | 1u << 29,                     /* 16 colours, 8x8 at 0, colour 0 transparent */
    0,
    0x23224140,                              /* BEGIN_VTXS, END_VTXS, TEXCOORD, VTX_16 */
    1,                                       /* quads */
    0x00000000,                              /* TEXCOORD (0, 0) */
    XY(ONE / 10, ONE / 2), 0,
    0x23222322,                              /* TEXCOORD, VTX_16, TEXCOORD, VTX_16 */
    0x00000080,                              /* (8, 0) */
    XY(ONE * 9 / 10, ONE / 2), 0,
    0x00800080,                              /* (8, 8) */
    XY(ONE * 9 / 10, -ONE / 2), 0,
    0x00002322,                              /* TEXCOORD, VTX_16 */
    0x00800000,                              /* (0, 8) */
    XY(ONE / 10, -ONE / 2), 0,
};

int main(void)
{
    POWCNT1 = 0x820F;

    /* The texture: palette colour 1 green, 2 yellow; texels 0-3 colour 1, 4-7 colour 2. */
    VRAMCNT_A = 0x80;
    VRAMCNT_E = 0x80;
    PAL_VRAM[1] = 0x03E0;
    PAL_VRAM[2] = 0x03FF;
    for (int row = 0; row < 8; row++) {
        TEX_VRAM[row * 2 + 0] = 0x1111;
        TEX_VRAM[row * 2 + 1] = 0x2222;
    }
    VRAMCNT_A = 0x83; /* texture slot 0 */
    VRAMCNT_E = 0x83; /* texture palettes */

    DISPCNT = 0x00010000 | 0x0100 | 0x0008; /* layers, BG0 on, BG0 is 3D */
    BG0CNT = 0;
    DISP3DCNT = 0x0009;                    /* texturing, alpha blending */
    CLEAR_COLOR = 0x001F0000 | 0x4210;     /* grey, opaque */
    CLEAR_DEPTH = 0x7FFF;

    GX(0x60) = 0xBFFF0000;                 /* VIEWPORT 0,0,255,191 */
    GX(0x10) = 0;                          /* projection */
    GX(0x15) = 0;
    GX(0x10) = 2;                          /* position and vector */
    GX(0x15) = 0;

    /* A red triangle, through the command ports. */
    GX(0x29) = 0x001F00C0 | 1 << 24;
    GX(0x2A) = 0;
    GX(0x20) = 0x001F;
    GX(0x40) = 0;
    GX(0x23) = XY(-ONE * 9 / 10, -ONE / 2);
    GX(0x23) = 0;
    GX(0x23) = XY(-ONE / 10, -ONE / 2);
    GX(0x23) = 0;
    GX(0x23) = XY(-ONE / 2, ONE / 2);
    GX(0x23) = 0;

    /* A translucent blue band in front (z = -0.5), through packed GXFIFO writes. */
    GXFIFO = 0x40202900;                   /* (NOP), POLYGON_ATTR, COLOR, BEGIN_VTXS */
    GXFIFO = 0x001000C0 | 3 << 24;         /* alpha 16, ID 3 */
    GXFIFO = 0x7C00;
    GXFIFO = 1;
    GXFIFO = 0x23232323;
    GXFIFO = XY(-ONE, -ONE / 10);
    GXFIFO = V(-ONE / 2);
    GXFIFO = XY(-ONE / 20, -ONE / 10);
    GXFIFO = V(-ONE / 2);
    GXFIFO = XY(-ONE / 20, ONE / 10);
    GXFIFO = V(-ONE / 2);
    GXFIFO = XY(-ONE, ONE / 10);
    GXFIFO = V(-ONE / 2);

    /* The textured quad, by GXFIFO DMA. */
    DMA_SRC(0) = (u32)list;
    DMA_DST(0) = 0x04000400;
    DMA_CNT(0) = 0x80000000 | 7u << 27 | 1 << 26 | 2 << 21 | (sizeof list / 4);
    RESULT9(5) = DMA_CNT(0);

    /* Tests: POS_TEST of (1, 2, 3) and VEC_TEST of (0.5, 0, 0) with the identity. */
    GX(0x71) = XY(ONE, 2 * ONE);
    GX(0x71) = 3 * ONE;
    RESULT9(3) = POS_RESULT(1);
    GX(0x72) = 0x100;
    RESULT9(4) = VEC_RESULT(0);

    GX(0x50) = 0;                          /* SWAP_BUFFERS */
    GX(0x10) = 0;                          /* waits in the FIFO until VBlank */
    RESULT9(1) = RAM_COUNT;
    RESULT9(2) = GXSTAT;

    RESULT9(0) = DONE_MAGIC;
    for (;;) {}
}
