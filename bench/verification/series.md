# Quadratic loop invariant inference

Run the CLI benchmark from the repository root with Python 3 and Z3 on
PATH. Set `BASELINE` to the path of the frozen Axiom executable. Each run
uses the same generated inputs, with the original source, inferred source,
verdicts, obligation counts and executable SHA-256 recorded in JSON.

```sh
python3 -B bench/verification/series.py "$BASELINE" > series-before.json
python3 -B bench/verification/series.py target/debug/axiom --require-all > series-after.json
```

Match records by `case` and verify identical `source` before comparing
verdicts. A measurement error, invalid proof, modified negative control,
lost existing proof or failed manual control exits 1. The default allows
unresolved valid examples. Use `--require-all` to fail on those as well.

## Inputs and control

Each function starts with `i = 0` and one handwritten bound. It adds the
term evaluated at the current index before increasing the index by one.
For example, the square input is

```axiom
pure module sample
fn bounded(n: u64) -> u64
    requires { n <= 1000000 }
    ensures |r| { r <= n * n, r >= n * n }
{
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < n invariant { i <= n } {
        sum += 2 * i + 1;
        i += 1;
    }
    sum
}
```

Two opposing inequalities specify an exact result without handing the
inference engine a postcondition equality to substitute directly.
For term `k*i + b`, the accumulated increment S after i iterations satisfies
`2*S = k*i*i + (2*b - k)*i`. The controls rearrange this integer identity
to avoid division and unsigned underflow at zero. When the initial value
is a read-only parameter, `S = sum - start` and `start <= 1000000`.
Each separate manual control adds the prefix identity and
`decreases { n - i }` to the loop, preserving its original preconditions,
postconditions and body. It is checked after both inference calls.

## Acceptance

The script reuses the [threshold CLI helpers](threshold.py) for isolated
processes and proof validation. It checks for changes to the input file
after each invocation. It runs `check --no-cache --json` before inference
and on the exact `annotated_source` returned by `infer-specs --json`.
A proof requires clean Tier 0 checks, no holes, successful exit and
`PROVEN` at `SMT_T1` with a positive number of fully proved obligations.
Both verdicts must agree with the inference report.

Only verified loop invariant insertions matching the reported clause text
are permitted. Changing the function contract, existing bound or loop
body is an error. The generated formula may differ from the handwritten
control. A second inference pass must emit identical source bytes, report
no new clauses and preserve the verdict. No loop body is executed.

## Frozen baseline

The local `ice2/final-bin` SHA-256 was
`467054ba2fae3ea933ed8d843b0c3a146715467913ab385cfdf92f256dda0526`
on Darwin arm64 with Z3 5.3.3 and Python 3.14.7.

| Case | Term | Manual prefix identity | Manual proof |
| --- | --- | --- | ---: |
| square | 2i + 1 | S = i² | 15/15 |
| triangle | i | 2S + i = i² | 21/21 |
| triangle_next | i + 1 | 2S = i(i + 1) | 22/22 |
| three_two | 3i + 2 | 2S = 3i² + i | 27/27 |
| four_three | 4i + 3 | S = 2i² + i | 23/23 |
| five_one | 5i + 1 | 2S + 3i = 5i² | 31/31 |
| seven_four | 7i + 4 | 2S = 7i² + i | 27/27 |
| square_offset | 2i + 1 | S = i² | 19/19 |
| triangle_offset | i | 2S + i = i² | 25/25 |
| three_two_offset | 3i + 2 | 2S = 3i² + i | 31/31 |

All ten targets returned `PROOF_FAILED` both before and after inference.
Each manual control verified. The fully annotated square retained its
existing proof. The seven negative controls remained unproved and unchanged.

- The wrong coefficient first disagrees at n = 2. The missing constant
  disagrees at n = 1. The incorrect lower bound fails even at n = 0.
- Allowing n up to 5,000,000,000 admits n = 2³², whose square exceeds u64.
- The stalled triangle never leaves index zero for positive n. Skipping
  every second index gives the wrong square at n = 2.
- The false handwritten fact `sum == i` breaks after two square iterations.

Totals were 1 existing proof, 0 newly proved, 10 unresolved and 7 withheld.
All 18 cases were idempotent. The strict run exited 1 as expected.
A withheld negative means that no proof or edit was published. A verifier
may stop on another obligation before reaching the intended fault.
The measurements cover these bounded series only.
