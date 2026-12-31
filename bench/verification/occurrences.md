# Vec occurrence counts across updates

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to the frozen executable. The baseline is expected to exit 1.

```sh
python3 -B bench/verification/occurrences.py "$BASELINE" > occurrences-before.json
python3 -B bench/verification/occurrences.py target/debug/axiom > occurrences-after.json
```

Compare rows by `case` and check that `source` matches across runs. Each
row uses a separate `axiom check --no-cache --json` process. The benchmark
records the executable SHA-256, source and Tier 1 report.

## Contract

```axiom
pure module occurrences
fn update(take v: Vec<u64>, key: u64) -> Vec<u64>
    requires { v.len() >= 2 }
    ensures |r| { r.filter(|x| x == key).count() == old(v.filter(|x| x == key).count()) }
{
    let t = v.get(0);
    v.set(0, v.get(1));
    v.set(1, t);
    v
}
```

The left count observes the returned vector. The right count observes the
input before either write. The key is an arbitrary u64 argument independent
of the swap. The literal variant checks only the multiplicity of 7.

Seven positive targets cover the swap above, its literal variant, an
exchange at arbitrary valid indices including equal indices, a conditional
exchange, count at most length, zero count on an empty vector, and count
at most two after a length-two swap. Two existing controls require the
correct final positions after a swap and unchanged length after a single
overwrite.

Six false claims must remain unproved.

- For input [7, 2] and key 7, copying the second element over the first
  gives [2, 2]. Length is preserved but the positions and both the
  parameter and literal count contracts fail. Reading the overwritten
  first element back into the second also gives [2, 2].
- For [2, 7] and key 7, writing the key to the first position doubles its count.
- For [7, 7] and key 7, the count equals the length, violating a strict bound.

## Acceptance and baseline

Every positive and existing proof requires exit 0, clean Tier 0 checks,
no holes, `SMT_T1`, `PROVEN` and a positive number of fully discharged
obligations. Any unresolved positive fails the run. Negative cases accept
only exit 2 with `PROOF_FAILED` or `FALLBACK_SIM`. The report counts the
latter separately as `withheld` because fallback supplies no refutation.
An unexpected verdict, malformed result or source change fails the run.

The frozen debug executable had SHA-256
`bb1d8fa1446ecc7ea7aab156043733a3698fad3e860ee7fb8fb9a8c83fc822c2`
on Darwin arm64, Python 3.14.7 and Z3 5.3.3. Both existing positives
proved (10/10 and 3/3 obligations). The incorrect position claim returned
`PROOF_FAILED`. All 12 count expressions passed Tier 0 and returned
`FALLBACK_SIM`, leaving seven unresolved positives and five withheld
negatives. The 15-case run exited 1.

The subsequent debug executable with SHA-256
`d1569b6379e5dfd2c2e3cb6b6a60e30faf571bc1512b9693ca20b33aae6d8924`
proved all seven count targets (30/30 obligations in total). The existing
controls and all six negative verdicts were unchanged. The run exited 0.
The five false count claims still fell back, so these results establish
no automatic counterexample generation for those claims.
