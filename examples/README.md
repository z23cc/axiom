# Axiom examples

Run commands from the repository root after [building the CLI](../README.md).

| Example | What to inspect |
| --- | --- |
| [Freestanding kernels](bare/README.md) | Cross-compile AArch64, x86-64 and RV64 boot stubs and inspect their ELF entry points. |
| [Pure inventory check](pure_core.ax) | `axiom check examples/pure_core.ax --json` shows exactly what was proved. |
| [Views and proof requests](proof_views.ax) | Inspect the vector contract, a checked loop and a secret-independent return value. |
| [Typed holes](ai_typed_holes.ax) | Inspect unfinished code with `axiom holes examples/ai_typed_holes.ax --json`. |
| [Duplicate credit](distributed_buggy.ax) | Ask the simulator for a failing network trace. |
| [Message deduplication](distributed_idempotent.ax) | Compare delivery under the same seed. A dropped transfer can still lose value. |
| [Maximum propagation](distributed_max.ax) | Explore a second aggregation rule under reordering. |

For a small application start with [the ledger](ledger/README.md). It includes
pure state transitions, a loopback HTTP preview and a WASI entry point.

Other examples cover [billing](billing/), [verification](verification/),
[systems and GPU work](systems/), [bootstrap](bootstrap/),
[multi-file compilation](bootstrap_multifile/) and a [workspace](workspace_escrow/).
[Versioned showcases](archive/) remain available for reproducing older results.
