//! A string has its own length and characters, also at an address where another string was before.
use crate::engines;
use crate::support;
use engines::{ENGINES, runs};

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];
const FIND_BYTE_NATIVE: &[&[&str]] = &[
    LLVM,
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    &["run", "--jit"],
];
const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefgh";

fn gives(source: &str, value: &str) {
    let source = format!("module m\n{source}");
    runs(&source, ENGINES, value);
    runs(&source, &[LLVM], value);
}

/// For programs with more steps than the interpreter allows.
fn gives_compiled(source: &str, value: &str) {
    runs(source, &ENGINES[1..], value);
    runs(source, &[LLVM], value);
}

#[test]
fn a_string_where_an_arena_was_has_its_own_length() {
    // The lengths are the digits of a number to base 3: 10 of one digit, 2 of two.
    gives(
        r#"fn main() -> u64 {
             let mut n = 0;
             for i in 0..12 { arena { let t = f"{i}"; n = n * 3 + Str.len(t); } }
             n
           }"#,
        "265724",
    );
    gives(
        r#"fn main() -> u64 {
             let mut n = 0;
             for i in 0..12 { arena {
               let mut sb = StrBuf.new();
               for _j in 0..i { sb.push_str("ab"); }
               let t = sb.as_str();
               n = n + Str.len(t) * 1000 + Str.byte_at(t, 2);
             } }
             n
           }"#,
        "132970",
    );
}

#[test]
fn a_buffer_that_changes_has_the_length_of_its_text() {
    gives(
        r#"fn main() -> u64 {
             let mut sb = StrBuf.new();
             let mut sum = 0;
             for _i in 0..10 { sb.push_str("ab"); sum = sum + Str.len(sb.as_str()); }
             for _i in 0..10 { sb.push_byte(97); sum = sum + Str.len(sb.as_str()); }
             for _i in 0..10 { sb.push_u64(123); sum = sum + Str.len(sb.as_str()); }
             sum
           }"#,
        "830",
    );
    gives(
        r#"fn main() -> u64 {
             let mut sb = StrBuf.new();
             sb.push_str("abcdefghij");
             let mut sum = 0;
             for _i in 0..10 {
               let s = sb.as_str();
               sum = sum + Str.len(s) + Str.byte_at(s, 9);
               sb.clear();
               sb.push_str("xy");
             }
             sum
           }"#,
        "134",
    );
}

#[test]
fn a_string_where_a_buffer_was_has_its_own_length() {
    // The buffer grows out of its first memory, which is as large as that of the string.
    gives(
        &format!(
            r#"fn main() -> u64 {{
                 let mut sum = 0;
                 for i in 0..20 {{
                   let mut sb = StrBuf.new();
                   sb.push_str("abc");
                   sum = sum + Str.len(sb.as_str());
                   for _j in 0..100 {{ sb.push_str("0123456789"); }}
                   let t = Str.slice("{LETTERS}", 0, 50 + i % 9);
                   sum = sum + Str.len(t);
                 }}
                 sum
               }}"#
        ),
        "1133",
    );
    // The buffer of one call of `held` gets the memory of the call before.
    let held = "fn held(text: str) -> u64 {
        let mut sb = StrBuf.new();
        sb.push_str(text);
        let n = Str.len(sb.as_str());
        n
    }";
    gives(
        &format!(
            r#"{held}
               fn main() -> u64 {{
                 let mut sum = 0;
                 for i in 0..20 {{
                   let t = Str.slice("{LETTERS}", 0, 50 + i % 9);
                   sum = sum + Str.len(t) + held("abc") + held(t);
                 }}
                 sum
               }}"#
        ),
        "2206",
    );
    // These calls are compiled inline. Their buffers are on the heap, and not in an arena.
    gives(
        &format!(
            r#"{held}
               fn main() -> u64 {{ let a = held("{LETTERS}"); let b = held("abcd"); a * 100 + b }}"#
        ),
        "6004",
    );
}

#[test]
fn a_task_measures_the_string_that_it_gets() {
    // Each task has a buffer of its own.
    gives(
        r#"fn size(i: u64) -> u64 {
             let mut sb = StrBuf.new();
             for _j in 0..(i % 13) { sb.push_str("ab"); }
             Str.len(sb.as_str())
           }
           fn main() -> u64 uses { Task } {
             let q = Channel<u64>.new();
             for i in 0..200 { spawn { q.send(size(i)); } }
             Task.join_all();
             let mut sum = 0;
             for _i in 0..200 { sum = sum + q.recv(); }
             sum
           }"#,
        "2360",
    );
    // New tasks get the text of the same buffer, on threads that measured it before.
    gives(
        r#"fn main() -> u64 uses { Task } {
             let q = Channel<u64>.new();
             let mut sb = StrBuf.new();
             let mut sum = 0;
             for i in 0..50 {
               sb.clear();
               for _j in 0..(i % 13) { sb.push_str("xy"); }
               let t = sb.as_str();
               spawn { q.send(Str.len(t)); }
               Task.join_all();
               sum = sum + q.recv();
             }
             sum
           }"#,
        "578",
    );
    // One task gets it again and again.
    gives(
        r#"fn main() -> u64 uses { Task } {
             let q = Channel<str>.new();
             let r = Channel<u64>.new();
             spawn { for _i in 0..9 { let t = q.recv(); r.send(Str.len(t)); } }
             let mut sb = StrBuf.new();
             let mut n = 0;
             for i in 0..9 {
               sb.clear();
               for _j in 0..(9 - i) { sb.push_str("xy"); }
               q.send(sb.as_str());
               n = n * 3 + r.recv();
             }
             Task.join_all();
             n
           }"#,
        "167306",
    );
}

#[test]
fn a_json_string_in_reused_memory_has_its_own_length() {
    // The runtime keeps these strings in 256 KB, and starts again when they are full.
    gives(
        r#"extern fn axiom_json_get_str(json: str, key: str) -> str;
           fn doc(n: u64) -> StrBuf {
             let mut sb = StrBuf.new();
             sb.push_str("{\"k\":\"");
             for _i in 0..n { sb.push_str("abcdefghij"); }
             sb.push_str("\"}");
             sb
           }
           fn main() -> u64 uses { Ffi } {
             let small = doc(1);
             let big = doc(400);
             let first = axiom_json_get_str(small.as_str(), "k");
             let n = sanitize(Str.len(first));
             let mut last = first;
             for _i in 0..66 { last = axiom_json_get_str(big.as_str(), "k"); }
             n * 10000 + sanitize(Str.len(last))
           }"#,
        "104000",
    );
}

#[test]
fn each_http_request_has_the_length_of_its_own_body() {
    // One thread answers all requests, and keeps them at the same address.
    gives(
        r#"fn size(_id: str, body: str) -> str { f"{Str.len(body)}" }
           fn ask(port: u64, body: str) -> u64 uses { Net } {
             Str.to_u64(sanitize(Net.http_post("127.0.0.1", port, "/n/1", body)))
           }
           fn main() -> u64 uses { Net } {
             let router = HttpRouter.new();
             router.route_fn("POST", "/n/:id", size);
             let port: u64 = router.serve_async(0);
             ask(port, "ab") * 100 + ask(port, "abcdefgh") * 10 + ask(port, "abc")
           }"#,
        "283",
    );
}

/// `cli` ends a program after 30 seconds. Measuring the text for each character takes minutes here.
#[test]
fn a_scan_measures_a_large_text_once() {
    let source = r#"module m
        fn main() -> u64 {
          let mut text = StrBuf.new();
          while Str.len(text.as_str()) < 4000000 { text.push_byte(97); }
          let s = text.as_str();
          let mut copy = StrBuf.new();
          let mut sum = 0;
          let mut i = 0;
          while i < Str.len(s) {
            let c = Str.byte_at(s, i);
            copy.push_byte(c);
            sum = sum + c;
            i = i + 1;
          }
          sum + copy.len()
        }"#;
    gives_compiled(source, "392000000");
}

#[test]
fn a_raw_nul_in_a_string_literal_is_rejected_before_execution() {
    let source = "fn main() -> u64 { \"a\0b\".len() }";
    let wasm = &["build", "--target", "wasm", "-o", "./prog.wasm"][..];
    for &args in engines::ALL.iter().chain([&wasm]) {
        let (_, err) = support::cli(source, args, 1);
        assert!(
            err.contains("parse error") && err.contains("NUL byte"),
            "{args:?}: {err}"
        );
    }
    engines::agree("fn main() -> u64 { \"a\tb\".len() }", 3);
}

#[test]
fn find_byte_finds_an_embedded_zero_in_a_string_buffer() {
    let source = r#"module embedded
        fn main() -> u64 {
            let mut b = StrBuf.new();
            b.push_str("a"); b.push_byte(0); b.push_str("b");
            let t = b.as_str();
            if Str.find_byte(t, 0, 0) == 1 { 1 } else { 0 }
        }"#;
    runs(source, &[&["run"]], "1");
    runs(source, FIND_BYTE_NATIVE, "1");
}

/// Recomputing the length on every switch would scan over 6 TB before the CLI timeout.
#[test]
fn find_byte_alternates_between_two_growing_buffers() {
    let source = r#"module m
        fn main() -> u64 {
          let mut a = StrBuf.with_capacity(6000000);
          let mut b = StrBuf.with_capacity(4800001);
          for i in 0..600000 {
            a.push_str("012345678,");
            b.push_str("abcdefg,");
          }
          let x = a.as_str();
          let y = b.as_str();
          let mut found = 0;
          for i in 0..600000 {
            if Str.find_byte(x, 44, i * 10) == I64.from_bits(i * 10 + 9) { found += 1; }
            if Str.find_byte(y, 44, i * 8) == I64.from_bits(i * 8 + 7) { found += 1; }
          }
          b.push_byte(44);
          if Str.find_byte(b.as_str(), 44, 4800000) == 4800000 { found += 1; }
          a.clear();
          a.push_str("x,");
          let short = a.as_str();
          if Str.find_byte(short, 44, 0) == 1 { found += 1; }
          if Str.find_byte(short, 44, 2) < 0 { found += 1; }
          if Str.find_byte(short, 44, 9) < 0 { found += 1; }
          found
        }"#;
    runs(source, FIND_BYTE_NATIVE, "1200004");
}

#[test]
fn a_string_where_a_task_dropped_a_buffer_has_its_own_length() {
    // Large memory that one thread frees goes to the next one that asks. `main` measured the buffer,
    // and sees that the task is done without a join or a message.
    let source = r#"module m
        fn eat(take sb: StrBuf) -> u64 { sb.len() }
        fn main() -> u64 uses { Task } {
          let r = Channel<u64>.new();
          let mut text = StrBuf.new();
          for _i in 0..1000000 { text.push_byte(98); }
          let s = text.as_str();
          let mut right = 0;
          for i in 0..20 {
            let mut sb = StrBuf.new();
            for _j in 0..(900000 + i) { sb.push_byte(97); }
            if Str.len(sb.as_str()) == 900000 + i { right = right + 1; }
            spawn { r.send(eat(take sb)); }
            while r.len() == 0 { }
            if i % 2 == 0 {
              let mut next = StrBuf.with_capacity(1000000);
              next.push_str("xy");
              if Str.len(next.as_str()) == 2 { right = right + 1; }
            } else {
              let next = Str.slice(s, 0, 990000 + i);
              if Str.len(next) == 990000 + i { right = right + 1; }
            }
            let _n = r.recv();
          }
          Task.join_all();
          right
        }"#;
    gives_compiled(source, "40");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn find_byte_stays_within_the_current_string() {
    let source = r#"module scan
        fn search(s: str, b: u64, start: u64) -> i64 {
            Str.find_byte(s, b, start)
        }
        fn main() -> u64 {
            if Str.find_byte("", 0, 0) != -1 { return 1; }
            if search("abc", 0, 0) != -1 { return 2; }
            if search("abc", 97, 3) != -1 { return 3; }
            if search("abc", 97, 99999999) != -1 { return 4; }
            let mut sb = StrBuf.with_capacity(128);
            let mut index: i64 = 0;
            for i in 0..65 {
                sb.clear();
                for _j in 0..i { sb.push_byte(120); }
                sb.push_str(",12345,");
                let s = sb.as_str();
                if search(s, 44, 0) != index { return 10; }
                if search(s, 300, 0) != index { return 5; }
                if search(s, 44, i + 1) != index + 6 { return 6; }
                if search(s, 44, i + 7) != -1 { return 7; }
                if search(s, 97, 0) != -1 { return 8; }
                if Str.parse_u64_at(s, i + 1) != 12345 { return 9; }
                index = index + 1;
            }
            42
        }"#;
    runs(source, ENGINES, "42");
}

#[test]
fn runtime_parse_u64_at_matches_scalar_at_every_offset() {
    use axiom::jit_rt::axiom_str_parse_u64_at;
    use std::ffi::CString;

    // Each separator falls in every lane of an 8- or 16-byte block as the start moves.
    let mut input = Vec::new();
    for stop in (1..=u8::MAX).filter(|b| !b.is_ascii_digit()) {
        input.extend_from_slice(b"314159265358979323846264338327950");
        input.push(stop);
    }
    // End on digits to exercise short tails and repeated overflow without a separator.
    input.extend_from_slice(&b"98765432101234567".repeat(17));
    let text = CString::new(input).unwrap();
    let bytes = text.as_bytes();
    for start in 0..=bytes.len() {
        let expected = bytes[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .fold(0u64, |n, &b| {
                n.wrapping_mul(10).wrapping_add(u64::from(b - b'0'))
            });
        // SAFETY: text stays alive and immutable for all calls using its cached length.
        let actual = unsafe { axiom_str_parse_u64_at(text.as_ptr().cast(), start as u64) };
        assert_eq!(actual, expected, "start={start}");
    }

    // SAFETY: the runtime accepts null and checks the position before indexing.
    unsafe {
        assert_eq!(axiom_str_parse_u64_at(text.as_ptr().cast(), u64::MAX), 0);
        assert_eq!(axiom_str_parse_u64_at(c"".as_ptr().cast(), 0), 0);
        assert_eq!(axiom_str_parse_u64_at(std::ptr::null(), 0), 0);
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn parse_u64_at_stops_at_each_digit_boundary_and_wraps() {
    let source = r#"module digits
        fn main() -> u64 {
            let mut sb = StrBuf.new();
            sb.push_str("9187:18446744073709551623");
            let s = sb.as_str();
            if Str.parse_u64_at(s, 4) != 0 { return 1; }
            if Str.parse_u64_at(s, 3) != 7 { return 2; }
            if Str.parse_u64_at(s, 2) != 87 { return 3; }
            if Str.parse_u64_at(s, 1) != 187 { return 4; }
            if Str.parse_u64_at(s, 0) != 9187 { return 5; }
            if Str.parse_u64_at(s, 5) != 7 { return 6; }
            if Str.parse_u64_at(s, 15) != 3709551623 { return 7; }
            if Str.parse_u64_at(s, Str.len(s)) != 0 { return 8; }
            42
        }"#;
    runs(source, ENGINES, "42");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn find_byte_reaches_the_last_byte_from_short_and_long_offsets() {
    let source = r#"module tail
        fn main() -> u64 {
            let mut sb = StrBuf.new();
            sb.push_byte(44);
            for _i in 0..128 { sb.push_byte(120); }
            sb.push_byte(44);
            let s = sb.as_str();
            for start in 1..130 {
                if Str.find_byte(s, 44, start) != 129 { return 1; }
                if Str.find_byte(s, 0, start) != -1 { return 2; }
            }
            42
        }"#;
    runs(source, ENGINES, "42");
}

#[test]
fn a_scan_with_reused_key_buffer_keeps_the_text_length_cached() {
    let source = r#"module scan_key
        fn main() -> u64 {
            let mut text = StrBuf.new();
            while Str.len(text.as_str()) < 4000000 {
                text.push_str("alpha beta gamma delta ");
            }
            let s = text.as_str();
            let mut m = Map<str, u64>.new();
            m.set("alpha", 1);
            m.set("beta", 2);
            m.set("gamma", 3);
            m.set("delta", 4);
            let mut key = StrBuf.new();
            let mut i = 0;
            let mut sum = 0;
            while i < Str.len(s) {
                let b = Str.byte_at(s, i);
                if b == 32 {
                    sum = sum + m.get_or(key.as_str(), 0);
                    key.clear();
                } else {
                    key.push_byte(b);
                }
                i = i + 1;
            }
            sum
        }"#;
    gives_compiled(source, "1739140");
}

#[test]
fn wasm_string_positions_above_u32_do_not_wrap() {
    for (source, expected) in [
        (
            r#"module m
fn g(p: u64) -> u64 { Str.parse_u64_at("123x", p) }
fn main() -> u64 { g(4294967297) * 1000 + g(1) }"#,
            "23",
        ),
        (
            r#"module m
fn g(a: u64, b: u64) -> u64 { let mut sb = StrBuf.new(); sb.push_slice("abcdef", a, b); sb.len() }
fn main() -> u64 { g(4294967296, 4294967299) * 1000 + g(1, 4294967298) * 100 + g(2, 100) * 10 + g(5, 2) }"#,
            "540",
        ),
        (
            r#"module m
fn f(s: str, from: u64) -> i64 { Str.find_byte(s, 98, from) }
fn main() -> i64 { f("abcb", 4294967296) }"#,
            "-1",
        ),
    ] {
        runs(source, &[&["run"]], expected);
        assert_eq!(engines::wasm_main(source), expected, "Wasm: {source}");
    }
}
