//! Advice is separate from proof evidence and never changes a verdict or the cache.
use super::*;
use crate::runtime::inputs::{Case, Input};
use crate::smt::Counterexample;

#[derive(Clone, Debug)]
pub(super) struct Advice {
    cause: &'static str,
    repro: Option<String>,
    patches: Vec<serde_json::Value>,
}

impl Advice {
    pub(super) fn for_source(&self, joined: &str, source: &str) -> Self {
        let mut advice = self.clone();
        // Only change the two name slots emitted by Case::regression_test.
        // Arguments, setup expressions and user-written double underscores are data.
        if let Some(test) = &mut advice.repro {
            *test = test
                .replacen(
                    &format!("test \"fuzz_regression_{joined}\""),
                    &format!("test \"fuzz_regression_{source}\""),
                    1,
                )
                .replacen(
                    &format!("\n    let _r = {joined}("),
                    &format!("\n    let _r = {source}("),
                    1,
                );
        }
        for patch in &mut advice.patches {
            if let Some(suffix) = patch["target"]
                .as_str()
                .and_then(|t| t.strip_prefix(joined))
            {
                patch["target"] = format!("{source}{suffix}").into();
            }
        }
        advice
    }

    pub(super) fn fields(&self) -> String {
        format!(
            ", \"root_cause\": {}, \"repro_assertion\": {}, \"contract_patches\": {}",
            json::esc(self.cause),
            serde_json::json!(self.repro),
            serde_json::json!(self.patches)
        )
    }

    pub(super) fn human(&self, out: &mut String) {
        out.push_str(&format!("      root_cause: {}\n", self.cause));
        if let Some(test) = &self.repro {
            out.push_str(&format!("      repro_assertion:\n{test}\n"));
        }
        for patch in &self.patches {
            out.push_str(&format!(
                "      candidate (review): {}\n",
                patch["replacement"].as_str().unwrap()
            ));
        }
    }
}

fn cause(row: &FnVerification) -> Option<&'static str> {
    let note = row.note.as_deref().unwrap_or_default();
    if row.status == VerifyStatus::FallbackSim {
        return match note {
            s if s.contains("loop without `invariant") => Some("missing_invariant"),
            s if s.contains("SMT solver returned unknown") => {
                Some(if s.contains("nonlinear_solver_timeout") {
                    "nonlinear_solver_timeout"
                } else if s.contains("timeout") {
                    "solver_timeout"
                } else {
                    "solver_unknown"
                })
            }
            _ => None,
        };
    }
    if row.status != VerifyStatus::ProofFailed {
        return None;
    }
    if note.starts_with("UNSATISFIABLE_PRECONDITION") {
        return Some("unsatisfiable_requires");
    }
    Some(
        match row
            .counterexample
            .as_ref()
            .map(|c| {
                c.fault
                    .split_once(" on ")
                    .map_or(c.fault.as_str(), |(kind, _)| kind)
            })
            .unwrap_or_default()
        {
            "proof_contradicted_by_run" => "proof_contradicted_by_run",
            "loop_invariant_entry_violated" | "loop_invariant_not_preserved" => "invalid_invariant",
            "div_by_zero" | "mod_by_zero" => "missing_requires",
            s if s.starts_with("callee_precondition_violated(") => "missing_requires",
            "u64_overflow" | "u64_underflow" | "i64_overflow" | "u8_overflow" | "shift_range"
            | "capacity_overflow" | "overflow" => "arithmetic_overflow",
            _ => "contract_violation",
        },
    )
}

fn argument(m: &Module, ce: &Counterexample, name: &str, ty: &TypeExpr) -> Option<Input> {
    let raw = || ce.values.get(name);
    let fields = |defs: &[FieldDef]| {
        defs.iter()
            .map(|field| {
                let key = format!("{name}.{}", field.name);
                Some((field.name.clone(), argument(m, ce, &key, &field.ty)?))
            })
            .collect::<Option<Vec<_>>>()
    };
    Some(match ty {
        TypeExpr::U64 => Input::U64(raw()?.parse().ok()?),
        TypeExpr::I64 => Input::I64(raw()?.parse().ok()?),
        TypeExpr::Bool => Input::Bool(raw()?.parse().ok()?),
        TypeExpr::F64 => {
            let bits = raw()?;
            let value = match bits.strip_prefix("#x") {
                Some(hex) => u64::from_str_radix(hex, 16).ok()?,
                None => u64::from_str_radix(bits.strip_prefix("#b")?, 2).ok()?,
            };
            Input::F64(f64::from_bits(value))
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            return argument(m, ce, name, inner);
        }
        TypeExpr::Str if ce.values.get(&format!("{name}.len"))? == "0" => Input::Str(String::new()),
        TypeExpr::Unit => Input::Unit,
        TypeExpr::Named(n) => {
            if let Some(tag) = ce.values.get(&format!("{name}.tag")) {
                let variant = m.items.iter().find_map(|it| match it {
                    Item::Typestate(t) if &t.name == n => {
                        t.variants.get(tag.parse::<usize>().ok()?)
                    }
                    _ => None,
                })?;
                let ty = TypeExpr::Typestate(n.clone(), variant.name.clone());
                return argument(m, ce, &format!("{name}.{}", variant.name), &ty);
            }
            if let Some(base) = m.items.iter().find_map(|it| match it {
                Item::TypeAlias(a) if &a.name == n => Some(&a.base_ty),
                _ => None,
            }) {
                return argument(m, ce, name, base);
            }
            if ce
                .values
                .get(&format!("{name}.len"))
                .is_some_and(|len| len == "0")
            {
                if n.starts_with("Vec<") {
                    return Some(Input::Vec(n.clone(), vec![]));
                }
                if n.starts_with("Map<") {
                    return Some(Input::Map(n.clone(), vec![]));
                }
            }
            let def = m.items.iter().find_map(|it| match it {
                Item::Struct(s) if &s.name == n => Some(s),
                _ => None,
            })?;
            Input::Struct(n.clone(), fields(&def.fields)?)
        }
        TypeExpr::Typestate(n, v) => {
            let def = m.items.iter().find_map(|it| match it {
                Item::Typestate(t) if &t.name == n => t.variants.iter().find(|var| &var.name == v),
                _ => None,
            })?;
            Input::Variant(n.clone(), v.clone(), fields(&def.fields)?)
        }
        _ => return None,
    })
}

fn reproduce(m: &Module, f: &FnDef, ce: &Counterexample) -> Option<String> {
    if ce
        .values
        .iter()
        .any(|(k, v)| k.starts_with("old(") && v != "0")
        || !f.type_params.is_empty()
        || crate::opt::generic_fns::source_callee(&f.name) != f.name
    {
        return None;
    }
    let args = f
        .params
        .iter()
        .map(|p| argument(m, ce, &p.name, &p.ty))
        .collect::<Option<_>>()?;
    Case {
        args,
        tables: BTreeMap::new(),
    }
    .regression_test(f)
}

pub(super) fn collect(m: &Module, rows: &[FnVerification]) -> BTreeMap<String, Advice> {
    rows.iter()
        .filter_map(|row| {
            let cause = cause(row)?;
            let mut advice = Advice {
                cause,
                repro: None,
                patches: vec![],
            };
            if let Some((idx, f)) = m.items.iter().enumerate().find_map(|(idx, it)| match it {
                Item::Fn(f) if f.name == row.fn_name => Some((idx, f)),
                _ => None,
            }) {
                advice.repro = row
                    .counterexample
                    .as_ref()
                    .and_then(|ce| reproduce(m, f, ce));
                let kind = match cause {
                    "missing_requires" | "arithmetic_overflow" => Some("requires"),
                    "missing_invariant" | "invalid_invariant" => Some("invariant"),
                    _ => None,
                };
                if let Some(kind) = kind {
                    advice.patches = crate::infer_specs::diagnostic_candidates(m, idx, f, kind)
                        .into_iter()
                        .map(|(target, clause)| {
                            serde_json::json!({
                                "kind":kind, "target":target, "clause":clause,
                                "replacement":format!("{kind} {{ {clause} }}"),
                                "machine_applicable":false
                            })
                        })
                        .collect();
                }
            }
            Some((row.fn_name.clone(), advice))
        })
        .collect()
}

pub(super) fn contradiction(test: Option<String>) -> Advice {
    Advice {
        cause: "proof_contradicted_by_run",
        repro: test,
        patches: vec![],
    }
}
