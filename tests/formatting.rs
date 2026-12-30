//! The formatter, the printer of programs and the tools that edit source text, over the programs in
//! the repository.

use axiom::autofix::auto_fix_source;
use axiom::check::check_module;
use axiom::fmt::{comments, format_module, format_source, same_program};
use axiom::infer_specs::infer_specs_source;
use axiom::lexer::{tokenize, TokenKind};
use axiom::parser::parse_module;
use axiom::runtime::Interpreter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// The text of every string literal of a Rust file.
fn rust_strings(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if src[at..].starts_with("//") {
            at += src[at..].find('\n').unwrap_or(src.len() - at);
        } else if bytes[at] == b'r' && matches!(bytes.get(at + 1), Some(b'"' | b'#')) {
            let hashes = bytes[at + 1..].iter().take_while(|b| **b == b'#').count();
            let start = at + 2 + hashes;
            if bytes.get(start - 1) != Some(&b'"') {
                at += 1;
                continue;
            }
            let end = format!("\"{}", "#".repeat(hashes));
            let len = src[start..].find(&end).unwrap();
            out.push(src[start..start + len].to_string());
            at = start + len + end.len();
        } else if bytes[at] == b'"' {
            let mut text = String::new();
            let mut chars = src[at + 1..].char_indices().peekable();
            let mut end = src.len();
            while let Some((i, ch)) = chars.next() {
                match ch {
                    '"' => {
                        end = at + 1 + i + 1;
                        break;
                    }
                    '\\' => match chars.next().unwrap().1 {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        '\n' => while chars.next_if(|(_, c)| c.is_whitespace()).is_some() {},
                        ch => text.push(ch),
                    },
                    ch => text.push(ch),
                }
            }
            out.push(text);
            at = end;
        } else if src[at..].starts_with("'\"'") || src[at..].starts_with("'\\\"'") {
            at += 3;
        } else {
            at += src[at..].chars().next().unwrap().len_utf8();
        }
    }
    out
}

fn programs() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for dir in ["examples", "bootstrap", "src", "tests", "bench"] {
        let mut paths = Vec::new();
        files(&root.join(dir), "ax", &mut paths);
        for path in paths {
            let src = std::fs::read_to_string(&path).unwrap();
            parse_module(&src).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
            out.push((path.display().to_string(), src));
        }
    }
    for dir in ["src", "tests"] {
        let mut paths = Vec::new();
        files(&root.join(dir), "rs", &mut paths);
        // The programs in this file have tests of their own.
        paths.retain(|path| !path.ends_with(file!()));
        for path in paths {
            let src = std::fs::read_to_string(&path).unwrap();
            for (nth, text) in rust_strings(&src).into_iter().enumerate() {
                if text.contains("fn ") && parse_module(&text).is_ok_and(|m| !m.items.is_empty()) {
                    out.push((format!("{} string {nth}", path.display()), text));
                }
            }
        }
    }
    out
}

fn kinds(src: &str) -> Vec<TokenKind> {
    let tokens = tokenize(src).unwrap();
    tokens.into_iter().map(|t| t.kind).collect()
}

fn check(name: &str, src: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let module = parse_module(src).unwrap();
    let printed = format_module(&module);
    match parse_module(&printed) {
        Ok(again) if same_program(&module, &again) => {}
        Ok(_) => faults.push(format!("{name}: printed another program\n{printed}")),
        Err(e) => faults.push(format!(
            "{name}: printed text does not parse: {e:?}\n{printed}"
        )),
    }
    let text = format_source(src).unwrap();
    if kinds(&text) != kinds(src) || !same_program(&module, &parse_module(&text).unwrap()) {
        faults.push(format!("{name}: formatting changed the program\n{text}"));
    }
    if comments(&text).unwrap() != comments(src).unwrap() {
        faults.push(format!("{name}: formatting changed a comment\n{text}"));
    }
    let ink = |text: &str| text.split_whitespace().collect::<String>();
    if ink(&text) != ink(src) {
        faults.push(format!(
            "{name}: formatting changed more than space\n{text}"
        ));
    }
    if format_source(&text).unwrap() != text {
        faults.push(format!("{name}: formatting again changes the text\n{text}"));
    }
    faults
}

#[test]
fn every_program_of_the_repository_survives_formatting_and_printing() {
    with_large_stack(corpus);
}

/// The parser is recursive, and a test thread has a small stack.
fn with_large_stack(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(256 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

fn corpus() {
    let programs = programs();
    assert!(programs.len() > 500, "{}", programs.len());
    let faults: Vec<String> = programs
        .iter()
        .flat_map(|(name, src)| check(name, src))
        .collect();
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults[..faults.len().min(8)].join("\n\n")
    );
}

const HARD: &str = r##"// licence /* not a block
pure module hard // name

/* block
     with its own   layout */
import std::math as m; import other
@memo   @fast_math
fn  f<T: Show+Ord, U>(cb:fn(fn(u64)->u64, (u64, str)) -> u64|unit,mut v : Vec<Option<Vec<u64>>>)->fn(u64) -> (u64, u64)
// between the clauses
  requires {  v.len()>0 , true }
requires {} uses { Console }
  ensures |r| { r==1 } decreases (N)
{
let x = (if v.len()>1 { 1 } else { 2 }).max(3);
      (if x > 1 { 1 } else { 2 });
  (if x > 1 { x; } else { });
  let g = (|a, b| a).call; let h = || x;
  while (Empty {}).ok invariant { x>1 } invariant { x > 2 } decreases (Up.Down) { }
  if x == Shape.Empty { return; } else if x>2 { y *= 2; } else { t[1].f -= 1; }
  par_for i in 0..(N) reduce(+%: acc) { acc = acc +% i; }
  for (i, _) in v.enumerate() { } for (k, w) in make() { w; }
  let (a, mut b, _) = (b, a, 1); let mm = Map { "a": 1, "b": 2 };
  let s = f"{{x}} {a}}} {g(\"q{1}\")} \n \\ é"; let t = "a
     kept
b\t\"\\";
  let n = [i64.MIN, u64.MAX, 0xFF, 1_000]; let q = ?; let z = ?name ;
  Box<fn(u64) -> u64>.field; match x { St<Box<fn() -> u64>> => 1, St<A | B>(q) => 2, St<A | B>.C => 3 };
  match (Empty {}) { Some(_) => 1, None => 2 , Ok(v) if v.x > 1 => 1 Opt<u64>.Some(q) | St<Open>(q) => - - 1, St<Open> => 5, -3..=-1 => 2, "a\"\n" => 3, (1, _) => 4 };
  handle g(1)? with E { op(a) => a, stop => 0 }.x;
  @server { 1 }; @edge { 2 }; audit declassify(sanitize(taint(x))); old(x); comptime(1 + 2);
  t.0 = 3; t.0.1; (0..10).len();  x = a - b - c * (d - e) +% f << 2 & 1 | 7 ^ 3; !!a;
  parallel { spawn { } arena { } }
  if a { b } else { (if c { d; } else { }) }
}
impl<T> Show for Box<T> { priv fn a(mut self, x: u64) uses { E } { } pub fn b(self : Box<T>) { } }
impl (i64 | u64) { } impl (A | Vec<(B | C)>) for fn() -> u64 { }
type Nested = ((i64 | u64) | str) where true type Inner = Vec<str | (fn(u64) -> u64) | (fn() -> (bool | str))> where true
trait Show { fn a(take self) -> u64  fn b(self: Self); }
enum Shape { Empty, Dot { priv x: u64, y: Key<T> } A }
durable table T { priv id: Key<T>, name: Secret<Bob, Tainted<str>> } struct P<T> { priv a: (T), b: Vec<fn() -> u64> }
extern fn puts(s: str) uses { } extern fn quiet(); extern fn io() -> u64 uses { Io, Net };
type Small = u64 where self < 10 type Alias = fn(u64) -> u64;
effect E { fn op(a: u64) -> u64 fn stop(); }
test "the \"low\" \\ case" { } test ident { ?; }
priv fn last() { } /* the end */ // of it"##;

#[test]
fn every_form_of_the_language_survives_formatting_and_printing() {
    let faults = check("hard", HARD);
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn formatting_refuses_what_it_would_change() {
    for src in [
        // The last byte is a token to the lexer, until a line break follows it.
        "module m\nfn f() {\n/* comment }",
        "module m\ntype T = Res where x/* comment ?",
        // The parser gives the tuple a name with its position, which the layout changes.
        "module m\nfn f(p: (u64, u64), __tup_71: (u64, u64)) -> (u64, u64) {\n        let (a, b) = p;\n    __tup_71\n}\n",
        "module m\nfn f() -> str { \"__tup_1\" }\n",
        "module m\nfn f(s: S) -> str { f\"a{s.__map_2_1}\" }\n",
    ] {
        assert!(format_source(src).is_err(), "{src}");
    }
}

/// The other tests here believe `same_program` and `comments`.
#[test]
fn a_lost_marker_or_comment_is_a_difference() {
    let differ = [
        ("struct A { priv x: u64 }", "struct A { x: u64 }"),
        (
            "impl A { priv fn f(self) { } }",
            "impl A { fn f(self) { } }",
        ),
        ("extern fn f() uses { };", "extern fn f();"),
        (r#"fn f() { f"{{n}}"; }"#, r#"fn f() { f"{n}"; }"#),
        ("fn f(mut v: u64) { }", "fn f(v: u64) { }"),
        ("fn f() { g(mut v); }", "fn f() { g(v); }"),
        ("fn f() { let mut v = 1; }", "fn f() { let v = 1; }"),
        ("fn f() uses { E } { }", "fn f() { }"),
        ("fn f() { a - (b - c); }", "fn f() { a - b - c; }"),
        ("fn f() { 1; }", "fn f() { 2; }"),
        (
            "fn f() { let (a, b) = p; b; }",
            "fn f() { let (a, b) = p; a; }",
        ),
        ("test \"a\" { }", "test \"b\" { }"),
    ];
    let module = |item: &str| parse_module(&format!("module m\n{item}\n")).unwrap();
    for (a, b) in differ {
        assert!(!same_program(&module(a), &module(b)), "{a} and {b}");
        // Another place in the text is no difference.
        let moved = format!("\n\n  /* c */ {}", a.replace(' ', "  "));
        assert!(same_program(&module(a), &module(&moved)), "{a}");
    }
    let expected = [
        "// licence /* not a block",
        "// name",
        "/* block\n     with its own   layout */",
        "// between the clauses",
        "/* the end */",
        "// of it",
    ];
    assert_eq!(comments(HARD).unwrap(), expected);
}

#[test]
fn the_formatter_indents_lines_and_never_joins_or_splits_them() {
    let src = "module g
import a; import b
struct P { x: u64,  y: u64 }


// about f
fn f(a:u64,b: u64)->u64
requires { a<9 }
  // between
      ensures |r| { r >= a }
{
let x=a+b;  // sum



   if x > 3 {
g(x,
x * 2);
  // last
      } else { x -= 1; }
x
.max(b)

}
";
    let expected = "module g
import a; import b
struct P { x: u64, y: u64 }

// about f
fn f(a: u64, b: u64) -> u64
    requires { a<9 }
    // between
    ensures |r| { r >= a }
{
    let x = a+b;  // sum

    if x > 3 {
        g(x,
            x * 2);
        // last
    } else { x -= 1; }
    x
        .max(b)
}
";
    assert_eq!(format_source(src).unwrap(), expected);
}

#[test]
fn formatting_and_printing_keep_what_a_program_computes() {
    let low = "fn low(x: u64) -> u64 { x % 7 }";
    for (items, value) in [
        (
            r#"fn main() -> u64 { let n = 12345; let s = f"{{n}}={n}"; Str.len(s) + low(9) }"#,
            "11",
        ),
        (
            "fn find(v: Vec<u64>, x: u64) -> Option<u64> { v.find_opt(|y| y == x) }
fn val(v: Vec<u64>, x: u64) -> u64 { match find(v, x) { Option<u64>.Some(s) => s.value, Option<u64>.None => 0 } }
fn main() -> u64 { val([1, 2], 2) + low(9) }",
            "4",
        ),
        (
            "fn twice(f: fn(u64) -> u64, x: u64) -> u64 { f(f(x)) }
fn inc(x: u64) -> u64 { x + 1 }
fn main() -> u64 { twice(inc, 1) + low(9) }",
            "5",
        ),
    ] {
        let src = format!("module m\n{low}\n{items}\n");
        let printed = format_module(&parse_module(&src).unwrap());
        let formatted = format_source(&src).unwrap();
        let annotated = infer_specs_source(&src).unwrap().annotated_source;
        assert_ne!(annotated, src);
        for text in [src, printed, formatted, annotated] {
            let m = parse_module(&text).unwrap();
            let result = Interpreter::new(&m, 42).call_fn("main", &mut []);
            assert_eq!(result.unwrap().display(), value, "{text}");
        }
    }
}

/// How many lines of `old` are missing in `new`, which has the others in the same order.
fn lost_lines(old: &str, new: &str) -> usize {
    let new: Vec<&str> = new.split('\n').collect();
    // The number of lines that `old` so far has in common with the start of `new`.
    let mut common = vec![0; new.len() + 1];
    for line in old.split('\n') {
        let above = common.clone();
        for (at, other) in new.iter().enumerate() {
            common[at + 1] = if line == *other {
                above[at] + 1
            } else {
                above[at + 1].max(common[at])
            };
        }
    }
    old.split('\n').count() - common[new.len()]
}

/// Whether `new` is `old` with nothing but clauses on lines of their own in front of a block.
fn adds_only_clauses(old: &str, new: &str) -> Result<(), String> {
    let clause = |line: &&str| {
        let words = ["requires { ", "ensures |", "decreases { ", "invariant { "];
        words.iter().any(|word| line.trim_start().starts_with(word))
    };
    let mut lines = new.split('\n');
    for line in old.split('\n') {
        let mut rest = line;
        let mut next = lines.next();
        if next.is_some_and(|next| clause(&next) && !line.starts_with(next)) {
            // The block after new clauses gets the indentation of its header.
            rest = line.trim_start();
            next = lines.find(|line| !clause(line)).map(str::trim_start);
        }
        // Clauses in front of a block divide its line.
        while next.is_some_and(|part| part != rest) {
            let part = next.unwrap();
            let after = rest.strip_prefix(part).filter(|_| !part.trim().is_empty());
            rest = after
                .ok_or(format!("{rest:?} became {part:?}"))?
                .trim_start();
            next = lines.find(|line| !clause(line)).map(str::trim_start);
        }
        next.ok_or(format!("{line:?} is lost"))?;
    }
    lines
        .next()
        .map_or(Ok(()), |line| Err(format!("{line:?} is new")))
}

/// Run infer-specs or fix on `src` and tell whether the text changed.
fn check_tool(infer: bool, src: &str) -> Result<bool, String> {
    let (new, changes) = if infer {
        if check_module(&parse_module(src).unwrap()).has_errors() {
            assert!(infer_specs_source(src).is_err(), "{src}");
            return Ok(false);
        }
        let report = infer_specs_source(src)?;
        (report.annotated_source, report.inferred.len())
    } else {
        let report = auto_fix_source(src)?;
        if !report.refused.is_empty() {
            return Err(format!("refused {:?}", report.refused));
        }
        (report.fixed_source, report.applied_fixes.len())
    };
    parse_module(&new).map_err(|e| format!("does not parse: {e:?}\n{new}"))?;
    if comments(&new).unwrap() != comments(src).unwrap() {
        return Err(format!("a comment is lost or in another place\n{new}"));
    }
    if infer {
        adds_only_clauses(src, &new).map_err(|e| format!("{e}\n{new}"))?;
    }
    // One repair can add `mut` to several bindings of the same name.
    let without_mut = |text: &str| text.replace("mut ", "");
    let lost = lost_lines(&without_mut(src), &without_mut(&new));
    if lost > changes {
        return Err(format!(
            "{changes} changes, but {lost} lines are lost\n{new}"
        ));
    }
    Ok(new != src)
}

/// `src` with a numbered comment in front of every token that has space there.
fn commented(src: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (nth, token) in tokenize(src).unwrap().iter().enumerate() {
        let gap = &src[at..token.span.start];
        out.push_str(gap);
        if !gap.is_empty() && gap.trim().is_empty() {
            out.push_str(&match nth % 3 {
                0 => format!("// {nth}\n"),
                1 => format!("/* {nth} */ "),
                _ => format!("/* {nth}\n   {nth} */"),
            });
        }
        out.push_str(&src[token.span.start..token.span.end]);
        at = token.span.end;
    }
    out + &src[at..]
}

#[test]
fn tools_keep_every_line_and_comment_that_they_do_not_change() {
    with_large_stack(tools_on_corpus);
}

fn tools_on_corpus() {
    // Every source file, and the shorter ones of the many programs in Rust strings.
    let is_file = |name: &str| name.ends_with(".ax");
    // infer-specs needs many seconds for these files.
    let slow = |name: &str| {
        name.ends_with("gpu_crossover.ax") || name.ends_with("v30_apex_singularity.ax")
    };
    let mut programs = programs();
    programs.retain(|(name, src)| is_file(name) || src.len() <= 300);
    let files = programs.iter().filter(|(name, _)| is_file(name)).count();
    assert!(files > 70, "{files}");
    assert!(programs.len() > 500, "{}", programs.len());

    let next = AtomicUsize::new(0);
    let changed = [const { AtomicUsize::new(0) }; 2];
    let faults = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let thread = std::thread::Builder::new().stack_size(64 << 20);
            let work = || {
                while let Some((name, src)) = programs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    // `fix` has something to do if a binding that changes has no `mut`.
                    let broken = src.replacen("let mut ", "let ", 1);
                    let mut cases = Vec::new();
                    if src.len() <= 300 {
                        cases.push((true, commented(src)));
                        cases.push((false, commented(&broken)));
                    }
                    if !slow(name) {
                        cases.push((true, src.clone()));
                    }
                    cases.push((false, broken));
                    for (infer, text) in cases {
                        match check_tool(infer, &text) {
                            Ok(new) => {
                                changed[usize::from(infer)]
                                    .fetch_add(usize::from(new), Ordering::Relaxed);
                            }
                            Err(why) => {
                                let tool = if infer { "infer-specs" } else { "fix" };
                                let fault = format!("{name}, {tool}: {why}\nfrom\n{text}");
                                faults.lock().unwrap().push(fault);
                            }
                        }
                    }
                }
            };
            thread.spawn_scoped(scope, work).unwrap();
        }
    });
    let faults = faults.into_inner().unwrap();
    assert!(
        faults.is_empty(),
        "{} faults\n{}",
        faults.len(),
        faults[..faults.len().min(4)].join("\n\n")
    );
    let changed = changed.map(AtomicUsize::into_inner);
    assert!(changed.iter().all(|n| *n > 200), "{changed:?}");
}
