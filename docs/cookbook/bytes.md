# Parse a three-byte header

Suppose each buffer must contain exactly one frame. Byte 0 is the tag
`0x41`. Bytes 1 and 2 give the payload length as an unsigned big-endian
integer. For example, `41 00 02 48 69` declares two payload bytes, `48 69`
(“Hi”). Reject the whole frame if the tag is wrong, the header is incomplete,
or the payload has too few or too many bytes.

Check the buffer length before reading the tag, because `Bytes.get(0)` needs
an existing byte. `read_u16_be(1)` returns `None` when fewer than two bytes
remain at offset 1, so a truncated header like `41 00` cannot pass as a valid
empty frame, `41 00 00`.

Save this as `header.ax`.

```axiom
module header

fn payload_size(total: u64) -> u64
    ensures |n| { n <= total, total < 3 || n + 3 == total }
{
    if total < 3 { return 0; }
    total - 3
}

fn valid_frame(frame: Bytes) -> bool {
    let total = frame.len();
    if total < 3 { return false; }
    if frame.get(0) != 0x41 { return false; }
    match frame.read_u16_be(1) {
        Some(size) => size == payload_size(total),
        None => false,
    }
}

fn main() -> u64 {
    if valid_frame(Bytes.from_hex("4100024869")) { return 0; }
    1
}

test "frame_lengths" {
    assert_eq(valid_frame(Bytes.from_hex("410000")), true);
    assert_eq(valid_frame(Bytes.from_hex("4100")), false);
    assert_eq(valid_frame(Bytes.from_hex("420000")), false);
    assert_eq(valid_frame(Bytes.from_hex("41000248")), false);
    assert_eq(valid_frame(Bytes.from_hex("41000048")), false);
}
```

The guard in `payload_size` prevents unsigned underflow.
Its [contract](../book/contracts.md) states that the result never exceeds
the buffer length and that, for a complete header, adding three gives
back the original length. The caller still needs its own guard because
a payload size of zero is legal.

## Check and run

```sh
axiom check header.ax --json
axiom build header.ax -o header
axiom run header.ax
axiom test header.ax
```

Look for `PROVEN` on `payload_size` in the JSON. The proof covers the
length arithmetic. The run should print `=> 0` for the “Hi” frame, and
the test runner should report one passing test. The test checks an empty
payload, a truncated header, a wrong tag, a missing byte and a trailing
byte. See [regression tests](regression.md) for how to keep a failing
input as a test case.

[Cookbook](README.md) · [All documentation](../README.md)
