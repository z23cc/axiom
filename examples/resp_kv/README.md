# A key-value server that Redis clients can use

`core.ax` is a pure module. It parses the Redis protocol (RESP2), keeps the
data and writes the replies, without any I/O. `server.ax` moves bytes between
TCP clients and one `Kv`. Run the commands below from the repository root,
with the Axiom CLI on PATH.

```sh
axiom check examples/resp_kv/core.ax --strength
axiom build examples/resp_kv/server.ax --target native -o /tmp/resp-kv
/tmp/resp-kv 6380
```

Then, in another terminal, run

```sh
redis-cli -p 6380 set greeting hello
redis-cli -p 6380 get greeting
redis-benchmark -p 6380 -t ping,set,get,incr -n 1000000 -c 50 -P 16 -r 100000 -q
```

`redis-benchmark` warns that it cannot fetch the server configuration, since
there is no `CONFIG` command. Compare `-P 1` with `-P 16`. The first measures
mostly the network round trip.

The server takes an optional port (default 6380, 0 for any free one) and an
optional number of commands after which it stops. It prints the port, listens
on 127.0.0.1 only and has no authentication. Ctrl-C or SIGTERM sends the
remaining replies and prints how many commands ran.

## Commands

`PING [text]`, `ECHO text`, `SET key value`, `GET key`, `DEL key...`,
`EXISTS key...`, `INCR key`, `DECR key` and `DBSIZE`. Names ignore case.
A line of words such as `get greeting` works as well as a RESP array.
Integers are signed 64-bit, and a step past either end is an error that
leaves the value as it was. `SET` has no options, and there is no `HELLO`,
so clients stay on RESP2.

A request can have 1024 arguments of up to 1 MiB each, and 2 MiB in total.
Text must not contain a zero byte, which an Axiom `str` cannot hold. Breaking
the protocol or a limit gets an error, and the server closes that connection.

## Using the core without the server

`feed(input, max_commands)` runs the complete requests at the start of
`input` and says how many bytes it used. Keep the rest and feed it again
with the bytes that follow. `reply()` has the replies until the next `feed`.

Check input for zero bytes before you make a `str` of it. `feed` refuses one
that it sees, but the JIT and native code can lose the text from that byte on.
The request then looks incomplete. The server compares lengths for this reason.

```axiom
pure module demo
import core;

fn main() -> u64 {
    let mut kv = Kv.new();
    let first = kv.feed("*2\r\n$4\r\nINCR\r\n$1\r\nn\r\n*1\r\n$4\r\nPI", 100);
    if first.used != 21 || !Str.eq(kv.reply(), ":1\r\n") { return 0; }
    let second = kv.feed("*1\r\n$4\r\nPING\r\n", 100);
    if second.commands == 1 && Str.eq(kv.reply(), "+PONG\r\n") { 42 } else { 0 }
}
```

This gives 42 in the interpreter, the JIT, a native binary and WebAssembly.
The server itself needs `--target native` or `--fast`.

## What is proven

The contracts cover the arithmetic on numbers that a client controls: the
digits of lengths and integers, whether a payload has arrived in full, the
steps of `INCR` and `DECR` and the size of a value's block. The parser, the
commands and the storage are tested, and have no proof.
