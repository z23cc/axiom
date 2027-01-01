# Axiom release notes

## Unreleased changes since v3.2.0

### Moving existing programs

- `Io.read_file(path)` and `Io.arg(i)` now return `Option<str>`: `None` for a file that cannot be read and for an index past the last argument, `Some("")` for an empty file or argument. Write `Io.arg(1).unwrap_or("")` for the old result.
- Tier 1 now follows signed vector elements and uses the declared vector type for empty branches. Functions that read `Vec<i64>` or `Vec<i32>` can compile when their proof obligations hold.
- Map and channel writes now check byte literals, and map snapshots preserve `u16`, `u32` and `i32` constraints while `u8` and `f32` snapshots use full-word vectors.
- Map snapshots and pair iteration preserve signed keys, signed values and booleans. Word vectors support pipelines and sorting in element order, including signed map snapshots. Signed pipelines and `wrapping_sum()` on `Vec<i64>` keep signed results. Use `any` or `filter` to search booleans and keys. Read values with a custom `drop` using `get`.
- Read borrowed resources before replacing or removing map or vector elements. Later reads now fail with `DROP_EXPIRED_BORROW`, also when a closure, a handler arm or the turn before a `while` condition makes the change. A change of another field or of a map whose row has a name of its own does not end the borrow. Final calls run before any cleanup they can observe. Independent calls retain tail recursion. Discarded block results are dropped at block exit, and the interpreter drops a `take self` receiver once.
- A calculation with only literals, such as `0 - 7`, is signed where the program needs an `i64`, also in the arguments of built-in methods. It was a `u64` before and faulted.
- A vector gets `u64` elements when nothing in the program says what it holds, as in `Vec.zeroed(3)`, `Vec.with_capacity(3)`, `[1, 2]`, `(0..3).collect()` and a `Vec.new()` that a loop fills. Storing an `i64` or `i32` in it is now an error, because the sign would get lost. Write `let mut v: Vec<i64> = ...;` for signed elements, or `Vec<u64>` to keep the bits. Other values such as `Key<T>`, `bool` and `u8` go in as before.
- The interpreter now preserves a struct passed to `insert` as the value of a table’s only column.
- The lexer rejects a NUL byte in a string literal. Use `Vec<u8>` to store binary data.
- A call such as `Foo.val()` is ambiguous when `Foo` names both a local binding and a type with an associated function `val`. Rename the local and update its instance calls.
- Rename types and generic parameters that reuse built-in type names. Nested generic implementations must match the complete receiver type.
- Closure result inference includes explicit returns. Typed tuple bindings retain element refinements on updates.
- Generic specialization, contract comparisons and editor renames distinguish source bindings from compiler-generated names.
- Evaluate complex keys and operands before indexed `*=`, `/=` or `+%=`. Separate a write to the target from a compound update of that target.
- Match tuple arity even when ignoring elements. Reordered tuple fields bind by index.
- Use distinct import prefixes, local callbacks and contract binders. Numeric termination measures and nested `old` references are checked in the enclosing contract.
- Pass read arguments to assertions and console output. A mutable argument cannot be a scalar copy from a vector.
- Explicit map types constrain literal contents. Empty vector forms infer alike and nested integer rows no longer take the first row as an annotation.
- Audit comparisons and formatting now distinguish literal text from compiler-generated names.
- Rename impl methods that collide with built-ins or variants. When a scalar has the name of a function, rename the scalar or call the function through its module.
- End a `par_for` iteration with `return;`. A value return or `?` cannot deliver a result to the enclosing function.
- Go migration rejects binary operations on untyped floating-point constants when translation would round operands before evaluation. Use a typed operand if float64 rounding is intended.
- Separate `=` from unary minus in reassignment. Choose `x = -1;` or `x -= 1;`. Comparisons in discarded branch and loop results must also be used explicitly.
- Replace `--x` and `x++` with `x -= 1` and `x += 1`. Separate consecutive minus signs or use parentheses. A comparison used as a statement is now an error.
- End `//` comments inside interpolations with a real line break. An escaped `\n` cannot end a comment.
- Put the module name on the header line, omit empty generic lists and remove receiver type annotations in methods. Rename aliases that hide a primitive type.
- Use distinct variant names that cannot be read as built-in types in state annotations.
- Separate an `if … else` statement from a following operator with `;` when any branch has a tail value.
- Handler arms must bind exactly the declared number of operation parameters. Union branches retain their wider type in either order.
- Write numeric separators only between valid digits. Use finite floats and LF or CRLF for line comments.
- Large positive literals must fit an `i64` operand on either side of a binary operation. Use `I64.from_bits` for bit patterns.
- Split guarded `|` patterns into separate arms when the same binding comes from different tuple positions.
- Give vector literals an explicit type when combining `i64` and `u64` values. An inferred element type no longer authorizes an implicit change of sign.
- An unannotated vector of integer literals such as `[0, -1]` now infers `Vec<i64>` regardless of element order. Give an explicit type for unsigned arithmetic.
- Use fresh names for payload and `as` bindings. Rename a local variable that makes a unit variant access ambiguous. Imports cannot take the current module's name for a different module.
- Group a negated operand next to a bitwise operator or shift. Choose `(-x) >> 1` or `-(x >> 1)`. Negative numeric literals remain valid.
- Escape literal closing braces in format strings as `}}`. After a statement-leading `if` or `match`, parenthesize the value before `?` or start a separate hole after `;`.
- Write `|| value` for a zero-parameter closure. Separate nested parameter lists, as in `|x| |y| x`.
- Use `decreases { n }` on functions and loops. The measure must have braces and no trailing comma.
- Terminate every type alias with `;`, including aliases with a `where` predicate.
- End `trait` methods, `effect` operations and `extern fn` declarations with `;`. Regenerate C bindings with `axiom bindgen`. Write `read() => 42` for a handler with no parameters.
- Separate adjacent `enum` and `typestate` variants and adjacent `match` and `handle` arms with commas. A newline alone does not separate entries.

- Separate wrapping arithmetic from checked arithmetic with parentheses, as in `(x +% y) * z` or `x +% (y * z)`.
- Group mixed logical operators explicitly. Choose `a || (b && c)` or `(a || b) && c`. Chains of only `&&` or only `||` remain valid.
- Split chained comparisons into explicit tests such as `lo <= x && x < hi`. Use `(a == b) == expected` to compare the boolean result.
- Group different bitwise operators explicitly, including opposite shifts. Write `(x >> 8) & 255`. Repeated uses of the same operator still group to the left.
- [Declare effects](docs/pure-modules.md) such as `uses { Console }` on functions that perform them and on their callers. Mark arguments that can change with `mut`.
- Parenthesize bitwise operations and shifts when mixing them with arithmetic or comparisons. Write `(flags & mask) == 0` and choose `(a + b) << 1` or `a + (b << 1)` explicitly.
- Use uppercase numeric namespaces for limits, such as `U64.MAX` and `I64.MIN`.
- Write `Door.Open` in match patterns. Keep `Door<Open>` for narrowed type annotations.
- Always specify vector element types in annotations, including `Vec<u64>`. A literal beginning with a negative integer now infers `Vec<i64>`. A bare `Vec.new()` can infer the same type from a first direct `push` of an `i64` in the same block.
- Direct integer literals assigned to `i64` must fit. Use `I64.from_bits` for a deliberate bit reinterpretation. Replace `v.sum()` on `Vec<u64>` and `Vec<u8>` with `v.wrapping_sum()` to keep the low 64 bits. Integer pipelines keep checked `.sum()`. Floating-point vectors keep `.sum()`.
- Start braced constructions with `new`, including `new Point { x }`, `new Event.Hit { x }` and `new Map { }`. Unit variants still use `Door.Open`.
- Bind values explicitly in `match` arms. Write `let x => x` or `(let x, _) => x`. Choose a fresh name and a guard to compare against a local, as in `let x if x == expected => 1`.
- Bind the whole variant with `Event.Hit as hit`. Parentheses extract the payload in `Some(x)`, `Ok(x)` and `Err(e)`, including qualified patterns such as `Option<u64>.Some(x)`.
- Reserve `Some`, `None`, `Ok` and `Err` for constructors. Rename conflicting declarations and bindings. See the [agent syntax guide](docs/ai-tools.md).
- A `parallel` block waits for its branches. If a branch starts a separate task with `spawn`, use `Task.join_all()` before relying on its completion.
- Scripts reading a returned table key from `axiom run` now get the row number, matching compiled execution. The interpreter's diagnostic display still includes the table name.

### Verification and development tools

- Temporaries survive to the end of their statement across vector literals, pipelines, callback arguments, indexed writes, destructuring and field checks. A vector literal in a condition or a loop bound ends before the branch or the loop. The container of a `for` ends with the loop, instead of with the block or, in the interpreter, before the first turn. Unused values of nested `if` and `match` blocks end in their own block. A condition that moves an owner no longer drops it twice. Indexed writes to vectors of structs evaluate the index first. Contracts reject effectful temporary drops.
- Proofs check for empty random ranges, integer range sum overflow and unrepresentable storage requests. Tensor operations with unknown output sizes can require simulation.
- Vectors now release nested containers and owned fields of structs and enums on replacement and final release. Saved elements keep their shares across replacement.
- A row that an argument, a `match` or a `for` reads from a vector or map stays valid when a later argument, a guard, the arm or the loop body replaces it, also through a call with `mut` or `mut self`, a closure or the arm of a handler. The interpreter and compiled programs now agree.
- Integer operations on `if` expressions keep the signedness of their operands when compiled. A signed return type no longer changes an unsigned right shift.
- Verification keeps unused generic contracts and checks trait bounds across implementations, including in modules with specialized types or custom destructors.
- The interpreter evaluates loop `decreases` arithmetic beyond 64 bits within the step budget. Calls in a measure and ordinary calls use separate `@memo` entries.
- Proof and recheck diagnostics for implicit drops show the source expressions that triggered them.
- `axiom check` now runs each `PROVEN` function in the interpreter on up to 1,000 inputs. A run that breaks the proof turns the function into `PROOF_FAILED`. JSON results list the runs under `proof_rechecks`. See [Runs that check the proofs](docs/verification-and-execution.md#runs-that-check-the-proofs).
- Tier 1 no longer proves some wrong contracts. A proof now follows the body of a method and of a `drop`, sees what a callee does to a `take` parameter, and keeps track of a container with two names. It also needs a `decreases` for each loop and each recursive function that an `ensures` or an invariant calls. A function that was `PROVEN` can become `PROOF_FAILED` or `FALLBACK_SIM`, which blocks `build`: read its counterexample or its note. Give a method an `invariant` in each loop if a function with a contract calls it.
- Review the [verification policy](docs/verification-and-execution.md) per function. A successful check can include `UNCHECKED` functions. A `FALLBACK_SIM` function can run in the interpreter but blocks native compilation.
- [Semantic sessions](docs/semantic-sessions.md) support caller discovery and validated rename and parameter-change plans. Checkpoint committed session state before restarting the server.
- The CLI, MCP server, proof certificate metadata and repository map use the Cargo package version. Record the Git revision as well when comparing unreleased builds.
