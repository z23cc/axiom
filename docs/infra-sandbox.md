# Deterministic sandbox tests

Run one suite or start a server with an execution policy fixed at startup.

```sh
axiom test demo.ax --sandbox
axiom sessions --allow-tests --sandbox
axiom sessions --require-tests --sandbox
```

The last command also checks the merged candidate before publication. A failed
gate includes the test report under `report`. Requests cannot turn the sandbox
off. The sandbox flag alone grants no session test permission. Existing commands
without this flag retain their behavior.

## Virtual world

Each test starts with seed `0xA10_7E57`, no arguments, no environment, an
empty in-memory file map and no listeners. Tier 0 checks function effects before
execution. Axiom test blocks have implicit effects and no `uses` syntax.
Functions called by tests must declare their effects in the usual way.

```axiom
module demo
fn response() -> bool uses { Net } {
    let port = Net.http_serve(0, "ok");
    Net.http_get("localhost", port, "/") == "ok"
}
test "loopback" {
    assert(response());
    assert(Fs.write_text("/example", "one"));
    assert(Fs.read_text("/example").unwrap_or("") == "one");
}
```

* Paths are opaque keys, including absolute paths. `Fs.read_text` and
  `Io.read_file` of a missing file, `Io.arg` and `Io.env` return `None`. The
  interpreter captures console lines.
* Each `Clock.unix_seconds` advances the seconds counter by one. The separate
  high-resolution counter advances by 1,000 ns per `monotonic_ns`,
  `monotonic_ms` or `monotonic_us` read, before conversion. No host sleep or clock is involved.
* HTTP serves fixed bodies by virtual port. Port zero allocates from 18080.
  GET and POST accept only `localhost`, `127.0.0.1`, `::1` and `[::1]`.
  Unbound ports return empty strings. No socket or DNS request is made.
* The interpreter schedules Axiom tasks in turns. External functions
  (including native library wrappers), GPU, tensor constructors, native
  file adapters, unsupported effectful builtins and remote HTTP fail the test.
  JIT, incremental mode and multiple suite jobs are rejected.

## Limits and reproduction

Linux and macOS use a disposable worker per suite. Each test has 250,000
interpreter steps and can start up to 128 tasks. The supervisor allows 120 s
per request and 3 s for the running suite. The worker sets a whole-second CPU
limit based on prior user and system time plus four seconds. Process-group
memory is sampled against 4 GiB every 50 ms. Linux additionally caps virtual
address space at 4 GiB. A sampled limit can be exceeded between checks.

Re-run the same source or session draft with the same command. A runtime failure
includes the seed, step count and first 128 call, task and effect events. CLI
durations are zeroed for repeatable reports. A killed worker can only report
the termination reason. The supervisor keeps up to 64 KiB of worker output.
Use `--filter` to isolate a failure in a large suite.

The boundary covers interpreted test operations. The compiler still reads
source and dependencies, runs proof tooling, and writes explicitly selected
reports. Session state persistence also uses the host. This mode does not
isolate the compiler itself or protect against defects in native runtime code.
For hostile compiler inputs use OS isolation as well.
