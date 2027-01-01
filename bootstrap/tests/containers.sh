#!/bin/sh
# Run from the repository root. Set AXIOM to compare with the Rust CLI too.
set -eu

if [ "$#" -ne 1 ] || [ "${1#/}" = "$1" ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo 'Usage: sh bootstrap/tests/containers.sh ABS_COMPILER' >&2
    exit 2
fi
compiler=$1
out=$(mktemp -d "${TMPDIR:-/tmp}/axiom-containers.XXXXXXXX")
trap 'rm -rf "$out"' 0
trap 'exit 1' HUP INT TERM

# examples/resp_kv/core.ax without `match`, contracts and Option<i64>.
cat > "$out/kv.ax" <<'AX'
module kv
import std_bytes;

fn max_args() -> u64 { 1024 }
fn max_bulk() -> u64 { 1048576 }
fn max_frame() -> u64 { 2097152 }

fn reply_limit() -> u64 { 262144 }

fn payload_fits(start: u64, len: u64, have: u64) -> bool
{
    start <= have && have - start >= 2 && len <= have - start - 2
}

fn append_digit(n: u64, digit: u64) -> u64
{
    n * 10 + digit
}

fn block_size(len: u64) -> u64
{
    let mut size = 16;
    while size < len {
        size = size * 2;
    }
    size
}

fn takes(command: u64, argc: u64) -> bool {
    if command == 0 { return true; }
    if command == 1 { return argc <= 2; }
    if command == 9 { return argc == 1; }
    if command == 3 { return argc >= 3; }
    if command == 5 || command == 6 { return argc >= 2; }
    argc == 2
}

pub struct Fed {
    used: u64,
    commands: u64,
    close: bool,
}

pub struct Kv {
    priv index: Map<str, u64>,
    priv starts: Vec<u64>,
    priv sizes: Vec<u64>,
    priv lens: Vec<u64>,
    priv free: Map<u64, u64>,
    priv heap: Vec<u8>,
    priv args: Vec<u64>,
    priv key: StrBuf,
    priv number: u64,
    priv broken: bool,
    priv out: StrBuf,
}

impl Kv {
    pub fn new() -> Kv {
        new Kv {
            index: Map<str, u64>.new(),
            starts: Vec<u64>.new(),
            sizes: Vec<u64>.new(),
            lens: Vec<u64>.new(),
            free: Map<u64, u64>.new(),
            heap: Vec<u8>.new(),
            args: Vec<u64>.new(),
            key: StrBuf.new(),
            number: 0,
            broken: false,
            out: StrBuf.new(),
        }
    }

    pub fn len(self) -> u64 {
        self.index.len()
    }

    pub fn reply(self) -> str {
        self.out.as_str()
    }

    pub fn feed(mut self, input: str, max_commands: u64) -> Fed {
        self.out.clear();
        self.broken = false;
        let len = Str.len(input);
        let have = len;
        let mut used = 0;
        let mut commands = 0;
        while used < len && commands < max_commands && self.out.len() < reply_limit() {
            let end = self.parse(input, used, have);
            let size = if end == 0 { have - used } else { end - used };
            if size > max_frame() && !self.broken { self.reject("too big request"); }
            if end == 0 && have < len && !self.broken { self.reject("zero byte"); }
            if end == 0 || self.broken { break; }
            used = end;
            if self.args.len() > 0 {
                self.execute(input);
                commands = commands + 1;
            }
        }
        new Fed { used, commands, close: self.broken }
    }

    fn parse(mut self, input: str, at: u64, have: u64) -> u64 {
        self.args.clear();
        if Str.byte_at(input, at) != 42 { return self.parse_inline(input, at, have); }
        let mut next = self.header(input, at + 1, have, max_args());
        if next == 0 { return 0; }
        let mut count = self.number;
        while count > 0 {
            if next >= have { return 0; }
            if Str.byte_at(input, next) != 36 { return self.reject("expected '$'"); }
            let start = self.header(input, next + 1, have, max_bulk());
            if start == 0 || !payload_fits(start, self.number, have) { return 0; }
            let end = start + self.number;
            if Str.byte_at(input, end) != 13 || Str.byte_at(input, end + 1) != 10 {
                return self.reject("expected CRLF after bulk");
            }
            self.args.push(start);
            self.args.push(end);
            next = end + 2;
            count = count - 1;
        }
        next
    }

    fn header(mut self, input: str, start: u64, have: u64, limit: u64) -> u64 {
        let mut n = 0;
        let mut i = start;
        while i < have {
            let b = Str.byte_at(input, i);
            if b == 13 && i > start {
                if i + 1 >= have { return 0; }
                if Str.byte_at(input, i + 1) != 10 { return self.reject("invalid length"); }
                self.number = n;
                return i + 2;
            }
            if b < 48 || b > 57 { return self.reject("invalid length"); }
            n = append_digit(n, b - 48);
            if n > limit { return self.reject("invalid length"); }
            i = i + 1;
        }
        0
    }

    fn parse_inline(mut self, input: str, at: u64, have: u64) -> u64 {
        let mut start = at;
        let mut i = at;
        while i < have {
            let b = Str.byte_at(input, i);
            if b == 10 || b == 13 || b == 32 || b == 9 {
                if i > start {
                    if self.args.len() >= max_args() * 2 || i - start > max_bulk() {
                        return self.reject("invalid length");
                    }
                    self.args.push(start);
                    self.args.push(i);
                }
                start = i + 1;
            }
            i = i + 1;
            if b == 10 { return i; }
        }
        0
    }

    fn reject(mut self, reason: str) -> u64 {
        self.out.push_str("-ERR Protocol error: ");
        self.out.push_str(reason);
        self.out.push_str("\r\n");
        self.broken = true;
        0
    }

    fn execute(mut self, input: str) -> unit {
        let argc = self.args.len() / 2;
        let command = self.command(input);
        if !takes(command, argc) {
            self.error("ERR wrong number of arguments");
            return;
        }
        if command == 0 { self.error("ERR unknown command"); }
        if command == 1 { self.ping(input, argc); }
        if command == 2 { self.echo(input); }
        if command == 3 { self.set(input, argc); }
        if command == 4 { self.get(input); }
        if command == 5 { self.delete(input, argc); }
        if command == 6 { self.exists(input, argc); }
        if command == 7 { self.step(input); }
        if command == 9 { self.size(); }
    }

    fn command(self, input: str) -> u64 {
        let mut i = self.args.get(0);
        let end = self.args.get(1);
        if end - i > 6 { return 0; }
        let mut name = 0;
        while i < end {
            let b = Str.byte_at(input, i);
            name = name * 256 + if b >= 97 && b <= 122 { b - 32 } else { b };
            i = i + 1;
        }
        if name == 0x474554 { return 4; }
        if name == 0x534554 { return 3; }
        if name == 0x494E4352 { return 7; }
        if name == 0x44454C { return 5; }
        if name == 0x455849535453 { return 6; }
        if name == 0x50494E47 { return 1; }
        if name == 0x4543484F { return 2; }
        if name == 0x444253495A45 { return 9; }
        0
    }

    fn ping(mut self, input: str, argc: u64) -> unit {
        if argc == 2 { self.echo(input); } else { self.out.push_str("+PONG\r\n"); }
    }

    fn echo(mut self, input: str) -> unit {
        let start = self.args.get(2);
        let end = self.args.get(3);
        self.bulk_header(end - start);
        self.out.push_slice(input, start, end);
        self.out.push_str("\r\n");
    }

    fn set(mut self, input: str, argc: u64) -> unit {
        if argc > 3 {
            self.error("ERR syntax error");
            return;
        }
        let start = self.args.get(4);
        let end = self.args.get(5);
        let slot = self.find(input, 1);
        self.store(slot, input, start, end);
        self.out.push_str("+OK\r\n");
    }

    fn get(mut self, input: str) -> unit {
        let slot = self.find(input, 1);
        if slot == 0 {
            self.out.push_str("$-1\r\n");
            return;
        }
        let start = self.starts.get(slot - 1);
        let len = self.lens.get(slot - 1);
        self.bulk_header(len);
        let mut i = start;
        let mut ascii = true;
        while i < start + len {
            if self.heap.get(i) > 127 { ascii = false; }
            i = i + 1;
        }
        if ascii { self.push_bytes(start, start + len); } else { self.push_text(start, start + len); }
        self.out.push_str("\r\n");
    }

    fn push_bytes(mut self, start: u64, end: u64) -> unit {
        let mut i = start;
        while i < end {
            self.out.push_byte(self.heap.get(i));
            i = i + 1;
        }
    }

    fn push_text(mut self, start: u64, end: u64) -> unit {
        let mut decoded = false;
        arena {
            let mut bytes = Bytes.with_capacity(end - start);
            let mut i = start;
            while i < end {
                bytes.push(self.heap.get(i));
                i = i + 1;
            }
            let text = bytes.into_utf8();
            decoded = text.is_ok();
            self.out.push_str(text.unwrap_or(""));
        }
        if !decoded { self.push_bytes(start, end); }
    }

    fn delete(mut self, input: str, argc: u64) -> unit {
        let mut removed = 0;
        let mut arg = 1;
        while arg < argc {
            let slot = self.find(input, arg);
            if slot != 0 {
                self.release(slot);
                self.index.remove(self.key.as_str());
                removed = removed + 1;
            }
            arg = arg + 1;
        }
        self.integer(removed);
    }

    fn exists(mut self, input: str, argc: u64) -> unit {
        let mut found = 0;
        let mut arg = 1;
        while arg < argc {
            if self.find(input, arg) != 0 { found = found + 1; }
            arg = arg + 1;
        }
        self.integer(found);
    }

    fn size(mut self) -> unit {
        let keys = self.index.len();
        self.integer(keys);
    }

    fn step(mut self, input: str) -> unit {
        let slot = self.find(input, 1);
        let mut value = 0;
        if slot != 0 {
            let start = self.starts.get(slot - 1);
            let mut i = start;
            while i < start + self.lens.get(slot - 1) {
                let b = self.heap.get(i);
                if b < 48 || b > 57 {
                    self.error("ERR value is not an integer or out of range");
                    return;
                }
                value = value * 10 + b - 48;
                i = i + 1;
            }
        }
        arena {
            let mut text = StrBuf.new();
            text.push_u64(value + 1);
            self.store(slot, text.as_str(), 0, text.len());
            self.out.push_byte(58);
            self.out.push_str(text.as_str());
            self.out.push_str("\r\n");
        }
    }

    fn find(mut self, input: str, arg: u64) -> u64 {
        let mut i = self.args.get(arg * 2);
        let end = self.args.get(arg * 2 + 1);
        self.key.clear();
        while i < end {
            self.key.push_byte(Str.byte_at(input, i));
            i = i + 1;
        }
        self.index.get_or(self.key.as_str(), 0)
    }

    fn store(mut self, found: u64, text: str, start: u64, end: u64) -> unit {
        let len = end - start;
        let size = block_size(len);
        let mut slot = found;
        if slot == 0 || self.sizes.get(slot - 1) != size {
            if slot != 0 { self.release(slot); }
            slot = self.acquire(size);
            arena { self.index.set(Str.slice(self.key.as_str(), 0, self.key.len()), slot); }
        }
        self.lens.set(slot - 1, len);
        let block = self.starts.get(slot - 1);
        let mut i = 0;
        while i < len {
            self.heap.set(block + i, Str.byte_at(text, start + i));
            i = i + 1;
        }
    }

    fn acquire(mut self, size: u64) -> u64 {
        let slot = self.free.get_or(size, 0);
        if slot != 0 {
            self.free.set(size, self.lens.get(slot - 1));
            return slot;
        }
        self.starts.push(self.heap.len());
        self.sizes.push(size);
        self.lens.push(0);
        let mut i = 0;
        while i < size {
            self.heap.push(0);
            i = i + 1;
        }
        self.starts.len()
    }

    fn release(mut self, slot: u64) -> unit {
        let size = self.sizes.get(slot - 1);
        self.lens.set(slot - 1, self.free.get_or(size, 0));
        self.free.set(size, slot);
    }

    fn error(mut self, reason: str) -> unit {
        self.out.push_byte(45);
        self.out.push_str(reason);
        self.out.push_str("\r\n");
    }

    fn integer(mut self, n: u64) -> unit {
        self.out.push_byte(58);
        self.out.push_u64(n);
        self.out.push_str("\r\n");
    }

    fn bulk_header(mut self, len: u64) -> unit {
        self.out.push_byte(36);
        self.out.push_u64(len);
        self.out.push_str("\r\n");
    }
}

fn show(reply: str) uses { Console } { Console.print(Str.len(reply), reply); }

fn main() -> u64 uses { Console } {
    let mut kv = Kv.new();
    let first = "SET a 1\r\nset b hello\r\nGET a\r\nGET b\r\nGET c\r\nINCR a\r\nINCR b\r\nINCR n\r\nDBSIZE\r\nPING\r\nECHO hey\r\nnope\r\nGET\r\nSET x";
    let fed = kv.feed(first, 100);
    Console.print(fed.used, fed.commands, fed.close, kv.len());
    show(kv.reply());
    let second = kv.feed("*3\r\n$3\r\nSET\r\n$4\r\nutf8\r\n$5\r\nhéé\r\n*2\r\n$3\r\nGET\r\n$4\r\nutf8\r\n*2\r\n$3\r\nDEL\r\n$1\r\na\r\nGET a\r\n", 3);
    show(kv.reply());
    Console.print(second.used, kv.len());
    let mut round = 0;
    while round < 300 {
        arena {
            let mut line = StrBuf.with_capacity(8);
            line.push_str("SET key");
            line.push_u64(round % 90);
            line.push_byte(32);
            line.push_slice("0123456789012345678901234567890123456789", 0, 1 + round % 40);
            line.push_str("\r\nEXISTS a b key3\r\nDEL key");
            line.push_u64(round % 7);
            line.push_str("\r\n");
            let step = kv.feed(line.as_str(), 9);
            if step.commands != 3 { Console.print("bad round", round); }
        }
        round = round + 1;
    }
    show(kv.reply());
    let end = kv.feed("GET key88\r\nDBSIZE\r\n*1\r\n!", 9);
    Console.print(end.close, kv.heap.len(), kv.starts.len());
    show(kv.reply());
    42
}
AX

# Every method, and each way to leave a block that owns containers.
cat > "$out/owners.ax" <<'AX'
module owners
struct All { v: Vec<u64>, b: Vec<u8>, t: Map<str, u64>, m: Map<u64, u64>, s: StrBuf, n: u64 }
struct Count { n: u64 }
struct Fault { code: u64 }

impl All {
    fn new(n: u64) -> All {
        if n == 0 { return All.made(1); }
        new All { n, s: StrBuf.new(), m: Map<u64, u64>.new(), t: Map<str, u64>.new(), b: Vec<u8>.new(), v: Vec<u64>.new() }
    }
    fn made(n: u64) -> All { All.new(n) }
    fn sized(n: u64) -> Result<Count, Fault> {
        let p = new All { v: Vec<u64>.with_capacity(n), b: Vec<u8>.with_capacity(n), n: size(n)?.n,
            t: Map<str, u64>.new(), m: Map<u64, u64>.new(), s: StrBuf.with_capacity(size(n + 1)?.n) };
        Ok(new Count { n: p.n + p.v.len() })
    }
    fn grow(mut self) -> u64 { self.v.push(7); self.s.push_str("ab"); self.v.len() }
    fn peek(self, x: u64) -> u64 { self.v.len() * 100 + self.s.len() * 10 + x }
}

fn size(n: u64) -> Result<Count, Fault> {
    if n > 4 { return Err(new Fault { code: n }); }
    Ok(new Count { n })
}
fn code(r: Result<Count, Fault>) -> u64 { match r { Ok(c) => c.n, Err(e) => e.code + 100 } }

fn leave(at: u64) -> u64 {
    let mut total = 0;
    let mut i = 0;
    let mut outer = All.new(0);
    while i < 9 {
        i += 1;
        let mut text = StrBuf.new();
        text.push_u64(i);
        if i == 2 { continue; }
        arena {
            let mut inner = All.made(i);
            outer.s.push_str(text.as_str());
            outer.t.set(Str.concat("k", text.as_str()), i);
            total += inner.grow() + outer.grow();
            if i == 3 { continue; }
            if i == 7 { break; }
        }
        let mut words = Map<str, u64>.new();
        words.set(text.as_str(), 1);
        if i == at { return total * 100 + words.len(); }
    }
    total * 100 + outer.t.get("k7")
}

fn main() -> u64 uses { Console } {
    let mut a = All.new(3);
    // A call that changes the containers of its receiver does so before the receiver reads them.
    Console.print(a.grow(), a.peek(a.grow()), a.v.get(a.grow() - 1));
    Console.print(a.m.get_or(3, 9), a.t.get_or("x", 8), a.m.get(3), a.t.get("x"), a.v.pop());
    let mut i = 0;
    while i < 3000 {
        a.m.set(i, i * 2);
        a.t.set(Str.concat("k", a.s.as_str()), i);
        a.s.push_byte(65 + i % 26);
        a.b.push(i);
        i += 1;
    }
    Console.print(a.m.len(), a.t.len(), a.s.len(), a.b.len(), a.m.get_or(77, 1), a.b.get(300));
    Console.print(a.m.has(4000), a.t.has("kabababA"), a.m.remove(1), a.t.remove("q"), a.t.remove("kabababA"), a.t.len());
    a.b.set(0, 510 + 1);
    a.v.set(0, 99);
    Console.print(a.b.get(0), a.b.pop(), a.v.contains(99));
    a.m.clear();
    a.t.clear();
    a.v.clear();
    a.s.clear();
    Console.print(a.peek(0), a.m.len(), a.t.len());
    a.s.push_slice("hello", 1, 3);
    a.s.push_slice("hello", 4, 2);
    a.s.push_slice("hello", 2, 90);
    a.s.push_byte(0);
    a.s.push_u64(18446744073709551615);
    Console.print(a.s.as_str(), Str.len(a.s.as_str()));
    Console.print(Str.find_byte("a-b-c", 45, 2), Str.find_byte("abc", 45, 0), Str.find_byte("abc", 97, 9));
    Console.print(leave(1), leave(5), leave(99));
    Console.print(code(All.sized(3)), code(All.sized(4)), code(All.sized(5)));
    42
}
AX

cat > "$out/bytes.ax" <<'AX'
module bytes
import std_bytes;
struct T { out: StrBuf, n: u64 }
impl T {
  fn text(mut self, a: u64, b: u64, c: u64) -> u64 {
    let mut ok = false;
    arena {
      let mut bytes = Bytes.with_capacity(3);
      bytes.push(a); bytes.push(b); bytes.push(c);
      let n = bytes.len();
      let text = bytes.into_utf8();
      ok = text.is_ok();
      self.out.push_str(text.unwrap_or("?"));
      if text.is_err() { self.n += n; }
    }
    if ok { return 1; }
    0
  }
}
fn side(n: u64) -> str uses {Console} { Console.print("side", n); "def" }
fn at(n: u64) -> u64 {
  let mut b = Bytes.new();
  b.push(n); b.push(256 + 65);
  match b.into_utf8() { Ok(s) => 100 + Str.len(s), Err(e) => e.offset }
}
fn main() -> u64 uses {Console} {
  let mut t = new T { out: StrBuf.new(), n: 0 };
  Console.print(t.text(65, 0xC3, 0xA9), t.text(66, 0xFF, 1), t.text(0, 1, 2), t.n);
  Console.print(t.out.as_str(), Str.slice("hello", 1, 3));
  let mut i: u64 = 0;
  while i < 3 { let mut b = Bytes.with_capacity(0); b.push(i * 100); let r = b.to_utf8(); let k = b.into_utf8(); Console.print(r.is_ok(), k.is_err(), k.unwrap_or(side(i))); i += 1; if i == 2 { continue; } }
  Console.print(at(0), at(66), at(200));
  42 }
AX

cat > "$out/trace.c" <<'C'
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
static struct { void *handle; int kind; } live[256];
static unsigned count, opened;
static void finish(void) {
    if (count || !opened) {
        fprintf(stderr, "%u of %u containers are still open\n", count, opened);
        _Exit(1);
    }
}
static void *opens(void *handle, int kind) {
    if (!opened++) atexit(finish);
    if (count == sizeof live / sizeof live[0]) abort();
    live[count].handle = handle;
    live[count++].kind = kind;
    return handle;
}
static void drops(void *handle, int kind) {
    unsigned i = count;
    while (i && live[i - 1].handle != handle) i--;
    if (!i || live[i - 1].kind != kind) abort();
    live[i - 1] = live[--count];
}
#define KIND(name, id) \
    void *axiom_##name##_new(void); \
    void axiom_##name##_drop(void *); \
    void *trace_##name##_new(void) { return opens(axiom_##name##_new(), id); } \
    void trace_##name##_drop(void *p) { drops(p, id); axiom_##name##_drop(p); }
#define SIZED(name, id) KIND(name, id) \
    void *axiom_##name##_with_capacity(uint64_t); \
    void *trace_##name##_with_capacity(uint64_t n) { return opens(axiom_##name##_with_capacity(n), id); }
SIZED(vec, 1)
SIZED(vec_u8, 2)
SIZED(strbuf, 3)
KIND(map, 4)
KIND(smap, 5)
C

build() {
    target=$1
    shift
    case $(uname -s) in
        Darwin) set -- "$@" -Wl,-dead_strip ;;
        Linux)  set -- "$@" -ffunction-sections -Wl,--gc-sections -pthread -lm ;;
    esac
    clang -O1 -Wno-override-module runtime/axiom_core.c runtime/ax_bytes_hw.c "$@" -o "$target"
}

for name in kv owners bytes; do
    "$compiler" --llvm "$out/$name.ax" "$out/$name.ll" > "$out/log" || { cat "$out/log" >&2; exit 1; }
    sed -E 's/@axiom_(vec|vec_u8|strbuf|map|smap)_(new|with_capacity|drop)\(/@trace_\1_\2(/g' "$out/$name.ll" > "$out/traced.ll"
    build "$out/$name" "$out/traced.ll" "$out/trace.c"
    "$out/$name" > "$out/$name.actual"
    build "$out/checked" -fsanitize=address "$out/$name.ll"
    # A str outside of an arena lives until the end. The trace above finds open containers.
    ASAN_OPTIONS=detect_leaks=0 "$out/checked" > "$out/$name.checked"
    cmp "$out/$name.actual" "$out/$name.checked"
    grep -Fqx '[Axiom Stage-1 Native] 42' "$out/$name.actual"
    if [ -n "${AXIOM:-}" ]; then
        "$AXIOM" run "$out/$name.ax" > "$out/rust"
        sed '$s/^.* => /[Axiom Stage-1 Native] /' "$out/rust" > "$out/reference"
        diff -a -u "$out/reference" "$out/$name.actual"
    fi
done
# Without Rust, check a few lines.
grep -Fqx 'true 3568 110' "$out/kv.actual"
grep -Fqx '1 242 7' "$out/owners.actual"
grep -Fqx '0 102 0' "$out/bytes.actual"

reject() {
    printf 'module demo\n%s\n' "$2" > "$out/$1.ax"
    status=0
    "$compiler" --llvm "$out/$1.ax" "$out/$1.ll" > "$out/log" 2>&1 || status=$?
    if [ "$status" -ne "$3" ] || [ -e "$out/$1.ll" ] || ! grep -Fq "$4" "$out/log"; then
        echo "$1: expected exit $3, '$4' and no IR, got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
    if [ -n "${AXIOM:-}" ] && [ "${5:-}" = both ] && "$AXIOM" check "$out/$1.ax" > "$out/log" 2>&1; then
        echo "$1: Rust accepts this program" >&2
        exit 1
    fi
}
owner='struct B { v: Vec<u64>, s: StrBuf }
fn mk() -> B { new B { v: Vec<u64>.new(), s: StrBuf.new() } }'
main='fn main() -> u64 { 0 }'
open='let mut b = mk();'
text='let mut s = StrBuf.new();'
copies='copies or moves a value with one owner'
reject copy "$owner fn main() -> u64 { $open let c = b; 0 }" 3 "$copies"
reject field "$owner fn main() -> u64 { $open let c = b.v; 0 }" 3 "$copies"
reject shared "$owner fn main() -> u64 { $open let c = new B { v: b.v, s: StrBuf.new() }; 0 }" 3 "$copies"
reject replaced "$owner fn main() -> u64 { $open b = mk(); 0 }" 3 "$copies"
reject new_field "$owner fn main() -> u64 { $open b.s = StrBuf.new(); 0 }" 3 "$copies"
reject dropped "$owner fn main() -> u64 { mk(); 0 }" 3 'a new container needs a `let`'
reject returned "$owner fn f() -> B { $open b } $main" 3 "$copies"
reject argument "$owner fn f(b: B) -> u64 { 0 } fn main() -> u64 { f(mk()) }" 3 'a new value with one owner'
reject optional "$owner fn main() -> u64 { let o = Some(mk()); 0 }" 3 'a new value with one owner'
reject failed "$owner struct E { n: u64 } fn f() -> Result<B, E> { Err(new E { n: 1 }) } fn main() -> u64 { let r = f(); 0 }" 3 "$copies"
reject match_arm "$owner fn f(n: u64) -> B { match n { 0 => mk(), _ => mk() } } $main" 3 'a new value with one owner'
reject nested "$owner struct C { b: B } fn main() -> u64 { let c = new C { b: mk() }; 0 }" 3 'a new value with one owner'
reject returned_self "$owner impl B { fn f(self) -> B { self } } $main" 3 "$copies"
reject local_copy "fn main() -> u64 { $text let t = s; 0 }" 3 "$copies"
reject local_replaced "fn main() -> u64 { $text s = [1]; 0 }" 3 'expected StrBuf, found Vec'
reject local_field "$owner fn main() -> u64 { $text let b = new B { v: Vec<u64>.new(), s: s }; s.len() }" 3 'use of moved variable `s`'
reject loose "fn main() -> u64 { StrBuf.new(); 0 }" 3 'a new container needs a `let`'
reject old_vector "$owner fn main() -> u64 { let v = Vec.new(); let b = new B { v: v, s: StrBuf.new() }; v.len() }" 3 'use of moved variable `v`'
reject element 'struct B { v: Vec<str> } fn main() -> u64 { 0 }' 2 'are supported as containers'
reject key 'struct B { v: Map<u64, str> } fn main() -> u64 { 0 }' 2 'are supported as containers'
reject text_arg "$owner fn main() -> u64 { $open b.s.push_str(1); 0 }" 3 'expected str, found u64' both
reject immutable "$owner fn main() -> u64 { let b = mk(); b.v.push(1); 0 }" 3 'cannot mutate immutable binding' both
reject immutable_self "$owner impl B { fn f(self) -> unit { self.s.clear(); } } $main" 3 'cannot mutate immutable binding' both
reject immutable_local "fn main() -> u64 { let s = StrBuf.new(); s.push_byte(1); 0 }" 3 'cannot mutate immutable binding' both
# The containers keep copies, but a str in the same struct would not.
reject arena_str 'struct N { s: StrBuf, last: str }
impl N { fn put(mut self, t: str) -> unit { self.s.push_str(t); self.last = t; } }
fn main() -> u64 { let mut n = new N { last: "", s: StrBuf.new() }; arena { n.put(Str.concat("a", "b")); } Str.len(n.last) }' \
    3 'would keep a str' both
reject arena_text "fn main() -> u64 { let mut t = \"\"; arena { $text s.push_byte(65); t = s.as_str(); } Str.len(t) }" 3 'would keep a str' both

bytes='import std_bytes;
fn eaten() -> u64 { let mut b = Bytes.new(); b.push(65);'
used='use of moved variable'
reject consumed "$bytes let t = b.into_utf8(); b.len() } $main" 3 "$used" both
reject consumed_twice "$bytes let t = b.into_utf8(); let u = b.into_utf8(); 0 } $main" 3 "$used" both
reject consumed_push "$bytes let t = b.into_utf8(); b.push(1); 0 } $main" 3 "$used" both
reject consumed_branch "$bytes if Str.len(\"a\") == 1 { let t = b.into_utf8(); } b.len() } $main" 3 "$used" both
reject consumed_loop "$bytes let mut i = 0; while i < 2 { let t = b.into_utf8(); i += 1; } i } $main" 3 'still uses' both
ends='struct O { v: Vec<u64> }
impl O { fn end(take self) -> u64 { self.v.len() } fn at(self, n: u64) -> u64 { n } fn put(mut self, n: u64) -> u64 { n } }
fn main() -> u64 { let mut o = new O { v: Vec<u64>.new() };'
reject consumed_receiver "$bytes b.get(n(b.into_utf8()) - 1) }
fn n(r: Result<str, BytesError>) -> u64 { match r { Ok(s) => Str.len(s), Err(e) => 9 } } $main" 3 'still uses' both
reject consumed_field "$ends o.v.get(o.end()) }" 3 'still uses' both
reject consumed_value "$ends o.at(o.end()) }" 3 'still uses' both
reject consumed_mut "$ends o.put(o.end()) }" 3 'still uses' both
# A struct with a destructor has other rules, so it holds no container.
reject destructor 'struct O { v: Vec<u64> } impl Drop for O { fn drop(self) -> unit { } } fn main() -> u64 { 0 }' 3 'its own destructor'
reject payload 'enum E { A { v: Vec<u64> }, B } fn main() -> u64 { 0 }' 2 'are supported as struct fields'
reject consumed_self "$owner impl B { fn end(take self) -> u64 { self.v.len() } fn f(self) -> u64 { self.end() } } $main" 3 'cannot move the borrowed parameter'
reject private_data "$bytes b.data.len() } $main" 3 'cannot access private field' both
reject freeze "$owner struct D { d: Vec<u8> } fn main() -> u64 { let d = new D { d: Vec<u8>.new() }; Str.len(d.d.__freeze_utf8()) }" 3 'is private to the standard library'
reject default_type "$bytes let t = b.into_utf8(); let u = t.unwrap_or(1); 0 } $main" 3 'expected str, found u64' both

# The prover has no model of containers, nor of a Result with a str.
unproven() {
    printf 'module demo\n%s\n' "$2" > "$out/$1.ax"
    status=0
    "$compiler" --verify-only "$out/$1.ax" > "$out/log" 2>&1 || status=$?
    if [ "$status" -eq 0 ] || ! grep -Fq "$3" "$out/log"; then
        echo "$1: expected '$3', got exit $status" >&2
        cat "$out/log" >&2
        exit 1
    fi
}
unproven local "fn f() -> u64 ensures |r| { r == 0 } { $text s.push_byte(1); s.len() } $main" 'UNPROVEN `f`'
unproven count "$owner fn f() -> u64 ensures |r| { r == 1 } { $open b.v.push(1); b.v.len() } $main" 'UNPROVEN `f`'
unproven receiver "$owner impl B { fn put(mut self) -> unit { self.v.push(1); } }
fn f() -> u64 ensures |r| { r == 0 } { $open b.put(); b.v.len() } $main" 'UNPROVEN `f`'
unproven text_result "import std_bytes;
fn f() -> u64 ensures |r| { r == 1 } { let b = Bytes.new(); let t = b.into_utf8(); if t.is_ok() { 1 } else { 0 } } $main" 'UNPROVEN `f`'
unproven owner_contract "$owner fn f() -> B ensures |b| { true } { mk() } $main" 'struct contracts require only u64 fields'

echo 'PASS container fields, returned owners, StrBuf, Bytes and the Kv store of resp_kv'
