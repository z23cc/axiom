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

## Check the promise and the examples

```sh
axiom check booking.ax --json
axiom run booking.ax
axiom doc booking.ax --public-only --test --deny-missing-docs -o api
```

The check reports `PROVEN` for `fits`. The run returns `true` for the
empty group. The last command tests both calls in the comment and writes
`api/index.html`. Open it and look for `fits`. Declaring it `pub` makes the
unmarked `main` private in this module, so a public reader sees only the
function it can call.

## Inspect the API as an agent would

```sh
axiom doc search fits --path booking.ax --public-only --json
axiom doc contracts booking::fits --path booking.ax --public-only --verify --json
axiom doc examples booking::fits --path booking.ax --public-only --json
```

Use the same file and visibility filter throughout. Check the command's
exit status and the JSON schema (`axiom.doc.query.v1`), then match the
qualified name before using a result. The contracts query should return
`verification` equal to `proven` alongside the clause for `fits`.
The examples query retrieves source text. The earlier `--test`
command is what executed those assertions.

**Try a policy change.** Suppose groups of zero must now be rejected.
Changing the implementation alone breaks the contract at `(0, 0)`, even
though neither example in the comment mentions zero. Update the promise
and the implementation together, add the empty group to the examples,
then rerun all three checks. The entry point should now return `false`.

For an existing project, follow the [API query guide](../doc-queries.md)
to handle ambiguous names and limited context. To split the program into
several files, follow [Getting started](../getting-started.md).

[The Axiom Book](README.md) · [Language Reference](../reference/README.md) · [Cookbook](../cookbook/README.md)
