#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/loop-exit.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-loop-exit.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/loops.ax" <<'AX'
module loops

fn again(j: u64) -> bool uses { Console } {
    Console.print("check", j);
    j < 4
}

fn main() -> u64 uses { Console } {
    let kept = [40];
    let mut i = 0;
    let mut stopped = false;
    while true {
        i += 1;
        if i > 3 { return 0; }
        let local = [i];
        if i == 1 {
            arena {
                let enclosing = [local[0]];
                let mut j = 0;
                while again(j) {
                    j += 1;
                    let before = [j];
                    arena {
                        let child = [before[0] + enclosing[0]];
                        Console.print("visit", child[0]);
                        if j != 2 {
                            if j == 1 { continue; } else { break; }
                        }
                        Console.print("body", child[0]);
                    }
                    Console.print("tail", before[0]);
                }
                Console.print("after", enclosing[0], j);
            }
            continue;
        }
        if i == 3 {
            stopped = true;
            break;
        }
        Console.print("outer", local[0]);
    }
    Console.print("end", stopped, i);
    kept[0] + i
}
AX

# Check actual drop order even for arena-backed vectors whose drops are no-ops.
cat > "$out/trace.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
extern void *axiom_vec_new(void);
extern void axiom_vec_drop(void *);
extern void axiom_arena_enter(void);
extern void axiom_arena_exit(void);

static void *live[5];
static unsigned depth;
void *trace_vec_new(void) {
    if (depth == sizeof live / sizeof live[0]) abort();
    void *v = axiom_vec_new();
    live[depth++] = v;
    return v;
}
void trace_vec_drop(void *v) {
    if (!depth || live[depth - 1] != v) abort();
    printf("- vec %u\n", depth--);
    axiom_vec_drop(v);
}
void trace_arena_enter(void) {
    puts("+ arena");
    axiom_arena_enter();
}
void trace_arena_exit(void) {
    puts("- arena");
    axiom_arena_exit();
}
C

cat > "$out/expected" <<'TRACE'
+ arena
check 0
+ arena
visit 2
- vec 5
- arena
- vec 4
check 1
+ arena
visit 3
body 3
- vec 5
- arena
tail 2
- vec 4
check 2
+ arena
visit 4
- vec 5
- arena
- vec 4
after 1 3
- vec 3
- arena
- vec 2
outer 2
- vec 2
- vec 2
end true 3
- vec 1
[Axiom Stage-1 Native] 43
TRACE

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log" || [ -e "$out/rejected" ]; then
        printf '%s: expected exit %s, "%s" and no output file, got exit %s\n' \
            "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

for jump in break continue; do
    cat > "$out/outside.ax" <<AX
module outside
fn main() -> u64 { while false {} if true { $jump; } 0 }
AX
    cat > "$out/missing.ax" <<AX
module missing
fn main() -> u64 { while false { $jump } 0 }
AX
    cat > "$out/dead.ax" <<AX
module dead
fn main() -> u64 { while false { $jump; return 1; } 0 }
AX
    cat > "$out/proof.ax" <<AX
module proof
fn main() -> u64 ensures |r| { r == 2 } {
    let mut i = 0;
    while i < 2 invariant { i <= 2 } {
        i += 1;
        if i == 1 { $jump; }
    }
    i
}
AX
    # No vectors, arenas or Console calls that could mask the backend refusal.
    cat > "$out/scalar.ax" <<AX
module scalar
fn main() -> u64 { while false { $jump; } 0 }
AX

    if [ -n "${AXIOM:-}" ]; then
        case $jump in
            break) code=BREAK_OUTSIDE_LOOP ;;
            continue) code=CONTINUE_OUTSIDE_LOOP ;;
        esac
        expect 2 "[$code]" "$AXIOM" check "$out/outside.ax"
        expect 1 "expected ';'" "$AXIOM" check "$out/missing.ax"
        expect 0 'Tier 0 Safety' "$AXIOM" check "$out/dead.ax"
        expect 2 'Needs Tier 2 Sim' "$AXIOM" check "$out/proof.ax"
        expect 0 'Tier 0 Safety' "$AXIOM" check "$out/scalar.ax"
    fi
    expect 3 "\`$jump\` outside of \`while\`" "$compiler" --llvm "$out/outside.ax" "$out/rejected"
    expect 2 "expected \`;\`" "$compiler" --llvm "$out/missing.ax" "$out/rejected"
    expect 3 'no path reaches' "$compiler" --llvm "$out/dead.ax" "$out/rejected"
    unproven="UNPROVEN \`main\`: the self-hosted prover cannot use \`$jump\`"
    expect 5 "$unproven" "$compiler" --verify-only "$out/proof.ax"
    expect 5 "$unproven" "$compiler" --llvm "$out/proof.ax" "$out/rejected"
    for backend in --wasm --arm64 --x86_64; do
        expect 6 "\`$jump\` is not in the subset of this backend: use --llvm" \
            "$compiler" "$backend" "$out/scalar.ax" "$out/rejected"
    done
done

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/loops.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    sed '/^[+-] /d' "$out/expected" > "$out/results"
    diff -u "$out/results" "$out/reference"
fi

"$compiler" --llvm "$out/loops.ax" "$out/loops.ll"
sed -e 's/@axiom_vec_new(/@trace_vec_new(/g' \
    -e 's/@axiom_vec_drop(/@trace_vec_drop(/g' \
    -e 's/@axiom_arena_enter(/@trace_arena_enter(/g' \
    -e 's/@axiom_arena_exit(/@trace_arena_exit(/g' \
    "$out/loops.ll" > "$out/traced.ll"
set -- "$out/traced.ll" "$out/trace.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/loops"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/loops" > "$out/actual"
diff -u "$out/expected" "$out/actual"

echo 'PASS while break and continue, nested cleanup and unsupported cases'
