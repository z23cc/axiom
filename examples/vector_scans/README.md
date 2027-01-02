# Proving a vector scan at an arbitrary index

Run from the repository root with Z3 on PATH. The example starts with
postconditions and termination measures but no loop invariants. The
following commands leave the example unchanged.

```sh
make build
./axiom check examples/vector_scans/scans.ax --json
sh bootstrap/tests/loops.sh "$PWD/target/bootstrap/axiomc-native"
```

The input `k` is an ordinary argument. Each function computes its result
independently of `k` and allows every index. A proof for an arbitrary
`k` therefore describes all relevant elements of that same result. No
element is read when the guard excludes its index.

| Function | What the postcondition establishes |
| --- | --- |
| `maximum` | An upper bound on every element. It does not require that the bound occurs. |
| `locate` | The first matching index, or the length if there is no match. |
| `copy` | Equal length and equal values at every valid index. |
| `argmax` | A valid index of a maximum, choosing the earliest tie. Requires a nonempty vector. |
| `inversion` | Right endpoint of the first strictly decreasing adjacent pair, or the length if sorted. Requires a nonempty vector. |

For `argmax`, the loop maintains `best < i` so the witness is already
inside the scanned prefix. On equal values the contract requires the
chosen index to be no later than any tied position. Changing the update
from `>` to `>=` violates this obligation on repeated maxima.

For `inversion`, the loop starts at one. Its lower bound protects
`v[i - 1]`, and the prefix property excludes every earlier inversion.
This verifies the detector. It does not prove that a sorting routine
preserves the input multiset.

See `bootstrap/tests/loops.sh` and `bootstrap/tests/proof-mix.sh` for the self-hosted proof and execution checks.
