# Functions and contracts

A function or `impl` method declares its parameters and result type in the header. Between the result type and the body, `requires` states what callers must supply and `ensures` states what the function guarantees on return.

## A quota with an exact balance

Save this as `quota.ax`. Spending the entire quota is legal. Overspending is outside the function's domain.

```axiom
module quota

fn remaining(limit: u64, used: u64) -> u64
    requires { used <= limit }
    ensures |left| { left + used == limit }
{
    limit - used
}

fn main() -> u64 {
    let left = remaining(10, 3);
    assert(left == 7);
    left
}

test "exactly at the limit" {
    assert_eq(remaining(10, 10), 0);
}
```

`fn remaining(limit: u64, used: u64) -> u64` takes two unsigned integers and returns one. The body's final expression, `limit - used`, supplies the result. The name between the bars in `ensures |left|` binds that result inside the condition. The `let left` in `main` is a separate binding.

```sh
axiom check quota.ax --json
axiom build quota.ax -o quota
axiom run quota.ax
axiom test quota.ax
```

Expect module status `OK`. In `tier1_verifications`, `remaining` is `PROVEN` at `SMT_T1` with three of three obligations proved. `main` is `UNCHECKED`. The build writes a native executable, the interpreter reports `=> 7`, and the one test passes.

## Who proves each condition?

- **At a call**, the caller must establish the callee's preconditions. In a verified caller, a branch guard such as `used <= limit` can supply the fact needed for a call inside that branch.
- **At entry**, the verifier checks that the parameter constraints and preconditions can hold together. It then assumes the supported conditions when reasoning about the body. Here `used <= limit` rules out unsigned subtraction underflow.
- **On return**, every result must satisfy every postcondition. The condition itself must also be safe to evaluate. Here the verifier checks both that `left + used` fits in a `u64` and that the sum equals `limit`.

Conditions are Boolean expressions. All clauses apply together. When a condition needs a guard, put it first in a short-circuit expression such as `d != 0 && n / d > 1`. See [expressions](expressions.md) and [integer widths](types.md#values-and-integer-widths) for related rules.

## Assertions and tests

`assert(left == 7);` checks a fact where execution reaches it. A false assertion faults. In a function with a contract, the prover must also show that every `assert` and `assert_eq` holds, and it may use the fact after that line. An assertion is therefore a step that you can add when a proof needs help. The test uses `assert_eq` to check one boundary case independently. Neither check establishes the result for every valid pair of inputs.

The strength of the guarantee depends on the formula. If the only postcondition were `left <= limit`, an implementation that always returned zero would satisfy it. The balance equation rules that out whenever `used < limit`.

## Reading proof results

After static checks pass, inspect each function's row. The `proof_coverage` totals summarize the module.

| Status | Meaning | Next step |
| --- | --- | --- |
| `PROVEN` | All generated obligations passed, with at least one checked. | Check that the specification captures the intended behavior. |
| `UNCHECKED` | No local obligations were checked. | Add a contract if callers need a guarantee. |
| `FALLBACK_SIM` | Proof was inconclusive, for example after a solver timeout. | Read the note. The interpreter can check executed paths. |
| `PROOF_FAILED` | A proof failed, for example because of a counterexample or impossible preconditions. | Inspect the counterexample and note before changing the code or contract. |

Either of the last two statuses makes `check` exit with code 2 and blocks native builds and JIT execution. `PROOF_FAILED` also blocks interpreted execution.

Both compiled and interpreted calls check preconditions at entry. Compiled code skips postconditions and loop invariants. A proof covers the generated obligations under the stated assumptions. It gives no guarantee about omitted requirements or the correctness of machine code. See [verification and execution](../verification-and-execution.md) for solver limits, runtime checks, and proof rechecks.

[Language Reference](README.md) · [All documentation](../README.md)
