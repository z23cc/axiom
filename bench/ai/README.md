# Axiom AI Bench

Replay **trusted, reviewed** offline attempts for 18 tasks.
The included bodies are handwritten fixtures. There are no model results,
API calls, generation, automatic repairs or language rankings here.

## Run from the repository root

Use Python 3.9+, a local Z3 on PATH, and an Axiom build with a working host JIT.
With dependencies cached, the following works offline.

```sh
cargo build --offline --locked -j 2 --bin axiom
python3 -B bench/ai/driver.py bench/ai/fixtures.json --axiom target/debug/axiom
python3 -B -m unittest discover -s bench/ai
```

Passing `--axiom` executes candidate code locally. Review the binary, task source and all
attempts first. Temporary working directories and a ten-second timeout per CLI
invocation provide **no sandbox**. Never feed raw model output to this runner.
Use import mode for evidence from another evaluation environment.

## Expected fixture results

| Category | Tasks | First try solved | Solved after up to one repair |
| --- | ---: | ---: | ---: |
| arithmetic | 5 | 2 | 5 |
| bitwise | 4 | 4 | 4 |
| state_machine | 5 | 5 | 5 |
| containers | 4 | 3 | 4 |

Fourteen bodies pass immediately. For `reserve`, `saturating_add` and
`ring_buffer_next_index`, the first bodies fail both proof and functional
checks. The engines agree on the wrong answers. The first `cap` body calls
`Console.print`, triggering `UNDECLARED_EFFECT` and leaving proof and
runtime observations unknown. Each second attempt passes.

## Task format

Each entry in `tasks.json` has a prompt, an `ensures` expression and a nonempty
list of cases. The optional `category` defaults to `arithmetic`. The table
above lists all allowed values. The driver generates a pure module named
`sample`, optional module-level `setup` declarations, then the `signature`
(default `fn solve(x: u64, y: u64) -> u64`). Supply the contents of the
optional `requires { ... }` and mandatory `ensures |r| { ... }` clauses
without their wrappers.

With the default signature, cases can be `[x, y, expected]` triples.
Custom signatures require objects with a `call` expression and a u64
`expected` value. The expression becomes the body of `fn main() -> u64`
on both engines. For example, a case can inspect a returned variant.

```json
{"call": "match solve(3, 4) { Some(v) => v, None => 99 }", "expected": 99}
```

Choose cases satisfying the preconditions and distinguish error values
from valid results on those inputs. The runtime harness omits both clauses.

## Record a run

Copy fixtures.json. Keep one ordered list of attempts per ID in tasks.json.
Supply only the inside of `solve` in `body`, without outer braces. Review
that bodies respect this boundary. All supplied attempts are evaluated.

Set a single `model` revision and `context` (exact shared prompt, settings,
repair feedback policy or immutable reference) for the run. Use null for
unknown metadata. Set `language` to `axiom`. The positive `max_attempts` budget
includes the initial answer and applies separately to each task. Generation
settings are declarations, only the attempt limit is enforced. Optionally
record nonnegative integer `tokens` per attempt, counting input plus output
for that round. Preserve the manifest, CLI and Z3 versions, host details
and JSON stdout together. SHA-256 fingerprints identify task bytes, manifest
and replay binary. Timing and temporary paths are excluded.

## Interpret a report

* Compile means Tier 0 acceptance with no typed holes, not native codegen.
  Syntax errors fail compilation. Purity counts the UNDECLARED_EFFECT,
  CALLBACK_EFFECT, CONTRACT_EFFECT and PURE_EFFECT_VIOLATION diagnostics in the
  checked module.
* Proof uses `check --json` for solve. PROVEN requires a positive obligation
  count with all checked obligations proved. PROOF_FAILED is false. Coverage
  divides proved by checked obligations, which may exclude unvisited paths.
  It measures neither source coverage nor contract completeness.
* After compilation, `run` and `run --jit` execute the same body without
  the contract because the CLI gates execution on proof success. Each output
  pair is [interpreter, host JIT] in case order. Functional success requires
  both engines to match every expected answer. Agreement compares the two
  engines only. The 81 public cases are finite checks.
* Missing, blocked, timed out or unreadable observations stay unknown
  (absent or null). A known mismatch still fails a comparison. First-attempt
  rates divide passes by known observations and include unknown counts.
  Compare denominators before interpreting rates.
* Each entry in `by_category` includes `total`, `solved` and the same
  `pass_at_1` breakdown as the full report.
* Task metrics use the first attempt for pass@1, coverage, agreement and
  purity. Solved means at least one attempt has all four flags true and zero
  purity violations. False means no confirmed solution. Repair rounds count
  attempts after the first through that solution or exhaustion. Tokens sum
  through the solution, or stay null if unsolved or any included cost is missing.

## Compare recorded observations

Run `python3 -B bench/ai/driver.py observations.json` without a binary.
Use the same manifest structure and task IDs with the appropriate language.
Replace each body object with a measured attempt containing optional boolean
`compile`, `proof`, `functional`, `engine_agreement`, numeric `proof_coverage`
in [0,1], integer `purity_violations` and `tokens`. Omit unavailable fields
or use null. Import performs no compilation, execution or evidence validation
beyond the metric types and attempt budget. Only Axiom has a live adapter.

Match task revision, model, context policy, budget, oracle and measurement
definitions. Compare only shared observations. Single-engine runs cannot
claim agreement. Missing proof or purity support precludes comparing strict
solution costs. Compiler stages, proof obligations and tokenizers may differ
across tools. This tiny suite cannot estimate general model performance.
