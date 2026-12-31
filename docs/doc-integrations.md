# Axiom documentation in Python, MCP and editors

Use the project's `axiom` executable on your PATH. Python and MCP share six
read-only queries. Start with search, then pass a qualified name or a result
ID from the same index to a more specific query.

| Python | MCP tool | Returns |
| --- | --- | --- |
| `search` | `axiom_doc_search` | Matching declarations |
| `show` | `axiom_doc_show` | Full records |
| `contracts` | `axiom_doc_contracts` | Declared clauses |
| `examples` | `axiom_doc_examples` | Example code and line numbers |
| `context` | `axiom_doc_context` | Documentation within a budget |
| `related` | `axiom_doc_related` | Related declarations |

## Python

Run this from the repository root with Python 3. The context manager starts
one `axiom mcp --profile full` subprocess over stdio and closes it on exit. Each method
returns the full `axiom.doc.query.v1` dictionary.

```python
from sdk.axiom_docs import Docs

source = """module demo
/// Return the original value.
fn echo_value(x: u64) -> u64 { x }
"""

with Docs(axiom="axiom") as docs:
    hits = docs.search("clamp", module="std_math", limit=5)
    print(hits["results"], hits["truncated"])
    print(docs.contracts("std_math::clamp")["results"])
    print(docs.show("demo::echo_value", source=source, public_only=False)["results"])
```

## MCP over stdio

Send one JSON-RPC message per line. An interactive client should wait for
the initialize response before sending the initialized notification.

```sh
axiom mcp --profile full <<'JSONL'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"docs-demo","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"axiom_doc_context","arguments":{"text":"std_math::clamp","level":"usage","budget":2000}}}
JSONL
```

For response 2, check for a JSON-RPC `error` or MCP `result.isError` first.
On success, parse `result.content[0].text` as JSON and check that `schema`
is `axiom.doc.query.v1` before reading `results`.

### Arguments and limits

Pass fields directly in `arguments` or as Python keyword arguments. The tool
or method selects the action. Omit `action` and any surrounding `query` object.

- `text` is a required string except for `search`, where it defaults to `""`.
- Search accepts strings `kind`, `module`, `effect`, `input` and `returns`,
  a boolean `pure` and an integer `limit` (default 20).
- Context accepts a string `level` (`summary`, `usage`, `detail` or `deep`)
  and an integer `budget` in bytes of compact UTF-8 JSON. Check `truncated`
  for both search and context. See [query limits](doc-queries.md).
- Omit `source` to query the embedded standard library. To query inline
  Axiom code, send the source string on every call. The optional boolean
  `public_only` is valid only with `source`.
- Each MCP worker caches the standard library index and only the last inline
  index, keyed by the exact source string and `public_only` setting.
- These tools accept no host paths, `root` or `verify`. They do not execute
  examples or prove contracts.

## Editor navigation

Configure your LSP client to launch `axiom lsp` over stdio. Open this Axiom
file in the loaded project.

```axiom
module demo

/// Return the original value.
fn echo_value(x: u64) -> u64 { x }

/// See demo::echo_value or echo_value.
fn repeat_value(x: u64) -> u64 { echo_value(x) }
```

Hover over `echo_value` in the last `///` comment to see DocIR documentation.
Use **Go to Definition** on either reference to jump to the first function.
Use `module::name` to disambiguate short names. Comment navigation resolves
against the loaded project.
