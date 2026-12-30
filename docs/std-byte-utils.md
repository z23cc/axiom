# Byte validation and checksums

These methods read the packed bytes directly and leave the input unchanged.
They are written in Axiom and require no host library.

| Method | Result |
| --- | --- |
| `is_valid_utf8()` | `bool` indicating whether the entire buffer is well-formed UTF-8. Empty input and embedded NUL are valid. Truncated sequences, stray continuation bytes, overlong encodings, surrogates and values above U+10FFFF are invalid. |
| `crc32()` | CRC-32/ISO-HDLC (IEEE) in the low 32 bits of a `u64`. The reflected polynomial is `0xEDB88320`, with initial value and final XOR both `0xFFFFFFFF`. |
| `sha256()` | A new packed `Bytes` containing the 32 raw SHA-256 digest bytes in standard big-endian order. Call `to_hex()` for text. |

```axiom
module byte_example
fn main() -> u64 {
    let message = Bytes.from_str("123456789");
    if !message.is_valid_utf8() { return 1; }
    if message.crc32() != 0xCBF43926 { return 2; }
    let abc = Bytes.from_str("abc");
    let digest: Bytes = abc.sha256();
    if !digest.eq(Bytes.from_hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")) {
        return 3;
    }
    0
}
```

All three methods take linear time and constant extra space. SHA-256 generates
padding while reading each block and reuses a 64-word schedule.

## Converting bytes to text

Both methods return `Result<str, BytesError>`. Use `into_utf8()` when you own
the buffer and have finished writing it. It consumes the buffer on success
or error. The native and Wasm backends reuse its payload on success.
Use `to_utf8()` for borrowed bytes or when you need to keep writing. It
returns an independent snapshot, copying the payload once on those backends.

```axiom
pure module utf8_example
fn main() -> u64 {
    let b = Bytes.from_hex("e4bda0e5a5bd");
    match b.into_utf8() {
        Result<str, BytesError>.Ok(v) => Str.len(v.value),
        Result<str, BytesError>.Err(_) => 0,
    }
}
```

This returns 6, the byte length of `你好`. Validation takes linear time.
The zero-based error offset points to the start of the first invalid
sequence, including a truncated one. An embedded NUL is valid UTF-8 but
cannot be represented by the native string ABI. Both conversions reject
it at its byte offset on every backend.
