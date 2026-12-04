#!/usr/bin/env python3
"""Checks the disassembler against llvm-mc.

Disassembles pseudo-random words, assembles the text again with llvm-mc and
compares. A different encoding still passes when it disassembles to the
same text (llvm writes should-be-zero fields as zero). Lines llvm cannot
check are skipped: branches and literals (absolute targets), and
`undefined`. llvm rejects UNPREDICTABLE forms (PC or the base register
where the architecture forbids them, the `nv` condition); those are counted
by reason, not failures.

    scripts/disasm-roundtrip.py [arm|thumb] [7|9] [count]

Exits non-zero on any mismatch.
"""
import collections
import re
import subprocess
import sys

mode = sys.argv[1] if len(sys.argv) > 1 else "arm"
model = sys.argv[2] if len(sys.argv) > 2 else "9"
count = sys.argv[3] if len(sys.argv) > 3 else "20000"
triple = {("arm", "9"): "armv5te", ("arm", "7"): "armv4t",
          ("thumb", "9"): "thumbv5te", ("thumb", "7"): "thumbv4t"}[(mode, model)]

run = ["cargo", "run", "-q", "--release", "-p", "nds-arm", "--example", "disasm_words", "--", mode, model]
lines = subprocess.run(run + [count], capture_output=True, text=True, check=True).stdout.splitlines()

skip = re.compile(r"^(b|bl|blx)[a-z]{0,2} 0x|\[0x|^undefined|^(bl|blx) lr|^add lr, pc|psr_,")
items = [(int(w, 16), t) for w, t in (l.split("\t") for l in lines) if not skip.search(t)]

source = "".join(t + "\n" for _, t in items)
asm = subprocess.run(["llvm-mc", f"-triple={triple}", "-show-encoding"],
                     input=source, capture_output=True, text=True)
errors = {}
for m in re.finditer(r"<stdin>:(\d+):\d+: error: (.*)", asm.stderr):
    errors.setdefault(int(m.group(1)), m.group(2))
encodings = iter(re.findall(r"encoding: \[([^\]]*)\]", asm.stdout))

same, pending = 0, []
for line, (word, text) in enumerate(items, 1):
    if line in errors:
        continue
    raw = bytes(int(b, 16) for b in next(encodings).split(","))
    got = int.from_bytes(raw, "little")
    if got == word:
        same += 1
    else:
        pending.append((word, text, got))

again = subprocess.run(run + ["words"], input="".join(f"{g:x}\n" for _, _, g in pending),
                       capture_output=True, text=True, check=True).stdout.splitlines()
mismatched = [(w, t, g, a) for (w, t, g), a in zip(pending, again) if a != t]
same += len(pending) - len(mismatched)

for word, text, got, back in mismatched:
    print(f"MISMATCH {word:08x} '{text}' -> {got:08x} '{back}'")
for reason, n in collections.Counter(errors.values()).most_common():
    print(f"  rejected {n:5} × {reason}")
print(f"{triple}: {same} round-trip, {len(mismatched)} mismatched, {len(errors)} rejected by llvm, of {len(items)}")
sys.exit(1 if mismatched else 0)
