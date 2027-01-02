# AI Tools, MCP & Language Pitfalls

Start the pure-Axiom MCP server with `./axiom mcp --v2` (recommended **5-primitive converged profile** — `axiom_map`, `axiom_capsule`, `axiom_apply`, `axiom_propose_spec`, `axiom_audit`, ~63% lower schema overhead with Spec Vault isolation) or `./axiom mcp` (legacy 19-tool compatibility profile). See [Post-Text Agent Substrate](post-text-substrate.md) for the full dual-hash semantic graph, distinguishing-trace audit, and `./axiom session` multi-agent protocol.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"axiom_capsule","arguments":{"path":"examples/ai_typed_holes.ax","target":"?todo","budget":4000}}}
```

Parse the JSON text in `result.content[0].text`. Check `status` / `code` before acting on the reply.

## Local package context

When working in a checkout, check package dependencies with `./axiom pkg check . --json` and inspect workspace structure with `./axiom graph FILE --json` or `./axiom repo-map DIR --json` (all run offline in `PATH="/nonexistent"`). See [Pure-Axiom Packages](../packages/README.md) for path dependency layout.

## Logical and numeric expressions

Group mixed `&&` and `||` with parentheses. In `admin || (member && active)`,
an admin always passes. In `(admin || member) && active`, an admin must
also be active. A chain like `a && b && c` needs no parentheses.

Use one comparison per operand of `&&` or `||`. Write `lo <= x && x < hi`
for an interval and `a == b && b == c` for three equal values. Bind a
computed middle value once with `let` before testing it twice. To compare
a boolean result explicitly, write `(x < hi) == expected`.

When different bitwise operators occur together, make the order explicit.
For example, `(word >> 8) & 255` selects the second byte. Repeating the
same operator, as in `a | b | c`, needs no extra parentheses.

When negation meets a shift or bitwise operation, choose which runs
first. With signed `x = 3`, `(-x) >> 1` gives `-2`, while `-(x >> 1)`
gives `-1`. A negative numeric literal like `-1` needs no extra grouping.

Group bitwise operations and shifts explicitly when combining them with
arithmetic or comparisons. Write `(flags & mask) == 0`. Choose between
`(a + b) << 1` and `a + (b << 1)` according to the intended result.
Wrapping operators such as `+%` count as arithmetic. The two sides of
`&&` and `||` are independent expressions.

Group wrapping operators (`+%`, `-%`, `*%`) separately from checked
operators (`+`, `-`, `*`, `/`, `%`). In `(x +% y) * z`, the sum wraps
before multiplication. In `x +% (y * z)`, the product must fit before
addition. Comparisons separate the two sides, so `a +% b == c + d` is valid.

Use `U8.MAX`..`U64.MAX` and `I32.MIN`..`I64.MAX` (and matching `.MIN`/`.MAX`) for integer limits. Spell out the element
type in annotations, including `Vec<u64>`. A call to `Vec.new()` can
still infer its element type.

Use `v.wrapping_sum()` on `Vec<u64>`, `Vec<i64>` and `Vec<u8>` for addition modulo 2^64.
The result is signed for `Vec<i64>`.
For a checked integer total, use a pipeline such as `v.map(|x| x).sum()`
or a loop with `+`. Floating-point vectors use `v.sum()`.

A vector of `u64`, `i64`, `bool` or `Key<T>` can start a pipeline, including a map
snapshot. For example, `m.values().filter(|x| x < 0).sum()` on a
`Map<u64, i64>` adds the negative values as `i64`. `find` gives the first
match as an `Option`, and stops the pipeline there.

## Literals and guarded patterns

Use underscores only between digits of the same radix. Float literals must be finite.
Use `/* ... */` for an inline comment in a format hole. A string escape cannot end a line comment there.
End line comments with LF or CRLF. When comparing with an `i64`, use
`I64.from_bits(U64.MAX)` for the bit pattern of −1, in either operand order.

Split guarded alternatives into separate arms if a binding comes from different
tuple positions. Write `(let x, 2) if x == 2 => 1, (1, let x) if x == 2 => 1`
so each alternative gets its own guard.

## Integer vectors

When a vector has only integer literals and no expected type, a negative
literal anywhere selects `Vec<i64>`. Both `[0, -1]` and `[-1, 0]` are
signed. Every element must fit. When mixing signed and unsigned values, give the vector an explicit
type. For example, if `n: i64`, use `let v: Vec<i64> = [0, n];` to
preserve the sign or `let v: Vec<u64> = [0, U64.from_bits(n)];` to store the bits.

An empty `[]` and `Vec.new()` can both use the first direct `push` to infer
the element type. Each nonempty integer row in an inferred nested vector
is checked independently. Use `Vec<Vec<i64>>` when rows need a common signed type.
Explicit map types constrain both keys and values even for `new Map<u64,u64>{}`.

## Assignment and destructuring

For reassignment write `x = -1;` to store a negative value. Keep the minus sign separate from `=`.
Use `x -= 1;` and `x += 1;` for updates. For double negation write
`-(-x)`. To subtract a negative operand use `a - (-b)`.
Use `x = 2;` to assign and `assert(x == 2);` to check equality.
Writing `x == 2;` discards the result and triggers `DISCARDED_COMPARISON`.

For an indexed compound assignment other than `+=` and `-=`, put calls and complex expressions in
bindings before the update. For example, write `let i = next(); v[i] *= 2;`
so the index is evaluated once. If a right-hand side also changes the target,
make the order explicit with a separate statement.

A tuple binding has one position per element, including every `_`.
For a pair use `let (first, _) = pair;`. Explicit tuple constructors select
fields by index even when the initializer lists them out of order.

Pass plain values to `assert`, `assert_eq` and `Console.print`. A scalar
returned by `v[i]` is a copy. Update the container explicitly when
the change must persist.

## Contract names

Give an `ensures` result a name distinct from the function parameters.
Use fresh closure parameters when reading entry values with `old`.
For example, write `ensures { (0..v.len()).all(|i| v[i] == old(v[i])) }`.
Both loop and function `decreases` clauses need a numeric measure.
Methods inside `impl` blocks accept the same `uses`, `fails`, `requires`,
`ensures` and `decreases` clauses as top-level functions.

## Names and bindings

Write `module demo` on one line. Omit an empty generic list.
Inside a trait or implementation use `fn read(self)`, `fn set(mut self)`
or `fn finish(take self)`. The receiver type comes from the enclosing declaration.
Keep primitive type names free of aliases.

Choose enum and typestate tags distinct from built-in types. For example,
use `S<Ready>` for a state and reserve `Vec<u64>` for an actual vector.
Bind exactly one handler parameter per operation parameter, including `()`
for a nullary operation. Give an `if` with a value in just one branch a
terminating semicolon before starting a negative expression.

Use fresh type names and generic parameters such as `T`. The names `i64`,
`u64`, `f64`, `bool`, `str`, `unit`, `Vec`, `Map`, `Channel`, `Key`, `Tainted`
and `Secret` are reserved in type declarations and type parameter lists.
An implementation for `B<Vec<T>>` applies only when the argument of `B`
is a vector. A method on that implementation cannot be called on `B<u64>`.

A closure's explicit returns and reachable tail expressions determine its
result type together. In a typed tuple binding such as
`let (mut x, _): (u8, u64) = (255, 0);`, an update to `x` must still fit `u8`.

Avoid naming methods after built-in operations or variants on the same type.
A non-callable local cannot double as a function name at a call site.
Use a qualified call such as `lib::total(total)` or rename the variable.

If `Foo` declares an associated function `val()`, keep `Foo` free of local
bindings at every `Foo.val()` call. Rename the local to `item`, then use
`Foo.val()` for the associated function and `item.val()` for the instance
method. This rule also applies to parameters and loop bindings.

In a `par_for` body, use `return;` to finish just the current iteration.
Use `match` to handle errors there. Use a sequential loop if a value
or error must return directly from the surrounding function.

Avoid naming a local callback after a built-in such as `comptime`. A closure
parameter cannot silently redirect a call to a global function with the same name.
Keep the declared names, paths and aliases of imports distinct across modules.

Keep a module's own name free for local references. In `module app`, use
`import lib as ext;` to distinguish `ext::run()` from `app::run()`.

Avoid using an enum name as a variable. When `E` names a type and a
local value, `E.X` could be a variant or a field. Rename the variable
to `record` and use `record.X` for the field. The same check applies
to `new E.X {}` with no fields.

Use a fresh name for a pattern payload or an `as` binding. To compare a
payload with an existing `x`, write
`match opt { Some(y) if y == x => 1, _ => 0 }`.

## Format strings and propagation

In format string text, write `{{` and `}}` for literal braces. For example,
`f"{{{1}}}"` produces `{1}`. Ordinary strings keep single braces.

At the start of a statement, group an `if` or `match` before applying
`?`, as in `(if ready { x } else { y })?`. For a separate hole, end the
preceding statement with a semicolon first.

## Closures

Use `|| true` for a closure with no parameters. Leave a space before a
nested closure, as in `|x| |y| x` or `|x| || x`. In `|x| x || false` the
second pair of bars means logical OR.

## Termination measures

Write one expression in braces after `decreases`, for example
`decreases { n }` on a recursive function or `decreases { n - i }` on a
loop. Omit the comma after the expression.

## Type aliases

End a type alias with a semicolon. Write `type Count = u64;` or
`type Digit = u64 where self < 10;`. A newline does not end the alias.

## Function signatures and handlers

End each function signature in a `trait` or `effect` with `;`, including
the last one. End each `extern fn` declaration with `;` after any link name.
Always include a parameter list on handler arms, even for zero arguments.

```axiom
module demo
effect Input { fn read() -> u64; }
fn main() -> u64 { handle Input.read() with Input { read() => 42 } }
```

## Generating match arms

Put a comma between variants in `enum` and `typestate` declarations and
between arms of `match` and `handle`, even after an `if` expression. For example,
write `match n { 0 => 3, -1 => 4, _ => 5 }`. Without the first comma,
`-1` can be read as subtraction. A final comma is optional.

Qualify user-defined variants, including unit variants. For example,
`match d { Door.Open => 1, Door.Shut => 2 }` lets the checker report a
missing arm if the enum later gains a third state. A bare name
such as `Shut` or `Shutt` is rejected. Use `_` only if every remaining
case should have the same result.

The names `Some`, `None`, `Ok` and `Err` are reserved for constructors.
Use distinct names for functions, types and bindings, including in imported
modules. For example, rename a factory to `make_some`. Qualified member
names such as `Maybe.Some` remain available.

The bare patterns `Some`, `None`, `Ok` and `Err` always select variants. Write `let x` to bind a whole
value or `(let x, _)` to bind one tuple element. Other bare identifiers
are rejected regardless of case. During migration check whether the old
name meant a variant before adding `let` to an intentional binding. Reusing a visible local or parameter here is a
`PATTERN_SHADOW` error, including inside tuple patterns. To compare with
an existing value, use a guard such as
`match n { let x if x == expected => 1, _ => 0 }`.

Both `Some(x)` and `Option<u64>.Some(x)` bind the payload. The same
rule applies to `Ok(x)` and `Err(e)` on `Result`. Use
`Option<u64>.Some as x` for the whole variant, with payload `x.value`.
When migrating old qualified patterns, replace the parentheses around
the binding with `as` to keep the original type and field accesses.
For a custom enum or typestate, destructure fields directly with
`Door.Open { id }` or `Door.Open { id: x, .. }`, bind the whole variant with
`Door.Open as d` to access fields such as `d.id`, or write just `Door.Open` to
test the tag. Parentheses only extract the payload of `Some`, `Ok` or `Err` on
Option and Result. A custom variant with the same name still uses `{ ... }` or
`as`, for example `Maybe.Some { val } => val` or `Maybe.Some as s => s.val`.

## Types and variant paths

Use `::` to select an item in a module and `.` to select a variant.
Angle brackets belong to the type. A type annotation can restrict a
parameter to one state, but a match arm must spell out the tag with a dot.

```axiom
enum Door { Open, Shut }
fn score(d: Door<Open>) -> u64 {
    match d { Door.Open => 42, _ => 0 }
}
```

For a generic enum, put the tag after the complete type, for example
`shapes::Box<Vec<u64>>.Full as box`. Use `Payment.Settled` in a match
even when the signature contains `Payment<Settled>`.

## Constructors in control flow

Use `new` for every braced value constructor, including empty values, maps,
generic types and variants. The braces belong to the constructor regardless
of what follows. Module paths, shorthand fields and lowercase variant names
are supported.

```axiom
if p == new Point { x } || ready { 1 } else { 0 }
match new Empty {} { _ => 1 }
match new Box<u64> { item }.item { 0 => 1, _ => 2 }
if new Tag.Hit { x } == t || ready { x } else { 0 }
let labels = new Map { 1: 42 };
```

`new` constructs a value without calling a function or implying heap
allocation. Leave declarations, patterns and unbraced unit variants such
as `Door.Open` unchanged. The word `new` can still name a variable,
function or method.

## Reading local check results

For a local `axiom check FILE --json`, a source loading or parsing failure
exits with code 1 and writes a JSON report to stdout. Check for
`status == "FRONTEND_ERROR"` before reading proof results. The first
`tier0_diagnostics` entry has code `LOAD_ERROR` or `PARSE_ERROR` (including
lexical errors), a message and a location. The file may be null and
coordinates may be zero when no location is available. Empty proof and
hole arrays at this stage mean analysis did not run.

MCP `axiom_check` returns the same frontend status, diagnostic codes and
coordinates inside `result.content[0].text`. Inline input is named `<source>`.
On a frontend failure, `result.isError` is true and the text still contains
`ok: false` and the original `error` message. A type error is a completed
check with `isError: false` and `status: "TIER0_ERROR"`.

After loading, inspect diagnostics, typed holes and per-function proof
status separately. A successful exit can still include warnings or holes.
Use the ordinary local check for the full report. Incremental summaries,
daemon replies and MCP tool errors have their own envelopes.

## Choose the right check & agent primitive

- **Hierarchical semantic graph & spec-first diff** — `./axiom graph FILE [--summary|--full|--module M|--filter P|--only-holes|--write] --json` computes De Bruijn alpha-equivalent `SpecHash`, `ImplHash`, and `WitnessHash` (auto-summarizing repos > 64 nodes for >100× smaller map payloads); `./axiom audit OLD NEW --json` isolates `spec_changed` from `impl_only_changed`; `./axiom verify-witness FILE --json` runs a ~2 ms 0-reproof cryptographic witness CI gate.
- **Schema-complete `HoleCapsule v2`** — `./axiom capsule FILE TARGET [--budget N] --json` (MCP v2 `axiom_capsule`) returns `axiom.capsule.v2` with the focus function, typed hole context, callee `SpecNode` signatures/contracts (zero bodies), plus `type_defs` (`struct`/`enum`/`typestate`), `table_defs`, `dep_methods`, and live `spec_audit`.
- **Zero-LLM symbolic synthesis & hybrid Treefinement** — `./axiom synth FILE [--target ?hole] [--write] [--json]` (and `session` `{"op":"synth"}`) directly synthesizes and formally verifies contract-directed (`struct`, nested `typestate`, piecewise ITE) and CEGIS holes (`max2`, `abs_diff`, multi-file deltas) with 0 LLM tokens; [sdk/axiom_search.py](../sdk/axiom_search.py) layers counterexample-guided Treefinement on top.
- **Spec-Vault-locked edits** — `./axiom apply FILE --op fill_hole|replace_body|add_fn|add_type --target T --code C [--write] --json` (MCP v2 `axiom_apply`) verifies via sub-ms CoW `fork()`+pipe on live `VfsOverlay` and hard-rejects unauthorized `SpecHash` changes with `SPEC_MUTATION_FORBIDDEN`.
- **Isolated contract proposals** — `./axiom propose-spec FILE --fn FN --code CODE` (MCP v2 `axiom_propose_spec`) evaluates proposed contract changes without writing to disk, reporting caller blast radius and anti-spec-hacking findings.
- **Structured anti-spec-hacking & distinguishing traces** — `./axiom spec-audit FILE [--fn FN] --json` (MCP v2 `axiom_audit`) runs 100% locally in `boot_smt.ax` (16-var zero-Z3 SMT with scalarized `struct`/`typestate`/`Option`/`Result`) to classify contracts as `TIGHT_CATEGORICAL`, `UNDER_SPECIFIED`, `WEAK_TRIVIAL`, or `VACUOUS_REQUIRES` with concrete distinguishing traces.
- **Sub-ms multi-agent transactional sessions** — `./axiom session` keeps the multi-file workspace and warm AST+graph cache in memory with isolated drafts (`begin`), `synth`, multi-file `add_fn`/`add_type` (`file` target), `checkpoint`/`revert`, dense RLVR telemetry (`apply`), and automatic semantic rebase/merge on `commit`.
- **One-shot self-healing & simulation** — `./axiom heal FILE --write --json`, `./axiom sim FILE --json`, `./axiom fuzz FILE --fn FN --json`, `./axiom cluster-sim FILE --json`, and `./axiom mir FILE --json`.

## Short agent workflow

1. Start with [`./axiom primer`](primer.md) and `./axiom mcp --v2` (5 tools: `axiom_map`, `axiom_capsule`, `axiom_apply`, `axiom_propose_spec`, `axiom_audit`).
2. Call `axiom_map` (auto-summarized on large repos; drill down with `module`/`filter`/`only_holes`) to discover symbols, `SpecHash`es, and open typed holes (`?name`).
3. Run `./axiom synth` (or `session` `{"op":"synth"}`) to auto-close deterministic and CEGIS holes with 0 LLM tokens, then call `axiom_capsule` (`HoleCapsule v2`) on remaining holes to fetch schema-complete contract-only context plus live `spec_audit`.
4. Fill holes or update bodies via `axiom_apply` (or `./axiom session` / [sdk/axiom_search.py](../sdk/axiom_search.py) for counterexample-guided Treefinement); `SpecHash` remains locked against silent weakening.
5. For intentional contract changes, submit through `axiom_propose_spec` and review the caller impact and distinguishing-trace report before committing; gate CI with `./axiom verify-witness FILE --json`.

See [Post-Text Agent Substrate](post-text-substrate.md) for full protocol details, [sdk/axiom_rlvr.py](../sdk/axiom_rlvr.py) for the RLVR gym, and [sdk/axiom_search.py](../sdk/axiom_search.py) for the hybrid synthesis engine.
