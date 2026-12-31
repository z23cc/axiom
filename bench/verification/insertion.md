# Insertion sort CLI benchmark

Run from the repository root with Python 3 and existing executables.

```sh
python3 -B bench/verification/insertion.py target/debug/examples/insertion_check
python3 -B bench/verification/insertion.py target/debug/examples/insertion_check \
  --axiom target/debug/axiom > insertion.json
python3 -B bench/verification/insertion.py --axiom target/debug/axiom
```

The first command checks the proof CLI. The second also runs interpreter
samples. The third only exercises positive samples, with a null checker
digest and no proof verdicts. JSON records executable hashes, input hashes,
expected directions, checker reports and exits, errors, sample counts. A failed check or sample exits 1.

## Proof cases

The unmodified [sort.ax](../../examples/insertion_check/sort.ax) is
`gt_none`. The generator changes just the element comparison and optional
loop measures to cover all 16 combinations.

| Comparison of left and right elements | Order |
| --- | --- |
| `>` or `>=` | ascending |
| `<` or `<=` | descending |

Each comparison appears without measures, with only inner
`decreases { j }`, with only outer `decreases { v.len() - i }`, and with
both. Two extra cases rename i, j and t consistently, including uses in
both measures for the descending variant. The 18 positives must return
exit 0 with `status=proven`, the expected `order`, SHA-256 of the exact
input bytes in `source_sha256` and a positive integer `obligations`.

All 17 mutations must return exit 3 and `status=unsupported`. They cover
an extra precondition, changed start, outer bound, cursor initialization,
two inner guards, unsupported comparison, different neighbor, incorrect
saved element or destination, two progress changes, two incorrect
measures, an extra invariant, an extra write and a shadowed index.
Rejection measures the checker's supported syntax. Some variants, such as
starting at index one, can still sort correctly. No mutant is executed by
the interpreter.

## Interpreter samples

With `--axiom`, the benchmark runs native inference and checks that removing
exactly two invariant clauses recovers the original tokens split on whitespace.
In combined mode the annotated text must also match the proof report.
The temporary `main` runs with those bounds in place, including when both
loops have explicit measures. No failed sample is skipped. Each entry point calls `sort(take a)` on eight vectors,
including empty, singleton, increasing, decreasing, repeated, mixed and
u64 boundary values. Python's `sorted` supplies the expected length and
every expected element. An incorrect result returns the one-based sample
index. Successful execution must exit 0 and print a final result of zero.
These checks exercise duplicate values but cannot establish stability for
indistinguishable equal integers.
