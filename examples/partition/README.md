# Binary search with a checkable explanation

Run from the repository root. Use a temporary copy so the example stays
unannotated for the next inference run.

```sh
cargo build --locked --bin axiom
work=$(mktemp -d)
cp examples/partition/*.ax "$work/"
target/debug/axiom infer-specs "$work/search.ax" --write
target/debug/axiom check "$work/range.ax" --no-cache --json
target/debug/axiom run "$work/demo.ax"
target/debug/axiom run "$work/demo.ax" --jit
```

The demo returns 42 on both engines with a supported JIT. It checks
the range [1, 3) for key 3 in [1, 3, 3, 7], the empty range [3, 3)
for key 4, and the inversion at positions 0 and 1 in [9, 1, 7].

## What follows from the contracts

The four searches prove a boundary in [0, length] and comparisons
at its immediate neighbors. Each iteration shrinks the interval.
The ascending lower search puts values below the key on the left
at the cut. The upper search includes equality on that side.
The descending searches reverse the comparisons.

On arbitrary data, neighbors alone tell us little about distant
elements. For example, searching [9, 1, 7] for 5 yields two cuts
at 2, yet 9 is on the wrong side. In range.ax, equal_range computes
both ascending cuts before reading the observer k. It returns either

* a pair left < right with v[left] > v[right], or
* ordered cuts lo <= hi with the observed element strictly below
  the key before lo, equal inside [lo, hi), and strictly above from hi
  onwards. An out-of-range k only checks the cuts in this branch.

For nondecreasing inputs the first outcome is impossible. Since k
is unrestricted and neither search depends on k, the same cuts
classify every position. Thus hi - lo counts all matches and
lo == hi proves absence. On unsorted data a single successful
observation gives no global guarantee. The witness indices need
not be adjacent. Neither search scans the input to check sortedness.

The argument uses ordinary contracts and a free input. The final
step generalizing across k relies on its independence from the cuts.
Run the check on the linked modules after inference so the contracts
assumed at the call sites are themselves proved. The descending
searches have local contracts and execution tests only.

```sh
cargo test --locked --test verification -- partition_inference:: partition_execution:: range_certificate::
python3 -B bench/verification/partition.py target/debug/axiom --require-all
```
