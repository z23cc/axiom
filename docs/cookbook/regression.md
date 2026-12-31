# Turn a failed postcondition into a regression test

An order should ship in full whenever there is enough stock. Otherwise,
stock stays unchanged. A strict `requested < available` check rejects an
order for the last item.

## Read the counterexample

To reproduce the failure, save the [complete program below](#keep-the-example-and-fix-the-comparison)
as `stock.ax`. Change only the comparison in the function body to `<`.
Keep `<=` in the postcondition.

Run `axiom check stock.ax --json` on the failing file. In
`tier1_verifications`, find the `PROOF_FAILED` entry for `remaining`.
Read `counterexample.violated_clause` alongside
`counterexample.minimal_counterexample`. Here the checker found
`available = 1` and `requested = 1`.

Use those inputs in parameter order. Derive the expected result from the
[postcondition](../reference/contracts.md). Since `1 <= 1`, the order
ships and leaves `1 - 1 = 0` items. The buggy function returns `1`.

## Keep the example and fix the comparison

Record the failing input in a named `test` with
`assert_eq(remaining(1, 1), 0);`. The complete program includes this test.
Restore the comparison in the function body to `<=` and keep the contract
intact.

```axiom
module stock

fn remaining(available: u64, requested: u64) -> u64
    ensures |r| { if requested <= available { r == available - requested } else { r == available } }
{
    if requested <= available {
        available - requested
    } else {
        available
    }
}

test "an exact order takes the last item" {
    assert_eq(remaining(1, 1), 0);
}

fn main() -> u64 {
    remaining(1, 1)
}
```

## Verify the fix

```sh
axiom check stock.ax --json
axiom test stock.ax
axiom build stock.ax -o stock
axiom run stock.ax
```

Expect `PROVEN` at `SMT_T1` for `remaining` and `UNCHECKED` for the
contract-free `main`. The test runner reports `1 passed; 0 failed`.
The build creates `stock`, and the run ends with `=> 0`.

Axiom checks proofs before running tests, so a failed postcondition
can stop `axiom test` before the assertion runs.
The [contract](../book/contracts.md) covers all valid inputs.
The test records what should happen to the last item even if someone
later weakens the contract.

[Cookbook](README.md) · [All documentation](../README.md)
