# AxiomBench

Replay **trusted, reviewed** offline attempts for 18 tasks or
[compare measured model trials](#compare-model-trials) without executing code.
The included bodies are handwritten fixtures. No model measurements ship
with this suite. Both tools run offline and make no model calls.

See [Advanced](advanced/README.md) for seven separate tasks with held-out cases and independent oracles. The two suites use different capture formats.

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

## Import a single set of observations

Run `python3 -B bench/ai/driver.py observations.json` without a binary.
Use the same manifest structure and task IDs with the appropriate language.
Replace each body object with a measured attempt containing optional boolean
`compile`, `proof`, `functional`, `engine_agreement`, numeric `proof_coverage`
in [0,1], integer `purity_violations` and `tokens`. Imported attempts can also
carry boolean `hidden_tests` and nonnegative integer `elapsed_ms` for comparison.
Omit unavailable fields or use null. Import checks types, task IDs, attempt
budget and the task digest if supplied. Only Axiom has a live adapter.

Match task revision, model, context policy, budget, oracle and measurement
definitions. Compare only shared observations. Single-engine runs cannot
claim agreement. Missing proof or purity support precludes comparing strict
solution costs. Compiler stages, proof obligations and tokenizers may differ
across tools. This tiny suite cannot estimate general model performance.

## Compare model trials

Record one UTF-8 JSON manifest per language, condition and trial. Use the
original observations as input to both tools. The derived driver report has
a different format. From the repository root, generate a blank template
with all task IDs and the digest of the task bytes used for collection.

```sh
python3 -B - <<'PY' > trial.json
import hashlib, json, pathlib
spec = pathlib.Path("bench/ai/tasks.json").read_bytes()
print(json.dumps(dict(
    model="REPLACE with exact revision", context="REPLACE with immutable protocol ID",
    language="axiom", condition="contracts", trial="seed-1",
    tasks_sha256=hashlib.sha256(spec).hexdigest(),
    hidden_suite_sha256="REPLACE with SHA-256 of private oracle manifest",
    max_attempts=2, max_tokens=4096,
    tasks={name: [{}] for name in json.loads(spec)}), indent=2))
PY
```

Set the limits **per task**, including the initial request. Use the same
model revision, protocol, limits and hidden suite across conditions. Archive
the prompt templates, decoding settings, trial seeds, tool versions, hardware,
timing boundaries, stopping policy and allowed feedback for each condition
under the protocol ID. For example, pair `axiom/contracts` with
`axiom/contracts-with-counterexamples` and `rust/compiler` on the same seeds.
Use a separate comparison for each model or protocol.

Replace each placeholder list with ordered measurements from your external
evaluator. This **synthetic** example illustrates a public pass and a proof
that miss a hidden failure. The last attempt passes hidden tests without
proof evidence.

```json
[
  {"compile": true, "functional": true, "proof": true, "hidden_tests": false, "tokens": 800, "elapsed_ms": 4200},
  {"compile": true, "functional": true, "proof": null, "hidden_tests": true, "tokens": 450, "elapsed_ms": 1900}
]
```

* Freeze an independent, private oracle and cases before collection. Score
  each submitted attempt against them after generation. Keep cases and
  verdicts out of prompts, repairs and stopping decisions. Set `hidden_tests`
  true only if all held-out cases pass, false for a measured failure, and
  null if unobserved. Never infer it from public cases or proofs. Keep
  unsupported proof and engine metrics null.
* Count input plus output tokens for each round. Record elapsed wall time
  in milliseconds for that round including generation and feedback evaluation,
  excluding post-hoc hidden scoring. Record increments, not cumulative values.
  Preserve the original logs and private suite separately. Import verifies
  neither their authenticity nor the independence of the tests.

```sh
python3 -B bench/ai/compare.py contracts-*.json rust-*.json > comparison.json
```

The comparator only accepts the template fields and the observation fields
listed above. It rejects candidate bodies, duplicate keys, repeated trials
within a group, mismatched controls, unequal sets of trial IDs, and known
token spend above budget. Missing token measurements prevent full budget
verification. Each group pools all task/trial pairs equally and records
input file SHA-256 digests. Argument order and filenames do not affect output.

* `first` and `final` score the first and **last submitted** answers separately.
  Each rate includes passed, known and unknown counts. A zero denominator
  gives null. Compare rates only with comparable observation coverage.
  `proof_given_hidden_failure` measures the fraction of hidden failures with
  known proof outcomes that passed proof. A disagreement can indicate a weak
  specification, an oracle issue or a verifier issue.
* Repair rounds count all submissions after the first, averaged over all
  task/trial pairs including failures. Costs include every attempt, even
  after a pass. `per_correct` divides group spend by confirmed final hidden
  passes. Zero confirmed passes give null. Missing measurements make that
  cost's total and ratio null. The single-run driver's strict `solved` flag
  and its early-stop costs are separate from these comparisons.

## Suggest a stronger scalar contract from independent examples

Use `strengthen.py` when [contract strength](../../docs/verification-and-execution.md#inspect-contract-strength)
reports a surviving mutation. Supply a reviewed, self-contained function and a
separate set of examples from the requirements owner. Never derive expected
values from the body, a mutation witness or the benchmark's held-out tests.
Only the caller can establish the examples' provenance.

For example, save the following as `fee.json`. The result variable is always
`r`. Use the contents of each clause and body without their outer braces.
`requires` is optional. Parameters and result must be `u64`, `i64` or `bool`.
Use simple scalar expressions supported by `check --strength`.

```json
{
  "params": {"amount": "u64", "rate": "u64"},
  "returns": "u64",
  "requires": "amount <= 1000000000000, rate <= 10000",
  "ensures": "r <= amount",
  "body": "(amount * rate) / 10000"
}
```

Save an independently supplied example as `requirements.json`. Inputs must
name every parameter. Use JSON integers and booleans, with no expressions.

```json
[{"inputs": {"amount": 10000, "rate": 100}, "expected": 100}]
```

Run from the repository root with Z3 on PATH and a reviewed Axiom build.
The tool invokes only `check --strength --json` in temporary directories.
It never runs a candidate or edits the original files. Review all Axiom
source fragments before use. The verifier runs locally without a sandbox.

```sh
python3 -B bench/ai/strengthen.py fee.json requirements.json --axiom target/debug/axiom
AXIOM_BIN=target/debug/axiom python3 -B -m unittest discover -s bench/ai -p test_strengthen.py
```

The suggested `ensures` contents in this example are
`r <= amount, (amount != 10000) || (rate != 100) || (r == 100)`.
This preserves the original condition and constrains exactly one input
pair. It rejects three previously surviving mutations, including a divisor
of 100000, returning zero and returning the amount unchanged.

The tool checks the original and strengthened implementations with SMT.
It also proves each concrete call under the new contract, so an input
outside the preconditions cannot satisfy the new clause vacuously.
Conflicting examples, failed proofs, unsupported checks and timeouts stop
the command. An implementation that disagrees with the requirements must
be investigated separately.

`original_survivors` lists positions in the generated module and outcomes
after the change. Only transitions to `rejected_by_ensures` count toward
`excluded`. If no survivor is excluded, `suggestion` is null. Check
`truncated` for the mutation budget limit. Review suggestions manually.
A finite set of examples cannot determine the general fee rule or prove
that the specification is complete.


## Compare two model revisions on Axiom

Use `captures.py` for a fixed, single-response protocol. It wraps the same
driver, tasks and oracles. All commands are offline. No provider client or
credentials are needed. From the root, at a recorded Git commit, run

```sh
python3 -B bench/ai/captures.py prompts > prompts.json
```

For each model revision, collect exactly one response per task outside this
tool. Use a fresh conversation with the corresponding decoded `prompts`
string as the only user message. Cases are public but omitted from the
prompts. Fix the system message, sampling settings, seed policy, output
limit and tool policy before collection. Disable tools, feedback, retries
and selection. Record refusals, empty replies and Markdown verbatim. An
absent response makes a capture incomplete. Never substitute a fixture.

Create one UTF-8 JSON file per revision. This is a **partial schema example**
with placeholders, not a run. Include all 18 output IDs exactly once.

```json
{
  "model": "<provider and immutable model revision>",
  "context": "<shared system message and settings or immutable protocol reference>",
  "prompts_sha256": "<copy from prompts.json>",
  "outputs": {
    "reserve": {"body": "<entire decoded assistant response>"}
  }
}
```

Optional `tokens` beside `body` uses the driver's definition. Keep provider
records and collection dates separately. The prompt digest covers the sorted
prompt map in compact Python JSON with ASCII escapes. Validation checks the
declared digest, not what was sent. The following only validates and converts
the captures to driver manifests for inspection.

```sh
python3 -B bench/ai/captures.py prepare left.json > left.manifest.json
python3 -B bench/ai/captures.py prepare right.json > right.manifest.json
```

**Replay executes code.** Inspect all responses for safety and containment
inside solve, including attempts to change the harness. Stop on unsafe
inputs. Do not edit or drop responses. Use a disposable, isolated environment
without network or secrets. After review, build as above and run

```sh
python3 -B bench/ai/captures.py replay left.json right.json --axiom target/debug/axiom > comparison.json
```

Both runs must declare identical context and distinct revisions. Replay
recomputes observations from the original captures, ignoring no tasks.
Archive the commit, build command, host/architecture, Python, Rust and Z3
versions, prompts, captures, protocol and report together. Check permissions
and remove sensitive metadata before sharing anything. The report fingerprints
capture bytes, tasks and executable. Reproduction means replaying fixed
responses. Regeneration may differ. Hashes cannot authenticate provider origin.

The primary endpoint is strict first-response success. Each side's `strict`
map requires all four driver flags and zero purity violations. A known
failure dominates missing observations. Otherwise missing evidence yields
null. Unlike `solved`, this distinguishes inconclusive runs. `paired_strict`
counts both successes, neither, left-only and right-only successes and
pairs with any unknown. Divide (left-only minus right-only) by the number
of known pairs for the paired success-rate difference, undefined at zero.
Inspect unknowns and per-task evidence before drawing conclusions.

`p_exact` is the two-sided exact McNemar test on discordant known pairs,
twice the smaller inclusive binomial tail under equal win probabilities,
capped at one. It is one for known pairs with no discordance and null for
no known pairs. Treat it as exploratory. Related tasks may violate independence,
missingness may bias estimates, and one response cannot measure sampling
variation. These 18 public tasks support no general ranking.
