#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{agree, runs, ALL};

#[test]
fn a_negative_return_makes_the_closure_result_signed() {
    runs(
        "module m\nfn main()->bool{let f=|x|if x==1{0}else{return -1;};f(0)<0}",
        ALL,
        "true",
    );
}

#[test]
fn a_closure_merges_an_explicit_return_with_its_tail() {
    agree(
        "module m
         fn main() -> u64 {
             let f = |x| if x == 0 { return -1; } else { 7 };
             if f(0) < 0 && f(1) == 7 { 42 } else { 0 }
         }",
        42,
    );
}

#[test]
fn both_closure_branches_return_a_local_or_a_capture() {
    agree(
        "module m
         fn main() -> u64 {
             let captured: i64 = -7;
             let f = |x| if x == 0 {
                 let local = 3;
                 return local;
             } else {
                 return captured;
             };
             if f(0) == 3 && f(1) == -7 { 42 } else { 0 }
         }",
        42,
    );
}
