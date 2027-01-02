# Types

A parameter such as `n: u64` names a value and its type. The type after
`->` describes the result. For a collection, also read the modifier before
the parameter name. It tells you what the callee can do with the collection
and whether you can use it again.

## Values and integer widths

Use `bool` for `true` or `false`, `str` for text, and `f64` for
floating-point values. `f32` is the type of an element, as in `Vec<f32>`, which
stores each one in 32 bits and gives an `f64` when you read it. An `extern fn`
can also take or return an `f32`. A variable, a parameter, a field or a result
cannot, and no other type takes `f32` as an argument, such as `Map<u64, f32>`,
`(f32, u64)`, `[f32; 4]` or a generic struct (`F32_VALUE`). A function with no result annotation returns unit,
written `()` or `unit`. Use [byte operations](../cookbook/bytes.md) when
you need to work with individual bytes.

| Integer type | Inclusive range |
| --- | --- |
| `u8` | 0 to 255 |
| `u16` | 0 to 65,535 |
| `u32` | 0 to 4,294,967,295 |
| `u64` | 0 to 2⁶⁴ − 1 |
| `i32` | −2³¹ to 2³¹ − 1 |
| `i64` | −2⁶³ to 2⁶³ − 1 |

Choose a width that fits the result as well as the inputs. Two `u8` counts
can sum to 510. To keep the result in a byte, `add_counts` below requires
the caller to establish `a + b <= 255`. Its [postcondition](contracts.md)
promises the exact sum. For lengths and indices, `u64` matches the result
of `Vec.len()`. An unsigned index still needs an [upper bound](../cookbook/bounds.md).

## Refined types

Use `where` to restrict a type. In this definition, `self` denotes the
value being checked. Save the program as `percent.ax`.

```axiom
module percent

type Percent = u64 where self <= 100;

fn complement(p: Percent) -> Percent
    ensures |r| { r + p == 100 }
{
    100 - p
}

fn main() -> u64 { complement(25) }
```

Run `axiom check percent.ax --json`. Both functions are `PROVEN`.
Even without an explicit contract, `main` has to establish that 25 is a
valid percentage. The parameter bound protects the subtraction, and the
result must satisfy the bound again. Run `./axiom run percent.ax` to see
`75`. See [functions and contracts](contracts.md) and
[Post-Text Agent Substrate](../post-text-substrate.md) for how conditions apply
and how `./axiom spec-audit` verifies contract strength.

## Aggregates and generic types

- A tuple groups two to four values by position. For example, `(u64, bool)`
  can hold a count and a flag. Parentheses alone in `(u64)` group a type.
- A struct gives each field a name. Construct it with `new` and read a
  field with a dot, as in `counts.first`.
- An enum selects one named variant at a time. A variant can carry fields.
  Use [match](expressions.md) to select a branch and read its payload.

In `struct Pair<T>`, the type parameter `T` stands for the same type in both
fields. Writing `Pair<u8>` makes both counts bytes. To let the fields vary
independently, declare two parameters, as in `Pair<A, B>`, and use one per
field. Functions can declare type parameters too, as in `fn identity<T>(x: T) -> T`.
See [Working with data](../book/data.md) for more examples.

## Ownership and borrowing

The three functions below all accept a `Vec<u64>`. The caller owns the
vector created by `Vec.new()` and declares it with `let mut` so it can grow.

| Parameter | Call | Effect on the caller |
| --- | --- | --- |
| `log: Vec<u64>` | `size(log)` | Lends read access. The caller keeps the vector. |
| `mut log: Vec<u64>` | `record(mut log, total)` | Lends write access. The caller sees the appended value. |
| `take log: Vec<u64>` | `finish(take log)` | Transfers ownership. The caller cannot use `log` again. |

Save this program as `counts.ax`.

```axiom
module counts

struct Pair<T> {
    first: T,
    second: T,
}

fn add_counts(a: u8, b: u8) -> u8
    requires { a + b <= 255 }
    ensures |r| { r == a + b }
{
    a + b
}

fn record(mut log: Vec<u64>, n: u64) {
    log.push(n);
}

fn size(log: Vec<u64>) -> u64 {
    log.len()
}

fn finish(take log: Vec<u64>) -> u64 {
    log.len()
}

fn main() -> u64 {
    let counts: Pair<u8> = new Pair<u8> { first: 19, second: 23 };
    let total: u8 = add_counts(counts.first, counts.second);
    let mut log: Vec<u64> = [];
    record(mut log, total);
    let before = size(log);
    record(mut log, 7);
    before + finish(take log)
}
```

With [Axiom and Z3 on your PATH](../book/first-program.md), run these
commands in the directory containing `counts.ax`.

```sh
axiom check counts.ax --json
axiom build counts.ax -o counts
axiom run counts.ax
```

The check reports `PROVEN` for `add_counts` and `main`. The three vector
helpers have no contracts and report `UNCHECKED`. The build creates
`counts`, and the run ends with `=> 3`. The first record stores 42, so
`size` returns 1. After the second record, `finish` returns 2. Only the
two lengths contribute to the result.

Moving the call to `size(log)` after `finish(take log)` would use a moved
value. Keep reads before the transfer. If a helper only needs to inspect
the vector, give it a read parameter like `size` so the caller retains ownership.

[Language Reference](README.md) · [All documentation](../README.md)
