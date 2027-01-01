use super::{recognize, verify};
use axiom::{
    ast::{BinOp, Item, Stmt},
    parser::parse_module,
    runtime::{Interpreter, Value},
};
use serde_json::{Value as Json, json};

const TRACK: &str = include_str!("stability.ax");

// Erase observer declarations and updates, retaining both guards, every
// vector operation and both cursor steps for the original template check.
fn projection(program: &str, op: BinOp) -> Result<(), String> {
    let mut erased = program.to_owned();
    let mut remove = |part: &str| -> Result<(), String> {
        if erased.matches(part).count() != 1 {
            return Err("expected one copy of each observer operation".into());
        }
        erased = erased.replacen(part, "", 1);
        Ok(())
    };
    for declaration in [
        "let key = v[left];",
        "let mut p = left;",
        "let mut q = right;",
    ] {
        remove(declaration)?;
    }
    for tag in ["p", "q"] {
        let update = format!(
            "{tag} = if {tag} == j {{ j - 1 }} else {{ if {tag} == j - 1 {{ j }} else {{ {tag} }} }};"
        );
        remove(&update)?;
    }
    let mut proof = parse_module(&erased).map_err(|e| e.message)?;
    let input = include_str!("sort.ax").replace("] > v[", &format!("] {} v[", op.as_str()));
    if recognize::recognize(&input)? != op {
        return Err("comparison mismatch".into());
    }
    let original = parse_module(&input).map_err(|e| e.message)?;
    let mut canonical = original.clone();
    let [Item::Fn(f)] = proof.items.as_mut_slice() else {
        return Err("expected one tracking function".into());
    };
    let [Item::Fn(sort)] = canonical.items.as_mut_slice() else {
        return Err("missing sort".into());
    };
    let mismatch = "tracking loop does not project to insertion";
    if f.body.stmts.len() != 2 {
        return Err(mismatch.into());
    }
    let stmts = &mut f.body.stmts;
    let Stmt::While {
        body,
        invariants,
        decreases,
        ..
    } = &mut stmts[1]
    else {
        return Err(mismatch.into());
    };
    invariants.clear();
    *decreases = None;
    let [
        _,
        Stmt::While {
            invariants,
            decreases,
            ..
        },
        _,
    ] = body.stmts.as_mut_slice()
    else {
        return Err(mismatch.into());
    };
    invariants.clear();
    *decreases = None;
    sort.body.stmts = std::mem::take(stmts);
    if !axiom::fmt::same_program(&canonical, &original) {
        return Err(mismatch.into());
    }
    Ok(())
}

pub(super) fn check(op: BinOp) -> Result<Json, String> {
    let source = TRACK.replace("] > v[", &format!("] {} v[", op.as_str()));
    projection(&source, op)?;
    if matches!(op, BinOp::Gt | BinOp::Lt) {
        let checks = verify(&source, &["follows"])?;
        return Ok(
            json!({"status":"proven","obligations":checks["follows"],"source":source,"witness":null}),
        );
    }

    // A failed induction obligation alone is not an execution witness.
    // Run the two labelled occurrences and read their actual positions.
    let runner = source
        .replace("-> bool", "-> Vec<u64>")
        .replace("    ensures |r| { r }", "")
        .replace(
            "p < q && q < v.len() && v[p] == key && v[q] == key",
            "[p,q]",
        )
        + "\nfn replay() -> Vec<u64> { follows(take [0,0], 0, 1) }";
    let mut module = parse_module(&runner).map_err(|e| e.message)?;
    let Item::Fn(f) = &mut module.items[0] else {
        return Err("missing observer".into());
    };
    for stmt in &mut f.body.stmts {
        if let Stmt::While {
            body, invariants, ..
        } = stmt
        {
            invariants.clear();
            for inner in &mut body.stmts {
                if let Stmt::While { invariants, .. } = inner {
                    invariants.clear()
                }
            }
        }
    }
    if axiom::check::check_module(&module).has_errors() {
        return Err("invalid stability replay".into());
    }
    // `v[i]` becomes a call here.
    axiom::mono::specialize_module(&mut module);
    let mut vm = Interpreter::new(&module, 0);
    let Value::VecHandle(id) = vm.call_fn("replay", &mut []).map_err(|e| e.display())? else {
        return Err("missing tag positions".into());
    };
    if !matches!(
        vm.world.vecs[id].iter().collect::<Vec<_>>().as_slice(),
        [Value::U64(1), Value::U64(0)]
    ) {
        return Err("tie did not reverse".into());
    }
    Ok(
        json!({"status":"counterexample","obligations":0,"witness":{"keys":[0,0],"before":[0,1],"after":[1,0]}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_drift_in_observers_and_execution() {
        for (from, to) in [
            ("v[j] = t;", "v[j] = 0;"),
            ("let mut q = right;", "let mut q = left;"),
            ("p == j - 1", "p == j"),
            ("q == j { j - 1", "q == j { j"),
            ("j -= 1", "j -= 2"),
            ("] > v[", "] >= v["),
        ] {
            let changed = TRACK.replace(from, to);
            assert_ne!(changed, TRACK);
            assert!(projection(&changed, BinOp::Gt).is_err(), "{from}");
        }
    }
}
