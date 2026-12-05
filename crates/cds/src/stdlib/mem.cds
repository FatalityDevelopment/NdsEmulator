// Memory routines (ARM): memcpy, memset. Byte by byte, so any alignment works;
// for large aligned copies use the DS DMA or ldmia/stmia.
arm

// memcpy(dst, src, count): returns dst.
function memcpy(dst, src, count) {
    mov r12, dst
    cmp count, #0
    beq :memcpy_done
memcpy_loop:
    ldrb r3, [src], #1
    strb r3, [r12], #1
    subs count, count, #1
    bne :memcpy_loop
memcpy_done:
}

// memset(dst, value, count): returns dst.
function memset(dst, value, count) {
    mov r12, dst
    cmp count, #0
    beq :memset_done
memset_loop:
    strb value, [r12], #1
    subs count, count, #1
    bne :memset_loop
memset_done:
}
