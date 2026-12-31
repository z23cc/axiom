# Axiom postcondition evaluation

This standalone offline experiment measures whether a proposed `ensures`
expression captures a written requirement. The signature and precondition
are fixed. The participant supplies no function body. The four original
tasks cover priority arbitration, weighted rounding, resource masks and a
saturating state transition. Each task has 16 legal input pairs. Each correct
answer is a `u64` in 0 through 3.

## Reproduce the controls

Run from the repository root with Python 3.9+, Z3 on PATH and a reviewed
Axiom binary. The build command uses cached dependencies. No JIT, model
service or network connection is required.

```sh
cargo build --offline --locked --release --bin axiom
python3 -B bench/ai/spec_eval/spec_eval.py baseline --axiom target/release/axiom > baseline.json
AXIOM_BIN=target/release/axiom python3 -B -m unittest discover -s bench/ai/spec_eval -v
ruff format --check --no-cache bench/ai/spec_eval
ruff check --no-cache bench/ai/spec_eval
```

Without `AXIOM_BIN` the three live engine tests are skipped. The baseline
uses handwritten contracts and implementations. No model responses are
included. The measured run used Darwin arm64, Python 3.14.7, Z3 5.3.3 and
a local release executable with SHA-256
`b884ec84e4bb36c4783de2a05d8c76969e18bc8be74b853f8f1f1e26475c7879`.

| Contract group | Admits expected /64 | Exactly one /64 | Exact /64 | Reference proved /4 | Mutants rejected /8 | Pass /4 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| correct | 64 | 64 | 64 | 4 | 8 | 4 |
| too_strong | 48 | 48 | 48 | 0 | 8 | 0 |
| too_weak | 64 | 50 | 50 | 4 | 4 | 0 |
| wrong_unique | 50 | 64 | 50 | 0 | 4 | 0 |

All 16 result-range proofs succeeded. All tables and proof outcomes were
known. The overly strong group adds `x < 3` to the correct postcondition,
leaving 16 inputs without any allowed output. It rejects every mutant even
though it also rejects every reference. The weak group allows either the
correct answer or one specific wrong rule. Its 14 ambiguous inputs separate
it from the deterministic wrong rule, which gives a unique answer on every
input and disagrees with the requirements on 14.

## How a contract earns a pass

1. The interpreter evaluates the candidate as a Boolean predicate on every
   triple `(x, y, r)` in `0..4` cubed. Bit `16*x + 4*y + r` of the returned
   mask records acceptance. Each input's allowed set must equal the singleton
   in `controls.json`, indexed first by x and then by y. Tests independently
   recompute all four tables from mathematical rules.
2. A separate `bounded` function evaluates the same predicate with an
   unrestricted `u64` result argument. Axiom must prove that acceptance
   implies `r < 4`. This catches extra answers invisible to enumeration.
   For example, adding `|| r == 4` to a correct expression passes every table
   cell and fails this proof.
3. The candidate becomes the actual postcondition on a fixed reference and
   two targeted wrong implementations. The reference must be proved. Both
   mutants must yield `PROOF_FAILED` with a `postcondition_violated`
   counterexample. The tests run each body separately to establish that the
   reference matches its table and each mutant differs on a legal input.

A proof needs `SMT_T1`, `PROVEN`, and a positive obligation count with all
obligations proved. Timeouts, missing observations, unsupported expressions,
arithmetic faults and fallback simulation cannot earn a pass or a mutant
rejection. A report keeps unknowns explicit and uses all tasks as the pass
denominator. Inspect `known_inputs` before comparing aggregate counts.
`empty`, `unique`, `ambiguous` and `first_mismatch` describe the four enumerated
result values. `excludes_wrong` includes empty sets. Treat these metrics as
finite observations until the range proof succeeds.

## Score a reviewed capture

```sh
python3 -B bench/ai/spec_eval/spec_eval.py prompts > prompts.json
```

Only the grader script and `public.json` are needed for prompt export.
Use one decoded prompt per fresh conversation and keep the repository,
controls, tools and feedback out of the conversation. Freeze model settings
before collection. Copy the prompt digest, then replace every placeholder
below with the exact original response, including any formatting.

```json
{
  "prompts_sha256": "f6161e9f71b03468072583a6087cb88a34c05606e5564255e07936f0d3d0dd8f",
  "contracts": {
    "arbiter": "<response>",
    "blend": "<response>",
    "grants": "<response>",
    "hysteresis": "<response>"
  }
}
```

**Scoring runs submitted predicates locally.** Inspect every expression and
all local inputs first. Stop on unsafe content. Use a disposable isolated
environment. The token filter, acknowledgement and ten-second per-process
timeout do not sandbox execution. The filter accepts a single expression
of at most 4096 characters using the names and operators in the prompt.
Syntax and types are checked by Axiom.

```sh
python3 -B bench/ai/spec_eval/spec_eval.py score responses.json --reviewed --axiom target/release/axiom > scores.json
```

Keep the capture, collection protocol, prompts, checkout and tool versions
with the report. Digests identify artifacts but cannot authenticate model
origin. These small finite domains assess postconditions only. They provide
no measurement of precondition synthesis, general model performance or
unbounded program behavior.
