# Concurrent edits in semantic sessions

Start both drafts with `begin` before committing either. Use `preview` to
check a combined candidate and `rebase` to keep it as the new draft. A
successful replay validates the combined program before publication. The
usual `expected_head` and `expected_digest` guards still pin a reviewed result.

## Function bodies

Two `replace_body` edits on the same pure function can change separate
immutable bindings, different arms of one unguarded `match`, or opposite
blocks of an `if` expression. For example, given this body

```axiom
{ match flag { true => 1, false => 2 } }
```

one draft can change `1` to `10` while another changes `2` to `20`.
The same rule applies to a branch expression initializing a binding.
The parser identifies the arms and blocks. The merge preserves the original
discriminant, patterns, order and surrounding syntax when combining two
edits to the same expression. Keep that syntax identical in both drafts.

The merge tracks old and new reads through intermediate bindings. An explicit
observation of the changed function, overlapping writes or a dependency
between edited slots still conflicts. Calls, mutable assignments, loops,
guarded arms, effects and failures are outside this automatic body merge.

## Additive declarations

Use these edits in `batch.edits`, or supply the same fields alongside
`"op":"patch"` and a session ID. Names can be module-qualified. The code
must contain exactly one declaration with the matching local name.

```json
{"kind":"add_fn","fn_name":"app::fee","code":"fn fee() -> u64 { 1 }"}
{"kind":"add_struct","name":"app::Point","code":"struct Point { x: u64 }"}
{"kind":"add_enum","name":"Color","code":"enum Color { Red }"}
{"kind":"replace_struct","name":"Point","code":"struct Point { x: u64, y: u64 }"}
{"kind":"replace_enum","name":"Color","code":"enum Color { Red, Green }"}
```

The standalone entry operations `add_fn` and `add_struct` take `session`
and `code`. Independent additions to a module can publish in either order.
The standalone function operation retains its exclusive transaction and
append-sequence checks.

Replay rejects a new call edge between concurrent function additions.
For example, if one draft adds a function calling an imported `fee()`
and another adds a local `fee()`, qualify the imported call before retrying.

Type replacements accept only appended members. Keep all earlier members,
types, visibility and order. If another draft appends `z` to `Point`, its
commit can coexist with the `y` edit. The head's members precede the
replayed suffix. Replay keeps comments on appended members. Ambiguous
comments at the old closing brace can cause a conflict when both drafts
append members. Reusing a member name conflicts. New members must leave
constructors and exhaustive matches valid. Type writes use the key
`type:<path byte length>:<path>:<name>` in changes and history.

Replay checks resolved references before returning a preview, rebasing or
publishing. A draft cannot bind a reference to a declaration introduced by
the other writer. For example, if a function or test constructs an imported
`P`, a concurrent local `struct P` could silently change which destructor
runs. Either commit order produces a conflict for the second writer.
An unrelated declaration can still merge.

Removal, migration and mixed body/declaration edits still require a fresh
base. A body draft can also receive `stale_head` after function additions.
Test-only appends retain their separate replay checks.

## Resolve a conflict

A failed overlapping edit can return these fields inside `error`.

```json
{"code":"conflict","symbol":"pick","change":"updated function pick at tail.match.arm[0]","slot":"tail.match.arm[0]","rebase_base":1}
```

Branch indices start at zero. Member conflicts use slots such as `Point.y`.
For unsupported bodies or structural barriers the slot names the body or
declaration. The suggested base is the latest head revision when the
diagnostic is prepared. Read `head` again before resolving it. Failed
`preview` and `rebase` preserve the draft. A failed `commit` consumes it,
so begin a new session and reapply the intended change to the current source.
