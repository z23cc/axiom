# Offline two-account ledger

Import `ledger` and start with `initial(left, right)`. All balances, request IDs,
account numbers and amounts are unsigned 64-bit integers. Keep the entire
returned `State` between calls, including `last_id`, `last_from` and
`last_amount`. The initial request ID marker is zero.

`apply(state, command) -> Result<Transition, LedgerError>` takes a
`new Command { id, from, amount }`. Source 0 moves funds from left to right.
Source 1 moves them from right to left. Amounts must be positive.

- A new ID must exceed the last successful ID. Gaps are allowed. On success,
  replace the state with `transition.state`. The returned `transition.event`
  is `Some(Event)` containing the accepted ID, source and amount.
- An exact retry of the last successful command returns the same state and
  `None`. Only this one command is remembered. Once a later ID succeeds,
  the old ID is stale. The maximum ID cannot be incremented or wrapped.
- On `Err`, keep the input state. No event or new state is returned.
  A failed new ID can be reused until a success reaches or passes it.

The first matching error wins.

| Code | Condition |
| --- | --- |
| 1 | Zero ID or ID older than the last success |
| 2 | Last successful ID reused with a different source or amount |
| 3 | Source outside 0 and 1 |
| 4 | Zero amount |
| 5 | Source balance below the amount |
| 6 | Destination balance would exceed the maximum u64 |

The module performs no storage or I/O. A host must serialize updates to a
given state and persist the replay fields with the balances. Deliver events
only for committed changes.

## Replay from the repository root

With the Axiom CLI on PATH, run

```sh
axiom check examples/ledger/replay.ax --strength
axiom run examples/ledger/replay.ax
axiom build examples/ledger/replay.ax --target native -o /tmp/ledger-replay --run
axiom build examples/ledger/replay.ax --target wasm -o /tmp/ledger-replay.wasm
node -e '
const bytes = require("node:fs").readFileSync("/tmp/ledger-replay.wasm")
const unexpected = () => { throw Error("unexpected host call") }
const env = { rpc_call: unexpected, clock_now: unexpected, console_i64: unexpected }
console.log(new WebAssembly.Instance(new WebAssembly.Module(bytes), { env }).exports.main())
'
```

Starting at (50, 10), ID 1 transfers 12 to the right, its retry changes
nothing, and ID 3 transfers 4 back. The final balances are (42, 18).
The example returns the left balance, printed as `42n` by Node.

The scalar contracts prove exact subtraction and addition under their
respective bounds. Each change has the same magnitude, so conservation
does not require forming a potentially overflowing sum of both balances.
Run `axiom check examples/ledger/ledger.ax --json` to inspect the Tier 1
results for `debit`, `credit` and `apply`. The postcondition on `apply`
checks all six rejection codes in priority order, both transfer directions,
the new replay fields and the emitted event. For an exact retry it checks
that every state field stays unchanged and no event is emitted.
The contract on `replay` uses these results across three calls to `apply`
to prove success with balances 42 and 18 and last ID 3.

## Check ledger contracts and replay

Run from the repository root with the self-hosted compiler:

```sh
make build
./axiom check examples/ledger/ledger.ax --json
./axiom run examples/ledger/edge.ax
sh bootstrap/tests/ledger-proof.sh "$PWD/target/bootstrap/axiomc-native"
```

The [sequence test](../../tests/ledger_sequences.rs) calls this module's
`initial` and `apply` in the Axiom interpreter. Each branch carries the
actual returned state forward and retains its input on rejection. A separate
Rust model reconstructs both balances from the opening balances and the net
flow of accepted commands in signed 128-bit arithmetic. This checks conservation
even when the two balances sum to more than `u64::MAX`.

After every command the test compares both balances and all three replay
fields. It expects one matching event on a new transfer, no event on an
exact retry, and only the first applicable error code on rejection. The
sequences include transfers in both directions, failed IDs reused later,
stale requests, conflicts and all six rejection codes.

For each opening pair `(2, 0)`, `(1, 2)` and `(u64::MAX, 1)`, the test
enumerates all sequences of length 1 through 4 over the ten fixed
`(id, from, amount)` triples in `COMMANDS`. Shared prefixes run once,
giving 33,330 calls to `apply`. A separate eight-command trace moves the
maximum amount both ways and exercises retries at the maximum ID.
Failures report the opening balances and command prefix. These checks
cover the specified inputs and interpreter only. They do not prove the
property for arbitrary histories or check host persistence or delivery.

## A JSON transfer through two hosts

`gateway.ax` takes the current state, the account authorized by the host
and a JSON body. It returns the new state and the response as values.
For example, from balances (100, 0) and account 0 send

```json
{"id":1,"from":0,"amount":42}
```

The response is `{"code":0,"left":58,"right":42,"event":true}`.
Pass the resulting state to the same call and only `event` changes to
false. A malformed request, absent field or invalid field type gives
code 7. A principal mismatch gives code 8. Both preserve the input state.
The [JSON reader](../../docs/std-json-value.md) selects the first
occurrence of a repeated key.

```sh
axiom build examples/ledger/native.ax --target native -o /tmp/ledger-local --run
axiom build examples/ledger/edge.ax --target wasi -o /tmp/ledger-edge.wasm
node examples/ledger/edge.cjs /tmp/ledger-edge.wasm
```

The native example starts a local HttpRouter, posts to `/preview` and
checks the reply. It uses a fixed account and initializes a fresh preview
per request. The WASI example applies and retries a command in memory.
Each prints 42 on success. Neither host authenticates users or persists
funds. A production host must authenticate the principal independently,
serialize state updates and commit the event with the state.

## One ledger owner under network faults

Run from the repository root with three simulated nodes. Node 0 alone owns
the balances (50, 10) and replay fields. Node 1 submits ID 1 twice (12
from left to right) and ID 3 (61 from left, always overdrawn). Node 2
submits ID 2 (4 from right to left). Every delivery calls the imported
`ledger.apply`. Sending a request never moves funds.

```sh
axiom check examples/ledger/cluster.ax
axiom cluster-sim examples/ledger/cluster.ax --seed sim://cluster:0x1/3/0/0 --json
axiom cluster-sim examples/ledger/cluster.ax --seed sim://cluster:0x3/3/0/0 --json
axiom cluster-sim examples/ledger/cluster.ax --seed sim://cluster:0x2/3/25/40 --json
axiom cluster-sim examples/ledger/cluster.ax --nodes 3 --seeds 100 --drop-pct 10 --dup-pct 30 --json
```

The replay URI encodes seed, node count, drop percentage and duplicate
percentage. Pass `last_run.replay_seed` back to `--seed` to repeat that run.

- Seed 1 without network faults exercises an exact retry. Both transfers
  succeed once, ending at (42, 18).
- Seed 3 delivers ID 2 first. Both copies of ID 1 are stale, leaving (54, 6).
- The mixed run delivers eight copies and drops four pending messages.
  A duplicate delivers a copy while keeping the original in flight.

Look for `CLUSTER_VERIFIED`, a quiescent run and `final_sum` of 60. Only
the owner contributes to `node_metric`. The simulator checks the
`expected_cluster_sum` ceiling after each delivery. The example also
declares `expected_final_sum` for an exact check at quiescence. Assertions
check individual balances, replay fields, event presence and error codes
because a repeated transfer could still conserve the total. Rejections
retain the entire previous state.

A drop can prevent a command from ever executing. Even a run that drops
everything retains 60 but exercises no handler. A run with messages still
pending after 80 steps is inconclusive (try `sim://cluster:0x1/3/0/100`).
These bounded schedules provide no consensus, persistence or reliable
delivery guarantee.

The [simulator guide](../../docs/cluster-sim.md) distinguishes the checks
after each delivery from the final equality. Try
`--seed sim://cluster:0x1/3/100/0` to drop all four messages. The report
should show zero deliveries and exactly one final comparison.

## Independently check the two balance updates

With [the proof tools](../../docs/certificates.md#per-function-alethe-evidence)
on PATH, choose fresh output directories and run

```sh
axiom prove examples/ledger/ledger.ax --fn debit --alethe debit-evidence --json
axiom prove examples/ledger/ledger.ax --fn credit --alethe credit-evidence --json
```

Each function has four obligations under its stated preconditions. These
independent certificates cover the two scalar helpers. The Tier 1 proof of
`apply` covers one transition. Host authorization, delivery and persistence
still rely on the tests and bounded simulations above.

## Conservation for arbitrary finite histories

Run `axiom check examples/ledger/conservation.ax --no-cache --json`.
Inspect `start`, `advance` and the imported `ledger__apply` for `PROVEN`.
The [proof harness](conservation.ax) keeps both opening balances fixed.
The base case uses the real initializer. The induction step takes any
state satisfying conservation and any command. It keeps the input state
on error and uses the returned state on success, including retries.

The relation compares opposite changes in the two balances. Each difference
subtracts the smaller value from the larger, so it also covers totals above
`U64.MAX` without wrapping. By induction every finite sequence using this
update rule preserves the opening total and never decreases the last ID.
The harness proves the base and step separately. It does not model storage,
event delivery or overlapping host updates.
