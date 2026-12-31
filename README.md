# Axiom (`.ax`)

[![CI](https://github.com/z23cc/axiom/actions/workflows/ci.yml/badge.svg)](https://github.com/z23cc/axiom/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Write pure logic, declare effects and verify contracts.** Axiom is a
programming language for software written with AI assistance. A person can
specify a property, an agent can supply the implementation, and both can
inspect the same counterexample when a property fails.

[Documentation](docs/README.md) · [Getting started](docs/getting-started.md) · [Try the ledger](examples/ledger/README.md) · [Read the verification policy](docs/verification-and-execution.md) · [Use MCP or an editor](docs/ai-tools.md)

[Embed Axiom in an existing application](docs/embedding.md) with a native
shared library, static archive or Wasm Component. Try the
[Python, Rust, Go and Node.js examples](examples/embedding/README.md).

[Rebuild the self-hosted subset compiler without Rust](bootstrap/README.md) on macOS arm64 or Linux x86_64.

## Check a function in a minute

Use stable Rust and Cargo, Z3 on your PATH, Clang and the SQLite development
libraries. The WebAssembly examples also use Node.js 22 or later.

```sh
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
axiom check examples/pure_core.ax --strength --json
axiom run examples/pure_core.ax
```

[The example](examples/pure_core.ax) reserves stock only if the full order
fits. It returns `42` for 50 available and 8 requested.

```axiom
pure module pure_core

fn remaining(available: u64, requested: u64) -> u64
    ensures |r| { r <= available }
    ensures |r| { if requested <= available { r == available - requested } else { r == available } }
{
    match requested <= available {
        true => available - requested,
        false => available,
    }
}

fn main() -> u64 {
    remaining(50, 8)
}
```

Try the plausible mistake of leaving stock unchanged on a successful order.

```sh
sed 's/true => available - requested,/true => available,/' examples/pure_core.ax > wrong.ax
axiom check wrong.ax --json
```

The first postcondition still holds. The second fails. With one item in
stock and one requested, the function returns 1 when it must return 0.
Look for `minimal_counterexample` in the JSON. Checking the original file
again gives `PROVEN` for all generated obligations of `remaining`. The entry point
has no contract and appears as `UNCHECKED`. Inspect each function before
treating a successful command as evidence.

## From a pure function to a program

[Functions are pure by default](docs/pure-modules.md). A signature tells each
effect in `uses` and each argument that the function changes. In a
`pure module` no function has effects. Put network or storage work in a host
that calls the pure code.

[Axiom Ledger](examples/ledger/README.md) takes that approach. A transfer
returns a new state and an optional event. Repeating the latest successful
request returns the same balances without a second event. A native HTTP
preview and a WASI program share the parser and transition code.

```sh
axiom run examples/ledger/replay.ax
axiom build examples/ledger/edge.ax --target wasi -o ledger.wasm
node examples/ledger/edge.cjs ledger.wasm
```

Both examples return 42. The demo uses in-memory state. The host is
responsible for authentication, durable commits and event delivery.

To see how dropped or duplicated commands affect the same ledger, run
`axiom cluster-sim examples/ledger/cluster.ax --nodes 3 --seeds 100 --json`.
Inspect [the two kinds of sum checks](docs/cluster-sim.md) and the count
of runs that reached the step limit.

## Browse the standard library

Run `axiom doc --stdlib --test` and open `target/doc/index.html`. Search by
symbol, type or description. The reference comes from the standard library
inside your installed compiler. See [writing API docs](docs/devtools.md)
for your own modules and [library guides](docs/README.md#find-a-library-by-task)
for worked examples.

## Pick a workflow

On Apple Silicon macOS and x86-64 Linux, `axiom build program.ax --fast`
uses the [built-in native linker](docs/native-linker.md). The installed
compiler can link a program that uses `Vec` and `Map` with an empty `PATH`.
For [native packages](packages/README.md) or explicit external libraries,
host `--fast` builds emit machine code directly and use `cc` for the final link.

| Goal | Start here |
| --- | --- |
| Build & Run | `axiom run examples/pure_core.ax --jit` on Apple Silicon macOS or x86-64 Linux. See [native and Wasm execution](docs/verification-and-execution.md#entry-points-and-backend-tests). |
| Docs & tests | [Generate API docs, run doctests, collect JUnit, JSON and LCOV reports, and measure microbenchmarks](docs/devtools.md). |
| Verify & Proof | [Inspect a contract](examples/proof_views.ax), check public return values with `prove --noninterference`, or [export and replay Alethe evidence](docs/certificates.md#per-function-alethe-evidence). |
| AI Agent Tools | [Edit a shared multi-module workspace in private sessions](docs/semantic-sessions.md), run `axiom holes examples/ai_typed_holes.ax --json` and explore [editor and MCP support](docs/ai-tools.md). [AI Bench](bench/ai/README.md) replays reviewed attempts offline. |
| Packages | [Inspect dependencies and native trust requirements](docs/package-resolution.md#agents-and-automation) offline with `axiom pkg inspect --json`. Resolve Git, registry and workspace dependencies, commit `axiom.lock` and replay builds offline. |
| Native integrations | [Build and verify native packages](packages/README.md) for files, processes, clocks, cryptography, network clients, pooled databases, Unicode and observability. |
| Bench & Sim | [Compare two builds](bench/performance/README.md) or run `axiom cluster-sim examples/distributed_buggy.ax` and [replay a failure](docs/verification-and-execution.md#replaying-a-failure). |

For a contract that accepts a wrong implementation, try
[adding expectations from independent examples](bench/ai/README.md#suggest-a-stronger-scalar-contract-from-independent-examples).
For code with multiple loops, [infer bounds together](docs/verification-and-execution.md#infer-bounds-across-sequential-loops).
The [transaction and ticket examples](examples/typestate/README.md) show
how types restrict which operations can consume a value.

Before publishing an edit, [inspect affected callers and their proof results](docs/semantic-sessions.md#inspect-a-private-drafts-impact).
Use [the incremental benchmark](bench/performance/README.md#incremental-semantic-verification)
to compare draft decisions with full checks. For compiler changes, run
`cargo test --test generated_backend_matrix -- --nocapture` to compare
generated programs with an independent evaluator and see backend skips.

Run `axiom --help` for the full command list. The [examples index](examples/README.md)
also points to the versioned showcases.

## Reproduce the verification experiments

- Check whether a [scalar contract allows two distinct results](docs/ai-tools.md#can-two-results-satisfy-the-same-contract) for the same input, even when no tested mutation survives.
- [Infer the relation between a counter and a byte offset](docs/verification-and-execution.md#relate-the-counter-to-an-accumulator) and verify the annotated function.
- [Explore a finite protocol](docs/finite-model.md) and replay a deadlock or infinite retry cycle.
- [Check an emitted Wasm export](docs/translation-validation.md) for a mismatch in return bits or traps over its full input domain.
- [Evaluate seven advanced programming tasks](bench/ai/advanced/README.md) with separate proof and execution verdicts.

## Standard library and evidence

- [Integer math](docs/std-math.md) links each contract to the property it checks.
- [Collections](docs/std-collections.md) include sets, a deque, a heap and binary search.
- [Packed bytes](docs/std-byte-utils.md) and [codecs](docs/std-codec.md) cover UTF-8, checksums, CSV, URLs and integer encodings.
- [HTTP](docs/std-http.md) and [JSON](docs/std-json-value.md) work on values without opening sockets.

Run `cargo test --locked` for the normal test suite. The Rust sources use Edition 2024.
Integration tests share six binaries. Register a new test file with a `mod`
declaration in `tests/language.rs`, `tests/verification.rs`, `tests/optimization.rs`,
`tests/execution.rs` or `tests/tooling.rs`. The generated backend matrix runs separately.
For example, `cargo test --test execution -- map_values::` runs one module.
Set `CARGO_PROFILE_TEST_DEBUG=2` when debugging a test.

Generate the
[standard library evidence report](bench/stdlib/README.md) to distinguish
cross-engine test results, proofs of stated properties, contract mutation
checks and independent proof replay. The [AI benchmark](bench/ai/README.md)
ships with handwritten fixtures. They exercise the evaluation process and
do not measure any model.

[Language design](docs/DESIGN.md) · [Compiler and runtime](docs/verification-and-execution.md) · [Release notes](CHANGELOG.md) · [Historical features and measurements](docs/history.md) · [MIT license](LICENSE)
