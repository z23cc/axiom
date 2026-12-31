#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::path::Path;
use std::process::Command;

const SOURCE: &str = r#"module stepping
import arithmetic;
fn adjust(input: u64) -> u64 {
    let subtotal: u64 = input + 7;
    arithmetic::double(subtotal)
}
fn main() -> u64 {
    adjust(14)
}
"#;

fn available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn build(bin: &Path, debug: bool) -> String {
    let src = bin.with_file_name("stepping.ax");
    fs::write(&src, SOURCE).unwrap();
    fs::write(
        bin.with_file_name("arithmetic.ax"),
        "module arithmetic\npub fn double(n: u64) -> u64 { n * 2 }\n",
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.arg("build")
        .arg(src)
        .args(["--emit-llvm", "--run", "-o"])
        .arg(bin);
    if debug {
        cmd.arg("--debug");
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .trim_end()
            .ends_with("[Axiom Native] 42"),
        "{out:?}"
    );
    fs::read_to_string(bin.with_extension("ll")).unwrap()
}

#[test]
fn debug_emits_dwarf5_with_statement_lines_and_scalar_locations() {
    if !available("/opt/homebrew/opt/llvm/bin/clang") && !available("clang") {
        return;
    }
    let bin = temp::temp_path("debug");
    let ir = build(&bin, true);
    assert!(ir.contains(r#"!"Dwarf Version", i32 5"#));
    assert!(ir.contains("emissionKind: FullDebug"));
    assert!(ir.contains(r#""frame-pointer"="all""#));
    assert!(ir.contains(r#""disable-tail-calls"="true""#));
    for line in [4, 5] {
        assert!(
            ir.contains(&format!("!DILocation(line: {line},")),
            "missing statement line {line}"
        );
    }
    for name in ["input", "subtotal"] {
        assert!(
            ir.contains(&format!("!DILocalVariable(name: \"{name}\"")),
            "missing {name}"
        );
    }

    #[cfg(target_os = "macos")]
    let symbols = bin
        .with_extension("dSYM")
        .join("Contents/Resources/DWARF/debug");
    #[cfg(not(target_os = "macos"))]
    let symbols = bin.to_path_buf();
    assert!(symbols.is_file(), "missing {}", symbols.display());

    let Some(tool) = [
        "/opt/homebrew/opt/llvm/bin/llvm-dwarfdump",
        "llvm-dwarfdump",
        #[cfg(target_os = "macos")]
        "/usr/bin/dwarfdump",
    ]
    .into_iter()
    .find(|tool| available(tool)) else {
        eprintln!("no LLVM dwarfdump available, checked emitted IR only");
        return;
    };
    let out = Command::new(tool)
        .args(["--debug-info", "--debug-line"])
        .arg(symbols)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{tool}: {:.512}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dump = String::from_utf8(out.stdout).unwrap();
    check_dwarf(&dump);
}

fn check_dwarf(dump: &str) {
    let (info, lines) = dump
        .split_once(".debug_line contents:")
        .expect("missing line table");
    // Runtime objects have their own compilation units and line tables.
    let unit = info
        .split("Compile Unit:")
        .find(|unit| {
            unit.split("DW_TAG_subprogram")
                .next()
                .unwrap()
                .contains("stepping.ax")
        })
        .expect("missing stepping.ax compilation unit");
    assert!(
        unit.lines().next().unwrap().contains("version = 0x0005"),
        "expected DWARF5 for stepping.ax"
    );
    assert!(
        info.split("\n\n").any(|entry| {
            entry.contains("DW_TAG_subprogram")
                && entry.contains("double")
                && entry
                    .lines()
                    .any(|line| line.contains("DW_AT_decl_file") && line.contains("arithmetic.ax"))
        }),
        "imported double should point to arithmetic.ax"
    );
    for (tag, name) in [
        ("DW_TAG_formal_parameter", "input"),
        ("DW_TAG_variable", "subtotal"),
    ] {
        assert!(
            unit.split("\n\n").any(|entry| {
                entry.contains(tag)
                    && entry.contains(&format!("(\"{name}\")"))
                    && entry.contains("DW_AT_location")
                    && entry.contains("DW_AT_type")
            }),
            "missing typed location for {name}"
        );
    }
    let table = lines
        .split("debug_line[")
        .find(|table| table.contains("stepping.ax"))
        .expect("missing stepping.ax line table");
    let files: Vec<_> = table
        .split("file_names[")
        .skip(1)
        .filter_map(|file| {
            let (index, rest) = file.split_once(']')?;
            rest.lines()
                .nth(1)?
                .contains("stepping.ax")
                .then_some(index.trim())
        })
        .collect();
    for line in ["4", "5"] {
        assert!(
            table.lines().any(|row| {
                let mut fields = row.split_whitespace();
                row.starts_with("0x")
                    && fields.nth(1) == Some(line)
                    && fields.nth(1).is_some_and(|file| files.contains(&file))
                    && row.contains("is_stmt")
                    && !row.contains("end_sequence")
            }),
            "missing statement at stepping.ax:{line}"
        );
    }
}

#[test]
fn ordinary_llvm_build_keeps_debug_metadata_and_flags_off() {
    if !available("/opt/homebrew/opt/llvm/bin/clang") && !available("clang") {
        return;
    }
    let bin = temp::temp_path("release");
    let ir = build(&bin, false);
    for marker in [
        "!dbg",
        "!DICompileUnit",
        "llvm.dbg",
        "frame-pointer",
        "disable-tail-calls",
    ] {
        assert!(
            !ir.contains(marker),
            "unexpected {marker} in ordinary build"
        );
    }
    assert!(!bin.with_extension("dSYM").exists());
}

fn debug_ir(source: &str) -> String {
    let ws = axiom::workspace::Sources::link_text(source).unwrap();
    axiom::codegen_llvm::emit_llvm_ir_with_debug(
        &ws.merged,
        &Default::default(),
        Some(Path::new("bindings.ax")),
    )
    .unwrap()
    .0
}

fn scope(node: &str) -> &str {
    node.split_once("scope: ")
        .unwrap()
        .1
        .split([',', ')'])
        .next()
        .unwrap()
}

#[test]
fn parameter_spills_precede_the_first_source_stop() {
    let ir = debug_ir(
        r#"module bindings
fn add(x: u64, y: u64) -> u64 {
    let z = x + y;
    z
}
fn main() -> u64 { add(7, 42) }"#,
    );
    let (_, add) = ir
        .split_once("@axiom_fn_add(i64 %arg_x, i64 %arg_y)")
        .unwrap();
    let (entry, _) = add.split_once("br label %bb0").unwrap();
    for arg in ["x", "y"] {
        assert!(
            entry.contains(&format!("store i64 %arg_{arg},")),
            "missing entry spill for {arg}"
        );
    }
}

#[test]
fn reused_indices_and_shadowed_locals_keep_source_names_in_distinct_scopes() {
    let ir = debug_ir(
        r#"module bindings
fn main() -> u64 {
    let mut sum: u64 = 0;
    for i in 0..3 { sum += i; }
    for i in 8..12 { sum += i; }
    let n = 4;
    if sum > 0 {
        let n = 8;
        sum += n;
    }
    sum + n
}"#,
    );
    assert!(!ir
        .lines()
        .any(|line| line.contains("!DILocalVariable") && line.contains("$local")));
    for name in ["i", "n"] {
        let marker = format!("!DILocalVariable(name: \"{name}\"");
        let scopes: Vec<_> = ir
            .lines()
            .filter(|line| line.contains(&marker))
            .map(scope)
            .collect();
        assert_eq!(scopes.len(), 2, "expected both bindings of {name}");
        assert_ne!(scopes[0], scopes[1], "overlapping scopes for {name}");
    }
}

#[test]
fn implicit_literal_return_keeps_the_local_in_scope() {
    let ir = debug_ir(
        r#"module bindings
fn get(x: u64) -> u64 {
    let n = x + 2;
    0
}
fn main() -> u64 { get(2) }"#,
    );
    let local = ir
        .lines()
        .find(|line| line.contains("!DILocalVariable(name: \"n\""))
        .expect("local n");
    let ret = ir
        .lines()
        .find_map(|line| line.trim().strip_prefix("ret i64 0, !dbg "))
        .expect("literal return");
    let location = ir
        .lines()
        .find(|line| line.starts_with(&format!("{ret} = !DILocation(line: 4,")))
        .expect("return on line 4");
    assert_eq!(scope(location), scope(local));
}

#[test]
fn match_payload_has_a_debug_declaration() {
    let ir = debug_ir(
        r#"module bindings
fn get(x: Option<u64>) -> u64 {
    match x {
        Some(n) =>
            n + 1,
        None => 0,
    }
}
fn main() -> u64 { get(Some(6)) }"#,
    );
    let local = ir
        .lines()
        .find(|line| line.contains("!DILocalVariable(name: \"n\""))
        .expect("Some(n) payload");
    assert!(
        ir.lines().any(|line| {
            line.contains(r#"DW_TAG_member, name: "value""#)
                && line.contains("size: 64, offset: 64")
        }),
        "the payload must be readable after the tag"
    );
    let (id, _) = local.split_once(" = ").unwrap();
    assert!(
        ir.lines()
            .any(|line| line.contains("@llvm.dbg.declare(")
                && line.contains(&format!("metadata {id},"))),
        "undeclared Some(n) payload"
    );
}
