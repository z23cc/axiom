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
reject block_vector '@client fn f() uses { Net } { let v = @server { [1, 2] }; }' 3 'a `@server` block gives'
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

# `old` belongs to ensures, and to what existed when the function started.
reject old_body 'fn f(x: u64) -> u64 { old(x) }' 2 '`old` outside of `ensures`' 2 '[OLD_OUTSIDE_CONTRACT]'
reject old_result 'fn f(x: u64) -> u64 ensures |r| { old(r) == x } { x }' 3 'did not exist at the start' 2 '[OLD_OF_LOCAL]'
reject old_requires 'fn f(x: u64) -> u64 requires { old(x) == x } { x }' 2 '`old` outside of `ensures`'
reject brace 'fn f() -> str { f"a}" }' 2 'unmatched `}`' 1 'unmatched'

echo 'PASS billing tables, keys, secrets, state unions and client code'
