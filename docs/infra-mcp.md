# MCP profiles and report budgets

`axiom mcp` starts the **core** profile. Its ten tools are
`axiom_session`, `axiom_check`, `axiom_test`, `axiom_impact`, `axiom_patch`,
`axiom_prove`, `axiom_definition`, `axiom_references`, `axiom_slice` and
`axiom_doc_search`. The server rejects calls to names outside its catalog.

Start `axiom mcp --profile full` for all documentation tools, separate
`axiom_session_*` tools, advanced analyses and code generators. The Rust
`handle_mcp_message` helper uses the full catalog. Changing profiles does
not change report defaults or enable the session worker's test operations.

Use MCP only with trusted clients and code. The standalone `axiom_test`
tool runs tests in both profiles, including when `session` supplies a draft.
It remains available without `--allow-tests`. That flag controls the
session operations `test` and `edit_and_verify` and their full-profile
counterparts. Omitting it does not disable code execution across MCP.

## Work on a draft

Keep the same connection. Pass each object below as the `arguments` of
a separate `tools/call` for `axiom_session`. This example assumes a
workspace with a function named `amount` returning `u64`. Start with
`axiom mcp --allow-tests` on Unix for trusted workspaces only.

```jsonl
{"op":"open_workspace","root":"/path/to/project"}
{"op":"begin","session":"price"}
{"op":"edit_and_verify","session":"price","edits":[{"fn_name":"amount","code":"{ 12 }"}]}
{"op":"preview","session":"price"}
{"op":"commit","session":"price"}
{"op":"flush"}
```

Check each response before proceeding. The combined edit normalizes
syntax, checks the candidate and runs affected tests. A failed operation
leaves the draft unchanged. Commit publishes a successful draft and flush
writes the committed workspace. For a memory-only workspace start with
`{"op":"open","source":"module app"}` and omit flush.

Without `--allow-tests`, use `patch` or `batch` and `preview`. Both edit
operations accept `normalize:true`. Session operations `test` and
`edit_and_verify` are available only with the flag. The server validates
each operation against the same argument schema as its full-profile tool.

## Resolve names across packages

Draft navigation uses the import map captured when the workspace opened.
For `axiom_impact` with a session or a workspace root and file path,
qualify ambiguous names with the declared module. If the source says
`import prices as p;` and the dependency declares `module rates`, query
`rates::fee` to find tests calling `p::fee()`. A bare `fee` is accepted
only when it identifies a single declaration.

## Choose the detail level

`axiom_check`, `axiom_test` and `axiom_impact` accept the same optional
report controls in both profiles. These controls filter the response
after analysis. Status, coverage and failure counts describe the whole run.

- `compact` defaults to true. Check reports omit the symbol graph and
  successful proof details, retaining diagnostics, holes, failed or
  fallback proofs and contradictory rechecks. Tests report failures and
  tests without checks. Impact reports include affected items and omit
  repository size estimates. Use `compact:false` for complete results.
- `only_errors:true` keeps error diagnostics, failed proofs, contradictory
  rechecks or test failures. Impact returns just the queried symbol and
  whether it was found.
- `focus_symbols:["amount"]` selects matching detail rows. Check accepts
  plain names or qualified proof symbols and includes matching symbol and
  proof details even in compact mode. For example, `f`, `m.f` and the
  current `m.f#…` proof ID select the same function, including its recheck.
  A stale hash selects no rows. Test matches test names. Impact
  matches the entries in its affected lists. An empty list disables focus.
- `max_items` is a positive integer shared across detail arrays. Compact
  mode defaults to 50 rows. Complete results have no default row limit.
  When the budget drops rows, `truncated:true` and `omitted` report the
  loss. This limits row count, not the size of an individual diagnostic.
