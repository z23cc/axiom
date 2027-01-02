# Axiom examples

Run commands from the repository root after [building the self-hosted CLI](../README.md) (`make build`).

## Core language & verification

| Example | What to inspect |
| --- | --- |
| [Pure inventory check](pure_core.ax) | `./axiom check examples/pure_core.ax --json` shows what was proved; `./axiom run examples/pure_core.ax` returns `42`. |
| [Views and proof requests](proof_views.ax) | Inspect the vector contract, a checked loop and a secret-independent return value. |
| [Typed holes](ai_typed_holes.ax) | Inspect unfinished code with `./axiom holes examples/ai_typed_holes.ax --json`. |
| [Runnable API docs](devtools.ax) | Inspect docstrings with `./axiom doc examples/devtools.ax --json`. |
| [Typestate protocols](typestate/README.md) | Linear transactions and single-use tickets enforced at compile time. |
| [Bounded quantifiers](quantifiers/README.md) | Bounded predicates (`all`/`any`) over word vectors and sorting properties. |
| [Vector scans](vector_scans/README.md) | Prove vector scan invariants at arbitrary indices. |
| [Binary search certificates](partition/README.md) | Binary search with a checkable partition certificate. |
| [Stable index lookup](index_lookup/README.md) | `equal_range` binary search over a stable permutation index. |
| [Stable argsort](stable_indices/README.md) | Verify original-index preservation in stable key order. |
| [Compare-exchange networks](compare_exchange/) | Four-wire and pair compare-exchange postconditions. |
| [Sorting network](sort_check/four.ax) | Verified four-wire sorting network. |
| [Insertion sort](insertion_check/) | Verified insertion sort, argsort, induction, and swap stability. |
| [Verification demos](verification/) | Auto-invariants, inductive loop proofs, Tier-0 safety diagnostics, and `sim` counterexamples. |

## Distributed systems, servers & systems

| Example | What to inspect |
| --- | --- |
| [Ledger application](ledger/README.md) | End-to-end app with pure state transitions, a loopback HTTP server, and replay proofs. |
| [RESP2 KV server](resp_kv/README.md) | Pure RESP2 protocol core plus a loopback TCP server compatible with Redis clients. |
| [Async TCP echo reactor](reactor/) | Non-blocking event-loop echo service importing the `reactor` package. |
| [Duplicate credit](distributed_buggy.ax) | Run `./axiom cluster-sim examples/distributed_buggy.ax --json` to find a failing network trace. |
| [Message deduplication](distributed_idempotent.ax) | Compare delivery under `./axiom cluster-sim examples/distributed_idempotent.ax --json`. |
| [Maximum propagation](distributed_max.ax) | Explore a second aggregation rule under reordering. |
| [Finite-state protocol models](model_check/) | Delivery, duplicate, retry, and stalled state machine examples. |
| [Systems & GPU kernels](systems/) | Custom shaders, 10M-row compute, zero-trust FFI, and the [SoA table benchmark](systems/soa_perf_bench.ax). |
| [Billing demos](billing/) | Verified billing arithmetic, overflow counterexample, and full-stack split example. |
| [Bootstrap & multi-file](bootstrap/) | Minimal [self-host target](bootstrap/), [multi-file imports](bootstrap_multifile/), and a [workspace escrow](workspace_escrow/) project. |
