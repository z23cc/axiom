# Check fixes and session normalization

In `axiom check --json`, a member of `tier0_diagnostics` can include a
`quick_fix`. Apply the edit to the exact file and revision that produced
the diagnostic, then check again. For example, the missing ownership
marker in a call may yield this insertion.

```json
{
  "quick_fix": {
    "span": {"line": 1, "col": 10, "start": 9, "end": 9},
    "replacement": "take ",
    "machine_applicable": true
  }
}
```

Replace the half-open UTF-8 byte interval `[start, end)`. Equal offsets
insert before the indicated token. Line and column are one-based lexer
positions. An edit addresses one local diagnostic. Other errors may remain.
When no mechanical edit is available the field is omitted.

The parser offers missing `new`, numeric-limit capitalization, missing
statement semicolons and parentheses for mixed operators. Parentheses
follow Axiom's precedence and associativity, so review the chosen grouping
when intent differs. The checker offers a string-keyed map constructor
when the expected type determines it, explicit `mut` and `take` arguments
and ownership transfer in channel sends. It does not invent an element
type for an unspecified vector or a key type for an unsupported map.

## Old spellings

`axiom check --json` lists spellings that a newer one replaces in
`syntax_warnings`, which is absent when there are none. Each has a stable
`SYNTAX_...` code, its file and place, and a `quick_fix` unless the change
has to be made by hand. `axiom explain <code>` describes a rule.

`axiom fix <file.ax|dir> --syntax` applies these fixes until none is left.
Every edit keeps the syntax tree, the comments and the layout. It proves
nothing and changes no contract. Without `--write` it only reports. The
exit code is 2 if a file does not parse or a place is left.

## Visibility

`axiom fix <dir> --visibility` prepares sources for a language in which
everything is private without `pub`. Name the folder with every program that
uses the modules. Items, methods and struct fields that another module uses
get `pub`, a module at a time, and an unused `pub` on a method or field goes.
Every program keeps its meaning under the rules of today, so a `priv` that
still hides something stays and is listed. Columns, the fields of variants and
the methods of traits follow what they belong to, and `main` needs no `pub`.

The standard library and a package without `main` keep what they offer now.
The report lists files that nothing here uses, and programs with errors, whose
uses are not all known. In the second case the exit code is 2. A build script
with `--export` counts as a use. Without `--write` the command only reports.

## Editing a draft

Pass a top-level boolean `normalize` on `patch`, `batch`, `add_fn` or
`add_test`. The default is false. With normalization enabled the session
repairs syntax and formats only supplied fragments before staging them.
Type and ownership edits remain explicit choices. A batch normalizes all
of its fragments before changing the draft.

```json
{"op":"patch","session":"a","kind":"replace_body","fn_name":"value","code":"{ 1 +% 2 * 3 }","normalize":true}
```

The resulting expression is `1 +% (2 * 3)`. The formatter preserves
comments and source line breaks where possible. A fragment gets up to
32 parse/format attempts. Unsupported syntax or failed validation rejects
the operation. Inspect the draft with `read` before committing.
