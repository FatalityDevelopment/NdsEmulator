//! The standard library, built in: ARM routines a patch can include
//! (`include "StdLib/stdlib.cds"`). They follow the ARM calling convention
//! (arguments in r0-r3, result in r0, r4-r11 kept), so game code can call
//! them too, and are emitted where they are included: give them an address
//! of their own.
//!
//! | File | Functions |
//! |---|---|
//! | `string.cds` | `strlen(s)`, `strcpy(dst, src)`, `strcmp(a, b)` |
//! | `mem.cds` | `memcpy(dst, src, count)`, `memset(dst, value, count)` |
//! | `crc32.cds` | `crc32(data, length)` (zlib CRC-32) |
//! | `ds.cds` | `keys_held()`, `wait_vblank()`, `wait_scanline(line)`, register and `KEY_*` constants |
//! | `stdlib.cds` | all of the above |

const FILES: [(&str, &str); 5] = [
    ("stdlib.cds", include_str!("stdlib/stdlib.cds")),
    ("string.cds", include_str!("stdlib/string.cds")),
    ("mem.cds", include_str!("stdlib/mem.cds")),
    ("crc32.cds", include_str!("stdlib/crc32.cds")),
    ("ds.cds", include_str!("stdlib/ds.cds")),
];

/// A standard library file by name (ignoring case): its name and text.
pub(crate) fn file(name: &str) -> Option<(&'static str, &'static str)> {
    let name = name.replace('\\', "/");
    FILES.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).copied()
}

/// Every file's name.
pub fn names() -> impl Iterator<Item = &'static str> {
    FILES.iter().map(|(n, _)| *n)
}
