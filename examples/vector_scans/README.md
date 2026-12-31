# Proving a vector scan at an arbitrary index

Run from the repository root with Z3 on PATH. The example starts with
postconditions and termination measures but no loop invariants. The
following commands leave the example unchanged.

```sh
run_dir=$(mktemp -d)
cargo build --locked --bin axiom
target/debug/axiom infer-specs examples/vector_scans/scans.ax --json > "$run_dir/scans.json"
python3 -c 'import json,sys; print(json.load(sys.stdin)["annotated_source"])' < "$run_dir/scans.json" > "$run_dir/scans.ax"
target/debug/axiom check "$run_dir/scans.ax" --no-cache --json
cargo test --locked --test verification -- scan_execution:: scan_order::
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
`v.get(i - 1)`, and the prefix property excludes every earlier inversion.
This verifies the detector. It does not prove that a sorting routine
preserves the input multiset.

The [execution test](../../tests/scan_execution.rs) independently compares
the inferred programs with Rust on all 121 vectors of length zero through
four over `0`, `1` and `U64.MAX`. It includes observers at the length
and at `U64.MAX`. Only the three total functions run on the empty vector.
