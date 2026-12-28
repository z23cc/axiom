use crate::ast::*;
use crate::runtime::{Interpreter, RuntimeFault, Value, VirtualWorld};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct SimFailure {
    pub replay_seed: String,
    pub fault: String,
    pub original_inputs: BTreeMap<String, String>,
    pub shrunk_inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct FnSimReport {
    pub fn_name: String,
    pub status: String, // "SIM_VERIFIED" | "SIM_FAILED" | "SKIPPED"
    pub seeds_tested: usize,
    pub valid_cases_run: usize,
    pub failure: Option<SimFailure>,
}

pub fn simulate_module(m: &Module, seeds: usize, fixed_seed: Option<u64>) -> Vec<FnSimReport> {
    let mut structs = BTreeMap::new();
    let mut typestates = BTreeMap::new();
    let mut tables = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Struct(s) => {
                structs.insert(s.name.clone(), s.clone());
            }
            Item::Typestate(ts) => {
                typestates.insert(ts.name.clone(), ts.clone());
            }
            Item::Table(t) => {
                tables.insert(t.name.clone(), t.clone());
            }
            Item::Fn(_)
            | Item::ExternFn(_)
            | Item::Effect(_)
            | Item::Test(_)
            | Item::TypeAlias(_)
            | Item::Trait(_)
            | Item::Impl(_) => {}
        }
    }

    let mut reports = Vec::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.requires.is_empty() && f.ensures.is_empty() {
                continue;
            }
            reports.push(simulate_fn(
                m,
                f,
                &structs,
                &typestates,
                &tables,
                seeds,
                fixed_seed,
            ));
        }
    }
    reports
}

fn simulate_fn(
    m: &Module,
    f: &FnDef,
    structs: &BTreeMap<String, StructDef>,
    typestates: &BTreeMap<String, TypestateDef>,
    tables: &BTreeMap<String, TableDef>,
    seeds: usize,
    fixed_seed: Option<u64>,
) -> FnSimReport {
    let seed_list: Vec<u64> = if let Some(s) = fixed_seed {
        vec![s]
    } else {
        (0..seeds)
            .map(|i| 0xA10_0000_0001u64.wrapping_add((i as u64).wrapping_mul(0x9E3779B97F4A7C15)))
            .collect()
    };

    let mut valid_runs = 0usize;

    for (idx, seed) in seed_list.iter().enumerate() {
        let mut gen_world = VirtualWorld::new(*seed);
        let mut init_tables: BTreeMap<String, Vec<BTreeMap<String, Value>>> = BTreeMap::new();
        for (tname, tdef) in tables {
            let mut rows = Vec::new();
            for _ in 0..4 {
                let mut row = BTreeMap::new();
                for col in &tdef.fields {
                    row.insert(
                        col.name.clone(),
                        gen_val(&col.ty, idx, &mut gen_world, structs, typestates),
                    );
                }
                rows.push(row);
            }
            init_tables.insert(tname.clone(), rows);
        }

        let orig_args: Vec<Value> = f
            .params
            .iter()
            .map(|p| gen_val(&p.ty, idx, &mut gen_world, structs, typestates))
            .collect();

        let mut run_args = orig_args.clone();
        let mut interp = Interpreter::new(m, *seed);
        interp.world.tables = init_tables.clone();

        match interp.call_fn(&f.name, &mut run_args) {
            Ok(_) => {
                valid_runs += 1;
            }
            Err(RuntimeFault::RequiresViolated(_)) => {
                // Input didn't satisfy precondition; skip this sample
            }
            Err(RuntimeFault::DeclaredFail(_, _)) => {
                valid_runs += 1;
            }
            Err(fault) => {
                let shrunk = shrink_inputs(m, f, *seed, &orig_args, &init_tables);
                return FnSimReport {
                    fn_name: f.name.clone(),
                    status: "SIM_FAILED".into(),
                    seeds_tested: idx + 1,
                    valid_cases_run: valid_runs + 1,
                    failure: Some(SimFailure {
                        replay_seed: format!("sim://0x{:016x}", seed),
                        fault: fault.display(),
                        original_inputs: format_args(&f.params, &orig_args),
                        shrunk_inputs: format_args(&f.params, &shrunk),
                    }),
                };
            }
        }
    }

    FnSimReport {
        fn_name: f.name.clone(),
        status: if valid_runs > 0 {
            "SIM_VERIFIED".into()
        } else {
            "SKIPPED".into()
        },
        seeds_tested: seed_list.len(),
        valid_cases_run: valid_runs,
        failure: None,
    }
}

fn gen_val(
    ty: &TypeExpr,
    iter_idx: usize,
    w: &mut VirtualWorld,
    structs: &BTreeMap<String, StructDef>,
    typestates: &BTreeMap<String, TypestateDef>,
) -> Value {
    match ty {
        TypeExpr::U64 => {
            let r = w.next_u64();
            match iter_idx % 6 {
                0 => Value::U64(r % 25),
                1 => Value::U64(r % 500),
                2 => {
                    let edges = [0, 1, 2, 10, 100, u64::MAX - 1, u64::MAX];
                    Value::U64(edges[(r as usize) % edges.len()])
                }
                3 => Value::U64(r % 10_000),
                4 => Value::U64(1 + (r % 64)),
                _ => Value::U64(r % 100_000),
            }
        }
        TypeExpr::I64 => {
            let r = w.next_u64();
            let v = (r % 200) as i64 - 100;
            Value::I64(v)
        }
        TypeExpr::F64 => {
            let r = w.next_u64();
            Value::F64((r % 1000) as f64 * 0.25)
        }
        TypeExpr::Bool => Value::Bool(w.next_u64() % 2 == 0),
        TypeExpr::Str => Value::Str(format!("s{}", w.next_u64() % 100)),
        TypeExpr::Unit => Value::Unit,
        TypeExpr::Key(tbl) => Value::Key(tbl.clone(), w.next_u64() % 4),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            gen_val(inner, iter_idx, w, structs, typestates)
        }
        TypeExpr::Named(name) => {
            let mut fs = BTreeMap::new();
            if let Some(sdef) = structs.get(name) {
                for f in &sdef.fields {
                    fs.insert(
                        f.name.clone(),
                        gen_val(&f.ty, iter_idx, w, structs, typestates),
                    );
                }
            }
            Value::Struct(name.clone(), fs)
        }
        TypeExpr::Typestate(ts, v) => {
            let mut fs = BTreeMap::new();
            if let Some(tdef) = typestates.get(ts) {
                if let Some(vdef) = tdef.variants.iter().find(|x| &x.name == v) {
                    for f in &vdef.fields {
                        fs.insert(
                            f.name.clone(),
                            gen_val(&f.ty, iter_idx, w, structs, typestates),
                        );
                    }
                }
            }
            Value::Variant(ts.clone(), v.clone(), fs)
        }
        TypeExpr::Union(_) => Value::Unit,
    }
}

/// Binary/delta shrinking of failing numeric inputs toward 0 while preserving failure
fn shrink_inputs(
    m: &Module,
    f: &FnDef,
    seed: u64,
    failing_args: &[Value],
    init_tables: &BTreeMap<String, Vec<BTreeMap<String, Value>>>,
) -> Vec<Value> {
    let mut best = failing_args.to_vec();
    for _round in 0..8 {
        let mut improved = false;
        for i in 0..best.len() {
            let candidates = shrink_value_candidates(&best[i]);
            for cand in candidates {
                let mut trial = best.clone();
                trial[i] = cand;
                if fails_non_requires(m, &f.name, seed, &trial, init_tables) {
                    best = trial;
                    improved = true;
                    break;
                }
            }
        }
        if !improved {
            break;
        }
    }
    best
}

fn shrink_value_candidates(v: &Value) -> Vec<Value> {
    match v {
        Value::U64(n) if *n > 0 => {
            let mut c = vec![Value::U64(0), Value::U64(1), Value::U64(n / 2)];
            if *n > 2 {
                c.push(Value::U64(n - 1));
            }
            c.into_iter().filter(|x| x != v).collect()
        }
        Value::I64(n) if *n != 0 => vec![Value::I64(0), Value::I64(n / 2)]
            .into_iter()
            .filter(|x| x != v)
            .collect(),
        Value::Struct(name, fs) => {
            let mut out = Vec::new();
            for (k, fv) in fs {
                for sub in shrink_value_candidates(fv) {
                    let mut next = fs.clone();
                    next.insert(k.clone(), sub);
                    out.push(Value::Struct(name.clone(), next));
                }
            }
            out
        }
        Value::Variant(ts, var, fs) => {
            let mut out = Vec::new();
            for (k, fv) in fs {
                for sub in shrink_value_candidates(fv) {
                    let mut next = fs.clone();
                    next.insert(k.clone(), sub);
                    out.push(Value::Variant(ts.clone(), var.clone(), next));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn fails_non_requires(
    m: &Module,
    fn_name: &str,
    seed: u64,
    args: &[Value],
    init_tables: &BTreeMap<String, Vec<BTreeMap<String, Value>>>,
) -> bool {
    let mut trial = args.to_vec();
    let mut interp = Interpreter::new(m, seed);
    interp.world.tables = init_tables.clone();
    matches!(
        interp.call_fn(fn_name, &mut trial),
        Err(RuntimeFault::Overflow(_))
            | Err(RuntimeFault::Underflow(_))
            | Err(RuntimeFault::DivByZero(_))
            | Err(RuntimeFault::EnsuresViolated(_))
            | Err(RuntimeFault::RuntimeError(_))
    )
}

fn format_args(params: &[Param], vals: &[Value]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (p, v) in params.iter().zip(vals.iter()) {
        map.insert(p.name.clone(), v.display());
    }
    map
}
