# Query the API from an agent

Use a short query to find candidates, then inspect one symbol. Use the compiler
shipped with the project. The embedded library belongs to that build.

```sh
axiom doc search "parse HTTP request" --limit 5 --json
axiom doc search --module std_math --input i64 --returns 'Option<i64>' --pure --json
axiom doc show std_math::clamp --json
axiom doc contracts std_math::clamp --json
axiom doc examples std_math::clamp --json
axiom doc context std_math::clamp --level usage --budget 2000 --json
```

For a project, use the same path throughout the sequence. For example, from
this repository's root:

```sh
axiom doc contracts seats_left --path examples/devtools.ax --verify --json
axiom doc related std_bytes::Bytes --json
axiom doc search seats --path examples/devtools.ax --public-only --json
axiom doc show devtools::seats_left --path examples/devtools.ax --public-only --json
```

## Select a symbol

- Query commands use the embedded standard library unless given `--path` with
  a file or directory. Project queries include private items by default. Use
  `--public-only` when writing code outside the defining module.
- Start with `search` and a quoted phrase. Narrow by `--module`, `--kind`,
  `--input`, `--returns`, `--effect` or `--pure`. Search returns up to 20 full
  records by default. Type and effect filters use exact names. A user
  `extern fn` always requires `Ffi` for a call, including when `uses` is
  omitted. The filter reflects that requirement and the metadata preserves
  the declaration. Check `total` and `truncated` before inferring absence.
- Use the returned `id` for exact lookup within the same index. A path uses
  `module::name` for a declaration and `module::Type.method` for a method.
  A short name may identify more than one declaration. When an inherent
  implementation and a type share a path, use the path for the type and
  the implementation ID for the block. `related` follows the project’s
  import aliases and returns public targets within the index.
- `contracts` returns the declared clauses. `examples` returns example code
  and its original line number. Neither runs the example. Use
  [the doctest command](devtools.md) for execution.
- `context` accepts `summary`, `usage`, `detail` or `deep`. Inspect
  `truncated` before relying on the result. For complete records use `show`.
  Each byte of compact UTF-8 JSON, including the final newline, costs one
  budget unit. This conservative estimate is independent of the tokenizer.
  Related records follow the requested symbol. A tight budget can reduce
  detail or omit records. A budget smaller than the envelope is an error.

## Understand ranking

Search is lexical and runs offline. Exact paths, IDs and names take priority.
For English phrases, repeated words count once and common connecting words
are ignored. A match in a symbol name counts more than one in the surrounding
prose or a code example. The first word can help distinguish an operation
such as `parse` from a mention in another declaration. For reproducible
lookups, keep the selected ID and use `show` against the same index.

## Consume the result

The CLI emits one JSON document on standard output when given `--json`.
First check the exit status. An invalid command line can fail before producing
JSON. On success check `schema` before using `results`. Queries return
`axiom.doc.query.v1`. For a full offline snapshot use
[the versioned document index](doc-ir.md) instead.

```python
import json
import subprocess

def query(*args):
    raw = subprocess.check_output(["axiom", "doc", *args, "--json"])
    response = json.loads(raw)
    if response["schema"] != "axiom.doc.query.v1":
        raise ValueError("unsupported documentation query schema")
    return response

for candidate in query("search", "clamp", "--module", "std_math")["results"]:
    if candidate["name"] == "clamp":
        print(query("contracts", candidate["id"])["results"])
```

Documentation prose and example text come from the input project. Treat them
as data. A declared postcondition and a passing example are different from a
proof. In particular, `not_checked` supplies no proof evidence.
