# Signed integer math

Import the pure module explicitly. All arguments are `i64`. The following
program returns 24.

```axiom
module demo
import std_math;

fn main() -> i64 {
    pow_mod(2, 10, 1000).unwrap_or(-1)
}
```

| Call | Result |
| --- | --- |
| `min(a, b)`, `max(a, b)` | The smaller or larger input as an `i64`. |
| `clamp(x, lo, hi)` | `Some` with the closest value in the inclusive interval, or `None` if `lo > hi`. |
| `abs(x)` | `Some` with the magnitude, or `None` for the minimum integer. |
| `gcd(a, b)` | `Some` with the nonnegative greatest common divisor, including zero for two zeros. Returns `None` if the magnitude is 2⁶³. |
| `isqrt(n)` | `Some` with the floor of the square root, or `None` for negative inputs. |
| `pow_mod(base, exp, m)` | `Some` with the least nonnegative residue of base raised to exp modulo m, or `None` for negative exp or nonpositive m. Exponent zero gives 1 modulo m, even for base zero. |
| `checked_add(a, b)`, `checked_sub(a, b)`, `checked_mul(a, b)` | The exact result as `Some`, or `None` on overflow. |
| `saturating_add(a, b)`, `saturating_sub(a, b)`, `saturating_mul(a, b)` | The exact result clamped to the `i64` range. |

Every optional result has type `Option<i64>`. Arithmetic checks the bounds
before evaluating the operation. Square root compares by division. Modular
exponentiation uses repeated squaring with reduced additions and doublings,
so it never needs a full-width product. Large exponents and moduli together
can exceed the interpreter's default step budget.

For nonzero inputs, the gcd search starts from a representable nonzero
magnitude. If an input has nonzero remainder of magnitude r modulo the
candidate d, both r and d − r are positive multiples of the true gcd.
Choosing the smaller at least halves d. Once d divides both inputs, it
must equal their gcd.

## Verification

Run `axiom check src/stdlib/std_math.ax --strength` with Z3 installed.
Z3 5.3.3 discharged all 148 obligations for the 13 public functions and
five helpers. The gcd contract checks divisibility, sign and exceptional
cases. The modular power contract checks the domain, residue range and
zero exponent. Greatestness and the general exponentiation identity
remain outside those proofs.

For `min` and `max`, the checker proved the tie-breaking mutation
equivalent and rejected both a constant implementation and a projection.
For `math_mul_mod`, four mutations were inconclusive. The remaining
contracts are outside the supported strength subset. See the
[standard library evidence levels](../bench/stdlib/README.md).
