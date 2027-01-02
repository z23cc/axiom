#!/bin/sh
# Packages a standalone, zero-Rust, zero-LLVM Axiom toolchain archive:
#   dist/axiomc-<os>-<arch>.tar.gz
# Contains:
#   bin/axiomc          (single native self-hosted compiler, LSP, MCP & CLI binary)
#   lib/libaxiom_rt.a   (prebuilt static C runtime archive: axiom_core + ax_bytes_hw)
#   stdlib/*.ax         (Axiom standard library modules)
#   README.txt          (quickstart guide)
#
# Usage:
#   sh scripts/package-axiomc.sh [output_dir]
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT_DIR="${1:-$ROOT/dist}"

OS=$(uname -s | tr '[:upper:]' '[:lower:]')
ARCH=$(uname -m)
case "$ARCH" in
    arm64|aarch64) ARCH="arm64" ;;
    x86_64|amd64)  ARCH="x86_64" ;;
esac

BIN="$ROOT/target/bootstrap/axiomc-native"
RT_CORE="$ROOT/target/bootstrap/runtime/axiom_core.o"
RT_BYTES="$ROOT/target/bootstrap/runtime/ax_bytes_hw.o"
RT_TENSOR="$ROOT/target/bootstrap/runtime/ax_tensor.o"

if [ ! -x "$BIN" ] || [ ! -f "$RT_CORE" ] || [ ! -f "$RT_BYTES" ] || [ ! -f "$RT_TENSOR" ]; then
    echo "[package-axiomc] Building native self-hosted compiler & runtime objects..." >&2
    sh "$ROOT/bootstrap/rebuild-asm.sh" >&2
fi

PKG_NAME="axiomc-${OS}-${ARCH}"
STAGE="$OUT_DIR/$PKG_NAME"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/lib" "$STAGE/stdlib"

cp -f "$BIN" "$STAGE/bin/axiomc"
chmod 0755 "$STAGE/bin/axiomc"
if [ "$OS" = "darwin" ] && command -v libtool >/dev/null 2>&1; then
    libtool -static -o "$STAGE/lib/libaxiom_rt.a" "$RT_CORE" "$RT_BYTES" "$RT_TENSOR"
else
    ar rcs "$STAGE/lib/libaxiom_rt.a" "$RT_CORE" "$RT_BYTES" "$RT_TENSOR"
fi
cp -f "$ROOT"/src/stdlib/*.ax "$STAGE/stdlib/"

cat > "$STAGE/README.txt" <<'EOF'
Axiom Standalone Native Toolchain (Zero Rust, Zero LLVM, Zero External Assembler)

Quickstart:
  export PATH="$PWD/bin:$PATH"
  axiomc primer
  axiomc init hello
  axiomc test hello/src/main.ax
  axiomc run  hello/src/main.ax
  axiomc build hello/src/main.ax -o hello_bin
  axiomc explain SIGN_MISMATCH
  axiomc mcp
  axiomc lsp

Contents:
  bin/axiomc        Self-hosted native compiler, Z3 verifier, formatter, LSP & 12-tool MCP server
  lib/libaxiom_rt.a Prebuilt static runtime archive (linked automatically by `axiomc build/run/test`)
  stdlib/*.ax       Axiom standard library modules
EOF

mkdir -p "$OUT_DIR"
TARBALL="$OUT_DIR/${PKG_NAME}.tar.gz"
tar -C "$OUT_DIR" -czf "$TARBALL" "$PKG_NAME"

# Verify the unpacked standalone bundle works completely outside the repository!
VERIFY_DIR="/tmp/ax_pkg_verify_$$"
rm -rf "$VERIFY_DIR"
mkdir -p "$VERIFY_DIR"
tar -C "$VERIFY_DIR" -xzf "$TARBALL"
VBIN="$VERIFY_DIR/$PKG_NAME/bin/axiomc"
cat > "$VERIFY_DIR/smoke.ax" <<'AX'
module smoke
import std_collections;
fn main() -> u64 uses { Console } {
    let mut h = MinHeap.new();
    h.push(30);
    h.push(10);
    h.push(20);
    let top = h.pop().unwrap_or(0);
    Console.print(f"pkg-ok top={top}");
    top
}
AX
(cd "$VERIFY_DIR" && "$VBIN" primer >/dev/null && "$VBIN" explain SIGN_MISMATCH >/dev/null && "$VBIN" run "$VERIFY_DIR/smoke.ax" | grep -q "pkg-ok top=10")
rm -rf "$VERIFY_DIR"

echo "[package-axiomc] OK: $TARBALL ($(wc -c < "$TARBALL" | tr -d ' ') bytes, verified standalone outside repo)"
