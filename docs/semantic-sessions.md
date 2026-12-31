# Semantic sessions

Run `axiom sessions` and keep the process open. Send one JSON object per line
on stdin and read one reply per line from stdout, in order. Escape newlines
inside strings as `\n`. The process holds one workspace in memory. It accepts
a single inline module, a fixed collection of source files or a disk workspace.
For a [disk workspace](infra-disk.md), use `open_workspace` with `root`.
Edits stay private until `commit`. Only an explicit `flush` writes the
published revision to the working tree. By default the server forgets all
state on exit. Use `checkpoint` to keep the committed
text together with its revision and function versions.

For a short edit loop, call [`edit_and_verify`](infra-verify.md) to normalize a
batch, check the linked candidate and run affected tests. A failed operation
retains the current draft. Pass its successful revision and digest to
`commit`. For unattended work, review [commit policies](infra-gate.md) and
[virtual test execution](infra-sandbox.md) before granting test permission.

## Keep committed work across restarts

On Unix, give the server a dedicated, existing private directory on a
local filesystem. Keep the same path for subsequent launches.

```sh
state=$(mktemp -d /tmp/ax-state.XXXXXX)
echo "$state"
axiom sessions --state-dir "$state"
```

This temporary path is for trying the feature. For long-lived work, use a
directory with mode 0700 outside temporary storage. Add `--socket <path>`
to share the service. Only one server can own a directory at a time.
Keep it private and do not move it or edit its contents while in use.

On first use, send `open` or `restore`. On restart the server validates
`checkpoint.json`, recompiles the workspace and resumes its revision and
function versions. Start with `head`. A corrupt checkpoint stops startup.
The server never restores drafts, observations or the proof cache.

Each successful initialization or commit replaces the full checkpoint
before acknowledging the request. The server syncs a temporary file,
renames it over the checkpoint and syncs the directory. Reads of the head
can wait for that write. This keeps only the latest revision. Maintain
separate backups if you need history.

An interrupted write can leave a private `.checkpoint-<pid>-<id>.tmp`
file containing source text. Recovery ignores these files. With the
server stopped, inspect and remove only confirmed leftovers to reclaim
space. Keep `checkpoint.json` intact.

A save failure returns `storage_error` and leaves the in-memory head
unchanged. A failed commit still consumes its session. If the directory
sync fails after replacement, the new file may already be visible and the
server refuses further saves until restarted. After an interrupted reply
or an uncertain save, restart if needed and inspect `head` before retrying.
A commit can survive even if the client never received its reply.

## Connect multiple local agents

On Unix, start one foreground server in a private directory. Use a short
socket path to fit your platform's limit.

```sh
dir=$(mktemp -d /tmp/ax.XXXXXX)
echo "$dir/s"
axiom sessions --socket "$dir/s"
```

In another terminal, pass the printed socket path to this Python example.
Run it against a fresh server.

```python
import json, socket, sys

def connect():
    sock = socket.socket(socket.AF_UNIX)
    sock.connect(sys.argv[1])
    return sock.makefile("rwb")

def call(stream, op, **args):
    stream.write(json.dumps(dict(op=op, **args)).encode() + b"\n")
    stream.flush()
    reply = json.loads(stream.readline())
    assert reply["ok"], reply
    return reply

with connect() as a, connect() as b:
    call(a, "open", source="module demo\nfn f() -> u64 { 1 }\n")
    for client in (a, b):
        call(client, "begin", session="local")
    call(a, "patch", session="local", kind="replace_body", fn_name="f", code="{ 2 }")
    call(a, "commit", session="local")
    assert "{ 1 }" in call(b, "read", session="local")["source"]
    assert call(b, "head")["revision"] == 1
```

The first successful `open` or `restore` initializes the shared workspace.
Other initializers get `already_open`. Each connection owns its session
names and drafts. Disconnecting drops those drafts. A commit can finish
even if its response is lost. Reconnect and inspect `head` and `changes`
before retrying. In memory-only mode, save a checkpoint before stopping the server.

Only same-user peers are accepted. Any accepted peer can read and update
the shared head. Use trusted clients. The server allows 32 concurrent
connections, closes excess connections and limits input lines to 64 MiB.
A blocked write times out after 10 seconds. This service is separate from
the execution daemon.

## Connect an MCP client

Run one [stdio bridge](../examples/semantic_mcp.py) per trusted agent on
Unix. Start the socket service and initialize the workspace separately.
Set the MCP command to `python3` and pass two arguments, the absolute path
to `examples/semantic_mcp.py` and the socket path. The bridge connects once.
It exposes the session operations below as tools with the same names and
arguments except for `op`. Initialization, checkpoint and restore stay with
the operator. The bridge
is separate from the compiler's `axiom mcp`.

Start with `begin`, discover names with `symbols`, then read and pin a
function with `symbol`. After a `patch`, inspect callers with `impact`, use `preview` or `test` and pass
the two guards plus a fresh `commit_id` to `commit`. Check `success` on test
results even if the tool call succeeded. On `connection_lost`, restart
the bridge and check `receipt` before retrying. The bridge never silently
reconnects or repeats a write.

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

## Edit an imported module

Send these lines to a fresh process. The two edits publish together.
The entry imports a file by path and gives it an alias. Patch targets use
the declared module name, so `rates::fee` identifies the function regardless
of its import alias.

```jsonl
{"op":"open","entry":"app.ax","files":{"app.ax":"module app\nimport pricing as p;\nfn total() -> u64 { p::fee() }","pricing.ax":"module rates\npub fn fee() -> u64 { 1 }"}}
{"op":"begin","session":"one"}
{"op":"patch","session":"one","kind":"replace_body","fn_name":"rates::fee","code":"{ 2 }"}
{"op":"patch","session":"one","kind":"replace_body","fn_name":"total","code":"{ p::fee() + 1 }"}
{"op":"commit","session":"one"}
{"op":"head","name":"app::total"}
```

Supply canonical relative `.ax` paths with slash separators. Every supplied
file must be reachable from the entry. Resolution uses these files and
embedded standard library modules, with no disk fallback or package
manifests. The standard library is read-only. Only entry functions allow a
bare name. The same rule applies to `observe` and `head.name`.

Each patch or batch must pass in its private draft. A commit publishes all edits in
one revision, including changes across files. The verifier always starts
at the same entry so it sees callers of changed dependencies. Callers in
other projects are outside this guarantee.

## Change two functions under one contract

Suppose a contract requires two allocations to add up to ten. Changing
either one alone would break the contract. Submit their new bodies in
one batch so the verifier sees the final combination.

```jsonl
{"op":"open","entry":"main.ax","files":{"main.ax":"module app\nimport parts;\nfn local() -> u64 { 4 }\nfn total() -> u64 ensures |r| { r == 10 } { local() + parts::other() }","parts.ax":"module parts\npub fn other() -> u64 { 6 }"}}
{"op":"begin","session":"swap"}
{"op":"batch","session":"swap","edits":[{"fn_name":"local","code":"{ 6 }"},{"fn_name":"parts::other","code":"{ 4 }"}]}
{"op":"commit","session":"swap"}
{"op":"head"}
```

A batch contains one or more body replacements or declaration edits. Each target may occur
once, including through different spellings of the entry function.
A failed batch leaves prior draft edits and observations intact.
Accepted edits remain private until commit. A body batch can merge with
independent edits as described [below](#merge-independent-body-edits).
A conflict at any target rejects the whole batch.

## Add or remove functions and tests

Use a complete declaration for an addition. The declared name must match
the request. A removal has no `code` field. This example adds a helper
and a test, then removes both in one checked batch.

```jsonl
{"op":"open","source":"module app\nfn keep() -> u64 { 1 }\n"}
{"op":"begin","session":"a"}
{"op":"patch","session":"a","kind":"add_fn","fn_name":"two","code":"fn two() -> u64 { 2 }"}
{"op":"patch","session":"a","kind":"add_test","test_name":"pair","code":"test \"pair\" { assert(two() == 2); }"}
{"op":"commit","session":"a"}
{"op":"begin","session":"b"}
{"op":"batch","session":"b","edits":[{"kind":"remove_fn","fn_name":"two"},{"kind":"remove_test","test_name":"pair"}]}
{"op":"commit","session":"b"}
```

Use `fn_name:"rates::fee"` for a function in module `rates`. Tests use
`test_name` and an optional workspace-relative `path` (default entry).
Removal requires a unique match and deletes the declaration from its first
token through its last, including any internal comments. A draft allows
one declaration edit per target. Batch elements for declarations have the
same fields as a patch with `op` and `session` omitted. Mix them with
`{"fn_name":"keep","code":"{ two() }"}` to update callers atomically.

A draft containing only `kind: "add_test"` declarations can replay after
independent test additions and function body writes. This includes batches
and tests in imported files. Replay checks the combined program and rejects
duplicate test names. Concurrent writes to the same explicit test key
return `conflict`. Observations and parent guards still apply.

[Additive declarations](infra-merge.md) can also replay when the changes
are independent. Removals, migrations and mixed declaration and body edits
still require a fresh base. On a conflict inspect `error.change`, `error.slot`
and `error.rebase_base` before starting again.
The `changes` feed includes removed function names and uses
`test:<path byte length>:<path>:<test name>` for test edits. Read `head` to
check which declarations still exist. Adding a test does not execute it.

## Requests

Every success includes `"ok":true`. The table lists the other fields in
each reply. Supply `files` as a path-to-source object and `edits` as an array
of objects. Choose a nonblank
`session` name unique among active sessions. You can reuse it after the
session ends.

| `op` | Other request fields | Additional success fields |
| --- | --- | --- |
| `open` | `source` containing a module without imports, or both `entry` and `files` | `revision` (initially 0) |
| `open_workspace` | `root` directory | `entry`, `revision`, `digest` |
| `flush` | Optional `expected_head` | `written`, `revision`, `digest` |
| `edit_and_verify` | `session`, `edits`, requires test permission | `cache_hits`, `tests`, `head_revision`, `digest` |
| `add_struct` | `session`, `code` | `cache_hits` |
| `checkpoint` | None | `checkpoint` object for the published revision |
| `restore_body` | `session`, `name`, `checkpoint` | Stage one historical body and return `cache_hits` |
| `restore` | `checkpoint` object, before opening a workspace | Restored `revision` and content `digest` |
| `begin` | `session` | `base_revision` of this session's snapshot |
| `patch` | `session`, `kind`, and the fields for that edit (see declaration and body examples) | `cache_hits` for this draft check |
| `batch` | `session` and `edits` containing body replacements or declaration edits | `cache_hits` for the combined draft |
| `add_fn` | `session`, `code` containing one new function | `cache_hits` for the checked entry addition |
| `add_test` | `session`, `code` containing one named test | `cache_hits` for this draft check |
| `symbols` | `session` | Sorted canonical function names in `symbols` and `base_revision` |
| `plan_add_param` | `session`, `name`, `new_name`, `param`, `default_value` | Plan a rename with one extra trailing u64 argument |
| `plan_rename` | `session`, `name`, `new_name` | Generate and validate a rename without changing the draft |
| `migrate_fn` | `session`, `name`, `symbol_id`, `code`, `callers` | Stage a renamed function and caller bodies together |
| `dependents` | `session`, `name` | Direct and transitive callers of one function in the draft |
| `impact` | `session` | `base_revision`, `writes`, `direct_callers`, `transitive_callers`, `proofs` and `conservative` |
| `symbol` | `session`, `name` | Draft declaration `code`, canonical `name`, source `path`, `symbol_id`, base `version` and `base_revision` |
| `observe_transitive` | `session`, `name` | Sorted canonical function names in `observed` |
| `observe` | `session`, `name` of a top-level function to pin | None |
| `read` | `session` | `base_revision` and private entry `source` and `files` including staged edits |
| `rebase` | `session` | Updated private `base_revision`, `source`, `files` and `cache_hits` |
| `test` | `session` with server flag `--allow-tests` | Test results, candidate `digest` and `head_revision` |
| `preview` | `session` | Candidate `revision`, `entry`, `source`, `files`, `digest` and the captured `head_revision` |
| `commit` | `session`, optional unsigned integer `expected_head` and optional `expected_digest`, optional `commit_id` with both guards | Published `revision` and `digest` |
| `receipt` | `commit_id` | Original publication `revision` and `digest` |
| `abort` | `session` | None |
| `history` | Optional unsigned `since` and `limit` (1–128, default 32) | One page of committed revisions, oldest first |
| `changes` | `since` as an unsigned integer | Current `revision`, `digest` and `changes` since that revision |
| `head` | Optional `name` | Committed `revision`, `entry`, entry `source`, `files` and content `digest`. With `name`, also `version` (last revision that wrote the top-level function, even with identical text, or `null` if unknown) |

A `replace_body` patch supplies a complete block including braces. A
`fill_hole` patch supplies an expression and the hole identifier without
the leading `?`. For example, to fill `?answer` in `f`, send this request
in an active session.

```json
{"op":"patch","session":"a","kind":"fill_hole","fn_name":"f","hole_id":"answer","code":"42"}
```

To introduce a function, use a fresh draft and send
`{"op":"add_fn","session":"a","code":"fn twice(x: u64) -> u64 { x +% x }"}`.
The function must be the only edit in that transaction. It appears in
`symbols` immediately. Its draft `version` and `symbol_id` are `null` until publication.

Within a workspace lineage, `symbol_id` survives edits, reindexing and
checkpoint recovery. Removing a function and adding it again gives it
a new ID. The ID hashes its path, canonical key and creation revision
(initial and legacy functions use zero). Separate workspaces can share
IDs. Use versions to detect writes.

Use `axiom_session_add_fn` on the native MCP server or `add_fn` on the
Python bridge. Both accept `session` and `code`. Use `patch` with
`kind: "add_fn"` for a declaration within a larger edit.

Multiple standalone `add_fn` drafts can start on the same revision.
If all intervening commits are standalone entry additions, the server
checks each new name against the identifiers in the other declarations
in both directions. This includes expressions in interpolated strings.
A local variable can conservatively block replay. The server re-links
the combined program and checks it with a fresh verification cache.

The same function name returns `conflict`. An identifier overlap or an
intervening body edit or test addition requires a new base (`stale_head`).
An explicit `expected_head` always requires that exact parent. Drafts
using `patch` or `batch` to change the function namespace retain their
structural conflict rules. To add a function and then edit a caller,
commit the addition first and begin a new draft, or use one atomic batch.

Append a test to the entry module with
`{"op":"add_test","session":"a","code":"test \"fee\" { assert(fee() == 2); }"}`.
The name must be unique across the linked suite, including on replay.
The server runs the new test on commit only with `--require-tests`.
Test-only commits advance the revision and digest but leave function
versions unchanged. The `changes` list can therefore be empty even if
the revision advanced.

A session keeps its starting snapshot as other sessions commit. Reading
the private source does not pin every symbol. If an edit depends on the
value of another symbol, send `{"op":"observe","session":"a","name":"g"}`
for that symbol. A concurrent change to the observed symbol can then
cause a conflict even if the edits target different functions.

Use `{"op":"symbols","session":"a"}` to discover editable functions without
pinning their implementations. Use `{"op":"symbol","session":"a","name":"g"}`
to read one declaration from the current draft and observe it in one request.
The version describes the base even when the draft contains private edits.
A failed lookup adds no observation. Reading a function this way pins the
whole function, including when filling different holes.

To include helpers automatically, request
`{"op":"observe_transitive","session":"a","name":"g"}`. This pins the
root and the editable functions reached through compiler item references
in the **current draft**. Import aliases resolve to declared module names.
The returned list describes this observation. Earlier observations remain
active. Repeat after edits that introduce new dependencies.

The [dependency graph](infra-reads.md) resolves references in the declaring
module. A string literal containing `main` or a module called `main` does
not by itself observe `main()`. Method dispatch can still include several
possible implementations. Use explicit observations for assumptions the
compiler cannot infer.

## Find callers before changing an interface

Start a draft and send `{"op":"dependents","session":"a","name":"rates::fee"}`.
Use the declared module name even when callers import it under an alias.
The reply includes the canonical name, path, base revision, function version
and identity. `direct_callers` lists immediate references and
`transitive_callers` includes both direct and indirect references. Both
lists exclude the requested function and contain editable functions only.

This conservative query follows compiler references through intermediate
items. Calls in contracts count as references. It covers the current
entry and its reachable modules. Consumers in other workspaces are outside
that graph. Query again after editing. The query does not pin reads, change
the draft or require a pending edit.

## Plan a cross-module rename

Use `axiom_session_plan_rename` on native MCP or `plan_rename` on the
Python bridge. Use an unedited session to request a local replacement name. For example,
after opening the two files and beginning session `a` in the example below,
run this instead of manually writing the new declaration and caller bodies.

```python
plan = call(client, "plan_rename", session="a", name="rates::fee", new_name="charge")
for edit in plan["callers"]:
    print(edit["fn_name"], edit["code"])
print(plan["code"])
# After reviewing the plan, pass only the migration fields.
args = {k: plan[k] for k in ("name", "symbol_id", "code", "callers")}
call(client, "migrate_fn", session="a", **args)
preview = call(client, "preview", session="a")
assert (preview["head_revision"], preview["digest"]) == (plan["base_revision"], plan["digest"])
call(client, "commit", session="a", expected_head=plan["base_revision"],
     expected_digest=plan["digest"], commit_id="rename-fee")
```

The planner uses editor name resolution on the session files and validates
the generated migration on a private copy of the session base. Planning
does not pin reads, stage changes, run business tests or publish a revision.
The sorted caller list contains only rewritten function bodies. Comments,
ordinary strings and indirect callers need no edits. The declaration keeps
its signature apart from the name. Use a local identifier for `new_name`
and keep the same type-style or value-style spelling.

The migration limits below apply. Ambiguous bindings, a direct use in a
test or a contract that would need rewriting can prevent a plan. A plan
belongs to its base. After another publication, start a new session,
regenerate and review the new result before committing.

## Plan a trailing parameter

Use `axiom_session_plan_add_param` on native MCP or `plan_add_param` through
the Python bridge or sessions protocol. Start with an unedited session.
The planner adds one parameter without
changing the order or number of evaluations of its existing arguments.
For the same pricing workspace, replace the `plan_rename` call above with

```python
plan = call(client, "plan_add_param", session="a", name="rates::fee",
            new_name="charge", param="discount", default_value=3)
```

The proposed declaration is `pub fn charge(discount: u64) -> u64 { 10 }`.
The caller becomes `{ p::charge(3) }`. The planner leaves the calculation
unchanged. The number is a literal added to each existing call, so future
callers must also provide the argument. Review the generated declaration
and caller bodies, then use the same migration and preview steps. If you
edit the proposal to use the parameter, review and test the new preview
and commit with its digest.

Supply a JSON integer from 0 through 18446744073709551615. The parameter
must be a fresh identifier in the original declaration. Only direct calls
with parentheses are supported, including nested calls. Generic targets,
function values, calls inside string interpolation and changes to existing
explicit contracts are outside this operation. The ordinary migration
checks still apply. Planning leaves the draft and read set untouched.

## Migrate a function and its callers together

Start with an unedited draft. On native MCP, call `axiom_session_dependents`
then `axiom_session_migrate_fn`. On the Python bridge, use `dependents` and
`migrate_fn` with the same arguments. Keep both calls on one connection.

The example uses the socket helpers above with a fresh
server running with `--require-tests` and trusted code.

```python
with connect() as client:
    call(client, "open", entry="main.ax", files={
        "main.ax": 'module app\nimport prices as p;\nfn total() -> u64 { p::fee() }\ntest "amount" { assert(total() == 10); }\n',
        "prices.ax": "module rates\npub fn fee() -> u64 { 10 }\n",
    })
    call(client, "begin", session="a")
    info = call(client, "dependents", session="a", name="rates::fee")
    assert "total" in info["direct_callers"]
    call(client, "migrate_fn", session="a", name=info["name"],
         symbol_id=info["symbol_id"], code="pub fn charge(n: u64) -> u64 { n }",
         callers=[{"fn_name": "total", "code": "{ p::charge(10) }"}])
    candidate = call(client, "preview", session="a")
    result = call(client, "commit", session="a", expected_head=candidate["head_revision"],
                  expected_digest=candidate["digest"], commit_id="pricing-v2")
    assert result["revision"] == 1 and result["digest"] == candidate["digest"]
```

Supply the complete new declaration in the same module and each caller
body that needs editing. Send `callers: []` when none need changes. No calls
are rewritten automatically. A test that still calls the old name blocks
migration. To avoid silently changing name resolution, the new identifier
must be absent from the original workspace and the old identifier must
disappear from the candidate. Even unrelated local names can block a change.

Preserve visibility, tier, capabilities and failures. A function with explicit
requires, ensures or decreases clauses must also keep its signature and
clauses. The entire linked program passes through the usual contract checks
before any edit takes effect. A rejected migration leaves the draft intact.

The symbol ID identifies the declaration across body edits. Read it in this
session and check the preview before committing. Any intervening publication
requires a fresh draft. History records the old function's removal, a new
identity for its replacement and the caller writes at one revision.

## Inspect a private draft's impact

Send `{"op":"impact","session":"a"}` after staging edits, or call
`axiom_session_impact` on the native MCP server. For example,
changing a contracted fee function while preserving its contract can return
the following result when `total` calls `fee`.

```json
{
  "ok": true,
  "base_revision": 0,
  "writes": ["fee"],
  "conservative": true,
  "direct_callers": ["total"],
  "transitive_callers": ["total"],
  "proofs": {
    "fee": {"before":"PROVEN","after":"PROVEN","inputs_changed":true},
    "total": {"before":"PROVEN","after":"PROVEN","inputs_changed":false}
  }
}
```

The three lists use sorted, unique canonical names. `writes` includes every
function written by this transaction, even if later edits restored its body.
An empty or test-only draft has empty lists and an empty `proofs` object.
The caller lists exclude all writes. Direct callers reference a write in one
step. Transitive callers include direct callers and all further workspace
functions reached by following references backwards through the draft.

`conservative` is always true. This uses the same compiler item references
as `observe_transitive`, including references through non-function items.
References in contracts and types can introduce edges. The lists
describe possible dependencies within the linked workspace. They cannot
predict runtime calls, external consumers, test coverage or cache misses.

`proofs` covers writes and callers. `before` and `after` are Tier 1 statuses
for the base and draft respectively (`PROVEN`, `UNCHECKED`, `FALLBACK_SIM`
or `PROOF_FAILED`). A missing result is `null`, including the base of a new
function or the draft result of a removed function. `UNCHECKED` supplies no proof. `inputs_changed` compares verifier
cache keys, including whether a key is present. A changed key can still
produce the same status. The query checks both versions using private cache
copies and may invoke the solver for uncached results.

The query leaves observations, draft, caches and publication state untouched.
It uses the session's own base even if another writer has committed. Use
`rebase` to refresh that base, `observe` to pin assumptions, and `preview`
with commit guards to review the candidate for publication.

Sessions share the verified program and its proof cache for each base.
An accepted edit gives the draft its own pair. A rejected edit keeps the
previous pair intact. Replaying against a newer head starts from that
head's program, so changes to an imported helper are visible after rebase.
Keeping drafts open retains their linked programs in memory. Drafts share
the unlinked syntax tree and text of each unchanged module with their
predecessor when the declared name, path and file contents match. The
loader still resolves imports and builds a fresh linked program on every
edit. Rename planning and scope checks can allocate temporary copies. Checkpoints
store source and metadata only. Restoring one rebuilds the program and proofs.

## Recover one function without rolling back its callers

Save the `checkpoint` field from a trusted checkpoint response outside
the service. The history feed contains metadata only. Use the socket
helpers above on a fresh server to undo a change to `f` and keep `g`.

```python
with connect() as client:
    call(client, "open", source="module demo\nfn f() -> u64 { 1 }\nfn g() -> u64 { 0 }\n")
    saved = call(client, "checkpoint")["checkpoint"]
    call(client, "begin", session="edit")
    for name in ("f", "g"):
        call(client, "patch", session="edit", kind="replace_body", fn_name=name, code="{ 2 }")
    call(client, "commit", session="edit")
    call(client, "begin", session="repair")
    call(client, "restore_body", session="repair", name="f", checkpoint=saved)
    candidate = call(client, "preview", session="repair")
    call(client, "commit", session="repair", expected_head=candidate["head_revision"],
         expected_digest=candidate["digest"])
    head = call(client, "head")
    assert head["revision"] == 2 and "f() -> u64 { 1 }" in head["source"]
    assert "g() -> u64 { 2 }" in head["source"]
```

Use an earlier revision from the same workspace lineage. The service
revalidates the checkpoint and checks identity and declaration compatibility.
IDs and checksums cannot establish provenance. Supply only trusted
checkpoints, which include all source files and may be large.

The recovered body goes through ordinary patch verification in the current
draft. Other edits remain in place. A rejection preserves the draft.
Publication creates a new revision and can conflict with another writer.
Run tests on the combined candidate before committing when behavior depends
on contracts the compiler cannot check.

## Follow individual publications

Send `{"op":"history","limit":16}` to start at the oldest retained parent.
Pass the returned `next_since` as `since` for the next page. A page reads one
snapshot. Its `head_revision` can advance between calls. When `has_more` is
false, save the cursor to check for subsequent publications.

Each entry contains `revision`, `parent_digest`, `digest` and sorted `writes`.
A write includes `symbol`, `path`, `action` (`add`, `write` or `remove`) and
`symbol_id`. Removal records the previous function ID. Tests use
`test:<path byte length>:<path>:<test name>` and a null ID. Same-text writes
appear even when the digest stays unchanged. Previews, failed publications
and retries answered from a receipt add no entries.

A checkpoint retains at most 128 entries, without historical source.
The exclusive lower bound `floor` is the head revision minus the entry count.
Older checkpoints without history start at their restored head. A cursor
below the floor returns `history_pruned` with `error.floor`. Refresh from
`head` if you need the complete state. A future cursor returns
`invalid_revision`. Receipt lookup remains independent of history retention.

## Find affected functions without downloading source

After the allocation swap above, send `{"op":"changes","since":0}`.
The `changes` field lists the two writes in canonical symbol order.

```json
[
  {"symbol":"local","path":"main.ax","revision":1},
  {"symbol":"parts::other","path":"parts.ax","revision":1}
]
```

Save the returned revision as the next `since` value for this workspace.
The lower bound is exclusive. A query at the current head returns an empty
array. A future revision returns `invalid_revision`. Only reuse a revision with the same workspace history. A fresh `open`
starts at zero, even when given the same source.

Each function appears at most once with its latest write revision, even
if the original text was restored. Drafts and previews are private.
This query does not enumerate callers, cache invalidations or intermediate
versions of a function.

## Resume in another process

Send `{"op":"checkpoint"}` and keep the `checkpoint` object from the
response in client storage. Send it in a `restore` request to a fresh
process. For example, this Python client saves the object in memory across
two separate invocations.

```python
import json
import subprocess

def run(*requests):
    lines = "".join(json.dumps(request) + "\n" for request in requests)
    out = subprocess.check_output(["axiom", "sessions"], input=lines, text=True)
    replies = [json.loads(line) for line in out.splitlines()]
    assert len(replies) == len(requests) and all(r["ok"] for r in replies), replies
    return replies

first = run(
    {"op": "open", "source": "module demo\nfn f() -> u64 { 1 }"},
    {"op": "begin", "session": "a"},
    {"op": "patch", "session": "a", "kind": "replace_body", "fn_name": "f", "code": "{ 2 }"},
    {"op": "commit", "session": "a"},
    {"op": "checkpoint"},
)
restored, head = run(
    {"op": "restore", "checkpoint": first[-1]["checkpoint"]},
    {"op": "head", "name": "f"},
)
assert restored["digest"] == first[-2]["digest"]
assert head["version"] == head["revision"] == 1
```

Only the committed head is captured. Drafts, observations, earlier source
versions and verifier caches stay out of the checkpoint. Restore validates
the format, checksum and version metadata and checks the source again.
A failed restore returns `invalid_checkpoint` and leaves the process ready
to retry. An open workspace rejects replacement with `already_open`.

The checksum detects accidental corruption. Anyone who controls the
checkpoint can replace its metadata and recompute the checksum. Use a
trusted storage location for history you rely on. Separate processes
restored from the same checkpoint evolve independently. Refresh the head
and begin new transactions after restoring.

## Review before publishing

To keep editing while other agents publish, send
`{"op":"rebase","session":"review"}` after a successful patch. This
replays the draft against one captured head and checks the combination.
On success, subsequent reads and edits include compatible changes from
that head. Observations and writes stay pinned. On failure, the old
draft, its base revision and its cache stay intact. Neither outcome
publishes anything. A concurrent commit can advance the head again, so
preview the final draft before a guarded commit.

`read` shows the private draft on its current base. `preview` checks
the edits against the latest head it captures, including compatible changes
from other sessions. It leaves both the draft and the head untouched, even
on failure. The returned `revision` is prospective.

```jsonl
{"op":"open","source":"module demo\nfn f() -> u64 { 1 }"}
{"op":"begin","session":"review"}
{"op":"patch","session":"review","kind":"replace_body","fn_name":"f","code":"{ 2 }"}
{"op":"preview","session":"review"}
{"op":"commit","session":"review","expected_head":0,"expected_digest":"5eb6415610775da51c202b9cb98d432e28c204367ef0aa169338381c55d554a3"}
```

Copy the preview's `head_revision` into `expected_head` and its `digest`
into `expected_digest`. Review or test the preview's `files` before sending
the commit. The server compares the final candidate to that digest before
saving or publishing it. This covers all source files, including edits
made in the same draft after preview. It does not attest to test results.

Using only `expected_head` pins the shared revision and allows further
edits to the private draft. Omitting both guards permits automatic replay.
A digest requires a revision and exactly 64 lowercase hexadecimal digits.
Malformed guards return `invalid_request` and leave the session available.

### Test the candidate on the server

Start `axiom sessions --allow-tests` on Unix, optionally with the socket
and persistence flags. Enable this only for trusted code and clients.
Each test request runs in a fresh worker process with a scratch working
directory. The worker can still access host resources, including absolute
paths and the network by default. Add [`--sandbox`](infra-sandbox.md) to
route supported operations through the deterministic interpreter. The
compiler and session server still run on the host.

After staging edits, send `{"op":"test","session":"review"}`. The server
previews the combined candidate, including compatible concurrent updates.
The request leaves the draft and head unchanged. Check **both** `ok`
and `success`. A completed run returns `ok: true`, `total`, arrays of
`passed`, `failures` and `empty`, and `success`. Success requires at
least one test, no failures and no tests without checks. When successful,
use the returned `head_revision` and `digest` as the two commit guards.
A changed head requires testing a new candidate. The service still permits
ordinary commits without tests.

After initialization the default service rejects execution with `tests_disabled`. A worker
error yields `test_error`. Preview errors have the same meaning as for
`preview`.

### Require a passing suite for every commit

On Unix, start `axiom sessions --require-tests` for trusted code and
clients. This enables explicit test requests and also runs the suite on
the combined candidate of every commit, even if the client never requested
a test. A failed check, a test without checks, or a suite with no tests
returns `tests_failed`. Worker errors return `test_error`. Both leave the
published revision unchanged and consume the committing session.

Unguarded commits queue before choosing a parent and take turns testing
and publishing. Readers and commits with an explicit parent can proceed
during a test. The server publishes only the candidate it tested.
If a guarded commit wins while the tests run, even an unguarded commit
returns `stale_head`. Start a new transaction to test the new combination.
This policy applies to every connection on that server. Specify the flag
again on restart. Opening or restoring a baseline does not execute its
tests. Tests can access host resources, so keep them safe to run repeatedly.

### Test a preview from a local client

Use the Python `connect` and `call` helpers from the socket example above
with a fresh server. This example runs a trusted two-file project in a
separate process. The temporary directory separates source files. It does
not restrict the program's access to the filesystem or network. Use a
sandbox for untrusted code.

```python
from pathlib import Path
import subprocess
import tempfile

def test_and_commit(client, amount):
    call(client, "begin", session="edit")
    call(client, "patch", session="edit", kind="replace_body",
         fn_name="fee::amount", code="{ %d }" % amount)
    preview = call(client, "preview", session="edit")
    with tempfile.TemporaryDirectory() as directory:
        files = preview["files"]
        if set(files) != {"main.ax", "fee.ax"} or preview["entry"] != "main.ax":
            raise ValueError("unexpected project layout")
        for name, text in files.items():
            (Path(directory) / name).write_bytes(text.encode())
        result = subprocess.run(["axiom", "test", "main.ax"], cwd=directory, timeout=30)
    if result.returncode:
        call(client, "abort", session="edit")
        return False
    call(client, "commit", session="edit", expected_head=preview["head_revision"],
         expected_digest=preview["digest"])
    return True

with connect() as client:
    call(client, "open", entry="main.ax", files={
        "main.ax": 'module app\nimport fee;\nfn total() -> u64 { fee::amount() }\n'
                   'test "approved fee" { assert(total() == 12); }\n',
        "fee.ax": "module fee\npub fn amount() -> u64 { 10 }\n",
    })
    for amount in (11, 12):
        print(amount, test_and_commit(client, amount))
```

The first test intentionally fails. The second succeeds and publishes
revision 1. The client enforces the test policy. Other clients can still
use ordinary commits.

## Export a published revision for Git review

Use [semantic_git.py](../examples/semantic_git.py) with Python 3 on Unix.
Start the session with the exact tracked bytes from a known Git commit.
Use repository-relative paths for every file, including the entry.
Inline sessions map to `main.ax`. Keep the original commit ID as `base`.

After publication, inspect one `head` response and use its `revision` and
`digest` together. Run this from the target repository root, with
`client` pointing to the script in your Axiom checkout and `socket` to the
trusted server. Choose a new patch file outside the repository.

```sh
python3 "$client" "$socket" "$base" "$revision" "$digest" > "$patch" &&
if test -s "$patch"; then
    git apply --stat "$patch" && git apply --check --index "$patch"
fi
```

The exporter reads one published snapshot. A revision or digest mismatch
fails the export. It compares **every supplied file** against the chosen
base, including differences already present at session initialization.
The server cannot verify the association between that base and the initial
source. Review the whole patch before applying it. An unchanged snapshot
produces an empty patch and needs no apply step.

The client uses a temporary Git index and writes blobs to the local Git
object database. It preserves the exact source bytes and tracked executable
bits. It only updates existing regular `.ax` files in the temporary index.
It leaves the real index, working files and refs alone. The check above
does not apply the patch. If it fails, inspect local changes and the selected
base before proceeding.

## Recover a lost commit reply

Choose a unique `commit_id` per intended publication (1–128 ASCII letters,
digits, dots, underscores or hyphens). Include it with both preview guards.
Keep the ID and guards outside the session until the result is known.

```jsonl
{"op":"commit","session":"review","expected_head":0,"expected_digest":"5eb6415610775da51c202b9cb98d432e28c204367ef0aa169338381c55d554a3","commit_id":"fee-42"}
{"op":"receipt","commit_id":"fee-42"}
```

On the same workspace, repeating the ID and guards after success returns
the original revision and digest with `replayed: true`, even on a new
connection. It skips test execution and leaves any new draft untouched.
Different guards for a published ID return `idempotency_conflict`.
A receipt records publication only. It cannot establish which tests ran.

An unknown ID returns `unknown_commit`. The original request may still
be running. After a storage error with uncertain durability, restart
before checking. Receipts survive later commits and travel with the
checkpoint. They are retained for the lifetime of that history, so the
checkpoint grows with the number of distinct successful IDs. Restoring
an older backup loses subsequent receipts. Use trusted checkpoints.


### Write the formatted head to the worktree

After reviewing the changes, run the same client with a trailing `--write`.
Use Python 3.9+ and put the matching trusted `axiom` executable on PATH.

```sh
python3 "$client" "$socket" "$base" "$revision" "$digest" --write
```

This mode requires HEAD at the selected base, the normal index and clean
tracked sources for the entire session. Unrelated changes are left alone.
It runs `axiom fmt` on changed files, then opens the formatted project in
a fresh local sessions process for verification. Formatting can change
the reviewed bytes. Inspect `git diff` afterward. This command never
stages or commits changes.

Use a local filesystem supporting hard links between the worktree and
Git directory. Pause other writers during publication. The client prints
a private backup directory under the Git directory and retains original
files under `old/` there, including changes made through open handles.
It moves originals aside and checks them again before installing any new
file. A concurrent save at a vacated path prevents installation there.
Publication across multiple files is not atomic. After interruption or a
race, compare the worktree with `old/` and any pending `new/` files before
retrying. Remove backups only after confirming no edits need recovery.

## Errors and retries

```json
{"ok":false,"error":{"code":"unknown_session","message":"no active session with this name"}}
```

Branch on `error.code`. The message is for people.

- `invalid_request` covers malformed JSON, unknown operations or patch kinds,
  unexpected fields and missing required fields.
- `stale_head` reports a changed shared revision in `error.actual` alongside
  `error.expected`. The revision check takes precedence over digest comparison.
- `digest_mismatch` reports the candidate digest in `error.actual`. No change
  is published. Start a new session and review the candidate again.
- `storage_error` reports a failed save in persistent mode. See [restart behavior](#keep-committed-work-across-restarts).
- `not_open`, `invalid_source` and `already_open` concern workspace setup.
  You can retry a failed initial `open`. A second successful open would
  replace existing state, so the process rejects it.
- `duplicate_session` and `unknown_session` indicate a name already in use
  or no longer active.
- `rejected` reports a failed patch, observation, rebase, preview or commit check. A failed
  patch, rebase, preview or observation leaves the session open.
- `empty` indicates a rebase, preview or commit without edits. `conflict` identifies the
  conflicting symbol in `error.symbol`. `foreign` indicates a transaction
  belonging to another workspace and should never occur on this stream.

**A valid first publication attempt consumes the active session even on failure.**
Keep a copy of desired edits before committing. After a conflict, read
`head`, begin a fresh session, reconsider the edits against the new source
and repeat any observations before retrying. Use `abort` to discard a
session without publishing.

## What a successful edit guarantees

Each patch checks the whole candidate workspace with the existing patch policy.
The verifier may reuse results for unchanged proof inputs. A cache hit can
also return `UNCHECKED`. The count measures reused function results, never
the number of proved obligations. It describes the draft, which can differ
from the final combination. See [verification policy](verification-and-execution.md).

The Rust API supports concurrent commits. Each connection processes lines in order,
so one client can multiplex private drafts over a single stream. There is
no authentication between sessions on the same stream. Only share the
stream with trusted collaborators. A successful commit publishes a revision
to the shared workspace and, with `--state-dir`, to its checkpoint. Only
`--require-tests` runs the suite automatically on commit. Git is unchanged.

## Revision and dependency rules

A snapshot retains exact source bytes and their digest. A function slot
identifies a declaration within this workspace while its revision records
writes. Restoring an older implementation still advances that revision.
A compiler proof key answers a different question, whether the same proof
inputs are available. Neither the source digest nor a cache hit can replace
a revision check.

The coordinator captures one immutable head. If the head has advanced, it
compares the versions of all written and explicitly observed functions with
the starting snapshot. It replays compatible edits against the latest text
and rechecks the combination outside the publication lock. A new head that
wins that race forces another comparison. Readers see the entire old or new
revision.

### Merge independent body edits

Edits to separate functions replay together unless an observation or a
structural change blocks them. Two sessions can also replace the same
function body when they change independent local calculations. For example,
send these lines to a fresh server.

```jsonl
{"op":"open","source":"module demo\nfn total() -> u64 { let fee = 2; let tax = 3; fee + tax }"}
{"op":"begin","session":"a"}
{"op":"begin","session":"b"}
{"op":"patch","session":"a","kind":"replace_body","fn_name":"total","code":"{ let fee = 4; let tax = 3; fee + tax }"}
{"op":"patch","session":"b","kind":"replace_body","fn_name":"total","code":"{ let fee = 2; let tax = 5; fee + tax }"}
{"op":"commit","session":"a"}
{"op":"preview","session":"b"}
{"op":"commit","session":"b"}
```

Either commit order gives `{ let fee = 4; let tax = 5; fee + tax }`.
Preview, rebase and commit compare the starting body, the latest committed
body and the draft. A successful rebase keeps the combined body for later
replay. An explicit observation of the function still pins its version.

This rule applies to drafts consisting only of body replacements with
one replacement per target. The function must have no declared effects or
failures. All three bodies must keep the same sequence of uniquely named
immutable lets and a final expression. Keep the declaration text through
each `=` unchanged. Each initializer and the final expression is a separate
edit target, including surrounding whitespace and comments. Expressions
can use numbers, booleans, variables and unary or binary operators.
The [branch merge rules](infra-merge.md) also cover distinct unguarded
`match` arms and opposite `if` blocks. Calls, holes, assignments and loops
fall outside automatic body merging.

Both sides must change at least one target. Changing the same target
conflicts even if the edits agree. A changed expression also conflicts
if it reads a binding changed by the other side, directly or through
intermediate bindings, in either the old or new calculation. An unchanged
final expression can use both results.

The server splices the combined bodies into the captured head and checks
the linked workspace under the usual patch policy, reusing unchanged proof
inputs. Two edits can pass separately and together violate a contract.
That returns `rejected` and publishes nothing from the failed attempt.

### Fill different holes in one function

Two agents can fill distinct, uniquely named holes in the same function.
For example, send these lines to a fresh server.

```jsonl
{"op":"open","source":"module demo\nfn sum() -> u64 { let x: u64 = ?left; let y: u64 = ?right; x + y }"}
{"op":"begin","session":"a"}
{"op":"begin","session":"b"}
{"op":"patch","session":"a","kind":"fill_hole","fn_name":"sum","hole_id":"left","code":"10"}
{"op":"patch","session":"b","kind":"fill_hole","fn_name":"sum","hole_id":"right","code":"20"}
{"op":"commit","session":"a"}
{"op":"commit","session":"b"}
{"op":"head","name":"sum"}
```

Both fills are present at revision 2. Replay rechecks the combined
program. The same hole cannot be claimed twice. A whole-body replacement
blocks older fills even when it writes the original text. Wildcards,
ordinal IDs such as `hole_1`, ambiguous targets and explicit observations
retain function-level conflict checks. Observers see the function version
advance on each publication.

For parallel vector edits, declare the element type, for example
`let xs: Vec<u64> = [?a, ?b];`. Without it, inference starts at the first
element. Fill that slot first if the first element is a hole.

A named fill can precede anonymous holes, including inside a vector.
For a numbered request (`hole_N`), the checker counts holes across the
target source file. The transaction observes every editable function
in that file so a concurrent change cannot silently redirect the fill.
Filling an earlier hole changes later anonymous ordinals. Read the updated
draft before targeting another ordinal. If an explicit name and an
anonymous ordinal match the same ID in one function, the request is
rejected as ambiguous. Prefer unique names for concurrent work.

### Pin assumptions across functions

For example, if lowering one fee relies on another fee staying positive,
observe the other fee function before submitting. If it delegates to a
helper whose implementation matters, use `observe_transitive` on the fee function or
observe that helper explicitly. Encode shared business rules in contracts
or tests where possible.
