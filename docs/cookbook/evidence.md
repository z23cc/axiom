# Check a search result before calling it

You want to subtract a processing fee without returning a negative
balance. Search has found a function called `net`. Before recommending it,
check both the policy for an excessive fee and the evidence for that policy.

Save the candidate as `billing.ax`.

```axiom
module billing

/// Deduct the fee, stopping at zero.
pub fn net(balance: u64, fee: u64) -> u64
    ensures |r| { r <= balance }
    ensures |r| { if fee <= balance { r == balance - fee } else { r == 0 } }
{
    if fee <= balance { balance - fee } else { 0 }
}

fn main() -> u64 {
    net(3, 4)
}
```

## Locate the public symbol

```sh
axiom doc search net --path billing.ax --public-only --json
axiom doc show billing::net --path billing.ax --public-only --json
```

Check the exit status before parsing stdout. Expect schema
`axiom.doc.query.v1` and a result with path `billing::net`. If there are
several candidates, match the module and signature before choosing one.
Here the parameters are both `u64`, so swapping the balance and fee
would still type-check. Preserve their order.

## Verify the clause that matters

```sh
axiom doc contracts billing::net --path billing.ax --public-only --verify --json
axiom check billing.ax --json
axiom run billing.ax
```

The contract query returns `verification` equal to `proven` and two
postconditions. The first alone would permit returning the original
balance for every call. The second specifies the result on both sides
of the boundary. In the check report, look for the `billing.net#` symbol
in `tier1_verifications` with status `PROVEN`. The `UNCHECKED` row for
`main` belongs to the example caller. The run returns `0`.

If verification is missing or reports `not_checked`, retain the declaration
as a candidate and obtain a check for the same source revision. If you
need an excessive fee to leave the balance unchanged, reject this candidate
even with a successful proof. Its policy differs from yours.

When reporting the decision, include the file, symbol, relevant clause and
verification status. Keep the sample call separate so the next reader can
tell which behavior was observed and which was proved.

See [API queries](../doc-queries.md) for result limits and
[functions and contracts](../reference/contracts.md) for the caller's obligations.

[Cookbook](README.md) · [All documentation](../README.md)
