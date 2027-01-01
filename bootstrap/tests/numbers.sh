#!/bin/sh
# The check of the hand-written numbers: the sources pass it, and it finds each mistake below.
# It reads only the sources, so it needs no compiler.
set -eu

out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-numbers.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

awk -f bootstrap/numbers.awk bootstrap/boot_*.ax

# Correct code with each form that the check must not report.
cat > "$out/good.ax" <<'AX'
fn build() {
    word("fn", 2);
    word("effect", 98);
    word("handle", 98);
    symbol("{", 32);
    construct(6, "`!`", true);
    construct(7, "a method \" // {", true);
    construct(200, "`old`", true);
    let _u = Types.insert("u64", 2, true);
}
fn type_name(ty: u64) -> str {
    if ty == 10 { return "Vec<u8>"; }
    "no value"
}
fn good(nid: u64) -> u64 uses { AstNodes, Tokens } {
    let mut k = AstNodes[nid].kind;
    if k == 200 && nid == 1 { return 1; }
    if k == 200 { return 2; }
    k = AstNodes[nid + 1].kind;
    if k == 200 { nid = 3; }
    if k == 200 || (k == 6 && nid == 1) { return 3; } else if k == 6 { return 4; }
    if nid == 1 { nid = 4; } else if k == 7 { return 5; }
    if k == 7 { return 6; }
    if peek_k() == 2 { return 7; }
    advance();
    if peek_k() == 2 { return 8; }
    if !eat(32) { return 9; }
    if peek_k() == 2 || (eat(32) && peek_k() == 2) { return 10; }
    k = AstNodes[nid].kind;
    if k == 6 { return 11; } else if nid == 5 { k = AstNodes[nid].kind; }
    if k == 6 { return 12; }
    while nid == 9 { if nid == 9 { break; } nid = 9; }
    new_node(200, 0)
}
AX
awk -f bootstrap/numbers.awk "$out/good.ax" > "$out/log" || { cat "$out/log" >&2; exit 1; }

# check_mistake NAME MESSAGE < function
check_mistake() {
    { cat "$out/good.ax"; cat; } > "$out/$1.ax"
    status=0
    awk -f bootstrap/numbers.awk "$out/$1.ax" > "$out/$1.log" || status=$?
    if [ "$status" -ne 1 ] || [ "$(wc -l < "$out/$1.log")" -ne 1 ] || ! grep -Fq "$2" "$out/$1.log"; then
        printf 'numbers %s: expected exit 1 and only "%s", got exit %s\n' "$1" "$2" "$status" >&2
        cat "$out/$1.log" >&2
        exit 1
    fi
    printf 'PASS numbers finds %s\n' "$1"
}

check_mistake branch_after_return '`k == 200` is never true' <<'AX'
fn bad(k: u64) -> u64 {
    if k == 6 || k == 200 { return 1; }
    let other = k + 1;
    if k == 200 { return 2; }
    other
}
AX
check_mistake branch_in_chain '`k == 200` is never true' <<'AX'
fn bad(k: u64) -> u64 {
    if k == 200 { 1 } else if k == 6 { 2 } else if k == 200 { 3 } else { 4 }
}
AX
check_mistake branch_with_condition '`AstNodes[nid].kind == 200` is never true' <<'AX'
fn bad(nid: u64) -> u64 {
    if AstNodes[nid].kind == 200 { return 1; }
    if nid == 1 && (AstNodes[nid].kind == 200 || nid == 2) { return 2; }
    3
}
AX
check_mistake alternative '`k == 200` is never true' <<'AX'
fn bad(k: u64) -> bool {
    if k == 200 || k == 6 || k == 200 { return true; }
    false
}
AX
check_mistake duplicate_node 'node number 200 is also registered' <<'AX'
fn more() { construct(200, "another node", true); }
AX
check_mistake duplicate_token 'token number 32 is also registered' <<'AX'
fn more() { word("open", 32); }
AX
check_mistake lexer_token 'token number 32 is also registered' <<'AX'
fn lex() { add_token(32, 0, 0); }
AX
check_mistake duplicate_type 'type number 10 is also registered' <<'AX'
fn more() { let _t = Types.insert("Other", 10, true); }
AX
check_mistake unknown_node 'node number 201 is not registered' <<'AX'
fn bad(nid: u64) -> bool { let k = AstNodes[nid].kind; k != 201 }
AX
check_mistake unknown_new_node 'node number 202 is not registered' <<'AX'
fn bad() -> u64 { let mut kind: u64 = 6; if peek_k() == 2 { kind = 202; } new_node(kind, 0) }
AX
check_mistake unknown_token 'token number 33 is not registered' <<'AX'
fn bad() -> bool { eat(33) }
AX
