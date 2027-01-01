#!/bin/sh
# Run from the repository root. `take` on the right of `let` and `=`, `clone`, and literals in a
# vector of bytes.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/moves.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-moves.XXXXXXXX")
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

cat > "$out/moves.ax" <<'AX'
module moves
struct P { xs: Vec<u64>, n: u64 }
struct C { b: Vec<u8>, s: Map<str, u64>, m: Map<u64, u64>, t: StrBuf, v: Vec<u64> }
enum E { No }
fn two() -> Vec<u64> { [1, 2] }
fn add(take v: Vec<u64>, x: u64) -> Vec<u64> { let mut w = take v; w.push(x); w }
fn part(n: u64) -> P { new P { xs: [n, n], n } }
fn all() -> C {
    let mut b: Vec<u8> = [1, 255]; b.push(7);
    let mut s = Map<str, u64>.new(); s["b"] = 2; s["a"] = 1;
    let mut m = Map<u64, u64>.new(); m[9] = 1; m[2] = 5;
    let mut t = StrBuf.new(); t.push_str("hi");
    new C { b, s, m, t, v: [4] }
}
fn plain() -> u64 uses { Console } {
    let v = [1]; let mut w = take v; w.push(2);
    let mut x: Vec<u64> = [9]; x = take w; x.push(3);
    x = take x;
    let y = take x; x = [5, 6]; x = two(); x = add(take x, 8);
    let m = Map<u64, u64>.new(); let mut n = take m; n[1] = 2;
    let mut s = StrBuf.new(); s.push_str("ab"); let mut t = take s; t.push_byte(99); s = take t;
    let b: Vec<u8> = [3, 4]; let mut c = take b; c.push(5);
    let p = part(4); let mut q = take p; q.xs.push(1); q.n = 7; let r = take q;
    Console.print(y.len(), x.len(), x[2], n.get_or(1, 0), s.len(), s.as_str(), c[2], r.xs.len(), r.n, r.xs[2]);
    0
}
fn paths(k: u64) -> u64 {
    let mut v = [1, 2, 3];
    let mut past: Vec<u64> = [];
    if k == 1 { past = take v; }
    if k == 2 { let w = [9]; v = take w; return v.len(); }
    v = [k];
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < 4 {
        let next = [i, v[0]];
        i += 1;
        if i == 2 { continue; }
        v = take next;
        if i == 3 && k == 3 { break; }
        arena { let a = [i]; let mut b = take a; b.push(1); b = [7]; sum += b[0]; }
    }
    sum + v[0] * 100 + v.len() + past.len() * 1000
}
fn bad(n: u64) -> Result<u64, E> { if n == 1 { return Err(E.No); } Ok(n) }
fn tries(n: u64) -> Result<u64, E> {
    let mut v = [1, 2];
    let w = take v;
    v = [bad(n)?, 3];
    let p = new P { xs: take_len(take v), n: bad(n + 1)? };
    Ok(w.len() + p.xs.len())
}
fn take_len(take v: Vec<u64>) -> Vec<u64> { let n = v.len(); [n, n, n] }
fn copies() -> u64 uses { Console } {
    let mut v = [1]; let mut w = v.clone(); w.push(2); v[0] = 5;
    let b: Vec<u8> = [1, 2]; let mut c = b.clone(); c.push(9);
    let mut h = all(); let mut d = h.v.clone(); d.push(1);
    let mut s = h.s.clone(); s["c"] = 3; s["b"] = 7;
    let mut m = h.m.clone(); let _r = m.remove(9); m[9] = 4;
    Console.print(v.len(), v[0], w.len(), w[0], b.len(), c.len(), h.v.len(), d.len(), h.s.len(), h.s.get_or("b", 0), s.len(), s.get_or("b", 0), h.m.get_or(9, 0), m.get_or(9, 0));
    let mut t = StrBuf.new(); t.push_byte(0); t.push_str("é"); let mut u = t.clone(); u.push_str("c");
    Console.print(t.len(), u.len(), two().clone()[1], two().len(), h.t.clone().as_str(), h.t.clone().clone().len(), h.t.clone().as_str() == h.t.as_str());
    let empty: Vec<u64> = []; let none: Vec<u8> = [];
    w = v.clone(); w = w.clone();
    Console.print(empty.clone().len(), none.clone().len(), Map<str, u64>.new().len(), StrBuf.new().len(), w[0]);
    arena { let z = v.clone(); w.push(z.len()); }
    w.len()
}
struct Mine { a: u64 }
impl Mine { fn clone(self) -> Mine { new Mine { a: self.a + 1 } } }
fn bytes() -> u64 {
    let n = 300;
    let mut v: Vec<u8> = [0, 255, n & 255, 299 + 1 - 256];
    v.push(n % 256); v[0] += 44; v[1] = (n + 1) & 255;
    v[0] * 1000 + v[1] * 100 + v[2] + v[3] + v[4]
}
fn main() -> u64 uses { Console } {
    let _p = plain();
    let a = tries(0); let b = tries(1); let c = tries(3);
    Console.print(paths(0), paths(1), paths(2), paths(3), a.unwrap_or(77), b.unwrap_or(77), c.unwrap_or(77));
    let m = new Mine { a: 1 };
    let k = m.clone();
    Console.print(copies(), k.a, bytes());
    0
}
AX
cat > "$out/expected" <<'EOF'
3 3 8 2 3 abc 5 3 7 1
323 3323 1 209 77 77 5
1 5 2 1 2 3 1 2 2 2 3 7 1 4
3 4 2 2 hi 2 true
0 0 0 0 5
2 2 48632
[Axiom Stage-1 Native] 0
EOF
build moves
"$out/moves" > "$out/actual"
diff "$out/expected" "$out/actual" >&2
# Each container must have one release, in any order. A moved variable drops a null handle.
sed -E 's/@axiom_(vec|vec_u8|map|smap|strbuf)_(new|clone|drop)\(/@trace_\1_\2(/g' "$out/moves.ll" > "$out/traced.ll"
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
    extern void *axiom_##kind##_clone(void *);                                 \
    void *trace_##kind##_new(void) { return add(axiom_##kind##_new()); }       \
    void *trace_##kind##_clone(void *p) { return add(axiom_##kind##_clone(p)); } \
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
while IFS='|' read -r words body; do
    reject 3 "fn main() -> u64 { $body }" "$words"
done <<'AX'
use of moved variable `v`|let v = [1]; let w = take v; v.len()
use of moved variable `v`|let v = [1]; let w = take v; let x = take v; 0
use of moved variable `v`|let mut v = [1]; let w = take v; v.push(1); 0
use of moved variable `v`|let mut v = [1]; let w = take v; v[0] = 1; 0
use of moved variable `v`|let v = [1]; if v.len() == 1 { let w = take v; } v.len()
use of moved variable `v`|let v = [1]; if v.len() == 1 { let n = 0; } else { let w = take v; } v.len()
use of moved variable `v`|let mut v = [1]; if v.len() == 1 { let w = take v; } else { v = [2]; } v.len()
use of moved variable `v`|let mut v = [1]; let w = take v; let mut i = 0; while i < 2 { v = [2]; i += 1; } v.len()
use of moved variable `s`|let s = StrBuf.new(); let w = take s; s.len()
cannot change or move `v`|let v = [1]; let mut i = 0; while i < 2 { let w = take v; i += 1; } 0
cannot change or move `v`|let mut v = [1]; let mut w = [1]; for i in 0..2 { w = take v; } 0
cannot mutate immutable binding `v`|let v = [1]; let w = take v; v = [2]; v.len()
cannot mutate immutable binding `v`|let v = [1]; v = [2]; v.len()
outside of the `arena`|let v = [1]; arena { let w = take v; } 0
would keep a value from an `arena`|let mut v = [1]; arena { v = [2]; } v.len()
would keep a value from an `arena`|let mut v = [1]; arena { let w = [2]; v = take w; } v.len()
which `x` is not|let x = 1; let y = take x; y
expected Map, found Vec|let v = [1]; let mut m = Map<u64, u64>.new(); m = take v; 0
expected Vec<u8>, found Vec|let v = [1]; let b: Vec<u8> = take v; 0
expected u64, found Vec|let w = [1]; let mut v = [1]; v[0] = take w; 0
copies or moves a value with one owner|let v = [1]; let w = v; 0
copies or moves a value with one owner|let v = [1]; let mut w = [2]; w = v; 0
changes a container that nothing else can read|let v = [1]; v.clone().push(2); 0
number of arguments|let v = [1]; let w = v.clone(1); 0
integer literal 300 is out of range for u8: write 44 for its low 8 bits|let v: Vec<u8> = [1, 300]; 0
integer literal -1 is out of range for u8: write 255 for its low 8 bits|let v: Vec<u8> = [-1]; 0
integer literal -256 is out of range for u8: write 0 for its low 8 bits|let v: Vec<u8> = [-256]; 0
integer literal 256 is out of range for u8|let mut v: Vec<u8> = []; v.push(0x100); 0
integer literal 999 is out of range for u8: write 231|let mut v: Vec<u8> = [1]; v[0] = 999; 0
integer literal 300 is out of range for u8|let mut v: Vec<u8> = [1]; v[0] = 300; 0
AX
reject 3 'struct P { b: Vec<u8> } fn main() -> u64 { let p = new P { b: [300] }; 0 }' 'integer literal 300 is out of range for u8'
reject 3 'struct P { b: Vec<u8> } fn main() -> u64 { let mut p = new P { b: [] }; p.b.push(300); 0 }' 'integer literal 300 is out of range for u8'
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let p = new P { xs: [1] }; let q = take p; p.xs.len() }' 'use of moved variable `p`'
reject 3 'struct P { xs: Vec<u64> } fn main() -> u64 { let mut p = new P { xs: [1] }; p = new P { xs: [2] }; 0 }' 'copies or moves a value with one owner'
reject 3 'fn f(v: Vec<u64>) -> u64 { let w = take v; 0 } fn main() -> u64 { 0 }' 'cannot move the borrowed parameter `v`'
reject 3 'fn f(mut v: Vec<u64>) -> u64 { let w = take v; 0 } fn main() -> u64 { 0 }' 'cannot move the borrowed parameter `v`'
reject 3 'fn f(mut v: Vec<u64>) -> u64 { v = [1]; 0 } fn main() -> u64 { 0 }' 'which the caller owns'
for self in self 'mut self'; do
    reject 3 "struct P { xs: Vec<u64> } impl P { fn f($self) -> u64 { let q = take self; 0 } } fn main() -> u64 { 0 }" 'cannot move the borrowed parameter `self`'
done
reject 3 'struct P { xs: Vec<u64> } impl P { fn f(take self) -> u64 { let q = take self; 0 } } fn main() -> u64 { 0 }' 'the caller releases `self`'
reject 3 'struct P { n: u64 } impl Drop for P { fn drop(self) { } } fn main() -> u64 { let p = new P { n: 1 }; let q = take p; 0 }' '`p` is not'
for body in 'let w = take [1];' 'let w = take f();' 'let w = take v.xs;' 'let w = take v[0];' 'let w = take v + 1;' 'let w = 1 + take v;' 'x += take v;'; do
    reject 2 "fn main() -> u64 { let v = [1]; let mut x = 1; $body 0 }" 'error:'
done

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
fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == old(v.len()) } { let mut w = take v; w.push(1); w }
fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == old(v.len()) + 1, 1 == 0 } { let mut w = take v; w.push(1); w }
fn f(take v: Vec<u64>) -> u64 ensures |r| { r == v.len() } { let w = take v; w.len() }
fn f(take v: Vec<u64>) -> u64 ensures |r| { r == old(v.len()) } { let w = take v; v = [1, 2]; v.len() }
fn f(take v: Vec<u64>) -> u64 ensures |r| { r == v.len() } { let w = take v; v = [1, 2]; w.len() }
fn f(take v: Vec<u64>) -> u64 ensures |r| { r == old(v.len()) } { v = [1, 2]; v.len() }
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut v = [x]; let w = [x, x]; v = take w; v.len() }
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut v = [x]; if x > 3 { v = [x, x]; } v.len() }
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut v = [x]; if x > 3 { let w = [x, x]; v = take w; } v.len() }
fn f(n: u64) -> u64 ensures |r| { r == 1 } { let mut v = [n]; let mut i: u64 = 0; while i < n { let w = [n, n]; v = take w; i += 1; } v.len() }
fn f(n: u64) -> u64 ensures |r| { r == 1 } { let mut v = [n]; let mut i: u64 = 0; while i < n invariant { v.len() == 1 } { v = [n, n]; i += 1; } v.len() }
fn f(x: u64) -> u64 ensures |r| { r == 0 } { let v = [x]; let w = v.clone(); w.len() }
fn f(v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == v.len() + 1 } { v.clone() }
fn f(v: Vec<u64>) -> Vec<u64> ensures |r| { 1 == 0 } { v.clone() }
fn f(x: u64) -> u64 ensures |r| { r == 2 } { let v = [x]; let mut w = v.clone(); w.push(1); v.len() }
fn f(x: u64) -> u64 ensures |r| { r == 0 } { let mut m = Map<u64, u64>.new(); m[x] = 1; let n = take m; n.len() }
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut m = Map<u64, u64>.new(); m[x] = 1; m = Map<u64, u64>.new(); m.len() }
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut m = Map<u64, u64>.new(); let mut n = m.clone(); n[x] = 1; m.len() }
struct P { xs: Vec<u64>, n: u64 } fn f(x: u64) -> u64 ensures |r| { r == 0 } { let p = new P { xs: [x], n: x }; let q = take p; q.n }
fn f(x: u64) -> u64 ensures |r| { r == 300 } { let b: Vec<u8> = [x + 300]; b[0] }
AX
while IFS= read -r body; do
    verify "$body" 0 'PROVEN functions: 1'
done <<'AX'
fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == old(v.len()) + 1 } { let mut w = take v; w.push(1); w }
fn f(take v: Vec<u64>) -> u64 ensures |r| { r == old(v.len()) } { let w = take v; v = [1, 2]; w.len() }
fn f(x: u64) -> u64 ensures |r| { r == 2 } { let mut v = [x]; let w = [x, x]; v = take w; v.len() }
fn f(x: u64) -> u64 ensures |r| { r <= 2 } { let mut v = [x]; if x > 3 { let w = [x, x]; v = take w; } v.len() }
fn f(n: u64) -> u64 ensures |r| { r == 1 } { let mut v = [n]; let mut i: u64 = 0; while i < n invariant { v.len() == 1 } { let w = [i]; v = take w; i += 1; } v.len() }
AX
# A caller knows nothing of a vector that it has given away, and the contract of the callee gives
# the value that replaces it.
callee='fn g(take v: Vec<u64>) -> Vec<u64> ensures |r| { r.len() == old(v.len()) + 1 } { let mut w = take v; w.push(1); w }'
verify "$callee
fn f(x: u64) -> u64 ensures |r| { r == 2 } { let mut v = [x]; v = g(take v); v.len() }" 0 'PROVEN functions: 2'
verify "$callee
fn f(x: u64) -> u64 ensures |r| { r == 1 } { let mut v = [x]; v = g(take v); v.len() }" 5 'error:'
echo 'PASS take in let and assignments, clones and byte literals, their runs, releases, refusals and proofs'
