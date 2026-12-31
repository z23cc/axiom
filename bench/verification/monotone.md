# From adjacent comparisons to arbitrary ordered pairs

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to the frozen Axiom executable. The baseline below exits 1.

```sh
python3 -B bench/verification/monotone.py "$BASELINE" > monotone-before.json
python3 -B bench/verification/monotone.py target/debug/axiom > monotone-after.json
```

## Property

The eight targets cover `<=`, `<`, `>=` and `>` on both direct reads
and indirect reads. The example below uses the selected values in the
order given by ids.

```axiom
pure module gather
fn query(v: Vec<u64>, ids: Vec<u64>, i: u64, j: u64) -> bool
    requires { Range.new(0, ids.len()).all(|k| ids[k] < v.len()), i < j, j < ids.len(), Range.new(1, ids.len()).all(|k| v[ids[k - 1]] <= v[ids[k]]) }
    ensures |r| { r == true }
{
    v[ids[i]] <= v[ids[j]]
}
```

The first premise bounds every indirect read. The last premise compares
adjacent values. For any i < j, transitivity along the nonempty chain
from i through j yields the same relation at the endpoints. No upper
bound on the distance is imposed. In direct cases the sequence is v
itself and the indices are bounded by its length.

## Negative controls

Each row below gives a counterexample in both modes. For indirect reads
use identity indices. All positions are zero-based.

| Case | Values | i, j | Fault |
| --- | --- | --- | --- |
| reversed | [1, 2] | 0, 1 | The conclusion reverses the direction. |
| ties | [1, 1] | 0, 1 | Nonstrict order permits equality. |
| unordered | [2, 1] | 0, 1 | There is no order premise. |
| skip_head | [2, 1, 1] | 0, 2 | Starting the range at 2 omits the first edge. |
| local_only | [1, 2, 0] | 0, 2 | Only i and i + 1 are compared. |
| guarded | [1, 0] | 0, 1 | A disjunction allows any step ending in zero. |
| other_vector | v = [1, 2], w = [2, 1] | 0, 1 | The premise constrains v while the conclusion reads w. |

The wrong-vector cases explicitly bound reads from w. The script reuses
[gather.measure](gather.py) for separate `check --no-cache --json`
processes, input integrity checks and verdict validation. Every positive
must earn a clean, complete `SMT_T1` proof with a positive obligation
count. Every negative must remain unproved. The report separates
`PROOF_FAILED` from `FALLBACK_SIM`, which provides no refutation.
The benchmark exits 1 on an unresolved positive, a proved negative or
a measurement error. Compare JSON rows by `case` and verify identical
`source` before comparing verdicts.

## Frozen baseline

The debug binary copied from the verified-series checkout had SHA-256
`982e5b5c679e6b4570d37b749b932e9345b1d170160d0950881222a202d2c341`
on Darwin arm64 with Python 3.14.7 and Z3 5.3.3. All eight positive
targets fell back, with 2/3 obligations proved per direct case and 5/6
per indirect case. Twelve negative controls returned `PROOF_FAILED`.
The two ranges starting at 2 fell back. None of the 14 negatives was
proved. The 22-case run exited 1.
