#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/vecmove.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-vecmove.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Each vector must have exactly one drop, in any order. A moved variable drops a null handle.
cat > "$out/trace.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
extern void *axiom_vec_new(void);
extern void axiom_vec_drop(void *);

static void *live[256];
static unsigned count;
__attribute__((destructor)) static void check_leaks(void) {
    if (!count) return;
    fprintf(stderr, "%u vectors were not dropped\n", count);
    _Exit(97);
}
void *trace_vec_new(void) {
    if (count == sizeof live / sizeof live[0]) abort();
    return live[count++] = axiom_vec_new();
}
void trace_vec_drop(void *v) {
    if (!v) return;
    for (unsigned i = 0; i < count; i++) {
        if (live[i] != v) continue;
        live[i] = live[--count];
        axiom_vec_drop(v);
        return;
    }
    fputs("a vector was dropped twice\n", stderr);
    _Exit(98);
}
C

link() {
    sed 's/@axiom_vec_new(/@trace_vec_new(/g; s/@axiom_vec_drop(/@trace_vec_drop(/g' "$1.ll" > "$1.trace.ll"
    set -- "$1.trace.ll" "$out/trace.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}

# Compares the output with the Rust CLI if AXIOM is set, and with $out/NAME.expected always.
run() {
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$out/$1.ax" > "$out/rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
        diff -u "$out/$1.expected" "$out/reference"
    fi
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    link "$out/$1"
    "$out/$1" > "$out/actual"
    diff -u "$out/$1.expected" "$out/actual"
}

cat > "$out/common" <<'AX'
module owners

enum Bad { Large }

fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn same(take v: Vec<u64>) -> Vec<u64> { v }
fn grow(mut v: Vec<u64>, x: u64) -> u64 { v.push(x); v.len() }
fn size(v: Vec<u64>) -> u64 { v.len() }
fn small(n: u64) -> Result<u64, Bad> { if n > 2 { return Err(Bad.Large); } Ok(n) }
fn two(take a: Vec<u64>, n: u64, take b: Vec<u64>) -> u64 { a.len() * 100 + n * 10 + b.len() }
AX

cat "$out/common" - > "$out/moves.ax" <<'AX'
fn swap(take v: Vec<u64>, i: u64, j: u64) -> Vec<u64> {
    let t = v.get(i);
    v.set(i, v.get(j));
    v.set(j, t);
    v
}

fn write(mut v: Vec<u64>, x: u64) { v.set(0, x); }

fn either(c: bool, take v: Vec<u64>) -> Vec<u64> {
    if c { v } else { [7] }
}

fn on_one_path(c: bool) -> u64 {
    let v = [1, 2];
    if c { let _n = eat(take v); }
    let w = [3];
    if c && eat(take w) == 1 { return 1; }
    2
}

fn from_loop(take v: Vec<u64>, n: u64) -> Vec<u64> {
    let mut i: u64 = 0;
    while i < 5 {
        let w = [i];
        if i == n { return w; }
        if i == 3 { return v; }
        i += 1;
    }
    [7, 8, 9]
}

fn jumps() -> u64 {
    let mut sum: u64 = 0;
    let mut i: u64 = 0;
    while i < 5 {
        i += 1;
        let v = [i];
        let w = [i, i];
        if i == 2 { let _n = eat(take v); continue; }
        if i == 4 { let _n = eat(take w); break; }
        sum += v.len() + eat(take w);
    }
    sum * 10 + i
}

fn attempt(n: u64) -> Result<u64, Bad> {
    let a = [1, 2];
    let r = two(take [5, small(n)?], small(n + 1)?, take a);
    Ok(r)
}

fn outcome(n: u64) -> u64 {
    match attempt(n) { Ok(r) => r, Err(_) => 5 }
}

fn fill(take v: Vec<u64>, n: u64) -> Vec<u64> {
    if n == 0 { return v; }
    v.push(n);
    fill(take v, n - 1)
}

fn main() -> u64 uses { Console } {
    let a = swap(take [1, 2, 3], 0, 2);
    Console.print("swap", a.get(0), a[1], a.get(2), a.contains(3));
    let mut b = swap(take a, 1, 1);
    write(mut b, 9);
    Console.print("write", b.get(0), grow(mut b, b.len()), b.get(3));
    b.push(grow(mut b, 5));
    Console.print("order", b.get(4), b.get(5));
    let c = either(true, take [1, 2]);
    let d = either(false, take [1, 2]);
    Console.print("either", c.len(), d.len());
    Console.print("one path", on_one_path(true), on_one_path(false));
    let e = from_loop(take [1, 2], 1);
    let f = from_loop(take [1, 2], 9);
    Console.print("loop", e.len(), f.len(), jumps());
    Console.print("question", outcome(1), outcome(2), outcome(7));
    let g = fill(take Vec.new(), 20);
    Console.print("fill", g.len(), g.get(19));
    same(take [1]);
    Console.print("borrow", size(same(take same(take [1, 2]))));
    arena {
        let h = same(take [4, 5]);
        Console.print("arena", h.len(), eat(take h));
    }
    let g = same(take [8]);
    size(g) + eat(take g)
}
AX
cat > "$out/moves.expected" <<'TRACE'
swap 3 2 1 true
write 9 4 3
order 5 5
either 2 1
one path 1 2
loop 1 2 64
question 222 5 5
fill 20 1
borrow 2
arena 2 2
[Axiom Stage-1 Native] 2
TRACE
run moves

# The sorting examples have no main of their own.
sorted() {
    cat "examples/$1.ax" - > "$out/$2.ax" <<'AX'

fn sorted(take v: Vec<u64>) -> u64 {
    let s = sort(take v);
    s.get(0) * 1000 + s.get(1) * 100 + s.get(2) * 10 + s.get(3)
}
fn main() -> u64 {
    sorted(take [4, 3, 2, 1]) + sorted(take [2, 4, 1, 3]) + sorted(take [1, 1, 0, 1])
}
AX
    echo '[Axiom Stage-1 Native] 2579' > "$out/$2.expected"
    run "$2"
}
sorted sort_check/four network
sorted insertion_check/sort insertion

reject() {
    cat "$out/common" - > "$out/$1.ax" <<AX
$2
fn main() -> u64 { 0 }
AX
    status=0
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$3" ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$4" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$1" "$3" "$4" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $5 in accepted) ok=0 ;; *) ok=2 ;; esac
        if [ "$status" -ne "$ok" ] || { [ "$ok" -eq 2 ] && ! grep -Fq "$5" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$5" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
}

moved='use of moved variable `v`'
alias='an earlier argument of this call'
reject after_move 'fn f() -> u64 { let v = [1]; eat(take v) + v.len() }' 3 "$moved" AFFINE_USE_AFTER_MOVE
reject after_index 'fn f() -> u64 { let v = [1]; eat(take v) + v[0] }' 3 "$moved" AFFINE_USE_AFTER_MOVE
reject after_branch 'fn f(c: bool) -> u64 { let v = [1]; if c { let _n = eat(take v); } v.len() }' \
    3 "$moved" AFFINE_USE_AFTER_MOVE
reject after_else 'fn f(c: bool) -> u64 { let v = [1]; if c { return 1; } else { let _n = eat(take v); } v.len() }' \
    3 "$moved" AFFINE_USE_AFTER_MOVE
reject after_and 'fn f(c: bool) -> u64 { let v = [1]; if c && eat(take v) == 1 { return 1; } v.len() }' \
    3 "$moved" AFFINE_USE_AFTER_MOVE
reject receiver 'fn f() { let mut v = [1]; v.set(0, eat(take v)); }' 3 "$moved" MVS_ALIASING_VIOLATION
reject index 'fn f() -> u64 { let v = [1]; v[eat(take v) - 1] }' 3 "$moved" MVS_ALIASING_VIOLATION
reject loop 'fn f() { let v = [1]; let mut i: u64 = 0; while i < 2 { i += eat(take v); } }' \
    3 'cannot move the outer vector' AFFINE_USE_AFTER_MOVE
reject loop_break 'fn f() -> u64 { let v = [1]; while true { let _n = eat(take v); break; } v.len() }' \
    3 'cannot move the outer vector' AFFINE_USE_AFTER_MOVE
reject loop_guard 'fn f() { let v = [1]; while eat(take v) == 2 { } }' \
    3 'condition cannot move a vector' AFFINE_USE_AFTER_MOVE

reject twice 'fn f() -> u64 { let v = [1]; two(take v, 1, take v) }' 3 "$moved" AFFINE_USE_AFTER_MOVE
both='fn both(mut a: Vec<u64>, b: Vec<u64>) -> u64 { a.push(1); b.len() }'
reject mut_shared "$both fn f() -> u64 { let mut v = [1]; both(mut v, v) }" 3 "$alias" MVS_ALIASING_VIOLATION
reject shared_mut 'fn b(a: Vec<u64>, mut b: Vec<u64>) -> u64 { b.push(1); a.len() }
fn f() -> u64 { let mut v = [1]; b(v, mut v) }' 3 "$alias" MVS_ALIASING_VIOLATION
reject mut_mut 'fn b(mut a: Vec<u64>, mut b: Vec<u64>) { b.push(1); a.push(1); }
fn f() { let mut v = [1]; b(mut v, mut v); }' 3 "$alias" MVS_ALIASING_VIOLATION
reject shared_take 'fn b(a: Vec<u64>, n: u64) -> u64 { a.len() + n }
fn f() -> u64 { let v = [1]; b(v, eat(take v)) }' 3 "$alias" MVS_ALIASING_VIOLATION

reject no_take 'fn f() -> u64 { let v = [1]; eat(v) }' 3 'with `take`' AFFINE_MISSING_TAKE
reject no_take_new 'fn f() -> u64 { eat([1]) }' 3 'with `take`' AFFINE_MISSING_TAKE
reject no_mut 'fn f() -> u64 { let mut v = [1]; grow(v, 1) }' 3 'with `mut`' MVS_MISSING_MUT
reject immutable 'fn f() -> u64 { let v = [1]; grow(mut v, 1) }' 3 'immutable binding' MVS_IMMUTABLE_BORROW_AS_MUT
reject result_immutable 'fn f() { let v = same(take [1]); v.push(1); }' 3 'immutable binding' IMMUTABLE_MUTATION
reject take_borrowed 'fn f(v: Vec<u64>) -> u64 { eat(take v) }' 3 'cannot move the borrowed vector' MVS_MOVE_FROM_BORROW
reject take_lent 'fn f(mut v: Vec<u64>) -> u64 { eat(take v) }' 3 'cannot move the borrowed vector' MVS_MOVE_FROM_BORROW
reject return_borrowed 'fn f(v: Vec<u64>) -> Vec<u64> { v }' 3 'cannot return the borrowed vector' MVS_BORROW_ESCAPE_RETURN
reject return_lent 'fn f(mut v: Vec<u64>) -> Vec<u64> { return v; }' 3 'cannot return the borrowed vector' MVS_BORROW_ESCAPE_RETURN
reject scalar_mut 'fn f(mut n: u64) { n += 1; }' 2 'only Vec<u64> parameters may be `mut`' accepted
reject outer_arena 'fn f() { let mut v = [1]; arena { let _n = grow(mut v, 1); } }' 3 'outside of the `arena`' accepted

cat "$out/common" - > "$out/backend.ax" <<'AX'
fn main() -> u64 { eat(take same(take [1])) }
AX
for backend in --wasm --arm64 --x86_64; do
    status=0
    "$compiler" "$backend" "$out/backend.ax" "$out/backend.bin" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne 6 ] || [ -e "$out/backend.bin" ] || ! grep -Fq 'use --llvm' "$out/log"; then
        printf '%s: expected exit 6, got %s\n' "$backend" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
done

echo 'PASS moved, lent and returned Vec<u64> values'
