// String routines (ARM). Include after your code, at an address of their own:
//   address $02380000
//   include "StdLib/string.cds"
// Every function follows the ARM calling convention: arguments in r0-r3, result in r0,
// r0-r3 and r12 may change, r4-r11 are kept.
arm

// strlen(s): length of the zero-terminated string at s.
function strlen(s) {
    mov r1, s
strlen_loop:
    ldrb r2, [r1], #1
    cmp r2, #0
    bne :strlen_loop
    sub r0, r1, s
    sub r0, r0, #1
}

// strcpy(dst, src): copy src (with its terminator) to dst; returns dst.
function strcpy(dst, src) {
    mov r3, dst
strcpy_loop:
    ldrb r2, [src], #1
    strb r2, [r3], #1
    cmp r2, #0
    bne :strcpy_loop
}

// strcmp(a, b): <0, 0 or >0 like C.
function strcmp(a, b) {
strcmp_loop:
    ldrb r2, [a], #1
    ldrb r3, [b], #1
    subs r12, r2, r3
    bne :strcmp_done
    cmp r2, #0
    bne :strcmp_loop
strcmp_done:
    mov r0, r12
}
