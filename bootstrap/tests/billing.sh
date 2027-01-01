#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/billing.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-billing.XXXXXXXX")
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

build() {
    "$compiler" --llvm "$1" "$out/$2.ll" > "$out/$2.log"
    set -- "$2" "$out/$2.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c runtime/ax_hal.c runtime/ax_net.c -o "$out/$2"
    name=$1
    shift
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}

# The output must be $out/$2.expected, and that of Stage-0 on the same source too.
run() {
    build "$1" "$2"
    "$out/$2" > "$out/$2.actual"
    diff -u "$out/$2.expected" "$out/$2.actual"
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$1" > "$out/rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
        diff -u "$out/$2.expected" "$out/reference"
    fi
}

cat > "$out/billing_proven.expected" <<'TRACE'
Settlement result: settled, receipt 1
Alice balance: 350 | Bob balance: 250
[Axiom Stage-1 Native] 250
TRACE
echo '[Axiom Stage-1 Native] 250' > "$out/billing_fullstack.expected"
for name in billing_proven billing_fullstack; do
    sed '/ensures |result| {/,/^    }$/d' "examples/billing/$name.ax" > "$out/$name.ax"
    run "$out/$name.ax" "$name"
done

cat > "$out/types" <<'AX'
module accounts

typestate Visit {
    Asked { who: Key<Accounts>, why: str, n: u64 },
    Granted { who: Key<Accounts>, text: str },
    Denied { why: str },
}

table Owners { n: u64 }
@server durable table Accounts {
    uses_left: u64,
    owner: Key<Owners>,
    open: bool,
    note: Secret<owner, str>,
}

@server
fn decide(take v: Visit<Asked>, max: u64) -> Visit<Granted> | Visit<Denied>
    uses { Accounts }
{
    let who = v.who;
    let n = v.n;
    let why = v.why;
    if n > max {
        return new Visit.Denied { why: f"{why}: {n} > {max}" };
    }
    Accounts[who].uses_left += n;
    new Visit.Granted { text: why, who: who }
}
AX

# Arms in both orders, a union read twice, states with several fields, and every kind of hole.
cat "$out/types" - > "$out/visits.ax" <<'AX'
@client
fn uses_of(k: Key<Accounts>) -> u64
    uses { Accounts, Net }
{
    let n = @server { Accounts[k].uses_left };
    n
}

fn visit(who: Key<Accounts>, n: u64) -> str
    uses { Accounts }
{
    let v = new Visit.Asked { n: n, who: who, why: "call" };
    let r = decide(take v, 10);
    let left = match r {
        Visit.Denied => 0,
        Visit.Granted as g => Accounts[g.who].uses_left,
    };
    let text = match r {
        Visit.Granted as g => g.text,
        Visit.Denied as d => d.why,
    };
    f"{text} {left}"
}

fn owner(k: Key<Accounts>) -> Key<Owners> uses { Accounts } { Accounts[k].owner }

fn main() -> u64 uses { Accounts, Owners, Console, Net } {
    let ada = Owners.insert(7);
    let bob = Owners.insert(8);
    let first = Accounts.insert(1, ada, true, secret("a"));
    let second = Accounts.insert(20, bob, false, secret("b"));
    Accounts[second].note = secret("c");
    Console.print(visit(first, 4), visit(second, 11));
    let signed: i64 = 0 - 7;
    let open = Accounts[second].open;
    Console.print(f"{{owner}} {owner(first) == ada} {owner(first) != ada}\t{open} {signed}", f"", f"{ second > 0 }");
    Accounts[first].owner = bob;
    if owner(first) != bob || second >= Accounts.len() { return 0; }
    uses_of(first) + uses_of(second) + Owners[owner(first)].n
}
AX
cat > "$out/visits.expected" <<'TRACE'
call 5 call: 11 > 10 0
{owner} true false	false -7  true
[Axiom Stage-1 Native] 33
TRACE
run "$out/visits.ax" visits

# A broken `requires` and a key past the last row both end the program.
fault() {
    cat "$out/types" - > "$out/$1.ax"
    build "$out/$1.ax" "$1"
    if "$out/$1" > "$out/log" 2>&1; then
        echo "$1: expected a runtime fault" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ] && "$AXIOM" run "$out/$1.ax" > "$out/log" 2>&1; then
        echo "$1: Stage-0 has no fault" >&2
        exit 1
    fi
}
fault broken_requires <<'AX'
fn left(k: Key<Accounts>) -> u64 uses { Accounts } requires { Accounts[k].uses_left == 3 } { 1 }
fn main() -> u64 uses { Accounts, Owners } {
    left(Accounts.insert(2, Owners.insert(1), true, secret("")))
}
AX
fault no_row <<'AX'
fn main() -> u64 uses { Accounts } { Accounts[0].uses_left }
AX

# $5 and $6 are the exit code and diagnostic of Stage-0. Without them, Stage-0 accepts the program
# and only the subset excludes it.
reject() {
    { cat "$out/types"; echo "$2"; } > "$out/$1.ax"
    case $2 in *'fn main'*) ;; *) echo 'fn main() -> u64 { 0 }' >> "$out/$1.ax" ;; esac
    if [ -n "${AXIOM:-}" ]; then
        if [ "$#" -eq 6 ]; then
            expect "$5" "$6" "$AXIOM" check "$out/$1.ax"
        else
            expect 0 'Tier 0 Safety' "$AXIOM" check "$out/$1.ax"
        fi
    fi
    expect "$3" "$4" "$compiler" --llvm "$out/$1.ax" "$out/$1.ll"
    test ! -e "$out/$1.ll"
}

A='uses { Accounts }'
N='uses { Accounts, Net }'

# Tiers: only a `@server` block takes client code to a server table or function.
reject client_table "@client fn f(k: Key<Accounts>) -> u64 $A { Accounts[k].uses_left }" \
    3 'only inside of `@server { ... }`' 2 '[TIER_BOUNDARY_VIOLATION]'
reject client_count "@client reactive fn f() -> u64 $A { Accounts.len() }" \
    3 'only inside of `@server { ... }`' 2 '[TIER_BOUNDARY_VIOLATION]'
reject client_write "@client fn f(k: Key<Accounts>) $A { Accounts[k].uses_left = 1; }" \
    3 'only inside of `@server { ... }`' 2 '[TIER_BOUNDARY_VIOLATION]'
reject client_call '@server fn s() -> u64 { 3 } @client fn f() -> u64 uses { Net } { @server { s() } + s() }' \
    3 'only inside of `@server { ... }`' 2 '[TIER_BOUNDARY_VIOLATION]'
reject block_effect '@client fn f() -> u64 { @server { 3 } }' 3 'needs an effect' 2 '[UNDECLARED_EFFECT]'
reject block_return '@client fn f() -> u64 uses { Net } { @server { return 3; } }' \
    2 'expected an expression' 2 '[RETURN_OUT_OF_BLOCK]'
reject block_statement "@client fn f() -> u64 $N { @server { let n = Accounts.len(); n } }" 2 'expected an expression'
reject block_vector '@client fn f() uses { Net } { let v = @server { [1, 2] }; }' 3 'a new value with one owner'
reject no_effect 'fn f() -> u64 { Accounts.len() }' 3 'needs an effect' 2 '[UNDECLARED_EFFECT]'

# A key belongs to its table, and is no number.
reject key_table "fn f(k: Key<Owners>) -> u64 $A { Accounts[k].uses_left }" \
    3 'expected u64, found the key of a table' 2 '[KEY_TYPE_MISMATCH]'
reject key_number "fn f(k: Key<Accounts>) -> u64 $A { Accounts[k].uses_left } fn g() -> u64 $A { f(0) }" \
    3 'expected the key of a table, found u64' 2 '[TYPE_MISMATCH]'
reject key_sum 'fn f(k: Key<Accounts>) -> u64 { k + 1 }' 3 'can only be compared' 2 '[TYPE_MISMATCH]'
reject key_order 'fn f(a: Key<Accounts>, b: Key<Accounts>) -> bool { a < b }' 3 'can only be compared' 2 '[TYPE_MISMATCH]'
reject key_unknown 'fn f(k: Key<Missing>) -> u64 { 0 }' 2 'undefined table' 2 'Missing'
reject key_other 'fn f(a: Key<Accounts>, b: Key<Owners>) -> bool { a == b }' 3 'can only be compared'

# No path takes a Secret out of its column.
reject secret_print 'fn f(k: Key<Accounts>) uses { Accounts, Console } { Console.print(Accounts[k].note); }' \
    3 'reading the Secret column' 2 '[INFO_FLOW_SECRET_LEAK]'
reject secret_block "@client fn f(k: Key<Accounts>) -> u64 $N { let s = @server { Accounts[k].note }; 1 }" \
    3 'reading the Secret column' 2 '[TIER_SECRET_CROSSING]'
reject secret_format 'fn f() -> str { f"{secret("x")}" }' 2 'inside `{...}`' 1 'unterminated'
reject secret_format_name 'fn f(s: str) -> str { f"{secret(s)}" }' 3 'an f-string takes' 2 'Secret'
reject secret_plain "fn f(k: Key<Accounts>) $A { Accounts[k].note = \"x\"; }" \
    3 'only `secret(...)` itself' 2 '[TYPE_MISMATCH]'
reject secret_label 'table T { s: Secret<admin, str> } fn f() uses { T } { let _k = T.insert(secret("x")); }' \
    2 'only Secret<owner, str> columns' 2 '[TYPE_MISMATCH]'
reject secret_variable 'fn f() { let s = secret("x"); }' 3 'keeps a Secret value'

# A union is one of its two states, and only a match can tell which one.
R='take v: Visit<Asked>) -> Visit<Granted> | Visit<Denied>'
reject union_field "fn f($R $A { decide(take v, 1) } fn g(k: Key<Accounts>) -> str $A
    { let v = new Visit.Asked { who: k, why: \"\", n: 1 }; let r = f(take v); r.why }" 3 'needs a match' 2 '[UNKNOWN_FIELD]'
reject union_order "fn f(take v: Visit<Asked>) -> Visit<Denied> | Visit<Granted> $A { decide(take v, 1) }" \
    3 'expected Visit<Denied> | Visit<Granted>, found Visit<Granted> | Visit<Denied>' 2 '[RETURN_TYPE_MISMATCH]'
reject union_other "fn f($R { new Visit.Asked { who: v.who, why: v.why, n: v.n } }" \
    3 'found Visit<Asked>' 2 '[RETURN_TYPE_MISMATCH]'
reject union_binding "fn f($R $A { let w = new Visit.Denied { why: v.why }; decide(take v, 1) }" \
    3 'use of moved variable' 2 '[AFFINE_USE_AFTER_MOVE]'
reject union_arm "fn f(k: Key<Accounts>) -> str $A { let v = new Visit.Asked { who: k, why: \"\", n: 1 };
    let r = decide(take v, 1); match r { Visit.Granted as g => g.why, Visit.Denied as d => d.why } }" \
    3 'this state has no field' 2 '[UNKNOWN_FIELD]'
reject union_missing "fn f(k: Key<Accounts>) -> u64 $A { let v = new Visit.Asked { who: k, why: \"\", n: 1 };
    let r = decide(take v, 1); match r { Visit.Granted => 1 } }" 2 'non-exhaustive match of states'
reject union_same 'fn f(take v: Visit<Asked>) -> Visit<Denied> | Visit<Denied> { new Visit.Denied { why: v.why } }' \
    2 'two different states'
reject union_dropped "fn f($R $A { if v.n > 1 { return new Visit.Denied { why: \"\" }; } let n = v.n; decide(take v, n) }
    fn g(take d: Visit<Denied>) -> u64 { 1 }" 3 'unconsumed typestate parameter' 2 '[LINEAR_UNCONSUMED_STATE]'

# The union survives a match, so a match may not give its state away, not even once.
E='fn eat(take d: Visit<Denied>, k: Key<Accounts>) -> str { let g = new Visit.Granted { text: d.why, who: k }; g.text }'
M='let v = new Visit.Asked { who: k, why: "", n: 1 }; let r = decide(take v, 1);'
T='match r { Visit.Denied as d => eat(take d, k), Visit.Granted => "" }'
reject union_take_twice "$E fn f(k: Key<Accounts>) -> str $A { $M let a = $T; let b = $T; a }" \
    3 'is a state of a union' 2 '[AFFINE_USE_AFTER_MOVE]'
reject union_take "$E fn f(k: Key<Accounts>) -> str $A { $M $T }" 3 'is a state of a union'

# `old` belongs to ensures, and to what existed when the function started.
reject old_body 'fn f(x: u64) -> u64 { old(x) }' 2 '`old` outside of `ensures` and `invariant`' 2 '[OLD_OUTSIDE_CONTRACT]'
reject old_result 'fn f(x: u64) -> u64 ensures |r| { old(r) == x } { x }' 3 'did not exist at the start' 2 '[OLD_OF_LOCAL]'
reject old_requires 'fn f(x: u64) -> u64 requires { old(x) == x } { x }' 2 '`old` outside of `ensures` and `invariant`'
reject brace 'fn f() -> str { f"a}" }' 2 'unmatched `}`' 1 'unmatched'

# The original files: settle has a proof, and the calls of it keep their runtime check.
for name in billing_proven billing_fullstack; do
    run "examples/billing/$name.ax" "$name"
    grep -q 'PROVEN functions: 1$' "$out/$name.log"
done
expect 5 'UNPROVEN `requires` of `settle`' "$compiler" --verify-only examples/billing/billing_proven.ax

# $1 is the source, $2 the exact diagnostic. Stage-0 must find a counterexample too.
unproved() {
    expect 5 "$2" "$compiler" --llvm "$1" "$out/unproved.ll"
    test ! -e "$out/unproved.ll"
    if [ -n "${AXIOM:-}" ]; then
        expect 2 'Proof Failed' "$AXIOM" check "$1"
    fi
}

# Clock and AuditLog give arbitrary values, so the report of a counterexample names calls. An
# unsupported construct has another text.
counterexample='the contracts of the functions that it calls do not imply it'
unproved examples/billing/billing_buggy_overflow.ax "UNPROVEN \`settle_unsafe\`: $counterexample"

# Each program is the proved one with one change.
mutate() {
    sed "$2" examples/billing/billing_proven.ax > "$out/$1.ax"
    if cmp -s "$out/$1.ax" examples/billing/billing_proven.ax; then
        echo "$1: the change does not apply" >&2
        exit 1
    fi
}
broken() {
    mutate "$1" "$2"
    unproved "$out/$1.ax" "UNPROVEN \`settle\`: $counterexample"
}
broken same_keys '/p\.from != p\.to,/d'
broken no_balance_guard 's/if Accounts\[p\.from\]\.balance < p\.amount/if Accounts[p.from].balance == 0/'
broken no_overflow_guard 's/> 18446744073709551615 - p\.amount/== 18446744073709551615/'
broken late_guard 's/balance > 18446744073709551615 - p\.amount/balance > 18446744073709551615 - p.amount + 1/'
broken no_row '/p\.to < Accounts\.len(),/d'
broken early_write 's/^        return new Payment\.Rejected { reason: "balance/        Accounts[p.from].balance -= 1;&/'
broken early_move 's/^        return new Payment\.Rejected { reason: "balance/        Accounts[p.from].balance -= 1; Accounts[p.to].balance += 1;&/'
broken lost_money 's/balance += p\.amount/balance += 0/'
broken wrong_row 's/Accounts\[p\.to\]\.balance += p\.amount/Accounts[p.from].balance += p.amount/'
broken overwritten 's/^    let ts = /    Accounts[p.to].balance = p.amount;&/'
broken swapped_arms 's/Payment\.Settled => /Payment.X => /; s/Payment\.Rejected => /Payment.Settled => /; s/Payment\.X => /Payment.Rejected => /'
broken wrong_state 's/new Payment\.Rejected { reason: "insufficient_funds" }/new Payment.Settled { receipt: 0 }/'
broken wrong_amount 's/- p\.amount,$/- (p.amount - 1),/'
broken no_old 's/== old(Accounts\[p\.from\]\.balance) - p\.amount/== Accounts[p.from].balance -% p.amount/'

# The same change in another place keeps the proof, so the diagnostics above have a cause.
proved() {
    "$compiler" --llvm "$1" "$out/proved.ll" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    grep -q "PROVEN functions: $2\$" "$out/log" || { cat "$out/log" >&2; exit 1; }
    rm "$out/proved.ll"
    if [ -n "${AXIOM:-}" ]; then
        expect 0 'Proven (SMT_T1)' "$AXIOM" check "$1"
        if grep -q 'Proof Failed' "$out/log"; then
            cat "$out/log" >&2
            exit 1
        fi
    fi
}
mutate move_back 's/^        return new Payment\.Rejected { reason: "balance/        Accounts[p.from].balance -= 1; Accounts[p.from].balance += 1;&/'
proved "$out/move_back.ax" 1
mutate other_arm_order '/Payment\.Settled => /{h;d;}; /Payment\.Rejected => Accounts/G'
proved "$out/other_arm_order.ax" 1

cat > "$out/table" <<'AX'
module columns
table T { n: u64, next: Key<T>, open: bool }
typestate S { A { k: Key<T>, n: u64 }, B { k: Key<T>, n: u64 }, C { why: str } }
fn main() -> u64 { 0 }
AX
AX='uses { T } requires { a < T.len(), b < T.len() }'
K='a: Key<T>, b: Key<T>'
column() { { cat "$out/table"; echo "$2"; } > "$out/$1.ax"; }
counter() { column "$1" "$2"; unproved "$out/$1.ax" 'Z3 Proof FAILED (counterexample found)'; }
holds() { column "$1" "$2"; proved "$out/$1.ax" 1; }
# The reasons of these are limits of the model, with a program that holds in Stage-0 or not.
unmodeled() { column "$1" "$2"; expect 5 "$3" "$compiler" --verify-only "$out/$1.ax"; }

# Equal keys name one cell. The last write wins, and other columns and rows keep their values.
holds alias_ok "fn f($K) $AX ensures { T[a].n == 2, T[b].n == 2 || a != b } { T[b].n = 1; T[a].n = 2; }"
counter alias "fn f($K) $AX ensures { T[a].n == 1 } { T[a].n = 1; T[b].n = 2; }"
counter alias_sum "fn f($K) $AX ensures { T[a].n == old(T[a].n) +% 1 } { T[a].n +%= 1; T[b].n +%= 1; }"
holds frame_ok "fn f($K) $AX ensures { T[b].next == old(T[b].next), a == b || T[b].n == old(T[b].n) } { T[a].n = 0; }"
counter frame "fn f($K) $AX ensures { T[b].n == old(T[b].n) } { T[a].n = 0; }"
holds key_value "fn f($K) -> Key<T> $AX ensures |r| { r == b, T[a].next == b } { T[a].next = b; T[a].next }"
counter key_other "fn f($K) -> Key<T> $AX ensures |r| { r == a } { T[a].next = b; T[a].next }"

# Arithmetic of a write, and the row of each read, write and contract.
holds bounds_ok "fn f($K) $AX ensures { T[a].n <= 9 } { if T[a].n > 9 { T[a].n -= T[a].n - 9; } }"
counter add_overflow "fn f($K) $AX ensures { T[a].n >= old(T[a].n) } { T[a].n += 1; }"
counter sub_underflow "fn f($K) $AX ensures { true } { T[a].n -= 1; }"
counter wrapped "fn f($K) $AX ensures { T[a].n > 0 } { T[a].n +%= 1; }"
counter write_row "fn f(k: Key<T>) uses { T } ensures { true } { T[k].n = 1; }"
counter read_row "fn f(k: Key<T>) -> u64 uses { T } ensures |r| { true } { T[k].n }"
counter second_row "fn f($K) -> u64 $AX ensures |r| { true } { T[T[a].next].n }"
counter ensures_row "fn f(k: Key<T>) uses { T } ensures { T[k].n == old(T[k].n) } { }"

# The old value is that of the start, not of the last write or of the return.
holds old_ok "fn f($K) -> u64 $AX ensures |r| { r == old(T[a].n), T[a].n == 2 } { let x = T[a].n; T[a].n = 1; T[a].n = 2; x }"
counter old_last "fn f($K) -> u64 $AX ensures |r| { r == old(T[a].n) } { T[a].n = 1; let x = T[a].n; T[a].n = 2; x }"
counter old_row "fn f($K) $AX ensures { T[old(T[a].next)].n == 1 } { T[a].next = b; T[b].n = 1; }"

# Writes on one path only, and a return between two writes.
holds paths_ok "fn f($K) -> u64 $AX ensures |r| { T[a].n == r } { if a == b { T[a].n = 5; return 5; } T[a].n = 6; 6 }"
counter path_else "fn f($K) $AX ensures { T[a].n == 1 } { if a == b { T[a].n = 1; } }"
counter path_return "fn f($K) $AX ensures { T[a].n == 2 } { T[a].n = 1; if a != b { return; } T[a].n = 2; }"

# Each state of a union carries its own fields.
holds union_ok "fn f($K) -> S<B> | S<C> $AX ensures |r| { match r { S.C => T[a].n == 0, S.B as x => x.k == a }, match r { S.C => T[a].n == 0, S.B as x => x.n == T[a].n } }
    { if T[a].n == 0 { return new S.C { why: \"none\" }; } new S.B { n: T[a].n, k: a } }"
counter union_field "fn f($K) -> S<B> | S<C> $AX ensures |r| { match r { S.B as x => x.k == a, S.C => true } } { new S.B { n: 0, k: b } }"
counter union_tag "fn f($K) -> S<B> | S<C> $AX ensures |r| { match r { S.B => T[a].n > 0, S.C => true } } { new S.B { n: 0, k: b } }"

# A caller gets what the contract says of the state and the key, and no more. Stage-0 has no answer
# for these callers, as it cannot translate such a contract at a call. In calls_ok, C needs n > n.
G='fn g(take s: S<A>, cap: u64) -> S<B> | S<C>
    ensures |r| { match r { S.B as x => x.n == s.n, S.C => s.n > cap }, match r { S.B as x => x.k == s.k, S.C => true } }
{ if s.n > cap { return new S.C { why: "no" }; } new S.B { k: s.k, n: s.n } }
fn first(a: Key<T>, b: Key<T>) -> Key<T> ensures |r| { r == a } { a }'
calls() { column "$1" "$G
fn f(k: Key<T>, j: Key<T>, n: u64) -> Key<T> ensures |r| { r == k } {
    let s = new S.A { k: $2, n: $3 };
    let r = g(take s, n);
    match r { S.C => j, S.B as x => $4 }
}"; }
calls calls_ok k n 'first(x.k, j)'
expect 0 'PROVEN functions: 3' "$compiler" --verify-only "$out/calls_ok.ax"
calls calls_state k 9 'first(x.k, j)'
calls calls_field j n 'first(x.k, j)'
calls calls_key k n 'first(j, x.k)'
for name in calls_state calls_field calls_key; do
    expect 5 "UNPROVEN \`f\`: $counterexample" "$compiler" --verify-only "$out/$name.ax"
done

# A loop may read columns.
holds scan_ok "fn f(x: u64) -> u64 uses { T } ensures |r| { r <= T.len() } {
    let mut i: u64 = 0; while i < T.len() invariant { i <= T.len() } { if T[i].n == x { return i; } i += 1; } i }"
counter scan_far "fn f(x: u64) -> u64 uses { T } ensures |r| { true } {
    let mut i: u64 = 0; while i <= T.len() invariant { i <= T.len() +% 1 } { if T[i].n == x { return i; } i += 1; } i }"

# Only what the invariant says of a column survives a loop that writes to it.
counter loop "fn f($K) $AX ensures { T[a].n == 1 } { T[a].n = 1; let mut i: u64 = 0;
    while i < 1 invariant { i <= 1 } { T[b].n = 2; i += 1; } }"
holds loop_ok "fn f($K) $AX ensures { T[a].n == 1 || a == b } { T[a].n = 1; let mut i: u64 = 0;
    while i < 1 invariant { i <= 1, T[a].n == 1 || a == b } { T[b].n = 2; i += 1; } }"

# What changes the number of rows has no model.
unmodeled insert "fn f($K) $AX ensures { T.len() == old(T.len()) } { let _k = T.insert(1, a, true); }" 'cannot use a method call'
unmodeled clear "fn f($K) $AX ensures { T.len() == old(T.len()) } { T.clear(); }" 'cannot use a method call'
unmodeled bool_column "fn f($K) -> bool $AX ensures |r| { r == T[a].open } { T[a].open }" 'cannot use a table column'
unmodeled product "fn f($K) $AX ensures { true } { T[a].n *= 2; }" 'cannot use an assignment to a table column'
unmodeled callee "fn g($K) uses { T } { T[b].n = 2; }
    fn f($K) $AX ensures { T[a].n == 1 } { T[a].n = 1; g(a, b); }" 'calls a function with effects'
unmodeled unsafe_requires 'fn f(k: Key<T>) -> u64 uses { T } requires { T[k].n > 0 } ensures |r| { r > 0 } { T[k].n }' 'unsafe `requires`'
unmodeled no_input "fn f(k: Key<T>) -> u64 uses { T } requires { k < T.len(), T[k].n > 0, T[k].n == 0 } ensures |r| { r > 0 } { 0 }" \
    'no input satisfies `requires`'

echo 'PASS billing tables, keys, secrets, state unions and client code'
