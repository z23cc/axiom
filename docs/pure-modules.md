# Pure by default

A function without `uses` does nothing but compute its result. The result
depends only on the arguments, and the caller sees no other change. This holds
in every module, so a signature is enough to tell what a call can do.

```axiom
module demo

fn count(log: Vec<u64>) -> u64 { log.len() }

fn append(mut log: Vec<u64>, x: u64) { log.push(x); }

fn stamp() -> u64 uses { Clock } { Clock.monotonic_ms() }

fn main() -> u64 uses { Clock } {
    let mut log: Vec<u64> = [];
    append(mut log, stamp());
    count(log)
}
```

Here `count` only reads its argument, `append` also changes `log`, and `stamp`
reads the clock. `main` calls `stamp`, so it declares `Clock` too.

A function can still change its own variables and build its own containers.
Purity makes no promise of termination, freedom from arithmetic faults or a
proved postcondition. Inspect the separate Tier 1 results.

## Effects

Declare each effect of a function in `uses`, including the effects of the
functions that it calls. `UNDECLARED_EFFECT` reports a missing one, and
`axiom fix` can add it.

| Effect | Operations |
| --- | --- |
| `Clock` | Reading the time |
| `Rand` | Random numbers |
| `Console`, `Out` | Printing, and the output buffer |
| `Io`, `Fs` | Arguments, environment, files and process exit |
| `Net` | Network calls and `@server { }` |
| `Task` | `spawn`, `parallel`, `Task` and channels |
| `Gpu` | `Gpu` kernels |
| `Mem` | Counters of allocations and arenas |
| `AuditLog` | Audit entries |
| `Ffi` | Calls to an `extern fn` |
| The name of a table | Reading or changing that table |
| The name of an `effect` | Its operations, unless a `handle` provides them |

Dropping a value runs its `Drop` implementation. A function that owns such a
value declares the effects of `drop`: one that takes it as a `take` parameter or
puts it in a variable, even if it passes the value on, and one that uses a new
value without keeping it, as in `open().size()`. Returning a new value directly
needs nothing.

Tensor arithmetic has no effect. Its methods that change the tensor need a `mut`
binding.

Contracts can only observe. `requires`, `ensures` and `invariant` cannot use an
effect or change a value, even in a function that declares the effect.

## Changes to an argument

A container has one storage for all its names. A function that takes a container
without `mut` or `take` only borrows it, so it cannot

- change it through another name, as in `let mut w = v; w.push(1);`,
- change something that it holds, as in `v[0].push(1)`,
- keep it in another container, which could change it later.

`MVS_IMMUTABLE_BORROW_AS_MUT` and `MVS_MOVE_FROM_BORROW` report these. Declare
the parameter as `mut` to change the caller's value, or as `take` to own it. Use
`v.clone()` for a copy. Numbers and structs without containers are
copied, so a change to such a copy stays local.

A method with `mut self` needs a `mut` receiver. Its other arguments cannot be
part of the receiver. Bind a computed size to a local before the call. See
[collections](std-collections.md) for an example.

## Function values

A function type tells the effects of the function, as in
`f: fn(u64) -> u64 uses { Console }`. Without `uses` it accepts only functions
without effects. A callback can read what it captures but cannot change it.
`CALLBACK_EFFECT` reports a function or a closure that does more.

The callbacks of `map`, `filter`, `fold` and the methods of `Option` and `Result`
have no effects. Use a `for` loop or a `match` to do more for each element. A
closure in a local variable can have effects and change what it captures. They
belong to the function that calls it.

A closure only borrows its arguments and what it captures, like a function does
with parameters without `take`. It can return a container that it makes, but not
one of these: `MVS_BORROW_ESCAPE_RETURN` reports `|x| x` for a container `x`.

## Pure modules

A source file can start with `pure module name`. No function in it can declare
`uses`, and it cannot declare an `extern fn`. `PURE_EFFECT_VIOLATION` reports
these. All other rules are the same as in an ordinary module, so `mut`
parameters are allowed, and functions from other modules can be called if they
have no effects. Tests in the file can use effects.

Try [the quota example](../examples/pure_core.ax).

```sh
axiom check examples/pure_core.ax --strength --json
axiom run examples/pure_core.ax
```

## Matching inputs

An unguarded variant or an alternative in an or-pattern covers that
variant. A guard may fail, so its arm does not remove values from the
later arms. A missing enum variant is an error. A direct, unguarded
match on an unrestricted boolean parameter or a simple bounded alias at
function entry also reports a definite gap as an error.

`MATCH_NON_EXHAUSTIVE` may be a warning for scalar inputs with other
constraints or control flow. The checker tracks simple comparisons on
immutable bindings. SMT can prove additional paths for functions with
obligations. A warning alone does not imply that SMT ran.
`MATCH_UNREACHABLE` warns about fully covered or out-of-domain patterns.
`MATCH_OVERLAP` warns about a partially covered range.

## Methods of a text

Every expression of type `str` has these methods: a variable, a field, a
table cell, an element, the result of a call, a literal and an f-string.
An index counts bytes. A range is a start and an exclusive end.

| Method | Result |
| --- | --- |
| `s.len()` | The length in bytes |
| `s.byte_at(i)` | The byte. An `i` that is not before the end is a runtime fault, and a proof needs `i < s.len()`. |
| `s.byte_at_or(i, d)` | The byte, or `d` behind the end |
| `s.slice(a, b)` | A copy of the range, cut off at the end of `s`. It can cut a character of more than one byte in two. |
| `s.slice_eq(a, b, t)` | Whether the range is `t`, without a copy. `false` for a range that is not in `s`. |
| `s.slices_eq(a, b, c, d)` | Whether two ranges of `s` are the same |
| `s.contains(t)`, `s.starts_with(t)`, `s.ends_with(t)` | `bool` |
| `s.find_byte(b, from)` | The index as an `Option<u64>`. A `b` above 255 is an error, or a runtime fault if it is not a literal. |
| `s.count_byte(b)` | The number of bytes `b` |
| `s.parse_u64()`, `s.parse_u64_at(i)` | The number as an `Option<u64>` |
| `s.replace(t, u)` | A new `str`. An empty `t` is an error, or a runtime fault if it is not a literal. |
| `s.trim_ascii()` | A new `str` |
| `s.to_ascii_lowercase()`, `s.to_ascii_uppercase()` | A new `str` |
| `s.split(t)`, `parts.join(t)` | A `Vec<str>`, and the text of one. An empty `t` of `split` is as in `replace`. |

## Values that may be absent

Use `v.get(index)`, `v.find(predicate)`, `m.get(key)`, `v.pop()` or
`text.find_byte(byte, start)` when a missing entry matters. A
vector search returns the first matching **element**. A string search
returns the byte **index**. Zero and negative values remain valid data.
Compact storage reads use the same value types as `v[i]`, so a byte
lookup returns `Option<u64>` and an f32 lookup returns `Option<f64>`.

```axiom
pure module sample
fn main() -> u64 {
    let values = [0, 41];
    values.get(1).map(|n| n + 1).unwrap_or(0)
}
```

Both `Option` and `Result` support `map`, `and_then`, `unwrap_or` and
early return via `?`. Use `Result.map_err` to transform an error.
Normal ownership rules still apply when a variant contains an owned value.

`Bytes.with_capacity(n)` reserves room for byte elements on native backends.
The interpreter treats the capacity as a hint. Use `Bytes.try_from_hex`
and `Bytes.try_from_base64` for strict decoding. Each returns
`Result<Bytes, BytesError>`. The error offset counts bytes from zero.
Base64 requires canonical padding and zero unused bits. The original
lenient decoders remain available.
