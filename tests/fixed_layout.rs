use crate::support;
use crate::temp;

use std::fs;

fn bare_ir(source: &str) -> String {
    let output = temp::temp_path("layout.ll");
    support::cli(
        source,
        &[
            "build",
            "--target",
            "x86_64-unknown-none",
            "--emit-llvm",
            "-o",
            output.to_str().unwrap(),
        ],
        0,
    );
    fs::read_to_string(output).unwrap()
}

fn check_rejects(source: &str, expected: &str) {
    let (status, out, err) = support::outcome(source, &[], &["check"]);
    // Parse errors go to stderr (1), static type errors to stdout (2).
    assert!(
        matches!(status.code(), Some(1 | 2)) && (err.contains(expected) || out.contains(expected)),
        "expected {expected:?} for {source}\n{status}: {out}{err}"
    );
}

fn assert_array_result(items: &str, body: &str, files: &[(&str, &str)], expected: u64) {
    let source = format!("module main\n{items}\nfn main() -> u64 {{ {body} }}\n");
    for args in [
        &["run"][..],
        &["build", "--target", "native", "-o", "./prog", "--run"],
    ] {
        let (out, _) = support::workspace(&source, files, args, 0);
        assert!(
            out.trim_end().ends_with(&format!(" {expected}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

#[test]
fn match_binding_keeps_the_fixed_array_inside_some() {
    assert_array_result(
        "",
        "let a: [u64; 2] = [1, 2]; let val = Some(a); match val { Some(x) => x[0], None => 0 }",
        &[],
        1,
    );
}

const PICK: &str = "fn pick<T>(a: [T; 2], i: u64) -> T { a[i] }";

#[test]
fn generic_fixed_array_parameter_infers_the_element_type() {
    assert_array_result(PICK, "pick([1, 2], 1)", &[], 2);
    assert_array_result(PICK, "pick([7; 2], 1)", &[], 7);
    assert_array_result(PICK, "let a: [u64; 2] = [5, 6]; pick(a, 1)", &[], 6);
}

#[test]
fn generic_fixed_array_infers_if_argument() {
    assert_array_result(PICK, "pick(if true { [3,4] } else { [4,5] }, 0)", &[], 3);
}

#[test]
fn generic_fixed_array_infers_nested_branches_with_local_repetition() {
    let choose = r#"fn choose(n: u64) -> u64 {
    pick(if n == 0 {
        let x = n + 3;
        [x; 2]
    } else {
        if n == 1 { [4, 5] } else { [n; 2] }
    }, 1)
}"#;
    assert_array_result(
        &format!("{PICK}\n{choose}"),
        "choose(0) * 100 + choose(1) * 10 + choose(2)",
        &[],
        352,
    );
}

#[test]
fn generic_fixed_array_infers_match_argument() {
    assert_array_result(
        PICK,
        "if pick(match Some(6) { Some(x) => [false, x == 6], None => [false; 2] }, 1) { 7 } else { 0 }",
        &[],
        7,
    );
}

#[test]
fn generic_fixed_array_branches_infer_the_callback_parameter_type() {
    for argument in [
        "if b { [x, x] } else { [v; 2] }",
        "if b { [x, x] } else { [v; 2] }",
    ] {
        let items = format!(
            r#"{PICK}
fn invoke<T>(x: T, f: fn(T) -> T) -> T {{ f(x) }}
fn wrap<T>(v: T, b: bool) -> T {{
    invoke(v, |x| pick({argument}, 1))
}}"#
        );
        assert_array_result(&items, "wrap(5, true)", &[], 5);
    }
}

#[test]
fn generic_fixed_array_literal_infers_the_loop_variable_type() {
    let wrap = r#"fn wrap<T>(a: Vec<T>, d: T) -> T {
    for x in a { return pick([x, x], 1); }
    d
}"#;
    assert_array_result(&format!("{PICK}\n{wrap}"), "wrap([5, 4], 0)", &[], 5);
}

#[test]
fn generic_fixed_array_arguments_require_consistent_types_and_length() {
    for (argument, error) in [
        ("[1, false]", "[TYPE_MISMATCH]"),
        ("[true, false]", "[RETURN_TYPE_MISMATCH]"),
        ("[1, 2, 3]", "array length"),
        ("if true { [1, 2] } else { [3; 3] }", "array length"),
        (
            "if true { [1, 2] } else { [true, false] }",
            "[TYPE_MISMATCH]",
        ),
    ] {
        let source = format!("module main\n{PICK}\nfn main() -> u64 {{ pick({argument}, 1) }}");
        check_rejects(&source, error);
    }
}

#[test]
fn imports_share_fixed_array_types_for_returns_and_arguments() {
    let lib = r#"module lib
pub fn words() -> [u64; 2] { [3, 4] }
pub fn head(a: [u64; 2]) -> u64 { a[0] }
"#;
    for (body, expected) in [
        ("let a: [u64; 2] = lib::words(); a[0]", 3),
        ("let a = lib::words(); a[0]", 3),
        ("let a: [u64; 2] = [5, 6]; lib::head(a)", 5),
        (
            "let local: [u64; 2] = [5, 6]; local[0] + lib::words()[1]",
            9,
        ),
    ] {
        assert_array_result("import lib;", body, &[("lib.ax", lib)], expected);
    }

    let items = format!("import lib;\n{PICK}");
    for (body, expected) in [
        ("let a = lib::words(); pick([a[0], a[1]], 1)", 4),
        ("let a = lib::words(); pick([a[0]; 2], 1)", 3),
    ] {
        assert_array_result(&items, body, &[("lib.ax", lib)], expected);
    }
}

#[test]
fn fixed_array_aliases_and_method_parameters_preserve_indexing() {
    assert_array_result(
        "type Words = [u64; 3];",
        "let a: Words = [1; 3]; a[1]",
        &[],
        1,
    );
    assert_array_result(
        "struct P { v: u64 } impl P { fn get(self, a: [u64; 3]) -> u64 { a[1] } }",
        "let t = new P { v: 1 }; t.get([2, 9, 17])",
        &[],
        9,
    );
}

#[test]
fn fixed_array_field_writes_and_closure_shadowing_preserve_values() {
    assert_array_result(
        "struct P { a: [u64; 2] } fn change(mut p: P) -> u64 { p.a[0] = 100; 42 }",
        "let mut p = new P { a: [2, 9] }; p.a[1] = change(mut p); p.a[0] + p.a[1]",
        &[],
        142,
    );
    assert_array_result(
        "fn apply(f: fn(Vec<u64>) -> u64, xs: Vec<u64>) -> u64 { f(xs) }",
        "let a: [u64; 2] = [1, 2]; apply(|a| a.len(), [1, 2, 3])",
        &[],
        3,
    );
}

#[test]
fn fixed_arrays_support_lists_repetition_indexing_and_length() {
    let source = r#"module fixed
fn update(i: u64) -> u64 {
    let mut words: [u64; 3] = [2, 9, 17];
    let fill: [u64; 3] = [10; 3];
    words[i] = words[2] + fill[1];
    words[1] + words[0] + fill[2] + words.len()
}
fn main() -> u64 { update(1) }
"#;
    let (out, _) = support::cli(
        source,
        &["build", "--target", "native", "-o", "./prog", "--run"],
        0,
    );
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
}

#[test]
fn a_page_table_embeds_its_fixed_array_without_a_heap() {
    let ir = bare_ir(
        r#"module fixed
#[repr(C)]
struct Table { words: [u64; 512] }
extern fn bare_volatile_write64(addr: u64, value: u64) uses { Ffi };
fn _start() uses { Ffi } {
    let words: [u64; 512] = [0; 512];
    let root = new Table { words };
    bare_volatile_write64(4096, root.words[511]);
}
"#,
    );
    let storage = ir
        .lines()
        .find_map(|line| {
            line.strip_prefix("%struct.Table = type { ")?
                .strip_suffix(" }")
        })
        .unwrap_or_else(|| panic!("missing table definition\n{ir}"));
    let fields = vec!["i64"; 512].join(", ");
    assert!(
        ir.contains(&format!("{storage} = type {{ {fields} }}")),
        "{ir}"
    );
}

#[test]
fn fmt_keeps_repr_at_column_one_after_the_module_header() {
    let source = "module layout\n#[repr(C)]\npub struct Foo { x: u64 }\n";
    let (out, _) = support::cli(source, &["fmt"], 0);
    assert_eq!(out, source);
}

#[test]
fn repr_preserves_c_field_order_packs_fields_and_aligns_stack_storage() {
    let ir = bare_ir(
        r#"module layout
#[repr(C)]
pub struct Natural { tag: bool, word: u64 }
#[repr(packed)]
struct Packed { tag: bool, word: u64 }
#[repr(C, align(4096))]
struct Page { word: u64 }
extern fn bare_volatile_write64(addr: u64, value: u64) uses { Ffi };
fn reset(mut page: Page) { page.word = 0; }
fn _start() uses { Ffi } {
    let normal = new Natural { tag: true, word: 41 };
    let packed = new Packed { tag: false, word: 1 };
    let mut page = new Page { word: 23 };
    reset(mut page);
    bare_volatile_write64(4096, page.word + normal.word + packed.word);
}
"#,
    );
    for marker in [
        "%struct.Natural = type { i1, i64 }",
        "%struct.Packed = type <{ i1, i64 }>",
        "%struct.Page = type { i64, [4088 x i8] }",
        "alloca %struct.Page, align 4096",
    ] {
        assert!(ir.contains(marker), "missing {marker}\n{ir}");
    }
}

#[test]
fn fixed_array_initializers_must_match_the_declared_length() {
    for init in ["[1, 2]", "[1; 4]"] {
        let source =
            format!("module fixed\nfn main() -> u64 {{ let words: [u64; 3] = {init}; words[0] }}");
        check_rejects(&source, "array");
    }
}

#[test]
fn invalid_representations_report_the_layout_error() {
    for (repr, expected) in [("unknown", "repr"), ("C, align(3)", "power of two")] {
        let source = format!(
            "module layout\n#[repr({repr})]\nstruct Bad {{ word: u64 }}\nfn main() -> u64 {{ 0 }}"
        );
        check_rejects(&source, expected);
    }
}

#[test]
fn a_struct_with_repr_has_no_field_that_c_stores_in_fewer_bytes() {
    let source = |repr: &str, field: &str| {
        format!(
            "module layout
type Small = u8 where self < 100;
type Row = [i32; 2];
type Count = u64;
struct Box<T> {{ v: T }}
struct In {{ n: u64, x: u32 }}
#[repr({repr})]
struct P<T> {{ ok: bool, a: {field} }}
fn main() -> u64 {{ 0 }}"
        )
        .replace("P<T>", if field.contains('T') { "P<T>" } else { "P" })
    };
    for repr in ["C", "packed", "C, align(64)"] {
        for (field, holds) in [
            (
                "u8",
                "a value of type `u8`, which takes 8 bytes here and 1 in C",
            ),
            (
                "u16",
                "a value of type `u16`, which takes 8 bytes here and 2 in C",
            ),
            (
                "u32",
                "a value of type `u32`, which takes 8 bytes here and 4 in C",
            ),
            ("i32", "a value of type `i32`"),
            ("f32", "a value of type `f32`"),
            ("Small", "a value of type `u8`"),
            ("In", "a value of type `u32`"),
            ("[u32; 3]", "a value of type `u32`"),
            ("Row", "a value of type `i32`"),
            ("(u32, u32)", "a value of type `u32`"),
            ("(u64, (bool, i32))", "a value of type `i32`"),
            ("Box<u16>", "a value of type `u16`"),
            ("T", "a type with the parameter `T`"),
            ("Box<T>", "a type with the parameter `T`"),
        ] {
            check_rejects(&source(repr, field), "[INVALID_REPR]");
            check_rejects(&source(repr, field), holds);
        }
        for field in [
            "bool", "u64", "i64", "f64", "Ptr", "Count", "[u64; 3]", "Box<u64>",
        ] {
            support::cli(&source(repr, field), &["check"], 0);
        }
    }
    let plain = source("C", "u32").replace("#[repr(C)]\n", "");
    support::cli(&plain, &["check"], 0);
}

#[test]
fn field_updates_preserve_rhs_mutations_and_inner_bindings() {
    let src = r#"module fixed
struct P { a: [u64; 2] }
fn change(mut p: P) -> u64 { p.a[0] = 100; 42 }
fn apply(f: fn(Vec<u64>) -> u64, xs: Vec<u64>) -> u64 { f(xs) }
fn main() -> u64 {
    let mut p = new P { a: [2, 9] };
    p.a[1] = change(mut p);
    let a: [u64; 2] = [1, 2];
    let __array_1 = apply(|a| a.len(), [1, 2, 3]);
    p.a[0] + p.a[1] + __array_1
}
"#;
    let (out, _) = support::cli(
        src,
        &["build", "--target", "native", "-o", "./prog", "--run"],
        0,
    );
    assert!(out.trim_end().ends_with("[Axiom Native] 145"), "{out}");
}

#[test]
fn field_compound_assignment_does_not_duplicate_effectful_keys() {
    check_rejects(
        r#"module fixed
struct P { a: [u64; 2] }
fn next(mut i: u64) -> u64 { let x = i; i += 1; x }
fn main() -> u64 {
    let mut p = new P { a: [2, 9] };
    let mut i = 0;
    p.a[next(mut i)] *= 3;
    p.a[0]
}
"#,
        "indexed compound assignment",
    );
}
