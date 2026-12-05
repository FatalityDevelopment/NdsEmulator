// Nintendo DS helpers (ARM): registers and BIOS calls (GBATEK "DS Memory Map", "BIOS Functions").
arm

const REG_DISPSTAT = $04000004
const REG_VCOUNT = $04000006
const REG_KEYINPUT = $04000130
const REG_EXTKEYIN = $04000136
const REG_IME = $04000208
const REG_IE = $04000210
const REG_IF = $04000214

// KEYINPUT bits are 0 while a button is held; keys_held() inverts them.
const KEY_A = $0001
const KEY_B = $0002
const KEY_SELECT = $0004
const KEY_START = $0008
const KEY_RIGHT = $0010
const KEY_LEFT = $0020
const KEY_UP = $0040
const KEY_DOWN = $0080
const KEY_R = $0100
const KEY_L = $0200

// keys_held(): bit set = button held (A, B, Select, Start, directions, R, L).
function keys_held() {
    ldr r1, =REG_KEYINPUT
    ldrh r0, [r1]
    mvn r0, r0
    mov r0, r0, lsl #22
    mov r0, r0, lsr #22
}

// wait_vblank(): BIOS VBlankIntrWait (SWI 05h); needs the game's VBlank IRQ enabled.
function wait_vblank() {
    swi 0x50000
}

// wait_scanline(line): busy-wait until VCOUNT = line (0-262).
function wait_scanline(line) {
    ldr r1, =REG_VCOUNT
wait_scanline_loop:
    ldrh r2, [r1]
    cmp r2, line
    bne :wait_scanline_loop
}
pool
