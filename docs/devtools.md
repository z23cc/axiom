# API docs, tests and microbenchmarks

Build the CLI and put it on your PATH as in the [quick start](../README.md).
Try these commands from the repository root with [one module](../examples/devtools.ax).

## Browse the built-in API

```sh
axiom doc check --stdlib --json
axiom doc --stdlib --test --deny-missing-docs -o target/stdlib
```

The first command checks that each public callable has an example. The second
checks the code according to the mode on each fence. Examples that would
start services or access files use `no_run` and are checked without execution.

Open `target/stdlib/index.html` in a browser. The page works offline. Search
matches all words across a declaration, its module, signature and comments.
Try `kind:method type:u64 push_u16_be`. The kind must match exactly and the
type filter matches part of a type. Press `/` to search, use the arrow keys
to select a result, press Enter to open it or Esc to clear the search.

Select a declaration to open its own page. The `#` link points to its
location on the current page. The file and line number open a source view.
With scripting disabled, the full reference and module navigation remain
available. Keep the generated files together when copying the reference.

`--stdlib` uses the compiler's embedded modules, always shows the public API,
and tests examples as a caller importing each module. It takes the place of
the input path. When developing the library, rebuild the CLI after editing
`src/stdlib/*.ax` before checking the reference.

## Publish a project reference

```sh
axiom doc examples/devtools.ax --public-only --test --deny-missing-docs -o target/api
```

The generator follows the entry point's imports. The default project view
includes private declarations. Use `--public-only` to omit private symbols,
fields and methods. In a module with at least one explicit `pub`, unmarked
top-level declarations are private. Otherwise only `priv` hides a declaration.
The default source view includes entire files. Public builds and the
standard library show only public signatures at their original line numbers.
Use a fresh output directory for a public build to avoid carrying over private
pages. Older unmarked output files also require a fresh directory. Review the remaining prose and signatures before publishing.

The summary counts named public declarations and methods, including trait
methods. Each needs its own nonblank `///` comment for `--deny-missing-docs`.
Tests, fields, variants and the enclosing `impl` block do not count separately.
Failure lists missing names and locations and leaves the last generated page
in place. Keep different versions in separate output directories.

## Check the examples in API docs

```sh
axiom doc examples/devtools.ax --test
```

Open `target/doc/index.html` locally. Use `-o DIR` to change the destination.
The page includes private declarations and omits tests and the embedded standard library.
Place consecutive `///` lines immediately above a declaration, including an
`impl` or `trait` method. Use a separate fence for each example. The opening
line takes the form `axiom[,mode][,expected=...]` after the three backticks.

````axiom
/// Reserve seats only when the entire group fits.
///
/// ```axiom
/// # assert_eq(seats_left(0, 0), 0);
/// assert_eq(seats_left(5, 3), 2);
/// assert_eq(seats_left(2, 3), 2);
/// ```
fn seats_left(available: u64, group: u64) -> u64
    ensures |left| { left <= available }
{
    if group <= available { available - group } else { available }
}
````

In an Axiom fence, a line containing only `#` or starting with `#` followed by a space is hidden
from readers. The test still includes the setup after the marker. Use `##`
to display a literal leading `#`. Keep names used by readers visible when
they need to copy the example.

With `--test`, each example uses the source module's context. The summary
reads `doc tests: N passed, M ignored`. Omit `--test` to generate the page
without checking examples.

| Mode | What passes |
| --- | --- |
| `run` (default) | Statements compile and run successfully. |
| `no_run` | Statements compile. Execution is skipped. |
| `ignore` | The example is displayed and counted as ignored. |
| `compile_fail` | Parsing or Tier 0 checking fails. |
| `should_panic` | An assertion, arithmetic check or contract fails at runtime. |
| `proof_pass` | The verifier proves all obligations, with at least one required. |
| `proof_fail` | Verification reports a proof failure. |
| `type_fail` | The type checker reports a type error. |
| `effect_fail` | The effect checker reports an effect violation. |
| `ownership_fail` | The ownership checker reports an ownership violation. |
| `counterexample` | Verification produces a concrete input that violates the claim. |

Only failure modes and `should_panic` accept `expected`. For example,
`axiom,type_fail,expected=u64` requires a type error whose diagnostic code
or message contains `u64`. Matching is case-sensitive.

For `proof_pass`, `proof_fail` and `counterexample`, write one inline `fn`
with a proof obligation. An empty set of obligations cannot establish a
proof. Other static modes also accept a single function. For `effect_fail`, bare
statements are checked in a function with no declared effects.

````axiom
/// ```axiom,proof_pass
/// fn unchanged(n: u64) -> u64
///     ensures |result| { result == n }
/// {
///     n
/// }
/// ```
///
/// ```axiom,counterexample
/// fn always_zero(n: u64) -> u64
///     ensures |result| { result == 0 }
/// {
///     n
/// }
/// ```
````

For `always_zero`, any nonzero input witnesses the violation. A failed proof
alone is insufficient for `counterexample`. The interpreter must reproduce
the reported fault. Use at least one input and scalar parameters (`u64`,
`i64`, `bool`, `f64` or `str`). Missing or unsupported model values fail the
example. A passing `run` example checks
only the calls it makes.

## Maintain a reference as the API changes

Write the first sentence for someone choosing between similar calls. Describe
units, inclusive or exclusive bounds, ownership changes and observable effects
where relevant. State whether invalid input returns a sentinel, fails an
assertion or needs a precondition. A signature alone rarely tells the reader
what to do next.

- Put each documented declaration on its own line. A comment on a trait or
  implementation does not cover the methods inside it.
- Use backticks for names and fenced `axiom` blocks for executable statements.
  Other fence labels display code without running it. Use a separate block
  for each independent example. The renderer escapes HTML and supports
  inline code and fences, not the full Markdown language.
- Include a normal case and a boundary case when the distinction matters.
  The [clamp examples](../src/stdlib/std_math.ax) show how an inverted interval
  differs from a value outside a valid interval.
- Run both `--test` and `--deny-missing-docs` before publishing. The first checks
  the examples present. The second checks that public declarations have text.
  Neither measures the accuracy of prose or requires an example for every
  symbol. Review those points alongside the implementation.
- For a new embedded module, add it to `MODULES` in
  [the library registry](../src/stdlib/mod.rs). Include at least one example
  that works from an importing program. The Linux CI job builds this reference
  from the same sources that ship in the CLI.

## Select tests and collect reports

```sh
mkdir -p target/reports
axiom test examples/devtools.ax --tag fast --tag booking --jobs 2 \
  --json target/reports/tests.json --junit target/reports/tests.xml \
  --lcov target/reports/coverage.info
axiom test examples/devtools.ax --filter 'exact fit' --incremental
```

`--filter` matches a substring of the test name. Each `--tag fast` requires
a literal `[fast]` in that name. Combine filters to narrow the selection.
The workspace still has to pass the usual checks before any test runs.
A plain `axiom test` with a path runs all tests, including each benchmark once.

`--jobs` defaults to 1. Parallel runs keep each test's runtime state and
console output separate, then present results in declaration order.
Native `Console.print` writes to process stdout. For modules that use it,
parallel execution or a JSON/JUnit report selects the interpreter even with
`--jit`. The JSON `jit` field marks tests that passed natively.
Give each report its own file in an existing directory. Each successful write
replaces the destination entry, including a link at that path. Collect reports even when a test fails, and
check the command exit code. Inconclusive tests also fail the command and
appear as skipped in JUnit. A workspace or proof error can stop execution
before any report is written.

LCOV records interpreter line coverage. Omit `--jit` when using `--lcov`.
To inspect missed lines, select only `--filter 'exact fit'` and look for a
zero hit count on the else path. Each `SF` identifies a source file. A `DA`
record gives the line number and the largest hit count among executable
sites on that line. `LH` counts lines hit and `LF` counts executable lines.
These are line counts, not branch coverage.

## Time a test

```sh
axiom bench examples/devtools.ax --micro --filter booking \
  --warmup 5 --samples 30 --iterations 100 --json
```

Put `[bench]` in a test's name and include an assertion to check the result.
The command selects those tests, optionally narrowing by name. An empty selection fails. The example
shows the default counts. Each warmup and sample runs one batch of iterations. Warmup can be zero. Samples and iterations must
be positive. JSON includes the minimum, median, mean and maximum nanoseconds
per operation for each successful benchmark. Omit `--json` for human-readable results. Compare runs on the
same machine with the same build and settings. A measurement covers an
interpreted test, including its assertion. Running `axiom bench` without
arguments still runs the compiler's built-in benchmark suite.
