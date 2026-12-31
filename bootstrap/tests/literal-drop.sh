#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/literal-drop.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-literal-drop.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/demo.ax" <<'AX'
module demo

fn first(v: Vec<u64>) -> u64 {
    v;
    v[0]
}

fn result(n: u64) -> u64 uses { Console } {
    Console.print("returning", n);
    n
}

fn combine(a: Vec<u64>, b: Vec<u64>, c: Vec<u64>) -> u64 uses { Console } {
    Console.print("inside", a[0], b[0], c[0]);
    a[0] + b[0] + c[0]
}

fn choose(early: bool) -> u64 uses { Console } {
    let outer = [30];
    let mut i: u64 = 0;
    while i < 2 {
        let mut local = Vec.new();
        local.push(i + 4);
        if early {
            let extra = [8];
            return result(first(outer) + first(local) + first(extra));
        } else {
            let inner = [i];
            Console.print("inner", first(inner));
        }
        Console.print("iteration", i, first(local));
        i += 1;
    }
    result(outer[0])
}

fn main() -> u64 uses { Console } {
    let mut v = Vec.new();
    v.push(7);
    v;
    Console.print("borrow", first(v), v[0]);
    [9, 10];
    Vec.new();
    Console.print("kept", v[0]);

    let normal = choose(false);
    Console.print("normal", normal);
    let early = choose(true);
    Console.print("early", early);

    arena {
        let a = [11];
        let mut b = Vec.new();
        b.push(12);
        Console.print("arena", first(a), first(b));
    }
    let total = combine([result(14)], v, [result(21)]);
    Console.print("after", total, v[0]);
    v[0]
}
AX

# Count executed calls, including drops that are no-ops for arena storage.
# Interleaving with program output checks scope boundaries as well as totals.
cat > "$out/trace.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
extern void *axiom_vec_new(void);
extern void axiom_vec_drop(void *);
extern void axiom_arena_enter(void);
extern void axiom_arena_exit(void);

// All owners in this program have nested lifetimes, including call arguments.
static void *live[16];
static unsigned depth;
void *trace_vec_new(void) {
    static unsigned created;
    printf("+ %u\n", ++created);
    if (depth == sizeof live / sizeof live[0]) abort();
    void *v = axiom_vec_new();
    live[depth++] = v;
    return v;
}
void trace_vec_drop(void *v) {
    static unsigned dropped;
    if (!depth || live[--depth] != v) abort();
    printf("- %u\n", ++dropped);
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
+ 1
borrow 7 7
+ 2
- 1
+ 3
- 2
kept 7
+ 4
+ 5
+ 6
inner 0
- 3
iteration 0 4
- 4
+ 7
+ 8
inner 1
- 5
iteration 1 5
- 6
returning 30
- 7
normal 30
+ 9
+ 10
+ 11
returning 42
- 8
- 9
- 10
early 42
+ arena
+ 12
+ 13
arena 11 12
- 11
- 12
- arena
+ 14
returning 14
+ 15
returning 21
inside 14 7 21
- 13
- 14
after 42 7
- 15
[Axiom Stage-1 Native] 7
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/demo.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    sed '/^[+-] /d' "$out/expected" > "$out/results"
    diff -u "$out/results" "$out/reference"
fi

"$compiler" --llvm "$out/demo.ax" "$out/demo.ll"
sed -e 's/@axiom_vec_new(/@trace_vec_new(/g' \
    -e 's/@axiom_vec_drop(/@trace_vec_drop(/g' \
    -e 's/@axiom_arena_enter(/@trace_arena_enter(/g' \
    -e 's/@axiom_arena_exit(/@trace_arena_exit(/g' \
    "$out/demo.ll" > "$out/traced.ll"
set -- "$out/traced.ll" "$out/trace.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/demo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/demo" > "$out/actual"
diff -u "$out/expected" "$out/actual"

echo 'PASS Vec literal and Vec.new() lifetimes'
