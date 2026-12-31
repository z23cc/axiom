# Check public API documentation

Use `coverage` to see what needs work and `check` to fail a CI job on
findings. Both commands and `drift` always inspect public APIs. Give each
command one input, either an `.ax` file, a directory or `--stdlib`.
Add `--json` to any command for machine-readable output.

```sh
axiom doc coverage --stdlib --json
axiom doc coverage examples/devtools.ax
axiom doc check examples/devtools.ax
```

| Finding | How to fix it |
| --- | --- |
| `DOC_MISSING` | Add a doc comment to the public declaration. |
| `DOC_NO_EXAMPLE` | Give the callable at least one nonempty fenced `axiom` example. |
| `DOC_UNKNOWN_PARAM` | Update or remove a stale `@param` name so it matches the signature. |
| `DOC_EMPTY_EXAMPLE` | Fill in the empty example or remove the fence. |

Any nonblank `///` comment counts as documentation. Public functions, extern
functions and methods count as callables. An empty fence can trigger both
example findings. Start a parameter tag on its own line, as in
`/// @param x Input value.` Tags inside fenced code are ignored.

Quality checks inspect example text without executing it. See
[developer tools](devtools.md) for running examples.

## Compare two revisions

Before editing, save the public [documentation index](doc-ir.md) as the
baseline. Use `--public-only` for project exports. A baseline containing
private declarations or fields is rejected. After editing, compare the same
input against that file.

```sh
axiom doc examples/devtools.ax --public-only --json > OLD.json
# Make the API or documentation changes.
axiom doc drift examples/devtools.ax --baseline OLD.json --json
```

Drift reports added (`DOC_ADDED`) and removed (`DOC_REMOVED`) public
symbols. A change to a signature, contract or documentation can produce
`DOC_CHANGED`. Coverage and drift track individual methods and skip enclosing
`impl` blocks. Reordering those methods, moving declarations or changing
the compiler version alone has no effect. Review each difference before updating the
baseline. An addition can trigger a finding, and an implementation change
that leaves the documented API unchanged can go undetected.

## Read a quality report

The JSON object has `schema` set to `axiom.doc.quality.v1` and these fields.

- `action` identifies the command (`coverage`, `check` or `drift`).
- `coverage` contains four counts. Compare `documented` with `total` for
  public symbols and `with_examples` with `callable` for example coverage.
- `findings` is an array. Each entry gives the diagnostic `code`, symbol
  `path`, a `source` object with `file`, `line` and `column`, a `message`
  and a suggested `fix`. Positions are one-based and point to the declaration.
  Removed declarations use the baseline position.

For valid input, `coverage` returns 0 even with findings. Both `check` and
`drift` return 1 with findings and 0 without them. Input errors return a
nonzero status. Check for a valid report before interpreting a failure.

## Look up a diagnostic

```sh
axiom explain --list --json
axiom explain TYPE_MISMATCH
axiom explain --diagnostic DOC_MISSING --json
```

Use `--diagnostic ID` to force a diagnostic lookup when the argument could
also be a file. Passing a source file to `axiom explain` still explains
optimizations. An unknown diagnostic ID produces an error and a nonzero exit
status.

Both lookup forms and `--list` accept `--json`. The response uses
`schema` value `axiom.diagnostic.v1`. A lookup returns `id`, `summary` and
`fix` at the top level. A listing returns a `diagnostics` array.
