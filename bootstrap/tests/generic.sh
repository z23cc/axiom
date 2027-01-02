#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/generic.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
. bootstrap/tests/_native.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-fns.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

id='fn id<T>(x: T) -> T { x }'
choose='fn choose<T>(pick: bool, a: T, b: T) -> T { if pick { return a; } b }'
first='fn first<A, B>(a: A, b: B) -> A { let r: A = a; r }'
second='fn second<A, B>(a: A, b: B) -> B { b }'
swap_second='fn swap_second<X, Y>(x: X, y: Y) -> X { second(y, x) }'
cat > "$out/reuse.ax" <<AX
module reuse
$id
$choose
$first
$second
$swap_second
fn unused<T>(x: T) -> T { x }

fn main() -> u64 uses { Console } {
    let big = id(4294967338);
    let yes = id(true);
    let small = id(7);
    let no = id(false);
    let msg = id("ok");
    let flt = second(msg, 3.5);
    let swapped = swap_second(small, flt);
    let picked = first(big, no);
    Console.print(big, yes, small, no, msg, flt, swapped, picked);
    Console.print(choose(yes, big, small), choose(no, no, yes));
    Console.print(choose(no, big, small), choose(yes, no, yes));
    choose(id(yes), id(big), small) - 4294967296
}
AX

cat > "$out/expected" <<'TRACE'
4294967338 true 7 false ok 3.5 7 4294967338
4294967338 true
7 false
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/reuse.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

"$compiler" "$AX_ASM_MODE" "$out/reuse.ax" "$out/reuse.s"
"$compiler" "$AX_OBJ_MODE" "$out/reuse.ax" "$out/reuse.o"
if grep -q 'generic_.*_unused' "$out/reuse.s"; then
    echo "unused template produced an instance" >&2
    exit 1
fi
# Distinct per-call clones can produce the same trace. Check shared specializations too.
for instance in u64_id bool_id; do
    if ! awk -v sym="${AX_SYM_PFX}s1_generic_${instance}" '
        $0 == sym ":" { defs++ }
        END { exit !(defs == 1) }
    ' "$out/reuse.s"; then
        echo "expected one specialization definition for $instance" >&2
        exit 1
    fi
done
for instance in u64_choose bool_choose; do
    if ! awk -v sym="${AX_SYM_PFX}s1_generic_${instance}" '
        $0 == sym ":" { defs++ }
        $0 ~ "^[[:space:]]*(bl|call)[[:space:]]+" sym "$" { calls++ }
        END { exit !(defs == 1 && calls >= 2) }
    ' "$out/reuse.s"; then
        echo "expected one definition and multiple calls for $instance" >&2
        exit 1
    fi
done

ax_link_bin "$out/reuse" "$out/reuse.o"
"$out/reuse" > "$out/actual"
diff -u "$out/expected" "$out/actual"

reject() {
    printf 'module %s\n%s\n' "$1" "$5" > "$out/$1.ax"
    if [ -n "${AXIOM:-}" ]; then
        status=0
        "$AXIOM" check "$out/$1.ax" > "$out/rust" 2>&1 || status=$?
        case $4 in
            accepted) expected=0 ;;
            *) expected=2 ;;
        esac
        if [ "$status" -ne "$expected" ] || { [ "$4" != accepted ] && ! grep -Fq "[$4]" "$out/rust"; }; then
            printf '%s: expected Rust %s, got exit %s\n' "$1" "$4" "$status" >&2
            cat "$out/rust" >&2
            exit 1
        fi
    fi
    status=0
    "$compiler" "$AX_OBJ_MODE" "$out/$1.ax" "$out/$1.o" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || [ -e "$out/$1.o" ] || ! grep -Fq "$3" "$out/log"; then
        printf '%s: expected exit %s, "%s" and no IR, got exit %s\n' "$1" "$2" "$3" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Type-check templates before specialization, even if there are no calls.
reject unbound 3 'undefined variable' UNKNOWN_VAR 'fn f<T>(x: T) -> T { unknown }
fn main() -> u64 { 0 }'
reject concrete 3 'expected a generic type parameter' RETURN_TYPE_MISMATCH 'fn f<T>(x: T) -> T { 42 }
fn main() -> u64 { f(7) }'

reject mixed 3 'expected u64, found bool' TYPE_MISMATCH "$choose
fn main() -> u64 { choose(true, 42, false) }"
reject reverse 3 'expected bool, found u64' TYPE_MISMATCH "$choose
fn main() -> u64 { let x = choose(true, false, 42); 0 }"
reject wrong_flag 3 'expected bool, found u64' TYPE_MISMATCH "$choose
fn main() -> u64 { choose(1, 3, 7) }"
reject wrong_result 3 'expected u64, found bool' RETURN_TYPE_MISMATCH "$id
fn main() -> u64 { id(true) }"

# Rust accepts these signatures and calls outside the bootstrap subset.
reject no_inference 2 'cannot infer' accepted 'fn constant<T>() -> u64 { 7 }
fn main() -> u64 { constant() }'
reject entry 2 'generic main' accepted 'fn main<T>() -> u64 { 0 }'
reject nested_type 2 'only Vec<' accepted 'fn size<T>(v: Vec<T>) -> u64 { v.len() }
fn main() -> u64 { 0 }'
reject five_params 2 'up to 4 type parameters' accepted 'fn f<A, B, C, D, E>(a: A, b: B, c: C, d: D, e: E) -> A { a }
fn main() -> u64 { f(1, 2, 3, 4, 5) }'
reject struct_arg 3 'only scalar type arguments' accepted "struct S { n: u64 }
$id
fn main() -> u64 { let s = new S { n: 1 }; let x = id(s); x.n }"
reject shader 2 'generic' accepted "@gpu $id
fn main() -> u64 { 0 }"
reject effects 2 'generic' accepted 'fn id<T>(x: T) -> T uses { Console } { x }
fn main() -> u64 { 0 }'
reject contract 2 'generic' accepted 'fn zero<T>(x: T) -> u64 ensures |r| { r == 0 } { 0 }
fn main() -> u64 { 0 }'

echo 'PASS generic function specialization and reuse'
