# Check a finite Axiom transition system

Use the standalone Cargo example for two questions about one initial state.

- **Invariant (AG safe)**. Does `safe` hold at every reachable state, including the initial state and states visited after a goal?
- **Eventuality (AF goal)**. Does every maximal execution visit `goal` at least once? A maximal execution is infinite or ends where no action is enabled. A goal at the initial state already meets this condition.

Ordinary simulation samples schedules. This example enumerates the actions of a finite model. A successful result covers exactly the model supplied. The checker assumes **no fairness**. A scheduler may repeatedly choose a retry even when a successful action is enabled. To check a bounded retry policy, encode its counter and enforced limit in the model. The tool does not implement general temporal logic, unbounded queues or arbitrary distributed programs.

## Run and replay

From the repository root, build once and run the example.

```sh
cargo build --locked --example model_check
mc=target/debug/examples/model_check
models=examples/model_check
"$mc" "$models/delivery.ax"
"$mc" "$models/retry.ax" > retry.json || test "$?" -eq 2
"$mc" "$models/retry.ax" --replay retry.json
```

A check writes one JSON object. Exit 0 with `holds` requires exhaustive exploration and both properties. Exit 2 with `counterexample` supplies a witness. Exit 3 with `inconclusive` supplies a reason, including exhausted budgets or an interpreter fault. Invalid input and failed replay exit 1 with a diagnostic on stderr.

The examples model a request queued (0), applied (1), missing an acknowledgement (2), confirmed (3) or applied twice (4). Action 0 advances the protocol. Action 1 loses the acknowledgement. The goal is confirmation and the invariant forbids a second application.

| Model | States | Action probes | Stored edges | Exhaustive | Result and witness states |
| --- | ---: | ---: | ---: | --- | --- |
| [delivery](../examples/model_check/delivery.ax) | 4 | 8 | 4 | yes | Both hold |
| [duplicate](../examples/model_check/duplicate.ax) | 5 | 8 | 4 | no | Invariant violated at 0 → 1 → 2 → 4 |
| [stalled](../examples/model_check/stalled.ax) | 4 | 8 | 3 | yes | Deadlock at 0 → 1 → 2 |
| [retry](../examples/model_check/retry.ax) | 4 | 8 | 4 | yes | Cycle at 0 → 1 → 2 → 1 |

Each `witness.actions[i]` takes `states[i]` to `states[i+1]`. For retry, actions are `[0,1,0]`. The zero-based `loop_start: 1` points to the earlier occurrence of the final state. Repeat actions from that index forever. Existence of a separate path to state 3 does not guarantee eventual confirmation.

Replay checks the source SHA-256, initial state, enabled actions and exact successors with the interpreter. It also checks a final invariant violation, a goal-free path to a state without enabled actions, or a goal-free path containing a nonempty closed loop. Success prints `{"status":"replayed"}`. Replay verifies only that witness. It ignores the reported search statistics and uses the current invocation's limits. The digest identifies the source bytes and provides no authentication.

## Write a model

Supply one standalone `pure module` with no imports or holes. The tool runs Tier 0 and requires these function signatures. The state must encode **all** information relevant to future behavior. Give each nondeterministic choice a distinct action number.

```axiom
pure module counter

fn initial() -> u64 { 0 }
fn action_count() -> u64 { 2 }
fn enabled(s: u64, a: u64) -> bool { s < 512 }
fn transition(s: u64, a: u64) -> u64 { s + 1 }
fn safe(s: u64) -> bool { s <= 512 }
fn goal(s: u64) -> bool { s == 512 }
```

Here both actions have the same successor. The reachable graph has 513 distinct states, 1,026 probes and 1,024 edges. All action IDs in `0..action_count()` are probed at each expanded state. An action is disabled only when `enabled` returns false. A failed precondition, failed assertion or evaluation fault stops the check. Each call uses a fresh Axiom interpreter with seed 0. The checker relies on deterministic, terminating, pure model functions and the interpreter's semantics. It does not establish that a real implementation refines the model.

## Search and limits

The [engine](../examples/model_check/model.rs) uses breadth-first search with exact u64 identity and discovery parents. It prioritizes the first unsafe state in breadth-first order. After the reachable graph is complete, an iterative depth-first search from the initial state skips goal states. It detects a deadlock only at a state with **no** outgoing edges, and a cycle only on a return to the active path. In a finite graph any infinite goal-free execution must repeat a state. The search includes every enabled edge, including self-loops and parallel edges.

`exhaustive` describes completion of the reachable graph, independently of the verdict. Early safety failure gives a concrete path with `exhaustive: false`. A limit or fault before completion leaves eventuality undecided. Graph storage scales with the number of distinct states and retained edges.

| Option | Default | Meaning |
| --- | ---: | --- |
| `--max-states` | 10000 | Distinct states retained, counting the initial state |
| `--max-probes` | 100000 | Calls to `enabled`, including disabled actions |
| `--max-steps` | 10000 | Interpreter step budget for each individual model call |

These are search and interpreter limits. They do not cap total process memory or wall time. Run trusted model code. For example, `"$mc" "$models/delivery.ax" --max-probes 7` exits 3, while 8 probes suffice.

Run `cargo test --locked --test verification -- finite_model::` to check the examples, invalid witnesses, model restrictions, budget boundaries and faults. The independent two-state baseline covers all 16 directed graphs and all four goal sets. With initial state 0, eventuality holds exactly when 0 is a goal or its only successor is 1 and 1 is a goal.
