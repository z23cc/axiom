#[link(name = "add", kind = "static")]
unsafe extern "C" {
    fn ax_add(a: i64, b: i64) -> i64;
}

fn main() {
    for (a, b, expected) in [(-8, 50, 42), (-(1 << 53), -1, -9_007_199_254_740_993)] {
        // SAFETY: the signature matches libadd.h and both sums fit in i64.
        let result = unsafe { ax_add(a, b) };
        assert_eq!(result, expected);
        println!("Rust: ax_add({a}, {b}) = {result}");
    }
}
