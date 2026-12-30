# Axiom AI Bench

Replay **trusted, reviewed** offline attempts for three small unsigned-integer tasks.
The included bodies are handwritten smoke fixtures. There are no model results,
API calls, generation, automatic repairs or language rankings here.

## Run from the repository root

Use Python 3.9+, a local Z3 on PATH, and an Axiom build with a working host JIT.
With dependencies cached, the following works offline.

```sh
cargo build --offline --locked -j 2 --bin axiom
python3 -B bench/ai/driver.py bench/ai/fixtures.json --axiom target/debug/axiom
python3 -B -m unittest discover -s bench/ai
```

Passing `--axiom` executes candidate code locally. Review every body and the
binary first. Temporary working directories and a ten-second timeout per CLI
invocation provide **no sandbox**. Never feed raw model output to this runner.
Use import mode for evidence from another evaluation environment.

Expected fixture behavior

* `distance` passes on its first attempt.
* `reserve` first returns unchanged stock. The engines agree but the answer
  and proof fail. Its second body solves it in one repair.
* `cap` reads the clock. Tier 0 rejects the effect and proof and runtime
  observations remain unknown.

## Record a run

Copy fixtures.json. Keep one ordered list of attempts per ID in tasks.json.
The task text, postcondition and hand-calculated triples [x, y, expected]
are fixed independently of each body. Supply only the inside of
`fn solve(x: u64, y: u64) -> u64` in `body`, without outer braces. The driver
adds the pure module, signature, postcondition and runtime entry point.
Review that bodies respect this boundary. All supplied attempts are evaluated.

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
  Syntax errors fail compilation. Purity counts PURE_EFFECT_VIOLATION
  diagnostics in the checked module.
* Proof uses `check --json` for solve. PROVEN requires a positive obligation
  count with all checked obligations proved. PROOF_FAILED is false. Coverage
  divides proved by checked obligations, which may exclude unvisited paths.
  It measures neither source coverage nor contract completeness.
* After compilation, `run` and `run --jit` execute the same body without
  the contract because the CLI gates execution on proof success. Each output
  pair is [interpreter, host JIT] in case order. Functional success requires
  both engines to match every expected answer. Agreement compares the two
  engines only. These five public cases per task are finite smoke checks.
* Missing, blocked, timed out or unreadable observations stay unknown
  (absent or null). A known mismatch still fails a comparison. First-attempt
  rates divide passes by known observations and include unknown counts.
  Compare denominators before interpreting rates.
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
