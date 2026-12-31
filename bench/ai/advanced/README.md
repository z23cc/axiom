# AxiomBench Advanced

Seven independent one-shot tasks exercise full-width arithmetic, overlapping
conditions and state transitions. This suite has its own task IDs, prompt
digest and grading material. It leaves the [18-task protocol](../README.md)
unchanged. Run all commands from the repository root with Python 3.9+.

## Collect responses

```sh
python3 -B bench/ai/advanced/prompts.py > advanced-prompts.json
```

Only `prompts.py` and `public.json` are needed for export. The digest of the
sorted compact JSON prompt map is
`0be5610e32297e82ee80776933fd2fd4a644658e3f0ebf5213dea48e24bba0d0`.
Give a model **only one decoded prompt string per fresh conversation**.
It includes requirements, declarations, signature and any preconditions.
Keep the repository, this README, grading files, solutions, tool access
and feedback out of the conversation. The cases are hidden by protocol,
not secret once the checkout is accessible. Freeze settings, model revision,
token limit and trial policy before collecting responses. Do not retry,
choose a best answer or strip Markdown.

Record each model's unedited responses in one UTF-8 JSON capture. This
partial illustration needs all seven IDs and the actual prompt digest.

```json
{
  "model": "provider and model revision",
  "context": "shared immutable protocol reference",
  "prompts_sha256": "copy from advanced-prompts.json",
  "outputs": {
    "page_span": {"body": "entire decoded response", "tokens": 250}
  }
}
```

Tokens are optional nonnegative integers counting input plus output. Record
empty responses verbatim. Validation checks shape, complete coverage and
the declared digest. It cannot establish origin, safety or isolation.

```sh
python3 -B bench/ai/advanced/grade.py validate left.json
python3 -B bench/ai/advanced/grade.py validate right.json
```

## Replay trusted captures

**Replay executes code.** Review every response and all local inputs for
safety and containment inside the function body. Stop on unsafe input.
Use a disposable isolated environment without secrets or network access.
The acknowledgement flag, temporary directories and timeouts do not sandbox
a process. Use a reviewed Axiom build, a supported host JIT and Z3 on PATH.
Two captures must share the protocol. Omit the second file for a single run.

```sh
python3 -B bench/ai/advanced/grade.py replay left.json right.json --reviewed --axiom target/release/axiom > scores.json
```

The grader attaches a full postcondition to each solve body and invokes the
existing driver. It also runs the same body without the contract, even when
proof fails, on the interpreter and host JIT. The 60 held-out inputs in
`grading.json` use a separate Python oracle with unbounded integers,
exact rational rounding and a set of received sequence positions.
State cases check **both fields** and settlement checks **tag and value**.
For these composite outputs engine agreement compares the resulting pass
bits. Two different wrong values can agree on failure.

Each report gives first-attempt compile, proof, functional and agreement
rates. Functional success requires every case to pass on both engines.
`hidden_cases` counts individual examples. Strict success additionally
requires compilation, positive fully proved obligations, agreement and
zero purity violations. Known failure dominates unknown evidence.
Missing observations and inconclusive proofs remain unknown otherwise.
Check denominators. `paired_strict` uses the original driver's paired
comparison helper. With seven related tasks, treat this as descriptive.
Archive the captures, prompts, versioned checkout, host, compiler and
solver versions and report together. Digests identify inputs and the binary.

## Reproduce the control measurements

```sh
cargo build --release --locked --bin axiom
python3 -B bench/ai/advanced/grade.py baseline --axiom target/release/axiom > controls.json
AXIOM_BIN=target/release/axiom python3 -B -m unittest discover -s bench/ai/advanced -v
```

The baseline runs a handwritten reference and a plausible incorrect body
for each task. The following was measured on Darwin arm64, Python 3.14.7,
Z3 5.3.3, release binary SHA-256
`701fae173b23857e134c12c184f485478e8fc98038c2a025a7b45a57e000eee9`.

| Task | Deliberate error | Reference cases passed | Mutant cases passed |
| --- | --- | ---: | ---: |
| even_midpoint | Always round ties upward | 8/8 | 5/8 |
| page_span | Count the exclusive endpoint | 8/8 | 6/8 |
| ring_distance | Choose backward on ties | 8/8 | 5/8 |
| replay_window | Accept a distance of exactly 64 | 10/10 | 8/10 |
| lease | Treat expiry as inclusive | 8/8 | 7/8 |
| refill | Roll back refill on failed debit | 8/8 | 6/8 |
| settlement | Round the fee down | 10/10 | 7/10 |
| **Total** | | **60/60** | **44/60** |

All 14 bodies compiled and the engines agreed. References passed all
seven proofs and strict checks. Each mutant failed at least one hidden
case, giving zero strict successes. Six mutant proofs failed explicitly.
The ring tie mutant returned `FALLBACK_SIM`, an unknown proof. Solver
outcomes may vary by build and host. These measurements show detection
of seven specific faults. They establish neither model performance nor
the completeness of finite examples.
