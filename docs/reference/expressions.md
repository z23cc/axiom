# Expressions and statements

An expression produces a value. A statement performs a step in a block. The
last expression before `}` supplies the block's value. A trailing semicolon
turns that expression into a statement and discards its value.

## A score with a threshold

Save this as `score.ax`. The loop adds four scores. The final `if` returns
the total only when it reaches the threshold.

```axiom
module score

fn points(n: u64) -> u64
    ensures |r| { r <= 2 }
{
    match n {
        0 => 0,
        1 => 1,
        _ => 2,
    }
}

fn main() -> u64 {
    let mut total: u64 = 0;
    for i in 0..4 {
        total += points(i);
    }
    if total >= 5 { total } else { 0 }
}
```

Run these commands in the directory containing the file.

```sh
axiom check --json score.ax
axiom run score.ax
axiom build score.ax -o score
./score
```

The checker reports `PROVEN` at `SMT_T1` for `points`. Its one obligation
bounds every score by two. The checker reports `UNCHECKED` for `main`, which
has no contract. Both runs return **5** because the scores are 0, 1, 2 and 2.

## Values, bindings and assignment

Start with a literal, a name or a call such as `points(i)`. Parentheses group
an expression, while a comma in `(x, y)` builds a tuple. Other forms include
vector literals such as `[1, 2]`, field access `p.x`, indexing `a[i]` and
method calls such as `v.len()`. A vector or a map in any place can be indexed,
as in `line.parts[i]` and `rows[i][j]`, also on the left side of an assignment. See [Types](types.md) for the values these
operations accept.

Use `let limit = 5;` for an immutable binding. Add `mut` to allow reassignment
and a type after the name to specify it explicitly, as in the declaration of
`total`. Assignment is a statement. The compound forms are `+=`, `-=`, `*=`,
`/=`, `%=`, `+%=`, `-%=`, `*%=`, `&=`, `|=`, `^=`, `<<=` and `>>=`. Write `x = -y;` with a space to distinguish assignment of a
negative value from subtraction with `x -= y;`.

Use `return value;` to leave the function early. In a function with a declared
failure, `fail Name;` or `fail Name(message);` signals that failure.

## Operator precedence

Read from tightest to loosest. Binary operators at the same level group
left to right where chaining is legal. For example, `a - b * c - d` means
`(a - (b * c)) - d`.

| Form | Operators |
| --- | --- |
| Postfix | `.field`, `.method(...)`, `[index]`, `?` |
| Prefix | `-`, `!` |
| Multiplicative | `*`, `/`, `%`, `*%` |
| Additive | `+`, `-`, `+%`, `-%` |
| Shift | `<<`, `>>` |
| Comparison | `==`, `!=`, `<`, `<=`, `>`, `>=` |
| Bitwise AND | `&` |
| Bitwise XOR | `^` |
| Bitwise OR | `\|` |
| Logical AND | `&&` |
| Logical OR | `\|\|` |

Some combinations require explicit grouping even when the table gives them
different precedence.

- Group mixed logical operators, as in `ready && (local || cached)`.
- Compare one pair at a time. Write `lo <= x && x < hi` for a half-open interval.
- Separate wrapping arithmetic (`+%`, `-%`, `*%`) from checked arithmetic
  within an operand, as in `(a +% b) * c`.
- Group a bitwise operation, including a shift, when combining it with a
  different binary operator, as in `(flags & mask) != 0` or `(x << 1) | bit`.
  Group a negated variable too, as in `(-x) & mask`. A negative numeric
  literal such as `-1` needs no such grouping.

## Branches and patterns

An `if` statement can omit `else`, as in `if done { return total; }`.
An `if` used for its value needs an `else` and compatible branch results.
Use `else if` to test another condition.

A `match` evaluates its input once and selects the first matching arm whose
optional guard is true. Separate arms with commas and cover every possible
input. In `points`, the wildcard `_` handles everything left after 0 and 1.

- Match integer, Boolean or string literals directly. The range `1..4`
  matches 1 through 3, while `1..=4` includes 4.
- Bind a value with `let n`. In `let n if n > 10 => n`, the binding is
  available in both the guard and the result. Supply a later arm for values
  that fail the guard.
- Match tuple components with `(let x, _)`, extract an `Option`/`Result` payload
  with `Some(x)` / `Ok(x)` / `Err(e)`, or destructure fields of a custom enum or
  typestate variant directly with `Event.Click { x, y }` or `Event.Resize { width: w, .. }`
  (or bind the whole variant with `Event.Click as e`). See [Data](../book/data.md) for constructors.
- Join alternatives with `|`, as in `0 | 1 => 0`. Each alternative must
  bind the same names.
- Write several statements in an arm as a block, as in
  `Some(x) => { let y = x + 1; y * 2 }`. The block gives its last value, and
  its names end with it. The comma after a block is optional. A `match` that
  stands alone as a statement needs no `;`, like an `if`.

Write `_` for a value or a loop variable that you do not read, as in
`let _ = add(mut v);` and `for _ in 0..3 { ... }`.

## Loops

Use `for i in start..end` for ascending indices. The upper bound is excluded,
so `0..4` visits 0 through 3. To work with elements directly, use
`for x in v`, or use `for (i, x) in v.enumerate()` when you also need the
index. For map entries, write `for (key, value) in map`.

The body of `for x in v` can write `v[i] = y`, but the loop still gives the
elements from before it. The body cannot change the length of `v` or replace
it. That is the error `CHANGED_IN_FOR`. Make the change after the loop, go
through `v.clone()`, or loop over the indices.

A `while` loop tests its condition before each iteration and can run zero
times. In either loop, `continue;` skips the rest of the current iteration
and `break;` exits the loop.

Place proof clauses between the `while` condition and the body. Save this
second program separately as `counter.ax`.

```axiom
module counter

fn count(n: u64) -> u64
    ensures |r| { r == n }
{
    let mut i: u64 = 0;
    while i < n invariant { i <= n } decreases { n - i } {
        i += 1;
    }
    i
}

fn main() -> u64 { count(5) }
```

The invariant holds at initialization. Whenever the loop runs, `i < n`
leaves room to increment `i` without overflow. The increment preserves
`i <= n` and reduces the measure `n - i`. At exit, the invariant and
the false guard imply `i == n`, exactly the [postcondition](contracts.md).
Run `axiom check counter.ax --json` to see the proof for `count` and
`axiom run counter.ax` to see `=> 5`.

[Language Reference](README.md) · [All documentation](../README.md)
