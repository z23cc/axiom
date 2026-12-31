# Check a slice without overflow or underflow

To check whether `count` elements fit starting at `start`, compare the request
with the space left in a sequence of length `len`. Use the same unit for all
three values.

1. Reject `start > len` before subtracting. Otherwise, `len - start` could
   underflow.
2. Accept only if `count <= len - start`. Computing `start + count` up front
   could overflow even for a tiny sequence.

Save this as `bounds.ax`. The [postcondition](../book/contracts.md) uses the
same guard so its own subtraction is safe.

```axiom
pure module bounds

fn fits(start: u64, count: u64, len: u64) -> bool
    ensures |ok| {
        if start > len { !ok } else { ok == (count <= len - start) }
    }
{
    if start > len { return false; }
    count <= len - start
}

fn main() -> u64 {
    if fits(5, 3, 8) && fits(8, 0, 8)
        && !fits(9, 0, 8) && !fits(1, 18446744073709551615, 8) {
        1
    } else {
        0
    }
}
```

For eight elements, three starting at index 5 occupy indices 5 through 7.
An empty slice can start at 8, but even an empty slice cannot start at 9.
The last call requests the largest [`u64`](../reference/types.md) count
starting at 1. Adding those values would overflow. Comparing the count
with the seven remaining elements safely rejects it.

```sh
axiom check bounds.ax --json
axiom build bounds.ax -o bounds
./bounds
axiom run bounds.ax
```

Look for `PROVEN` at `SMT_T1` for `fits`. The checker reports `main` as
`UNCHECKED` because it has no contract. Both runs return `1` when all four
cases behave as expected.

Once `fits` succeeds, you can compute the exclusive end as `start + count`
because the sum is at most `len`. Before reading the first element, also
check that `count > 0`. An empty slice has no first element.

[Cookbook](README.md) · [All documentation](../README.md)
