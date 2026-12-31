#!/bin/sh
# Run from the repository root. Set AXIOM to also check against the Rust CLI.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/gpu-apply.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-gpu-apply.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log"; then
        printf '%s: expected exit %s and "%s", got exit %s\n' "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

link_llvm() {
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O0 -Wno-override-module "$@"
}

example=examples/systems/gpu_custom_shader.ax
cat > "$out/shader.expected" <<'TRACE'
Custom Metal Shader + E-Graph Fused Sum: 1062525750000
[Axiom Stage-1 Native] 1062525750000
TRACE

cat > "$out/trace.ax" <<'AX'
module trace
table Ledger { amount: u64, }

@gpu fn inc(x: u64) -> u64 { x + 1 }
@gpu fn scale(x: u64, k: u64) -> u64 requires { x < 10, k > 0, k < 10 } { x * 10 + k }

fn probe(k: u64) -> u64 uses { Console } {
    Console.print("arg", k);
    k
}

fn main() -> u64 uses { Ledger, Console } {
    // Even with no rows, evaluate the scalar once but never enter the kernel.
    Ledger.gpu_apply(amount, scale, probe(0));
    Console.print("empty", Ledger.len(), Ledger.sum(amount));

    Ledger.fill_seq(3, 2);
    Ledger.gpu_apply(amount, inc);
    Console.print("unary", Ledger[0].amount, Ledger[1].amount, Ledger[2].amount);
    let amount = inc(6);
    Ledger.gpu_apply(amount, scale, probe(amount));
    Console.print("binary", Ledger[0].amount, Ledger[1].amount, Ledger[2].amount);
    Ledger.sum(amount)
}
AX
cat > "$out/trace.expected" <<'TRACE'
arg 0
empty 0 0
unary 3 4 5
arg 7
binary 37 47 57
[Axiom Stage-1 Native] 141
TRACE

# Only the last row violates the precondition.
cat > "$out/bounds.ax" <<'AX'
module bounds
table Ledger { amount: u64, }
@gpu fn bounded(x: u64) -> u64 requires { x < 3 } { x }
fn main() -> u64 uses { Ledger } {
    Ledger.fill_seq(3, 1);
    Ledger.gpu_apply(amount, bounded);
    Ledger.sum(amount)
}
AX

if [ -n "${AXIOM:-}" ]; then
    # The million-row example exceeds the interpreter's step limit.
    "$AXIOM" build "$example" --target native --no-cache -o "$out/reference"
    "$out/reference" > "$out/rust"
    sed '$s/^\[Axiom Native\]/[Axiom Stage-1 Native]/' "$out/rust" > "$out/actual"
    diff -u "$out/shader.expected" "$out/actual"
    "$AXIOM" run "$out/trace.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/actual"
    diff -u "$out/trace.expected" "$out/actual"
    expect 1 'requires violated' "$AXIOM" run "$out/bounds.ax"
fi

expect 0 'PROVEN functions: 1' "$compiler" "$example" "$out/shader.ll"
"$compiler" "$out/trace.ax" "$out/trace.ll"
for case_name in shader trace; do
    link_llvm "$case_name"
    "$out/$case_name" > "$out/actual"
    diff -u "$out/$case_name.expected" "$out/actual"
done

unproven="UNPROVEN \`requires\`"
expect 5 "$unproven" "$compiler" --verify-only "$out/bounds.ax"
expect 0 "$unproven" "$compiler" "$out/bounds.ax" "$out/bounds.ll"
link_llvm bounds
expect 102 'assertion failed' "$out/bounds"

unary='@gpu fn step(x: u64) -> u64 { x + 1 }'
binary='@gpu fn step(x: u64, k: u64) -> u64 { x * k }'
apply='Ledger.gpu_apply(amount, step); 0'
reject() {
    cat > "$out/$1.ax" <<AX
module $1
table Ledger { ${6-amount: u64,} }
${5-$unary}
fn main() -> u64 uses { ${7-Ledger} } { $2 }
AX
    if [ -n "${AXIOM:-}" ]; then
        if [ "$4" = accepted ]; then
            "$AXIOM" check "$out/$1.ax" > /dev/null
        else
            expect 2 "[$4]" "$AXIOM" check "$out/$1.ax"
        fi
    fi
    expect 3 "$3" "$compiler" "$out/$1.ax" "$out/$1.ll"
    if [ -e "$out/$1.ll" ]; then
        echo "$1: unexpected IR for rejected program" >&2
        exit 1
    fi
}

arity='number of arguments'
reject short_call 'Ledger.gpu_apply(amount); 0' "$arity" ARG_COUNT_MISMATCH
reject long_call 'Ledger.gpu_apply(amount, step, 3, 5); 0' "$arity" ARG_COUNT_MISMATCH
reject extra_arg 'Ledger.gpu_apply(amount, step, 2); 0' "$arity" ARG_COUNT_MISMATCH
reject missing_arg "$apply" "$arity" ARG_COUNT_MISMATCH "$binary"
reject wrong_arg 'Ledger.gpu_apply(amount, step, true); 0' 'expected u64, found bool' TYPE_MISMATCH "$binary"
reject missing_column 'Ledger.gpu_apply(unknown, step); 0' 'column' UNKNOWN_FIELD
reject bad_column 'Ledger.gpu_apply(1, step); 0' 'column name' TYPE_MISMATCH
reject missing_kernel 'Ledger.gpu_apply(amount, absent); 0' 'undefined @gpu function' UNKNOWN_FUNCTION
reject bad_kernel 'Ledger.gpu_apply(amount, 4); 0' "name of a \`@gpu fn\`" TYPE_MISMATCH
reject no_annotation "$apply" "requires a \`@gpu fn\`" GPU_FN_REQUIRED '@gpu fn other(x: u64) -> u64 { x }
fn step(x: u64) -> u64 { x }'
reject no_value 'Ledger.gpu_apply(amount, step)' 'expected u64, found no value' RETURN_TYPE_MISMATCH
reject missing_effect "$apply" 'needs an effect' UNDECLARED_EFFECT "$unary" 'amount: u64,' ''
reject effectful "$apply" 'must be pure' GPU_FN_IMPURE '@gpu fn step(x: u64) -> u64 uses { Console } { x }'
reject undeclared "$apply" 'needs an effect' UNDECLARED_EFFECT '@gpu fn step(x: u64) -> u64 { Console.print(x); x }'
reject arg_effect 'Ledger.gpu_apply(amount, step, probe()); 0' 'needs an effect' UNDECLARED_EFFECT "$binary
fn probe() -> u64 uses { Console } { Console.print(2); 2 }"

# The subset checks declarations even if the kernel is never used.
reject no_param '0' 'one or two u64' accepted '@gpu fn step() -> u64 { 1 }'
reject too_many '0' 'one or two u64' accepted '@gpu fn step(x: u64, y: u64, z: u64) -> u64 { x }'
reject unused_effect '0' 'must be pure' accepted '@gpu fn step(x: u64) -> u64 uses { Console } { x }'

# Rust accepts more table shapes and kernel types than the bootstrap subset.
reject wide "$apply" 'column' accepted "$unary" 'amount: u64, fee: u64,'
reject wrong_table "$apply" 'u64' accepted "$unary" 'amount: bool,'
reject wrong_param "$apply" 'u64' accepted '@gpu fn step(x: bool) -> u64 { 1 }'
reject wrong_extra 'Ledger.gpu_apply(amount, step, false); 0' 'u64' accepted '@gpu fn step(x: u64, k: bool) -> u64 { x }'
reject wrong_return "$apply" 'u64' accepted '@gpu fn step(x: u64) -> bool { true }'

echo 'PASS @gpu functions and single-column CPU gpu_apply'
