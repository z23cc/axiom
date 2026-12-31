# Cubic loop invariants for quadratic summands

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to a frozen copy of the original Axiom executable.

```sh
python3 -B bench/verification/polynomial.py "$BASELINE" > polynomial-before.json
python3 -B bench/verification/polynomial.py target/debug/axiom --require-all > polynomial-after.json
```

Compare rows by `case` and confirm identical `source` across runs. JSON
includes the executable SHA-256, original and annotated sources, uncached
verdicts and obligation counts, added clauses, manual controls and totals.
The default allows unresolved positive cases. Use `--require-all` to make
them fail the run too. Both modes exit 1 on a measurement error, invalid
proof, changed negative or protected input, or failed manual control.

## Inputs and independent controls

Each target starts at `i = 0` with `n <= 1000000` and runs one
`while i < n invariant { i <= n }` loop. It adds the current term to
`sum` before `i += 1`. Eight targets start at zero. Three repeat with
a read-only `start <= 1000000` as the initial sum.

For a term `a*j² + b*j + c`, the sum S over `0 <= j < i` satisfies

```text
6S = 2a i³ + 3(b - a) i² + (a - 3b + 6c) i
```

The table gives the handwritten identities used after simplifying and
moving negative terms to the left for unsigned arithmetic. The postcondition
states both inequalities at `i = n` with S equal to `r` or `r - start`.
Each manual control adds the corresponding equality at the current index,
using `sum` or `sum - start`, and `decreases { n - i }`. The program checks
this separate control after both inference calls.

| Case | Term | Manual prefix identity | Proved obligations | With start |
| --- | --- | --- | ---: | ---: |
| squares | i² | 6S + 3i² = 2i³ + i | 42/42 | 46/46 |
| next_squares | (i + 1)² | 6S = 2i³ + 3i² + i | 44/44 | |
| cubes | 3i² + 3i + 1 | S = i³ | 22/22 | 26/26 |
| consecutive | i(i + 1) | 3S + i = i³ | 27/27 | |
| odd_squares | (2i + 1)² | 3S + i = 4i³ | 34/34 | |
| weighted | 2i² + 3i + 4 | 6S = 4i³ + 3i² + 17i | 50/50 | 54/54 |
| shifted | (i + 2)² | 6S = 2i³ + 9i² + 13i | 48/48 | |
| scaled | 5i² + 2i + 1 | 6S + 9i² = 10i³ + 5i | 50/50 | |

## Acceptance

The [series harness](series.py) runs `check --no-cache --json` on the
original input and the exact source returned by `infer-specs --json`.
It requires a clean, hole-free `SMT_T1` proof with all obligations proved
and checks the reported proof counts against both verdicts. Only proved
invariant insertions matching the report may appear after existing loop
annotations. The inferred formula can differ from the control. A second
pass must leave source and verdict unchanged and report no new clauses.
The fully annotated `squares` case must keep its proof and original text.

Seven negative controls must remain unproved and unchanged.

- A wrong quadratic coefficient breaks `cubes` at n = 2. A wrong constant
  breaks it at n = 1. Raising the lower bound by one fails at n = 0.
- Dropping the initial value fails at n = 0 and start = 1.
- Allowing n = 3,000,000 admits a cube larger than u64 can represent.
- A zero index step stalls for positive n. The false handwritten
  `sum == i` in `squares` fails after the first iteration.

A withheld result only establishes that the tool published no edit or
proof. Another obligation may fail first. The benchmark runs verification
only and never executes the generated loops.

## Frozen baseline

The frozen debug executable had SHA-256
`0a3a578f2b3310336e2d0d854dc45b1dd40ef3f13d45457bd5fd768c2c98eea8`
on Darwin arm64 with Z3 5.3.3 and Python 3.14.7. All 11 targets returned
`PROOF_FAILED` before and after inference, and all 11 manual controls
verified. Totals were 1 existing proof, 0 newly proved, 11 unresolved and
7 withheld. All 19 cases were idempotent. The strict run exited 1.
