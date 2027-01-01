//! A value that gets into a place of a type with a condition is checked at that moment.
use crate::engines;
use crate::support;

use axiom::ast::Module;
use axiom::parser::parse_module;
use axiom::runtime::interpreter::{Interpreter, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const TYPES: &str = "module m
type Pct = u64 where self <= 100;
type Nm = str where self.len() > 0;
struct P { a: u64, b: u64 }
type PP = P where self.a <= self.b;
struct K { p: Pct }
struct Q { p: PP }
struct B<T> { v: T }
enum Sh { Circle { r: Pct }, No }
enum Res<T> { Good { v: T }, Bad }
effect Ask { fn ask(x: u64) -> Pct; fn tell(x: Pct) -> u64; }
table T { c: Pct, d: u64 }
struct Row { c: u64, d: u64 }
impl P { fn inc(mut self, x: u64) { self.a = x; } }
fn bump(mut y: u64, x: u64) { y = x; }
fn bumpb(mut y: B<u64>, x: u64) { y = new B<u64> { v: x }; }
fn opt(x: u64) -> Option<u64> { Some(x) }
fn box(x: u64) -> B<u64> { new B<u64> { v: x } }
fn res(x: u64) -> Res<u64> { new Res<u64>.Good { v: x } }
fn two(x: u64) -> (u64, u64) { (x, 1) }
fn wants(o: Option<Pct>) -> u64 { 0 }
fn app(f: fn(u64) -> Pct, x: u64) -> u64 { f(x) }
fn give(f: fn(Pct) -> u64, x: u64) -> u64 { f(x) }
type Pcts = Vec<Pct>;
type Plain = Vec<u64>;
type ByKey = Map<u64, Pct>;
type May = Option<Pct>;
type Two = (Pct, u64);
type BPct = B<Pct>;
type Try = Result<Pct, str>;
type Again = Pcts;
type Same = Pct;
type Few = Vec<Pct> where self.len() < 3;
type First = Vec<u64> where self[0] <= 100;
struct H { v: Pcts, o: May }
type Byte = u8;
struct Bytewise { m: Map<u64, u8>, k: Map<u8, u64> }
fn setv<T>(mut m: Map<u64, T>, x: T) { m[1] = x; }
fn setk<T>(mut m: Map<T, u64>, x: T) { m[x] = 1; }
fn wantsa(o: May) -> u64 { 0 }
fn wantsv(v: Pcts) -> u64 { 0 }
fn wantsb(b: BPct) -> u64 { 0 }
";

/// Each one puts `x` into a place that takes 50 and not 1000.
const PLACES: &[(&str, &str)] = &[
    // A map keeps words, so a byte is checked like any other type.
    (
        "byte, map value",
        "let mut m = Map<u64, u8>.new(); m[1] = x;",
    ),
    (
        "byte, map value +=",
        "let mut m = Map<u64, u8>.new(); m[1] = 1; m[1] += x;",
    ),
    ("byte, map key", "let mut m = Map<u8, u64>.new(); m[x] = 1;"),
    ("byte, map lit value", "let m = new Map<u64, u8> { 1: x };"),
    ("byte, map lit key", "let m = new Map<u8, u64> { x: 1 };"),
    (
        "byte, alias value",
        "let mut m = Map<u64, Byte>.new(); m[1] = x;",
    ),
    (
        "byte, alias key",
        "let mut m = Map<Byte, u64>.new(); m[x] = 1;",
    ),
    (
        "byte, field map value",
        "let mut h = new Bytewise { m: Map.new(), k: Map.new() }; h.m[1] = x;",
    ),
    (
        "byte, field map value +=",
        "let mut h = new Bytewise { m: Map.new(), k: Map.new() }; h.m[1] = 1; h.m[1] += x;",
    ),
    (
        "byte, field map key",
        "let mut h = new Bytewise { m: Map.new(), k: Map.new() }; h.k[x] = 1;",
    ),
    (
        "byte, generic value",
        "let mut m = Map<u64, u8>.new(); setv(mut m, x);",
    ),
    (
        "byte, generic key",
        "let mut m = Map<u8, u64>.new(); setk(mut m, x);",
    ),
    ("let", "let a: Pct = x;"),
    ("assign", "let mut a: Pct = 1; a = x;"),
    ("assign +=", "let mut a: Pct = 1; a += x;"),
    ("field lit", "let k: K = new K { p: x };"),
    ("field write", "let mut k: K = new K { p: 1 }; k.p = x;"),
    ("field +=", "let mut k: K = new K { p: 1 }; k.p += x;"),
    ("variant", "let s: Sh = new Sh.Circle { r: x };"),
    (
        "part write",
        "let mut p: PP = new P { a: 1, b: 100 }; p.a = x;",
    ),
    (
        "first of two parts",
        "let mut p: PP = new P { a: 1, b: 100 }; p.a = x; p.b = 2000;",
    ),
    (
        "method on self",
        "let mut p: PP = new P { a: 1, b: 100 }; p.inc(x);",
    ),
    (
        "method on field",
        "let mut q: Q = new Q { p: new P { a: 1, b: 100 } }; q.p.inc(x);",
    ),
    ("mut arg", "let mut a: Pct = 1; bump(mut a, x);"),
    (
        "mut arg field",
        "let mut k: K = new K { p: 1 }; bump(mut k.p, x);",
    ),
    (
        "mut arg part",
        "let mut p: PP = new P { a: 1, b: 100 }; bump(mut p.a, x);",
    ),
    (
        "mut arg generic",
        "let mut b: B<Pct> = new B<Pct> { v: 1 }; bump(mut b.v, x);",
    ),
    (
        "mut arg inside",
        "let mut b: B<Pct> = new B<Pct> { v: 1 }; bumpb(mut b, x);",
    ),
    ("vec lit", "let v: Vec<Pct> = [1, x];"),
    ("vec push", "let mut v: Vec<Pct> = [1]; v.push(x);"),
    ("vec set", "let mut v: Vec<Pct> = [1]; v.set(0, x);"),
    ("vec index", "let mut v: Vec<Pct> = [1]; v[0] = x;"),
    ("vec index +=", "let mut v: Vec<Pct> = [1]; v[0] += x;"),
    ("map set", "let mut m: Map<u64, Pct> = Map.new(); m[1] = x;"),
    (
        "map index",
        "let mut m: Map<u64, Pct> = Map.new(); m[1] = x;",
    ),
    ("tuple", "let t: (Pct, u64) = (x, 1);"),
    ("generic lit", "let b: B<Pct> = new B<Pct> { v: x };"),
    (
        "generic write",
        "let mut b: B<Pct> = new B<Pct> { v: 1 }; b.v = x;",
    ),
    (
        "generic +=",
        "let mut b: B<Pct> = new B<Pct> { v: 1 }; b.v += x;",
    ),
    (
        "generic variant",
        "let b: Res<Pct> = new Res<Pct>.Good { v: x };",
    ),
    ("some", "let o: Option<Pct> = Some(x);"),
    ("ok", "let o: Result<Pct, str> = Ok(x);"),
    ("vec of some", "let o: Vec<Option<Pct>> = [Some(x)];"),
    ("option converted", "let o: Option<Pct> = opt(x);"),
    ("struct converted", "let b: B<Pct> = box(x);"),
    ("enum converted", "let b: Res<Pct> = res(x);"),
    ("tuple converted", "let t: (Pct, u64) = two(x);"),
    (
        "nested converted",
        "let o: Option<u64> = opt(x); let b: B<Option<Pct>> = new B<Option<Pct>> { v: o };",
    ),
    ("arg converted", "let o: Option<u64> = opt(x); wants(o);"),
    ("arg some", "wants(Some(x));"),
    ("closure result", "app(|y| y + 0, x);"),
    ("closure arg", "give(|y| y + 0, x);"),
    (
        "effect arg",
        "let r = handle Ask.tell(x) with Ask { tell(y) => 1, ask(y) => 1 };",
    ),
    (
        "handler result",
        "let r = handle Ask.ask(x) with Ask { tell(y) => 1, ask(y) => y };",
    ),
    ("insert", "T.insert(x, 1);"),
    ("insert row", "T.insert(new Row { c: x, d: 1 });"),
    ("column", "T.insert(1, 1); T[0].c = x;"),
    ("column +=", "T.insert(1, 1); T[0].c += x;"),
    (
        "text",
        "let s = if x > 100 { \"\" } else { \"a\" }; let n: Nm = s;",
    ),
    ("if value", "let a: Pct = if x > 5 { x } else { 1 };"),
    ("match value", "let a: Pct = match x { 0 => 1, _ => x };"),
    ("inside if", "if x > 5 { let v: Vec<Pct> = [x]; }"),
    // The type of the place is another name of a type with an argument.
    ("alias, vec lit", "let v: Pcts = [1, x];"),
    ("alias, vec index", "let mut v: Pcts = [1]; v[0] = x;"),
    ("alias, vec index +=", "let mut v: Pcts = [1]; v[0] += x;"),
    (
        "alias, map index",
        "let mut m: ByKey = Map.new(); m[1] = x;",
    ),
    ("alias, some", "let o: May = Some(x);"),
    ("alias, option converted", "let o: May = opt(x);"),
    ("alias, tuple", "let t: Two = (x, 1);"),
    ("alias, struct converted", "let b: BPct = box(x);"),
    (
        "alias, generic write",
        "let mut b: BPct = new B<Pct> { v: 1 }; b.v = x;",
    ),
    (
        "alias, generic +=",
        "let mut b: BPct = new B<Pct> { v: 1 }; b.v += x;",
    ),
    ("alias, field lit", "let h: H = new H { v: [x], o: None };"),
    (
        "alias, field some",
        "let h: H = new H { v: [1], o: Some(x) };",
    ),
    (
        "alias, field push",
        "let mut h: H = new H { v: [1], o: None }; h.v.push(x);",
    ),
    (
        "alias, vec in vec push",
        "let mut v: Vec<Pcts> = [[1]]; v[0].push(x);",
    ),
    ("alias, arg some", "wantsa(Some(x));"),
    ("alias, arg converted", "wantsa(opt(x));"),
    ("alias, arg vec lit", "wantsv([x]);"),
    ("alias, arg struct converted", "wantsb(box(x));"),
    ("alias, ok", "let o: Try = Ok(x);"),
    ("alias, vec in vec lit", "let w: Vec<Pcts> = [[x]];"),
    (
        "alias, nested",
        "let b: B<BPct> = new B<BPct> { v: box(x) };",
    ),
    ("alias of alias", "let mut v: Again = [1]; v[0] = x;"),
    ("alias of a condition", "let a: Same = x;"),
    // The vector has a condition of its own.
    ("condition on length, vec lit", "let v: Few = [x];"),
    (
        "condition on length, vec index",
        "let mut v: Few = [1]; v[0] = x;",
    ),
    (
        "condition on length, longer",
        "let v: Few = if x > 100 { [1, 1, 1] } else { [1] };",
    ),
    ("condition on element, vec lit", "let v: First = [x];"),
    (
        "condition on element, vec index",
        "let mut v: First = [1]; v[0] = x;",
    ),
    (
        "condition on element, +=",
        "let mut v: First = [1]; v[0] += x;",
    ),
    // The last number that fits in the type for 50, and the next one for 1000.
    ("u16 vec lit", "let v: Vec<u16> = [65535 + x / 1000];"),
    (
        "u16 vec push",
        "let mut v = Vec<u16>.new(); v.push(65535 + x / 1000);",
    ),
    (
        "u16 vec index",
        "let mut v: Vec<u16> = [1]; v[0] = 65535 + x / 1000;",
    ),
    ("u32 vec lit", "let v: Vec<u32> = [4294967295 + x / 1000];"),
    (
        "u32 vec push",
        "let mut v = Vec<u32>.new(); v.push(4294967295 + x / 1000);",
    ),
    (
        "u32 vec set",
        "let mut v: Vec<u32> = [1]; v.set(0, 4294967295 + x / 1000);",
    ),
    (
        "u32 vec index",
        "let mut v: Vec<u32> = [1]; v[0] = 4294967295 + x / 1000;",
    ),
    (
        "u32 map set",
        "let mut m: Map<u64, u32> = Map.new(); m.set(1, 4294967295 + x / 1000);",
    ),
    (
        "u32 map index",
        "let mut m: Map<u64, u32> = Map.new(); m[1] = 4294967295 + x / 1000;",
    ),
    (
        "u32 vec in map",
        "let mut m: Map<u64, Vec<u32>> = Map.new(); m.set(1, [4294967295 + x / 1000]);",
    ),
    (
        "u32 vec in vec",
        "let v: Vec<Vec<u32>> = [[4294967295 + x / 1000]];",
    ),
    (
        "i32 vec lit",
        "let i: i64 = if x > 100 { 2147483648 } else { 2147483647 }; let v: Vec<i32> = [i];",
    ),
    (
        "i32 vec push, negative",
        "let i: i64 = if x > 100 { -2147483649 } else { -2147483648 };
         let mut v = Vec<i32>.new(); v.push(i);",
    ),
    (
        "i32 vec index",
        "let i: i64 = if x > 100 { 2147483648 } else { 2147483647 };
         let mut v: Vec<i32> = [1]; v[0] = i;",
    ),
    (
        "i32 map set, negative",
        "let i: i64 = if x > 100 { -2147483649 } else { -2147483648 };
         let mut m: Map<u64, i32> = Map.new(); m.set(1, i);",
    ),
];

fn effects(body: &str) -> &str {
    if body.contains("T.insert") { "T, " } else { "" }
}

/// Whether `engine` refuses the one of `PLACES` or `PROGRAMS` with this name, also without a
/// condition. The interpreter runs them all.
fn refuses(engine: &str, name: &str) -> bool {
    match name {
        "insert row" | "a row with a generic column" => engine != "interpreter",
        "the only column is a struct" => !["interpreter", "./llvm"].contains(&engine),
        // Wasm has no tables.
        "insert" | "column" | "column +=" => engine == "Wasm",
        _ => false,
    }
}

type Places = Vec<(&'static str, &'static str)>;

/// The places that `engine` runs, and the ones that it refuses.
fn split(engine: &str) -> (Places, Places) {
    let runs = |(name, _): &(&str, &str)| !refuses(engine, name);
    PLACES.iter().copied().partition(runs)
}

/// Faults for another reason than a condition, if the wrong value 1000 gets here.
const LATE: &str = "let v = [1]; v[x / 100];";

/// A function `place0`, `place1`, ... for each one of `places`, which does `after` when `x` is in
/// the place.
fn functions(places: &[(&str, &str)], after: &str) -> String {
    let mut source = format!("{TYPES}fn after(x: u64) -> unit uses {{ Console }} {{ {after} }}\n");
    for (nth, (_, body)) in places.iter().enumerate() {
        let effects = effects(body);
        source += &format!(
            "pub fn place{nth}(x: u64) -> unit uses {{ {effects}Console }} {{ {body} after(x); }}\n"
        );
    }
    source
}

#[test]
fn the_interpreter_checks_each_place() {
    let module = parse_module(&functions(PLACES, LATE)).unwrap();
    for (nth, (name, _)) in PLACES.iter().enumerate() {
        let run = |x: u64| {
            let mut interpreter = Interpreter::new(&module, 1);
            interpreter
                .call_fn(&format!("place{nth}"), &mut [Value::U64(x)])
                .map_err(|fault| fault.display())
        };
        assert!(run(50).is_ok(), "{name}: {:?}", run(50));
        let fault = run(1000).expect_err(name);
        assert!(fault.starts_with("assertion failed: "), "{name}: {fault}");
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn the_jit_checks_each_place() {
    use axiom::codegen_x86_64::jit_run_native_entry;
    use axiom::jit_rt::JitError;

    let run = |places: &[(&str, &str)], nth: usize, x: u64| {
        let effects = effects(places[nth].1);
        let source = functions(places, LATE);
        let entry = format!("fn e() uses {{ {effects}Console }} {{ place{nth}({x}); }}");
        let module = parse_module(&(source + &entry)).unwrap();
        jit_run_native_entry(&module, "e").map(|_| ())
    };
    let (places, refused) = split("JIT");
    for (nth, (name, _)) in places.iter().enumerate() {
        assert_eq!(run(&places, nth, 50), Ok(()), "{name}");
        match run(&places, nth, 1000) {
            Err(JitError::Fault(fault)) if fault.starts_with("assertion failed") => {}
            other => panic!("{name}: {other:?}"),
        }
    }
    for place in refused {
        let end = run(&[place], 0, 50);
        assert!(matches!(end, Err(JitError::Unsupported(_))), "{end:?}");
    }
}

type Build = fn(&Module, &Path) -> Result<(), String>;

/// The engines that build a program, without the `check` that refuses one with a wrong value.
fn native_engines() -> Vec<(&'static str, Build)> {
    fn llvm(module: &Module, program: &Path) -> Result<(), String> {
        use axiom::codegen_llvm::compile_to_native;
        compile_to_native(module, &Default::default(), program, false).map(|_| ())
    }
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn fast(module: &Module, program: &Path) -> Result<(), String> {
        #[cfg(target_arch = "aarch64")]
        use axiom::codegen_arm64::compile_to_arm64_fast_linked as compile;
        #[cfg(target_arch = "x86_64")]
        use axiom::codegen_x86_64::compile_to_x86_64_fast_linked as compile;
        compile(module, program).map(|_| ())
    }
    vec![
        ("./llvm", llvm),
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        ("./fast", fast),
    ]
}

fn folder(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("axiom-places-{name}-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    root
}

#[test]
fn the_native_engines_check_each_place() {
    let program = |places: &[(&str, &str)]| {
        let mut source = functions(places, LATE);
        source += "fn main() -> u64 uses { T, Console, Io } {
            let place = Io.env(\"PLACE\").unwrap_or(\"\").parse_u64().unwrap_or(0);
            let x = Io.env(\"X\").unwrap_or(\"\").parse_u64().unwrap_or(0);\n";
        for nth in 0..places.len() {
            source += &format!("if place == {nth} {{ place{nth}(x); }}\n");
        }
        parse_module(&(source + "0 }")).unwrap()
    };
    let root = folder("table");
    for (engine, build) in native_engines() {
        let (places, refused) = split(engine);
        for place in refused {
            let built = build(&program(&[place]), &root.join("refused"));
            assert!(built.is_err(), "{engine} runs it: {}", place.0);
        }
        build(&program(&places), &root.join(engine)).unwrap();
        for (nth, (name, _)) in places.iter().enumerate() {
            for (x, code) in [("50", 0), ("1000", 102)] {
                let mut command = Command::new(engine);
                command.env("PLACE", nth.to_string()).env("X", x);
                let (status, out, err) = support::process::run(command, &root);
                let at = format!("{engine}, {name}, {x}: {out}{err}");
                assert_eq!(status.code(), Some(code), "{at}");
                assert_eq!(err.contains("assertion failed"), code != 0, "{at}");
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_proof_has_an_obligation_for_each_place() {
    use axiom::smt::{VerifyStatus, verify_module};

    let mut source = String::from(TYPES);
    for (nth, (_, body)) in PLACES.iter().enumerate() {
        // Without a limit, `+=` fails for an overflow.
        for (value, limit) in [("good", 50), ("wrong", 1000)] {
            let uses = if effects(body).is_empty() {
                ""
            } else {
                "uses { T }"
            };
            source += &format!(
                "fn {value}{nth}(x: u64) -> u64 {uses}
                     requires {{ x <= {limit} }} ensures |r| {{ r == 0 }} {{ {body} 0 }}\n"
            );
        }
    }
    let found = verify_module(&parse_module(&source).unwrap());
    let proof = |name: String| found.iter().find(|v| v.fn_name == name).unwrap();
    for (nth, (name, _)) in PLACES.iter().enumerate() {
        let (good, wrong) = (proof(format!("good{nth}")), proof(format!("wrong{nth}")));
        let (good_status, wrong_status, fault) = match *name {
            // No proof follows these.
            "closure result"
            | "closure arg"
            | "effect arg"
            | "handler result"
            | "alias, vec in vec push"
            | "byte, map lit value"
            | "byte, map lit key" => (VerifyStatus::FallbackSim, VerifyStatus::FallbackSim, ""),
            // `T` can have a row before the `insert`, so nothing is known about the first one.
            "column +=" => (
                VerifyStatus::ProofFailed,
                VerifyStatus::ProofFailed,
                "u64_overflow",
            ),
            _ => (
                VerifyStatus::Proven,
                VerifyStatus::ProofFailed,
                "refinement_violated",
            ),
        };
        assert_eq!(good.status, good_status, "{name}: {good:?}");
        assert_eq!(wrong.status, wrong_status, "{name}: {wrong:?}");
        let found = wrong.counterexample.as_ref().map_or("", |c| &c.fault);
        assert!(found.starts_with(fault), "{name}: {wrong:?}");
    }
}

/// What each engine but Wasm prints when it runs `main`, and how that ends: with a value or with
/// the fault of a condition. Nothing checks the program first. The JIT prints to the output of
/// this process.
fn ends(name: &str, source: &str) -> Vec<(&'static str, Option<String>, String)> {
    let module = parse_module(source).unwrap();
    let fault = |text: String| match text.split_once(':') {
        Some(("assertion failed", _)) => "assertion failed".to_string(),
        _ => text,
    };
    let mut interpreter = Interpreter::new(&module, 1);
    let end = match interpreter.call_fn("main", &mut []) {
        Ok(value) => value.display(),
        Err(found) => fault(found.display()),
    };
    let printed = interpreter.world.console_out.join(" ");
    let mut found = vec![("interpreter", Some(printed), end)];
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    found.push(
        match axiom::codegen_x86_64::jit_run_native_entry(&module, "main") {
            Ok(run) => ("JIT", None, run.value.display()),
            Err(found) => ("JIT", None, fault(found.to_string())),
        },
    );
    let root = folder(name);
    for (engine, build) in native_engines() {
        if let Err(refused) = build(&module, &root.join(engine)) {
            found.push((engine, None, format!("refused: {refused}")));
            continue;
        }
        let (status, out, err) = support::process::run(Command::new(engine), &root);
        let mut lines: Vec<_> = out.lines().collect();
        let end = match status.code() {
            Some(0) => lines.pop().unwrap().rsplit(' ').next().unwrap().to_string(),
            Some(102) if err.contains("assertion failed") => "assertion failed".to_string(),
            code => format!("{code:?} {err}"),
        };
        found.push((engine, Some(lines.join(" ")), end));
    }
    std::fs::remove_dir_all(root).unwrap();
    found
}

#[test]
fn an_addition_takes_the_key_then_the_value_and_then_the_place() {
    let steps = "fn key() -> u64 uses { Console } { Console.print(\"key\"); 0 }
        fn value(x: u64) -> u64 uses { Console } { Console.print(\"value\"); x }
        fn reset(x: u64) -> u64 uses { T } { T[0].c = 5; x }";
    for (nth, (body, printed, end)) in [
        (
            "T.insert(40, 1); T[key()].c += value(50);
             let mut v: Vec<Pct> = [40]; v[key()] += value(51);
             Console.print(\"after\"); T[0].c * 1000 + v[0]",
            "key value key value after",
            "90091",
        ),
        (
            "T.insert(40, 1); T[key()].c += value(70); Console.print(\"after\"); 0",
            "key value",
            "assertion failed",
        ),
        (
            "let mut v: Vec<Pct> = [40]; v[key()] += value(70); Console.print(\"after\"); 0",
            "key value",
            "assertion failed",
        ),
        ("T.insert(40, 1); T[0].c += reset(1); T[0].c", "", "6"),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!("{TYPES}{steps} fn main() -> u64 uses {{ T, Console }} {{ {body} }}");
        for (engine, found, found_end) in ends(&format!("add{nth}"), &source) {
            assert_eq!(found_end, end, "{engine}: {body}");
            assert!(
                found.as_ref().is_none_or(|found| found == printed),
                "{engine}: {body}: {found:?}"
            );
        }
    }

    // The same without a print, for the JIT and Wasm: the key adds a 1 to `log`, the value a 2.
    let log = "fn key(mut log: u64) -> u64 { log = log * 10 + 1; 0 }
        fn value(mut log: u64) -> u64 { log = log * 10 + 2; 50 }";
    let place = "let mut log = 0; let mut v: Vec<Pct> = [40]; v[key(mut log)] += value(mut log);";
    let source = format!("{TYPES}{log} fn main() -> u64 {{ {place} log * 1000 + v[0] }}");
    for (engine, _, end) in ends("log", &source) {
        assert_eq!(end, "12090", "{engine}");
    }
    engines::wasm_gives(&source, 12090);
    let column = "let mut log = 0; T.insert(40, 1); T[key(mut log)].c += value(mut log);";
    let main = format!("fn main() -> u64 uses {{ T }} {{ {column} log * 1000 + T[0].c }}");
    for (engine, _, end) in ends("log-column", &format!("{TYPES}{log} {main}")) {
        assert_eq!(end, "12090", "{engine}");
    }
}

/// Functions `f` with a place that a caller sees, and a call of each one.
const FUNCTIONS: &[(&str, &str)] = &[
    ("fn f(x: u64) -> Pct { x }", "f(1000);"),
    (
        "fn f(x: u64) -> Pct { if x > 5 { return x; } 1 }",
        "f(1000);",
    ),
    ("fn f(x: u64) -> Option<Pct> { Some(x) }", "f(1000);"),
    ("fn f(x: u64) -> B<Pct> { box(x) }", "f(1000);"),
    (
        "fn f(mut b: B<Pct>, x: u64) { b.v = x; }",
        "let mut b: B<Pct> = new B<Pct> { v: 1 }; f(mut b, 1000);",
    ),
    ("fn f(x: u64) -> May { Some(x) }", "f(1000);"),
    ("fn f(x: u64) -> BPct { box(x) }", "f(1000);"),
    (
        "fn f(mut b: BPct, x: u64) { b.v = x; }",
        "let mut b: BPct = new B<Pct> { v: 1 }; f(mut b, 1000);",
    ),
];

#[test]
fn a_function_checks_its_result_and_what_it_writes() {
    use axiom::smt::{VerifyStatus, verify_module};

    for (nth, (function, call)) in FUNCTIONS.iter().enumerate() {
        let source = format!("{TYPES}{function} fn main() -> u64 {{ {call} 7 }}");
        for (engine, _, end) in ends(&format!("function{nth}"), &source) {
            assert_eq!(end, "assertion failed", "{engine}: {function}");
        }
        let found = verify_module(&parse_module(&source).unwrap());
        let f = found.iter().find(|v| v.fn_name == "f").unwrap();
        assert_eq!(f.status, VerifyStatus::ProofFailed, "{function}: {f:?}");
        let fault = &f.counterexample.as_ref().unwrap().fault;
        assert_eq!(fault, "refinement_violated(Pct)", "{function}");
    }
}

/// A program of `PROGRAMS` where a value with a condition and one without it meet. A right and a
/// wrong `x` take the same branch, the one without the condition.
macro_rules! two_types {
    ($name:literal, $body:literal) => {
        (
            $name,
            concat!(
                "struct B<T> { v: T }
                 fn opt(x: u64) -> Option<u64> { Some(x) }
                 fn good() -> Option<Pct> { Some(1) }
                 fn box(x: u64) -> B<u64> { new B<u64> { v: x } }
                 fn right() -> B<Pct> { new B<Pct> { v: 1 } }
                 fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } { ",
                $body,
                " 0 }"
            ),
            "f(X)",
            "0",
        )
    };
}

/// Whole programs, where the names, the types and the contract of `f` count: the name, the
/// declarations with `f`, what `main` does with `X`, and what it gives for a right value.
const PROGRAMS: &[(&str, &str, &str, &str)] = &[
    (
        "a variable with the name of a part",
        "struct B<T> { v: T }
         fn box(x: u64) -> B<u64> { new B<u64> { v: x } }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 999 } {
             let b_v: u64 = 999; let b: B<Pct> = box(x); b_v
         }",
        "f(X)",
        "999",
    ),
    (
        "a method of a part of a result",
        "struct P { a: u64, b: u64 }
         type PP = P where self.a <= self.b;
         struct Q { p: PP }
         impl P { fn inc(mut self, x: u64) { self.a = x; } }
         fn make(mut n: u64) -> Q requires { n < 100 } ensures |r| { n == old(n) + 1 } {
             n += 1; new Q { p: new P { a: 1, b: 100 } }
         }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 1 } {
             let mut n: u64 = 0; make(mut n).p.inc(x); n
         }",
        "f(X)",
        "1",
    ),
    (
        "an option in an option",
        "fn two(x: u64) -> Option<Option<u64>> { Some(Some(x)) }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let o: Option<Option<Pct>> = two(x); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "a struct in a struct",
        "struct B<T> { v: T }
         fn two(x: u64) -> B<B<u64>> { new B<B<u64>> { v: new B<u64> { v: x } } }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let b: B<B<Pct>> = two(x); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "a tuple in a tuple",
        "fn two(x: u64) -> (u64, (u64, u64)) { (1, (x, 2)) }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let t: (u64, (Pct, u64)) = two(x); 0
         }",
        "f(X)",
        "0",
    ),
    (
        // The type parameter hides the table with its name.
        "a row with a generic column",
        "struct B<Tab> { v: Tab }
         table Tab { b: B<Pct>, d: u64 }
         struct Row { b: B<u64>, d: u64 }
         fn f(x: u64) -> u64 uses { Tab } requires { x <= LIMIT } ensures |r| { r == 0 } {
             Tab.insert(new Row { b: new B<u64> { v: x }, d: 1 }); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "unwrap_or",
        "fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let o: Option<Pct> = None; let y = o.unwrap_or(x); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "an argument of a type parameter",
        "fn wrap<T>(witness: Option<T>, x: T) -> Option<T> { Some(x) }
         fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let o: Option<Pct> = None; let p: Option<Pct> = wrap(o, x); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "the only column is a struct",
        "struct P { a: u64, b: u64 }
         type PP = P where self.a <= self.b;
         table Tab { p: PP }
         fn f(x: u64) -> u64 uses { Tab } requires { x <= LIMIT } ensures |r| { r == 0 } {
             Tab.insert(new P { a: x, b: 100 }); 0
         }",
        "f(X)",
        "0",
    ),
    (
        "the end of a body",
        "struct B<T> { v: T }
         fn box(x: u64) -> B<u64> { new B<u64> { v: x } }
         fn f(x: u64) -> B<Pct> requires { x <= LIMIT } ensures |r| { r.v == x } { box(x) }",
        "f(X).v",
        "50",
    ),
    (
        "a handler and no contract",
        "effect Ask { fn ask(x: u64) -> Pct; }
         fn f(x: u64) -> u64 { handle Ask.ask(x) with Ask { ask(y) => y } }",
        "f(X)",
        "50",
    ),
    (
        "`?` returns an error",
        "fn no(x: u64) -> Result<u64, u64> { Err(x) }
         fn f(x: u64) -> Result<u64, Pct> requires { x <= LIMIT } ensures |r| { true } {
             let v = no(x)?; Ok(v)
         }",
        "match f(X) { Ok(v) => 7, Err(e) => e }",
        "50",
    ),
    (
        "`?` returns None",
        "type Just = Option<u64> where self != None;
         fn some(x: u64) -> Option<u64> { if x <= 100 { Some(x) } else { None } }
         fn f(x: u64) -> Just requires { x <= LIMIT } { let v = some(x)?; Some(v + 1) }",
        "match f(X) { Some(v) => v, None => 7 }",
        "51",
    ),
    (
        "a union",
        "fn f(x: u64) -> u64 requires { x <= LIMIT } ensures |r| { r == 0 } {
             let u: Pct | str = x; 0
         }",
        "f(X)",
        "0",
    ),
    two_types!(
        "if, wrong last",
        "let o: Option<Pct> = if x < 5 { good() } else { opt(x) };"
    ),
    two_types!(
        "if, wrong first",
        "let o: Option<Pct> = if x >= 5 { opt(x) } else { good() };"
    ),
    two_types!(
        "match, wrong last",
        "let o: Option<Pct> = match x { 1 => good(), _ => opt(x) };"
    ),
    two_types!(
        "match, wrong first",
        "let o: Option<Pct> = match x < 5 { false => opt(x), true => good() };"
    ),
    two_types!(
        "if of a struct",
        "let b: B<Pct> = if x < 5 { right() } else { box(x) };"
    ),
    two_types!(
        "if in an if",
        "let o: Option<Pct> = if x < 5 { good() } else { if x < 7 { good() } else { opt(x) } };"
    ),
    two_types!(
        "if in an assignment",
        "let mut o: Option<Pct> = None; o = if x < 5 { good() } else { opt(x) };"
    ),
    two_types!(
        "if without a type",
        "let i = if x < 5 { good() } else { opt(x) }; let o: Option<Pct> = i;"
    ),
    two_types!(
        "a vector without a type",
        "let v = [good(), opt(x)]; let o: Option<Pct> = v[1];"
    ),
    two_types!(
        "get_or",
        "let mut m: Map<u64, Option<Pct>> = Map.new(); let o: Option<Pct> = m.get_or(1, opt(x));"
    ),
];

#[test]
fn a_program_checks_the_places_that_its_shape_can_hide() {
    use axiom::smt::{VerifyStatus, verify_module};

    let mut differences = Vec::new();
    for (nth, (name, source, main, right)) in PROGRAMS.iter().enumerate() {
        let (right_status, wrong_status, wrong) = match *name {
            // The call writes to a copy, which nothing reads.
            "a method of a part of a result" => {
                (VerifyStatus::Proven, VerifyStatus::Proven, *right)
            }
            // No proof follows these.
            "the only column is a struct" | "a handler and no contract" | "`?` returns None" => (
                VerifyStatus::FallbackSim,
                VerifyStatus::FallbackSim,
                "assertion failed",
            ),
            _ => (
                VerifyStatus::Proven,
                VerifyStatus::ProofFailed,
                "assertion failed",
            ),
        };
        let uses = if source.contains("table Tab") {
            "uses { Tab }"
        } else {
            ""
        };
        for (x, status, end) in [("50", right_status, *right), ("1000", wrong_status, wrong)] {
            let source = format!(
                "module m type Pct = u64 where self <= 100; {} fn main() -> u64 {uses} {{ {} }}",
                source.replace("LIMIT", x),
                main.replace('X', x)
            );
            let module = parse_module(&source).unwrap();
            let found = verify_module(&module);
            let f = found.iter().find(|v| v.fn_name == "f").unwrap();
            let fault = f.counterexample.as_ref().map_or("", |c| &c.fault);
            let is_place = fault.starts_with("refinement_violated");
            if f.status != status || is_place != (status == VerifyStatus::ProofFailed) {
                differences.push(format!("{name}, {x}: {:?} {fault}", f.status));
            }
            let mut found = ends(&format!("program{nth}"), &source);
            let wasm = match axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()) {
                Ok(_) => {
                    let code = "let end; try { end = main().toString(); } catch (e) { end =
                        e instanceof WebAssembly.RuntimeError ? 'assertion failed' : String(e);
                    } process.stdout.write(end);";
                    engines::wasm(&source, code)
                }
                Err(refused) => format!("refused: {refused}"),
            };
            found.push(("Wasm", None, wasm));
            for (engine, _, found) in found {
                if refuses(engine, name) {
                    if found == "assertion failed" || found.parse::<u64>().is_ok() {
                        differences.push(format!("{name}, {x}, {engine} runs it: {found}"));
                    }
                } else if found != end {
                    differences.push(format!("{name}, {x}, {engine}: {found}"));
                }
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn a_number_for_a_column_of_a_union_or_a_vector_is_refused() {
    for ty in ["Pct | str", "Vec<Pct>"] {
        let source = format!(
            "module m type Pct = u64 where self <= 100; table T {{ c: {ty} }}
             fn main() -> u64 uses {{ T }} {{ T.fill_seq(3, 100); 0 }}"
        );
        let check = axiom::check::check_module(&parse_module(&source).unwrap());
        let errors = check.diagnostics.iter().filter(|d| d.severity == "ERROR");
        let codes: Vec<_> = errors.map(|d| &d.code[..]).collect();
        assert_eq!(codes, ["UNCHECKED_COLUMN_WRITE"], "{ty}");
    }
}

const FIELDS: &str = "module m
type Pct = u64 where self <= 100;
type Never = u64 where self < 0;
struct S { a: Pct, n: i32 }
struct O { s: S }
struct B<T> { v: T }
enum E { A { a: Pct }, C { b: u64 } }
enum N { A { a: Never }, C { b: u64 } }
table T { c: Pct }
fn id(n: i32) -> i32 { n }
";

#[test]
fn a_proof_knows_the_condition_of_a_field_that_every_caller_meets() {
    use axiom::smt::{VerifyStatus, verify_module};

    for (nth, (function, name, call, right, wrong)) in [
        (
            "fn f(s: S) -> u64 USES ensures |r| { r <= 100 } { PRINT s.a }",
            "f",
            "f(new S { a: X, n: 1 })",
            "100",
            "101",
        ),
        (
            "fn f(o: O) -> u64 USES ensures |r| { r <= 100 } { PRINT o.s.a }",
            "f",
            "f(new O { s: new S { a: X, n: 1 } })",
            "100",
            "101",
        ),
        (
            "fn f(e: E) -> u64 USES ensures |r| { r <= 100 } {
                 PRINT match e { E.A as v => v.a, E.C as w => 0 }
             }",
            "f",
            "f(new E.A { a: X })",
            "100",
            "101",
        ),
        // The place that needs the condition is the argument of `id`.
        (
            "impl S { fn f(self) -> i32 USES { PRINT id(self.n) } }",
            "S.f",
            "new S { a: 1, n: X }.f()",
            "2147483647",
            "2147483648",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let proof = function.replace("USES", "").replace("PRINT", "");
        let found = verify_module(&parse_module(&format!("{FIELDS}{proof}")).unwrap());
        let f = found.iter().find(|v| v.fn_name == name).unwrap();
        assert_eq!(f.status, VerifyStatus::Proven, "{function}: {f:?}");

        let function = function
            .replace("USES", "uses { Console }")
            .replace("PRINT", "Console.print(\"reached\");");
        let main = |x: &str| {
            let call = call.replace('X', x);
            format!("{FIELDS}{function} fn main() -> i64 uses {{ Console }} {{ {call} }}")
        };
        for (x, printed, end) in [(right, "reached", right), (wrong, "", "assertion failed")] {
            for (engine, out, found) in ends(&format!("field{nth}"), &main(x)) {
                assert_eq!(found, end, "{engine}: {call}, {x}");
                let is_right = out.as_ref().is_none_or(|out| out == printed);
                assert!(is_right, "{engine}: {call}, {x}: {out:?}");
            }
        }
        // No proof covers a test, or follows the number that the loop gives.
        let test = format!(
            "{FIELDS}{function} fn main() -> u64 {{ 0 }}
             test \"wrong\" {{ let mut x = 1; while x < {wrong} {{ x *= 2; }} {}; }}",
            call.replace(
                'X',
                if name == "S.f" {
                    "I64.from_bits(x)"
                } else {
                    "x"
                }
            )
        );
        let (out, err) = support::cli(&test, &["test"], 1);
        let out = out + &err;
        assert!(out.contains("assertion failed"), "{out}");
        assert!(!out.contains("reached"), "{out}");
    }
}

/// None of these values has to meet the condition where a proof meets it, or the condition belongs
/// to another variant.
#[test]
fn a_proof_does_not_assume_a_condition_that_is_not_on_a_field() {
    use axiom::smt::{VerifyStatus, verify_module};

    for function in [
        "fn f() -> u64 uses { T } requires { T.len() > 0 } ensures |r| { r <= 100 } { T[0].c }",
        "fn f(v: Vec<Pct>) -> u64 requires { v.len() > 0 } ensures |r| { r <= 100 } { v[0] }",
        "fn f(o: Option<Pct>) -> u64 ensures |r| { r <= 100 } {
             match o { Some(x) => x, None => 0 }
         }",
        "fn f(b: B<Pct>) -> u64 ensures |r| { r <= 100 } { b.v }",
        "fn f(e: E) -> u64 ensures |r| { r <= 100 } { match e { E.A as v => v.a, E.C as w => w.b } }",
        // No value is an `N.A`, which says nothing about an `N.C`.
        "fn f(e: N) -> u64 ensures |r| { r <= 100 } { match e { N.A as v => 0, N.C as w => w.b } }",
    ] {
        let found = verify_module(&parse_module(&format!("{FIELDS}{function}")).unwrap());
        let f = found.iter().find(|v| v.fn_name == "f").unwrap();
        assert_eq!(f.status, VerifyStatus::ProofFailed, "{function}: {f:?}");
        let fault = &f.counterexample.as_ref().unwrap().fault;
        assert_eq!(fault, "postcondition_violated", "{function}");
    }
}

/// Functions that put `value` into a place of type `place`, where `v` is a parameter of type `from`.
fn conversions(from: &str, value: &str, place: &str) -> Vec<String> {
    let v = if value == "v" { "take v" } else { "v" };
    let uses = if place.starts_with("Channel<") {
        "uses { Task } "
    } else {
        ""
    };
    let mut functions = vec![
        format!(
            "fn get(w: {place}) -> u64 {{ 0 }} fn f({v}: {from}) -> u64 {uses}{{ get({value}) }}"
        ),
        format!(
            "struct H {{ w: {place} }}
             fn f({v}: {from}) -> u64 {uses}{{ let h = new H {{ w: {value} }}; 0 }}"
        ),
        format!("fn f({v}: {from}) -> {place} {uses}{{ {value} }}"),
    ];
    // With or without a condition, a variable takes an enum or a struct with a container in it only
    // from a call, and no second one.
    let same = format!("fn same(take v: {from}) -> {from} {{ v }}");
    let from_call = if value == "v" { "same(take v)" } else { value };
    if !value.starts_with("Some(") {
        functions.push(format!(
            "{same} fn f({v}: {from}) -> u64 {uses}{{ let w: {place} = {from_call}; 0 }}"
        ));
    }
    if !["Option<", "Tree<"].iter().any(|ty| place.starts_with(ty)) {
        functions.push(format!(
            "{same} fn f({v}: {from}, mut w: {place}) -> u64 {uses}{{ w = {from_call}; 0 }}"
        ));
    }
    if value == "v" {
        functions.push(format!(
            "fn get(mut w: {place}) -> u64 {{ 0 }} fn f(mut v: {from}) -> u64 {{ get(mut v) }}"
        ));
    }
    functions
}

#[test]
fn a_container_keeps_the_condition_of_its_elements() {
    let errors = |source: &str| -> Vec<(String, String)> {
        let check = axiom::check::check_module(&parse_module(source).unwrap());
        let errors = check.diagnostics.into_iter();
        let errors = errors.filter(|d| d.severity == "ERROR");
        errors.map(|d| (d.code, d.suggestions.join(" "))).collect()
    };
    let types = "type Pct = u64 where self <= 100;
        type Row = Vec<Pct>;
        type Num = u64;
        struct Node<T> { v: T, next: Option<Node<T>> }
        struct Tree<T> { v: T, kids: Vec<Tree<T>> }";

    let mut differences = Vec::new();
    for (plain, checked) in [
        ("Vec<u64>", "Vec<Pct>"),
        ("Vec<u64>", "Row"),
        ("Map<u64, u64>", "Map<u64, Pct>"),
        ("Option<Vec<u64>>", "Option<Vec<Pct>>"),
        ("Node<u64>", "Node<Pct>"),
        ("Tree<u64>", "Tree<Pct>"),
    ] {
        for (from, place) in [(plain, checked), (checked, plain)] {
            for function in conversions(from, "v", place) {
                let found = errors(&format!("module m {types} {function}"));
                let is_right = |(code, _): &(String, String)| code == "ELEMENT_CONDITION_MISMATCH";
                if found.is_empty() || !found.iter().all(is_right) {
                    differences.push(format!("{function}: {found:?}"));
                }
            }
        }
        for ty in [plain, checked] {
            for function in conversions(ty, "v", ty) {
                let found = errors(&format!("module m {types} {function}"));
                if !found.is_empty() {
                    differences.push(format!("{function}: {found:?}"));
                }
            }
        }
    }
    // Without a generic type, `Vec<Num>` is not a `Vec<u64>`, with or without a condition.
    let without = "type Num = u64; struct B<T> { v: T }";
    for (types, from, value, place) in [
        (types, "u64", "[]", "Vec<Pct>"),
        (types, "u64", "[1, 2]", "Vec<Pct>"),
        (types, "u64", "Vec<Pct>.new()", "Vec<Pct>"),
        (types, "u64", "Vec.new()", "Vec<Pct>"),
        (types, "u64", "Vec<Pct>.with_capacity(4)", "Vec<Pct>"),
        (types, "u64", "[1, 2]", "Row"),
        // The elements of a compact type are read as another type.
        (types, "u64", "[7]", "Vec<u8>"),
        (types, "u64", "[v]", "Vec<u8>"),
        (types, "u64", "[[7]]", "Vec<Vec<u8>>"),
        (types, "u64", "[1.5]", "Vec<f32>"),
        (types, "Vec<Pct>", "v.slice(0, 1)", "Vec<Pct>"),
        (types, "Vec<Pct>", "v.filter(|x| x > 1)", "Vec<Pct>"),
        (types, "Map<Pct, u64>", "v.keys()", "Vec<Pct>"),
        (types, "Map<u64, Pct>", "v.values()", "Vec<Pct>"),
        (types, "u64", "Some([1, 2])", "Option<Vec<Pct>>"),
        (types, "u64", "Map.new()", "Map<u64, Pct>"),
        (types, "u64", "Some(Map.new())", "Option<Map<u64, Pct>>"),
        (types, "u64", "Channel.new()", "Channel<Pct>"),
        (types, "u64", "Channel<Pct>.new()", "Channel<Pct>"),
        (types, "Row", "v", "Vec<Pct>"),
        (types, "Vec<Pct>", "v", "Row"),
        // The other name has no condition, or the module has none.
        (types, "Vec<u64>", "v", "Vec<Num>"),
        (without, "Vec<u64>", "v", "Vec<Num>"),
        (without, "Vec<Num>", "v", "Vec<u64>"),
        (without, "u64", "[1, 2]", "Vec<Num>"),
    ] {
        for function in conversions(from, value, place) {
            let found = errors(&format!("module m {types} {function}"));
            if !found.is_empty() {
                differences.push(format!("{function}: {found:?}"));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));

    // The suggestion leads to a program that `check` takes and every engine runs.
    let program = |convert: &str| {
        format!(
            "module m {types}
             fn percents(v: Vec<u64>) -> Vec<Pct> {{ {convert} }}
             fn main() -> u64 {{ let w = percents([50, 1000, 60]); w.len() * 1000 + w[0] + w[1] }}"
        )
    };
    let refused = errors(&program("v"));
    let hint = "put each element into it in a loop";
    assert!(refused.iter().any(|e| e.1.contains(hint)), "{refused:?}");
    let source = program(
        "let mut w: Vec<Pct> = []; let mut i = 0;
         while i < v.len() { let x = v[i]; if x <= 100 { w.push(x); } i += 1; }
         w",
    );
    support::cli(&source, &["check"], 0);
    engines::agree(&source, 2110);
}

/// The optimizer moves the loop over a column without a condition to the GPU, which has no checks.
#[test]
fn a_loop_over_a_column_checks_each_row() {
    for (nth, (column, end)) in [("c", "assertion failed"), ("d", "205")]
        .into_iter()
        .enumerate()
    {
        let source = format!(
            "{TYPES}fn main() -> u64 uses {{ T }} {{
                 let mut n = 0; while n < 3000 {{ T.insert(1, 1); n += 1; }}
                 for i in 0..T.len() {{ T[i].{column} = T[i].{column} *% 200 +% 5; }}
                 T[0].{column}
             }}"
        );
        for (engine, _, found) in ends(&format!("loop{nth}"), &source) {
            assert_eq!(found, end, "{engine}: {column}");
        }
    }
}

#[test]
fn a_right_value_is_not_refused() {
    for (body, value) in [
        // A vector of a small type gives back the last number that fits.
        ("let mut v: Vec<u8> = [1]; v.push(254 + 1); v[1]", 255),
        (
            "let v: Vec<u16> = [65535]; let w: Vec<u32> = [4294967295]; v[0] + w[0]",
            4295032830,
        ),
        (
            "let mut v: Vec<u8> = [1, 254 + 1]; v[0] = 44 + 1; v[1] = 45 + 1; v[0] * 1000 + v[1]",
            45046,
        ),
        (
            "let mut n: Nm = \"abc\"; n = \"ab\"; let o: Option<Nm> = Some(n); n.len()",
            2,
        ),
        ("let mut v: Plain = [1]; v[0] = 1000; v[0] += 1; 3", 3),
        // A variable without a type has no condition.
        ("let p: Pct = 5; let v = [p, 1000]; v[1]", 1000),
        // The method is over before the check, so what it writes first can be wrong for a while.
        (
            "let mut p: PP = new P { a: 1, b: 100 }; p.both(1000, 2000); p.a + p.b",
            3000,
        ),
    ] {
        let source = format!(
            "module m
             type Pct = u64 where self <= 100;
             type Nm = str where self.len() > 0;
             type Plain = Vec<u64>;
             struct P {{ a: u64, b: u64 }}
             type PP = P where self.a <= self.b;
             impl P {{ fn both(mut self, a: u64, b: u64) {{ self.a = a; self.b = b; }} }}
             fn main() -> u64 {{ {body} }}"
        );
        engines::agree(&source, value);
    }
}

/// A byte in a channel, and in a map or a channel of a task, ends the program as a `u16` does.
#[test]
fn a_channel_and_a_task_check_a_byte() {
    for (nth, body) in [
        "let c = Channel<TY>.new(); c.send(x); c.recv()",
        "let c: Channel<TY> = Channel.new(); pass(c, x); c.recv()",
        "let c = Channel<TY>.new(); spawn { c.send(x); } c.recv()",
        "let c = Channel<u64>.new();
         spawn { let mut m = Map<u64, TY>.new(); m[1] = x; c.send(m[1]); } c.recv()",
        "let c = Channel<TY>.new(); par_for i in 0..1 { c.send(x + i); } c.recv()",
    ]
    .iter()
    .enumerate()
    {
        for (ty, most) in [("u8", 255), ("Byte", 255), ("u16", 65535)] {
            let source = |x: u64| {
                format!(
                    "module m type Byte = u8;
                     fn pass<T>(c: Channel<T>, x: T) uses {{ Task }} {{ c.send(x); }}
                     fn f(x: u64) -> u64 uses {{ Task }} {{ {body} }}
                     fn main() -> u64 uses {{ Task }} {{ f({x}) }}"
                )
                .replace("TY", ty)
            };
            for (x, expected) in [
                (most, most.to_string()),
                (most + 1, "assertion failed".into()),
            ] {
                for (engine, _, end) in ends(&format!("task{nth}{ty}{x}"), &source(x)) {
                    assert!(end.contains(&expected), "{engine}: {ty} {x} {body}: {end}");
                }
            }
        }
    }
}

#[test]
fn wasm_checks_each_place() {
    let after = "Console.print(\"after\");";
    let (places, refused) = split("Wasm");
    for place in refused {
        let module = parse_module(&functions(&[place], after)).unwrap();
        let built = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default());
        assert!(built.is_err(), "{}", place.0);
    }
    let found = engines::wasm(
        &functions(&places, after),
        "let after;
         const mine = { ...env, console_str: () => { after = true; } };
         for (const x of [50n, 1000n]) for (let nth = 0; `place${nth}` in exports; nth++) {
             after = false;
             let end = 'returned';
             try {
                 new WebAssembly.Instance(wasm, { env: mine }).exports[`place${nth}`](x);
             } catch (e) {
                 end = e instanceof WebAssembly.RuntimeError ? 'trapped' : String(e);
             }
             console.log(`${x} ${nth} ${end} ${after}`);
         }",
    );
    let mut expected = String::new();
    for (x, end) in [(50, "returned true"), (1000, "trapped false")] {
        for nth in 0..places.len() {
            expected += &format!("{x} {nth} {end}\n");
        }
    }
    assert_eq!(found, expected);
}
