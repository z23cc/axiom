# Prove what happens when a booking is too large

Take the seats example from [your first program](first-program.md). Booking 8 of 50 seats leaves 42.
What if someone asks for 51? We'll decline the whole request and leave
all 50 seats available.

## Describe both outcomes

Add a second promise and a test. Here is the complete `seats.ax` with
the example inputs passed directly to `remaining`.

```axiom
pure module seats

fn remaining(available: u64, requested: u64) -> u64
    ensures |r| { r <= available }
    ensures |r| { if requested <= available { r == available - requested } else { r == available } }
{
    if requested <= available {
        available - requested
    } else {
        available
    }
}

fn main() -> u64 {
    remaining(50, 8)
}

test seat_requests {
    assert_eq(remaining(50, 50), 0);
    assert_eq(remaining(50, 51), 50);
}
```

Each `ensures` clause states a fact that must hold when the function returns.
The name between the bars, `r`, stands for the result.

The first clause says a booking can never increase the seat count. Even a
function that always returns zero would pass that check. The second clause
specifies exactly how many seats remain in each case.

A `requires` clause would restrict what callers may ask for. Here every pair
of `u64` values is valid, including a request for more seats than we have.
The branch keeps subtraction safe by evaluating `available - requested`
only when the result fits in an unsigned integer.

## Check the promise

With `axiom` and `z3` on your PATH, run these commands beside the file.

```sh
axiom check seats.ax --json
axiom run seats.ax
axiom test seats.ax
```

Find `seats.remaining` in `tier1_verifications`. Its status should be
`PROVEN` at tier `SMT_T1`. Z3 proved both promises for every allowed input.
`main` has no contract, so it appears as `UNCHECKED`.

The run prints `=> 42`. The single test should pass. Its two calls straddle
the booking limit. Taking the last seat leaves zero, while asking for one
seat too many leaves all 50.

## Try breaking the refusal rule

Change only the function body's `else` branch to return `0`. Leave both
promises intact. Predict which one will fail, then run `axiom check seats.ax`.

Look for `postcondition_violated` and `ensures[1]`, the second promise.
With one seat available and two requested, zero still satisfies `r <= available`.
But the declined booking has made the last seat disappear.

Restore `available` in the body and check again. For more on how callers and
functions share proof obligations, see the [contract reference](../reference/contracts.md).

[The Axiom Book](README.md) · Next — [Represent a decision](data.md)
