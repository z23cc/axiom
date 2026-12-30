# Checking cluster sums

`cluster-sim` runs one interpreter per node. A module supplies
`on_init(node, num_nodes)`, `on_message(node, src, kind, payload, msg_id)`
and `node_metric(node) -> u64`. Keep the metric read-only. The simulator
adds the node values in a `u128` so totals above `u64::MAX` remain observable.

## Choosing a check

The existing `expected_cluster_sum(num_nodes: u64) -> u64` sets an upper
bound. Each successful delivery, including a duplicate, checks that the
sum is at most this bound. Drops and initialization alone trigger no
upper-bound checks. With only this hook, a reported snapshot after all
messages were dropped is diagnostic. A lower sum still satisfies the bound.

To require an exact total when the queue drains, define this optional
function in the module. For a ledger starting with 1,000 units per node,
the assertion would be

```axiom
fn expected_final_sum(num_nodes: u64) -> u64 {
    num_nodes * 1000
}
```

Either hook can run alone or both can run together. Each target is computed
in a fresh interpreter from the seed and node count. The exact comparison
runs once per quiescent seed, even if initialization sent nothing or the
network dropped every message. It reuses the last delivery measurement
when available. A deficit or surplus fails. For example, losing a transfer
can leave a three-node ledger at 2,850. A final target of 3,000 catches
that loss. Enable this check only when the protocol promises the total
under the configured network faults.

## Reading and replaying results

- `invariant_checks` counts delivery comparisons and `final_checks` counts
  exact comparisons, including mismatches. `unchecked_seeds` counts seeds
  with neither. `last_run` records both counts, the upper bound
  (`expected_sum`), the evaluated exact target (`expected_final_sum`),
  the measured `final_sum` if available, and pending messages.
- A seed gets up to 80 network actions. Draining on action 80 qualifies.
  Pending work increments `step_limit_seeds` and skips the exact check.
  Such a seed may already have delivery checks.
- A fault stops the run with `CLUSTER_BUG_FOUND`. An earlier delivery
  failure takes precedence over a final assertion. Invalid target signatures
  for the final hook or errors computing targets are simulator errors.
  Otherwise any step-limit seed or zero comparisons across the run yields
  `CLUSTER_INCONCLUSIVE`. `CLUSTER_VERIFIED` covers only observed checks.
  Unchecked seeds can coexist with checked seeds in an upper-bound-only run.
- Pass the reported `replay_seed` to `--seed` with the same module.
  `sim://cluster:0x1/3/100/0` selects seed 1, three nodes, 100% drops
  and 0% duplicates. The URI replays the original schedule. Shrinking
  tries shorter schedules using messages actually in flight. A final
  failure must still drain the queue and reproduce the same fault,
  including the observed and expected sums for a mismatch. Its trace
  can be empty. Shrinking does not guarantee a shortest schedule.

These bounded simulations cannot establish eventual delivery, convergence
of individual replicas, or correctness for every schedule.
