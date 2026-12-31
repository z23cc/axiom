# Package resolution

Build a project directly with `axiom build project`, or resolve it first and commit
`project/axiom.lock`. Axiom uses Git and curl from PATH for transport. The resolver,
SemVer selection, file materialization and integrity checks run in the compiler.
Git sources can use HTTP(S), a local path, or a file URL. Registries use HTTP(S).

```toml
[package]
name = "demo"
version = "0.1.0"
entry = "src/main.ax"

[dependencies]
util = "../util"
parser = { git = "https://example.org/parser.git", rev = "v1.3.2" }
codec = { registry = "https://example.org/axiom", version = "^2.1" }
```

A dependency string still means a path. The table form accepts exactly one of
`path`, `git` and `registry`, plus an optional audit pin `csg_hash`. Git resolves
a commit, tag or branch (default HEAD) to a full commit ID. An optional
`version` checks that checkout or a local package. Registry dependencies require
a SemVer constraint such as `^1.2`, `~1.3`, `=1.2.0` or `>=1.0, <2`. Registry
selection tries the highest matching release first and backtracks across
transitive requirements. Every dependency name must refer to one source and
one compatible version throughout the workspace. Use the same Git revision
specifier wherever that dependency appears.

A fetched package must declare its dependency name as `package.name` and a
SemVer `package.version`. Place its public module in `src/lib.ax` or
`src/<name>.ax` so callers can use `import <name>;`. Fetched packages can
depend on HTTP(S) Git or registry sources. Local dependencies, symlinks,
submodules and paths outside the package are excluded from fetched snapshots.

## Static registry

Serve one UTF-8 JSON document per package at `<registry>/<name>.json`. Each
release contains relative paths and UTF-8 file contents. For example, serve
the following document at `/axiom/codec.json` for the manifest above.

```json
{
  "versions": {
    "2.1.0": {
      "files": {
        "axiom.toml": "[package]\nname = 'codec'\nversion = '2.1.0'\n",
        "src/lib.ax": "module codec\npub fn answer() -> u64 { 42 }\n"
      }
    }
  }
}
```

Each release may include a `checksum` equal to the package tree SHA-256 in
a trusted lockfile. The initial download otherwise establishes the content
pin. Review the lock and trust the registry before using a new release.

## Agents and automation

Start with two calls that never fetch packages, write a lock or run a compiler.

```sh
axiom pkg --help --json
axiom pkg inspect project --json
```

Help lists commands, side effects and exit codes. Inspection uses the build
resolver offline. It reads local sources and verifies any existing lock and
cached packages. It can report a local graph without a lock. Add `--locked`
to require one. The directory defaults to the current directory after a
subcommand. Use `./check` for a directory named like a command.

Read stdout as one JSON document, even on failure. Use `schema_version` (1)
and ignore additional fields. Successful `inspect` and `resolve` results have
`ok: true` and the following fields.

* `workspace_root`, `members` and `lock` identify canonical local paths.
  The lock has a `path` and a `status` of `missing` or `current`.
* `packages` lists each selected name, root, version, source, checksum and
  Git commit (`rev`, otherwise null). A local version may be empty.
* Each `edges` entry connects a declaring directory (`from`) to a dependency
  root (`to`) by `name`. Follow edges backwards to explain why a package is
  present. Inspecting a member limits the graph to that member and its
  dependencies. Resolution still checks the workspace-wide lock.
* `native` lists each adapter's name, recipe path and trust requirement.
  `bundled` uses the build's built-in path check. For `required`, review
  the source and obtain approval before using `--trust-native NAME` on
  `pkg native` or `build`. Inspection only detects recipes. It neither
  validates them nor grants approval. Successful `pkg native --json`
  reports the compiled names in `native`.

On operational errors (exit 1) or invalid arguments (exit 2), branch on
`error.code`. Treat the message and hint as display text.

```json
{"schema_version":1,"ok":false,"error":{"code":"LOCK_MISSING","message":"missing or stale axiom.lock (--locked or --offline)","hint":"Resolve the workspace with axiom pkg resolve before locked replay."}}
```

* For `LOCK_MISSING` or `LOCK_STALE`, review the manifest changes. When
  writes and any required downloads are allowed, run `pkg resolve`.
* For `OFFLINE_MISS`, a pin exists. Use `pkg resolve --locked` when network
  access is allowed, then retry the original offline operation.
* For `LOCK_INVALID` or `CHECKSUM_MISMATCH`, investigate the lock or source
  before making changes. For `DEPENDENCY_CONFLICT`, compare constraints.
* For `NATIVE_TRUST_REQUIRED`, stop for approval. Distinguish this from
  `NATIVE_RECIPE_INVALID` and `NATIVE_BUILD_FAILED`.
* For `INVALID_ARGUMENT`, consult JSON help. Other errors can include
  `MANIFEST_MISSING`, `MISSING_DEPENDENCY`, `RESOLUTION_FAILED` and
  `AUDIT_FAILED`. Stop on unknown codes.

Completed `check` and `audit` keep their existing JSON format, a report for
one member or an array for multiple members. Read each report's `passed`
and `violations`. A completed audit with violations exits 2. The presence
of an error object distinguishes an argument error from a completed audit.

## Replay and audit

```sh
axiom pkg resolve project --json
axiom pkg check project --locked --offline --json
axiom build project --locked --offline --target wasi -o demo.wasm
```

* `pkg resolve` also writes a lock for projects with only local dependencies.
  Build and package audit automatically resolve fetched dependencies. Other
  disk source loads use the existing lock and local cache without networking.
* `--locked` requires a matching lock and never rewrites it. A missing cache
  entry may be fetched at the pinned version or commit and must match its
  checksum. `--offline` disables both transports. Combine both options in CI
  after populating the project-local `.axiom/packages` cache.
* The JSON lock records manifest fingerprints and the selected packages'
  sources, versions, Git commits and content checksums. Replay checks the
  dependency tree, including local dependencies. Local checksums exclude
  Git metadata, Axiom cache and lock files, Cargo target directories and
  workspace outputs named `app` or `app.wasm`. A modified cached package
  fails verification. Move the affected cache entry aside, then run
  `axiom pkg resolve project --locked` to restore it from the source.
* A matching lock keeps the selected versions. To request a fresh selection,
  move the lock aside and rerun resolution. Failed resolution leaves the
  prior lock untouched. Keep the cache out of version control.

## Multiple members

A workspace root uses explicit member directories, each with an `axiom.toml`.
Include `"."` to build a package in the root as well.

```toml
[workspace]
members = ["client", "server"]
```

`axiom pkg resolve .` resolves both manifests into one root lock.
`axiom pkg . --json` returns an array of audit reports for multiple members.
`axiom build .` builds every member and writes `app` (or `app.wasm` for
Wasm/WASI) in each member directory. Select an individual member, such as
`axiom build client -o client-demo`, to specify an output or use `--run`.
A member build still checks the shared constraints and uses the root lock.
