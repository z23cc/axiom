# Axiom release notes

## Unreleased changes since v3.2.0

### Moving existing programs

- [Declare effects](docs/pure-modules.md) such as `uses { Console }` on functions that perform them and on their callers. Mark arguments that can change with `mut`.
- Use an explicit vector element type when signedness matters. A literal beginning with a negative integer now infers `Vec<i64>`. A bare `Vec.new()` can infer the same type from a first direct `push` of an `i64` in the same block.
- Direct integer literals assigned to `i64` must fit. Use `I64.from_bits` for a deliberate bit reinterpretation. A word vector's `sum()` wraps, while a pipeline's `sum()` checks overflow.
- Replace bare match bindings that hide an existing local with fresh names. A name in a pattern can bind a new value where a reader might expect a comparison.
- A `parallel` block waits for its branches. If a branch starts a separate task with `spawn`, use `Task.join_all()` before relying on its completion.
- Scripts reading a returned table key from `axiom run` now get the row number, matching compiled execution. The interpreter's diagnostic display still includes the table name.

### Verification and development tools

- Review the [verification policy](docs/verification-and-execution.md) per function. A successful check can include `UNCHECKED` functions. A `FALLBACK_SIM` function can run in the interpreter but blocks native compilation.
- [Semantic sessions](docs/semantic-sessions.md) support caller discovery and validated rename and parameter-change plans. Checkpoint committed session state before restarting the server.
- The CLI, MCP server, proof certificate metadata and repository map use the Cargo package version. Record the Git revision as well when comparing unreleased builds.
