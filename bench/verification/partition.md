# Local boundary proofs for Vec bisection

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to a frozen copy of the original Axiom executable.

```sh
python3 -B bench/verification/partition.py "$BASELINE" > partition-before.json
python3 -B bench/verification/partition.py target/debug/axiom --require-all > partition-after.json
```

Match rows by `case` and confirm identical `source` before comparing
proofs. The default permits unresolved targets for baseline measurements.
`--require-all` also exits 1 on any unresolved target. Either mode rejects
inconsistent reports, invalid edits, failed controls or lost proofs.

## Contract

All inputs have **no preconditions**. The three postconditions bound the
index and inspect only its two neighbors. For the ascending lower bound
the original input is

```axiom
pure module scans
fn partition(v: Vec<u64>, key: u64) -> u64
    ensures |r| { r <= v.len(), r == 0 || v.get(r - 1) < key, r == v.len() || v.get(r) >= key }
{
    let mut lo: u64 = 0;
    let mut hi: u64 = v.len();
    while lo < hi decreases { hi - lo } {
        let mid = lo + (hi - lo) / 2;
        if v.get(mid) < key { lo = mid + 1; } else { hi = mid; }
    }
    lo
}
```

| Case | Branch advancing lo and comparison at r − 1 | Comparison at r |
| --- | --- | --- |
| ascending_lower | < key | ≥ key |
| ascending_upper | ≤ key | > key |
| descending_lower | > key | ≤ key |
| descending_upper | ≥ key | < key |

The names refer to the usual bounds on sorted data. The proof covers
empty and unsorted vectors too. It cannot establish a global partition
or the first matching element. For example, the ascending lower search on
`[9, 1, 7]` with key 5 returns 2. Both neighboring comparisons hold even
though 9 appears before that boundary.

## Handwritten controls

The ascending lower control keeps the original rank and adds

```axiom
invariant { lo <= hi, hi <= v.len(), lo == 0 || v.get(lo - 1) < key, hi == v.len() || v.get(hi) >= key }
```

Initially both element checks are guarded. While the interval is nonempty,
`lo <= mid < hi`. Moving lo makes mid the new predecessor. Moving hi makes
mid the new right boundary. Each branch preserves the other neighbor and
decreases the gap. At exit lo equals hi, giving the two guarded facts at
the same index. Each of the four comparison pairs has a second target
with renamed function, arguments, result binder and locals. Four complete
handwritten inputs are also protected against edits.

Each negative control mutates the target and its fully annotated counterpart
in the same place. The latter must return `PROOF_FAILED`. The witnesses
below explain the faults independently of which obligation fails first.

| Mutation | Witness |
| --- | --- |
| include_equal | [5], key 5 advances past equality on ascending lower |
| exclude_equal | [5], key 5 stops before equality on descending upper |
| wrong_successor | [5], key 5 violates the strict right postcondition at r = 0 |
| wrong_predecessor | [6], key 5 violates the reversed left postcondition at r = 1 |
| stalled_lo | [0], key 1 repeats lo = 0 |
| stalled_hi | [1], key 1 repeats hi = 1 |
| underflow | [1], key 1 subtracts one from mid = 0 |
| relative_mid | [0, 0, 0], key 1 cycles between lo = 2 and lo = 1 |
| past_end | An empty vector returns 1 |
| false_bound | An empty vector violates the handwritten strict bound at entry |

## Measurement

[partition.py](partition.py) reuses [scans.measure](scans.py) and its
single-function module name. Separate `check --no-cache --json` processes
verify each input and the exact output of `infer-specs --json`. After
the second inference pass, a separate uncached check verifies each manual
control. Only clean `SMT_T1` proofs with all obligations proved count.
Both reports must agree with the proof counts. Only proved invariant
insertions matching reported text and order may follow the original
header. The second pass must preserve the source and verdict and report
no additions. The harness never runs the generated loops.

The frozen debug executable had SHA-256
`011cc7b7da178e31a40778bccab7c2c25d8e1e31d7c7177c8566adf06e676228`
on Darwin arm64 with Python 3.14.7 and Z3 5.3.3. All eight targets returned
`PROOF_FAILED` before and after inference. Each manual control proved
34/34 obligations. All four existing proofs survived. All ten negatives
remained unchanged and unproved, with `PROOF_FAILED` on their annotated
counterparts. All 22 cases were idempotent. The default run exited 0
and the strict run exited 1 with identical JSON.
