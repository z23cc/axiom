mod support;
#[path = "support/temp.rs"]
mod temp;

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
extern fn bare_volatile_write64(addr: u64, value: u64) -> unit uses { Ffi };
fn _start() -> unit uses { Ffi } {
    let words: [u64; 512] = [0; 512];
    let root = new Table { words: words };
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
extern fn bare_volatile_write64(addr: u64, value: u64) -> unit uses { Ffi };
fn reset(mut page: Page) { page.word = 0; }
fn _start() -> unit uses { Ffi } {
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
