# Give a caller a contract it can use

A caller placing a group on a waiting list needs one answer before it
changes any state. Will **everyone** fit? Returning the number of seats left
can be ambiguous. An empty request and a rejected request both leave the
same count. Expose the decision directly so a caller can distinguish them.

Save this module as `booking.ax`. A group of zero fits by policy. The two
examples on the public function pin down the boundary at the last seat.

```axiom
module booking

/// Accept the entire group, including an empty group, or reject it.
///
/// ```axiom
/// assert_eq(fits(8, 8), true);
/// assert_eq(fits(8, 9), false);
/// ```
pub fn fits(available: u64, requested: u64) -> bool
    ensures |ok| { ok == (requested <= available) }
{
    requested <= available
}

fn main() -> bool {
    fits(0, 0)
}
```

## Check the promise and audit contract strength

```sh
./axiom check booking.ax --json
./axiom run booking.ax
./axiom spec-audit booking.ax --json
./axiom doc booking.ax --json
```

The check reports `"status":"ok"` with `fits` proven, `run` returns `true` for the
empty group, `spec-audit` confirms `"verdict":"TIGHT_CATEGORICAL"`, and `doc --json`
extracts the API docstrings and signatures.

## Inspect the API as an agent would

```sh
./axiom graph booking.ax --json
./axiom capsule booking.ax fits --json
```

`graph` exposes the canonical `SpecHash`, `ImplHash`, and `WitnessHash` for `fits`,
while `capsule` returns a compact contract-only context bundle (signature, contracts,
callee `SpecNode`s without callee bodies, and live `spec_audit`).

**Try a policy change.** Suppose groups of zero must now be rejected.
Changing the implementation alone breaks the contract at `(0, 0)`. Update the
contract through `./axiom propose-spec` (to inspect caller blast radius and
distinguishing traces) alongside the implementation, then rerun `./axiom check`
and `./axiom run`.

For the full agent workflow, see [Post-Text Agent Substrate](../post-text-substrate.md)
and [AI Tools & MCP](../ai-tools.md). To split the program into several files,
follow [Getting started](../getting-started.md).

[The Axiom Book](README.md) · [Language Reference](../reference/README.md) · [Cookbook](../cookbook/README.md)
