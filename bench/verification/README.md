# Transfer checks for variable powers of two

Run from the repository root with Python 3 and a JIT-capable Axiom build.

```sh
cargo build --locked --release --bin axiom
python3 -B bench/verification/transfer.py target/release/axiom > transfer.json
```

To compare two builds, run this same script with each executable. Match rows by
`case` and `kind`, and check the recorded source and obligation counts before
comparing outcomes. The JSON includes the executable hash. Each check uses a
fresh process with the proof cache disabled. Unknowns remain visible as
`FALLBACK_SIM`. Exit status 1 signals a reversed verdict or a measurement error.
Inspect totals separately for regressions in coverage.

The eight identities cover alignment, repeated projection, XOR distribution,
zero extension, field merging, branch selection, restricted counts and parity.
The inputs span all u64 words. Axiom masks shift counts to six bits, so the
divisor is always in the range 1 through 2^63. Each negative control changes
one body while keeping its postcondition fixed. For every rejected mutant,
the script requires a postcondition witness, removes the contract and runs
the witness with the interpreter and JIT. Both must observe the original
body matching the expected expression and the mutant disagreeing with it.

## Local comparison on macOS arm64

| Revision | Valid proven | Mutants rejected and replayed | Unresolved across both groups |
| --- | ---: | ---: | ---: |
| cecf3a8d debug | 1/8 | 1/8 | 14/16 |
| 2881c8e1 debug | 8/8 | 8/8 | 0/16 |
| 2881c8e1 release | 8/8 | 8/8 | 0/16 |

Only repeated projection was decided in both directions at the baseline.
The source and number of checked obligations matched for every comparison.
These cases were written after the solver change to exercise its intended
domain. They measure targeted coverage, with no claim about general program
verification rates. Solver versions and resource limits may affect coverage.
