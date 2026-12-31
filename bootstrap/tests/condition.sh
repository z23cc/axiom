#!/bin/sh
set -eu

compiler=${1:?usage: sh bootstrap/tests/condition.sh ABS_COMPILER}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' 0
src=$tmp/condition.ax

verify() {
    status=0
    output=$("$compiler" --verify-only "$src" 2>&1) || status=$?
    case "$2:$status:$output" in
        proven:0:*'Z3 Formal Verification: PROVEN functions: 1'*) return ;;
        counterexample:5:*'Proof FAILED (counterexample found)'*) return ;;
        rejected:[23]:*'[axiomc-self] error:'*) return ;;
    esac
    printf '%s: expected %s, got exit %s\n%s\n' "$1" "$2" "$status" "$output" >&2
    exit 1
}

# Keep the body in the existing statement subset to isolate the contract in pure_core.ax.
postcondition() {
    cat >"$src" <<AX
module condition

fn remaining(available: u64, requested: u64) -> u64
    ensures |r| { $3 }
{
    if requested <= available { return available - requested; }
    available
}

fn main() -> u64 { remaining(50, 8) }
AX
    verify "$1" "$2"
}

postcondition guarded_then proven \
    'if requested <= available { r == available - requested } else { r == available }'
postcondition guarded_else proven \
    'if requested > available { r == available } else { r == available - requested }'
postcondition wrong_then counterexample \
    'if requested <= available { r == available } else { r == available }'
postcondition wrong_else counterexample \
    'if requested <= available { r == available - requested } else { r == 0 }'

# These predicates hold over mathematical integers. Only the u64 underflow can fail.
postcondition unsafe_then counterexample \
    'if requested > available { available - requested <= available } else { true }'
postcondition unsafe_else counterexample \
    'if requested <= available { true } else { available - requested <= available }'
postcondition unsafe_guard counterexample \
    'if available - requested == 0 { true } else { true }'

cat >"$src" <<'AX'
module condition
fn selected(x: u64, flag: bool) -> u64
    requires { if flag { x == 1 } else { x == 2 } }
    ensures |r| { (flag && r == 1) || (!flag && r == 2) }
{ x }
fn main() -> u64 { 0 }
AX
verify precondition proven

postcondition non_boolean_guard rejected \
    'if requested { true } else { false }'
postcondition non_boolean_arm rejected \
    'if requested <= available { r } else { true }'
postcondition call_in_dead_arm rejected \
    'if true { r <= available } else { remaining(1, 0) == 1 }'

cat >"$src" <<'AX'
module condition
fn main() -> u64 ensures |r| { r == 1 } {
    let result = if true { true } else { false };
    if result { return 1; }
    0
}
AX
verify runtime_expression proven
