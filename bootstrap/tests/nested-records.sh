#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/nested-records.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-nested-records.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/nested.ax" <<'AX'
module nested

struct Point { x: u64, y: u64 }
struct End { valid: bool, point: Point }
struct Segment { id: u64, start: End, finish: End, weight: u64 }

fn make(p: Point) -> Segment {
    new Segment {
        finish: new End { point: new Point { y: 4294967301, x: 37 }, valid: false },
        weight: 8,
        start: new End { valid: true, point: p },
        id: 11
    }
}

fn reverse(s: Segment) -> Segment {
    let mut copy = s;
    copy.start = s.finish;
    copy.finish = s.start;
    return copy;
}

fn show(s: Segment) -> u64 uses { Console } {
    Console.print(s.id, s.start.valid, s.start.point.x, s.start.point.y);
    Console.print(s.finish.valid, s.finish.point.x, s.finish.point.y, s.weight);
    s.start.point.x + s.finish.point.x
}

fn main() -> u64 uses { Console } {
    let mut original = make(new Point { x: 5, y: 19 });
    let reversed = reverse(original);
    let before = show(original);
    original.start = new End { valid: false, point: new Point { x: 1, y: 2 } };
    let after = show(original);
    let total = show(reversed);
    if before == total && after == 38 { return total; }
    0
}
AX

cat > "$out/expected" <<'TRACE'
11 true 5 19
false 37 4294967301 8
11 false 1 2
false 37 4294967301 8
11 false 37 4294967301
true 5 19 8
[Axiom Stage-1 Native] 42
TRACE

cat > "$out/direct.ax" <<'AX'
module direct
struct Node { tag: u64, next: Node }
fn main() -> u64 { 0 }
AX

cat > "$out/indirect.ax" <<'AX'
module indirect
struct Left { right: Right }
struct Right { flag: bool, left: Left }
fn main() -> u64 { 0 }
AX

reject_cycle() {
    name=$1
    expected=$2
    diagnostic=$3
    shift 3
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log" || [ -e "$out/$name.ll" ]; then
        printf '%s: expected exit %s, "%s" and no IR, got exit %s\n' \
            "$name" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/nested.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
    for name in direct indirect; do
        reject_cycle "$name" 2 '[RECURSIVE_STRUCT]' "$AXIOM" check "$out/$name.ax"
    done
fi

"$compiler" --llvm "$out/nested.ax" "$out/nested.ll"
set -- "$out/nested.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/nested"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/nested" > "$out/actual"
diff -u "$out/expected" "$out/actual"

for name in direct indirect; do
    reject_cycle "$name" 3 'recursive struct' "$compiler" --llvm "$out/$name.ax" "$out/$name.ll"
done

echo 'PASS nested structs by value and recursive struct rejection'
