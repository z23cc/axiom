#[repr(C)]
struct FrameResult {
    is_ok: bool,
    ok: u64,
    err: u64,
}

#[link(name = "add", kind = "static")]
unsafe extern "C" {
    fn ax_add(a: i64, b: i64) -> i64;
    fn ax_frame(packet: *const u8, len: u64, out: *mut FrameResult);
}

fn main() {
    for (a, b, expected) in [(-8, 50, 42), (-(1 << 53), -1, -9_007_199_254_740_993)] {
        // SAFETY: the signature matches libadd.h and both sums fit in i64.
        let result = unsafe { ax_add(a, b) };
        assert_eq!(result, expected);
        println!("Rust: ax_add({a}, {b}) = {result}");
    }
    for (packet, valid, expected) in [
        (&[2_u8, 0, 255][..], true, 2),
        (&[2, 0], false, 2),
        (&[], false, 0),
    ] {
        let mut out = FrameResult {
            is_ok: false,
            ok: 0,
            err: 0,
        };
        // SAFETY: packet stays borrowed during the call and out is separate.
        unsafe { ax_frame(packet.as_ptr(), packet.len() as u64, &mut out) };
        assert_eq!(out.is_ok, valid);
        assert_eq!(if valid { out.ok } else { out.err }, expected);
    }
}
