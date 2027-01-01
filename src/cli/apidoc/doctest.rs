//! Each fence is checked in its own linked module, never in another example's context.
use crate::ast::{FnDef, Item, Module, TestDef, TypeExpr};
use crate::doc::{Example, ExampleMode, ExampleMode::*, Symbol, examples::executable_line};
use crate::frontend::namespaces::{item_name, merge_files};
use crate::runtime::{Interpreter, Outcome, RuntimeFault, Value};
use crate::smt::VerifyStatus;
use crate::test_cache::{
    TestCache, doctest_key, is_deterministic_pure_block, is_deterministic_pure_test,
};
use crate::workspace::LoadedWorkspace;
use crate::{acp, parser};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

#[derive(Default)]
pub(super) struct Suite {
    passed: usize,
    cached: usize,
    ignored: usize,
}

impl Suite {
    pub(super) fn summary(&self) {
        if self.cached > 0 {
            println!(
                "doc tests: {} passed, {} ignored ({} cached)",
                self.passed, self.ignored, self.cached
            );
        } else {
            println!(
                "doc tests: {} passed, {} ignored",
                self.passed, self.ignored
            );
        }
    }

    pub(super) fn run(
        &mut self,
        ws: &LoadedWorkspace,
        library: Option<&str>,
        modules: &[(&str, Vec<Symbol>)],
    ) -> Result<(), String> {
        let mut baseline_checked = false;
        let mut cache = library
            .is_none()
            .then(|| TestCache::load_from_dir(&ws.root_dir));
        for &(name, ref symbols) in modules {
            let (file, source, _) = &ws.files[name];
            let lines: Vec<_> = source.lines().collect();
            let origin = if library.is_some() {
                &ws.entry_module
            } else {
                name
            };
            for example in symbols.iter().flat_map(|s| &s.examples) {
                let label = format!(
                    "{}:{}: doctest ({})",
                    file.display(),
                    example.line,
                    example.mode.as_str()
                );
                if example.mode == Ignore {
                    self.ignored += 1;
                    println!("{label} ... ignored");
                    continue;
                }
                let mut body = String::new();
                for (raw, line) in lines[example.line - 1..].iter().zip(example.code.lines()) {
                    let code = executable_line(line);
                    let width = raw.chars().count() - code.chars().count();
                    writeln!(body, "{:width$}{code}", "").unwrap();
                }
                let line_pin = if matches!(
                    example.mode,
                    CompileFail | TypeFail | EffectFail | OwnershipFail
                ) {
                    example.line
                } else {
                    0
                };
                let cache_key = cache.as_ref().map(|_| {
                    doctest_key(
                        &ws.merged,
                        origin,
                        example.mode.as_str(),
                        example.expected.as_deref(),
                        line_pin,
                        &body,
                    )
                });
                if let (Some(c), Some(key)) = (&cache, &cache_key)
                    && c.is_passed("doctest", key)
                {
                    println!("{label} ... ok [cached]");
                    self.passed += 1;
                    self.cached += 1;
                    continue;
                }
                // A pre-existing error must never satisfy a negative example, even a parse failure.
                if !baseline_checked && !matches!(example.mode, Run | NoRun | ShouldPanic) {
                    let base = acp::analyze_module(&ws.merged);
                    if base.tier0.has_errors()
                        || !base.tier0.holes.is_empty()
                        || base.tier1.iter().any(|v| v.status.blocks_codegen())
                    {
                        return Err(format!(
                            "{label}: invalid workspace\n{}",
                            acp::render_check_human(&base)
                        ));
                    }
                    baseline_checked = true;
                }
                let cacheable =
                    check(ws, origin, file, example, &body).map_err(|e| format!("{label}: {e}"))?;
                if cacheable && let (Some(c), Some(key)) = (cache.as_mut(), &cache_key) {
                    c.record_passed("doctest", key, &label);
                }
                println!("{label} ... ok");
                self.passed += 1;
            }
        }
        if let Some(mut c) = cache {
            c.persist_changes(&ws.root_dir);
        }
        Ok(())
    }
}

fn matches_expected(ex: &Example, detail: &str) -> bool {
    ex.expected.as_ref().is_none_or(|s| detail.contains(s))
}

fn family(mode: ExampleMode, code: &str) -> bool {
    match mode {
        CompileFail => true,
        TypeFail => matches!(
            code,
            "CANNOT_INFER_TYPE"
                | "CONTAINER_EQUALITY"
                | "SIGN_MISMATCH"
                | "ELEMENT_CONDITION_MISMATCH"
                | "FFI_ARG_TYPE"
                | "UNSUPPORTED_MAP_KEY"
                | "TRAIT_BOUND_NOT_SATISFIED"
                | "TYPE_MISMATCH"
                | "RETURN_TYPE_MISMATCH"
                | "KEY_TYPE_MISMATCH"
                | "TRY_RETURN_MISMATCH"
                | "COND_NOT_BOOL"
                | "CONTRACT_NOT_BOOL"
        ),
        EffectFail => matches!(
            code,
            "UNDECLARED_EFFECT"
                | "PURE_EFFECT_VIOLATION"
                | "CALLBACK_EFFECT"
                | "CONTRACT_EFFECT"
                | "COMPTIME_IMPURE"
                | "GPU_FN_IMPURE"
                | "MEMO_IMPURE_FN"
        ),
        OwnershipFail => {
            matches!(
                code,
                "IMMUTABLE_MUTATION"
                    | "ARENA_ESCAPE_VIOLATION"
                    | "CONTAINER_ALIAS"
                    | "EXPLICIT_DROP"
            ) || [
                "MVS_",
                "AFFINE_",
                "LINEAR_",
                "DROP_",
                "CONCURRENT_",
                "DATA_RACE_",
            ]
            .iter()
            .any(|prefix| code.starts_with(prefix))
        }
        _ => false,
    }
}

fn check(
    ws: &LoadedWorkspace,
    origin: &str,
    file: &Path,
    ex: &Example,
    body: &str,
) -> Result<bool, String> {
    let mode = ex.mode;
    let expectation = match &ex.expected {
        Some(text) => format!("{} matching {text:?}", mode.as_str()),
        None => mode.as_str().to_owned(),
    };
    let proof = matches!(mode, ProofPass | ProofFail | Counterexample);
    let negative = matches!(mode, CompileFail | TypeFail | EffectFail | OwnershipFail);
    let pad = "\n".repeat(ex.line - 2);
    let parse_error = |e: parser::ParseError| {
        format!(
            "{}:{}:{}: {}",
            file.display(),
            e.span.line,
            e.span.col,
            e.message
        )
    };
    // A function carries its own contract and effects. Test blocks permit all effects.
    let mut declaration_error = None;
    let function = if proof || negative || mode == NoRun {
        match parser::parse_module(&format!("{pad}\n{body}")) {
            Ok(mut m) if m.imports.is_empty() && matches!(m.items.as_slice(), [Item::Fn(_)]) => {
                let Item::Fn(mut f) = m.items.pop().unwrap() else {
                    unreachable!()
                };
                f.origin_module = Some(origin.to_owned());
                Some(f)
            }
            Ok(_) => return Err("expected statements or one function declaration".into()),
            Err(e) if proof => return Err(parse_error(e)),
            Err(e) => {
                declaration_error = Some(e);
                None
            }
        }
    } else {
        None
    };
    let item = if let Some(f) = function {
        Item::Fn(f)
    } else {
        let block = match parser::parse_block_str(&format!("{pad}{{\n{body}}}")) {
            Ok(block) => block,
            Err(block_error) => {
                // Use the grammar that consumed the most input. A malformed function
                // must not match a synthetic error at the opening fn token.
                let e = declaration_error
                    .filter(|e| {
                        (e.span.line, e.span.col) > (block_error.span.line, block_error.span.col)
                    })
                    .unwrap_or(block_error);
                if mode == CompileFail
                    && (matches_expected(ex, "PARSE_ERROR") || matches_expected(ex, &e.message))
                {
                    return Ok(true);
                }
                return Err(parse_error(e));
            }
        };
        if mode == EffectFail {
            let span = block.span;
            Item::Fn(FnDef::of_body("doctest$effect".into(), origin, block, span))
        } else {
            Item::Test(TestDef {
                name: format!("{}:{}: doctest", file.display(), ex.line),
                origin_module: Some(origin.to_owned()),
                span: block.span,
                body: block,
            })
        }
    };
    let (linked, index) = link(ws, origin, item)?;
    let report = acp::analyze_module(&linked);
    let diagnostic = || acp::render_check_human(&report);
    if let Some(hole) = report.tier0.holes.first() {
        return Err(format!(
            "{}:{}:{}: incomplete typed hole",
            file.display(),
            hole.line,
            hole.col
        ));
    }
    if report.tier0.has_errors() {
        let errors: Vec<_> = report
            .tier0
            .diagnostics
            .iter()
            .filter(|d| d.severity == "ERROR")
            .collect();
        let range = ex.line..ex.line + ex.code.lines().count();
        let symbol = match &linked.items[index] {
            Item::Fn(f) => f.name.clone(),
            Item::Test(t) => format!("test::{}", t.name),
            _ => unreachable!(),
        };
        let belongs = |d: &crate::check::Diagnostic| {
            d.symbol == symbol
                || linked.visibility_violations.iter().any(|v| {
                    v.caller_module == origin
                        && v.symbol == d.symbol
                        && (v.span.line, v.span.col) == (d.line, d.col)
                })
        };
        if negative
            && errors
                .iter()
                .all(|d| range.contains(&d.line) && belongs(d) && family(mode, &d.code))
            && errors
                .iter()
                .any(|d| matches_expected(ex, &d.code) || matches_expected(ex, &d.message))
        {
            return Ok(true);
        }
        let first = errors[0];
        return Err(format!(
            "{}:{}:{}: {expectation} check failed\n{}",
            file.display(),
            first.line,
            first.col,
            diagnostic()
        ));
    }
    if negative {
        return Err(format!(
            "expected {} diagnostic, but compilation succeeded",
            mode.as_str()
        ));
    }
    if proof {
        let Item::Fn(f) = &linked.items[index] else {
            unreachable!()
        };
        let mut rows = report.tier1.iter().filter(|v| v.fn_name == f.name);
        let row = rows
            .next()
            .ok_or("missing verification result for example")?;
        if rows.next().is_some()
            || report
                .tier1
                .iter()
                .any(|v| v.fn_name != f.name && v.status.blocks_codegen())
        {
            return Err(diagnostic());
        }
        let pass = match mode {
            ProofPass => {
                row.status == VerifyStatus::Proven
                    && row.obligations_checked > 0
                    && row.obligations_proven == row.obligations_checked
            }
            ProofFail | Counterexample => {
                let witness = row.counterexample.as_ref();
                row.status == VerifyStatus::ProofFailed
                    && (matches_expected(ex, row.status.as_str())
                        || witness.is_some_and(|c| {
                            matches_expected(ex, &c.fault)
                                || matches_expected(ex, &c.violated_clause)
                        })
                        || row.note.as_ref().is_some_and(|s| matches_expected(ex, s)))
            }
            _ => unreachable!(),
        };
        if !pass {
            return Err(format!(
                "expected {expectation}, got {}\n{}",
                row.status.as_str(),
                diagnostic()
            ));
        }
        if mode == Counterexample
            && !row
                .counterexample
                .as_ref()
                .is_some_and(|c| replay(&linked, f, c))
        {
            return Err(
                "the proof model did not reproduce the reported fault with concrete inputs".into(),
            );
        }
        let pure = mode != Counterexample
            || is_deterministic_pure_block(&linked, f.origin_module.as_deref(), &f.body, f.span);
        return Ok(pure);
    }
    if report.tier1.iter().any(|v| v.status.blocks_codegen()) {
        return Err(diagnostic());
    }
    if mode == NoRun {
        return Ok(true);
    }
    let Item::Test(test) = &linked.items[index] else {
        unreachable!()
    };
    let mut vm = Interpreter::new(&linked, 0xA10_7E57);
    vm.world.test_site = Some(test.span);
    match vm.run_test(test) {
        Ok(()) if mode == ShouldPanic => {
            Err("expected a runtime panic but the example passed".into())
        }
        Ok(()) => Ok(is_deterministic_pure_test(&linked, test)),
        Err(fault) => {
            let actual = fault.display();
            if mode == ShouldPanic
                && matches!(
                    fault,
                    RuntimeFault::AssertionFailed(_)
                        | RuntimeFault::Overflow(_)
                        | RuntimeFault::Underflow(_)
                        | RuntimeFault::DivByZero(_)
                        | RuntimeFault::RequiresViolated(_)
                        | RuntimeFault::EnsuresViolated(_)
                        | RuntimeFault::InvariantViolated(_)
                        | RuntimeFault::DecreasesViolated(_)
                )
                && matches_expected(ex, &actual)
            {
                return Ok(is_deterministic_pure_test(&linked, test));
            }
            let site = vm.world.test_site.unwrap_or(test.span);
            Err(format!(
                "{}:{}:{}: {expectation} failed: {actual}",
                file.display(),
                site.line,
                site.col
            ))
        }
    }
}

fn link(ws: &LoadedWorkspace, origin: &str, item: Item) -> Result<(Module, usize), String> {
    let mut local = ws.files[origin].clone();
    if let Some(name) = item_name(&item) {
        if local.2.items.iter().any(|i| item_name(i) == Some(name)) {
            return Err(format!("example redeclares {name}"));
        }
        // Only the local example sees this declaration. Importers must keep
        // resolving the same names they resolved before this check.
        local.2.private_symbols.insert(name.to_owned());
    }
    local.2.items.push(item);
    let mut files: BTreeMap<_, _> = ws.files.iter().map(|(name, f)| (name.clone(), f)).collect();
    files.insert(origin.to_owned(), &local);
    // merge_files appends the entry module last, preserving declaration order within each file.
    let index = files
        .iter()
        .filter(|(name, _)| {
            origin == ws.entry_module || (*name != &ws.entry_module && name.as_str() <= origin)
        })
        .map(|(_, f)| f.2.items.len())
        .sum::<usize>()
        - 1;
    let (linked, _) = merge_files(&ws.entry_module, &files, &ws.aliases, None);
    Ok((linked, index))
}

// Inductive proofs can expose unreachable model states. Accept only inputs
// decoded without defaults that reproduce the same failure in the interpreter.
fn replay(module: &Module, f: &FnDef, model: &crate::smt::Counterexample) -> bool {
    if f.params.is_empty() {
        return false;
    }
    let args: Option<Vec<_>> = f
        .params
        .iter()
        .map(|p| {
            let raw = model.values.get(&p.name)?;
            Some(match &p.ty {
                TypeExpr::U64 => Value::U64(raw.parse().ok()?),
                TypeExpr::I64 => Value::I64(raw.parse().ok()?),
                TypeExpr::Bool => Value::Bool(raw.parse().ok()?),
                TypeExpr::F64 => Value::F64(f64::from_bits(
                    u64::from_str_radix(raw.strip_prefix("#x")?, 16).ok()?,
                )),
                TypeExpr::Str => Value::Str(
                    raw.strip_prefix('"')?
                        .strip_suffix('"')?
                        .replace(r#""""#, r#"""#)
                        .into(),
                ),
                _ => return None,
            })
        })
        .collect();
    let Some(mut args) = args else { return false };
    let mut vm = Interpreter::new(module, 0xA10_7E57);
    let Outcome::Fault(fault) = vm.run_entry(&f.name, &mut args) else {
        return false;
    };
    let clause = model.violated_clause.split_once(": ").map(|(_, text)| text);
    match fault {
        RuntimeFault::EnsuresViolated(expr) => {
            model.fault == "postcondition_violated" && clause == Some(expr.as_str())
        }
        RuntimeFault::RequiresViolated(expr) => {
            model.fault.starts_with("callee_precondition_violated(")
                && clause == Some(expr.as_str())
        }
        RuntimeFault::InvariantViolated(expr) => {
            model.fault.starts_with("loop_invariant_") && clause == Some(expr.as_str())
        }
        RuntimeFault::Overflow(detail)
        | RuntimeFault::Underflow(detail)
        | RuntimeFault::DivByZero(detail) => detail == model.fault,
        RuntimeFault::DecreasesViolated(_) => model.fault.contains("termination_"),
        _ => false,
    }
}
