#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::agree;

#[test]
fn a_local_closure_does_not_capture_a_specialized_call() {
    agree(
        "module m\nfn f<T>(x:T)->T{x}fn main()->u64{let f__u64=|x|42;f(1)}",
        1,
    );
}

#[test]
fn the_local_closure_remains_callable_after_specialization() {
    agree(
        "module m
fn f<T>(x: T) -> T { x }
fn main() -> u64 {
    let f__u64 = |x| 42;
    let result = f(1);
    result * 100 + f__u64(2)
}",
        142,
    );
}
