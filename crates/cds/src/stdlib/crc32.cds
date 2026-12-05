// crc32(data, length): the zlib/PNG CRC-32 (polynomial EDB88320h), bit by bit. ARM.
arm

function crc32(data, length) {
    mvn r12, #0
    cmp length, #0
    beq :crc32_done
crc32_byte:
    ldrb r2, [data], #1
    eor r12, r12, r2
    mov r3, #8
crc32_bit:
    movs r12, r12, lsr #1
    ldrcs r2, =0xEDB88320
    eorcs r12, r12, r2
    subs r3, r3, #1
    bne :crc32_bit
    subs length, length, #1
    bne :crc32_byte
crc32_done:
    mvn r0, r12
}
pool
