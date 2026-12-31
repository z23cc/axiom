#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/enum-result.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-enum-result.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# Exercise the four std_json_value return shapes independently of JSON parsing.
cat > "$out/json.ax" <<'AX'
module json
enum JsonReadError { InvalidDocument, Missing, ExpectedU64, ExpectedBool, ExpectedStr }
struct JsonValue { kind: u64 }
struct Command { id: u64, size: u64 }

fn json_parse_value(kind: u64) -> Result<JsonValue, JsonReadError> {
    if kind == 1 {
        return new Result<JsonValue, JsonReadError>.Err { error: JsonReadError.InvalidDocument };
    }
    let value = new JsonValue { kind };
    new Result<JsonValue, JsonReadError>.Ok { value: value }
}
fn json_read_u64(v: JsonValue) -> Result<u64, JsonReadError> {
    if v.kind == 2 { return Err(JsonReadError.Missing); }
    if v.kind == 3 {
        return new Result<u64, JsonReadError>.Err { error: JsonReadError.ExpectedU64 };
    }
    new Result<u64, JsonReadError>.Ok { value: 4294967297 }
}
fn json_read_bool(v: JsonValue) -> Result<bool, JsonReadError> {
    if v.kind == 4 {
        return new Result<bool, JsonReadError>.Err { error: JsonReadError.ExpectedBool };
    }
    new Result<bool, JsonReadError>.Ok { value: v.kind != 6 }
}
fn json_read_str(v: JsonValue) -> Result<str, JsonReadError> {
    if v.kind == 5 {
        return new Result<str, JsonReadError>.Err { error: JsonReadError.ExpectedStr };
    }
    new Result<str, JsonReadError>.Ok { value: "hello" }
}
fn decode(kind: u64) -> Result<Command, JsonReadError> {
    let doc = json_parse_value(kind)?;
    let id = json_read_u64(doc)?;
    let yes = json_read_bool(doc)?;
    let text = json_read_str(doc)?;
    let size = if yes { Str.len(text) } else { 0 };
    Ok(new Command { id, size })
}
fn code(e: JsonReadError) -> u64 {
    match e {
        JsonReadError.InvalidDocument => 1,
        JsonReadError.Missing => 2,
        JsonReadError.ExpectedU64 => 3,
        JsonReadError.ExpectedBool => 4,
        JsonReadError.ExpectedStr => 5,
    }
}
fn report(kind: u64) -> u64 {
    match decode(kind) {
        Result<Command, JsonReadError>.Ok as ok => ok.value.id + ok.value.size,
        Result<Command, JsonReadError>.Err as err => code(err.error),
    }
}
fn text_or(r: Result<str, JsonReadError>) -> str {
    match r { Ok(s) => s, Err(_) => "bad" }
}
fn error_or(r: Result<str, JsonReadError>) -> JsonReadError {
    match r { Ok(_) => JsonReadError.Missing, Err(e) => e }
}
fn main() -> u64 uses { Console } {
    Console.print(report(0), report(1), report(2), report(3), report(4), report(5), report(6));
    Console.print(text_or(json_read_str(new JsonValue { kind: 0 })), text_or(json_read_str(new JsonValue { kind: 5 })));
    Console.print(code(error_or(json_read_str(new JsonValue { kind: 5 }))));
    let n = new Result<u64, JsonReadError>.Ok { value: 42 };
    match n { Ok(x) => x, Err(e) => code(e) }
}
AX

cat > "$out/expected" <<'TRACE'
4294967302 1 2 3 4 5 4294967297
hello bad
5
[Axiom Stage-1 Native] 42
TRACE

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/json.ax" > "$out/rust"
    sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi
"$compiler" --verify-only "$out/json.ax"
"$compiler" --llvm "$out/json.ax" "$out/json.ll"
set -- "$out/json.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/json"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O0 -Wno-override-module "$@"
"$out/json" > "$out/actual"
diff -u "$out/expected" "$out/actual"

expect() {
    expected=$1
    diagnostic=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Fq "$diagnostic" "$out/log" || [ -e "$out/rejected" ]; then
        printf '%s: expected exit %s, "%s" and no output, got exit %s\n' \
            "$*" "$expected" "$diagnostic" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

reject() {
    cat > "$out/$1.ax" <<AX
module $1
enum E { Missing, Invalid }
enum Other { Missing, Invalid }
$2
fn main() -> u64 { 0 }
AX
    if [ -n "${AXIOM:-}" ]; then
        if [ "$5" = accepted ]; then
            expect 0 'Tier 0 Safety' "$AXIOM" check "$out/$1.ax"
        else
            expect 2 "[$5]" "$AXIOM" check "$out/$1.ax"
        fi
    fi
    expect "$3" "$4" "$compiler" --verify-only "$out/$1.ax"
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/rejected"
}

# Even an inactive payload must agree with the declared type.
reject wrong_type 'fn bad() -> Result<u64, E> { new Result<u64, Other>.Ok { value: 42 } }' \
    3 'expected Result<u64, E>, found Result<u64, Other>' RETURN_TYPE_MISMATCH
reject wrong_value 'fn bad() -> Result<u64, E> { new Result<bool, E>.Err { error: E.Missing } }' \
    3 'expected Result<u64, E>, found Result<bool, E>' RETURN_TYPE_MISMATCH
reject wrong_ok 'fn bad() -> Result<u64, E> { new Result<u64, E>.Ok { value: true } }' \
    3 'expected u64, found bool' TYPE_MISMATCH
reject wrong_err 'fn bad() -> Result<u64, E> { new Result<u64, E>.Err { error: Other.Missing } }' \
    3 'expected E, found Other' TYPE_MISMATCH
reject wrong_enum 'fn bad() -> Result<u64, E> { Err(Other.Missing) }' \
    3 'expected E, found Other' TYPE_MISMATCH
reject try_wrong 'fn bad(x: Result<bool, Other>) -> Result<u64, E> { let b = x?; Ok(1) }' \
    3 'expected E, found Other' TRY_RETURN_MISMATCH
reject try_plain 'fn bad(x: Result<str, E>) -> str { x? }' \
    3 'requires a Result return type' TRY_RETURN_MISMATCH
reject wrong_arg 'fn read(r: Result<u64, E>) -> u64 { 0 }
fn bad(x: Result<bool, E>) -> u64 { read(x) }' \
    3 'expected Result<u64, E>, found Result<bool, E>' TYPE_MISMATCH
reject wrong_pattern 'fn bad(x: Result<u64, E>) -> u64 {
    match x { Result<u64, Other>.Ok(n) => n, Err(_) => 0 }
}' 3 'expected Result<u64, E>, found Result<u64, Other>' TYPE_MISMATCH

reject bad_field 'fn bad() -> Result<u64, E> { new Result<u64, E>.Ok { error: 42 } }' \
    2 'this variant has no field' UNKNOWN_FIELD
reject bad_variant 'fn bad() -> Result<u64, E> { new Result<u64, E>.Fail { error: E.Missing } }' \
    2 'unknown Result variant' UNKNOWN_VARIANT
reject missing 'fn bad() -> Result<u64, E> { new Result<u64, E>.Ok {} }' \
    2 'expected a Result payload field' MISSING_FIELD
reject duplicate 'fn bad() -> Result<u64, E> { new Result<u64, E>.Ok { value: 5, value: 42 } }' \
    2 'after one Result field' DUPLICATE_FIELD

reject bad_shape 'fn bad() -> Result<i64, E> { Err(E.Missing) }' 2 'Result requires' accepted
reject non_enum 'fn bad() -> Result<u64, u64> { Ok(1) }' 2 'Result requires' accepted
reject arena_escape 'fn bad() { let mut x: Result<str, E> = Err(E.Missing); arena { x = Ok("escape"); } }' \
    3 'arena' accepted

reject record_escape 'struct Reply { body: str }
fn bad() uses { Out } {
    let mut reply: Result<Reply, E> = Err(E.Missing);
    arena { reply = Ok(new Reply { body: Out.snapshot() }); }
}' 3 'would keep a str' ARENA_ESCAPE_VIOLATION

# No explicit enum expression is needed to bring an unmodeled type into a proof.
reject proof 'fn bad(x: Result<str, E>) -> u64 ensures |r| { r == 1 } { 1 }' \
    3 'contracts for functions using enums' accepted
reject out_proof 'fn bad() -> Result<u64, E> ensures |r| { true } { Ok(1) }' \
    3 'contracts for functions using enums' accepted
reject call_proof 'fn read() -> Result<bool, E> { Ok(false) }
fn bad() -> u64 ensures |r| { r == 1 } { match read() { Ok(_) => 1, Err(_) => 1 } }' \
    3 'contracts for functions using enums' accepted
reject indirect 'fn read() -> Result<bool, E> { Ok(false) }
fn get() -> u64 { match read() { Ok(_) => 1, Err(_) => 1 } }
fn bad() -> u64 ensures |r| { true } { get() }' \
    5 'the self-hosted prover cannot use enums' accepted

echo 'PASS enum Result payloads, explicit constructors, propagation and proof rejection'
