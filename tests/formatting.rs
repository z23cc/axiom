//! The formatter, the printer of programs and the tools that edit source text, over the programs in
//! the repository.

use axiom::ai::program::Program;
use axiom::ai::syntax_fix::{Respelled, respell};
use axiom::ast::{Item, Module};
use axiom::autofix::auto_fix;
use axiom::check::check_module;
use axiom::fmt::{comments, format_module, format_source, same_program};
use axiom::infer_specs::{infer_file, infer_specs_source};
use axiom::lexer::{TokenKind, tokenize};
use axiom::parser::parse_module;
use axiom::runtime::Interpreter;
use axiom::workspace::{Sources, load_workspace};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// The spellings that a syntax tree does not record, so the printer picks them.
const PRINTED: &[&str] = &[
    "SYNTAX_FIELD_INIT",
    "SYNTAX_IF_SEMICOLON",
    "SYNTAX_IMPORT_SEMICOLON",
    "SYNTAX_MAP_TYPE",
    "SYNTAX_MODULE_SEMICOLON",
    "SYNTAX_NUMBER",
    "SYNTAX_PAYLOAD_PATTERN",
    "SYNTAX_PRIV",
    "SYNTAX_RANGE_NEW",
    "SYNTAX_REPEATED_CLAUSE",
    "SYNTAX_TEST_NAME",
    "SYNTAX_TUPLE_FIELD",
    "SYNTAX_TUPLE_TYPE",
    "SYNTAX_TUPLE_VALUE",
    "SYNTAX_TYPE_PARENS",
    "SYNTAX_UNIT_RETURN",
    "SYNTAX_UNIT_VARIANT",
];

fn has_old_text_call(src: &str) -> bool {
    let codes = |new: Respelled| {
        let left = new.left.into_iter().map(|left| left.code);
        new.applied.into_keys().chain(left).collect::<Vec<_>>()
    };
    respell(src).is_ok_and(|new| codes(new).contains(&"SYNTAX_TEXT_METHOD"))
}

fn check(name: &str, src: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let module = parse_module(src).unwrap();
    let printed = format_module(&module);
    match parse_module(&printed) {
        Ok(again) if same_program(&module, &again) => {}
        // A call of `Str` is a method in the printed text, which is a new spelling of it.
        Ok(again) if has_old_text_call(src) && format_module(&again) == printed => {}
        Ok(_) => faults.push(format!("{name}: printed another program\n{printed}")),
        Err(e) => faults.push(format!(
            "{name}: printed text does not parse: {e:?}\n{printed}"
        )),
    }
    // Told above if it does not parse.
    if let Ok(new) = respell(&printed) {
        let codes = new.applied.keys().copied();
        let codes = codes.chain(new.left.iter().map(|left| left.code));
        let old: Vec<_> = codes.filter(|code| PRINTED.contains(code)).collect();
        if !old.is_empty() {
            faults.push(format!("{name}: printed old spellings {old:?}\n{printed}"));
        }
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
import std::math as m; import other;
@memo   @fast_math
fn  f<T: Show+Ord, U>(cb:fn(fn(u64)->u64 uses { Clock , Io }, (u64, str)) -> u64|unit,mut v : Vec<Option<Vec<u64>>>)->(u64, u64)
// between the clauses
  requires {  v.len()>0 , true} uses { Console }
  ensures |r| { r==1 } decreases { (N) }
{
let x = (if v.len()>1 { 1 } else { 2 }).max(3);
      (if x > 1 { 1 } else { 2 });
  (if x > 1 { x; } else { });
  let g = (|a, b| a).call; let h = || x;
  while (new Empty {}).ok invariant { x>1 } invariant { x > 2 } decreases { (Up.Down) } { }
  if x == Shape.Empty { return; } else if x>2 { y *= 2; } else { t[1].f -= 1; }
  par_for i in 0..(N) reduce(+%: acc) { acc +%= i; }
  for (i, _) in v.enumerate() { } for (k, w) in make() { w; }
  let (a, mut b, _) = (b, a, 1); let mm = new Map { "a": 1, "b": 2 };
  let s = f"{{x}} {a}}} {g(\"q{1}\")} \n \\ é"; let t = "a
     kept
b\t\"\\";
  let n = [I64.MIN, U64.MAX, 0xFF, 1_000]; let q = ?; let z = ?name ;
  Box<(u64, u64)>.field; match x { St<Box<(u64, u64)>>.A => 1, St<A | B>.B as item => 2, St<A | B>.C => 3 };
  match (new Empty {}) { Some(_) => 1, None => 2 , Ok(value) if value.x > 1 => 1, Opt<u64>.Some as whole | St.Open as whole => - - 1, St.Open => 5, -3..=-1 => 2, "a\"\n" => 3, (1, _) => 4 };
  handle g(1)? with E { op(a) => a, stop() => 0 }.x;
  @server { 1 }; @edge { 2 }; audit declassify(sanitize(taint(x))); old(x); comptime(1 + 2);
  t.0 = 3; t.0.1; (0..10).len();  x = ((((a - b - c * (d - e)) +% f) << 2) & 1) | (7 ^ 3); !!a;
  parallel { spawn { } arena { } }
  if a { b } else { (if c { d; } else { }) }
}
impl<T> Show for Box<T> { fn a(mut self, x: u64) uses { E } { } pub fn b(self) { } }
impl (i64 | u64) { } impl (A | Vec<(B | C)>) for (u64, u64) { }
type Nested = ((i64 | u64) | str) where true; type Inner = Vec<str | (u64, u64) | (bool | str)> where true;
trait Show { fn a(take self) -> u64 uses { Io };  fn b(self, f: fn() -> (bool | str)); }
enum Shape { Empty, Dot { x: u64, y: Key<T> }, A }
durable table T { id: Key<T>, name: Secret<Bob, Tainted<str>> } struct P<T> { a: T, pub b: Vec<u64> }
extern fn puts(s: str) uses { }; extern fn quiet(); extern fn io() -> u64 uses { Io, Net };
extern fn lib__labs(x: i64) -> i64 uses { } = labs; extern fn same() = same; extern fn other()=quiet;
type Small = u64 where self < 10; type Alias = (u64, u64);
effect E { fn op(a: u64) -> u64; fn stop(); }
test "the \"low\" \\ case" { } test ident { ?; }
fn last() { } /* the end */ // of it"##;

#[test]
fn every_form_of_the_language_survives_formatting_and_printing() {
    let faults = check("hard", HARD);
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

/// The forms of each part of a random program, first the short ones. `$t` stands for one of the forms
/// of `t`, `$q` for an expression in a format string, and `#` for the number of this place.
const GRAMMAR: &[(char, &[&str], &[&str])] = &[
    (
        'i',
        &[
            "struct S# { }",
            "extern fn f#();",
            "extern fn f#() = puts;",
            "type A# = $t;",
            "impl $y { }",
        ],
        &[
            "pub struct S#<A, B> { a: $t, pub b: $t }",
            "@server durable table T# { a: $t, b: $t }",
            "enum E# { A, B { a: $t, b: $t }, C { a: $t } }",
            "typestate D#<A> { A { a: $t } }",
            "effect E# { fn a(x: $g) -> $t; fn b(); }",
            "trait R# { fn a(self) -> $t; fn b(mut self, x: $g); }",
            "impl<A> $y for $y { fn a(self, x: $g) -> $t uses { E } $b pub fn b(take self) $b }",
            "pub type A# = $t where $e;",
            "extern fn f#(a: $g, b: $t) -> $t uses { Ffi, lib::E };",
            "pub extern fn f#(a: $t) -> $t uses { } = c_f#;",
            "test \"a \\\"#\\\"\" $b",
            "fn f#(a: $g, mut b: $t, take c: $g) -> $t $b",
            "pub @memo @fast_math @gpu fn f#(a: $g) $b",
            "reactive fn f#() -> $t $b",
            "pub fn f#<A, B: Show + lib::Ord>(a: A) -> $t uses { E, lib::E } fails { Bad } requires { $e, $e } requires { $e } ensures |r| { $e } decreases { $e } $b",
            "fn f#() ensures { $e } decreases { $c } ensures { $e, $e } $b",
        ],
    ),
    (
        't',
        &[
            "u64", "i64", "f64", "bool", "str", "unit", "()", "T", "lib::T", "Vec<u64>", "Key<T>",
        ],
        &[
            "Vec<$t>",
            "Map<$t, $t>",
            "Option<$t>",
            "Pair<$t, $t>",
            "lib::Box<$t>",
            "Secret<Bob, $t>",
            "Tainted<$t>",
            "($t, $t)",
            "($t, $t, $t)",
            "($t)",
            "$t | $t",
        ],
    ),
    // The type of a parameter.
    (
        'g',
        &["u64", "T", "fn()"],
        &[
            "$t",
            "fn() -> $t",
            "fn($g)",
            "fn($g, $g) -> $t",
            "fn($g) uses { E }",
            "fn($g) -> $t uses { E, lib::E }",
        ],
    ),
    // A type that does not go on after a `|`.
    (
        'y',
        &["T", "u64"],
        &["Box<$t>", "Vec<$t>", "($t | $t)", "($t, $t)"],
    ),
    (
        'e',
        &[
            "1",
            "0xF_F",
            "2.50",
            "true",
            "\"a {b}\"",
            "\"\\\"q\\\" \\\\ \\n\\té\"",
            "()",
            "x",
            "T",
            "T.A",
            "I64.MIN",
            "U64.MAX",
            "?",
            "?h",
            "lib::x",
            "[]",
            "new T { }",
            "new Map { }",
            "x.0",
        ],
        &[
            "($e) $o ($e)",
            "($e) $o ($e)",
            "$l",
            "$l",
            "($l) $o ($l)",
            "-($e)",
            "!$e",
            "- -($e)",
            "!-($e)",
            "-(-$r).f",
            "$r",
            "|| $e",
            "|x, y| $e",
            "(0..$e)",
            "new Map { $e: $e, $e: $e }",
            "Vec<$t>.new($a)",
            "T.b($a)",
            "match $c { $k }",
            "if $c $b else $b",
            "if $c $b else if $c $b else $b",
            "handle $e with lib::E { a() => $e, b(x, y) => $e }",
            "@server $b",
            "audit declassify($e)",
            "sanitize($e)",
            "old($e)",
            "comptime($e)",
            "($e, $e, $e)",
        ],
    ),
    // A chain of operators, of one level and of two levels.
    (
        'l',
        &["((x + 1) -% x) - (x +% 2)", "(x * x / x % x) *% x"],
        &[
            "($r + $r - ($e)) -% $r +% $r",
            "($r * $r / ($l) % $r) *% $r",
            "($r == $r) != (($l) >= $r)",
            "(($r << $r) >> $r) << $r",
            "$r - $r * $r / $r + $r % $r - $r",
            "($r && $r) || $r || ($r && $r)",
            "($r < $r - $r - $r) == ($r + $r > $r)",
            "- -$r - -$r - !-$r",
            "$r - ($l) - ($r - $r)",
            "$r - (|x| $r) - $r && (|| $r) && $r",
        ],
    ),
    // An expression in front of a `.` or a `?`.
    (
        'r',
        &["x", "1", "2.5", "\"s\"", "?h", "T.A"],
        &[
            "($e)",
            "$r.f",
            "$r.0",
            "$r.m($a)",
            "$r?",
            "x[$e]",
            "f($a)",
            "[$e, $e]",
            "($e, $e)",
            "new T { a: $e, b: $e }",
            "new Box<$t> { a: $e }",
            "Opt<$t>.A",
            "new Opt<$t>.A { a: $e }",
            "f\"a{$q}{{b}}\\n{$q}\"",
            "match $c { $k }",
            "if $c $b else $b",
        ],
    ),
    // An expression in front of a block, including uppercase variables and explicit constructors.
    (
        'c',
        &["x", "T", "T.A", "x.0", "1", "(new T { })"],
        &[
            "($e)",
            "($e)",
            "($c) $o ($c)",
            "!$c",
            "|x| $c",
            "f($a)",
            "[$e]",
            "new T { a: $e }",
            "(new T { }).f",
            "Vec<$t>.new()",
            "@edge $b",
            "if $c $b else $b",
            "match $c { $p => $c, _ if $c => $c }",
        ],
    ),
    // An expression at the start of a statement.
    (
        'x',
        &["x", "1", "T.A"],
        &[
            "($e)",
            "-($e)",
            "[$e]",
            "|x| $e",
            "x $o ($e)",
            "f($a).m($a)",
            "match $c { $k }",
            "match $c { $k }.f",
        ],
    ),
    (
        'o',
        &[
            "||", "&&", "|", "^", "&", "==", "!=", "<", "<=", ">", ">=", "<<", ">>", "+", "-",
            "+%", "-%", "*", "*%", "/", "%",
        ],
        &[],
    ),
    ('a', &["", "x"], &["$e", "mut x, $e", "take $e, $e, $e"]),
    ('k', &["_ => $e"], &["$p => $e, $k", "$p if $e => $e, $k"]),
    (
        'p',
        &[
            "_",
            "1",
            "-2",
            "true",
            "\"s\"",
            "None",
            "let v#",
            "Some(v#)",
            "Ok(_)",
            "T.A",
            "T.A as v#",
        ],
        &[
            "($p, $p)",
            "($p, $p, $p)",
            "1 | -3..=-2 | 5..9",
            "Some(v#) | T.B as v#",
            "T.S as v#",
            "T<$t>.A",
            "Opt<$t>.Some as v#",
            "lib::Opt<$t, $t>.A",
            "lib::T.S",
        ],
    ),
    (
        'b',
        &["{ }", "{ x }", "{ x = 1; }"],
        &[
            "{ $x }",
            "{ $s }",
            "{ $s $s }",
            "{ $s $s $x }",
            "{ $s if $c $b else $b }",
        ],
    ),
    // A block without a value.
    ('n', &["{ }"], &["{ $s f(); }"]),
    (
        's',
        &["x = 1;", "return;", "break;", "continue;", "fail Bad;"],
        &[
            "let x = $e;",
            "let mut y: $t = $e;",
            "let (a, mut b, _): $t = $e;",
            "let (a, b) = ($e, $e);",
            "let rhs = $e; x += rhs;",
            "let rhs = $e; x.f -= rhs;",
            "let key = $e; let rhs = $e; t[key].f *= rhs;",
            "let key = $e; let rhs = $e; t[key] /= rhs;",
            "let rhs = $e; t.0 +%= rhs;",
            "return $e;",
            "fail Bad($e);",
            "$x;",
            "$x;",
            "if $c $b",
            "if $c $n else $n",
            "if $c $b else $b;",
            "if $c $b else if $c $b;",
            "while $c $b",
            "while $c invariant { $e, $e } decreases { $e } $b",
            "while $c decreases { $c } invariant { $e } $b",
            "for i in $c..$c $b",
            "for v in $c $b",
            "for (a, b) in $c $b",
            "for (_, b) in f($a).enumerate() $b",
            "par_for i in $c..$c $b",
            "par_for i in $c..$c reduce(+%: x) $b",
            "parallel $b",
            "spawn $b",
            "arena $b",
        ],
    ),
];

/// Writes random programs. The same start gives the same programs.
struct Writer {
    state: u64,
    places: usize,
}

impl Writer {
    fn below(&mut self, end: usize) -> usize {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut n = self.state;
        n = (n ^ (n >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((n ^ (n >> 31)) % end as u64) as usize
    }

    fn write(&mut self, part: char, depth: usize, out: &mut String) {
        let (_, short, long) = GRAMMAR.iter().find(|(name, ..)| *name == part).unwrap();
        let is_short = depth == 0 || long.is_empty() || self.below(4) == 0;
        let forms = if is_short { short } else { long };
        let form = forms[self.below(forms.len())];
        self.places += 1;
        let place = self.places.to_string();
        let mut chars = form.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '#' => out.push_str(&place),
                '$' => match chars.next().unwrap() {
                    'q' => {
                        let mut hole = String::new();
                        self.write('e', depth.saturating_sub(1), &mut hole);
                        out.push_str(&hole.replace('\\', "\\\\").replace('"', "\\\""));
                    }
                    part => self.write(part, depth.saturating_sub(1), out),
                },
                ch => out.push(ch),
            }
        }
    }
}

#[test]
fn long_chains_closures_in_chains_and_variables_named_par_for_survive_printing() {
    with_large_stack(|| {
        let chain = |ops: &str| ops.repeat(480 / ops.matches('x').count());
        for body in [
            format!("x{}", chain(" - x")),
            format!("x{}", chain(" +% x -% x")),
            format!("x{}", chain(" * x + x")),
            format!("x{}", chain(" && (x == x || x)")),
            format!("{}x", "!".repeat(300)),
            format!("{}x", "- ".repeat(300)),
            format!("{}x", "!-".repeat(150)),
            "let mut par_for = 2; par_for = 3; par_for += 1; par_for; par_for.f; par_for - 1"
                .into(),
            "par_for par_for in par_for..(par_for) { par_for(par_for); }".into(),
            "x - (|y| y) - x && (|| x) && (|| x)".into(),
            "for par_for in 0..3 { par_for[0] = par_for; } (par_for)".into(),
        ] {
            let faults = check(&body, &format!("module m\nfn f() {{ {body} }}"));
            assert!(faults.is_empty(), "{}", faults.join("\n\n"));
        }
    });
}

#[test]
fn random_programs_survive_formatting_and_printing() {
    with_large_stack(|| {
        let mut writer = Writer {
            state: 1,
            places: 0,
        };
        let mut faults = Vec::new();
        for nth in 0..3000 {
            let mut src = "module m\n".to_owned();
            writer.write('i', nth % 6, &mut src);
            if let Err(e) = parse_module(&src) {
                panic!("{e:?}\n{src}");
            }
            faults.extend(
                check(&src, &src)
                    .into_iter()
                    .map(|fault| (src.len(), fault)),
            );
        }
        faults.sort();
        let shortest: Vec<_> = faults.iter().take(3).map(|(_, fault)| &fault[..]).collect();
        assert!(
            faults.is_empty(),
            "{} faults\n{}",
            faults.len(),
            shortest.join("\n\n")
        );
    });
}

/// The items of `module` without what they know of the modules that they come from.
fn items_alone(module: &Module) -> Module {
    let mut alone = parse_module("module m").unwrap();
    alone.items = module.items.clone();
    for item in &mut alone.items {
        match item {
            Item::Struct(s) => s.origin_module = None,
            Item::Test(t) => t.origin_module = None,
            Item::Table(t) => t.declared = t.name.clone(),
            Item::Impl(im) => {
                for f in &mut im.methods {
                    f.origin_module = None;
                    // That of the trait, which the joined program does not print either.
                    f.is_priv &= im.trait_name.is_empty();
                }
            }
            Item::Fn(f) => (f.origin_module, f.is_priv) = (None, false),
            Item::ExternFn(f) => {
                (f.origin_module, f.is_priv) = (None, false);
                (f.trusted_stdlib, f.c_signature) = (false, None);
            }
            Item::Typestate(_) | Item::Effect(_) | Item::TypeAlias(_) | Item::Trait(_) => {}
        }
    }
    alone
}

#[test]
fn a_program_of_several_modules_survives_printing() {
    with_large_stack(|| {
        let root = std::env::temp_dir().join(format!("axiom-joined-{}", std::process::id()));
        let lib = "module lib
            pub extern fn labs(x: i64) -> i64 uses { Ffi };
            pub extern fn size(x: i64) -> i64 = llabs;
            pub struct P<T> { v: T, f: fn(fn(P<T>) -> u64, u64) -> (u64, T) }
            pub struct G { n: u64 }
            pub enum S { A, B { p: P<S> } }
            pub table T { k: Key<T>, s: Secret<Bob, Vec<P<S>>> }
            pub fn p() -> P<S> { new P<S> { v: S.A, f: |g, x| (x, S.A) } }
            pub fn f(s: S) -> u64 { match s { S.A => 1, S.B as b => 2 } }
            impl P<u64> { fn g(self) -> u64 { self.v } }
            test \"a\" { let (a, b) = (1, 2); assert(f(S.A) == a); }";
        let main = "module main
            import lib;
            struct S { p: lib::P<u64> }
            fn q(p: S) -> lib::G { let g = new lib::G { n: 1 }; g }
            fn labs(x: lib::S) -> u64 uses { lib::T } { let s = new lib::S.B { p: lib::p() }; lib::T.len() }
            fn main() -> i64 uses { Ffi } { sanitize(lib::labs(-3)) }
            test \"a\" { let (a, b) = (1, 2); }";
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("lib.ax"), lib).unwrap();
        std::fs::write(root.join("main.ax"), main).unwrap();
        let mut paths = vec![root.join("main.ax")];
        for dir in ["examples", "bootstrap", "src", "tests", "bench"] {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
            files(&dir, "ax", &mut paths);
        }
        let mut joined = 0;
        let mut faults = Vec::new();
        for path in paths {
            let Ok(program) = load_workspace(&path) else {
                continue;
            };
            joined += usize::from(program.files.len() > 1);
            let printed = format_module(&program.merged);
            match parse_module(&printed) {
                Ok(again) if same_program(&items_alone(&program.merged), &items_alone(&again)) => {}
                found => faults.push(format!("{}: {:?}\n{printed}", path.display(), found.err())),
            }
        }
        std::fs::remove_dir_all(root).unwrap();
        assert!(joined > 10, "{joined}");
        assert!(faults.is_empty(), "{} faults\n{}", faults.len(), faults[0]);
    });
}

#[test]
fn formatting_refuses_what_it_would_change() {
    for src in [
        // The last byte is a token to the lexer, until a line break follows it.
        "module m\nfn f() {\n/* comment }",
        "module m\ntype T = Res where x/* comment ?",
    ] {
        assert!(format_source(src).is_err(), "{src}");
    }
    for src in [
        "module m\nfn f(p: (u64, u64), __tup_71: (u64, u64)) -> (u64, u64) {\n        let (a, b) = p;\n    __tup_71\n}\n",
        "module m\nfn f(s: S) -> str { f\"a{s.__map_2_1}\" }\n",
    ] {
        let formatted = format_source(src).unwrap();
        assert!(same_program(
            &parse_module(src).unwrap(),
            &parse_module(&formatted).unwrap()
        ));
    }
}

/// The other tests here believe `same_program` and `comments`.
#[test]
fn a_lost_marker_or_comment_is_a_difference() {
    let differ = [
        ("struct A { pub x: u64 }", "struct A { x: u64 }"),
        ("impl A { pub fn f(self) { } }", "impl A { fn f(self) { } }"),
        ("extern fn f() uses { };", "extern fn f();"),
        ("extern fn f() = g;", "extern fn f();"),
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
import a; import b;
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
import a; import b;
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
            r#"fn main() -> u64 { let n = 12345; let s = f"{{n}}={n}"; s.len() + low(9) }"#,
            "11",
        ),
        (
            "fn find(v: Vec<u64>, x: u64) -> Option<u64> { v.find_opt(|y| y == x) }
fn val(v: Vec<u64>, x: u64) -> u64 { match find(v, x) { Some(s) => s, None => 0 } }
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

/// Whether the line `new` is `old` with more conditions at the end of the list in a clause.
fn extends_a_clause(old: &str, new: &str) -> bool {
    let same = old.chars().zip(new.chars()).take_while(|(a, b)| a == b);
    let (start, rest) = old.split_at(same.map(|(c, _)| c.len_utf8()).sum());
    let added = new[start.len()..].strip_suffix(rest);
    added.is_some_and(|added| added.starts_with(", ") || start.trim_end().ends_with([',', '{']))
}

/// What follows `part` in `line`, whose last clause can have more conditions in `part`.
fn after<'a>(line: &'a str, part: &str) -> Option<&'a str> {
    line.strip_prefix(part).or_else(|| {
        let (header, block) = line.split_at(line.rfind('{')?);
        extends_a_clause(header.trim_end(), part).then_some(block)
    })
}

/// Whether `new` is `old` with nothing but clauses on lines of their own in front of a block, and
/// conditions in the clauses that it had.
fn adds_only_clauses(old: &str, new: &str) -> Result<(), String> {
    let clause = |line: &&str| {
        let words = ["requires { ", "ensures |", "decreases { ", "invariant { "];
        words.iter().any(|word| line.trim_start().starts_with(word))
    };
    let mut lines = new.split('\n');
    for line in old.split('\n') {
        let mut rest = line;
        let mut next = lines.next();
        if next.is_some_and(|next| clause(&next) && after(line, next).is_none()) {
            // The block after new clauses gets the indentation of its header.
            rest = line.trim_start();
            next = lines.find(|line| !clause(line)).map(str::trim_start);
        }
        // Clauses in front of a block divide its line.
        while next.is_some_and(|part| part != rest && !extends_a_clause(rest, part)) {
            let part = next.unwrap();
            let after = after(rest, part).filter(|_| !part.trim().is_empty());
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

/// Run infer-specs or fix on the text `src` of `file` and tell whether the text changed.
fn check_tool(infer: bool, file: Option<&Path>, src: &str) -> Result<bool, String> {
    let (program, ws) = match file {
        Some(file) => {
            let mut sources = Sources::disk();
            sources.insert(file, src.to_owned());
            (Program::at(file), sources.load(file))
        }
        None => (Program::alone(), Sources::link_text(src)),
    };
    // `fix` has written the new spellings before its repairs, which `syntax_fix` tests.
    if !infer && ws.as_ref().is_err_and(|e| e.code.starts_with("SYNTAX_")) {
        return Ok(false);
    }
    if !ws
        .as_ref()
        .is_ok_and(|ws| !infer || !check_module(&ws.merged).has_errors())
    {
        let is_refused = if infer {
            infer_file(&program, src, false).is_err()
        } else {
            auto_fix(&program, src).is_err()
        };
        assert!(is_refused, "{src}");
        return Ok(false);
    }
    let (new, changes) = if infer {
        let report = infer_file(&program, src, false)?;
        (report.annotated_source, report.inferred.len())
    } else {
        let report = auto_fix(&program, src)?;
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
                        let file = is_file(name).then_some(Path::new(name));
                        match check_tool(infer, file, &text) {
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

#[test]
fn changing_literal_text_that_looks_like_a_tuple_temporary_changes_the_program() {
    for item in [
        r#"fn f() -> str { "__tup_1" }"#,
        r#"fn f(x: str) -> str { f"__tup_1{x}" }"#,
        r#"fn f(x: str) -> bool { match x { "__tup_1" => true, _ => false } }"#,
    ] {
        let source = format!("module m\n{item}\n");
        let before = parse_module(&source).unwrap();
        let after = parse_module(&source.replace("__tup_1", "__tup_2")).unwrap();
        assert!(!same_program(&before, &after), "{item}");
        assert!(format_source(&source).unwrap().contains("__tup_1"));
        assert!(format_module(&before).contains("__tup_1"));
    }
}

#[test]
fn renumbering_a_generated_tuple_temporary_preserves_the_function() {
    let first = |text: &str| {
        let source = format!(
            r#"module m
            fn first(p: (u64, u64)) -> u64 {{ let (x, y) = p; x }}
            fn other() -> str {{ "{text}" }}"#
        );
        let mut module = parse_module(&source).unwrap();
        module.items.truncate(1);
        items_alone(&module)
    };
    let a = first("plain");
    let b = first("__tup_9");
    assert_ne!(a.items, b.items);
    assert!(same_program(&a, &b));
}

#[test]
fn a_repair_extends_the_clause_that_is_there() {
    let part = "fn part(a: u64, b: u64) -> u64 requires { b != 0 } { a / b }\n";
    for (before, body) in [("", "a / b"), (part, "part(a, b)")] {
        let source = |more: &str| {
            format!(
                "module app\n{before}pub fn share(a: u64, b: u64) -> u64\n    requires {{ a > 1{more} }} // enough\n{{ {body} }}\nfn main() -> u64 {{ share(6, 2) }}\n"
            )
        };
        let root = crate::temp::temp_folder();
        crate::support::write_files(&root, &[("app.ax", &source(""))]);
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.args(["fix", "app.ax", "--write"]);
        let (_, out, err) = crate::support::process::run(command, &root);
        // A second `requires` would be old syntax.
        let text = std::fs::read_to_string(root.join("app.ax")).unwrap();
        assert_eq!(text, source(", b != 0"), "{out}{err}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
