# Documentation benchmark

Run from the repository root with Python 3.9+ and a trusted Axiom build.
With dependencies cached, the entire regression check works offline.

```sh
cargo build --locked --offline -j 2 --bin axiom
python3 -B -m unittest discover -s bench/doc
python3 -B bench/doc/run.py offline --axiom target/debug/axiom
```

## Read the offline report

This public regression set has been used to tune retrieval. Its scores
cannot estimate model performance on held-out requests.

The 18 [tasks](corpus/) exercise collections, JSON, integer math, HTTP and
codecs. Each English request has one reviewed path and return type. A
different API that happens to solve the same problem still counts as a miss.
The runner uses [doc queries](../../docs/doc-queries.md) against the embedded
standard library. It makes no model calls.

* **Retrieval.** Search with only the request and `--limit 5`. Top-1 and
  top-5 accuracy divide hits by all tasks. Mean reciprocal rank (MRR)
  averages 1/rank with zero for misses. Ranks start at one.
* **Context cost.** Independently ask for the expected path's usage context
  with a 4096-byte budget, including on a miss. Count actual stdout bytes
  including the JSON envelope and newline. This isolates context size from
  search quality. The target path is never given to search.
* **Semantic agreement.** Check identity, kind, signature, metadata and
  verification across search, show and usage context. Compare contract
  clauses and verification with contracts and the return type with the
  corpus. A miss scores zero. The rate measures consistency across views.
  It cannot establish correctness of shared facts or prove a contract.
* **Doctests.** Run `axiom doc --stdlib --test` in a temporary directory.
  Count passing checks across the whole library. The report breaks out ordinary
  `run` examples and checked-only `no_run` examples. Ignored examples never
  count toward the pass threshold. An incomplete
  or unsuccessful invocation aborts the check.

The JSON report identifies the corpus and binary by SHA-256. Exit 0 means
all tasks stayed within their reviewed `max_rank`, contexts fit the budget,
all views agreed and at least 14 examples passed. Exit 1 lists regressions
in the report. Exit 2 indicates a usage or measurement error. Preserve the
report and compare individual rows when changing the corpus or CLI. Check
the intended API manually before editing a rank ceiling or return type.

## Collect or import real agent trials

No model measurements ship with this suite. Use an evaluation harness you
trust to run the agent, capture documentation access, compile its draft and
check proofs in an isolated environment. Keep model settings, compiler build,
prompt, tool permissions and retry budget fixed across comparisons. Save the
raw transcript and compiler output under a unique run ID.

```sh
python3 -B bench/doc/run.py collect --run-id "$RUN_ID" --model "$MODEL" \
  --compiler "$BUILD_ID" -- /path/to/trusted-adapter > trials.json
python3 -B bench/doc/run.py score trials.json
```

`collect` starts the given executable once per task with a 300-second
timeout. It sends one UTF-8 JSON object on stdin containing only `id` and
`query`. The adapter must return one trial object on stdout with the same
`id`. Send diagnostics to your own log. The runner discards adapter stderr.
A malformed reply, timeout or nonzero exit stops collection. On timeout the
runner kills the adapter's process group on POSIX and only the adapter on
other systems. Detached jobs and remote requests require separate cancellation.
No partial report is printed. An adapter runs with your permissions and may use
external services or incur charges. Keep the answer key inaccessible to
the agent. The runner itself provides no sandbox.

For an existing capture, write one JSON object with exactly these fields
and use `score` directly. It reads data only and never executes a draft or
opens an evidence reference.

* `schema` is `axiom.doc.trace.v1`. Use nonblank strings for `run_id`,
  `model` and `compiler`, including exact versions or build identifiers.
* `corpus_sha256` must match the offline report from this corpus.
* `trials` is a nonempty array. Each trial contains a unique corpus `id`
  and a nonempty `attempts` array in chronological order. Imported runs
  may cover a subset. Compare identical task sets and report coverage.
* Each attempt contains exactly the five fields below.

| Field | Meaning |
| --- | --- |
| `api` | Selected qualified path, or `null` for an abstention |
| `compiled` | Boolean compiler outcome, or `null` if unmeasured |
| `proven` | Boolean proof verdict only after successful compilation. Use `null` when unknown, unchecked, simulated or inapplicable |
| `context_bytes` | Nonnegative integer counting additional UTF-8 documentation bytes delivered on this attempt, including repeated reads |
| `evidence` | Nonblank reference to the saved attempt and tool outputs |

The score trusts the supplied observations. Inspect the referenced evidence
before attributing results to a model. Use explicit proof verdicts, never a
successful process exit alone. Do not count a failed compilation as a
failed proof.

## Interpret agent scores

First API accuracy, wrong API rate and abstention rate partition all trials
using the first attempt. First compile and proof rates divide successes by
the corresponding measured first outcomes. Compare their measured counts
alongside the rates. Missing denominators produce `null`. Total context
bytes include all attempts, and the mean divides by trial count.

Among trials that failed the first compilation, the repair attempt rate
counts those with another attempt and the recovery rate counts those with
any later successful compilation. Recovery alone says nothing about API
choice, functional correctness or proof. A valid trace scores successfully
even with poor results. Only the offline command enforces CI thresholds.
