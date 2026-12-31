# Sorting network CLI benchmark

Run from the repository root with Python 3. The first command only needs
Python. The other commands use existing executables.

```sh
python3 -B bench/verification/networks.py --emit /tmp/axiom-networks
python3 -B bench/verification/networks.py target/debug/examples/sort_check
python3 -B bench/verification/networks.py target/debug/examples/sort_check \
  --axiom target/debug/axiom --emit /tmp/axiom-networks > networks.json
```

`--emit` writes 12 standalone Axiom sources. Existing identical files are
reusable. A different file at the same path stops the export. Omitting the
checker runs the independent Python oracle and leaves `binary_sha256` null.
The JSON has one row per source, with expected verdict, source SHA-256,
width, number of comparator sites and an independent witness for each
mutation. With a checker, it also records the actual exit and JSON report.
Any validation failure produces a nonzero benchmark exit.

## Inputs and independent oracle

Each file contains a pure `network` module and a single
`fn sort(take v: Vec<u64>) -> Vec<u64>` requiring `v.len() == n`. The function returns
the owned vector. For each pair i < j the generator emits this exchange,
shown for (0, 1).

```axiom
    if v.get(0) > v.get(1) {
        let t = v.get(0);
        v.set(0, v.get(1));
        v.set(1, t);
    }
```

Python recursively sorts both halves, merges even and odd subsequences
separately and compares the remaining adjacent pairs. It independently
runs the generated pairs on every binary vector and compares the entire
output with Python's `sorted`. Each legal exchange preserves the multiset.
Thresholding commutes with min and max, so an inversion on arbitrary u64
values would give an inversion on binary inputs at a separating threshold.

| Width | Exchanges | Binary inputs | Deleted index (zero-based) | Deleted pair |
| ---: | ---: | ---: | ---: | --- |
| 2 | 1 | 4 | 0 | (0, 1) |
| 4 | 5 | 16 | 2 | (0, 2) |
| 8 | 19 | 256 | 9 | (5, 6) |
| 16 | 63 | 65,536 | 31 | (10, 12) |

For each width the benchmark generates three variants.

- `batcher_N` must yield `proven` and exit 0.
- `deleted_N` omits the middle exchange and must yield `counterexample`
  and exit 2. Python finds its own failing input to establish that this
  exchange was necessary. The checker may report any witness. Its input
  and output must have exactly N unsigned 64-bit integers. Python replays
  the input and requires exact agreement with the output and a genuine
  sorting failure. At width 2 the reduced network has zero exchanges.
- `bad_swap_N` saves the right element in the first exchange. On input
  `[1, 0, ...]` it loses the one and returns all zeros. This violates the
  fixed exchange syntax and must yield `unsupported` and exit 3. The
  Python witness demonstrates data loss even though the output is ordered.

The checker must report matching width and comparator count on supported
inputs. The benchmark also cross-checks source digests, permutation flags
and positive binary input counts on supported inputs. `--axiom` runs a temporary
interpreter entry point that checks length and every output element. It
uses descending distinct values for positive networks, the checker's
validated witness for deletions when available, and the Python witness
otherwise. The emitted files and checker inputs never include this wrapper.

## Observed run

On Darwin arm64 with Python 3.14.7, checker SHA-256
`c8e4fac31c35d2ce68cd23d9a7858fe0da5df97f809056963e63f33e010f78c1`
returned four proofs, four replayable counterexamples and four unsupported
exchanges. All 12 interpreter replays passed. At widths 8 and 16 the two
oracles found different valid deletion witnesses.

Axiom 3.2.0 accepted all 12 files with `captures --json`. For width 4,
`check --no-cache --json` proved 186/186 obligations for the intact network,
90/90 after deletion and 186/186 with the faulty exchange. The only explicit
contract is the input length, so ordinary verification alone does not
establish sorting. The benchmark covers the four listed widths and one
deletion per width. It does not claim network minimality.
