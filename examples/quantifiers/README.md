# Bounded predicates over word vectors

```sh
cargo build --locked --bin axiom
target/debug/axiom check examples/quantifiers/queries.ax --no-cache --json
target/debug/axiom run examples/quantifiers/queries.ax
target/debug/axiom run examples/quantifiers/queries.ax --jit
python3 -B bench/verification/quantifiers.py target/debug/axiom --require-all
```

The [queries](queries.ax) example uses ordinary executable pipeline syntax.
The demo returns 42, including on a supported JIT. The SMT evaluator handles
the following fragment directly in requirements, postconditions, loop
invariants and expressions.

* Use `Range.new(0, v.len())` or `Range.new(1, v.len())` with a plain
  u64 vector. The exclusive upper bound is the current length.
* Apply `.all(|i| predicate)` or `.any(|i| predicate)`. On an empty range
  all is true and any is false. This includes starting at 1 on an empty
  vector.
* Compare unsigned literals, the index, captured u64 variables and elements
  of v using equality, inequality or order. Combine comparisons with
  `!`, `&&` and `||`. Both `v[i]` and `v.get(i)` work. A range starting
  at 1 also admits the predecessor `i - 1` as an index.
* `v.contains(x)` for a u64 variable or literal means that some position
  in the whole vector contains x. Duplicates do not affect this answer.

The predicate translator constructs one scoped formula and only accepts
reads that are safe over the entire range. It does not evaluate closures
symbolically with an unconstrained global index. Dynamic bounds, arbitrary
arithmetic, other vectors and function calls in a predicate are outside
this rule. Unsupported quantified premises and inconclusive solver answers
must not earn a proof from this rule. The ordinary interpreter and compiler
still execute the pipelines with their usual time and resource costs.
