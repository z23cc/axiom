# Language coverage matrix

Run from the repository root on a supported JIT host with Z3 installed.

```sh
cargo build --locked --bin axiom
python3 -B bench/syntax/check.py target/debug/axiom > syntax-report.json
```

The runner executes repository fixtures. Review changes to their source before
running it. Each row gets a fresh CLI process and an uncached check. A nonzero
exit means a regression or a measurement error. Counts are for this corpus,
not percentages of the language or its possible programs.

* frontend.json has 32 groups with three accepted examples and one rejected
  example per group. Rejection requires the diagnostic code and exit status.
  Warnings are reported separately. A typed hole is accepted but not run.
* contracts.json has 32 adjacent pairs of true and false postconditions.
  A proof needs nonzero, fully discharged SMT obligations. A refutation
  requires a violated postcondition. The status field records the baseline.
  A known fallback may become decisive in the correct direction. An unknown
  result never contributes to the proved or refuted count.
* execution.json adds 32 combinations. Each executable example here and in
  frontend.json has an independently specified integer answer. The interpreter
  and JIT must each return it. Four specific JIT diagnostics are recorded as
  unsupported. A wrong answer, crash, timeout or different error fails.

The initial 224 programs yielded 192 front-end accepts, 32 expected errors,
29 proofs, 28 refutations and seven fallbacks. The latter include loop control,
closure application, comptime and a strict occurrence bound. The interpreter
matched all 127 executable cases. The JIT matched 123 and declined four
involving error propagation, union dispatch or multi-field variant payloads.
These samples were selected to exercise features, so they do not estimate
success rates on other code. No native or Wasm execution is implied.
