# Your first Axiom program

A theater has 50 seats left. A group wants 8 and will only book if everyone
gets a seat. Write a function that returns the number of seats left after
the request. If the group is too large, all 50 seats stay available.

## Create the file

Follow the [build instructions](../../README.md) to put `axiom` and `z3` on
your PATH. In an empty directory, save this program as `seats.ax`.

```axiom
pure module seats

fn remaining(available: u64, requested: u64) -> u64
    ensures |left| { left <= available }
{
    if requested <= available {
        available - requested
    } else {
        available
    }
}

fn main() -> u64 {
    let available: u64 = 50;
    let requested: u64 = 8;
    remaining(available, requested)
}
```

The first line names the [module](../reference/modules.md) `seats`.
The word `pure` means the code computes a value without performing effects.
It doesn't update a booking system.

Start reading at `main`, the entry point. Each `let` binds a name to a
value. The [type](../reference/types.md) `u64` means an unsigned 64-bit
integer, and `-> u64` says what the function returns. The bindings end
with semicolons. The final call has no semicolon because its value is
the result of `main`.

## Run one request

Run these commands from the directory containing `seats.ax`.

```sh
axiom run seats.ax
```

Look for `=> 42`. The [if expression](../reference/expressions.md) in
`remaining` selects the subtraction branch because 8 fits within 50.
Only that branch subtracts, so a request larger than the available count
can never drive the unsigned result below zero.

## Check the rule for every request

```sh
axiom check seats.ax --json
```

The `ensures` clause states a promise about the result, named `left`
between the bars. A reservation can never increase availability.
Returning `available` every time would satisfy that promise, too.
In the next chapter you'll specify exactly how many seats to deduct.

In `tier1_verifications`, look for `seats.remaining` with status `PROVEN`
and tier `SMT_T1`. The solver proved the promise for every pair of
`u64` inputs, including an exact fit. The report lists `main` as
`UNCHECKED` because it has no contract of its own.

## Build a native executable

```sh
axiom build seats.ax -o seats
./seats
```

The `-o` option names the executable. Running it prints `[Axiom Native] 42`.

Try changing `requested` in `main` to `51` and running `axiom run seats.ax`
again. Expect `=> 50` because the theater declines the whole request.
Rebuild to see the change in `./seats`.

[The Axiom Book](README.md) · Next — [Specify the reservation rule](contracts.md)
