#!/bin/sh
# Direct Wasm32 / WASI Preview 1 linear-memory structs, inherent methods (`self`,
# `mut self`, static constructors), value-copy semantics, `Vec<u64>` dynamic growth
# (including `memory.grow` beyond 1 MiB), and bounds-checked indexing test.
# Compiles with ZERO external tools (`PATH="/nonexistent"`) and executes live on Node.js WASI!
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/wasm_vec.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-wasm-vec.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

cat > "$out/wasm_struct_vec.ax" <<'AX'
module wasm_struct_vec

struct Point {
    x: u64,
    y: u64,
}

struct Rect {
    origin: Point,
    w: u64,
    h: u64,
}

impl Point {
    fn origin() -> Point {
        new Point { x: 0, y: 0 }
    }

    fn manhattan(self) -> u64 {
        self.x + self.y
    }

    fn translate(mut self, dx: u64, dy: u64) {
        self.x += dx;
        self.y += dy;
    }
}

fn sum_vec(v: Vec<u64>) -> u64 {
    let mut s: u64 = 0;
    let n = v.len();
    for i in 0..n {
        s += v[i];
    }
    s
}

fn make_squares(n: u64) -> Vec<u64> {
    let mut out: Vec<u64> = Vec.with_capacity(4);
    for i in 1..n {
        out.push(i * i);
    }
    out
}

fn main() -> u64 {
    // 1. Static constructor + mut self + value-copy isolation
    let mut p = Point.origin();
    p.translate(3, 4);
    let q = p;
    p.x = 100;
    if q.x != 3 || p.manhattan() != 104 || q.manhattan() != 7 {
        return 1;
    }

    // 2. Nested struct read + struct field replacement
    let mut r = new Rect { origin: new Point { x: 10, y: 20 }, w: 5, h: 6 };
    r.origin = new Point { x: 12, y: 20 };
    let area = r.w * r.h + r.origin.x + r.origin.y; // 30 + 12 + 20 = 62
    if area != 62 {
        return 2;
    }

    // 3. Vec<u64> literal, index, set, contains, wrapping_sum, clone, clear, parameter & return
    let mut v: Vec<u64> = [10, 20, 30];
    v.push(40);
    v[1] = 25;
    if v.len() != 4 || v[1] != 25 || !v.contains(30) || v.contains(99) {
        return 3;
    }
    let vc = v.clone();
    v.clear();
    if v.len() != 0 || vc.len() != 4 || vc.wrapping_sum() != 105 {
        return 4;
    }

    // 4. Returned Vec<u64> + passed Vec<u64> param: sum_{i=1..10} i^2 = 385
    let sq = make_squares(11);
    if sum_vec(sq) != 385 {
        return 5;
    }

    // 5. Dynamic linear-memory `memory.grow` test (> 1 MiB: 150,000 * 8 = 1.2 MiB)
    let mut big: Vec<u64> = [];
    let mut i: u64 = 0;
    while i < 150000 {
        big.push(i);
        i += 1;
    }
    if big.len() != 150000 || big[149999] != 149999 {
        return 6;
    }

    // 42 on complete success!
    42
}
AX

if ! PATH="/nonexistent" "$compiler" --wasi "$out/wasm_struct_vec.ax" "$out/wasm_struct_vec.wasm" > "$out/build.log" 2>&1; then
    cat "$out/build.log" >&2
    exit 1
fi
grep -Fq "WASI OK" "$out/build.log" || { cat "$out/build.log" >&2; exit 1; }

if command -v node >/dev/null 2>&1; then
    cat > "$out/run.js" <<'JS'
const fs = require('fs');
const { WASI } = require('node:wasi');
const wasi = new WASI({ version: 'preview1' });
(async () => {
    const bytes = fs.readFileSync(process.argv[2]);
    const mod = await WebAssembly.compile(bytes);
    const inst = await WebAssembly.instantiate(mod, wasi.getImportObject());
    wasi.start(inst);
})();
JS
    if ! node "$out/run.js" "$out/wasm_struct_vec.wasm" > "$out/run.out" 2> "$out/run.err"; then
        echo "WASI live execution failed!" >&2
        cat "$out/run.out" "$out/run.err" >&2
        exit 1
    fi
    grep -Fq "[Axiom WASI] 42" "$out/run.out" || {
        echo "WASI output mismatch:" >&2
        cat "$out/run.out" "$out/run.err" >&2
        exit 1
    }
    echo "PASS wasm_vec: zero-tool --wasi linear-memory structs + impl + Vec<u64> + memory.grow (>1 MiB) executed live on Node.js ([Axiom WASI] 42)"
else
    echo "PASS wasm_vec: zero-tool --wasi linear-memory structs + Vec<u64> compiled (node absent)"
fi
