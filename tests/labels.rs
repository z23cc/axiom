//! `Secret` and `Tainted` guard values in the checker, and change nothing when a program runs.
mod support;
use support::cli;

const DECLS: &str = "module m
struct P<T> { v: T }
struct Pair { v: u64, w: u64 }";
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
const ENGINES: &[&[&str]] = &[&["run"], &["run", "--jit"]];
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
const ENGINES: &[&[&str]] = &[&["run"]];

fn runs(items: &str, engines: &[&[&str]], value: &str) {
    for args in engines {
        let (out, _) = cli(&format!("{DECLS}\n{items}"), args, 0);
        assert!(
            out.trim_end().ends_with(&format!(" {value}")),
            "{args:?}: {items}\n{out}"
        );
    }
}

fn refused(items: &str, code: &str) {
    let (out, _) = cli(&format!("{DECLS}\n{items}"), &["check"], 2);
    assert!(out.contains(&format!("[{code}]")), "{items}\n{out}");
}

#[test]
fn a_secret_cannot_be_printed_through_another_type() {
    for body in [
        "let q = P<Secret<owner, u64> | str> { v: s }; Console.print(\"x\", q.v);",
        "let x: Secret<owner, u64> | str = s; Console.print(\"x\", x);",
        "let mut v = Vec<Secret<owner, u64>>.new(); v.push(s); for x in v { Console.print(\"x\", x); }",
        "let c = |x| s; Console.print(\"x\", c(1));",
    ] {
        refused(
            &format!("fn main() -> u64 uses {{ Console }} {{ let s: Secret<owner, u64> = secret(17); {body} 1 }}"),
            "INFO_FLOW_SECRET_LEAK",
        );
    }
    refused(
        "fn f(x: Vec<Secret<owner, u64>> | Vec<str>) -> u64 uses { Console } { Console.print(\"x\", x[0]); 2 }
         fn main() -> u64 { 1 }",
        "TYPE_MISMATCH",
    );
    runs(
        "fn main() -> u64 uses { Console } {
           let x: Secret<owner, u64> | str = secret(17); Console.print(\"x\", audit declassify(x));
           let mut v = Vec<Secret<owner, u64>>.new(); v.push(secret(4));
           let mut t = 0; for s in v { t = t + audit declassify(s); } t
         }",
        ENGINES,
        "4",
    );
}

#[test]
fn containers_of_labelled_values_run_like_plain_ones() {
    for (ty, label) in [
        ("str", ""),
        ("Tainted<str>", "taint"),
        ("Secret<owner, str>", "secret"),
    ] {
        runs(
            &format!(
                "fn main() -> u64 {{
                   let mut v = Map<{ty}, u64>.new();
                   v.set({label}(Str.concat(\"a\", \"b\")), 7);
                   v.set({label}(\"cd\"), 9);
                   let absent = if v.has({label}(\"zz\")) {{ 1 }} else {{ 0 }};
                   v.get({label}(\"ab\")) * 100 + v.len() * 10 + absent
                 }}"
            ),
            ENGINES,
            "720",
        );
    }
    runs(
        "fn main() -> u64 {
           let c = Channel<Tainted<Pair>>.new(4);
           c.send(taint(Pair { v: 5, w: 6 })); c.send(taint(Pair { v: 7, w: 8 }));
           let p = c.recv(); let q = c.recv(); let a = sanitize(p); let b = sanitize(q);
           a.v * 1000 + a.w * 100 + b.v * 10 + b.w
         }",
        ENGINES,
        "5678",
    );
    refused(
        "fn main() -> u64 { let mut v = Map<str | u64, u64>.new(); v.set(\"a\", 1); v.len() }",
        "TYPE_MISMATCH",
    );
}

#[test]
fn a_generic_struct_can_hold_keys_of_the_table_that_it_names() {
    runs(
        "@server table Users { name: str, age: u64 }
         struct Ref<T> { k: Key<T>, all: Vec<Key<T>> }
         @server fn main() -> u64 uses { Users } {
           let k = Users.insert(\"a\", 4);
           let mut all = Vec<Key<Users>>.new(); all.push(k);
           let r = Ref<Users> { k: k, all: all };
           Users[r.k].age * 10 + r.all.len()
         }",
        &[&["run"]],
        "41",
    );
}
