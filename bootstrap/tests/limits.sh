#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
# The limits of a shift, of an i64 division, of an i64
# negation, of a calculation of literals, of a byte in a Vec<u8> and of the byte that `find_byte`
# looks for.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/limits.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-limits.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

clang -O1 -ffunction-sections -c runtime/axiom_core.c -o "$out/core.o"
clang -O1 -ffunction-sections -c runtime/ax_bytes_hw.c -o "$out/bytes.o"
build() {
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    set -- "$out/$1.ll" "$out/core.o" "$out/bytes.o" -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}

cat > "$out/values.ax" <<'AX'
module values
table T { n: u64 }
struct H { b: Vec<u8> }
fn shifts(a: u64, i: i64, n: u64) -> u64 uses { Console, T } {
    Console.print(a << n, a >> n, i << n, i >> n, a << 63, a >> 63, i >> 63, a << 0);
    let mut x = a;
    x <<= n;
    x >>= 1;
    let k = T.insert(a);
    T[k].n <<= n;
    T[k].n >>= 2;
    Console.print(x, T[k].n, 1 << (60 + 3));
    0
}
fn bytes(n: u64) -> u64 uses { Console } {
    let mut v: Vec<u8> = [n, 255, 0];
    v.push(n);
    v.push((n + 1) & 255);
    v.push((n + 2) % 256);
    v.push(v[1]);
    v[2] = n;
    v[0] -= 5;
    v[0] += 5;
    v[1] ^= 15;
    let mut h = new H { b: [n] };
    h.b.push(v[0]);
    h.b[0] = n - 1;
    Console.print(v[0], v[1], v[2], v[3], v[4], v[5], v[6], h.b[0], h.b[1]);
    0
}
fn a_count(n: u64) -> u64 { n }
fn divide(x: i64, y: i64) -> i64 uses { Console } { Console.print(x / y, x % y); x / -1 + x % -1 }
// Each step is an i64, and only `-(x)` of the literal 2^63 can have a literal above I64.MAX.
fn literals(x: i64) -> u64 uses { Console } {
    let a: i64 = (5 -% 9) / 2;
    let b: i64 = (1 << 63) >> 1;
    let c: i64 = 9223372036854775807 +% 1;
    let d = (1 << (-1 + 63)) * -2;
    let e: i64 = 5 - 9 + 4;
    Console.print(a, b, c, d, e, -(9223372036854775808), -7 / 2, -7 % 2, -(5 - 9));
    Console.print(-9223372036854775808 + 9223372036854775807, -3 * -3, -x, -(-x), - -5, 5 - -3);
    0
}
fn main() -> u64 uses { Console, T } {
    literals(9223372036854775807);
    shifts(5, -5, 0);
    shifts(5, -5, 63);
    bytes(255);
    let a = divide(I64.MIN + 1, -1);
    let b = divide(I64.MAX, -1);
    // Literals have no sign of their own, and the count of a shift can be a u64.
    Console.print(b + 5, b + (2 + 3), b +% (0 - 3), b >> a_count(4), b < 7, (b < 0 && a > 0) || b == 9);
    Console.print(a, b, "abb".find_byte(98, 2).unwrap_or(9), "ab".find_byte(255, 0).is_some());
    0
}
AX
cat > "$out/expected" <<'EOF'
-2 -4611686018427387904 -9223372036854775808 -9223372036854775808 0 -9223372036854775808 -3 -1 4
-1 9 -9223372036854775807 9223372036854775807 5 8
5 5 -5 -5 9223372036854775808 0 -1 5
2 1 9223372036854775808
9223372036854775808 0 -9223372036854775808 -1 9223372036854775808 0 -1 5
4611686018427387904 2305843009213693952 9223372036854775808
255 240 255 255 0 1 255 254 255
9223372036854775807 0
-9223372036854775807 0
-9223372036854775802 -9223372036854775802 9223372036854775806 -576460752303423488 true true
9223372036854775807 -9223372036854775807 2 false
EOF
build values
"$out/values" > "$out/actual"
sed '$d' "$out/actual" | diff "$out/expected" - >&2
if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" run "$out/values.ax" > "$out/actual"
    sed '$d' "$out/actual" | diff "$out/expected" - >&2
fi

# fault EXIT MESSAGE RUST BODY : `n` is 64, `b` is 256, `lo` is I64.MIN and `one` is -1, and the
# compiler does not know it.
fault() {
    printf 'module sample\ntable T { n: u64 }\nstruct H { b: Vec<u8> }\nfn f(n: u64, b: u64, lo: i64, one: i64) -> u64 uses { T } { %s }\nfn main() -> u64 uses { T } { f(64, 256, I64.MIN, -1) }\n' "$4" > "$out/fault.ax"
    build fault
    status=0
    "$out/fault" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$2" "$out/log"; then
        echo "expected exit $1 and '$2', got exit $status: $4" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        if "$AXIOM" run "$out/fault.ax" > "$out/log" 2>&1 || ! grep -Fq "$3" "$out/log"; then
            echo "expected '$3' from Rust: $4" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}
while IFS=: read -r kind body; do
    fault 101 'arithmetic overflow' "overflow: $kind" "$body"
done <<'AX'
shift_range:b << n
shift_range:b >> n
shift_range:b >> (n + b)
shift_range:U64.from_bits(lo >> n)
shift_range:let mut x = b; x <<= n; x
shift_range:let mut x = b; x >>= n; x
shift_range:let k = T.insert(b); T[k].n <<= n; 0
shift_range:let mut w = [b]; w[0] <<= n; w[0]
i64_overflow:U64.from_bits(lo / one)
i64_overflow:U64.from_bits(lo % one)
i64_overflow:U64.from_bits(lo % -1)
i64_overflow:U64.from_bits(-lo)
i64_overflow:if -(lo + 1 - 1) < 0 { 1 } else { 0 }
u8_overflow:let v: Vec<u8> = [0, b]; v[0]
u8_overflow:let v: Vec<u8> = [255 + 1]; v[0]
u8_overflow:let mut v: Vec<u8> = []; v.push(b); v[0]
u8_overflow:let mut v: Vec<u8> = [1]; v[0] = b; v[0]
u8_overflow:let mut v: Vec<u8> = [1]; v[0] += 255; v[0]
u8_overflow:let mut v: Vec<u8> = [1]; v[9] = b; v[0]
u8_overflow:let mut h = new H { b: [] }; h.b.push(b); h.b[0]
u8_overflow:let mut h = new H { b: [1] }; h.b[0] = b; h.b[0]
AX
fault 101 'division by zero' 'div_by_zero: ' 'U64.from_bits(lo % (one + 1))'
fault 102 'index 9 out of bounds (len=1)' 'index 9 out of bounds (len=1)' 'let mut v: Vec<u8> = [1]; v[9] += b; v[0]'
fault 102 'assertion failed' 'assertion failed' 'if "abc".find_byte(b + 97, 0).is_some() { 1 } else { 0 }'
fault 102 'assertion failed' 'assertion failed' 'if Str.find_byte("abc", b + 97, 0) < 0 { 1 } else { 0 }'

# reject EXIT MESSAGE RUST BODY
reject() {
    printf 'module sample\nenum E { A, B }\nstruct P { n: u64 }\nfn back(i: i64) -> i64 { i }\nfn f(a: u64, i: i64, c: bool, e: E, p: P, v: Vec<u64>, o: Option<u64>) -> u64 { %s }\nfn main() -> u64 { 0 }\n' "$4" > "$out/bad.ax"
    status=0
    "$compiler" --verify-only "$out/bad.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$2" "$out/log"; then
        echo "expected exit $1 and '$2', got exit $status: $4" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ]; then
        if "$AXIOM" check "$out/bad.ax" > "$out/log" 2>&1 || ! grep -Fq "$3" "$out/log"; then
            echo "expected '$3' from Rust: $4" >&2
            cat "$out/log" >&2
            exit 1
        fi
    fi
}
for count in 64 '(60 + 4)' '(1 << 6)' '(1 | 64)' '(0 - 1)' '(5 - 3 - 3)' 18446744073709551615 '(1 << 63)' \
    '(18446744073709551615 / 3)' '(0 - 9223372036854775808)'; do
    reject 3 '[SHIFT_RANGE] a shift by ' SHIFT_RANGE "a << $count"
done
reject 3 '[SHIFT_RANGE] a shift by 64 is out of range: the count must be 0 to 63' SHIFT_RANGE 'let mut x = a; x >>= 64; x'
reject 3 '[SHIFT_RANGE] a shift by 64 is' SHIFT_RANGE 'let mut w = [a]; w[0] <<= 64; w[0]'
reject 3 '[SHIFT_RANGE] a shift by 64 is' SHIFT_RANGE 'let mut m = Map<u64, u64>.new(); m[1] >>= 64; 0'
reject 3 '[SHIFT_RANGE] a shift by -1 is' SHIFT_RANGE 'a >> -1'
for value in 'let x: i64 = a; 0' 'let x: i64 = a + 1; 0' 'let x = i + a; 0' 'let x = a * i; 0' 'let x = i & a; 0' \
    'let x = a << i; 0' 'if i < a { 1 } else { 0 }' 'if a == i { 1 } else { 0 }' 'let mut x = i; x = a; 0' \
    'let mut x = i; x += a; 0' 'let x = i + v[0]; 0' 'let x = i + v.len(); 0' 'let n = 5; let x = i + n; 0' \
    'let x = if c { i } else { a }; 0' 'let x = i + (if c { 1 } else { a }); 0' 'let x = match a { 1 => i, _ => a }; 0' \
    'let x: Option<i64> = Some(a); 0' 'for k in i..a { } 0' 'let x = back(a); 0' \
    'let x = -a; 0' 'if -a < 3 { 1 } else { 0 }' 'let x: i64 = -a; 0' 'let x = -(a + 1); 0' 'let n = 5; let x = -n; 0'; do
    reject 3 '[SIGN_MISMATCH] this value has the type u64, and this place needs i64' SIGN_MISMATCH "$value"
done
for value in 'let mut w: Vec<u64> = []; w.push(i); 0' 'let mut w: Vec<u64> = [a]; w[0] = i; 0' 'let w: Vec<u8> = [i]; 0' \
    'if v.contains(i) { 1 } else { 0 }' 'if v.contains(-1) { 1 } else { 0 }'; do
    reject 3 'expected u64, found i64' SIGN_MISMATCH "$value"
done
for value in '9223372036854775807 + 1' '9223372036854775807 + 1 - 1' '9223372036854775808 - 1' '9223372036854775807 * 2' \
    '18446744073709551615 / 3' '(1 << 62) * 2' '-9223372036854775808 - 1' '-9223372036854775808 / -1' \
    '-9223372036854775808 % -1' '-4611686018427387905 * 2' '-(-9223372036854775808)' '-(9223372036854775807 + 1)' \
    'i + (9223372036854775807 + 1)' 'if c { 9223372036854775807 + 1 } else { 0 }'; do
    reject 3 'integer literal is out of range for i64' 'out of range for i64' "let x: i64 = $value; 0"
done
reject 3 'integer literal is out of range for i64' 'out of range for i64' 'if i < 9223372036854775807 + 1 { 1 } else { 0 }'
for value in 'let x: i64 = --5; 0' 'let x = --i; 0' 'a--1'; do
    reject 2 'no `--` operator' 'no `--` operator' "$value"
done
# Rust has another code for the key and the value of a map.
for value in 'let mut m = Map<u64, u64>.new(); m[1] = i; 0' 'let mut m = Map<u64, u64>.new(); m[i] = 1; 0' \
    'let mut m = Map<str, u64>.new(); m["a"] = i; 0'; do
    reject 3 'expected u64, found i64' _MISMATCH "$value"
done
reject 3 '[BYTE_RANGE] a byte is 0 to 255, found 256' BYTE_RANGE 'if "a".find_byte(256, 0).is_some() { 1 } else { 0 }'
reject 3 '[BYTE_RANGE] a byte is 0 to 255, found 353' BYTE_RANGE 'if Str.find_byte("a", 353, 0) < 0 { 1 } else { 0 }'
for value in 'a < 3 != c' '1 < a < 3' 'a < 3 == false' 'a == 1 == c'; do
    reject 2 'chained comparisons: join separate comparisons with `&&` or use parentheses' 'chained comparisons' "if $value { 1 } else { 0 }"
done
for value in 'c && a < 3 || c' 'c || a < 3 && c'; do
    reject 2 'use parentheses to group `&&` and `||`' "use parentheses to group '&&' and '||'" "if $value { 1 } else { 0 }"
done
reject 3 '[NO_TEXT] a value of type `E` has no text: use `match`' NO_TEXT 'f"{e}".len()'
reject 3 '[NO_TEXT] a value of type `Option<u64>` has no text: give a default' NO_TEXT 'f"{o}".len()'
for value in p v; do
    reject 3 'has no text: write its parts' NO_TEXT "f\"{$value}\".len()"
done

echo 'PASS limits of shifts, i64 division, negation and literals, bytes and signs, chained comparisons and values without text'
