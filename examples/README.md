# Axiom examples

Run commands from the repository root after [building the CLI](../README.md).

## Core language & verification

| Example | What to inspect |
| --- | --- |
| [Pure inventory check](pure_core.ax) | `axiom check examples/pure_core.ax --json` shows exactly what was proved. |
| [Views and proof requests](proof_views.ax) | Inspect the vector contract, a checked loop and a secret-independent return value. |
| [Typed holes](ai_typed_holes.ax) | Inspect unfinished code with `axiom holes examples/ai_typed_holes.ax --json`. |
| [Runnable API docs](devtools.ax) | Check docstrings and executable doctests with `axiom doc examples/devtools.ax --test --deny-missing-docs`. |
| [Typestate protocols](typestate/README.md) | Linear transactions and single-use tickets enforced at compile time. |
| [Bounded quantifiers](quantifiers/README.md) | Bounded predicates (`all`/`any`) over word vectors and sorting properties. |
| [Vector scans](vector_scans/README.md) | Prove vector scan invariants at arbitrary indices with `axiom infer-specs`. |
| [Binary search certificates](partition/README.md) | Binary search with a checkable partition certificate. |
| [Stable index lookup](index_lookup/README.md) | `equal_range` binary search over a stable permutation index. |
| [Stable argsort](stable_indices/README.md) | Verify original-index preservation in stable key order. |
| [Compare-exchange networks](compare_exchange/) | Four-wire and pair compare-exchange postconditions. |
| [Sorting network checker](sort_check/README.md) | Rust example checking a fixed sorting network via Axiom. |
| [Insertion sort checker](insertion_check/README.md) | Rust example proving arbitrary-length insertion sort and swap stability. |
| [Verification demos](verification/) | Auto-invariants, inductive loop proofs, Tier-0 safety diagnostics, `autofix` and `sim` counterexamples. |

## Distributed systems, servers & embedding

| Example | What to inspect |
| --- | --- |
| [Ledger application](ledger/README.md) | Small end-to-end app with pure state transitions, a loopback HTTP preview and a WASI entry point. |
| [RESP2 KV server](resp_kv/README.md) | Pure RESP2 protocol core plus a loopback TCP server compatible with Redis clients. |
| [Async TCP echo reactor](reactor/) | Non-blocking event-loop echo service importing the `reactor` package. |
| [Duplicate credit](distributed_buggy.ax) | Ask the simulator for a failing network trace. |
| [Message deduplication](distributed_idempotent.ax) | Compare delivery under the same seed. A dropped transfer can still lose value. |
| [Maximum propagation](distributed_max.ax) | Explore a second aggregation rule under reordering. |
| [Finite-state model checker](model_check/) | Rust model-checking driver over Axiom delivery/retry/stalled state machines. |
| [Multi-language embedding](embedding/README.md) | Call compiled Axiom shared libraries and Wasm components from Python, Rust, Go, C and Node.js. |
| [Semantic Git & MCP bridges](semantic_git.py) | Pin, format and export [semantic session](semantic_mcp.py) drafts as Git patches or over stdio MCP. |

## Systems, bare-metal & workspaces

| Example | What to inspect |
| --- | --- |
| [Freestanding kernels](bare/README.md) | Cross-compile AArch64, x86-64 and RV64 boot stubs and inspect their ELF entry points. |
| [Systems & GPU kernels](systems/) | Custom Metal shaders, 10M-row GPU compute, zero-trust FFI and the [SoA table benchmark](systems/soa_perf_bench.ax). |
| [Billing demos](billing/) | Verified billing arithmetic, overflow counterexample and full-stack split example. |
| [Bootstrap & multi-file](bootstrap/) | Minimal [self-host target](bootstrap/), [multi-file imports](bootstrap_multifile/) and a [workspace escrow](workspace_escrow/) project. |

[Versioned showcases](archive/) remain available for reproducing older results.
