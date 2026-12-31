# Checking a fixed sorting network

Run these commands from the repository root.

```sh
cargo build --locked --example sort_check --bin axiom
target/debug/axiom check examples/compare_exchange/pair.ax --no-cache --json
target/debug/axiom check examples/compare_exchange/four.ax --no-cache --json
target/debug/examples/sort_check examples/sort_check/four.ax > report.json
target/debug/examples/sort_check examples/sort_check/four.ax --replay report.json
cargo test --locked --example sort_check
```

The two Axiom examples in [compare_exchange](../compare_exchange) use
ordinary SMT contracts. The first orders two positions, preserves their
values as a pair and leaves an arbitrary other index unchanged. The second
checks every adjacent comparison after five exchanges and equates the
number of occurrences of an unrestricted key before and after sorting.
The key is absent from the computation, so the same output works for
every key. This rules out an ordered result that lost a duplicate.

## A specialized checker for larger networks

The stand-alone Rust example accepts only the exact [four.ax](four.ax)
template with literal widths 1 through 16 and zero through 256
compare-exchanges on distinct, increasing, in-bounds indices. Change the
width and repeat the entire conditional with the appropriate indices.
Comments and spacing may vary. The recognizer checks the reconstructed
program, token kinds and Axiom types. Changing the assignment order or
adding code takes the source outside this fragment.

Every accepted operation either swaps two words or leaves them alone.
Composition therefore preserves multiplicities on every input. To check
order, each bit lane represents one binary input. A comparator computes
AND for the low output and OR for the high output. The checker looks for
adjacent 1, 0 in every lane.

This suffices for unsigned 64-bit inputs by the
[zero-one principle](https://courses.grainger.illinois.edu/cs573/fa2013/lec/lec/22_sortnet.pdf#page=3).
If a result had adjacent values x > y, mapping each word to 1 exactly
when it exceeds y would expose a binary inversion. This mapping commutes
with min and max, so the thresholded input would fail the binary check.

| Exit | JSON status | Meaning |
| --- | --- | --- |
| 0 | proven | All binary inputs passed. The result covers every u64 vector of the specified length. |
| 2 | counterexample | The Axiom interpreter reproduced the reported binary input and inverted output. |
| 3 | unsupported | Source outside the fragment, invalid replay, or a tool error. No verdict. |

Replay reruns the check and compares the full JSON value including the
source digest. It preserves the original verdict exit code. This trusts
the recognizer and checker. It does not verify generated machine code,
stability of equal records, variable-length loops, or arbitrary Axiom
programs. Ordinary `axiom check` on the template checks its declared
obligations, which omit sorting and multiplicity. Use the specialized
checker for those properties or write explicit postconditions.
