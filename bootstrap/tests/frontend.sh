#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/frontend.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-frontend.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

run() {
    "$compiler" --llvm "$1.ax" "$1.ll" > "$1.log" || { cat "$1.log" >&2; exit 1; }
    set -- "$1" "$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$1"
    exe=$1
    shift
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
    "$exe" > "$exe.actual"
}

# FILE EXPECTED: the output of both compilers, with the result in the last line.
accept() {
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$1.ax" > "$1.rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$1.rust" > "$1.reference"
        printf '%s\n' "$2" | sed '$s/^/[Axiom Stage-1 Native] /' | diff -u - "$1.reference"
    fi
    run "$1"
    printf '%s\n' "$2" | sed '$s/^/[Axiom Stage-1 Native] /' | diff -u - "$1.actual"
}

# FILE EXIT DIAGNOSTIC RUST_DIAGNOSTIC
reject() {
    if [ -n "${AXIOM:-}" ]; then
        if "$AXIOM" check "$1.ax" > "$1.log" 2>&1 || ! grep -Fq "$4" "$1.log"; then
            echo "$1: expected Rust to report '$4'" >&2
            cat "$1.log" >&2
            exit 1
        fi
    fi
    for mode in --llvm --verify-only; do
        rm -f "$1.ll"
        status=0
        if [ "$mode" = --llvm ]; then
            "$compiler" --llvm "$1.ax" "$1.ll" > "$1.log" 2>&1 || status=$?
        else
            "$compiler" --verify-only "$1.ax" > "$1.log" 2>&1 || status=$?
        fi
        if [ "$status" -ne "$2" ] || [ -e "$1.ll" ] || ! grep -Fq "$3" "$1.log"; then
            echo "$1 $mode: expected exit $2, '$3' and no IR, got exit $status" >&2
            cat "$1.log" >&2
            exit 1
        fi
    done
}

# ---------------------------------------------------------------------------
# A module can use its own items and those of the modules that it imports.
# ---------------------------------------------------------------------------
mkdir "$out/imports"
dir=$out/imports
cat > "$dir/base.ax" <<'AX'
module base
struct Cell { n: u64 }
enum Side { Left, Right }
typestate Door { Open { v: u64 }, Shut { v: u64 } }
trait Sized { fn size(self) -> u64; }
table Log { v: u64 }
extern fn labs(x: i64) -> i64;
fn seven() -> u64 { 7 }
fn same<X>(x: X) -> X { x }
fn cell() -> Cell { new Cell { n: 3 } }
fn right() -> Side { Side.Right }
fn note() -> u64 uses { Log } { let _k = Log.insert(4); Log.len() }
impl Cell { fn get(self) -> u64 { self.n } }
AX
cat > "$dir/middle.ax" <<'AX'
module middle
import base;
fn a_cell() -> Cell { cell() }
fn a_side() -> Side { right() }
fn a_note() -> u64 uses { Log } { note() }
AX

# A value keeps its methods and fields where its type has no name.
cat > "$dir/through.ax" <<'AX'
module through
import middle;
fn main() -> u64 { let c = a_cell(); let seven = 4; c.get() + c.n + seven }
AX
accept "$dir/through" 10
cat > "$dir/direct.ax" <<'AX'
module direct
import middle;
import base;
fn main() -> u64 uses { Log } { let c: Cell = a_cell(); a_note() + seven() + same(c.n) }
AX
accept "$dir/direct" 11

unimported() {
    printf 'module demo\nimport middle;\n%s\n' "$2" > "$dir/$1.ax"
    reject "$dir/$1" "$3" 'is from a module that this module does not import' "$4"
}
unimported function 'fn main() -> u64 { seven() }' 3 '[UNKNOWN_FUNCTION]'
unimported generic 'fn main() -> u64 { same(4) }' 3 '[UNKNOWN_FUNCTION]'
unimported extern 'fn main() -> u64 uses { Ffi } { let x: i64 = 3; let y = sanitize(labs(x)); 0 }' 3 '[UNKNOWN_FUNCTION]'
unimported annotation 'fn main() -> u64 { let c: Cell = a_cell(); 0 }' 2 '[TYPE_MISMATCH]'
unimported parameter 'fn f(c: Cell) -> u64 { 0 }
fn main() -> u64 { 0 }' 2 '[UNKNOWN_TYPE]'
unimported literal 'fn main() -> u64 { let c = new Cell { n: 1 }; 0 }' 3 '[UNKNOWN_STRUCT]'
unimported pattern 'fn main() -> u64 { match a_side() { Side.Left => 1, Side.Right => 2 } }' 3 '[TYPE_MISMATCH]'
unimported state 'fn f(take d: Door<Open>) -> u64 { d.v }
fn main() -> u64 { 0 }' 2 '[UNKNOWN_TYPE]'
unimported effect 'fn main() -> u64 uses { Log } { a_note() }' 3 '[UNDECLARED_EFFECT]'
unimported table 'fn main() -> u64 uses { Log } { Log.len() }' 3 '[UNKNOWN_RECEIVER]'
unimported trait 'impl Sized for u64 { fn size(self) -> u64 { self } }
fn main() -> u64 { let x: u64 = 4; x.size() }' 3 '[UNKNOWN_RECEIVER]'

# The import of the entry module does not help the module that lacks one.
printf 'module low\nfn up() -> u64 { seven() }\n' > "$dir/low.ax"
printf 'module demo\nimport base;\nimport low;\nfn main() -> u64 { up() }\n' > "$dir/sibling.ax"
reject "$dir/sibling" 3 'does not import' '[UNKNOWN_FUNCTION]'

# The library modules that Stage-0 links by name need no import, others do.
printf 'module reader\nimport std_json_value;\nfn ok() -> bool { json_valid(json_value("12")) }\n' > "$dir/reader.ax"
printf 'module demo\nimport reader;\nfn main() -> u64 { if ok() && __json_is_u64_text("12") { 5 } else { 0 } }\n' > "$dir/linked.ax"
accept "$dir/linked" 5
printf 'module demo\nimport reader;\nfn main() -> u64 { if json_valid(json_value("12")) { 1 } else { 0 } }\n' > "$dir/library.ax"
reject "$dir/library" 3 'does not import' '[UNKNOWN_FUNCTION]'

# Only the entry module has the `main` of the program.
printf 'module part\nfn one() -> u64 { 1 }\nfn main() -> u64 { 9 }\n' > "$dir/part.ax"
printf 'module demo\nimport part;\nfn start() -> u64 { one() }\n' > "$dir/no_main.ax"
status=0
"$compiler" --llvm "$dir/no_main.ax" "$dir/no_main.ll" > "$dir/log" 2>&1 || status=$?
if [ "$status" -ne 6 ] || [ -e "$dir/no_main.ll" ] || ! grep -Fq 'the program has no `fn main()' "$dir/log"; then
    echo "no_main: got exit $status" >&2
    cat "$dir/log" >&2
    exit 1
fi

# The header names a module, and the importer finds it by its file.
mkdir "$out/names"
dir=$out/names
printf 'module ranges\nimport search;\nfn span() -> u64 { find() + 1 }\n' > "$dir/range.ax"
printf 'module finder\nimport range;\nfn find() -> u64 { 40 }\nfn again() -> u64 { span() }\n' > "$dir/search.ax"
printf 'module demo\nimport range;\nimport search;\nfn main() -> u64 { again() + 1 }\n' > "$dir/demo.ax"
accept "$dir/demo" 42
printf 'module app\nimport search;\nfn main() -> u64 { span() }\n' > "$dir/hidden.ax"
reject "$dir/hidden" 3 'does not import' '[UNKNOWN_FUNCTION]'
printf 'module ranges\nimport range;\nfn main() -> u64 { span() }\n' > "$dir/same.ax"
reject "$dir/same" 1 'this module has two files' 'has two files'
printf 'module range\nimport range;\nfn main() -> u64 { span() }\n' > "$dir/own.ax"
reject "$dir/own" 1 'belongs to two modules' "own name"
printf 'module std_math\nfn one() -> u64 { 1 }\n' > "$dir/math.ax"
printf 'module demo\nimport math;\nfn main() -> u64 { one() }\n' > "$dir/reserved.ax"
reject "$dir/reserved" 1 'belongs to the standard library' 'standard library'

echo 'PASS direct imports, transitive names, linked library items and module headers'
