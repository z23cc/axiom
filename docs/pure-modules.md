# Pure modules

A source file can start with `pure module name`. Every function and method
defined there, including private helpers, must pass the Tier 0 effect check.
An ordinary module can import a pure one. A pure module can call a helper
from an ordinary module if its reachable operations pass the same check.
The checker resolves imported names before following calls. An unused
effectful sibling in an imported file does not disqualify a helper.

Try [the quota example](../examples/pure_core.ax).

```sh
axiom check examples/pure_core.ax --strength --json
axiom run examples/pure_core.ax
```

A function can build and modify a local vector or string buffer, and can
consume an owned input with `take`. General `mut` parameters are forbidden.
A method may take `mut self` to update its fields, mutate its own containers
or reborrow the receiver for another method. Its helpers and implicit drops
must pass the same effect check.

At every call to such a method, including calls from ordinary modules,
use an exclusively owned mutable binding or a field rooted in one. A pure
method can also reborrow its own `mut self`. Borrowed aliases and external
`mut` parameters cannot supply the receiver. Keep other arguments independent
of the receiver. For example, bind a computed size to a local before passing
it to a mutating method on the same collection. These checks run at compile
time. See [collections](std-collections.md) for an example.

`PURE_EFFECT_VIOLATION` identifies a forbidden operation or a call path to
one. Keep these operations in the outer module.

- Declared capabilities, table access, file and network operations, clock
  and random input, and calls to external functions, even with `uses {}`.
- Task and channel operations, RPC, reactive functions, GPU and tensor
  operations, and observations of allocation or arena counters.
- Implicit drops that reach these operations. A return via `?` can run a
  destructor.
- Calls through unknown function parameters and unresolved trait dispatch.
  A local closure with a checked body can be used instead.

Tests are harnesses and may use effects. The functions they call still
undergo the same checks. Signatures are checked before specialization.
Generic method bodies are checked on their concrete instantiations.
A pure declaration makes no promise of termination, freedom from arithmetic
faults or a proved postcondition. Inspect the separate Tier 1 results.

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

## Values that may be absent

Use `v.get_opt(index)`, `v.find_opt(predicate)`, `map.get_opt(key)` or
`Str.find_byte_opt(text, byte, start)` when a missing entry matters. A
vector search returns the first matching **element**. A string search
returns the byte **index**. Zero and negative values remain valid data.
Compact storage reads use the same value types as `get`, so a byte
lookup returns `Option<u64>` and an f32 lookup returns `Option<f64>`.

```axiom
pure module sample
fn main() -> u64 {
    let values = [0, 41];
    values.get_opt(1).map(|n| n + 1).unwrap_or(0)
}
```

Both `Option` and `Result` support `map`, `and_then`, `unwrap_or` and
early return via `?`. Use `Result.map_err` to transform an error. The
checker examines inline closures and named functions at the call site.
Passing on a callback of unknown effect from a pure caller is rejected.
Normal ownership rules still apply when a variant contains an owned value.

`Bytes.with_capacity(n)` reserves room for byte elements on native backends.
The interpreter treats the capacity as a hint. Use `Bytes.try_from_hex`
and `Bytes.try_from_base64` for strict decoding. Each returns
`Result<Bytes, BytesError>`. The error offset counts bytes from zero.
Base64 requires canonical padding and zero unused bits. The original
lenient decoders remain available.
