# Verifying stable argsort

[argsort.ax](argsort.ax) returns original positions in stable key order.
It builds an identity permutation and inserts each index into the sorted
prefix. The input is read-only. For example, keys [9, 0, 9, MAX, 0] give
[1, 4, 0, 2, 3]. The two zeros retain their original order.

## Reproduce the proof

Run at the repository root with Z3 available. The sample provides the
postconditions and three termination measures. Inference supplies the loop
invariants. Use a fresh copy to inspect the edits.

```sh
cargo build --locked --bin axiom
work=$(mktemp -d)
cp examples/stable_indices/argsort.ax "$work/sort.ax"
target/debug/axiom infer-specs "$work/sort.ax" --write --json
target/debug/axiom check "$work/sort.ax" --json --no-cache
cargo test --locked --test optimization -- stable_indices::
```

## What the contracts mean

* The output has the input length and contains only valid positions.
* The count of an arbitrary observer index `key` is one inside the input
  range and zero outside. The computation never uses the observer. Thus
  the same output contains every original position exactly once.
* Adjacent output indices are ordered by input value, breaking ties by
  ascending original position. The non-strict index comparison suffices
  because the permutation property excludes repeated indices.

The first loop establishes these counts for each initialized prefix.
The second maintains a sorted prefix. During the backward scan only the
edge ending at the moving cursor can be out of order. The elements across
the gap remain ordered. Both sorting loops preserve the complete permutation.
For descending order reverse only the two comparisons between values
(`< v[` becomes `> v[`), keeping the index tie break unchanged.

The inference rule targets this three-loop structure with explicit measures.
It publishes a group only after type checking and verification of the
actual program. The proof applies to the annotated Axiom function under
Tier 1 semantics. The interpreter comparisons with Rust are finite checks
of executable behavior.

## Indirect reads

A bounded `Range.new(0, ids.len()).all(...)` can read `v[ids[k]]`.
Starting at 1 also permits `v[ids[k - 1]]`. A preceding bound such as
`Range.new(0, ids.len()).all(|k| ids[k] < v.len())` establishes safety
for every position. Each gather has a separate safety check, including
in a premise. Guards inside the predicate and an earlier false result
can prevent a read. Indirect `any` remains outside this rule.
See the [independent benchmark](../../bench/verification/gather.md).
