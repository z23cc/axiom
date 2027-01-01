//! An error for a name from another language says how Axiom writes it.
use axiom::acp::analyze_source;

fn program(body: &str) -> String {
    format!(
        "module m
        fn f(s: str, n: u64, v: Vec<u64>, m: Map<str, u64>) -> u64 uses {{ Console, Io }} {{
            let mut w: Vec<u64> = [1]; let mut t = Map<str, u64>.new(); let mut b = StrBuf.new();
            {body}
            0
        }}
        fn main() -> u64 {{ 0 }}"
    )
}

/// The advice in the errors of `source`.
fn advice(source: &str) -> Vec<String> {
    let found = analyze_source(source).unwrap().tier0.diagnostics;
    found.into_iter().flat_map(|d| d.suggestions).collect()
}

/// Each row has a habit, a part of the advice, and the program that follows the advice.
#[test]
fn each_habit_has_advice_that_works() {
    for (habit, says, right) in [
        ("t.insert(s, n);", "m[key] = value", "t[s] = n;"),
        (
            "let _ = m.contains_key(s);",
            "m.has(key)",
            "let _ = m.has(s);",
        ),
        (
            "let _ = v.iter();",
            "for x in v",
            "for x in v { w[0] = x; }",
        ),
        ("w.append(n);", "v.push(x)", "w.push(n);"),
        (
            "let _ = s.trim();",
            "trim_ascii()",
            "let _ = s.trim_ascii();",
        ),
        (
            "for l in s.lines() {}",
            r#"split("\n")"#,
            r#"for l in s.split("\n") { Console.print(l); }"#,
        ),
        (
            "let _ = s.chars();",
            "s.byte_at(i)",
            "if s.len() > 0 { let _ = s.byte_at(0); }",
        ),
        (
            "let _ = s.substring(0, 1);",
            "s.slice(",
            "let _ = s.slice(0, 1);",
        ),
        (
            "let _ = s.parse();",
            "s.parse_u64()",
            "let _ = s.parse_u64();",
        ),
        (
            "let _ = s.find(s);",
            "s.find_byte(",
            "let _ = s.find_byte(97, 0);",
        ),
        (
            "let _ = v.is_empty();",
            "compare `len()` with 0",
            "w[0] = if v.len() == 0 { 1 } else { 2 };",
        ),
        ("let _ = s.length();", "use `len()`", "let _ = s.len();"),
        ("let _ = n.to_string();", r#"f"{x}""#, r#"let _ = f"{n}";"#),
        (
            "let _ = (n + 1).to_str();",
            r#"f"{x}""#,
            r#"let _ = f"{n + 1}";"#,
        ),
        ("let _ = s + s;", r#"f"{a}{b}""#, r#"let _ = f"{s}{s}";"#),
        (
            "let mut a = s; a += s;",
            r#"f"{a}{b}""#,
            r#"let mut a = s; a = f"{a}{s}"; Console.print(a);"#,
        ),
        (
            "b.append(s);",
            "b.push_str(s)",
            "b.push_str(s); b.push_u64(n); b.push_byte(n);",
        ),
        (
            "let _ = b.to_string();",
            "b.as_str()",
            "let _ = b.as_str();",
        ),
        ("println(s);", "Console.print(", r#"Console.print(f"{s}");"#),
        ("Io.println(s);", "Console.print(", "Console.print(s);"),
        (
            "let _ = read_file(s);",
            "Io.read_file(path)",
            "let _ = Io.read_file(s);",
        ),
        ("let _ = len(v);", "x.len()", "let _ = v.len();"),
    ] {
        let found = advice(&program(habit));
        assert!(found.iter().any(|a| a.contains(says)), "{habit}: {found:?}");
        let report = analyze_source(&program(right)).unwrap();
        assert!(
            !report.tier0.has_errors(),
            "{right}: {:?}",
            report.tier0.diagnostics
        );
    }
}

#[test]
fn a_text_that_is_added_gives_one_error() {
    let source =
        "module m fn f(a: str) -> str { let b: str = a + \"x\"; b } fn main() -> u64 { 0 }";
    let found = analyze_source(source).unwrap().tier0.diagnostics;
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn an_effect_from_another_language_has_advice() {
    let source = "module m fn main() -> u64 uses { Env } { 0 }";
    let found = advice(source);
    assert!(
        found.iter().any(|a| a.contains("the effect `Io`")),
        "{found:?}"
    );
}

#[test]
fn a_character_is_written_as_its_byte() {
    for (quoted, says) in [
        ("'a'", "the number 97"),
        (r"'\n'", "the number 10"),
        (r"'\''", "the number 39"),
        (r"'\\'", "the number 92"),
        ("'ab'", "between double quotes"),
    ] {
        let source = format!("module m fn main() -> u64 {{ {quoted} }}");
        let error = analyze_source(&source).unwrap_err().to_string();
        assert!(error.contains(says), "{quoted}: {error}");
    }
}
