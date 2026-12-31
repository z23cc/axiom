#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/module-path.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-module-path.XXXXXXXX")
out=$(cd "$out" && pwd -P)
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log" || [ -e "$out/rejected.ll" ]; then
        printf '%s: expected exit %s, /%s/ and no rejected IR, got exit %s\n' \
            "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Each successful lookup supplies a function absent from the lower-priority file.
accept() {
    if [ "$mode" = rust ]; then
        expect 0 ' => 42$' "$AXIOM" run "$1"
    else
        expect 0 "VERIFY OK .*modules: $2 " "$compiler" --verify-only "$1"
    fi
}

reject() {
    if [ "$mode" = rust ]; then
        expect 1 "$3" "$AXIOM" check "$1"
    else
        expect 1 "$2" "$compiler" --llvm "$1" "$out/rejected.ll"
    fi
}

# Load the complete sources. The current subset must reach the indicated
# syntax error, with no IR, after resolving all imports.
subset() {
    if [ "$mode" = rust ]; then
        expect 0 "Loaded multi-file workspace \($2 modules\)" "$AXIOM" check "$1"
    else
        expect 2 "$3" "$compiler" --llvm "$1" "$out/rejected.ll"
    fi
}

for mode in rust bootstrap; do
    if [ "$mode" = rust ] && [ -z "${AXIOM:-}" ]; then continue; fi
    dir=$out/$mode
    mkdir -p "$dir/app" "$dir/vendor/src"

    # Like edge -> ledger, gateway -> ledger, with a repeated import and a cycle.
    cat > "$dir/edge.ax" <<'AX'
pure module edge
import ledger;
import ledger;
import gateway;
fn main() -> u64 { start() + invoke() }
AX
    cat > "$dir/ledger.ax" <<'AX'
pure module ledger
import gateway;
fn start() -> u64 { 20 }
AX
    cat > "$dir/gateway.ax" <<'AX'
pure module gateway
import ledger;
fn invoke() -> u64 { start() + 2 }
AX
    accept "$dir/edge.ax" 3
    echo 'pure module ledger' > "$dir/gateway.ax"
    reject "$dir/edge.ax" 'another name than its import' "module 'ledger' has two files"

    for path in '../ledger' '"/ledger"' '9ledger'; do
        printf 'module echo\nimport %s;\nfn main() -> u64 { 42 }\n' "$path" > "$dir/app/echo.ax"
        reject "$dir/app/echo.ax" 'import' 'expected imported module name'
    done
    printf 'module echo\nimport reactor;\nfn main() -> u64 { 42 }\n' > "$dir/app/echo.ax"
    reject "$dir/app/echo.ax" 'cannot read this module' "imports 'reactor'"

    # Use a different directory and dependency name from examples/reactor.
    cat > "$dir/package" <<'TOML'
[package]
name = "echo"
version = "0.1.0"
entry = "echo.ax"

[dependencies]
TOML
    cp "$dir/package" "$dir/app/axiom.toml"
    echo 'transport = { path = "../vendor" }' >> "$dir/app/axiom.toml"
    echo 'module transport
fn remote() -> u64 { 42 }' > "$dir/vendor/src/transport.ax"
    printf 'module echo\nimport transport;\nfn main() -> u64 { remote() }\n' > "$dir/app/echo.ax"
    accept "$dir/app/echo.ax" 2
    mkdir "$dir/app/transport"
    printf 'module transport\nfn nested() -> u64 { 42 }\n' > "$dir/app/transport/mod.ax"
    printf 'module echo\nimport transport;\nfn main() -> u64 { nested() }\n' > "$dir/app/echo.ax"
    accept "$dir/app/echo.ax" 2
    echo 'module transport
fn nearby() -> u64 { 42 }' > "$dir/app/transport.ax"
    printf 'module echo\nimport transport;\nfn main() -> u64 { nearby() }\n' > "$dir/app/echo.ax"
    accept "$dir/app/echo.ax" 2

    # Rust allows absolute dependency paths. Bootstrap accepts relative paths only.
    rm "$dir/app/transport.ax" "$dir/app/transport/mod.ax"
    cp "$dir/package" "$dir/app/axiom.toml"
    printf 'transport = { path = "%s/vendor" }\n' "$dir" >> "$dir/app/axiom.toml"
    printf 'module echo\nimport transport;\nfn main() -> u64 { remote() }\n' > "$dir/app/echo.ax"
    if [ "$mode" = rust ]; then
        accept "$dir/app/echo.ax" 2
    else
        expect 1 'dependency' "$compiler" --llvm "$dir/app/echo.ax" "$out/rejected.ll"
    fi

    printf 'pure module gateway\nimport std_json_value;\nfn main() -> u64 { 42 }\n' > "$dir/gateway.ax"
    json_error="std_json_value:[0-9]+:[0-9]+: .*found \`pub\`"
    subset "$dir/gateway.ax" 2 "$json_error"
    cp src/stdlib/std_json_value.ax "$dir/std_json_value.ax"
    subset "$dir/gateway.ax" 2 "$json_error"
    echo '// changed' >> "$dir/std_json_value.ax"
    reject "$dir/gateway.ax" 'standard library' 'standard library'

    subset examples/ledger/edge.ax 4 "gateway:[0-9]+:[0-9]+: \`[?]\` is not in the self-hosted subset"
    subset examples/reactor/echo.ax 2 "echo:[0-9]+:[0-9]+: \`break\` is not in the self-hosted subset"
    echo "PASS $mode module lookup for ledger and reactor"
done
