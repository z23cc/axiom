# Two accumulators in one loop

Run the same script against each local Axiom executable with Z3 on PATH.
Run from the repository root. This benchmark generates its own inputs and
never executes the loop bodies.

```sh
python3 -B bench/verification/loops.py target/release/axiom > old-loops.json
python3 -B bench/verification/loops.py target/debug/axiom --require-all > candidate-loops.json
```

Compare rows by `case` and confirm matching `source` before comparing results.
Each report contains the executable SHA-256. The script checks for a binary
change during measurement. Keep the binaries and Z3 version with the JSON.

## Acceptance

Each generated module has a single function and one top-level loop.
The correct programs count `i` from 0 up to `n` in unit steps. They add
different positive constants to `a` and `b`, then return `a + b`. For
example, when both initial values are zero and the steps are 2 and 3,
the domain is `n <= U64.MAX / 5` and the result must equal `n * 5`.
The two-offset variant requires that the initial sum fit and reserves
room for the same growth.

1. Run `check --no-cache --json` on the original source in a fresh process.
2. Run `infer-specs --json`. Only verified invariant additions are permitted.
   Compare the original source before and after the loop annotation site
   byte for byte. Reject any new or changed precondition, changed result
   contract, body edit, dropped handwritten invariant or changed termination
   measure. Check the emitted clauses against the actual annotations in
   `annotated_source`. The comparison handles the simple arithmetic clauses in
   this corpus, including multiple clauses printed in a single block.
3. Write the reported source to the temporary input and run a second
   `check --no-cache --json` process. Count a new proof only when the original
   lacked one, the tool added invariants, and the second check reports
   `PROVEN` at `SMT_T1` with a positive number of fully proved obligations.
   Both counts in the inference report must agree with the two checks.
4. Separately recheck every valid case with explicit `i <= n`, both affine
   equalities and `decreases { n - i }`. For the example the equalities are
   `a == i * 2` and `b == i * 3`. This control checks that the problem is
   provable within its original domain. Its facts are never supplied to
   the inference run.

`already_proven` counts unchanged existing proofs, including the protected
fully annotated example. `newly_proven` and `unresolved` describe initially
unproved valid programs. For invalid programs, `withheld` means no proof
and no edits. It does not claim a concrete counterexample. In particular,
a partial invariant can fail before the verifier reaches the intended
fault. `FALLBACK_SIM` never counts as a proof.

An error exits 1, including a reversed verdict, an inconsistent report,
a failed manual control, an unexpected source edit or a CLI timeout
(60 seconds per invocation). By default missing coverage is reported
without failing the measurement. With `--require-all`, any unresolved
valid case also exits 1.

## Measured release baseline

Darwin arm64, Z3 5.3.3, pre-change local release SHA-256
`b884ec84e4bb36c4783de2a05d8c76969e18bc8be74b853f8f1f1e26475c7879`.
No invariant was published for any of the 16 rows. All eight separate
handwritten controls verified.

| Cases | Distinguishing feature | Original and uncached recheck |
| --- | --- | --- |
| bare | Zero initial values, no annotations | PROVEN, 13/13 |
| bound | Only the handwritten counter bound | PROOF_FAILED |
| one_relation | Bound and first accumulator equality | PROOF_FAILED |
| ranked | Bound and termination measure | PROOF_FAILED |
| other_rates | Increments 3 and 8 with a bound on i | PROOF_FAILED |
| offset_bare | First initial value is a parameter | FALLBACK_SIM |
| offset_bound | Same parameter and a bound on i | PROOF_FAILED |
| two_offsets | Both initial values are parameters with a bound on i | PROOF_FAILED |
| complete | Both equalities, counter bound and termination measure | PROVEN, 17/17 |
| wrong_step, wrong_contract, extra_false_clause | Incorrect increment, slope or additional postcondition | PROOF_FAILED |
| wrong_invariant, unbounded | False user invariant or missing overflow bound | PROOF_FAILED |
| stalled, stalled_ranked | No progress, without or with an explicit measure | PROOF_FAILED |

Totals were 2 existing proofs, 0 new proofs, 7 unresolved and 7 unchanged
negative controls. The unannotated zero-start example already verifies.
Only counting final proofs would hide the effect of partial annotations.
These measurements concern this fixed family of scalar loops. They do
not establish coverage of other updates, nesting or general termination.
