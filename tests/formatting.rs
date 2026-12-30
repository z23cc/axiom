//! The formatter and the printer of programs, over every program in the repository.

use axiom::fmt::{comments, format_module, format_source, same_program};
use axiom::lexer::{tokenize, TokenKind};
use axiom::parser::parse_module;
use std::path::{Path, PathBuf};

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
    if format_source(&text).unwrap() != text {
        faults.push(format!("{name}: formatting again changes the text\n{text}"));
    }
    faults
}

#[test]
fn every_program_of_the_repository_survives_formatting_and_printing() {
    // The parser is recursive, and a test thread has a small stack.
    let test = std::thread::Builder::new().stack_size(256 << 20);
    test.spawn(corpus).unwrap().join().unwrap();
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
  match (Empty {}) { Some(_) => 1, None => 2 , Ok(v) if v.x > 1 => 1 Opt<u64>.Some(q) | St<Open> => - - 1, -3..=-1 => 2, "a\"\n" => 3, (1, _) => 4 };
  handle g(1)? with E { op(a) => a, stop => 0 }.x;
  @server { 1 }; audit declassify(sanitize(taint(x))); old(x); comptime(1 + 2);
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
