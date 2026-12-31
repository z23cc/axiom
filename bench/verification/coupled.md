# Coupled arithmetic progression loops

Run with Python 3 and Z3 on PATH from the repository root. Set
`BASELINE` to the path of a frozen copy of the original Axiom executable.
Use the same script and compare the original `source` by `case`.

```sh
python3 -B bench/verification/coupled.py "$BASELINE" > coupled-before.json
python3 -B bench/verification/coupled.py target/debug/axiom --require-all > coupled-after.json
```

By default, unresolved valid cases are measured without failing the run.
With `--require-all` they also trigger exit 1. Both modes fail on invalid
edits, unstable verdicts, failed handwritten controls, negative programs
that are proved or edited, and CLI errors. The script never runs loop bodies.

## Inputs

Every target has a single top-level loop with the supplied invariant
`i <= n`. The index starts at zero, increases by one at the end of each
iteration and stops at n. The two update orders use different terms.

```axiom
while i < n invariant { i <= n } {
    sum += term;
    term += 2;
    i += 1;
}
```

For the `term_first` variant, swap the first two assignments. With initial
term 1, stride 2 and initial sum 0, the example sums odd numbers to n².
The reversed order skips 1 and includes 2n + 1, giving n² + 2n.
Each pair below checks both orders. All variables are u64. The length
and any read-only initial value parameters are each at most 1,000,000.

Let t be the initial term, s the initial sum and k the positive constant
stride. After i iterations the manual control uses the linear invariant
`term == t + k * i` and the corresponding quadratic identity.

| Order | Quadratic identity |
| --- | --- |
| sum_first | 2 sum + k i = 2 s + 2 t i + k i² |
| term_first | 2 sum = 2 s + 2 t i + k i(i + 1) |

The postcondition substitutes n for i and the result for sum, then
expresses the identity as two separate inequalities. The doubled form
avoids integer division and subtraction at zero. Each manual control adds
both invariants and `decreases { n - i }` without changing the input domain.
It is checked separately after inference and is never fed into the target.

## Acceptance

The benchmark uses the [threshold CLI helpers](threshold.py) to invoke
fresh processes and compare file bytes before and after each call.
It runs `check --no-cache --json` on the original and on the exact source
returned by `infer-specs --json`. Both must be free of Tier 0 diagnostics
and typed holes. A proof needs a successful exit, `SMT_T1`, `PROVEN` and a
positive count of fully proved obligations.

Only verified invariant insertions matching the reported clause text may
appear between the existing loop header and body. This preserves the input
domain, both postconditions, the original annotations and assignment order.
A second inference must keep the same bytes and proof status and add
nothing. JSON records both sources, the reported facts, independent proof
counts, manual controls, per-case outcomes and executable SHA-256.

## Frozen baseline

Darwin arm64, Python 3.14.7, Z3 5.3.3. The debug executable was copied
before measurement. Its SHA-256 was
`290a0e4885675a82ad70b905e041aafd6e2249509c40c0661c809cb88673dea5`.

| Pair | Initial term | Stride | Initial sum | Manual sum_first | Manual term_first |
| --- | ---: | ---: | ---: | ---: | ---: |
| triangle | 0 | 1 | 0 | 48/48 | 44/44 |
| odd | 1 | 2 | 0 | 48/48 | 44/44 |
| thirds | 2 | 3 | 0 | 48/48 | 44/44 |
| offset | 3 | 4 | start | 56/56 | 52/52 |
| seeded | seed | 5 | 0 | 48/48 | 44/44 |
| both | seed | 7 | start | 56/56 | 52/52 |

All 12 targets reported `PROOF_FAILED` both before and after inference.
All 12 manual controls verified. A fully annotated odd-number sum kept its
existing proof. The seven negative controls changed the stride, reversed
the update order, made the lower bound strict, lost the initial sum,
admitted overflow at n = 2³², stalled the index or asserted a false
term invariant. All seven remained unproved and unedited.

The totals were 1 existing proof, 0 new proofs, 12 unresolved and 7
withheld. All 20 cases were idempotent. Strict mode exited 1 as expected.
Withholding measures the absence of an unsound publication. A failed
obligation may precede the intended defect and does not establish a
runtime counterexample. The measurements cover only these bounded loops.
