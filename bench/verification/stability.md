# Insertion sort stability benchmark

Run from the repository root with Python 3. Set `BASELINE` to a frozen
copy of the old checker. The historical run below exits 1.

```sh
python3 -B bench/verification/stability.py "$BASELINE" > stability-before.json
python3 -B bench/verification/stability.py target/debug/examples/insertion_check > stability-after.json
```

The benchmark imports [insertion.py](insertion.py) to reuse all 35 cases
and the original exit, order, source digest and proof checks. The
[template](../../examples/insertion_check/sort.ax) uses
`fn sort(take v: Vec<u64>) -> Vec<u64>`. The script passes the generated
source unchanged to the executable. Compare rows by `case` and
`source_sha256`. Any failed check makes the benchmark exit 1.

## Two separate properties

All 18 accepted variants must still prove sorting in the expected direction
with exit 0. The benchmark reads the comparison from the source and checks
the additional `stability` object separately.

| Comparison | Cases | Required stability result |
| --- | ---: | --- |
| `>` or `<` | 9 | `proven`, positive integer obligations, null witness |
| `>=` or `<=` | 9 | `counterexample`, zero obligations, replayable witness |

The 17 rejected mutations must report `unsupported` and exit 3 with no
stability conclusion. A missing or null stability field is allowed for
those cases only.

## Independent replay

The Python model tags each element with its original position. Every
adjacent swap uses the source comparison on the keys and moves the two
tags. For the required witness, keys `[0, 0]` begin with tags `[0, 1]`.
The non-strict comparison swaps equal keys, so the tags become `[1, 0]`
while the keys remain sorted. The benchmark checks the exact integer
arrays and recomputes the reported tag sequence. A strict comparison
leaves these tags in their original order.

As a separate sanity check, the benchmark enumerates lengths zero through
five over keys 0, 1 and 2. For each comparison it checks the sorted keys
and compares the tags with Python's stable ordering in the same direction.
Each strict comparison preserved order on all 364 inputs. Each non-strict
comparison changed the order on all 348 inputs containing duplicates.
These finite checks validate the replay model. A proof for unbounded
lengths must come from the checker.

## Frozen run

The original checker built with current vector syntax had SHA-256
`21e6b721b8ba873fe1a7ec81a0ed3c5c8e04461ec7da23472f544a179f7f7563`.
It proved sorting for 18 inputs and rejected 17. None of the 18 sorting
reports included stability, so the stability benchmark counted 18 errors.
