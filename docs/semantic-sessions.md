# Semantic sessions

Run `axiom sessions` and keep the process open. Send one JSON object per line
on stdin and read one reply per line from stdout, in order. Escape newlines
inside strings as `\n`. The process holds one module in memory. It takes
inline source without imports, does not write source files, and forgets all state
on exit. Save the `source` returned by `head` if you need the committed text.

## Try two edits

```sh
axiom sessions <<'NDJSON'
{"op":"open","source":"module demo\nfn f() -> u64 { 1 }\n"}
{"op":"begin","session":"a"}
{"op":"begin","session":"b"}
{"op":"patch","session":"a","kind":"replace_body","fn_name":"f","code":"{ 2 }"}
{"op":"patch","session":"b","kind":"replace_body","fn_name":"f","code":"{ 3 }"}
{"op":"read","session":"b"}
{"op":"commit","session":"a"}
{"op":"commit","session":"b"}
{"op":"head","name":"f"}
NDJSON
```

Both sessions start at revision 0. The private `read` shows `{ 3 }` in
session `b`. Session `a` publishes revision 1. The second commit fails with
`error.code` equal to `conflict` and `error.symbol` equal to `f`. The final
`head` shows `{ 2 }` and reports `revision` and `version` both equal to 1.

## Requests

Every success includes `"ok":true`. The table lists the other fields in
each reply. Use string values for all request fields. Choose a nonblank
`session` name unique among active sessions. You can reuse it after the
session ends.

| `op` | Other request fields | Additional success fields |
| --- | --- | --- |
| `open` | `source` containing a valid module | `revision` (initially 0) |
| `begin` | `session` | `base_revision` of this session's snapshot |
| `patch` | `session`, `kind`, `fn_name`, `code`, and `hole_id` for `fill_hole` | None |
| `observe` | `session`, `name` of a top-level function to pin | None |
| `read` | `session` | `base_revision` and private `source` including staged edits |
| `commit` | `session` | Published `revision` |
| `abort` | `session` | None |
| `head` | Optional `name` | Current committed `revision` and `source`. With `name`, also `version` (last revision that wrote the top-level function, even with identical text, or `null` if unknown) |

A `replace_body` patch supplies a complete block including braces. A
`fill_hole` patch supplies an expression and the hole identifier without
the leading `?`. For example, to fill `?answer` in `f`, send this request
in an active session.

```json
{"op":"patch","session":"a","kind":"fill_hole","fn_name":"f","hole_id":"answer","code":"42"}
```

A session keeps its starting snapshot as other sessions commit. Reading
the private source does not pin every symbol. If an edit depends on the
value of another symbol, send `{"op":"observe","session":"a","name":"g"}`
for that symbol. A concurrent change to the observed symbol can then
cause a conflict even if the edits target different functions.

## Errors and retries

```json
{"ok":false,"error":{"code":"unknown_session","message":"no active session with this name"}}
```

Branch on `error.code`. The message is for people.

- `invalid_request` covers malformed JSON, unknown operations or patch kinds,
  unexpected fields and missing required fields.
- `not_open`, `invalid_source` and `already_open` concern workspace setup.
  You can retry a failed initial `open`. A second successful open would
  replace existing state, so the process rejects it.
- `duplicate_session` and `unknown_session` indicate a name already in use
  or no longer active.
- `rejected` reports a failed patch, observation or commit check. A failed
  patch or observation leaves the session open.
- `empty` indicates a commit without edits. `conflict` identifies the
  conflicting symbol in `error.symbol`. `foreign` indicates a transaction
  belonging to another workspace and should never occur on this stream.

**A valid commit request consumes the active session even on failure.**
Keep a copy of desired edits before committing. After a conflict, read
`head`, begin a fresh session, reconsider the edits against the new source
and repeat any observations before retrying. Use `abort` to discard a
session without publishing.
