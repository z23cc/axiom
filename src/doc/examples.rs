//! Axiom documentation fences retain raw source for both display and execution.
use super::{Example, ExampleMode};
use std::path::Path;

pub(crate) fn is_axiom(info: &str) -> bool {
    info.trim().strip_prefix("axiom").is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(',') || rest.starts_with(char::is_whitespace)
    })
}

pub(crate) fn visible_line(line: &str) -> Option<&str> {
    let text = line.trim_start();
    if text == "#" || text.starts_with("# ") {
        None
    } else if text.starts_with("##") {
        Some(&text[1..])
    } else {
        Some(line)
    }
}

pub(crate) fn executable_line(line: &str) -> &str {
    visible_line(line).unwrap_or_else(|| {
        let setup = &line.trim_start()[1..];
        setup.strip_prefix(' ').unwrap_or(setup)
    })
}

fn options(info: &str) -> Result<(ExampleMode, Option<String>), String> {
    use ExampleMode::*;
    let mut fields = info.split(',').map(str::trim);
    if fields.next() != Some("axiom") {
        return Err("invalid axiom fence; separate options with commas".into());
    }
    let mode = match fields.next() {
        None | Some("run") => Run,
        Some("no_run") => NoRun,
        Some("ignore") => Ignore,
        Some("compile_fail") => CompileFail,
        Some("should_panic") => ShouldPanic,
        Some("proof_pass") => ProofPass,
        Some("proof_fail") => ProofFail,
        Some("type_fail") => TypeFail,
        Some("effect_fail") => EffectFail,
        Some("ownership_fail") => OwnershipFail,
        Some("counterexample") => Counterexample,
        Some(other) => return Err(format!("unknown axiom fence mode '{other}'")),
    };
    let Some(option) = fields.next() else {
        return Ok((mode, None));
    };
    let Some(expected) = option.strip_prefix("expected=").map(str::trim) else {
        return Err(format!(
            "invalid axiom fence option '{option}'; expected one mode"
        ));
    };
    if expected.is_empty() || fields.next().is_some() {
        return Err("expected= requires one non-empty value as the last fence option".into());
    }
    if matches!(mode, Run | NoRun | Ignore | ProofPass) {
        return Err("expected= requires a failure mode or should_panic".into());
    }
    Ok((mode, Some(expected.to_owned())))
}

pub(super) fn extract(
    mut docs: &[(usize, &str)],
    file: &Path,
    test: bool,
) -> Result<Vec<Example>, String> {
    let mut examples = Vec::new();
    while let Some((&(start, text), rest)) = docs.split_first() {
        docs = rest;
        let Some(info) = text.trim().strip_prefix("```") else {
            continue;
        };
        let Some(end) = docs.iter().position(|(_, line)| line.trim() == "```") else {
            if test && is_axiom(info) {
                return Err(format!("{}:{start}: unclosed axiom fence", file.display()));
            }
            break;
        };
        let body = &docs[..end];
        docs = &docs[end + 1..];
        if !is_axiom(info) {
            continue;
        }
        let (mode, expected) = match options(info) {
            Ok(options) => options,
            Err(error) if test => return Err(format!("{}:{start}: {error}", file.display())),
            Err(_) => continue,
        };
        let mut code = String::new();
        for (_, line) in body {
            code.push_str(line);
            code.push('\n');
        }
        examples.push(Example {
            line: start + 1,
            language: "axiom".into(),
            code,
            mode,
            expected,
        });
    }
    Ok(examples)
}
