# Indirect Vec reads under bounded quantifiers

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to a frozen Axiom executable. The baseline below exits 1.

```sh
python3 -B bench/verification/gather.py "$BASELINE" > gather-before.json
python3 -B bench/verification/gather.py target/debug/axiom > gather-after.json
```

Each input goes through a fresh `axiom check --no-cache --json` process.
The JSON includes the executable SHA-256, original source, proof records
and totals. Compare rows by `case` and confirm identical source.

## Properties

The following case instantiates a universal comparison at an arbitrary k.

```axiom
pure module gather
fn query(v: Vec<u64>, ids: Vec<u64>, k: u64) -> bool
    requires { Range.new(0, ids.len()).all(|i| ids[i] < v.len()), Range.new(1, ids.len()).all(|i| v[ids[i - 1]] <= v[ids[i]]), k > 0, k < ids.len() }
    ensures |r| { r == true }
{
    v[ids[k - 1]] <= v[ids[k]]
}
```

The first premise bounds every selected index, including the first.
The second orders the selected values. The bounds on k make both
positions valid. The indices may repeat or appear in any order.

Seven positives cover the index bound at k, ascending and descending
adjacent pairs, empty and singleton index vectors, and two Boolean
variants. The latter instantiate the expanded relation at k and compare
its universal form with the original universal comparison. For adjacent
values a and b the expanded relation is
`(a < b || a == b) && !(a > b)`. All quantified expressions use `all`.

## Negative controls

- Valid indices alone allow v = [1, 0] and ids = [0, 1], an inversion.
- A repeated index permits equal neighbors. For v = [1] and ids = [0, 0],
  strict increase fails at k = 1. For v = [1, 2] and ids = [0, 1],
  the reverse comparison fails at k = 1.
- For v = [] and ids = [0], the selected value is out of bounds even
  though the index position is valid and the selected index is at most
  the length. The quantified and direct self-comparisons test whether
  the verifier checks read safety even for a tautological equality.
- An unguarded ordering precondition can itself read out of bounds,
  as with v = [] and ids = [0, 0]. Starting an adjacent comparison at
  zero also permits an invalid predecessor, even with valid indices.

Every positive must have a clean, hole-free `SMT_T1` proof, a positive
number of fully proved obligations and exit 0. A negative must remain
unproved with exit 2. The benchmark reports `PROOF_FAILED` separately
from `FALLBACK_SIM`. Fallback supplies no counterexample. A wrong
verdict, changed input, malformed result or unresolved positive exits 1.

## Frozen run

On Darwin arm64, Python 3.14.7 and Z3 5.3.3 the frozen debug executable
had SHA-256
`a5ae4280722955352805adf20078f92c8195c3225ebe29aa88b9621a8d9a55d4`.
All seven positives fell back. The direct unguarded read failed with
`vec_index_out_of_bounds`. The other seven negatives fell back.
No negative was proved. The 15-case run exited 1.
