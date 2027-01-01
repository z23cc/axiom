#!/bin/sh
# Run from the repository root. Serves real loopback clients with examples/resp_kv/server.ax.
# Set AXIOM to send the same bytes to the server that the Rust CLI builds.
set -eu
if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/resp.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-resp.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    pattern=$2
    shift 2
    status=0
    "$@" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$expected" ] || ! grep -Eq "$pattern" "$out/log"; then
        printf '%s: expected exit %s and /%s/, got exit %s\n' "$*" "$expected" "$pattern" "$status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}

# Each function with a contract in core.ax has a proof. Its loops and steps have no other.
contracts=$(grep -c '^    ensures ' examples/resp_kv/core.ax)
expect 0 "PROVEN functions: $contracts\$" "$compiler" --llvm examples/resp_kv/server.ax "$out/server.ll"

# core NAME SED_SCRIPT: one changed contract or body of core.ax must lose its proof.
core() {
    { echo 'module core_proof'
      sed -n "/^fn $1(/,/^}/p" examples/resp_kv/core.ax | sed "$2"
      echo 'fn main() -> u64 { 0 }'; } > "$out/$1.ax"
    if [ "$2" = '' ]; then
        expect 0 'PROVEN functions: 1$' "$compiler" --verify-only "$out/$1.ax"
        return
    fi
    if cmp -s "$out/$1.ax" "$out/$1.good"; then echo "$1: nothing changed by $2" >&2; exit 1; fi
    expect 5 "Proof FAILED .*\`$1\`" "$compiler" --verify-only "$out/$1.ax"
    if [ -n "${AXIOM:-}" ]; then expect 2 'Proof Failed|violated|overflow' "$AXIOM" check "$out/$1.ax"; fi
}
for name in payload_fits append_digit append_negative_digit block_size; do
    core "$name" ''
    cp "$out/$name.ax" "$out/$name.good"
done
core append_negative_digit 's/n >= -922337203685477580,/n >= -922337203685477581,/'
core append_negative_digit 's/digit <= 8 }/digit <= 9 }/'
core append_negative_digit 's/, n > -922337203685477580 || digit <= 8//'
core append_negative_digit 's/n <= 0, //'
core append_negative_digit 's/digit >= 0, //'
core append_negative_digit 's/r == n \* 10 - digit/r == n * 10 + digit/'
core append_negative_digit 's/^    n \* 10 - digit/    n * 11 - digit/'
core append_digit 's/r <= 10485769/r <= 10485768/'
core append_digit 's/n <= 1048576,/n <= 1048577,/'
core payload_fits 's/have - start >= 2 \&\& /have - start >= 1 \&\& /'
core payload_fits 's/^    start <= have \&\& /    /'
core payload_fits 's/len <= have - start - 2/len < have - start - 2/'
core block_size 's/r <= 2097152/r <= 2097151/'
core block_size 's/, size <= 2097152 }/ }/'
core block_size 's/size = size \* 2;/size = size * 3;/'
core block_size 's/len <= 1048576 }/len <= 2097153 }/'

# Products at both ends of i64.
product() {
    printf 'module product\nfn f(x: i64) -> i64 requires { %s } ensures |r| { %s } { %s }\nfn main() -> u64 { 0 }\n' \
        "$2" "$3" "$4" > "$out/product.ax"
    if [ "$1" = good ]; then
        expect 0 'PROVEN functions: 1$' "$compiler" --verify-only "$out/product.ax"
        if [ -n "${AXIOM:-}" ]; then expect 0 'Proven' "$AXIOM" check "$out/product.ax"; fi
    else
        expect 5 'Proof FAILED|UNPROVEN' "$compiler" --verify-only "$out/product.ax"
        if [ -n "${AXIOM:-}" ]; then expect 2 'overflow|violated' "$AXIOM" check "$out/product.ax"; fi
    fi
}
product good 'x >= -4611686018427387904, x <= 4611686018427387903' 'r == x + x' 'x * 2'
product bad 'x >= -4611686018427387905, x <= 4611686018427387903' 'r == x + x' 'x * 2'
product bad 'x >= -4611686018427387904, x <= 4611686018427387904' 'r == x + x' 'x * 2'
product good 'x > I64.MIN' 'r == 0 - x' 'x * (-1)'
product bad 'x >= I64.MIN' 'r <= 0 || r > 0' 'x * (-1)'
product good 'x == I64.MIN' 'r == x' 'x * 1'
product bad 'x == I64.MIN' 'r > 0' 'x * 1'
product bad 'x >= -3, x <= 3' 'r >= 0' 'x * 3'
product good 'x >= -3, x <= 3' 'r >= -9, r <= 9' 'x * 3'
product bad 'x >= -3, x <= 3' 'r >= -8, r <= 9' 'x * 3'
# The product leaves the range even though the sum does not.
product bad 'x == I64.MIN' 'r == x' 'x * 2 - x'

# Without a contract, the same product ends the program.
cat > "$out/fault.ax" <<'AX'
module fault
fn scale(x: i64) -> i64 { x * 2 }
fn main() -> i64 { scale(I64.MIN) }
AX

link() {
    program=$1
    set -- "$out/$1.ll" runtime/axiom_core.c runtime/ax_bytes_hw.c runtime/ax_net.c -o "$out/$1"
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module "$@"
}
"$compiler" --llvm "$out/fault.ax" "$out/fault.ll" > "$out/log"
link fault
if "$out/fault" > "$out/log" 2>&1; then echo 'I64.MIN * 2 did not fault' >&2; exit 1; fi
link server

# A map reads its key from the buffer, unless a later argument changes the buffer first.
cat > "$out/keys.ax" <<'AX'
module keys

struct Index { seen: Map<str, u64>, key: StrBuf }

impl Index {
    fn load(mut self, text: str) -> u64 { self.key.clear(); self.key.push_str(text); 9 }
    fn both(mut self) -> u64 { self.seen.get_or(self.key.as_str(), self.load("other")) }
}

fn main() -> u64 uses { Console } {
    let mut x = new Index { seen: Map<str, u64>.new(), key: StrBuf.new() };
    Console.print(x.load("first"));
    x.seen.set(x.key.as_str(), 1);
    Console.print(x.load("other"), x.seen.has("first"), x.seen.has(x.key.as_str()));
    x.seen.set(x.key.as_str(), 2);
    Console.print(x.load("first"), x.both(), x.seen.get(x.key.as_str()), x.both());
    Console.print(Str.eq(x.key.as_str(), "other"), Str.len(x.key.as_str()), Str.byte_at(x.key.as_str(), 4));
    let kept = x.key.as_str();
    Console.print(x.load("changed"), kept, x.key.as_str());
    x.seen.remove("first");
    x.seen.len()
}
AX
"$compiler" --llvm "$out/keys.ax" "$out/keys.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
link keys
"$out/keys" > "$out/actual"
cat > "$out/expected" <<'TRACE'
9
9 true false
9 1 2 2
true 5 114
9 other changed
[Axiom Stage-1 Native] 1
TRACE
diff -u "$out/expected" "$out/actual"
if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build "$out/keys.ax" --target native --no-cache -o "$out/rust" > "$out/log" 2>&1 || { cat "$out/log" >&2; exit 1; }
    "$out/rust" | sed '$s/^\[Axiom Native\]/[Axiom Stage-1 Native]/' > "$out/reference"
    diff -u "$out/expected" "$out/reference"
fi

# Nothing proves the loops of a test, so a wrong measure there must not pass.
cat > "$out/measure.ax" <<'AX'
module measure
test "counts" { let mut i: u64 = 0; while i < 3 decreases { i } { i = i + 1; } assert_eq(i, 3); }
fn main() -> u64 { 0 }
AX
expect 3 '`decreases` in a test' "$compiler" --verify-only "$out/measure.ax"

# Both kinds of loops run their body again, so neither can consume an outer buffer.
for loop in 'for i in 0..2' 'while true'; do
    printf 'module again\nimport std_bytes;\nfn main() -> u64 { let mut b = Bytes.new(); %s { let t = b.into_utf8(); } 0 }\n' \
        "$loop" > "$out/again.ax"
    expect 3 'consuming an outer variable in a loop' "$compiler" --verify-only "$out/again.ax"
    if [ -n "${AXIOM:-}" ]; then expect 2 'AFFINE_USE_AFTER_MOVE' "$AXIOM" check "$out/again.ax"; fi
done

if [ -n "${AXIOM:-}" ]; then
    "$AXIOM" build examples/resp_kv/server.ax --target native --no-cache -o "$out/rust" > "$out/log" 2>&1 ||
        { cat "$out/log" >&2; exit 1; }
fi

cat > "$out/drive.py" <<'PY'
import os
import random
import re
import signal
import socket
import subprocess
import sys
import time


def frame(*words):
    words = [w if isinstance(w, bytes) else str(w).encode() for w in words]
    return b"*%d\r\n" % len(words) + b"".join(b"$%d\r\n%s\r\n" % (len(w), w) for w in words)


def bulk(value):
    return b"$-1\r\n" if value is None else b"$%d\r\n%s\r\n" % (len(value), value)


PONG, OK = b"+PONG\r\n", b"+OK\r\n"
COUNT = b"-ERR wrong number of arguments\r\n"
NOT_INT = b"-ERR value is not an integer or out of range\r\n"
OVERFLOW = b"-ERR increment or decrement would overflow\r\n"


def broken(reason):
    return b"-ERR Protocol error: " + reason + b"\r\n"


def number(n):
    return b":%d\r\n" % n


MIN, MAX = -(2**63), 2**63 - 1
RAW = bytes(range(1, 256))
BIG = b"v" * (1 << 20)

# (what, pieces to send, the whole reply, whether the server hangs up)
CASES = [
    ("ping", [frame("PING")], PONG, False),
    ("ping text", [frame("pInG", "hi there")], bulk(b"hi there"), False),
    ("echo", [frame("echo", RAW)], bulk(RAW), False),
    ("get nothing", [frame("GET", "none")], bulk(None), False),
    ("set and get", [frame("SET", "k", "v"), frame("GET", "k")], OK + bulk(b"v"), False),
    ("empty value", [frame("SET", "k", ""), frame("GET", "k")], OK + bulk(b""), False),
    ("empty key", [frame("SET", "", "e"), frame("GET", "")], OK + bulk(b"e"), False),
    ("binary", [frame("SET", RAW, RAW[::-1]), frame("GET", RAW)], OK + bulk(RAW[::-1]), False),
    ("CRLF in a value", [frame("SET", "a\r\nb", "\r\n$3\r\n"), frame("GET", "a\r\nb")], OK + bulk(b"\r\n$3\r\n"), False),
    ("text", [frame("SET", "é", "日本😀"), frame("GET", "é")], OK + bulk("日本😀".encode()), False),
    ("broken text", [frame("SET", "t", b"\xe6\x97"), frame("GET", "t")], OK + bulk(b"\xe6\x97"), False),
    ("sizes", [frame("SET", "s", b"x" * n) + frame("GET", "s") for n in (15, 16, 17, 4096, 4097, 3)],
     b"".join(OK + bulk(b"x" * n) for n in (15, 16, 17, 4096, 4097, 3)), False),
    ("largest value", [frame("SET", "big", BIG), frame("GET", "big")], OK + bulk(BIG), False),
    ("counts", [frame("EXISTS", "k", "none", "k"), frame("DEL", "k", "none", "k"), frame("EXISTS", "k")],
     number(2) + number(1) + number(0), False),
    ("the other keys", [frame("DEL", "", RAW, "a\r\nb", "é", "t", "s", "big"), frame("DBSIZE")], number(7) + number(0), False),
    ("counter", [frame("INCR", "n"), frame("INCR", "n"), frame("DECR", "n"), frame("DECR", "n"), frame("DECR", "n"), frame("GET", "n")],
     number(1) + number(2) + number(1) + number(0) + number(-1) + bulk(b"-1"), False),
    ("top", [frame("SET", "n", MAX - 1), frame("INCR", "n"), frame("INCR", "n"), frame("GET", "n"), frame("DECR", "n")],
     OK + number(MAX) + OVERFLOW + bulk(b"%d" % MAX) + number(MAX - 1), False),
    ("bottom", [frame("SET", "n", MIN + 1), frame("DECR", "n"), frame("DECR", "n"), frame("GET", "n"), frame("INCR", "n")],
     OK + number(MIN) + OVERFLOW + bulk(b"%d" % MIN) + number(MIN + 1), False),
    ("not integers", [frame("SET", "n", v) + frame("INCR", "n") for v in
                      (MAX + 1, MIN - 1, "", "-", "+1", "01", "-0", "1 ", "1a", "9" * 30, RAW)],
     (OK + NOT_INT) * 11, False),
    ("zero", [frame("SET", "n", 0), frame("DECR", "n"), frame("INCR", "n")], OK + number(-1) + number(0), False),
    ("argument counts", [frame("GET"), frame("SET", "k"), frame("SET", "k", "v", "EX"), frame("DEL"), frame("EXISTS"),
                         frame("INCR", "a", "b"), frame("DBSIZE", "x"), frame("PING", "a", "b"), frame("FLUSHALL"), frame("TOOLONGNAME")],
     COUNT * 2 + b"-ERR syntax error\r\n" + COUNT * 5 + b"-ERR unknown command\r\n" * 2, False),
    ("no words", [b"*0\r\n\r\n\n" + frame("PING")], PONG, False),
    ("words in a line", [b"set  line\tvalue\r\nget line\ndel line\r\n"], OK + bulk(b"value") + number(1), False),
    ("a pipeline", [frame("PING") * 5000 + frame("DBSIZE")], PONG * 5000 + number(1), False),
    ("large replies", [frame("SET", "r", b"r" * 100000) + frame("GET", "r") * 20 + frame("DEL", "r")],
     OK + bulk(b"r" * 100000) * 20 + number(1), False),
    ("one byte at a time", [bytes([b]) for b in frame("SET", "slow", "a\r\nb") + frame("GET", "slow") + frame("DEL", "slow")],
     OK + bulk(b"a\r\nb") + number(1), False),
    ("no dollar", [frame("PING") + b"*1\r\nPING\r\n"], PONG + broken(b"expected '$'"), True),
    ("letters in a length", [b"*x\r\n"], broken(b"invalid length"), True),
    ("negative length", [b"*1\r\n$-1\r\n"], broken(b"invalid length"), True),
    ("too many words", [b"*1025\r\n"], broken(b"invalid length"), True),
    ("huge length", [b"*1\r\n$99999999999999999999999\r\n"], broken(b"invalid length"), True),
    ("a value over the limit", [b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1048577\r\n"], broken(b"invalid length"), True),
    ("no CR LF after a value", [b"*1\r\n$4\r\nPINGxx"], broken(b"expected CRLF after bulk"), True),
    ("CR without LF", [b"*1\rx"], broken(b"invalid length"), True),
    ("a frame over the limit", [frame("DEL", BIG, BIG, "x")], broken(b"too big request"), True),
    ("the server goes on", [frame("PING") + frame("DBSIZE")], PONG + number(1), False),
]


class Server:
    def __init__(self, path, *args):
        self.log = path + ".log"
        with open(self.log, "wb") as stdout:
            self.process = subprocess.Popen([path, "0", *args], stdout=stdout)
        deadline = time.time() + 10
        found = None
        while found is None and time.time() < deadline:
            time.sleep(0.02)
            found = re.search(rb"port (\d+)", open(self.log, "rb").read())
        if found is None:
            self.process.kill()
            sys.exit("the server did not print its port")
        self.address = ("127.0.0.1", int(found[1]))

    def connect(self):
        client = socket.create_connection(self.address, 10)
        client.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        client.settimeout(10)
        return client

    def resident(self):
        return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(self.process.pid)]))


def receive(client, size):
    got = b""
    while len(got) < size:
        part = client.recv(1 << 20)
        if not part:
            break
        got += part
    return got


def exchange(server, pieces, size, closes):
    with server.connect() as client:
        for piece in pieces:
            client.sendall(piece)
            if len(pieces) > 20:
                time.sleep(0.0005)
        got = b""
        try:
            got = receive(client, size + 1 if closes else size)
            if not closes:
                # An extra reply would be in front of this one.
                client.sendall(frame("ECHO", "end"))
                got += receive(client, 9)
        except (ConnectionResetError, BrokenPipeError):
            pass
        return got


def run(path):
    server = Server(path)
    try:
        for what, pieces, want, closes in CASES:
            got = exchange(server, pieces, len(want), closes)
            if got != want + (b"" if closes else bulk(b"end")):
                sys.exit(f"{path}: {what}: expected {want[:80]!r} ({len(want)}), got {got[:80]!r} ({len(got)})")
        # Another client sees the data, and a request can arrive in any pieces.
        rng = random.Random(7)
        store, sent, want = {}, [], []
        for _ in range(3000):
            key = b"key%d" % rng.randrange(60)
            action = rng.randrange(6)
            if action < 2:
                store[key] = rng.randbytes(rng.choice((0, 5, 16, 40, 700))).replace(b"\0", b"-")
                sent.append(frame("SET", key, store[key])); want.append(OK)
            elif action == 2:
                sent.append(frame("GET", key)); want.append(bulk(store.get(key)))
            elif action == 3:
                sent.append(frame("DEL", key)); want.append(number(int(store.pop(key, None) is not None)))
            elif action == 4:
                sent.append(frame("EXISTS", key)); want.append(number(int(key in store)))
            else:
                store[key] = b"%d" % rng.randrange(MIN + 1, MAX - 1)
                step = rng.choice((1, -1))
                sent.append(frame("SET", key, store[key]) + frame("INCR" if step > 0 else "DECR", key))
                store[key] = b"%d" % (int(store[key]) + step)
                want.append(OK + b":" + store[key] + b"\r\n")
        data, want = b"".join(sent), b"".join(want)
        pieces, at = [], 0
        while at < len(data):
            size = rng.choice((1, 7, 100, 5000, 60000))
            pieces.append(data[at:at + size])
            at += size
        if exchange(server, pieces, len(want), False) != want + bulk(b"end"):
            sys.exit(f"{path}: the random commands have another reply")
        exchange(server, [frame("DEL", *store)], len(number(len(store))), False)
        memory(path, server)
        with server.connect() as client:
            client.sendall(frame("PING"))
            receive(client, len(PONG))
            server.process.send_signal(signal.SIGTERM)
            if server.process.wait(20) != 0:
                sys.exit(f"{path}: exit {server.process.returncode} after SIGTERM")
        served = open(server.log, "rb").read().split()[-1]
    finally:
        server.process.kill()
    # The server also stops by itself after a number of commands, and reports it.
    server = Server(path, "3")
    try:
        if exchange(server, [frame("PING") * 3], len(PONG) * 3, True) != PONG * 3 or server.process.wait(20) != 0:
            sys.exit(f"{path}: no clean end after three commands")
        if open(server.log, "rb").read().split()[-1] != b"3":
            sys.exit(f"{path}: another count than three commands")
    finally:
        server.process.kill()
    return served


# Values of all block sizes come and go under new keys. The store reuses their space.
def memory(path, server):
    sizes = []
    with server.connect() as client:
        for turn in range(24):
            for start in range(0, 4000, 100):
                keys = [b"turn%d.%d" % (turn, start + i) for i in range(100)]
                sent = b"".join(frame("SET", k, b"\xe9" * (i * 37 % 3000)) + frame("GET", k) for i, k in enumerate(keys))
                sent += frame("INCR", "count") + frame("DEL", *keys)
                want = b"".join(OK + bulk(b"\xe9" * (i * 37 % 3000)) for i in range(100))
                want += number(turn * 40 + start // 100 + 1) + number(100)
                client.sendall(sent)
                if receive(client, len(want)) != want:
                    sys.exit(f"{path}: another reply in turn {turn}")
            sizes.append(server.resident())
    # 16 bytes for each command would add more than 4 MiB.
    if max(sizes[8:]) > sizes[3] + 1024:
        sys.exit(f"{path}: resident memory keeps growing: {sizes} KiB")
    print(f"{os.path.basename(path)}: resident memory {sizes[0]} to {sizes[-1]} KiB")


served = {run(path) for path in sys.argv[1:]}
if len(served) != 1:
    sys.exit(f"the servers counted other numbers of commands: {served}")
PY
set -- "$out/server"
if [ -n "${AXIOM:-}" ]; then set -- "$@" "$out/rust"; fi
python3 "$out/drive.py" "$@"
echo 'PASS RESP server over loopback TCP, its contracts and i64 products'
