use crate::support;
use support::cli;

#[test]
fn generic_impl_rejects_mismatched_receivers() {
    for source in [
        "struct B<T>{}impl<T>B<Vec<T>>{fn m(self)->u64{1}}fn main()->u64{new B<u64>{}.m()}",
        "struct B<A,Bb>{} impl<T> B<bool,T> { fn m(self)->u64 { 1 } }
         fn main()->u64 { new B<u64,u64>{}.m() }",
        "struct B<A,Bb>{} impl<T> B<T,T> { fn m(self)->u64 { 1 } }
         fn main()->u64 { new B<u64,bool>{}.m() }",
    ] {
        let (out, _) = cli(&format!("module m\n{source}"), &["check"], 2);
        assert!(out.contains("[UNKNOWN_METHOD]"), "{source}\n{out}");
    }
}

#[test]
fn generic_impl_binds_t_from_the_receiver_pattern() {
    for (decl, receiver) in [
        ("struct B<T>{} impl<T> B<Vec<T>>", "B<Vec<u64>>"),
        ("struct B<A,Bb>{} impl<T> B<bool,T>", "B<bool,u64>"),
        ("struct B<A,Bb>{} impl<T> B<T,T>", "B<u64,u64>"),
    ] {
        let source = format!(
            "module m\n{decl} {{ fn m(self, x: T) -> T {{ x }} }}
             fn main() -> u64 {{ new {receiver} {{}}.m(42) }}"
        );
        let (out, _) = cli(&source, &["run"], 0);
        assert!(out.trim_end().ends_with("=> 42"), "{source}\n{out}");
    }
}
