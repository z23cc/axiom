# Getting started with Axiom

You'll run a small calculator, introduce a mistake in its addition function
and use the compiler's counterexample to write a test.

## Run your first program

From the repository root, follow the [build instructions](../README.md) to
put `axiom` on your PATH. Check that `z3` is on your PATH too. In a directory
where `sums` doesn't already exist, run the following commands. Stay in the
parent directory of `sums` throughout this guide.

```sh
axiom init sums
axiom run sums
axiom check sums
```

Look for `=> 42` in the run output. Open `sums/src/main.ax` and find
`u::add_safe(19, 23)`. The line `import util as u;` tells you where to look
for the function. In `sums/src/util.ax` you'll find its contract and body.

```axiom
pub fn add_safe(a: u64, b: u64) -> u64
    requires { a <= 1000000, b <= 1000000 }
    ensures |r| { r == a + b }
{
    a + b
}
```

The caller must satisfy `requires`. Both arguments are unsigned integers
and each can be at most one million. Within those bounds the sum fits in
a `u64`. The function must satisfy `ensures`, where `r` names the return
value. The check should report both `util__add_safe` and `main` as proven.

## Read a failed proof

In `sums/src/util.ax`, change **only the last expression** from `a + b` to
`a + a`. Leave the promise in `ensures` intact. Save and check again.

```sh
axiom check sums
```

This command should fail. Find the failed function and read these lines
from its report.

```text
violated: ensures[0]: (r == (a + b))
fault:    postcondition_violated
minimal_counterexample:
  a = 0
  b = 1
```

Both inputs are legal. The body returns `0 + 0`, but the first
postcondition (`ensures[0]`) promises `0 + 1`. The checker found a smaller
example than the one in `main`.

Why can `main` still say `Proven`? Its proof relies on the contract of
`add_safe`. Axiom skips the execution recheck of `main` while that dependency
is unproven. Read the result for the whole package before trusting the caller.

## Fix the body and keep the example

Restore `a + b` in the body. Restricting the inputs to equal numbers would
hide the mistake and rule out the original call with 19 and 23.

Append this test to `sums/src/main.ax`, alongside `smoke_add`.

```axiom
test "unequal_inputs" {
    assert_eq(u::add_safe(0, 1), 1);
}
```

```sh
axiom check sums --incremental
axiom test sums
```

The incremental check can reuse earlier proof results. Look for both
functions to pass and the test runner to report `2 passed; 0 failed`.
The new test records the exact input that exposed the bug. The contract
covers every pair in the declared range.

## Generate API docs with a runnable example

In `sums/src/util.ax`, insert these lines directly above `pub fn add_safe`.

````axiom
/// Add two values, each at most one million.
///
/// ```axiom
/// assert_eq(add_safe(0, 1), 1);
/// ```
````

The example runs inside `util`, so it calls `add_safe` directly.

```sh
axiom doc sums --test -o api
```

Look for `doc tests: 1 passed`, then open `api/index.html` locally and find
`add_safe`. See [developer tools](devtools.md) for more documentation
options and test reports, or try [Axiom Ledger](../examples/ledger/README.md)
to see how a pure function updates balances.
