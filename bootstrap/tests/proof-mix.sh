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
write='{ A[k].a = 5; v[0] = 5; v }'
proved both_changed "$f ensures |r| { A[k].a == r[0], A[k].n == old(A[k].n), r[1] == old(v[1]) } $write"
failed old_column "$f ensures |r| { A[k].a == old(A[k].a) } $write"
failed old_vector "$f ensures |r| { r[0] == old(v[0]) } $write"
failed old_both "$f ensures |r| { old(A[k].a + v[0]) == 10 } $write"
proved old_index "$f ensures |r| { old(v[k % 2]) == old(v[k % 2]), r.len() == old(v.len()) } $write"

f='fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 1 }'
proved swap "$f ensures |r| { r[0] == old(v[1]), r[1] == old(v[0]) } { let t = v[0]; v[0] = v[1]; v[1] = t; v }"
failed lost "$f ensures |r| { r[0] == old(v[1]), r[1] == old(v[0]) } { v[0] = v[1]; v[1] = v[0]; v }"
proved range "$f ensures |r| { (1..r.len()).all(|i| r[i] == old(v[i])) } { v[0] = 1; v }"
failed range_changed "$f ensures |r| { (0..r.len()).all(|i| r[i] == old(v[i])) } { v[0] = 1; v }"

# A loop changes the numbers that later writes store.
f='fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() > 0 }'
proved after_loop "$f ensures |r| { r[0] == n } { let mut i: u64 = 0; while i < n { i += 1; } v[0] = i; v }"
unproven after_loop_wrong "$f ensures |r| { r[0] == 3 } { v[0] = 3; let mut i: u64 = 0; while i < n { i += 1; } v[0] = i; v }"
unproven set_in_loop "$f ensures |r| { r[0] == old(v[0]) } { let mut i: u64 = 0; while i < n { v[0] = i; i += 1; } v }"
unproven write_in_loop '@server fn f(x: Key<A>, n: u64) uses { A } requires { x < A.len() } ensures { A[x].a == old(A[x].a) } { let mut i: u64 = 0; while i < n { A[x].a = i; i += 1; } }'

# The head of a loop knows only the proved invariants of a vector that the loop changes.
verified() {
    "$compiler" --verify-only "$1" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
}
# Each edit breaks an example that must have a proof.
edited() {
    sed "$2" "examples/$1.ax" > "$out/edited.ax"
    if cmp -s "examples/$1.ax" "$out/edited.ax"; then
        echo "no change: $2" >&2
        exit 1
    fi
    status=0
    "$compiler" --verify-only "$out/edited.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne 5 ] || ! grep -Eq 'UNPROVEN|Proof FAILED' "$out/log"; then
        echo "$1 with $2: expected no proof, got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
verified examples/vector_scans/scans.ax
copy='/^fn copy/,/^}/'
edited vector_scans/scans "$copy s/while i < v.len() decreases { v.len() - i }/while i + 1 < v.len() decreases { v.len() - i }/"
edited vector_scans/scans "$copy s/let mut i: u64 = 0/let mut i: u64 = 1/"
edited vector_scans/scans "$copy s/r.len() == v.len()/r.len() + 1 == v.len()/"
edited vector_scans/scans "$copy s/out.push(v\[i\])/out.push(i)/"
edited vector_scans/scans "$copy s/k >= v.len() ||/k > v.len() ||/"
edited vector_scans/scans "$copy s/        i += 1;/        out.push(0); i += 1;/"
edited vector_scans/scans "$copy s/        i += 1;/        if i == 3 { out[0] = 9; } i += 1;/"
edited vector_scans/scans '/^fn maximum/,/^}/ s/v\[i\] > best/v[i] < best/'

f='fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() > 1 }'
loop='let mut i: u64 = 0; while i < v.len()'
proved fill_loop "$f ensures |r| { r.len() == old(v.len()), (0..r.len()).all(|k| r[k] == n) } {
    $loop invariant { i <= v.len(), v.len() == old(v.len()), (0..i).all(|k| v[k] == n) } { v[i] = n; i += 1; } v }"
failed fill_short "$f ensures |r| { (0..r.len()).all(|k| r[k] == n) } {
    $loop - 1 invariant { i < v.len(), (0..i).all(|k| v[k] == n) } { v[i] = n; i += 1; } v }"
failed stale_length "$f ensures |r| { r.len() == old(v.len()) } {
    $loop invariant { i <= v.len() } { v[i] = n; i += 1; } v }"
failed stale_element "$f ensures |r| { r[1] == old(v[1]) } {
    $loop invariant { i <= v.len(), v.len() == old(v.len()) } { v[i] = n; i += 1; } v }"
failed lost_push "$f ensures |r| { r.len() == old(v.len()) } {
    let mut i: u64 = 0; while i < n invariant { i <= n, v.len() >= old(v.len()) } { v.push(i); i += 1; } v }"
pushed='{ let mut i: u64 = 0; while i < n invariant { i <= n, v.len() == 2 + i, v[0] == old(v[0]) } { v.push(i); i += 1; } v }'
g='fn f(take v: Vec<u64>, n: u64) -> Vec<u64> requires { v.len() == 2, n < 9 }'
proved pushes "$g ensures |r| { r.len() == old(v.len()) + n, r[0] == old(v[0]) } $pushed"
failed pushed_element "$g ensures |r| { r[r.len() - 1] < 9 } $pushed"
failed inner_breaks_outer "$f ensures |r| { r[0] == n } { v[0] = n;
    $loop invariant { i <= v.len(), v.len() > 1, v[0] == n } {
        let mut j: u64 = 0; while j < i invariant { j <= i, i < v.len(), v.len() > 1 } { v[j] = j; j += 1; }
        i += 1; } v }"
proved inner_keeps_outer "$f ensures |r| { r[0] == n } { v[0] = n;
    $loop invariant { i <= v.len(), v.len() > 1, v[0] == n } {
        let mut j: u64 = 0; while j < i invariant { j <= i, i < v.len(), v.len() > 1, v[0] == n } { v[j + 1] = j; j += 1; }
        i += 1; } v }"

# Equal keys keep their order, and the inner loop must repair what it changes.
verified examples/insertion_check/stability.ax
edited insertion_check/stability 's/v\[j - 1\] > v\[j\]/v[j - 1] >= v[j]/'
edited insertion_check/stability '/v\[j\] = t;/d'
edited insertion_check/stability 's/v\[j\] = t;/v[j] = v[j - 1];/'
edited insertion_check/stability 's/p = if p == j { j - 1 }/p = if p == j { j }/'
edited insertion_check/stability 's/j <= i, i < v.len(), v.len() == old(v.len()),/j <= i, i < v.len(),/'
edited insertion_check/stability 's/decreases { j }/decreases { i }/'
failed popped "$f ensures |r| { r.len() > 1 } {
    $loop invariant { i <= v.len(), v.len() > 1, v.len() == old(v.len()) } { v.pop(); i += 1; } v }"
# Both loops have no invariants in the source. The inner one moves a gap through the sorted part.
verified examples/quantifiers/ordered_sort.ax
order() { edited quantifiers/ordered_sort "$1"; }
order 's/v\[j - 1\] > v\[j\]/v[j - 1] < v[j]/'
order 's/while j > 0 \&\& v\[j - 1\] > v\[j\]/while j > 1 \&\& v[j - 1] > v[j]/'
order 's/while i < v.len()/while i + 1 < v.len()/'
order 's/r\[k - 1\] <= r\[k\]/r[k - 1] < r[k]/'
order 's/r\[k - 1\] <= r\[k\]/r[k - 1] >= r[k]/'
order 's/r.len() == old(v.len())/r.len() == old(v.len()) + 1/'
order 's/v\[j\] = t;/v[j] = t + 0; v[0] = t;/'
order 's/        i += 1;/        v[0] = 7; i += 1;/'
order 's/        i += 1;/        v.push(0); i += 2;/'
order 's/j -= 1;/j -= 1; if j == 3 { break; }/'
order 's/let mut j = i;/let mut j = i \/ 2;/'

# The count of each element shows that a sort loses none.
verified examples/quantifiers/permutation_sort.ax
count() { edited quantifiers/permutation_sort "$1"; }
count '/v\[j\] = t;/d'
count 's/v\[j\] = t;/v[j] = v[j - 1];/'
count 's/v\[j - 1\] = v\[j\];/v[j - 1] = t;/'
count 's/        i += 1;/        v.push(0); i += 2;/'
count 's/r.filter(|x| x == key).count() ==/r.filter(|x| x != key).count() ==/'
count 's/r.filter(|x| x == key).count() ==/1 + r.filter(|x| x == key).count() ==/'
count 's/v\[j - 1\] > v\[j\]/v[j - 1] < v[j]/'
verified examples/stable_indices/argsort.ax
index() { edited stable_indices/argsort "$1"; }
index 's/let mut next: u64 = 0;/let mut next: u64 = 1;/'
index 's/        ids.push(next);/        ids.push(0);/'
index 's/        ids.push(next);/        ids.push(next); ids.push(next);/'
index '/ids\[j\] = t;/d'
index 's/while next < v.len()/while next + 1 < v.len()/'
index 's/if key < v.len() { 1 }/if key <= v.len() { 1 }/'
index 's/ids\[j\] < ids\[j - 1\]))/ids[j] > ids[j - 1]))/'
index 's/(v\[ids\[j\]\] < v\[ids\[j - 1\]\])/(v[ids[j]] > v[ids[j - 1]])/'

f='fn f(take v: Vec<u64>, x: u64, y: u64) -> Vec<u64> requires { v.len() > 1, v[0] != x }'
n='r.filter(|e| e == x).count()'
o='old(v.filter(|e| e == x).count())'
proved count_set "$f ensures |r| { $n > $o } { v[0] = x; v }"
failed count_same "$f ensures |r| { $n == $o } { v[0] = x; v }"
proved count_push "$f ensures |r| { $n == $o || x == y } { v.push(y); v }"
failed count_push_equal "$f ensures |r| { $n == $o } { v.push(y); v }"
proved count_new "fn f(x: u64) -> Vec<u64> ensures |r| { $n == 1, r.filter(|e| e < x).count() == 0 } { let mut r1: Vec<u64> = []; r1.push(x); r1 }"
failed count_new_wrong "fn f(x: u64) -> Vec<u64> ensures |r| { $n == 2 } { let mut r1: Vec<u64> = []; r1.push(x); r1 }"
failed count_other "$f ensures |r| { $n == r.filter(|e| e == y).count() } { v }"
failed count_order "$f ensures |r| { r.filter(|e| e < x).count() == r.filter(|e| x < e).count() } { v }"
proved count_loop "$f ensures |r| { $n == $o } { let mut i: u64 = 1; while i < v.len()
    invariant { i > 0, v.len() > 1, v.filter(|e| e == x).count() == $o } { let t = v[i - 1]; v[i - 1] = v[i]; v[i] = t; i += 1; } v }"
failed count_forgotten "$f ensures |r| { $n == $o } { let mut i: u64 = 0; while i < v.len()
    invariant { v.len() > 1 } { let t = v[i]; v[i] = t; i += 1; } v }"

# A callee counts with its own names for the element and the key.
g='fn g(take w: Vec<u64>, key: u64) -> Vec<u64> requires { w.len() > 1 }
    ensures |s| { s.filter(|k| k == key).count() == old(w.filter(|k| k == key).count()) }
    { let t = w[0]; w[0] = w[1]; w[1] = t; w }'
check count_call 0 'PROVEN functions: 2' "$g $f ensures |r| { $n == $o } { let u = g(take v, x); u }"
unproven count_call_key "$g $f ensures |r| { $n == $o } { let u = g(take v, y); u }"
unproven count_call_change "$g $f ensures |r| { $n == $o } { let mut u = g(take v, x); u.push(x); u }"
check count_requires 2 'a count of elements' "fn f(v: Vec<u64>) -> u64 requires { v.filter(|e| e == 1).count() > 0 } { 1 }"
check count_variable 3 'a counted predicate' "fn f(v: Vec<u64>) -> Vec<u64> ensures |r| { r.filter(|e| e == r.len()).count() == 0 } { [] }"
check old_local 3 'did not exist at the start' "$f ensures |r| { r.len() > 1 } {
    $loop invariant { i <= v.len(), v.len() > 1, v[0] == old(v[i]) } { i += 1; } v }"
check old_local_range 3 'did not exist at the start' "$f ensures |r| { r.len() > 1 } {
    $loop invariant { i <= v.len(), v.len() > 1, (0..1).all(|k| v[k] == old(v[i])) } { i += 1; } v }"

# A loop forgets each place that it writes, and nothing else. The first ones have no invariant.
f='@server fn f(x: Key<A>, y: Key<A>, n: u64) uses { A } requires { x < A.len(), y < A.len() }'
rows='let mut i: u64 = 0; while i < n'
proved other_column "$f ensures { A[y].n == old(A[y].n), A.len() == old(A.len()) } { $rows { A[x].a = i; i += 1; } }"
unproven same_column "$f ensures { A[y].a == old(A[y].a) } { $rows { A[x].a = i; i += 1; } }"
proved other_table '@server fn f(x: Key<A>, y: Key<B>, n: u64) uses { A, B } requires { x < A.len(), y < B.len() }
    ensures { A[x].a == old(A[x].a) } { let mut i: u64 = 0; while i < n { B[y].a = i; i += 1; } }'
proved row_loop '@server fn f(n: u64) uses { A } ensures { A.len() == old(A.len()) } { let mut i: u64 = 0; while i < A.len() { A[i].a = n; i += 1; } }'
unproven row_past_end '@server fn f(n: u64) uses { A } ensures { A.len() == old(A.len()) } { let mut i: u64 = 0; while i <= A.len() { A[i].a = n; i += 1; } }'
proved counted "$f ensures { A[x].a == n } { A[x].a = 0; $rows invariant { i <= n, A[x].a == i } { A[x].a += 1; i += 1; } }"
failed counted_forgotten "$f ensures { A[x].a == n } { A[x].a = 0; $rows invariant { i <= n } { A[x].a +%= 1; i += 1; } }"
failed counted_overflow "$f ensures { A[x].a == old(A[x].a) + n } { $rows invariant { i <= n, A[x].a == old(A[x].a) +% i } { A[x].a += 1; i += 1; } }"
failed counted_not_kept "$f ensures { A[x].a == 0 } { A[x].a = 0; $rows invariant { A[x].a == 0 } { A[x].a = i; i += 1; } }"
proved row_kept "$f ensures { x == y || A[y].a == old(A[y].a) } { $rows invariant { x == y || A[y].a == old(A[y].a) } { A[x].a = i; i += 1; } }"
failed row_alias "$f ensures { A[y].a == old(A[y].a) } { $rows invariant { A[y].a == old(A[y].a) } { A[x].a = i; i += 1; } }"
proved old_after_write "$f ensures { A[x].a == old(A[x].a) } { let t = A[x].a; A[x].a = 0; $rows invariant { t == old(A[x].a) } { A[x].a = i; i += 1; } A[x].a = t; }"
failed old_is_start "$f ensures { A[x].a == old(A[x].a) } { A[x].a = 0; let t = A[x].a; $rows invariant { t == 0 } { A[x].a = i; i += 1; } A[x].a = t; }"
failed branch_write "$f ensures { A[x].a == 1 } { A[x].a = 1; $rows invariant { i <= n, i < 7 || n > 7 || A[x].a == 1 } { if i == 7 { A[x].a = 2; } i += 1; } }"
proved return_in_loop "$f ensures { A[x].n == old(A[x].n) } { $rows { A[x].a = i; if i == 7 { return; } i += 1; } }"
unproven return_after_write "$f ensures { A[x].n == old(A[x].n) } { $rows { A[x].a = i; if i == 7 { A[y].n = 1; return; } i += 1; } }"
inner='while j < 2 invariant { j <= 2'
proved inner_keeps_column "$f ensures { A[x].n == 1 || x == y } { A[x].n = 1; $rows invariant { A[x].n == 1 || x == y } {
    let mut j: u64 = 0; $inner, A[x].n == 1 || x == y } { A[y].n = j; j += 1; } i += 1; } }"
failed inner_breaks_column "$f ensures { A[x].n == 1 || x == y } { A[x].n = 1; $rows invariant { A[x].n == 1 || x == y } {
    let mut j: u64 = 0; $inner } { A[y].n = j; j += 1; } i += 1; } }"

# A vector and a column change in one loop, each with its own facts.
f='@server fn f(take v: Vec<u64>, x: Key<A>, n: u64) -> Vec<u64> uses { A } requires { x < A.len(), v.len() > 0 }'
both='{ v[0] = i; A[x].a = i; i += 1; } v }'
proved mixed_kept "$f ensures |r| { r.len() == old(v.len()), A[x].n == old(A[x].n) } { $rows invariant { v.len() == old(v.len()) } $both"
proved mixed_equal "$f ensures |r| { n == 0 || r[0] == A[x].a } { $rows invariant { v.len() > 0, i == 0 || v[0] == A[x].a } $both"
failed mixed_vector "$f ensures |r| { r[0] == old(v[0]) } { $rows invariant { v.len() == old(v.len()) } $both"
failed mixed_column "$f ensures |r| { A[x].a == old(A[x].a) } { $rows invariant { v.len() == old(v.len()) } $both"

# `old` in the contract of a callee is its own argument, whatever the caller has done with it or
# with a parameter of the same position.
g='fn g(take w: Vec<u64>) -> Vec<u64> requires { w.len() > 0 } ensures |r| { r.len() == old(w.len()), r[0] == old(w[0]) + 0 } { w }'
f='fn f(take a: Vec<u64>, take b: Vec<u64>) -> Vec<u64> requires { a.len() > 0, b.len() > 0 }'
check callee_old 0 'PROVEN functions: 2' "$g $f ensures |r| { r[0] == old(b[0]) } { a[0] = 5; let u = g(take b); u }"
unproven callee_old_other "$g $f ensures |r| { r[0] == old(a[0]) } { a[0] = 5; let u = g(take b); u }"
check callee_old_changed 0 'PROVEN functions: 2' "$g $f ensures |r| { r[0] == 5 } { b[0] = 5; let u = g(take b); u }"
unproven callee_old_start "$g $f ensures |r| { r[0] == old(b[0]) } { b[0] = 5; let u = g(take b); u }"

# What a constructor evaluates can stop the program too.
proved capacity 'fn f(x: u64) -> Vec<u64> requires { x > 0 } ensures |r| { r.len() == 0 } { Vec.with_capacity(1 / x) }'
failed capacity_division 'fn f(x: u64) -> Vec<u64> ensures |r| { r.len() == 0 } { Vec.with_capacity(1 / x) }'
failed capacity_limit 'fn f(x: u64) -> Vec<u64> ensures |r| { r.len() == 0 } { Vec.with_capacity(x) }'
proved literal 'fn f(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 5 } { let v = [4, x + 1]; v[0] + v[1] }'
failed literal_wrong 'fn f(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x + 4 } { let v = [4, x + 1]; v[0] + v[1] }'
failed literal_overflow 'fn f(x: u64) -> u64 ensures |r| { r == 4 } { let v = [4, x + 1]; v[0] }'
failed literal_bound 'fn f(x: u64) -> u64 ensures |r| { true } { let v = [4, x]; v[2] }'

# A range has one value for each bound. An empty one leaves everything as it was.
proved for_count 'fn f(n: u64) -> u64 ensures |r| { r == n } { let mut t = 0; for i in 0..n { t += 1; } t }'
unproven for_count_wrong 'fn f(n: u64) -> u64 requires { n < 9 } ensures |r| { r == n + 1 } { let mut t = 0; for i in 0..n { t += 1; } t }'
proved for_sum 'fn f(n: u64) -> u64 requires { n <= 1000 } ensures |r| { r * 2 == n * (n + 1) } { let mut t = 0; for i in 0..n { t += i + 1; } t }'
unproven for_sum_overflow 'fn f(n: u64) -> u64 ensures |r| { true } { let mut t = 0; for i in 0..n { t += i; } t }'
e='ensures |r| { r == 7 } { let mut t = 7; for i in a..b { t = 0; } t }'
proved for_empty "fn f(a: u64, b: u64) -> u64 requires { b <= a } $e"
unproven for_one "fn f(a: u64, b: u64) -> u64 requires { a < 9, b <= a + 1 } $e"
s='fn f(a: i64, b: i64) -> i64 requires { a >= -5, b <= 5 }'
last='{ let mut t = a; for i in a..b { t = i; } t }'
proved for_signed "$s ensures |r| { r < b || r == a } $last"
unproven for_signed_end "$s ensures |r| { r < b } $last"
proved for_signed_empty 'fn f() -> i64 ensures |r| { r == 1 } { let mut t: i64 = 1; for i in 3..-3 { t = i; } t }'
proved for_bound_once 'fn f(n: u64) -> u64 ensures |r| { r == n } { let mut m = n; let mut t = 0; for i in 0..m { m = 0; t += 1; } t }'
unproven for_bound_changed 'fn f(n: u64) -> u64 ensures |r| { r == 0 } { let mut m = n; let mut t = 0; for i in 0..m { m = 0; t += 1; } t }'
unproven for_bound_safe 'fn f(n: u64) -> u64 ensures |r| { r == 0 } { for i in 0..n - 1 { } 0 }'
proved for_find 'fn f(v: Vec<u64>, x: u64) -> u64 ensures |r| { r == v.len() || (r < v.len() && v[r] == x) } { for i in 0..v.len() { if v[i] == x { return i; } } v.len() }'
unproven for_past_end 'fn f(v: Vec<u64>) -> u64 ensures |r| { true } { let mut t = 0; for i in 0..v.len() { t = v[i + 1]; } t }'
proved for_fill 'fn f(n: u64) -> Vec<u64> ensures |r| { r.len() == n } { let mut v: Vec<u64> = []; for i in 0..n { v.push(i); } v }'
proved for_nested 'fn f(n: u64) -> u64 ensures |r| { r == n } { let mut t = 0; for i in 0..n { let mut k = 0; for j in i..n { k += 1; } t += 1; } t }'
unproven for_nested_wrong 'fn f(n: u64) -> u64 ensures |r| { r == n } { let mut t = 0; for i in 0..n { for j in i..n { t += 1; } } t }'
f='@server fn f(x: Key<A>, n: u64) uses { A } requires { x < A.len() }'
proved for_column "$f ensures { A[x].n == old(A[x].n) } { for i in 0..n { A[x].a = i; } }"
unproven for_column_wrong "$f ensures { A[x].a == old(A[x].a) } { for i in 0..n { A[x].a = i; } }"
proved for_in_while "fn f(n: u64) -> u64 ensures |r| { r == n } { let mut t = 0; while t < n invariant { t <= n } { let was = t; for j in 0..3 { } t = was + 1; } t }"

# A vector is changed in place. The caller knows its old value and what the contract says.
g='fn g(mut v: Vec<u64>, x: u64) -> u64 requires { v.len() > 0 }
    ensures |r| { r == old(v[0]), v.len() == old(v.len()), v[0] == x } { let t = v[0]; v[0] = x; t }'
f='fn f(x: u64) -> u64'
two() { check "$1" 0 'PROVEN functions: 2' "$g $2"; }
two mut_changed "$f ensures |r| { r == x } { let mut a = [1, 2]; g(mut a, x); a[0] }"
unproven mut_forgotten "$g $f ensures |r| { r == 1 } { let mut a = [1, 2]; g(mut a, x); a[0] }"
unproven mut_rest "$g $f ensures |r| { r == 2 } { let mut a = [1, 2]; g(mut a, x); a[1] }"
two mut_result "$f ensures |r| { r == x } { let mut a = [x]; let t = g(mut a, 5); t }"
unproven mut_result_new "$g $f ensures |r| { r == 5 } { let mut a = [x]; let t = g(mut a, 5); t }"
two mut_twice "$f ensures |r| { r == 5 } { let mut a = [x]; g(mut a, 5); let t = g(mut a, x); t }"
unproven mut_requires "$g $f ensures |r| { true } { let mut a: Vec<u64> = []; g(mut a, x) }"
f='fn f(mut a: Vec<u64>, n: u64) requires { a.len() > 1 }'
two mut_parameter "$f ensures { a.len() == old(a.len()), a[0] == n } { g(mut a, 5); g(mut a, n); }"
unproven mut_parameter_old "$g $f ensures { a[0] == old(a[0]) } { g(mut a, 5); g(mut a, n); }"
two mut_loop "$f ensures { a.len() == old(a.len()) } { let mut i: u64 = 0;
    while i < n invariant { a.len() == old(a.len()) } { g(mut a, i); i += 1; } }"
unproven mut_loop_forgotten "$g $f ensures { a[0] == old(a[0]) } { let mut i: u64 = 0;
    while i < n invariant { a.len() > 1 } { g(mut a, i); i += 1; } }"
two mut_for "$f ensures { a.len() == old(a.len()) } { let size = a.len(); for i in 0..n { g(mut a, i); } }"
# The order of reads and changes inside of one expression has no model.
unproven mut_in_expression "$g fn f(x: u64) -> u64 requires { x < 9 } ensures |r| { true } { let mut a = [x]; a[0] + g(mut a, 1) }"

# A Map: which keys it has, the value of each and their number.
f='fn f(k: u64, j: u64) -> u64'
m='{ let mut m = Map<u64, u64>.new(); m[k] = 5;'
proved map_set "$f ensures |r| { r == 5 } $m m.get_or(k, 0) }"
failed map_set_wrong "$f ensures |r| { r == 0 } $m m.get_or(k, 0) }"
proved map_default "$f requires { j != k } ensures |r| { r == 7 } $m m.get_or(j, 7) }"
failed map_default_alias "$f ensures |r| { r == 7 } $m m.get_or(j, 7) }"
proved map_overwrite "$f ensures |r| { r == 6 || j != k } $m m[j] = 6; m.get_or(k, 0) }"
failed map_overwrite_wrong "$f ensures |r| { r == 5 } $m m[j] = 6; m.get_or(k, 0) }"
proved map_self "$f ensures |r| { r == 8 } $m m[k] = m.get_or(k, 0) + 3; m.get_or(k, 0) }"
failed map_unsafe "$f ensures |r| { true } $m m[j] = 18446744073709551615; m.get_or(k, 0) + 1 }"
proved map_len "$f ensures |r| { r == 1 || (r == 2 && j != k) } $m m[j] = 6; m.len() }"
failed map_len_alias "$f ensures |r| { r == 2 } $m m[j] = 6; m.len() }"
f='fn f(k: u64, j: u64) -> bool'
proved map_has "$f ensures |r| { r == (j == k) } $m m.has(j) }"
failed map_has_wrong "$f ensures |r| { r } $m m.has(j) }"
proved map_remove "$f ensures |r| { !r } $m m.remove(k); m.has(k) }"
failed map_remove_other "$f ensures |r| { !r } $m m.remove(j); m.has(k) }"
proved map_removed "$f ensures |r| { r == (j == k) } $m let was = m.remove(j); was }"
failed map_removed_wrong "$f ensures |r| { !r } $m let was = m.remove(j); was }"
proved map_remove_twice "$f ensures |r| { !r } $m let a = m.remove(k); let b = m.remove(k); b }"
proved map_clear "$f ensures |r| { !r } $m m.clear(); m.has(k) || m.len() > 0 }"
failed map_clear_wrong "$f ensures |r| { r } $m m.clear(); m.has(k) }"
proved map_branch "$f ensures |r| { r || j == 0 } { let mut m = Map<u64, u64>.new(); if j > 0 { m[k] = 1; } m.has(k) }"
failed map_branch_wrong "$f ensures |r| { r } { let mut m = Map<u64, u64>.new(); if j > 0 { m[k] = 1; } m.has(k) }"
f='fn f(k: u64, n: u64) -> bool'
loop="$m let mut i: u64 = 0; while i < n"
proved map_loop "$f ensures |r| { r } $loop invariant { m.has(k) } { m[i] = i; i += 1; } m.has(k) }"
failed map_loop_forgotten "$f ensures |r| { r } $loop invariant { i <= n } { m[i] = i; i += 1; } m.has(k) }"
failed map_loop_removed "$f ensures |r| { r } $loop invariant { m.has(k) } { m.remove(i); i += 1; } m.has(k) }"
failed map_loop_value "$f ensures |r| { r } $loop invariant { m.get_or(k, 5) == 5 } { m[i] = i; i += 1; } true }"
proved map_loop_kept "$f ensures |r| { r } $loop { i += 1; } m.has(k) }"
proved map_two "$f ensures |r| { !r } $m let mut w = Map<u64, u64>.new(); w[n] = 1; w.clear(); m.len() != 1 || w.has(k) }"
# A read of `m[k]` needs its key, also in a compound assignment and in an invariant.
f='fn f(k: u64, j: u64) -> u64'
proved read "$f ensures |r| { r == 5 } $m m[k] }"
failed read_wrong "$f ensures |r| { r == 0 } $m m[k] }"
failed read_missing "$f ensures |r| { true } $m m[j] }"
proved read_branch "$f ensures |r| { r == 5 || j != k } $m if m.has(j) { m[j] } else { 0 } }"
failed read_other_branch "$f ensures |r| { true } $m if m.has(j) { 0 } else { m[j] } }"
proved read_and "$f ensures |r| { r <= 1 } $m if m.has(j) && m[j] > 3 { 1 } else { 0 } }"
failed read_and_after "$f ensures |r| { r <= 1 } $m if m[j] > 3 && m.has(j) { 1 } else { 0 } }"
failed read_removed "$f ensures |r| { true } $m m.remove(j); m[k] }"
proved compound "$f ensures |r| { r == 10 } $m m[k] *= 2; m[k] }"
failed compound_wrong "$f ensures |r| { r == 5 } $m m[k] *= 2; m[k] }"
failed compound_missing "$f ensures |r| { true } $m m[j] += 1; 0 }"
proved read_invariant "$f ensures |r| { r == 5 } $m let mut i = 0; while i < j invariant { m.has(k), m[k] == 5 } { i += 1; } m[k] }"
failed read_invariant_missing "$f ensures |r| { true } $m let mut i = 0; while i < j invariant { m[j] == 5 } { i += 1; } 0 }"
# `get` is an Option for every key and index.
proved map_get "$f ensures |r| { r == 5 } $m match m.get(k) { Some(x) => x, None => 0 } }"
failed map_get_other "$f ensures |r| { r == 5 } $m match m.get(j) { Some(x) => x, None => 0 } }"
proved map_get_none "$f ensures |r| { r == 7 } $m m.remove(k); m.get(k).unwrap_or(7) }"
f='fn f(v: Vec<u64>, i: u64)'
proved get "$f -> u64 ensures |r| { r == if i < v.len() { v[i] } else { 7 } } { v.get(i).unwrap_or(7) }"
failed get_wrong "$f -> u64 ensures |r| { r == v[i] } { v.get(i).unwrap_or(7) }"
proved get_contract "$f -> Option<u64> ensures |r| { r.is_some() == (i < v.len()), r.unwrap_or(3) == v.get(i).unwrap_or(3) } { v.get(i) }"
failed get_contract_wrong "$f -> Option<u64> ensures |r| { r.is_none() } { v.get(i) }"
proved get_index "$f -> u64 requires { v.get(i).is_some() } ensures |r| { r == v[i] } { v[i] }"
failed get_no_index "$f -> u64 requires { v.get(i).is_none() } ensures |r| { true } { v[i] }"
# `pop` takes the last element, and leaves an empty vector as it is.
f='fn f(mut v: Vec<u64>, n: u64)'
proved pop_length "$f ensures { v.len() == if old(v.len()) == 0 { 0 } else { old(v.len()) - 1 } } { v.pop(); }"
failed pop_empty "$f ensures { v.len() < old(v.len()) } { v.pop(); }"
proved pop_last "$f -> u64 requires { v.len() > 0 } ensures |r| { r == old(v[v.len() - 1]) } { let x = v.pop(); x.unwrap_or(0) }"
failed pop_first "$f -> u64 requires { v.len() > 0 } ensures |r| { r == old(v[0]) } { let x = v.pop(); x.unwrap_or(0) }"
proved pop_none "$f -> bool requires { v.len() == 0 } ensures |r| { r, v.len() == 0 } { let x = v.pop(); x.is_none() }"
proved pop_keeps "$f requires { v.len() > 1 } ensures { v[0] == old(v[0]) } { v.pop(); }"
count='v.filter(|x| x == n).count()'
proved pop_count "$f requires { v.len() > 0, v[v.len() - 1] == n } ensures { $count + 1 == old($count) } { v.pop(); }"
failed pop_count_wrong "$f requires { v.len() > 0 } ensures { $count + 1 == old($count) } { v.pop(); }"
proved pop_loop "$f ensures { v.len() == 0 } { while v.len() > 0 { v.pop(); } }"
unproven pop_in_expression "$f -> u64 ensures |r| { true } { v.pop().unwrap_or(0) }"
f='fn f(k: u64, n: u64) -> bool'
# A change inside of an expression has no model.
unproven map_in_condition "$f ensures |r| { true } $m if m.remove(k) { return true; } false }"

# The prover knows nothing of a str, so two texts are neither equal nor different.
t='typestate N { A { w: str, n: u64 }, B { w: str, n: u64 } }'
proved text_kept "$t fn f(take s: N<A>) -> N<B> ensures |r| { r.n == s.n } { new N.B { w: \"x\", n: s.n } }"
unproven text_equal "$t fn f(take s: N<A>) -> N<B> ensures |r| { r.w == s.w } { new N.B { w: \"x\", n: s.n } }"
unproven text_different "$t fn f(take s: N<A>) -> N<B> ensures |r| { r.w != s.w } { new N.B { w: \"x\", n: s.n } }"
unproven text_literals 'fn f() -> bool ensures |r| { r } { "a" == "b" }'

# Two keys can be one row, and two tables never are.
f='@server fn f(x: Key<A>, y: Key<A>) uses { A } requires { x < A.len(), y < A.len()'
proved keys_differ "$f, x != y } ensures { A[x].a == 1 } { A[x].a = 1; A[y].a = 2; }"
failed keys_alias "$f } ensures { A[x].a == 1 } { A[x].a = 1; A[y].a = 2; }"
proved tables_differ '@server fn f(x: Key<A>, y: Key<B>) uses { A, B } requires { x < A.len(), y < B.len() } ensures { B[y].a == old(B[y].a) } { A[x].a = 5; }'

# Only the contract of a callee is known.
unproven callee_change 'fn g(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 0 } ensures |r| { r.len() == old(v.len()) } { v[0] = 9; v }
fn f(take v: Vec<u64>) -> Vec<u64> requires { v.len() > 0, v[0] == 1 } ensures |r| { r[0] == 1 } { let w = g(take v); w }'
unproven receiver_change 'struct C { n: u64 }
impl C { fn b(mut self) { self.n += 1; } }
fn f(n: u64) -> u64 ensures |r| { r == 0 } { let mut c = new C { n: 0 }; let mut i: u64 = 0; while i < n { c.b(); i += 1; } c.n }'
unproven endless 'fn f(n: u64) -> u64 ensures |r| { r == 99 } { let mut i: u64 = 0; while i < n { } i }'

# A typestate can be read in a loop and moved on one of two paths.
T='typestate S { Open { n: u64 }, Shut { n: u64 } }
fn shut(take s: S<Open>) -> u64 ensures |r| { r == s.n + 1 || s.n > 9 } requires { s.n < 10 } { let t = new S.Shut { n: s.n + 1 }; t.n }'
body='{ let x = new S.Open { n: 7 }; let mut i: u64 = 0; let mut k: u64 = 0;
    while i < n invariant { i <= n, k <= 7 } { k = x.n; i += 1; }'
check state_loop 0 'PROVEN functions: 2' "$T fn f(n: u64) -> u64 ensures |r| { r == 7 } $body x.n }"
check state_loop_wrong 5 "Proof FAILED" "$T fn f(n: u64) -> u64 ensures |r| { r == 0 } $body k }"
check state_and 0 'PROVEN functions: 2' "$T fn f(c: bool) -> u64 ensures |r| { r == 1 || r == 2 } { let x = new S.Open { n: 7 }; if c && shut(take x) == 8 { return 1; } 2 }"
unproven state_and_wrong "$T fn f(c: bool) -> u64 ensures |r| { r == 2 } { let x = new S.Open { n: 7 }; if c && shut(take x) == 8 { return 1; } 2 }"
unproven state_and_guard "$T fn f(c: bool) -> u64 ensures |r| { r == 1 } { let x = new S.Open { n: 7 }; if c && shut(take x) == 8 { return 1; } 2 }"
check state_or 0 'PROVEN functions: 2' "$T fn f(c: bool) -> u64 ensures |r| { r == 1 || !c } { let x = new S.Open { n: 7 }; if c || shut(take x) == 9 { return 1; } 2 }"
unproven state_or_wrong "$T fn f(c: bool) -> u64 ensures |r| { r == 2 || !c } { let x = new S.Open { n: 7 }; if c || shut(take x) == 9 { return 1; } 2 }"
one='{ let x = new S.Open { n: 7 }; if c { let y = shut(take x); return y; } x.n }'
check state_one_path 0 'PROVEN functions: 2' "$T fn f(c: bool) -> u64 ensures |r| { r == 8 || !c, r == 7 || c } $one"
unproven state_one_path_wrong "$T fn f(c: bool) -> u64 ensures |r| { r == 8 } $one"
each='{ let mut i: u64 = 0; let mut k: u64 = 0; while i < n
    invariant { i <= n, n <= 10, k == i } { let x = new S.Open { n: i }; k = shut(take x); i += 1; } k }'
check state_each 0 'PROVEN functions: 2' "$T fn f(n: u64) -> u64 requires { n <= 10 } ensures |r| { r == n } $each"
unproven state_each_wrong "$T fn f(n: u64) -> u64 requires { n <= 10 } ensures |r| { r == n + 1 } $each"
unproven state_each_bound "$T fn f(n: u64) -> u64 requires { n <= 11 } ensures |r| { r == n } $(echo "$each" | sed 's/n <= 10/n <= 11/')"
# A match with patterns has no model, also not for what it moves.
state_match='{ let x = new S.Open { n: 7 }; match n { 0 => shut(take x), _ => 8 } }'
unproven state_match "$T fn f(n: u64) -> u64 ensures |r| { r == 8 } $state_match"

echo 'PASS contracts over tables, vectors, loops and calls together'
