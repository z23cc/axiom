#!/bin/sh
# From the repository root: bootstrap/tests/pure.sh /absolute/path/to/axiomc
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -x "$1" ]; then
    echo "usage: $0 ABS_COMPILER" >&2
    exit 1
fi
compiler=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() {
    name=$1
    expected=$2
    pattern=$3
    cat > "$work/demo.ax"
    status=0
    output=$("$compiler" --verify-only "$work/demo.ax" 2>&1) || status=$?
    if [ "$status" -ne "$expected" ] || ! printf '%s\n' "$output" | grep -Eq "$pattern"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n%s\n' \
            "$name" "$expected" "$pattern" "$status" "$output" >&2
        exit 1
    fi
}

check local_mut 0 'VERIFY OK .*modules: 1 ' <<'AX'
pure module demo
fn main() -> u64 uses {} {
    let mut x = 40;
    x += 2;
    let mut v: Vec<u64> = [];
    v.push(x);
    v[0]
}
AX

# A nonempty declaration alone violates purity, even if the body needs no effects.
check function_uses 3 'error: demo:2:[0-9]+: .*pure' <<'AX'
pure module demo
fn main() -> u64 uses { Console } { 1 }
AX

check method_uses 3 'error: demo:4:[0-9]+: .*pure' <<'AX'
pure module demo
trait Show { fn show(self) -> u64; }
impl Show for u64 {
    fn show(self) -> u64 uses { Console } { 1 }
}
fn main() -> u64 { 1 }
AX

for prefix in '' 'pure '; do
    check "${prefix}missing_uses" 3 "error: demo:2:[0-9]+: \`Console\` needs an effect" <<AX
${prefix}module demo
fn main() -> u64 { Console.print(7); 1 }
AX
done

# Purity belongs to the defining module, even when both kinds are loaded.
cat > "$work/helpers.ax" <<'AX'
module helpers
pub fn answer() -> u64 { 42 }
pub fn count() -> u64 uses { Io } { Io.argc() }
AX

check pure_importer 0 'VERIFY OK .*modules: 2 ' <<'AX'
pure module demo
import helpers;
fn main() -> u64 { answer() }
AX

check imported_effect 3 "error: demo:3:[0-9]+: \`count\` needs an effect" <<'AX'
pure module demo
import helpers;
fn main() -> u64 { count() }
AX

cat > "$work/helpers.ax" <<'AX'
pure module helpers
pub fn answer() -> u64 { 42 }
AX

check ordinary_importer 0 'VERIFY OK .*modules: 2 ' <<'AX'
module demo
import helpers;
fn main() -> u64 uses { Console } { Console.print(answer()); 1 }
AX

cat >> "$work/helpers.ax" <<'AX'
fn count() -> u64 uses { Io } { Io.argc() }
AX

check imported_pure_violation 3 'error: helpers:3:[0-9]+: .*pure' <<'AX'
module demo
import helpers;
fn main() -> u64 { answer() }
AX

echo 'pure module checks passed'
