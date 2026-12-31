# Commit policies for Axiom sessions

Start the server with the checks that every writer must pass.

```sh
axiom sessions --socket ./team.sock --state-dir ./team-state \
  --forbid-proof-regression --forbid-spec-weakening \
  --forbid-capability-escalation --forbid-test-deletion
```

The same flags work over standard input. All four are off by default and
independent. They do not grant permission to execute tests. Add
`--require-tests` on Unix to also execute the merged suite and require a
nonempty, passing run with checks.

- `--forbid-proof-regression` keeps every previously `PROVEN` function
  proven across the linked program, including callers. A missing proof,
  `UNCHECKED` or `FALLBACK_SIM` fails the check.
- `--forbid-spec-weakening` preserves each existing `requires` and
  `ensures` clause and the result binding. It uses the clause comparison
  from `diff-verify`. Reordering clauses and adding clauses are allowed by
  this policy. Replacing a clause with a logically equivalent or stronger
  expression can still be rejected. The gate does not infer logical implication.
- `--forbid-capability-escalation` requires each function's declared
  `uses` set to stay within its previous set. A new function starts with
  an empty allowance.
- `--forbid-test-deletion` preserves tests by file and name, including
  their explicit `assert` and `assert_eq` expressions and multiplicities.
  This static check cannot tell whether an assertion executes or a helper
  still performs its checks.

Renaming a declaration removes its old identity. This can trip the same
policies as deletion and addition. Existing edit validation still applies.

## Publication and retry

The first open or restore establishes the baseline. Pass the flags again
when restarting a persistent server. Clients cannot disable them per request.
Preview does not publish or certify a candidate. At commit the server compares
the current head with the final merged candidate after checking any supplied
revision and digest. It runs required tests only after the policy checks pass.
If the head changes during validation, the candidate cannot be published
against that different head.

A rejection consumes the draft. It leaves the head, durable state, history
and receipts unchanged. Begin a new session to retry. An example response is

```json
{"ok":false,"error":{"code":"policy_violation","message":"--forbid-test-deletion: removed main.ax::budget"}}
```

A matching retry of a previously published commit ID returns its original
receipt without making another publication.
