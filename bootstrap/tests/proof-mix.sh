#!/bin/sh
# Run from the repository root. Contracts that need several parts of the prover at once.
# Each false one has a true neighbor, so a refusal is not just a missing feature.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/proof-mix.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-proof-mix.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

check() {
    printf 'module p\n@server durable table A { a: u64, n: u64 }\n@server durable table B { a: u64 }\n%s\nfn main() -> u64 { 0 }\n' "$4" > "$out/p.ax"
    status=0
    "$compiler" --verify-only "$out/p.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$2" ] || ! grep -Fq "$3" "$out/log"; then
        echo "$1: expected exit $2 and '$3', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
proved() { check "$1" 0 'PROVEN functions: 1' "$2"; }
failed() { check "$1" 5 'Proof FAILED' "$2"; }
unproven() { check "$1" 5 'UNPROVEN' "$2"; }

# `old` restores both the columns and the vectors.
f='fn f(take v: Vec<u64>, k: u64) -> Vec<u64> uses { A } requires { v.len() > 1, k < A.len() }'
write='{ A[k].a = 5; v.set(0, 5); v }'
proved both_changed "$f ensures |r| { A[k].a == r.get(0), A[k].n == old(A[k].n), r.get(1) == old(v.get(1)) } $write"
failed old_column "$f ensures |r| { A[k].a == old(A[k].a) } $write"
failed old_vector "$f ensures |r| { r.get(0) == old(v.get(0)) } $write"
failed old_both "$f ensures |r| { old(A[k].a + v.get(0)) == 10 } $write"
proved old_index "$f ensures |r| { old(v.get(k % 2)) == old(v.get(k % 2)), r.len() == old(v.len()) } $write"

f='fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 1 }'
proved swap "$f ensures |r| { r.get(0) == old(v.get(1)), r.get(1) == old(v.get(0)) } { let t = v.get(0); v.set(0, v.get(1)); v.set(1, t); v }"
failed lost "$f ensures |r| { r.get(0) == old(v.get(1)), r.get(1) == old(v.get(0)) } { v.set(0, v.get(1)); v.set(1, v.get(0)); v }"
proved range "$f ensures |r| { Range.new(1, r.len()).all(|i| r[i] == old(v[i])) } { v.set(0, 1); v }"
failed range_changed "$f ensures |r| { Range.new(0, r.len()).all(|i| r[i] == old(v[i])) } { v.set(0, 1); v }"

# A loop changes the numbers that later writes store.
f='fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() > 0 }'
proved after_loop "$f ensures |r| { r.get(0) == n } { let mut i: u64 = 0; while i < n { i += 1; } v.set(0, i); v }"
unproven after_loop_wrong "$f ensures |r| { r.get(0) == 3 } { v.set(0, 3); let mut i: u64 = 0; while i < n { i += 1; } v.set(0, i); v }"
unproven set_in_loop "$f ensures |r| { r.get(0) == old(v.get(0)) } { let mut i: u64 = 0; while i < n { v.set(0, i); i += 1; } v }"
unproven write_in_loop '@server fn f(x: Key<A>, n: u64) uses { A } requires { x < A.len() } ensures { A[x].a == old(A[x].a) } { let mut i: u64 = 0; while i < n { A[x].a = i; i += 1; } }'

# Two keys can be one row, and two tables never are.
f='@server fn f(x: Key<A>, y: Key<A>) uses { A } requires { x < A.len(), y < A.len()'
proved keys_differ "$f, x != y } ensures { A[x].a == 1 } { A[x].a = 1; A[y].a = 2; }"
failed keys_alias "$f } ensures { A[x].a == 1 } { A[x].a = 1; A[y].a = 2; }"
proved tables_differ '@server fn f(x: Key<A>, y: Key<B>) uses { A, B } requires { x < A.len(), y < B.len() } ensures { B[y].a == old(B[y].a) } { A[x].a = 5; }'

# Only the contract of a callee is known.
unproven callee_change 'fn g(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 0 } ensures |r| { r.len() == old(v.len()) } { v.set(0, 9); v }
fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 0, v.get(0) == 1 } ensures |r| { r.get(0) == 1 } { let w = g(take v); w }'
unproven receiver_change 'struct C { n: u64 }
impl C { fn b(mut self) -> unit { self.n = self.n + 1; } }
fn f(n: u64) -> u64 ensures |r| { r == 0 } { let mut c = new C { n: 0 }; let mut i: u64 = 0; while i < n { c.b(); i += 1; } c.n }'
unproven endless 'fn f(n: u64) -> u64 ensures |r| { r == 99 } { let mut i: u64 = 0; while i < n { } i }'

echo 'PASS contracts over tables, vectors, loops and calls together'
