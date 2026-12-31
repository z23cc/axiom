# Disk-backed semantic sessions

Send one JSON object per line to `axiom sessions`. For an application whose
entry imports a local module named `prices`, an edit can look like this.

```jsonl
{"op":"open_workspace","root":"./app"}
{"op":"begin","session":"edit"}
{"op":"patch","session":"edit","kind":"replace_body","fn_name":"prices::amount","code":"{ 2 }"}
{"op":"commit","session":"edit","expected_head":0}
{"op":"flush","expected_head":1}
```

Use the revision returned by the successful commit for `expected_head`.
Omitting this guard flushes the current committed head. Drafts stay private.
A successful open reports `entry`, `revision` and `digest`. Flush reports the
revision, digest and sorted relative paths in `written`. A clean flush
returns an empty list. A stale revision returns `stale_head`.

## Loading and editing

Pass a package directory with a manifest entry or a conventional
`src/main.ax`, `main.ax`, `src/lib.ax` or `lib.ax`. The loader follows imports
from that entry and replays an existing lock offline. Resolve missing packages
or stale locks separately with `axiom pkg resolve`. Opening and flushing never
update the manifest or lock.

Local sources use relative paths. Dependency modules, including local path
dependencies, appear under `<dependencies>/` and are read-only. Session edits
reuse the captured import graph and incremental checker. External edits do
not change an active draft. Checkpoints include the frozen graph and source
text. Restoring a checkpoint, including after a session server restart,
creates an in-memory workspace without authority to flush to the original
directory.

## Write guarantees

Flush checks the root manifest and lock, resolves the graph again, and compares
the captured sources before replacing any file. Local source symlinks and
entries outside the root are rejected. On a conflict, preserve the committed
edits with `head` or `checkpoint` and reconcile them in a fresh workspace.

Only changed local files are staged. Each replacement uses a synced temporary
file in the same directory and preserves file permissions. Unix sessions
lock the root directory during publication. Each target is checked again
just before replacement. On a later failure, flush attempts to restore earlier
files and reports any paths it could not restore. A batch is not a crash-atomic
filesystem transaction. Other readers can see intermediate states, and editors
ignoring the lock can race the last check. Avoid concurrent external writes.
