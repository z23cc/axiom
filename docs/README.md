# Axiom Documentation

| Goal | Start here |
| --- | --- |
| Learn by writing a program | [The Axiom Book](book/README.md) takes a seat reservation from a first run to a verified public API. |
| Look up a language rule | [Language Reference](reference/README.md) covers syntax, types, expressions, contracts, modules and effects. |
| Solve a particular task | [Cookbook](cookbook/README.md) gives complete programs for bounds checks, byte input, regression tests and inspecting proof evidence. |
| Run AI agents on Axiom | [Post-Text Agent Substrate](post-text-substrate.md) & [AI Tools & MCP](ai-tools.md) cover `graph`, `spec-audit`, `capsule`, `apply`, `session`, `mcp --v2`, and the RLVR gym. |

For a quick hands-on tour, follow [Getting started](getting-started.md) to build the pure-Axiom compiler (`make build`), break a contract, inspect the counterexample, and turn it into a test.

## Build and verify programs

1. [Pure functions and effects](pure-modules.md) explains where to put computation and how to declare explicit capabilities (`uses`).
2. [Axiom Ledger](../examples/ledger/README.md), [HTTP+KV+WAL Server](../examples/axiom_kv_http/README.md), and [Typestate Protocols](../examples/typestate/README.md) show end-to-end verified systems running in `PATH="/nonexistent"`.
3. [Pure-Axiom Packages](../packages/README.md) documents local path dependencies (`axiom.toml`) backed directly by `bootstrap/boot_rt.ax` with zero C files.
4. [Native debugging](native-debugging.md) covers profiling and debugging native executables with LLDB, GDB, Instruments, `perf`, or `samply`.
5. [Cluster simulation](cluster-sim.md) walks through deterministic multi-node chaos simulation (`./axiom cluster-sim FILE --json`).

## Standard library guides

Inspect any module's API doc comments directly via `./axiom doc stdlib/<module>.ax --json`.

| Task | Guide |
| --- | --- |
| Store and look up values | [Collections](std-collections.md) |
| Calculate with signed integers | [Math](std-math.md) |
| Check byte sequences and compute checksums | [Byte utilities](std-byte-utils.md) |
| Encode and decode raw bytes | [Codecs](std-codec.md) |
| Build and query JSON | [JSON values](std-json-value.md) |
| Read requests and construct responses in pure code | [HTTP values](std-http.md) |

## Work with AI agents & verification

- [Post-Text Agent Substrate](post-text-substrate.md): dual-tier `SpecHash × ImplHash × WitnessHash` hierarchical semantic graph (`./axiom graph`, `./axiom audit`, `./axiom verify-witness`), 16-var zero-Z3 structured distinguishing-trace audit (`./axiom spec-audit`), schema-complete `HoleCapsule v2` (`./axiom capsule`), zero-LLM symbolic hole synthesizer (`./axiom synth`), VFS-overlay Spec-Vault `apply` / `propose-spec`, sub-ms CoW `fork()`+pipe transactional `./axiom session` (with `checkpoint`/`revert`), 5-tool `./axiom mcp --v2`, RLVR gym ([sdk/axiom_rlvr.py](../sdk/axiom_rlvr.py)), and Hybrid Treefinement search ([sdk/axiom_search.py](../sdk/axiom_search.py)).
- [AI Tools & MCP](ai-tools.md): language-specific pitfalls, structured JSON diagnostics, and MCP server usage.
- [Agent Primer](primer.md): compact language summary (also emitted by `./axiom primer`).
- Benchmarks: native performance ([benchmarks/run_bench.sh](../benchmarks/run_bench.sh)), Track-C AI self-healing ([benchmarks/run_ai_bench.py](../benchmarks/run_ai_bench.py)), Track-D Post-Text & LLM A/B ([benchmarks/run_llm_eval.py](../benchmarks/run_llm_eval.py)), and Track-E Active Synthesis & Substrate v2 ([benchmarks/run_track_e.py](../benchmarks/run_track_e.py)).

## Compiler & project background

- [Self-Hosting Architecture](../bootstrap/README.md): 100% pure-Axiom + pure-assembly 3-stage bit-for-bit fixed-point compiler (zero Rust, zero LLVM, zero C).
- [Original Design Draft](DESIGN.md) (Chinese) and [Historical Feature Archive](history.md) (pre-self-hosting snapshots).

## Verify the toolchain and guides

From the repository root, build the zero-Rust pure-Axiom compiler and run the full test and benchmark suites:

```sh
make build
make test-fast
python3 benchmarks/run_ai_bench.py
python3 benchmarks/run_llm_eval.py
python3 benchmarks/run_track_e.py
```
