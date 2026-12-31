# Tier 1 proofs for bounded Vec predicates

Run from the repository root with Python 3 and Z3 on PATH. Set
`BASELINE` to a frozen Axiom executable.

```sh
python3 -B bench/verification/quantifiers.py "$BASELINE" > quantifiers-before.json
python3 -B bench/verification/quantifiers.py target/debug/axiom --require-all > quantifiers-after.json
```

The benchmark uses only Python's standard library and the ordinary
`axiom check --no-cache --json` command. It generates one pure function
per file, calls a fresh process per case, and checks that the file remains
unchanged. No specialized proof checker, inference or simulation is run.
Compare rows by `case` and verify identical `source` strings across runs.
The report includes the executable SHA-256 and Tier 1 records with
obligation counts, fallback notes or counterexamples.

## Properties

Thirteen positive cases exercise the function body, preconditions and
postconditions. For example, the membership case uses

```axiom
pure module quantifiers
fn query(v: Vec<u64>, x: u64) -> bool
    ensures |r| { r == Range.new(0, v.len()).any(|i| v[i] == x) }
{
    v.contains(x)
}
```

The reverse direction uses `Vec<u64>`, `get` and a different binder.
Absence is equivalent to all elements differing from x. An arbitrary
in-bounds k with `v.get(k) == x` witnesses both existential membership
and `contains`. No fixed length or witness position is assumed.

The adjacency case instantiates an orderedness assumption at k.

```axiom
pure module quantifiers
fn query(v: Vec<u64>, k: u64) -> bool
    requires { k > 0, k < v.len(), Range.new(1, v.len()).all(|i| v[i - 1] <= v[i]) }
    ensures |r| { r == true }
{
    v.get(k - 1) <= v.get(k)
}
```

Other positives check strictly descending pairs, equivalence with absence
of adjacent inversions, simultaneous lower and upper bounds and a Boolean
identity using negation, conjunction, disjunction and literals. Empty
vectors have no matches. Empty and singleton vectors have no adjacent
inversion. Together the cases cover all six integer comparisons.

Five false claims exercise supported syntax. Each has a direct witness.

| Case | Witness |
| --- | --- |
| negated_contains | On [] with x = 0, absence is true and existence is false. |
| all_is_contains | On [1, 2] with x = 1, only one element matches. |
| always_sorted | [2, 1] has an inversion. |
| excluded_head | On [7] with x = 7, the range starting at one omits the sole match. |
| strict_pair | [3, 3] is nondecreasing but fails strict increase at k = 1. |

Eleven unsupported cases require `FALLBACK_SIM`. They cover start two,
a nonliteral start, a parameter end, indexing another vector, the
predecessor from zero, the next index, an unrelated captured index,
arithmetic on an element, a Boolean capture, Boolean elements and an
unsupported universal precondition. These cases are checked statically.
They must never contribute a proof or a refutation.

## Scoring and frozen baseline

A proof requires clean diagnostics, no holes, the expected symbol,
`SMT_T1`, `PROVEN`, a positive fully discharged obligation count and
exit 0. A refutation requires exit 2, `PROOF_FAILED`, an undischarged
obligation and a postcondition violation. A fallback requires exit 2 and
matching `FALLBACK_SIM` verdicts. Two plain controls compare `v[k]` with
`v.get(k)` at a valid index. Equality must prove and inequality must fail.

The default mode permits unsupported verification of a target only as
`unresolved_valid` or `unresolved_invalid`. The strict mode also fails on
these outcomes. Both modes fail on a wrong verdict, a changed control,
a missing required fallback, or a measurement error.

The frozen debug binary had SHA-256
`9ebe8d8a26d2f9f0c3c0bd8c6bbd7a53af3a4e14467cd8d4e0fc5999f6efc532`
on Darwin arm64, Python 3.14.7 and Z3 5.3.3. Both plain controls gave
the expected verdicts. All 13 valid targets and all five false claims
fell back, yielding zero proofs and zero refutations on the new targets.
All 11 unsupported forms retained their required fallback. The 31 rows
were identical across default and strict runs, which exited 0 and 1.

The subsequent debug executable with SHA-256
`51510ae835218ea6b4bf64e0fb872d3da15a854ddcc17ae5708c6fb960b96900`
proved all 13 valid targets and refuted all five false claims. Both
controls retained their verdicts and all 11 unsupported forms fell back.
Both runs exited 0 with identical JSON. These results cover the generated
formulas only. They do not establish support for arbitrary closures.
