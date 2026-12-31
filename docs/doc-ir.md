# Axiom documentation index

Use `axiom doc FILE_OR_DIR --json` to read API documentation from a file or
workspace. Add `--public-only` to omit private symbols. For the built-in
library, use `axiom doc --stdlib --json`.

```sh
axiom doc examples/devtools.ax --json > index.json
jq '.symbols[] | select(.name == "seats_left") | {path, signature, metadata}' index.json
axiom doc --stdlib --json > stdlib.json
```

On success, stdout contains one JSON object. JSON mode does not write HTML
and cannot be combined with `-o`, `--test` or `--deny-missing-docs`.
See [developer tools](devtools.md) for running examples and building HTML.

## Read an index

Check `schema` before interpreting `symbols`. The
[v1 JSON Schema](schema/axiom.doc.v1.json) uses Draft 2020-12.
`compiler_version` records which compiler produced the index. It can change
without changing the format.

Symbols are sorted by `id`. Use this HTML anchor as a unique key within
one index. Do not assume it is globally unique or survives renaming a
module or declaration. Consumers validating an index from another source
must check ordering and ID uniqueness separately from schema validation.

- `module` and `name` give the module and local name. A declaration's
  `path` is `module::name`. For a method such as `guide::Rect.width`,
  `parent` is `Rect` and `name` is `width`. Other symbols have a null parent.
- `kind` identifies the declaration, such as `fn` or `method`.
  `visibility` is `public` or `private`. Use `signature` for display.
- `source.file` is workspace-relative and can include `..` for sibling
  dependencies. Embedded sources use the virtual `<stdlib>` root. Declaration lines and columns
  start at 1. `docs` contains raw Markdown, including code fences.
- Each entry in `examples` contains the first code line number in the
  source file, the language `axiom` and the code without fences or comment
  prefixes. Raw code preserves hidden setup lines. The optional `mode`
  defaults to `run` and `expected` defaults to null. See [doctest
  modes](devtools.md) before interpreting examples. Extraction runs no code.
- `related` lists IDs in the same index. A declared contract alone provides
  no proof result. By default `verification` is `not_checked`. With
  `axiom doc FILE --json --verify`, inspect each compiler verdict individually
  (`proven`, `proof_failed`, `fallback_sim` or `unchecked`). Missing or ambiguous
  evidence stays `not_checked`. A successful export does not certify all APIs.

## Interpret metadata

`metadata.parameters` and `metadata.fields` contain records with `name`,
`ty` (type text) and `mode`. Explicit `mut` and `take` take precedence.
A read parameter is `borrowed` for a recognized built-in owned container
(`Vec`, `Map`, `StrMap`, `Channel`, `Tensor` or `StrBuf`), including
recognized generic forms, `Secret` or `Tainted` wrappers and unions with
such a member. Other reads are `value`. This classification uses syntax
only, without resolving aliases or inferring drop behavior or lifetimes.
Only public fields appear. Their mode is `value` and typestate fields use
`Variant.field` names.

`returns` contains the return type, including `unit`, or null for
non-callables. `effects` lists declared effects. `type_parameters` lists
generic names and `bounds` contains one string per pair, such as
`T: Trait`. The `requires`, `ensures`, `fails` and `decreases` arrays
contain strings. A bound postcondition retains its binder, for example
`|left| left <= available`.

## Version rules

Readers supporting only `axiom.doc.v1` should reject other schema tags
and ignore unknown fields at every level. Writers can add optional fields
within v1. Existing fields remain required, including nullable fields
and empty arrays. Incompatible changes such as removing a field, changing
its type or changing its meaning require a new major schema tag.
