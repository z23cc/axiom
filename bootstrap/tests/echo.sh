#!/bin/sh
# Run from the repository root. Serves real loopback clients with examples/reactor/echo.ax.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/echo.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-echo.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

"$compiler" --llvm examples/reactor/echo.ax "$out/echo.ll"
set -- "$out/echo.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c runtime/ax_net.c -o "$out/echo"
case $(uname -s) in
    Darwin) set -- "$@" -Wl,-dead_strip ;;
    Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
esac
clang -O1 -Wno-override-module "$@"

# The server prints its port and stops by itself after five seconds.
python3 - "$out/echo" <<'PY'
import re
import socket
import subprocess
import sys
import time

log = sys.argv[1] + ".log"
with open(log, "w") as stdout:
    server = subprocess.Popen([sys.argv[1], "5000"], stdout=stdout)
try:
    port = None
    deadline = time.time() + 10
    while port is None and time.time() < deadline:
        port = re.search(r"port (\d+)", open(log).read())
        time.sleep(0.05)
    if port is None:
        sys.exit("the server did not print its port")
    address = ("127.0.0.1", int(port[1]))
    big = b"x" * 3000
    for sent, want in [(b"hello", b"hello"), ("é😀".encode(), "é😀".encode()), (b"a\0b", b"text only\n"), (big, big)]:
        with socket.create_connection(address, 5) as client:
            client.settimeout(5)
            client.sendall(sent)
            got = b""
            try:
                while part := client.recv(65536):
                    got += part
            except ConnectionResetError:
                pass
        if got != want:
            sys.exit(f"sent {sent[:20]!r}, expected {want[:20]!r}, got {got[:20]!r}")
    if server.wait(20) != 0:
        sys.exit(f"the server exited with {server.returncode}")
finally:
    server.kill()
if not open(log).read().endswith("[Axiom Stage-1 Native] 0\n"):
    sys.exit("the server reported a failure")
PY
echo 'PASS echo server over loopback TCP'
