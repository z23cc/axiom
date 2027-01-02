#!/bin/sh
# Regenerate all three pure-assembly Stage-0 seeds (`axiomc-darwin-arm64.s`,
# `axiomc-linux-x86_64.s`, and `axiomc-linux-arm64.s`) from the current verified
# self-hosted compiler and refresh `bootstrap/seed/SHA256SUMS`.
set -eu
cd "$(dirname "$0")/.."

BIN="target/bootstrap/axiomc-native"
if [ ! -x "$BIN" ]; then
    sh bootstrap/rebuild-asm.sh --fast
fi

work=$(mktemp -d "$PWD/target/bootstrap/seed-refresh.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

"$BIN" --asm-arm64 bootstrap/axiomc_self.ax "$work/axiomc-darwin-arm64.s"
"$BIN" --asm-x86_64 bootstrap/axiomc_self.ax "$work/axiomc-linux-x86_64.s"
"$BIN" --asm-linux-arm64 bootstrap/axiomc_self.ax "$work/axiomc-linux-arm64.s"

mv -f "$work/axiomc-darwin-arm64.s" bootstrap/seed/axiomc-darwin-arm64.s
mv -f "$work/axiomc-linux-x86_64.s" bootstrap/seed/axiomc-linux-x86_64.s
mv -f "$work/axiomc-linux-arm64.s" bootstrap/seed/axiomc-linux-arm64.s

if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 bootstrap/seed/axiomc-darwin-arm64.s bootstrap/seed/axiomc-linux-x86_64.s bootstrap/seed/axiomc-linux-arm64.s > bootstrap/seed/SHA256SUMS
else
    sha256sum bootstrap/seed/axiomc-darwin-arm64.s bootstrap/seed/axiomc-linux-x86_64.s bootstrap/seed/axiomc-linux-arm64.s > bootstrap/seed/SHA256SUMS
fi

# Prove the newly written assembly seeds converge bit-for-bit on this host.
sh bootstrap/rebuild-asm.sh --fast
echo "Updated pure-assembly seeds and verified 3-stage fixed point:"
cat bootstrap/seed/SHA256SUMS
