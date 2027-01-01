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

* Write a range as `(a..b)` or `Range.new(a, b)`. Both ends can be any u64
  expression, such as `(0..i)` in a loop invariant. The upper end is
  excluded.
* Apply `.all(|i| predicate)` or `.any(|i| predicate)`. On an empty range
  all is true and any is false.
* Compare the index, unsigned literals, captured u64 variables and elements
  of u64 vectors. A predicate can read several vectors at any index
  expression, as in `a[i] == b[n - 1 - i]`, and can use `+ - * / %`.
  Combine comparisons with `!`, `&&` and `||`.
* `v.contains(x)` for a u64 variable or literal means that some position
  in the whole vector contains x. Duplicates do not affect this answer.

The verifier must show that the predicate cannot fault at any index that it
reaches. An `any` stops at the first index that answers true, so later
indices need no such proof. Write `i < v.len() &&` before an access that the
range alone does not make safe. Function calls in a predicate are outside
this rule. Unsupported quantified premises and inconclusive solver answers
must not earn a proof from this rule. The ordinary interpreter and compiler
still execute the pipelines with their usual time and resource costs.

## Infer order across nested loops

[Insertion sort](ordered_sort.ax) specifies the result length and the order
of every adjacent pair. Try inference on a temporary copy, then check the
written program independently.

```sh
work=$(mktemp -d)
cp examples/quantifiers/ordered_sort.ax "$work/sort.ax"
target/debug/axiom infer-specs "$work/sort.ax" --json --write
target/debug/axiom check "$work/sort.ax" --no-cache --json
```

The outer loop maintains a sorted prefix. Inside the backward scan, the
only possible out-of-order pair ends at the moving index. The elements on
either side of that index are already ordered relative to each other.
The verifier checks these facts together with bounds and loop progress.

These postconditions allow an implementation that changes the element
counts. For a separate argument about multiplicities on the supported
insertion template, see [insertion_check](../insertion_check/).

## Prove that sorting preserves duplicates

[Permutation sort](permutation_sort.ax) adds an observer parameter `key`.
The algorithm never reads it. The postcondition compares the count of that
key in the result with its count on entry. Since the proof covers every
u64 key and the algorithm is independent of it, every element keeps its
multiplicity. This says nothing about stability among records with equal keys.

```sh
work=$(mktemp -d)
cp examples/quantifiers/permutation_sort.ax "$work/sort.ax"
target/debug/axiom infer-specs "$work/sort.ax" --write --json
target/debug/axiom check "$work/sort.ax" --no-cache --json
python3 -B bench/verification/occurrences.py target/debug/axiom
```

For a word vector, `v.filter(|x| x == key).count()` accepts a u64
variable or literal on either side of equality with the bound element.
The verifier tracks how each write removes one contribution and adds
another inside the observed length. An unknown starting count is bounded
by zero and the vector length. A possible failure that depends on this
abstract count goes to simulation. An abstract count alone cannot supply
a concrete counterexample. Count assumptions in preconditions can also
require fallback. The generated loop facts must pass ordinary verification
and progress checks before inference writes them.
