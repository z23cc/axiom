# Invariant inference for Vec scans

Run from the repository root with Python 3 and Z3 on PATH. Set `BASELINE`
to the frozen `observer/base` executable. The inputs are embedded in
[scans.py](scans.py) and do not depend on an external fixture.

```sh
python3 -B bench/verification/scans.py "$BASELINE" > scans-before.json
python3 -B bench/verification/scans.py target/debug/axiom --require-all > scans-after.json
```

Compare rows by `case` and confirm that `source` matches byte for byte.
The default accepts unresolved targets for baseline measurement.
`--require-all` also exits 1 on any unresolved target. Both modes reject
invalid edits, inconsistent reports, missing controls and lost proofs.

## What each function promises

Each input contains one pure function and one loop. The only precondition
is `k < v.len()` for an arbitrary observed index. This excludes empty
vectors. At the start of each iteration the prefix ends just before
`i`. A handwritten fact of the form `k >= i || P(k)` establishes the
property once that prefix includes the observed index.

| Function | Result for the supplied k | Manual obligations |
| --- | --- | ---: |
| maximum | At least v.get(k), with best initialized to zero | 17/17 |
| minimum | At most v.get(k), with best initialized to U64.MAX | 17/17 |
| locate | Match x or return the length, with no earlier match at k | 19/19 |
| copy | Preserve length and the element at k | 17/17 |
| mask | Preserve length and set element k to the low eight bits of v.get(k) | 17/17 |

The extrema contracts establish one-sided bounds. They do not require
the returned value to occur in the input. The contracts observe one k
per invocation. For example, repeatedly pushing `v.get(k)` satisfies the
copy postcondition. The intended implementations scan independently of k.

The five bare targets remove both `invariant` and `decreases` from the
manual programs. Three more rename the parameters, locals and result
binder for minimum, locate and mask. Three partial targets keep the
index bound for maximum, the rank for locate, or both index and output
length facts plus the rank for copy. The complete maximum, locate and
copy templates must keep their proofs and original bytes.

## Negative controls

Each mutation must remain unchanged and unproved. To distinguish a
failure due only to missing annotations, the same mutation in the
fully annotated template must produce `PROOF_FAILED`. The following
witnesses explain the faults independently of which obligation fails.

| Mutation | Witness |
| --- | --- |
| Reverse the maximum comparison | [1], k = 0 returns 0 |
| Reverse the minimum comparison | [1], k = 0 returns U64.MAX |
| Return on a mismatch | [1], x = 2, k = 0 returns 0 |
| Skip the first index | [2, 2], x = 2, k = 0 returns 1 |
| Always copy index zero | [1, 2], k = 1 gives 1 instead of 2 |
| Push twice | [1], k = 0 produces length 2 |
| Mask with 127 | [128], k = 0 produces 0 instead of 128 |
| Increment by zero | [1], k = 0 never progresses |
| Claim i stays strictly below the length | [1], k = 0 violates the invariant at loop exit |

## Checks and baseline

The script reuses the [threshold CLI helpers](threshold.py) to isolate
invocations and check input bytes. It runs `check --no-cache --json`
before and after `infer-specs --json`, then separately on the handwritten
control after the second inference pass. A proof requires a clean exit,
no diagnostics or holes, the expected symbol, `PROVEN` at `SMT_T1` and
all obligations proved with a positive count. Fallback never earns credit.

Both inference reports must agree with the uncached verdicts. Only proved
invariant clauses may be inserted at the end of the existing loop header.
Their text and order must match the report, in one block or separate
blocks. The checker targets these simple expressions without nested
blocks. Signatures, contracts, existing annotations and executable code
must remain intact. A second pass must report no additions and preserve
the exact source and verdict. The benchmark never executes the loops.

Frozen SHA-256
`3f75e37442667d3dbd0a86ae97b071792935ef73e90ce24083544763cd26951d`
on Darwin arm64, Python 3.14.7 and Z3 5.3.3 yielded 23 idempotent cases.
All eight bare and renamed targets returned `FALLBACK_SIM` before and
after inference. All three partial targets returned `PROOF_FAILED` both
times. All 11 positive manual controls verified, all three protected
proofs survived, and all nine negatives were withheld. All nine annotated
mutations returned `PROOF_FAILED`. The default run exited 0 and the strict
run exited 1 with the same JSON results.
