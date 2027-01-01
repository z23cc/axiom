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
# With `infer`, Rust first writes the loop invariants down that it needs for a proof.
run() {
    if [ -n "${AXIOM:-}" ]; then
        cp "$out/$1.ax" "$out/reference.ax"
        if [ "${2:-}" = infer ]; then
            "$AXIOM" infer-specs "$out/reference.ax" --write > "$out/log"
        fi
        "$AXIOM" run "$out/reference.ax" > "$out/rust"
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

cat examples/insertion_check/argsort.ax - > "$out/argsort.ax" <<'AX'
fn main() -> u64 {
    let v = [30, 10, 20, 10];
    let ids = argsort(v);
    ids.get(0) * 1000 + ids.get(1) * 100 + ids.get(2) * 10 + ids.get(3)
}
AX
echo '[Axiom Stage-1 Native] 1320' > "$out/argsort.expected"
run argsort

# Contracts that count elements leave no code.
cat examples/stable_indices/argsort.ax - > "$out/stable.ax" <<'AX'
fn main() -> u64 {
    let v = [30, 10, 20, 10];
    let ids = argsort(v, 2);
    ids.get(0) * 1000 + ids.get(1) * 100 + ids.get(2) * 10 + ids.get(3)
}
AX
echo '[Axiom Stage-1 Native] 1320' > "$out/stable.expected"
run stable infer
cat examples/quantifiers/permutation_sort.ax - > "$out/permutation.ax" <<'AX'
fn main() -> u64 {
    let s = sort(take [3, 1, 2, 1], 1);
    s.get(0) * 1000 + s.get(1) * 100 + s.get(2) * 10 + s.get(3)
}
AX
echo '[Axiom Stage-1 Native] 1123' > "$out/permutation.expected"
run permutation infer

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
reject mut_pop 'fn f() -> u64 { let mut v = [1]; grow(mut v, v.pop()) }' 3 "$alias" MVS_ALIASING_VIOLATION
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

# $1 is the exit code of --verify-only and $2 its output. Rust must agree if AXIOM is set:
# $4 is 0 if it proves the program, else 2.
verify() {
    status=0
    "$compiler" --verify-only "$3" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$2" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$3" "$1" "$2" "$status" >&2
        cat "$out/log" "$3" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$3" > "$out/rust" 2>&1 || status=$?
        if [ "$status" -ne "$4" ]; then
            printf '%s: expected Rust exit %s, got %s\n' "$3" "$4" "$status" >&2
            cat "$out/rust" "$3" >&2
            exit 1
        fi
    fi
}

verify 0 'PROVEN functions: 1' examples/compare_exchange/pair.ax 0
verify 0 'PROVEN functions: 1' examples/compare_exchange/four.ax 0
cat examples/compare_exchange/pair.ax - > "$out/exchange.ax" <<'AX'
fn main() -> u64 {
    let a = exchange(take [5, 2, 9], 0, 1, 2);
    let b = exchange(take a, 1, 2, 0);
    b.get(0) * 100 + b.get(1) * 10 + b.get(2)
}
AX
echo '[Axiom Stage-1 Native] 259' > "$out/exchange.expected"
run exchange

# Each edit breaks the code or the contract of a proved example.
broken() {
    sed "$2" "examples/compare_exchange/$1.ax" > "$out/broken.ax"
    if cmp -s "examples/compare_exchange/$1.ax" "$out/broken.ax"; then
        echo "no change: $2" >&2
        exit 1
    fi
    verify 5 'counterexample found' "$out/broken.ax" 2
}
broken pair '/v.set(j, t);/d'
broken pair 's/v.set(j, t);/v.set(j, v.get(i));/'
broken pair 's/, j < v.len()//'
broken pair 's/v.set(i, v.get(j));/v.set(j + 1, v.get(j));/'
broken pair 's/k == i || //'
broken pair 's/r.get(k) == old(v.get(k))/r.get(k) == r.get(i)/'
broken four '/if v.get(1) > v.get(2) {/,/^    }/d'
broken four 's/v.len() == 4/v.len() == 3/'
broken four 's/v.set(3, t);/v.set(3, v.get(3));/'
broken four 's/if old(v.get(3)) == key/if v.get(3) == key/'
broken four 's/if r.get(3) == key { 1 }/if r.get(3) == key { 2 }/'

put='fn put(take v: Vec<u64>, x: u64) -> Vec<u64> requires { v.len() > 0 }
    ensures |r| { r.len() == old(v.len()), r.get(0) == x } { v.set(0, x); v }
fn spoil(take v: Vec<u64>) -> u64 requires { v.len() > 0 } ensures |r| { v.get(0) == 5 } { v.set(0, 5); 1 }'
proof() {
    printf 'module proof\n%s\n%s\nfn main() -> u64 { 0 }\n' "$put" "$2" > "$out/proof.ax"
    case $1 in
        proved) verify 0 'PROVEN functions: 3' "$out/proof.ax" 0 ;;
        false) verify 5 'counterexample found' "$out/proof.ax" 2 ;;
        unproven) verify 5 'UNPROVEN `f`' "$out/proof.ax" 2 ;;
        unsupported) verify 5 'UNPROVEN `f`' "$out/proof.ax" 0 ;;
    esac
}
owned='fn f(take v: Vec<u64>, x: u64) -> u64 requires { v.len() > 1, v.get(0) == 3 } ensures'
lent='fn f(mut v: Vec<u64>, x: u64) requires { v.len() > 0 } ensures'
proof proved "$owned |r| { r == x } { let w = put(take v, 4); let u = put(take w, x); u[0] }"
proof proved "$owned |r| { r == old(v[1]) } { let t = v.get(1); v.set(1, x); v.set(0, v.get(1)); t }"
proof proved "$owned |r| { r == old(v.len()) } { let w = put(take put(take v, 1), 2); w.len() }"
proof proved "$lent { v.get(0) == x, v.len() == old(v.len()) } { if x > 3 { v.set(0, x) } else { v.set(0, x); } }"
proof proved "$lent { v.get(0) == 4 } {
    let mut i: u64 = 0; while i < x invariant { i <= x } { i += 1; } v.set(0, 4); }"
proof proved 'fn f(take a: Vec<u64>, take b: Vec<u64>, c: bool) -> Vec<u64> requires { a.len() == 1, b.len() == 2 }
    ensures |r| { r.len() == old(if c { a.len() } else { b.len() }) } { if c { a } else { b } }'

# The postcondition sees the final value, and old the entry value.
proof false "$lent { v.get(0) == old(v.get(0)) } { v.set(0, x) }"
proof false "$lent { v.get(0) == x } { if x > 3 { v.set(0, x) } }"
proof false "$owned |r| { r == old(v.get(0)) } { v.set(0, x); v.get(0) }"
proof false 'fn f(mut v: Vec<u64>, i: u64) requires { v.len() > 0 } ensures { v.len() > 0 } { v.set(i, 1); }'
proof false 'fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.get(0) == old(v.get(0)) } { v }'
proof false 'fn f(take v: Vec<u64>, i: u64) -> Vec<u64> ensures |r| { old(v.get(i)) == r.get(i) || i < 3 } { v }'
proof false 'fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 0 }
    ensures |r| { Range.new(0, r.len()).all(|i| r[i] == old(v[i])) } { v.set(0, 3); v }'
proof false 'fn f(take v: Vec<u64>) requires { v.len() > 0 } ensures { true } { v.set(0, v.get(0) + 1); }'

# A caller knows the contract of its callee, not what the callee leaves in a vector that it took.
proof unproven "$owned |r| { r == old(v.get(1)) } { let w = put(take v, 7); w.get(1) }"
proof unproven "$owned |r| { r == 9 } { let n = spoil(take v); n }"
proof unproven "$owned |r| { v.get(0) == 5 } { spoil(take v) }"
proof unproven "$owned |r| { v.len() == old(v.len()) } { spoil(take v) }"
proof unproven 'fn f(take v: Vec<u64>) -> u64 ensures |r| { r == 1 } { let w = put(take v, 1); w.get(0) }'
proof false "$lent { v.get(0) == old(v.get(0)) } {
    let mut i: u64 = 0; while i < x invariant { i <= x } { v.set(0, i); i += 1; } }"
proof unproven 'fn one(mut v: Vec<u64>) requires { v.len() > 0 } ensures { v.get(0) == 1 } { v.set(0, 1); }
fn f(mut v: Vec<u64>) -> u64 requires { v.len() > 0 } ensures |r| { r == old(v.get(0)) } { one(mut v); v.get(0) }'
proof proved "$owned |r| { r == 1 + old(v.len()) } { v.push(1); v.len() }"
proof false "$owned |r| { r == old(v.len()) } { v.push(1); v.len() }"
proof unsupported "$owned |r| { r == old(v.len()) - 1 } { let n = v.pop(); v.len() }"

# The entry value of a vector proves no precondition after the vector changed.
strict() {
    printf 'module strict\n%s\n%s\n' "$put" "$3" > "$out/strict.ax"
    verify "$1" "$2" "$out/strict.ax" "$4"
}
strict 5 'UNPROVEN `requires` of `put`' 'fn main() -> u64 { f(take [1]) }
fn f(take v: Vec<u64>) -> u64 requires { v.len() > 0 } { let _n = v.pop(); let w = put(take v, 1); w.len() }' 2
strict 0 'VERIFY OK' 'fn main() -> u64 { let v = [1, 2]; let w = put(take v, 1); let u = put(take [3], 2); w.len() + u.len() }' 0

reject old_result 'fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == old(r.len()) } { v }' \
    3 'did not exist at the start' OLD_OF_LOCAL
reject old_range 'fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { Range.new(0, r.len()).all(|i| r[i] == old(r[i])) } { v }' \
    3 'did not exist at the start' OLD_OF_LOCAL
reject old_body 'fn f(x: u64) -> u64 { old(x) }' 2 '`old` outside of `ensures` and `invariant`' OLD_OUTSIDE_CONTRACT
reject old_requires 'fn f(x: u64) -> u64 requires { old(x) > 1 } { x }' 2 '`old` outside of `ensures` and `invariant`' accepted

echo 'PASS moved, lent and returned Vec<u64> values and proofs of their contracts'
