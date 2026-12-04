#!/usr/bin/env bash
# Compares CPU performance of the working tree against a git ref.
#
# Usage: scripts/bench-ab.sh [--icount] [base-ref] [runs] [frames]
#   --icount  deterministic mode: host instructions per emulated
#             instruction, counted with valgrind (cachegrind). Immune to
#             machine noise and code-layout luck. Use this as the gate.
#   base-ref  commit to compare against (default: HEAD)
#   runs      timing mode: interleaved runs per build (default: 5)
#   frames    timing mode: frames per run (default: 600)
#
# Timing mode interleaves runs (base, new, base, new, ...) and reports the
# best of each. Expect +-15% swings from code placement alone; confirm any
# apparent change with --icount.
set -euo pipefail

icount=false
if [[ ${1:-} == --icount ]]; then
    icount=true
    shift
fi
base_ref=${1:-HEAD}
runs=${2:-5}
frames=${3:-600}

root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'git -C "$root" worktree remove --force "$work/base" >/dev/null 2>&1; rm -rf "$work"' EXIT

git -C "$root" worktree add --quiet --detach "$work/base" "$base_ref"
# Share the target directory's dependencies: only the workspace rebuilds.
CARGO_TARGET_DIR="$work/target" cargo build --quiet --release -p nds --manifest-path "$work/base/Cargo.toml"
cargo build --quiet --release -p nds --manifest-path "$root/Cargo.toml"

base_bin="$work/target/release/nds"
new_bin="$root/target/release/nds"

if $icount; then
    # Host instructions and emulated instructions for a run of $2 frames.
    refs() {
        valgrind --tool=cachegrind --cache-sim=no --cachegrind-out-file=/dev/null \
            "$1" bench --frames "$2" 2>&1 | awk '
                /I *refs/ { gsub(",", "", $4); host = $4 }
                /MIPS/ { emulated = $(NF - 7) + $(NF - 4) }
                END { print host, emulated }'
    }
    # The difference between two run lengths cancels startup cost.
    per_instruction() {
        local short long
        short=$(refs "$1" 4)
        long=$(refs "$1" 8)
        echo "$short $long" | awk '{printf "%.2f", ($3 - $1) / ($4 - $2)}'
    }
    b=$(per_instruction "$base_bin")
    n=$(per_instruction "$new_bin")
    change=$(echo "$b $n" | awk '{printf "%+.2f", ($2 - $1) / $1 * 100}')
    echo "icount: $base_ref $b -> working tree $n host instr per emulated instr (${change}%)"
    exit
fi

mips() { "$1" bench --frames "$frames" | grep -oE '[0-9.]+ MIPS' | cut -d' ' -f1; }

best_base=0 best_new=0
for _ in $(seq "$runs"); do
    b=$(mips "$base_bin"); n=$(mips "$new_bin")
    best_base=$(echo "$b $best_base" | awk '{print ($1 > $2) ? $1 : $2}')
    best_new=$(echo "$n $best_new" | awk '{print ($1 > $2) ? $1 : $2}')
done

change=$(echo "$best_base $best_new" | awk '{printf "%+.1f", ($2 - $1) / $1 * 100}')
echo "bench: $base_ref ${best_base} MIPS -> working tree ${best_new} MIPS (${change}%)"
