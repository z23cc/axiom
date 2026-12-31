# Threshold loop inference

Run the local benchmark from the repository root with Python 3 and Z3 on
PATH. The script calls the specified Axiom executable in fresh processes.
It never executes a loop body.

```sh
python3 -B bench/verification/threshold.py target/debug/axiom > threshold.json
```

For acceptance of a new build, add `--require-all`. This also exits 1 when
any valid loop remains unresolved. The default mode allows missing coverage
so that a baseline can be recorded. Both modes exit 1 on a failed control,
unexpected source change, inconsistent proof report or measurement error.
Compare rows by `case` and check the original `source` strings before comparing
results. Keep the executable SHA-256, host and Z3 version with each report.

## What is measured

Each case has one top-level loop. The original nine inference targets start the index at
zero, advance it by one per iteration up to `n`, and add a fixed positive
stride to the accumulator only when the index is below `cap`. The result
is the initial value plus the stride times the smaller of `n` and `cap`.

```axiom
pure module sample
fn bounded(n: u64, cap: u64) -> u64
    ensures |r| { if n < cap { r == n } else { r == cap } }
{
    let mut i: u64 = 0;
    let mut a: u64 = 0;
    while i < n invariant { i <= n } {
        if i < cap { a += 1; }
        i += 1;
    }
    a
}
```

For strides 2, 3 and 8, both inputs are bounded by `U64.MAX / stride`.
For a read-only `start` parameter, both bounds allow for the initial value,
using `(U64.MAX - start) / stride`. The unit-stride, zero-start version
has no precondition. The renamed case changes the input and local names.

Each valid case has a separate manual control with the same function
contract and body. It adds the counter bound, a piecewise relation between
the accumulator and the current index, and `decreases { n - i }`. In the
example the relation is `if i < cap { a == i } else { a == cap }`.
The control must verify without strengthening the input domain. Its facts
are never passed to the inference run.

## Acceptance checks

- Check the original and the emitted `annotated_source` independently with
  `check --no-cache --json`. Require clean Tier 0 diagnostics and no holes.
  A proof requires a successful exit, `SMT_T1`, `PROVEN` and a positive
  number of obligations with every one proved. Check both proof counts
  reported by `infer-specs --json` against these observations.
- Verify that every CLI call leaves its input file byte-identical. Allow
  only verified invariant insertions after the original loop header and
  before the body. Preserve the signature, contract, existing annotations
  and all program statements. Compare the inserted expressions directly
  with the inferred clauses in order. A single block or several blocks
  can contain the new clauses. No particular formula is required.
- Run `infer-specs` again on the emitted source. It must report no further
  clauses, return identical bytes and retain the rechecked verdict.
- Count existing proofs separately from new proofs. An initial proof must
  remain unedited. The complete handwritten case must already be proved.
  An invalid control must receive no proof and no changes. A withheld
  result describes the inference decision and does not imply that a
  counterexample to the intended fault was found.

## Measured baseline

Darwin arm64, Python 3.14.7, Z3 5.3.3. The local debug executable had
SHA-256 `304b2d2b3443ef29add5ca673a602964b0bacb5cd7ea3d7c277efda49e4a8509`.

| Case | Original and uncached recheck | Manual obligations proved |
| --- | --- | ---: |
| bound | PROOF_FAILED | 12/12 |
| bare (no annotations) | FALLBACK_SIM | 12/12 |
| renamed | PROOF_FAILED | 12/12 |
| ranked (existing decreases) | PROOF_FAILED | 12/12 |
| twice, triple, eight | PROOF_FAILED | 20/20 each |
| offset | PROOF_FAILED | 20/20 |
| offset_triple | PROOF_FAILED | 28/28 |
| complete | PROVEN | Already annotated |
| Seven negative controls | PROOF_FAILED | Not applicable |

The nine valid inference targets remained unresolved. All nine manual
controls verified. One existing proof was preserved. No new proof or
annotation was published. All 17 rows were idempotent.

The negative cases change the saturated result to `n`, double the update,
make the threshold inclusive, stall the index, skip alternate indices,
assert the incorrect invariant `a == i`, or remove both overflow bounds
at stride 3. For example, `n = 1, cap = 0` distinguishes the inclusive
guard and permits a stalled loop to run indefinitely. The checks concern
this fixed family of scalar programs and do not establish termination
or inference coverage for arbitrary loops.

## Changing rates after the threshold

The extended suite keeps the original 17 inputs and adds six pairs. Both
branches update the same accumulator. The early and late rates are (1,3),
(3,1), (2,5), (5,2), (4,7) and (8,3). For each pair, the initial value is a
parameter. Only the number of iterations is bounded by the available space
divided by the larger rate. The threshold may exceed the total iteration
count. The second branch must establish that subtracting the threshold
from the processed count is safe. Each negative control increments the late
rate by one in the body without changing the contract.

The pre-ICE executable built from the first benchmark commit left all
15 targets unresolved, preserved the complete handwritten proof and left
all 13 negative controls unchanged. The original 17-row results above
describe the first version of the suite. Use the same extended script for
both executables when comparing all 29 rows.
