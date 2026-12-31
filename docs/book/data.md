# Model a reservation outcome

A group of three takes the last three seats. Another group arrives and gets turned away. Both requests leave **zero seats**. How can the ticket desk tell which group to admit?

Use an `enum` to name the two outcomes. A successful reservation carries the number of seats left. A rejection carries the number of extra seats the group needed.

Save this program as `seats.ax`.

```axiom
pure module seats

enum Reservation {
    Booked { left: u64 },
    Rejected { shortfall: u64 },
}

fn seats_left(available: u64, group: u64) -> u64
    ensures |left| {
        if group <= available { left == available - group }
        else { left == available }
    }
{
    let outcome = if group <= available {
        new Reservation.Booked { left: available - group }
    } else {
        new Reservation.Rejected { shortfall: group - available }
    };

    match outcome {
        Reservation.Booked as booking => booking.left,
        Reservation.Rejected => available,
    }
}

test "exact fit" {
    assert_eq(seats_left(3, 3), 0);
}

test "one seat short" {
    assert_eq(seats_left(3, 4), 3);
}

fn main() -> u64 {
    seats_left(3, 4)
}
```

## Follow a request through the match

With three seats and four guests, `new Reservation.Rejected` constructs a value with `shortfall` equal to one. The [match expression](../reference/expressions.md) selects the rejection arm and returns the original three seats. The inventory calculation has no use for the shortfall, so this arm skips the binding.

With three seats and three guests, the first arm runs. The pattern `Reservation.Booked as booking` binds the booked value to `booking` inside that arm. There, `booking.left` is zero. Each [enum variant](../reference/types.md) has its own fields, so there is no `shortfall` to read in this arm.

The comparison also keeps both unsigned subtractions safe. Each branch subtracts the smaller count from the larger one, with ties going to `Booked`.

## Check the inventory rule

```sh
axiom check seats.ax --json
axiom build seats.ax -o seats
axiom run seats.ax
axiom test seats.ax
```

Look for `PROVEN` at tier `SMT_T1` for `seats_left`. Its [postcondition](contracts.md) covers every pair of `u64` inputs. A group that fits takes exactly the seats it requested. A group that cannot fit leaves the inventory unchanged. The checker reports `main` as `UNCHECKED` because it declares no contract.

The build creates the `seats` executable. The run ends in `=> 3`, and both tests pass.

## Exercise — tell the ticket desk

Only `seats_left` sees the outcome so far. Extract the `if` expression into a function named `reserve` that returns `Reservation`. Have `seats_left` match on its result. Then write a second caller that returns zero for a booking and reads the shortfall for a rejection.

Test the two groups from the opening. For three guests and three seats, the shortfall should be zero. For three guests and no seats, it should be three. Both calls to `seats_left` should still return zero.

[The Axiom Book](README.md) · Next — [Give a caller a contract it can use](api.md)
