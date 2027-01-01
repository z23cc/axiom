#!/bin/sh
# Run from the repository root. `v[i] = x`, `v[i] += x`, `m[k]` and `[]`, which are other forms of
# method calls, and containers that move into a struct.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/elements.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-elements.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

build() {
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}

# The index and the value are evaluated once and in this order.
cat > "$out/elements.ax" <<'AX'
module elements
struct H { xs: Vec<u64>, m: Map<str, u64>, b: Vec<u8> }
fn e(s: str, x: u64) -> u64 uses { Console } { Console.print(s, x); x }
fn main() -> u64 uses { Console } {
    let mut v: Vec<u64> = [1, 2, 3];
    v[e("i", 1)] = e("x", 7);
    v[e("i", 1)] += e("x", 7);
    v[0] -= 1;
    v[2] *= 3;
    v[2] /= 2;
    v[2] += v[1];
    let mut m = Map<u64, u64>.new();
    m[e("k", 5)] = e("x", 9);
    m[e("k", 5)] += e("x", 1);
    m[6] += 3;
    let mut h = new H { xs: [4, 5], m: Map<str, u64>.new(), b: Vec<u8>.new() };
    h.xs[1] = 8;
    h.xs[1] += h.xs[0];
    h.m["a"] = 3;
    h.m["a"] += 4;
    h.b.push(7);
    h.b[0] = 255;
    Console.print(v[0], v[1], v[2], m[5], m[6], m[7], h.xs[1], h.m["a"], h.m["z"], h.b[0]);
    lists()
}
struct P { xs: Vec<u64>, b: Vec<u8> }
fn sum(v: Vec<u64>) -> u64 { let mut s: u64 = 0; for i in 0..v.len() { s += v[i]; } s }
fn mk() -> Vec<u64> { [] }
fn two() -> Vec<u64> { [1, 2] }
fn push(mut v: Vec<u64>, x: u64) { v.push(x); }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn mkp() -> P { new P { xs: [], b: [] } }
fn lists() -> u64 uses { Console } {
    let mut a: Vec<u64> = [];
    let mut b: Vec<u8> = [];
    let mut c = [];
    let mut m: Map<u64, u64> = Map<u64, u64>.new();
    let sb: StrBuf = StrBuf.new();
    a.push(1); b.push(2); c.push(3);
    arena { a.push(4); push(mut c, 9); }
    let mut p = new P { xs: [5, 6], b: [] };
    p.xs.push(7);
    let p2 = new P { xs: two(), b: [] };
    let p3 = mkp();
    Console.print(sum([]), sum(a), eat(take []), eat(take c), sum(p.xs), sum(p2.xs), p3.xs.len(), m.len(), sb.len(), b.len());
    let z = Vec<u64>.new();
    Console.print(p2.b.len(), eat(take z), sum(mk()));
    Console.print(bits());
    out()
}
fn grow(mut v: Vec<u64>, n: u64) -> u64 { let mut i: u64 = 0; while i < n { v.push(i); i += 1; } v.len() }
fn up(n: u64) -> Vec<u64> { let mut v: Vec<u64> = []; let _n = grow(mut v, n); v }
fn wrap(n: u64) -> P { new P { xs: up(n), b: [] } }
fn out() -> u64 {
    let mut v = [1];
    let mut p = new P { xs: [1, 2], b: [] };
    let mut i: u64 = 0;
    while i < 5 {
        arena {
            let _n = grow(mut v, 40);
            v.push(7); v[0] += i;
            p.xs.push(i); p.xs[i] += 3; p.b.push(i); p.b[i] = i + 1;
            let q = wrap(50);
            let w: Vec<u64> = Vec<u64>.new();
            v[1] = q.xs[49] + sum(q.xs) + w.len();
            if i == 3 { let k = up(3); v[2] += eat(take k); }
        }
        i += 1;
    }
    sum(v) + sum(p.xs) + p.b[4] + p.b.len() + v[2]
}
fn bits() -> u64 { let mut x: u64 = 0xF0F; x &= 0xFF; x ^= 3; x >>= 2; x }
AX
cat > "$out/expected" <<'EOF'
i 1
x 7
i 1
x 7
k 5
x 9
k 5
x 1
0 14 18 10 3 0 12 7 0 255
0 5 0 2 18 3 0 0 0 1
0 0 0
3
[Axiom Stage-1 Native] 5265
EOF
build elements
"$out/elements" > "$out/actual"
diff "$out/expected" "$out/actual" >&2

cat > "$out/moves.ax" <<'AX'
module moves
struct P { xs: Vec<u64>, n: u64 }
struct C { b: Vec<u8>, s: Map<str, u64>, m: Map<u64, u64>, t: StrBuf, v: Vec<u64> }
fn wrap(take v: Vec<u64>, n: u64) -> P { let k = v.len(); new P { n: n + k, xs: v } }
fn all(n: u64) -> C {
    let mut b: Vec<u8> = [];
    let mut s = Map<str, u64>.new();
    let mut m = Map<u64, u64>.new();
    let mut t = StrBuf.new();
    let mut v: Vec<u64> = [];
    b.push(n); s["a"] = n; m[n] = 4; t.push_str("hi"); v.push(n);
    if n == 9 { return new C { b: [], s: s, m: m, t: t, v: v }; }
    new C { b: b, s: s, m: m, t: t, v: v }
}
fn some(n: u64) -> u64 {
    let v = [1, 2, 3];
    if n > 1 { let p = new P { xs: v, n: n }; return p.xs.len() + p.n; }
    arena { let w = [n]; let q = new P { xs: w, n: 1 }; if q.xs[0] == 7 { let z = [1]; } }
    v.len()
}
fn bad(n: u64) -> Result<u64, E> { if n == 1 { return Err(E.No); } Ok(n) }
fn tries(n: u64) -> Result<u64, E> { let v = [1, 2]; let p = new P { xs: v, n: bad(n)? }; Ok(p.n + p.xs.len()) }
enum E { No }
fn main() -> u64 uses { Console } {
    let p = wrap(take [4, 5], 3);
    let c = all(5);
    let d = all(9);
    Console.print(p.n, p.xs.len(), c.b.len(), c.s.get_or("a", 0), c.m.get_or(5, 0), c.t.len(), c.v[0], d.b.len(), d.v[0], some(0), some(1), some(2));
    let a = tries(1); let b = tries(3);
    Console.print(a.unwrap_or(77), b.unwrap_or(77));
    0
}
AX
printf '%s\n' '5 2 1 5 4 2 5 0 9 3 3 5' '77 5' '[Axiom Stage-1 Native] 0' > "$out/expected"
build moves
"$out/moves" > "$out/actual"
diff "$out/expected" "$out/actual" >&2
# Each container must have one release, in any order. A moved variable drops a null handle.
sed -E 's/@axiom_(vec|vec_u8|map|smap|strbuf)_(new|drop)\(/@trace_\1_\2(/g' "$out/moves.ll" > "$out/traced.ll"
cat > "$out/trace.c" <<'C'
#include <stdlib.h>
static void *live[64];
static unsigned count;
__attribute__((destructor)) static void check_leaks(void) { if (count) _Exit(97); }
static void *add(void *p) { if (count == 64) abort(); return live[count++] = p; }
static void *take(void *p) {
    if (!p) return p;
    unsigned i = 0;
    while (i < count && live[i] != p) i++;
    if (i == count) _Exit(98);
    live[i] = live[--count];
    return p;
}
#define KIND(kind)                                                             \
    extern void *axiom_##kind##_new(void);                                     \
    extern void axiom_##kind##_drop(void *);                                   \
    void *trace_##kind##_new(void) { return add(axiom_##kind##_new()); }       \
    void trace_##kind##_drop(void *p) { axiom_##kind##_drop(take(p)); }
KIND(vec) KIND(vec_u8) KIND(map) KIND(smap) KIND(strbuf)
C
set -- "$out/traced.ll" "$out/trace.c" runtime/axiom_core.c runtime/ax_bytes_hw.c -o "$out/traced"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O1 -Wno-override-module "$@"
"$out/traced" | diff "$out/expected" - >&2

# An old form and its replacement are one program after the checker.
pair() {
    i=0
    for body in "$1" "$2"; do
        i=$((i + 1))
        printf 'module sample\nstruct P { xs: Vec<u64>, b: Vec<u8>, m: Map<str, u64> }\nimpl P { fn f(mut self, i: u64) -> u64 { %s } }\nfn main() -> u64 { 0 }\n' "$body" > "$out/pair$i.ax"
        "$compiler" --llvm "$out/pair$i.ax" "$out/pair$i.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
    done
    cmp "$out/pair1.ll" "$out/pair2.ll" || { echo "$2" >&2; exit 1; }
}
pair 'let mut v = Vec.new(); v.push(i); v.set(0, 2); v.get(0)' 'let mut v: Vec<u64> = []; v.push(i); v[0] = 2; v[0]'
pair 'let v = Vec<u64>.new(); v.len()' 'let v = []; v.len()'
pair 'let mut b = Vec<u8>.new(); b.push(i); b.set(0, 2); b.get(0)' 'let mut b: Vec<u8> = []; b.push(i); b[0] = 2; b[0]'
pair 'let mut m = Map.new(); m.set(i, 2); m.get(i)' 'let mut m: Map<u64, u64> = Map<u64, u64>.new(); m[i] = 2; m[i]'
pair 'self.xs.set(i, 1); self.b.set(0, i); self.m.set("a", i); self.xs.get(i) + self.b.get(1)' 'self.xs[i] = 1; self.b[0] = i; self.m["a"] = i; self.xs[i] + self.b[1]'
pair 'let mut x = i; x = x & 7; x = x ^ 3; x = x >> 1; x' 'let mut x = i; x &= 7; x ^= 3; x >>= 1; x'

fault() {
    printf 'module sample\nfn say(x: u64) -> u64 uses { Console } { Console.print("x", x); x }\nfn main() -> u64 uses { Console } { %s }\n' "$1" > "$out/fault.ax"
    build fault
    status=0
    "$out/fault" > "$out/log" 2>&1 || status=$?
    if [ "$status" -eq 0 ] || ! grep -Fq "$2" "$out/log" || ! grep -Fqx 'x 7' "$out/log"; then
        echo "expected '$2': $1" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
fault 'let mut v = [1, 2]; v[2] = say(7); 0' 'index 2 out of bounds (len=2)'
fault 'let mut v = [1, 2]; v[2] += say(7); 0' 'index 2 out of bounds (len=2)'
fault 'let mut b: Vec<u8> = []; b[0] = say(7); 0' 'index 0 out of bounds (len=0)'
fault 'let mut v = [1]; v[0] -= say(7); 0' 'arithmetic underflow'

reject() {
    printf 'module sample\n%s\n' "$2" > "$out/bad.ax"
    status=0
    "$compiler" --verify-only "$out/bad.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$1" ] || ! grep -Fq "$3" "$out/log"; then
        echo "expected exit $1 and '$3', got exit $status: $2" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
reject 3 'fn main() -> u64 { let v = [1]; v[0] = 2; 0 }' 'cannot mutate immutable binding `v`'
reject 3 'fn main() -> u64 { let v = [1]; v[0] += 2; 0 }' 'cannot mutate immutable binding `v`'
reject 3 'fn f(v: Vec<u64>) { v[0] = 2; } fn main() -> u64 { 0 }' 'cannot mutate immutable binding `v`'
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let p = new P { xs: [1] }; p.xs[0] = 2; 0 }' 'cannot mutate immutable binding `p`'
reject 3 'fn e(take v: Vec<u64>) -> u64 { 0 } fn main() -> u64 { let mut v = [1]; v[0] = e(take v); 0 }' 'cannot change or move `v`'
reject 3 'fn main() -> u64 { let mut v = [1]; v[0] = true; 0 }' 'expected u64, found bool'
reject 3 'fn main() -> u64 { let mut v = [1]; v["a"] = 1; 0 }' 'expected u64, found str'
reject 3 'fn main() -> u64 { let mut m = Map<str, u64>.new(); m[1] = 1; 0 }' 'expected str, found u64'
reject 3 'fn main() -> u64 { let mut x = 1; x[0] = 1; 0 }' '`x` has no elements'
reject 3 'fn main() -> u64 { let s = "a"; s[0] }' '`s` has no elements'
reject 3 'struct P { n: u64 } fn main() -> u64 { let p = new P { n: 1 }; p.n[0] }' '`p` has no elements'
reject 3 'fn main() -> u64 { let b: Vec<u8> = [1]; 0 }' 'expected Vec<u8>, found Vec'
reject 3 'fn main() -> u64 { let m: Map<u64, u64> = []; 0 }' 'expected Map, found Vec'
# A named container moves into the field of a new struct.
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let v = [1]; let p = new P { xs: v }; v.len() }' 'use of moved variable `v`'
reject 3 'struct P { xs: Vec<u64>, ys: Vec<u64> } fn main() -> u64 { let v = [1]; let p = new P { xs: v, ys: v }; 0 }' 'use of moved variable `v`'
reject 3 'struct P { xs: Vec<u64> } fn f(v: Vec<u64>) -> P { new P { xs: v } } fn main() -> u64 { 0 }' 'cannot move the borrowed parameter `v`'
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let v = [1]; while true { let p = new P { xs: v }; } 0 }' 'cannot change or move `v`'
reject 3 'struct P { b: Vec<u8> } fn main() -> u64 { let b: Vec<u8> = []; arena { let p = new P { b: b }; } 0 }' 'outside of the `arena`'
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let p = new P { xs: [] }; let v = p.xs; 0 }' 'copies or moves a value with one owner'
reject 3 'struct P { xs: Vec<u64> } fn f(p: P) -> Vec<u64> { p.xs } fn main() -> u64 { 0 }' 'copies or moves a value with one owner'
reject 3 'fn f(x: u64) -> u64 requires { x == 0 } { let mut m = Map<u64, u64>.new(); let mut i = x; while i < 1 invariant { m[0] == 0 } { i += 1; } i } fn main() -> u64 { 0 }' 'only an element of a Vec<u64> variable'

# Each false contract. Most have a true neighbor below, so that a refusal is not a missing feature.
verify() {
    printf 'module p\n%s\nfn main() -> u64 { 0 }\n' "$1" > "$out/p.ax"
    status=0
    "$compiler" --verify-only "$out/p.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || ! grep -Fq "$3" "$out/log"; then
        echo "expected exit $2 and '$3', got exit $status: $1" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
while IFS= read -r body; do
    verify "$body" 5 'error:'
done <<'AX'
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == old(v.get(k)) } { v[k] = x; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == x } { v[k] += x; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == old(v.get(k)) } { v[k] += v[k]; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { Range.new(0, r.len()).all(|i| r.get(i) == old(v.get(i))) } { v[k] += 1; v }
fn f(take v: Vec<u64>, k: u64) -> Vec<u64> requires { k < v.len() } ensures |r| { r.len() == old(v.len()) } { v[k] -= 1; v }
fn f(take v: Vec<u64>, k: u64) -> Vec<u64> ensures |r| { r.len() == old(v.len()) } { v[k] = 3; v }
fn f() -> Vec<u64> ensures |r| { r.len() == 1 } { [] }
fn f() -> Vec<u64> ensures |r| { r.len() == 0 } { let mut v: Vec<u64> = []; v.push(7); v }
fn f() -> Vec<u64> ensures |r| { r.get(0) == 8 } { let mut v = Vec<u64>.new(); v.push(7); v }
fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() > 0 } ensures |r| { r.get(0) == old(v.get(0)) } { let mut i: u64 = 0; while i < n { v[0] = i; i += 1; } v }
fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() == 2, v.get(0) < 9, v.get(1) < 9 } ensures |r| { r.get(1) == old(v.get(0)) + old(v.get(1)) } { v[0] += v[1]; v[1] += v[0]; v }
fn f(x: u64) -> u64 ensures |r| { r == x } { let mut y = x; y &= 1; y }
fn f(x: u64) -> u64 ensures |r| { r == x } { let mut y = x; y ^= 1; y }
fn f(x: u64) -> u64 ensures |r| { r == x } { let mut y = x; y >>= 1; y }
table A { n: u64 } fn f(x: Key<A>) uses { A } requires { x < A.len() } ensures { A[x].n == old(A[x].n) } { A[x].n ^= 1; }
struct P { xs: Vec<u64> } fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut p = new P { xs: [] }; p.xs.push(x); p.xs[0] }
struct P { xs: Vec<u64> } fn f(x: u64) -> u64 ensures |r| { r == 0 } { let mut p = new P { xs: [0] }; p.xs[0] = x; p.xs[0] }
fn f(x: u64) -> u64 ensures |r| { r == 0 } { let mut m = Map<u64, u64>.new(); m[x] = 1; m[x] }
struct P { xs: Vec<u64> } fn f(take v: Vec<u64>) -> u64 ensures |r| { r == 0 } { let p = new P { xs: v }; p.xs.len() }
fn f(x: u64) -> u64 ensures |r| { r == 0 } { let mut m = Map<u64, u64>.new(); m[x] += 1; m.get_or(x, 0) }
fn f(x: u64) -> u64 ensures |r| { r == x } { let mut b: Vec<u8> = []; b.push(x); b[0] }
AX
while IFS= read -r body; do
    verify "$body" 0 'PROVEN functions: 1'
done <<'AX'
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == x, r.len() == old(v.len()) } { v[k] = x; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == old(v.get(k)) + x } { v[k] += x; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { r.get(k) == old(v.get(k)) * 2 } { v[k] += v[k]; v }
fn f(take v: Vec<u64>, k: u64, x: u64) -> Vec<u64> requires { k < v.len(), x < 100, v.get(k) < 100 } ensures |r| { Range.new(0, r.len()).all(|i| i == k || r.get(i) == old(v.get(i))) } { v[k] += 1; v }
fn f(take v: Vec<u64>, k: u64) -> Vec<u64> requires { k < v.len(), v.get(k) > 0 } ensures |r| { r.get(k) + 1 == old(v.get(k)) } { v[k] -= 1; v }
fn f(take v: Vec<u64>, k: u64) -> Vec<u64> requires { k < v.len() } ensures |r| { r.get(k) == 3 } { v[k] = 3; v }
fn f() -> Vec<u64> ensures |r| { r.len() == 0 } { [] }
fn f() -> Vec<u64> ensures |r| { r.len() == 1, r.get(0) == 7 } { let mut v: Vec<u64> = []; v.push(7); v }
fn f() -> Vec<u64> ensures |r| { r.len() == 1, r.get(0) == 7 } { let mut v = Vec<u64>.new(); v.push(7); v }
fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() > 0 } ensures |r| { r.len() == old(v.len()) } { let mut i: u64 = 0; while i < n invariant { v.len() == old(v.len()) } { v[0] = i; i += 1; } v }
fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() == 2, v.get(0) < 9, v.get(1) < 9 } ensures |r| { r.get(0) == old(v.get(0)) + old(v.get(1)), r.get(1) == old(v.get(0)) + 2 * old(v.get(1)) } { v[0] += v[1]; v[1] += v[0]; v }
AX
echo 'PASS assignments to elements, empty lists, their runs, IR, faults, refusals and proofs'
