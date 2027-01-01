# Translation validation for u64 Wasm with a tail conditional

Run the integration test from the repository root with Z3 on `PATH`.
It uses the project's Rust library and the Z3 command line. No new crate,
Wasm runtime or proof bundle is required.

```sh
cargo test --locked --test verification -- translation_validation:: --nocapture --test-threads=1
```

## What is compared

[The existing integer tests](../tests/wasm_integer_semantics.rs) execute
Wasm in V8 on selected boundary values and check faults. This experiment
checks the full input domain of each **individual compiled export**.
Each case goes through the Axiom parser, type checker and
`codegen_wasm::emit_wasm_module` with optimization enabled by the backend.

1. [The source encoder](../tests/translation_validation/source.rs) walks
   the checked AST with its own environment for parameters and bindings.
2. [The Wasm encoder](../tests/translation_validation/wasm.rs) reads the
   emitted binary, checks the module layout, signature and actual export
   index, then symbolically executes the function body's stack and locals.
   It receives the expected function name and arity, with no SSA or
   compiler-provided opcode mapping.
3. [The solver harness](../tests/translation_validation/smt.rs) gives both
   sides the same unconstrained 64-bit inputs by position. It asks Z3
   whether this quantifier-free bit-vector formula is satisfiable.

```text
(source_traps != wasm_traps) OR
(!source_traps AND source_value != wasm_value)
```

An unsigned division or remainder by zero sets the trap condition, including
in a binding whose value goes unused. SMT bit-vector division has a value
even at zero, so comparing only the values would miss faults. Values printed
for a trapping side have no runtime meaning. Both sides trapping counts as
agreement. A source shift by 64 or more sets the trap condition. The Wasm
shift count uses a mask of 63 behind the check that the backend emits, following the
[integer semantics](verification-and-execution.md#integer-behavior-and-proof-scope).

For a source `if`, the condition is evaluated unconditionally. A division
inside the true arm faults only when the comparison holds and the divisor
is zero. The false arm uses the opposite guard. The Wasm reader derives
guards independently from the instructions. It handles two forms.

* With `select`, the operands and condition have all been evaluated when
  the instruction executes. A fault in either operand remains observable
  even when the other operand supplies the result.
* For the scalar backend's four-block dispatcher, the reader checks the
  initial program counter, block tests, branch depths, destinations and
  return. The only accepted paths are block 0 to either 1 or 2, then 3.
  It follows the encoded true and false destinations, gives each arm its
  own copy of the locals, guards its faults and merges the returned local
  with an SMT `ite`. No loop unrolling or assumed iteration limit is needed.

Only `unsat` passes an equivalence check. On `sat`, the harness requests a
model and prints a counterexample. A solver error, timeout (10 seconds per
invocation), unknown result or unsupported translation fails validation.
There is no sampling fallback.

## Straight-line baseline

The [test cases](../tests/translation_validation.rs) exercise ten separate
exports in the positive matrix. On the `adb570e0` backend with Rust 1.101.0
and Z3 5.3.3, all ten returned `unsat`.

| Input bits per export | Functions | Wasm module sizes in bytes, in order |
|---|---|---|
| 64 | half, mask, third, high, wrap | 83, 84, 84, 92, 86 |
| 128 | shift, quotient, remainder, reuse | 95, 88, 89, 100 |
| 192 | merge | 93 |

Two negative controls must return `sat`.

* For `x / 2`, the backend emits a logical right shift. The test checks
  the emitted instruction sequence and changes the opcode from `0x88`
  (`i64.shr_u`) to `0x87` (`i64.shr_s`) in memory. One solver witness was
  `x = 0x8000000000000000`. The source returned `0x4000000000000000`
  and the modified code returned `0xc000000000000000`. The test also
  checks the witness with Rust arithmetic. Other witnesses are possible.
* The test first checks the real compilation of `0 % x`, then substitutes
  the binary compiled for a constant zero. Both return zero on every
  nonzero input. The sole counterexample is `x = 0`, where only the source
  traps.

## Conditional cases

On the `2881c8e1` Wasm backend with Z3 5.3.3, the baseline four tests
passed before expansion. All nine tests passed after expansion. The ten
straight-line exports retained their sizes and verdicts. The eight new
cases each quantify over two independent u64 arguments (`x`, `y`).

| Conditional exports | Wasm bytes in order | Mismatch query |
|---|---|---|
| minimum, maximum, at_most, at_least | 86 each | `unsat` |
| guarded_division, guarded_remainder | 185, 191 | `unsat` |
| partial, eager | 185, 113 | `unsat` |

Three additional negative controls check different failure modes.

* Reversing the operands of the minimum's `select` returns the maximum
  for distinct inputs. The test checks the model's values with Rust.
* Swapping the two dispatch destinations for
  `if x == 0 { 0 } else { 0 % y }` preserves all nontrapping results
  but flips which path traps at `y = 0`. With `x = u64::MAX` and
  `y = 0`, only the source trapped.
* For `if y == 0 { 0 } else { x / y }`, the test substitutes the real
  binary for `let t: u64 = x / y; if y == 0 { 0 } else { t }`. The
  translated program now traps before the guard at `y = 0`. Z3 returned
  `x = y = 0`, where the source returns zero.

## Supported boundary

Each module contains one ordinary function with one to eight read-only
`u64` parameters, immutable explicitly typed `u64` bindings and a tail
expression. Allowed operations are integer literals, variables, wrapping
`+%`, `-%`, `*%`, unsigned `/` and `%`, bitwise `&`, `|`, `^`, and shifts
`<<` and `>>`. The tail may instead be a single `if` with an unsigned
comparison (`==`, `!=`, `<`, `>`, `<=`, `>=`) between such expressions and
one expression in each arm. Nested conditionals, statements inside arms,
checked arithmetic, contracts, loops, calls, effects, source imports and
other types are rejected.

The binary reader accepts the current scalar backend layout with its
unused `env.clock_now` import, one memory export, one function export
and up to 4,096 locals including arguments. It tracks i64 values, i32
comparison flags and the reserved dispatcher local separately. In addition
to the two conditional forms, it accepts i64 constants, local reads and
writes, the modeled arithmetic, comparisons and bit operations. Calls,
memory accesses, extra sections, arbitrary control flow and unknown opcodes
fail. A backend layout change may require updating the reader even when
the function remains equivalent.

This experiment trusts the parser and type checker, the two encodings,
the binary reader and Z3. It checks observable return bits and trapping
for the supplied translations only. It cannot establish correctness of
the compiler in general, an executing Wasm engine, other backends, or
runtime behavior outside this subset.
