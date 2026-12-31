# Binary search on a stable index

For a vector of keys and an index vector, `equal_range` returns a half-open
span in **index order**. All positions before it have smaller keys, all
positions inside it have equal keys, and all positions after it have larger
keys. A miss gives an empty span at the insertion point. Only bounded indices
and ascending projected keys are required. Repeated indices are legal.

`infer-specs` proposes the two discarded regions at each pivot. The full
function and loop progress must verify before those facts can be written.
An adjacent order premise over the complete vector supplies the corresponding
pairwise fact for the same projection. This is a trusted SMT translation rule
for the four strict and non-strict inequalities. The independent induction
in `transitive.ax` checks the mathematical argument. It was also checked
before the rule was introduced. Conditional comparisons do not qualify.

## Run from the repository root

Use a fresh directory so inference leaves the original programs unchanged.

```sh
cargo build --locked --bin axiom
a=target/debug/axiom
d=$(mktemp -d)
cp examples/stable_indices/argsort.ax examples/index_lookup/search.ax "$d/"
cp examples/index_lookup/demo.ax.in "$d/main.ax"
"$a" infer-specs "$d/argsort.ax" --write --json
"$a" infer-specs "$d/search.ax" --write --json
"$a" check "$d/main.ax" --json --no-cache
"$a" run "$d/main.ax"
"$a" run "$d/main.ax" --jit
```

Both executions should return 42. The example rebuilds the index per call.
For repeated lookups, build it once and pass it to `equal_range`.

The stable index supplies bounds and order. Its permutation contract counts
one arbitrary original position per invocation. The demo wrapper proves
that the span length fits the original vector. It has no separate equality
contract against a linear count. The executable main has no contract.
The interpreter test compares actual returned positions against an
independent scan of the original input, including duplicate keys and misses.
