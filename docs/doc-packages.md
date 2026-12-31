# Local package documentation

Use `axiom doc deps` to inspect dependency APIs from source. Use `publish`
to snapshot one package, then query the local registry without its source.
For automation, pass `--json`, check the exit status, and read one compact
object from stdout. Check that `schema` is `axiom.doc.package.v1` and
`action` matches the command. Successful output defaults to pretty JSON.

For a name that looks like an option, put flags first and separate the
positional arguments with `--`. For example, use
`axiom doc history --registry registry --json -- -lib`. To document a folder
that shares a command name, use an explicit path such as `./history`.

## Compare two releases

Run this shell example with `axiom` on PATH. It creates a fresh temporary
directory and leaves both releases there for inspection.

```sh
set -eu
work=$(mktemp -d)
cd "$work"
mkdir -p app/src guide/src
printf '[package]\nname = "app"\nversion = "0.1.0"\n[dependencies]\nguide = "../guide"\n' > app/axiom.toml
printf 'module app\npub fn local() -> u64 { 0 }\n' > app/src/lib.ax
printf '[package]\nname = "guide"\nversion = "1.0.0"\n' > guide/axiom.toml
printf 'module guide\npub fn legacy() -> u64 { 1 }\n' > guide/src/lib.ax

axiom doc deps app --json
axiom doc publish guide --registry registry --json

printf '[package]\nname = "guide"\nversion = "2.0.0"\n' > guide/axiom.toml
printf 'module guide\npub fn current() -> u64 { 2 }\n' > guide/src/lib.ax
axiom doc publish guide --registry registry --json
axiom doc history guide --registry registry --json
axiom doc package guide 2.0.0 --registry registry --json
axiom doc diff guide 1.0.0 2.0.0 --registry registry --json
```

Expect one dependency, two versions and a successful diff with
`compatible: false`. Removing `guide::legacy` counts as breaking even
though `guide::current` was added.

## Read the results

| Command after `axiom doc` | Result |
| --- | --- |
| `deps DIR` | `packages` sorted by name, each with `name`, `version`, `index` and `deprecated` |
| `publish DIR --registry ROOT` | Release summary with `name`, `version`, `sha256`, public symbol count `symbols` and `deprecated` |
| `history NAME --registry ROOT` | `name` and `versions` containing summaries in ascending semantic version order |
| `package NAME VERSION --registry ROOT` | Full release including `package.index` and both digests, plus `action` |
| `diff NAME OLD NEW --registry ROOT` | `name`, `old`, `new`, `compatible` and `changes` |

Both source commands inspect the manifest graph offline without writing
`axiom.lock`. Path dependencies can resolve without a lock. Registry
dependencies need a current lock and cached packages. Fix missing paths,
stale locks or cache misses before retrying. The documentation registry
does not supply dependencies. A member request uses its dependency graph.
A workspace request includes all resolved members. `deps` excludes the
requested root and keeps direct and transitive public indexes separate.

A path dependency can be a single file or a directory without a manifest.
A file contributes only its own declarations. Directory indexes include
independent modules even when the library does not import them. For example,
`guide::main` remains discoverable alongside `guide` when both `src/main.ax`
and `src/lib.ax` exist. Nested packages, hidden directories and conventional
test, example, benchmark, binary and build directories are excluded.
A release has one module namespace. Give files distinct module declarations
such as `module guide` and `module cli`. Two files without declarations
both default to `main` and cannot share an index.

Diff matches public symbols by `(path, id)`. It compares individual methods
and skips the enclosing `impl` record, whose generated name depends on
method order. Reordering methods is compatible. Adding a required method
to an existing trait breaks implementors. Other additions are compatible.
A removal or change to kind, parent, signature or metadata sets
`compatible` to false. The comparison covers public symbols only.
Moving `src/lib.ax` to `src/api.ax` can break `import guide;` while
preserving every symbol. Check consumer imports separately after moves.

Deprecation changes alone are compatible. The first standalone
`@deprecated` tag at the start of a trimmed doc line outside code fences
supplies the reason, as in `/// @deprecated Use current`. A new or edited
reason produces `deprecated`, removal produces `undeprecated`. Other prose
and implementation changes are ignored. Review behavior separately.

## Validate a release

Use a trusted local directory for `ROOT`. URLs and `file:` URIs are
rejected. Keep the registry, package and version directories free of
symlinks. Publish requires a manifest name using ASCII letters, digits,
`_` or `-`, a SemVer version and a nonempty public API. It writes
`ROOT/NAME/VERSION/package.json` and `index.html` together. Repeating a
publish succeeds only for identical bytes. Bump the version for changes.

The [release schema](schema/axiom.doc.package.v1.json) applies only to
the stored `package.json`. Each embedded public index uses
[axiom.doc.v1](schema/axiom.doc.v1.json). The release records `schema`,
`package` (name, version and index), `deprecated` (ID, path and reason),
`sha256` over the compact serialized package and `html_sha256` over the
HTML bytes. Hashing the entire JSON file gives a different digest.

Reads check both regular files, package identity, symbol shape, sorted
unique IDs, related references and relative source locations. They
reconstruct the release and compare bytes, so even reformatting JSON can
fail. A bad release fails the whole history query. These checks cannot
authenticate a publisher. Run [documentation checks](devtools.md)
separately for missing prose and executable examples.

Exit **0** means the command succeeded, including incompatible diffs.
Exit **1** signals a resolution, validation, integrity or storage failure.
Exit **2** signals invalid arguments. In JSON mode the package commands
report failures with `schema`, `action` and `error` on stdout and a
diagnostic on stderr.
