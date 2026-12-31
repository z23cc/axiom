# Acting on proof failures

Run `axiom check --json --no-cache file.ax` or request a check over MCP.
Read the failing function's entry in `tier1_verifications`. The original status,
counterexample, constraints and note remain available. Human-readable checks
show the same diagnosis next to each failure.

For example, this function permits a zero divisor.

```axiom
module entry
fn divide(x: u64, d: u64) -> u64 ensures { true } { x / d }
```

A failed check can include these fields.

```json
{
  "root_cause": "missing_requires",
  "repro_assertion": "test \"fuzz_regression_divide\" {\n    let _r = divide(0, 0);\n}",
  "contract_patches": [{
    "kind": "requires",
    "target": "divide",
    "clause": "d != 0",
    "replacement": "requires { d != 0 }",
    "machine_applicable": false
  }]
}
```

## Reading the diagnosis

- `missing_requires` points to division or remainder by zero or a callee's
  violated precondition. Decide whether to guard the operation or narrow the
  input domain. `unsatisfiable_requires` means no input satisfies the entry
  assumptions together.
- `arithmetic_overflow` includes underflow. Inspect the operands and bounds.
- `missing_invariant` means the prover deferred an unannotated loop to
  simulation. `invalid_invariant` indicates a failed base or induction step.
- `nonlinear_solver_timeout` indicates a time or resource limit on a query
  containing a product of nonliteral terms. This is a heuristic about the
  query, not evidence of a concrete program fault. The original solver
  reason is in the note. Other timeouts and inconclusive answers appear as
  `solver_timeout` or `solver_unknown`. Inconclusive checks retain
  `FALLBACK_SIM`.
- `proof_contradicted_by_run` means the interpreter found a failure after
  a successful proof. Other failed obligations use `contract_violation`.

## Replaying and repairing

Append the decoded test to the module that defines the function. The call
itself checks runtime contracts and arithmetic. The CLI test command may
stop at the original failed proof before execution. To reproduce immediately,
parse the combined source and run the appended test with
`Interpreter::run_test`, as in `tests/infra_proof.rs`. Keep the test after
repairing the function if the input is still in its domain.

The test generator uses the model's typed arguments or the existing shrunk
recheck case. A symbolic induction step need not be reachable from entry.
The check does not execute the generated SMT test or guarantee a globally
minimal input. A missing witness, an uncallable function, or inputs that
cannot be reconstructed (such as nonempty tables and containers with only
symbolic lengths) can yield `null`. Inspect the original evidence in that case.

Candidates reuse the proposal stage of `infer-specs` without starting another
proof search. A loop target uses the zero-based statement index in the
function body. For an existing contract add the clause to its list. Otherwise
insert the replacement block at the function or loop. Review every candidate
and check the edited program and its callers. A candidate may exclude valid
inputs or fail to prove the function. No candidate is applied automatically.
