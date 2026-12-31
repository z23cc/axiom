# Axiom documentation

| Goal | Start here |
| --- | --- |
| Learn by writing a program | [The Axiom Book](book/README.md) takes a seat reservation from a first run to a verified public API. |
| Look up a language rule | [Language Reference](reference/README.md) covers syntax, types, expressions, contracts, modules and effects. |
| Solve a particular task | [Cookbook](cookbook/README.md) gives complete programs for bounds checks, byte input, regression tests and inspecting proof evidence. |

For a short tour, [create a two-file program](getting-started.md),
break a contract and turn the counterexample into a regression test.

## Build a program

1. [Pure functions and effects](pure-modules.md) explains where to put
   computation and how to declare the effects a host needs.
2. [Axiom Ledger](../examples/ledger/README.md) shares one transfer rule
   across a replay, an HTTP preview and a WASI program. For operations that
   must happen in order, try the [typestate examples](../examples/typestate/README.md).
3. [Package documentation](doc-packages.md) covers offline dependencies, local
   releases and API compatibility checks.
4. [Native packages](../packages/README.md) connect a program to files,
   databases and network clients. See [native linking](native-linker.md)
   for supported targets and build options. [Debug and profile a native executable](native-debugging.md) with LLDB, GDB, Instruments, perf or samply.

## Find a library by task

Run `axiom doc --stdlib -o reference` and open `reference/index.html` offline.
Press `/` to search and `Esc` to reset. Try `std_math clamp` or `varint`.
Each declaration has a link you can bookmark. Add `--test` to check the
examples with the installed compiler.

| Task | Guide |
| --- | --- |
| Store and look up values | [Collections](std-collections.md) |
| Calculate with signed integers | [Math](std-math.md) |
| Check byte sequences and compute checksums | [Byte utilities](std-byte-utils.md) |
| Encode and decode raw bytes | [Codecs](std-codec.md) |
| Build and query JSON | [JSON values](std-json-value.md) |
| Read requests and construct responses in pure code | [HTTP values](std-http.md) |

## Decide what to check

- [Look up a diagnostic and check public API documentation](doc-quality.md)
  with `axiom explain`, `doc coverage`, `doc check` and `doc drift`.
- **What did the compiler prove?** Read [verification and execution](verification-and-execution.md)
  to interpret proof results and replay failures. For evidence you can
  check separately, see [binary certificates and proof replay](certificates.md).
- **Does the example still work?** [Developer tools](devtools.md) covers API
  documentation, runnable examples, test reports, coverage and microbenchmarks.
  To compare compiler builds, use the [performance benchmarks](../bench/performance/README.md).
- **Can a sequence of operations break an invariant?** Explore a
  [finite transition system](finite-model.md). For a distributed program,
  [simulate a cluster](cluster-sim.md) and interpret the sums across nodes.

## Work with an editor or agent

[Search the API from an agent](doc-queries.md), inspect contracts and
examples, or export the [versioned documentation index](doc-ir.md).
Run the [documentation benchmark](../bench/doc/README.md) to measure
search accuracy, response size and consistency across API views.
Use the same queries through [MCP, Python and the language server](doc-integrations.md).

Start with [editor and MCP tools](ai-tools.md). Use [semantic sessions](semantic-sessions.md)
to check a draft and inspect affected callers before publishing it.
[AI Bench](../bench/ai/README.md) shows how to evaluate attempts offline.

## Compiler and project background

[Translation validation](translation-validation.md) walks through a specific
Wasm backend check. The [original design draft](DESIGN.md) (Chinese) and
[historical feature notes](history.md) record earlier designs and measurements.

## Check changes to the guides

From the repository root, with the [build prerequisites](../README.md#check-a-function-in-a-minute)
and Python 3 installed, run the same checks as Linux CI.

```sh
cargo build --locked --bin axiom
python3 -B -m unittest discover -s docs -p test_check_guides.py
python3 -B docs/check_guides.py target/debug/axiom
```

Under `book/`, `reference/` and `cookbook/`, put complete programs in
fenced blocks marked `axiom`. Each chapter or recipe needs at least one.
Use inline code for fragments and describe intentional failures as edits
to a working program. Use relative inline links for local destinations.

The checker validates local links here and in the three guides. It checks,
compiles and runs each program in a temporary directory. Each program needs
at least one proved function with real obligations. A helper without a
contract can be `UNCHECKED`. Check the proof for the specific function
you describe. Include assertions in a test or a runnable API comment
when the result matters.
