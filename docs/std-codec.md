# Byte codecs

Import `std_codec` explicitly. This pure module operates on raw bytes, including
NUL and non-UTF-8 data. Each decoder returns `Result<T, BytesError>`. The error
offset is zero-based and a truncated input reports its length.

```ax
module demo
import std_codec;

fn main() -> u64 {
    let encoded = Codec.varint_encode(300);
    match Codec.varint_decode(encoded) {
        Result<u64, BytesError>.Ok as v => v.value,
        Result<u64, BytesError>.Err(_) => 0,
    }
}
```

## URL components

`Codec.url_encode(input: Bytes) -> Bytes` preserves ASCII letters, digits and
`-._~`. Other bytes use uppercase percent escapes, including space as `%20`
and slash as `%2F`. Encode one component at a time.

`Codec.url_decode(input: Bytes)` returns decoded Bytes. Both hex cases work.
A plus stays a plus. Every percent sign requires two hex digits.
For text, bind the decoded bytes from the success arm and call
[`to_utf8()`](std-byte-utils.md#converting-bytes-to-text) on that borrow.
The decoder can succeed on arbitrary binary data, so handle the UTF-8
result separately.

## CSV

`Codec.csv_encode_field(input: Bytes) -> Bytes` doubles embedded quotes and
quotes a field containing a comma, quote, CR or LF. Join fields with commas
and terminate rows with CRLF. Terminate even a single empty field to
distinguish that row from an empty document.

`Codec.csv_decode(input: Bytes)` returns an owned `Csv`. LF and CRLF delimit
rows outside quotes. Inside quotes, line breaks are preserved and doubled
quotes become one quote. Bare CR outside quotes, misplaced quotes, unclosed
quotes and extra text after closing quotes fail. Spaces are data.
An empty document has zero rows. A final line break adds no extra row.
Rows may differ in width.

Use zero-based indices. `csv.rows()` counts rows, `csv.cols(row)` returns
zero for a missing row, and `csv.field(row, col)` returns an owned copy as
`Option<Bytes>`. Empty fields are present. Only missing fields yield None.

## Protobuf integers

`Codec.varint_encode(value: u64) -> Bytes` produces one minimal unsigned
varint in one to ten bytes. For example, 300 becomes `AC 02`.
`Codec.varint_decode(input: Bytes)` returns a u64 and requires exactly one
canonical varint. It rejects overflow, redundant groups and trailing bytes.

For sint64, apply `Codec.zigzag_encode(value: i64) -> u64` before encoding
and `Codec.zigzag_decode(value: u64) -> i64` after decoding. The signed
values 0, -1, 1 and -2 map to 0, 1, 2 and 3. The endpoints
`I64.MIN` and `I64.MAX` map to `U64.MAX` and `U64.MAX - 1`, respectively.

Both functions use allocation-free word reinterpretation. `U64.from_bits(i64)`
and `I64.from_bits(u64)` preserve all 64 bits. Right shifts and comparisons
use the result type, so encoding shifts the signed input arithmetically and
decoding shifts the unsigned input logically. These functions handle
integer payloads only. Callers supply any tags or message framing.
