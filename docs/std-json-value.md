# Pure JSON builders and queries

Use `import std_json_value;` in a file-based Axiom module. These functions need
no effects or foreign handles. The existing `Json`, `JsonDoc` and `JsonObj`
interfaces remain available.

```axiom
pure module example
import std_json_value;

fn main() -> u64 {
    let b = json_add_str(json_builder(), "name", "A \"quote\"");
    let c = json_add_bool(b, "active", true);
    let text = json_finish(json_add_u64(c, "count", 0));
    let count = json_field(json_value(text), "count");
    if !json_is_u64(count) { return 1; }
    let root = json_value("{\"items\":[{\"id\":42}]}");
    let item = json_at(json_field(root, "items"), 0);
    json_as_u64(json_field(item, "id")) + json_as_u64(count)
}
```

Each add function returns a new `JsonBuilder`. Fields keep insertion order,
including duplicate keys. Keys and string values are escaped. The integer
writer accepts the full unsigned 64-bit range.

`json_value(text)` checks the whole document with the standard JSON scanner
(depth limit 64). `json_field(value, key)` selects the first matching direct
field. `json_at(value, index)` uses a zero-based array index. Each lookup scans
the selected container. Invalid input, missing keys, out-of-range indices and
incorrect containers yield invalid values which remain invalid through further
queries. `json_valid(value)` is true for JSON null.

| Check | Read | Fallback on mismatch |
| --- | --- | --- |
| `json_is_u64(v)` | `json_as_u64(v)` | `0` |
| `json_is_bool(v)` | `json_as_bool(v)` | `false` |
| `json_is_str(v)` | `json_as_str(v)` | `""` |

Check the type before reading when a fallback could be real data.
Signed numbers (including `-0`), fractions, exponents, overflow and quoted
digits fail the unsigned check. Strings support literal UTF-8, escaped
quotes, slash, backslash, tab, newline and carriage return. Unicode escapes
for printable ASCII and those three whitespace characters also decode.
Other Unicode escapes, backspace and form feed remain syntactically valid
but fail the string check and cannot match keys. Use literal UTF-8 for
non-ASCII characters.

## Returning a typed error

Use `json_parse_value(text)?` and pass selected values to
`json_read_u64(v)?`, `json_read_str(v)?` or `json_read_bool(v)?` inside a
function returning `Result<T, JsonReadError>`. This preserves zero,
empty strings and false. An invalid document yields `InvalidDocument`.
A failed lookup yields `Missing`. An existing value that cannot be read
as the requested type yields `ExpectedU64`, `ExpectedStr` or `ExpectedBool`.
The [ledger gateway](../examples/ledger/gateway.ax) uses these functions.
