# Check a search result before calling it

You want to subtract a processing fee without returning a negative
balance. Search has found a function called `net`. Before recommending it,
check both the policy for an excessive fee and the evidence for that policy.

Save the candidate as `billing.ax`.

```axiom
module billing

/// Deduct the fee, stopping at zero.
pub fn net(balance: u64, fee: u64) -> u64
    ensures |r| { r <= balance, if fee <= balance { r == balance - fee } else { r == 0 } }
{
    if fee <= balance { balance - fee } else { 0 }
}

fn main() -> u64 {
    net(3, 4)
}
```

## Locate the public symbol and inspect its contract capsule

```sh
./axiom graph billing.ax --json
./axiom capsule billing.ax net --json
```

Check the exit status before parsing stdout. `graph` provides the stable
`SpecHash`, `ImplHash`, and `WitnessHash` for `net`. `capsule` returns its
signature, `requires`/`ensures` clauses, contract-only dependency specs, and
live anti-spec-hacking verdict. Here both parameters are `u64`, so preserve
their order carefully.

## Verify the clause that matters

```sh
./axiom spec-audit billing.ax --fn net --json
./axiom check billing.ax --json
./axiom run billing.ax
```

`spec-audit` checks whether the contract is `TIGHT_CATEGORICAL` or admits
multiple legal outputs (`UNDER_SPECIFIED` / `WEAK_TRIVIAL` with a concrete
distinguishing trace). The first postcondition alone (`r <= balance`) would
permit `return 0` for every call; the second specifies the exact result on
both sides of the boundary. `check --json` proves `net`, and `run` returns `0`.

If you need an excessive fee to leave the balance unchanged, reject this
candidate even with a successful proof — its specification differs from yours.

See [Post-Text Agent Substrate](../post-text-substrate.md) for `spec-audit`
and [functions and contracts](../reference/contracts.md) for caller obligations.

[Cookbook](README.md) · [All documentation](../README.md)
