#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/local-pre.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-local-pre.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' \
            "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

views=examples/proof_views.ax
queries=examples/quantifiers/queries.ax
cp "$views" "$out/views.ax"
cp "$queries" "$out/queries.ax"
# Each inner call must meet its own requires before choose can use its result.
sed 's/\[5, 6, 7\]/[4, 6, 7]/' "$views" > "$out/left.ax"
sed 's/filled(10, 8)/filled(10, 4)/' "$views" > "$out/right.ax"
sed 's/filled(10, 8)/filled(10, 10)/' "$views" > "$out/past_end.ax"

first() {
    {
        echo 'module demo'
        sed -n '/^fn first(/,/^}/p' "$views"
        echo "$2"
    } > "$out/$1.ax"
}
first empty 'fn main() -> u64 { let v = Vec.new(); first(v) }'
first pop 'fn main() -> u64 { let mut v = [5]; v.pop(); first(v) }'
# Neither the unrelated literal nor the callee formal named v constrains xs.
first unknown 'fn probe(xs: Vec<u64>) -> u64 { let v = [5]; first(xs) }
fn main() -> u64 { let empty = Vec.new(); probe(empty) }'
first alias 'fn main() -> u64 { let v = [5]; let xs = v; first(xs) }'

# Call directly so an earlier ordered(a) cannot short-circuit the runtime check.
pair() {
    {
        echo 'module demo'
        sed -n '/^fn ordered_pair(/,/^}/p' "$queries"
        echo "fn probe(flag: bool) -> u64 {
    $2
    if ordered_pair(data, $3) { return 42; }
    0
}
fn main() -> u64 { probe(true) }"
    } > "$out/$1.ax"
}
pair last 'let data = [1, 2, 3];' 2
pair zero 'let data = [1, 2, 3];' 0
pair length 'let data = [1, 2, 3];' 3
# The selected pair is ordered. Only the final adjacent pair is inverted.
pair inversion 'let data = [1, 2, 0];' 1
pair set 'let mut data = [1, 2, 3]; data.set(2, 0);' 1
pair push 'let mut data = [1, 2, 3]; data.push(0);' 1
pair branch 'let data = [1, 2, 3]; let mut k: u64 = 1; if flag { k = 3; }' k
# A write invalidates the literal even when the resulting sequence is ordered.
pair same 'let mut data = [1, 2, 3]; data.set(2, 3);' 1

invalid='left right past_end empty pop unknown zero length inversion set push branch'
if [ -n "${AXIOM:-}" ]; then
    expect 0 'Proven .*first#' "$AXIOM" check "$views"
    expect 0 'Proven .*ordered_pair#' "$AXIOM" check "$queries"
    expect 0 '=> 16$' "$AXIOM" run "$views"
    for name in queries last same; do
        expect 0 '=> 42$' "$AXIOM" run "$out/$name.ax"
    done
    for name in $invalid; do
        expect 1 'requires violated' "$AXIOM" run "$out/$name.ax"
    done
    # Rust permits a read-only alias. The bootstrap subset rejects the copy.
    expect 0 '=> 5$' "$AXIOM" run "$out/alias.ax"
fi

clang -O0 -ffunction-sections -c runtime/axiom_core.c -o "$out/core.o"
clang -O0 -ffunction-sections -c runtime/ax_bytes_hw.c -o "$out/bytes.o"
link_native() {
    set -- "$out/$1.ll" "$out/core.o" "$out/bytes.o" -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
}

prove() {
    src=$out/$1.ax
    pattern="Z3 Formal Verification: PROVEN functions: $2$"
    expect 0 "$pattern" "$compiler" --verify-only "$src"
    expect 0 "$pattern" "$compiler" --llvm "$src" "$out/$1.ll"
    if grep -q 'UNPROVEN' "$out/log"; then
        cat "$out/log" >&2
        exit 1
    fi
    # Even proven programs retain a runtime assertion for every requires clause.
    if [ "$(grep -Fc 'call void @axiom_fault(i32 6)' "$out/$1.ll")" -ne "$3" ]; then
        echo "$src: expected $3 runtime precondition checks" >&2
        exit 1
    fi
    link_native "$1"
    expect 0 "^\[Axiom Stage-1 Native\] $4$" "$out/$1"
}
prove views 3 5 16
prove queries 4 3 42
prove last 1 3 42

expect 3 'copies or moves a value with one owner' "$compiler" --verify-only "$out/alias.ax"
for name in $invalid same; do
    case $name in
        left|right) callee=choose ;;
        past_end) callee=filled ;;
        empty|pop|unknown) callee=first ;;
        *) callee=ordered_pair ;;
    esac
    expect 5 "UNPROVEN \`requires\` of \`$callee\`" "$compiler" --verify-only "$out/$name.ax"
    expect 0 'checked when the program runs: [1-9][0-9]*$' "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
    link_native "$name"
    if [ "$name" = same ]; then
        expect 0 '^\[Axiom Stage-1 Native\] 42$' "$out/$name"
    else
        expect 102 'assertion failed' "$out/$name"
    fi
done

echo 'PASS local vector literals, nested call preconditions and runtime checks'
