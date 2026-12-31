# API docs, tests and microbenchmarks

Build the CLI and put it on your PATH as in the [quick start](../README.md).
Try these commands from the repository root with [one module](../examples/devtools.ax).

## Check the examples in API docs

```sh
axiom doc examples/devtools.ax --test
```

Open `target/doc/index.html` locally. Use `-o DIR` to change the destination.
The page includes private declarations and omits tests and the embedded standard library.
Place consecutive `///` lines immediately above a declaration, including an
`impl` or `trait` method. Mark runnable
examples with an `axiom` fence and write statements as you would in a test.

````axiom
/// Reserve seats only when the entire group fits.
///
/// ```axiom
/// assert_eq(seats_left(5, 3), 2);
/// assert_eq(seats_left(2, 3), 2);
/// ```
fn seats_left(available: u64, group: u64) -> u64
    ensures |left| { left <= available }
{
    if group <= available { available - group } else { available }
}
````

Use `--test` in CI. It checks the examples in the context of the source module
and executes their assertions. For example, change the first expected value
to `3` and the command should fail. Contract verification applies to the
implementation. A successful example demonstrates only the calls it made.
Omit `--test` to generate the page without running examples.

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
