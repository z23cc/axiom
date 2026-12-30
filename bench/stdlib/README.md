# Evidence for the standard library

Run from the repository root with Rust, Z3, Node and a native LLVM toolchain.

```sh
python3 -B -m unittest discover -s bench/stdlib
python3 -B bench/stdlib/evidence.py > stdlib-evidence.json
```

The report is generated from the current checkout. It includes the actual
test names and solver results. A failed suite stops the command. Each suite
uses the same boundary cases and expected outputs for the interpreter,
LLVM and Node WebAssembly. The native JIT is also exercised on macOS ARM64
and Linux x86-64. This checks the tested values, including error paths.
It makes no claim about untested inputs or other hosts.

| Level | Evidence required |
| --- | --- |
| L1 | Boundary tests with explicit expected values |
| L2 | Those cases agree on multiple engines |
| L3 | Z3 proved every obligation of the stated contract and checked at least one |
| L4 | Non-vacuous contract, complete bounded mutation run, at least one changed result rejected by the postcondition |
| L5 | Independently rechecked evidence for the specified obligations |

Tests give the [collection](../../docs/std-collections.md),
[codec](../../docs/std-codec.md) and [byte](../../docs/std-byte-utils.md)
suites L2. Method bodies that do not appear in the solver report have no
proof grade. The [math](../../docs/std-math.md) report lists each function,
including private helpers. Its grade describes the stated properties.
In particular, proving divisibility does not prove greatestness.

A vacuous contract, a surviving or inconclusive mutation, a truncated
run, or no applicable mutations prevents L4. The command requires a
complete proof for each math function and L4 for both extrema. It never
assigns L5 from Z3 status or test results.

## Independent checks of the extrema

With cvc5 and Carcara on PATH, choose a new directory and run

```sh
python3 -B bench/stdlib/evidence.py --alethe math-evidence > math.json
```

This also exports and replays `min` and `max`. Each reaches L5 only after
the L4 checks pass, the manifest matches the local source and the checker
confirms the same function, property, obligation count and manifest digest.
Missing tools or a discrepancy stop the command. Keep the returned digests
with your release metadata. See [the replay instructions and trusted rules](../../docs/certificates.md#checking-arithmetic-rewrites).
