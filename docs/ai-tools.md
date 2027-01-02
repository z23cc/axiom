# Proof and analysis tools

Use MCP `tools/list` for argument schemas. The following example calls the in-process prover with a complete source string.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"axiom_prove","arguments":{"source":"module demo\nfn f(x: u64) -> u64 ensures |r| { r == x } { x }","fn":"f"}}}
```

Parse the JSON text in `result.content[0].text`. Check for `error` before using the report. Both `axiom_prove` and `axiom_captures` require complete, well-typed source. They reject extra arguments, including paths, and never run a supplied command.

## Local package context

When working in a checkout, start with `axiom pkg inspect . --json` to
read the dependency graph, lock status and native trust requirements
offline. Use `axiom pkg --help --json` to identify commands that can write
files, fetch packages or compile adapters. See the [package CLI contract](package-resolution.md#agents-and-automation)
for error codes and recovery steps.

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

## Choose the check

- **Postcondition** — `axiom_prove` requires `fn` and an `ensures` clause for ordinary Tier 1 proof. A successful result identifies the function, property, `PROVEN` status and positive obligation count. Supported functions are pure, scalar and loop-free, with read-only parameters, no calls and no failure clauses.
- **Public return** — Set `noninterference: true` for `prove --noninterference`. The verifier compares implementations with identical public inputs and independent `Secret` values, ignoring the target's postconditions. At least one secret parameter and no preconditions are required. The check covers public return equality and arithmetic safety. Timing, resource use and concurrent observations are outside its scope.
- **Portable evidence** — `--alethe` is CLI-only. For example, run `axiom prove examples/proof_views.ax --fn public_value --noninterference --alethe NEW_DIR --json` with a fresh output directory, cvc5 and Carcara. An MCP proof produces no bundle. See [evidence and replay](certificates.md#per-function-alethe-evidence).
- **Captures** — Pass a program to `axiom_captures` for the same conservative report as `axiom captures FILE --json`. Inspect effects, callback uses, parameter escapes and limitations. Empty summaries cannot establish purity.
- **Typed holes** — `axiom_holes` defaults to static inspection. Add `live: true` for `holes --live` using test blocks, or provide `fn` and `inputs` for named samples. Each bounded run stops at its first hole, completes or faults. Methods, external calls, spawned tasks and arenas are unsupported.
- **Contract strength** — Set `check_strength: true` on `axiom_check`, `axiom_infer_specs` or `axiom_audit_diff` for `--strength`. Inspect `contract_strength` for vacuity, surviving mutations and truncation. These bounded scalar checks cannot establish completeness. Warnings leave ordinary verification unchanged but fail the strength-enabled audit of the proposed module.

## Editor behavior

Hover over a top-level function or request code actions at its line. Functions with typed holes show live sampling guidance. Other functions show analysis commands and proof prerequisites. Replace `FILE` and `NEW_DIR` manually. These hints do not certify eligibility or run the commands. The corresponding `source.axiom.guidance` actions are disabled and contain neither edits nor executable commands. Clients that hide disabled actions can use hover. Existing synthesis, inference and repair actions remain separate.

## Short agent workflow

Start with [`axiom primer`](primer.md). Pick a [profile and report
budget](infra-mcp.md), then request [contract views](infra-primer.md) with
`bodies: "focus_only"`. Review [mechanical fixes](infra-fixes.md) against
the checked revision. [Proof advice](infra-proof.md) includes candidate
contracts for human review. A change to the accepted input domain can
affect callers even if the local check passes.

## Choose the source once

A tool that accepts Axiom source can read it from an active draft or a disk
file. These are alternative argument objects for `axiom_check`.

```jsonl
{"source":"module demo\nfn f() -> u64 { 1 }"}
{"workspace_root":"/work/shop","file_path":"src/main.ax"}
{"session":"pricing"}
```

Use a relative `.ax` file inside the workspace. Disk requests load imports
using the compiler's disk loader. Keep a session open for repeated edits.
A session sees its own accepted changes, even before a commit. Check, test,
proof and JIT link imports from the selected file. Pass `file_path` to
select another draft file. Omitting it selects the entry. A read does not pin a symbol for conflict detection.

`axiom_patch` and `axiom_fix` return proposals. To change the private draft
use the session's editing operations. Publish with `commit` and explicitly
use `flush` for a disk workspace.

## Semantic sessions over MCP

Keep one `axiom mcp` process open. In the default profile, call
`axiom_session` with the [session request](semantic-sessions.md#requests)
in `arguments`. For example, send these JSON-RPC lines in order.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"axiom_session","arguments":{"op":"open_workspace","root":"/work/shop"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"axiom_session","arguments":{"op":"begin","session":"pricing"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"axiom_check","arguments":{"session":"pricing","compact":true}}}
```

Use `axiom mcp --profile full` for specialized tools and the individual
`axiom_session_<op>` tools. Omit `op` when calling an individual tool.
The following example uses a fresh process with that profile.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"axiom_session_open","arguments":{"source":"module demo\nfn f() -> u64 { 1 }"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"axiom_session_begin","arguments":{"session":"a"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"axiom_session_patch","arguments":{"session":"a","kind":"replace_body","fn_name":"f","code":"{ 2 }"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"axiom_session_impact","arguments":{"session":"a"}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"axiom_session_preview","arguments":{"session":"a"}}}
```

Parse `result.content[0].text` as the session JSON reply. Pass the preview's
`head_revision` and `digest` as `expected_head` and `expected_digest` to
`axiom_session_commit` with the same session name. Session errors retain
their error codes and set `isError`. Invalid MCP arguments can instead return
JSON-RPC error -32602. The MCP worker owns one in-memory workspace.
Stopping or losing the worker loses its drafts and head. Save committed
work with `axiom_session_checkpoint` and use `axiom_session_restore` on a
fresh worker. Commits do not write source files.

Use MCP only with trusted clients and code. The standalone `axiom_test`
tool accepts a draft via `session` even without `--allow-tests`.
Use `axiom mcp --profile full --allow-tests` on Unix for `axiom_session_test`.
This session operation runs tests in a fresh worker
with access to host resources. A completed but unsuccessful test run sets
`isError` and returns `ok: true` with `success: false`. See
[candidate tests](semantic-sessions.md#test-the-candidate-on-the-server)
for the commit guards and isolation limits.

## Can two results satisfy the same contract?

Use `axiom check FILE.ax --strength --json` or set `check_strength: true`
in the MCP check. Inspect `contract_strength[].determinacy`. For example,

```axiom
module choices
fn f(x: u64) -> u64 ensures |r| { r == x || r == 999 } { x }
```

The implementation passes, and the bounded mutations can all be rejected
or equivalent. The separate query still finds a permitted input such as
`998` with two acceptable results, `998` and `999`.

- `multiple` includes `inputs` and two distinct `results` as strings.
  A specification may intentionally allow a choice, so this does not
  trigger a warning or change the audit decision.
- `unique` proves at most one permitted result per legal input under the
  verifier's scalar semantics. It cannot establish that the intended
  requirements were chosen or that execution terminates.
- `inconclusive` includes unsupported contracts, missing witnesses, solver
  limits and exhausted budgets. A result-dependent arithmetic fault can
  also prevent classification.

For eligible proven read-only scalar functions the query keeps the input
constraints, replaces the implementation with two arbitrary result values
and checks that distinct values cannot both satisfy all postconditions.
It runs after mutation checks using the remaining 64-probe module budget.
