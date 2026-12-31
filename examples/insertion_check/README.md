# Insertion sort by adjacent swaps

Run from the repository root with Z3 available.

```sh
cargo build --locked --bin axiom --example insertion_check
target/debug/examples/insertion_check examples/insertion_check/sort.ax > proof.json
python3 - <<'PY'
import json, pathlib, tempfile, subprocess
report = json.load(open("proof.json"))
assert report["status"] == "proven"
with tempfile.TemporaryDirectory() as tmp:
    for part in ("annotated_source", "induction_source"):
        path = pathlib.Path(tmp, part + ".ax")
        path.write_text(report[part])
        subprocess.run(["target/debug/axiom", "check", str(path),
                        "--no-cache", "--json"], check=True)
PY
```

The example checks one source pattern for arbitrary vector lengths.
It accepts the [sort.ax](sort.ax) structure with a consumed `Vec<u64>`, distinct
renamings of its bindings, comments, spacing and optional measures
`decreases { v.len() - i }` and `decreases { j }`. The comparison of
the two elements can be > or >= for ascending, < or <= for descending.
Exit 0 means the template matched and all proof cases succeeded.
Exit 3 means unsupported or inconclusive. Rejection alone supplies no
counterexample. The report binds the input by SHA-256 and includes the two
generated modules for inspection. Run the checker on the original file
to re-establish that binding.

## Why the induction covers every position

For ascending order, call the edge ending at k ordered when the element
at k - 1 is at most the element at k. Only indices 1 through length - 1
have such an edge. Descending order reverses the element comparisons.

1. The empty prefix is ordered. At outer index i all edges ending before
   i are ordered. If i is below the length, include element i and start
   the inner cursor j at i. Only the edge ending at j may be unordered.
2. Also maintain a bridge from position j - 1 to j + 1 whenever both
   are inside the extended prefix. This condition is vacuous at entry.
3. A swap orders the edge at j. The bridge orders the edge at j + 1
   after the swap. The old edge at j - 1 supplies the bridge for the
   new cursor j - 1. The shift proof uses the induction hypothesis at
   an arbitrary k and, when j > 1, at j - 1. Both are available because
   the hypothesis holds simultaneously for every edge.
4. The inner exit guard settles the remaining edge if one exists.
   Incrementing i gives the next ordered prefix. At outer exit the
   prefix covers the vector. The two natural measures j and length - i
   strictly decrease in their respective loops.
5. The shift preserves the length and the number of occurrences of an
   arbitrary key in the changed pair. Every other position is unchanged.
   All remaining transitions leave the vector alone. By induction the
   output therefore has exactly the input multiplicities.

## Stability of the swap trace

Each occurrence starts with its own input position as a tag. A swap moves
the two tags with their keys. The top-level status and obligation count
still describe bounds and sorting. Read `stability` separately.

* For `>` and `<`, `stability.status` is `proven`. The report includes
  the specialized [tracking program](stability.ax) as `stability.source`
  and its own obligation count. Pick any two equal input elements with
  positions left < right. Each update to p and q applies the same adjacent
  transposition as the two writes. Both positions keep the observed key.
  Their order can reverse only if they are swapped with one another,
  which a strict comparison precludes. Empty and singleton inputs have
  no such pair.
* For `>=` and `<=`, sorting succeeds with exit 0 and
  `stability.status` is `counterexample`. On keys [0, 0] the interpreter
  runs the tracked loop without the stability assertions and returns
  positions [1, 0]. The witness lists tags in output order, also [1, 0]
  for this two-element transposition.

The checker removes the expected observer operations and loop annotations
from the tracking program and compares the remaining loop statements
against the recognized canonical sort. It trusts the fixed observer
initialization, position updates and interpretation of tags. The tags
are conceptual for plain u64 values. [argsort.ax](argsort.ax) returns
actual original indices and has separate exhaustive short-input tests.
This proof does not certify that independent implementation.

## Trust boundary

Native `infer-specs` proves bounds and length preservation and checks
progress in a separate probe if a measure is absent. Those annotations
alone do not assert sorting. The Rust example checks the exact typed
source against the template and specializes [induction.ax](induction.ax)
to the comparison. Axiom checks the individual lemmas. Their composition
uses the induction argument above and trusts the template recognizer
and specialization. The template correspondence is not a machine-checked metatheorem.
No claim covers general record sorts, resource limits or compiled machine code.

See the [benchmark](../../bench/verification/insertion.md) for the
accepted patterns, rejection controls and interpreter comparisons.
