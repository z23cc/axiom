#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, process::Command};

const MODES: &[&str] = &[
    "run",
    "no_run",
    "ignore",
    "compile_fail",
    "should_panic",
    "proof_pass",
    "proof_fail",
    "type_fail",
    "effect_fail",
    "ownership_fail",
    "counterexample",
];

fn doc(docs: &str, flag: &str, exit: i32) -> (String, String) {
    let root = temp::temp_folder();
    let source = format!("module guide\n{docs}pub fn answer() -> u64 {{ 42 }}\n");
    fs::write(root.join("main.ax"), &source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", flag]);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{source}\n{out}\n{err}");
    (out, err)
}

#[test]
fn json_preserves_raw_examples_and_first_body_lines_for_every_mode() {
    let mut docs = String::from(
        "/// ```axiom\n/// # let x = answer();\n/// #\n/// ## literal\n///   assert_eq(x, 42);\n/// ```\n",
    );
    for mode in MODES {
        let option = if *mode == "type_fail" {
            ",expected=Type mismatch"
        } else {
            ""
        };
        docs.push_str(&format!(
            "/// ```axiom,{mode}{option}\n/// example\n/// ```\n"
        ));
    }
    let (out, _) = doc(&docs, "--json", 0);
    let index: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(index["schema"], "axiom.doc.v1");
    let examples = index["symbols"][0]["examples"].as_array().unwrap();
    assert_eq!(examples.len(), MODES.len() + 1);
    assert_eq!(
        examples[0],
        json!({
            "language": "axiom", "mode": "run", "expected": null, "line": 3,
            "code": "# let x = answer();\n#\n## literal\n  assert_eq(x, 42);\n"
        })
    );
    for (i, &mode) in MODES.iter().enumerate() {
        let expected = (mode == "type_fail").then_some("Type mismatch");
        assert_eq!(
            examples[i + 1],
            json!({
                "language": "axiom", "mode": mode, "expected": expected,
                "line": 9 + 3 * i, "code": "example\n"
            })
        );
    }
}

#[test]
fn schema_preserves_v1_and_defines_mode_and_nullable_expected() {
    let schema: Value =
        serde_json::from_str(include_str!("../docs/schema/axiom.doc.v1.json")).unwrap();
    let example = &schema["$defs"]["Example"];
    let required = example["required"].as_array().unwrap();
    for field in ["line", "language", "code"] {
        assert!(required.contains(&json!(field)), "missing {field}");
    }
    for field in ["mode", "expected"] {
        assert!(
            !required.contains(&json!(field)),
            "earlier v1 omits {field}"
        );
    }
    let properties = &example["properties"];
    assert_eq!(properties["mode"]["default"], "run");
    let modes = properties["mode"]["enum"].as_array().unwrap();
    assert_eq!(modes.len(), MODES.len());
    for mode in MODES {
        assert!(modes.contains(&json!(mode)), "missing {mode}");
    }
    let types = properties["expected"]["type"].as_array().unwrap();
    assert_eq!(types.len(), 2);
    assert!(types.contains(&json!("string")) && types.contains(&json!("null")));
}

#[test]
fn test_rejects_malformed_axiom_fences_at_the_opening_line() {
    for info in [
        "axiom,unknown",
        "axiom,run,no_run",
        "axiom,run,expected=oops",
        "axiom,compile_fail,expected=",
        "axiom,type_fail,expected=A,expected=B",
    ] {
        let docs = format!("/// ```{info}\n/// assert_eq(answer(), 42);\n/// ```\n");
        let (_, err) = doc(&docs, "--test", 1);
        assert!(err.contains("main.ax:2"), "{info}: {err}");
    }
    let (_, err) = doc("/// ```axiom,no_run\n/// answer();\n", "--test", 1);
    assert!(err.contains("main.ax:2"), "{err}");
}

#[test]
fn earlier_v1_examples_default_to_run() {
    let example: axiom::doc::Example = serde_json::from_value(json!({
        "line": 7, "language": "axiom", "code": "assert(true);"
    }))
    .unwrap();
    assert_eq!(example.mode, axiom::doc::ExampleMode::Run);
    assert_eq!(example.expected, None);
}
