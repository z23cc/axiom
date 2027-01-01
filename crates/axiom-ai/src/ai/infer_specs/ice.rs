//! Learn a threshold invariant over normalized counters, then specialize it.
//! Only the ordinary whole-function and progress checks can publish a clause.

mod learner;
mod teacher;

use super::affine::update;
use crate::ast::{BinOp, Expr, FnDef, ParamMode, Stmt, TypeExpr};
use learner::Sample;
use std::sync::OnceLock;

fn synthesize(mut observe: impl FnMut(u16, Sample)) -> Option<u16> {
    let mut samples = Vec::new();
    for _ in 0..32 {
        let mask = learner::learn(4, &samples)?;
        let sample = match teacher::check(mask)? {
            Ok(()) => return Some(mask),
            Err(sample) => sample,
        };
        if samples.contains(&sample) {
            return None;
        }
        observe(mask, sample);
        samples.push(sample);
    }
    None
}

fn classifier() -> Option<u16> {
    // A successful proof concerns the same mathematical transition in every
    // file. A transient solver failure must not poison later requests.
    static PROVED: OnceLock<u16> = OnceLock::new();
    if let Some(mask) = PROVED.get() {
        return Some(*mask);
    }
    let mask = synthesize(|_, _| {})?;
    Some(*PROVED.get_or_init(|| mask))
}

// Split the truth table on successive predicate bits. Skip irrelevant
// predicates and simplify constant children before emitting source.
fn render(mask: u16, live: u16, predicates: &[String]) -> String {
    if mask & live == 0 {
        return "false".into();
    }
    if mask & live == live {
        return "true".into();
    }
    let test = &predicates[0];
    let split = [0xaaaa, 0xcccc, 0xf0f0, 0xff00][4 - predicates.len()];
    let yes = render(mask, live & split, &predicates[1..]);
    let no = render(mask, live & !split, &predicates[1..]);
    if yes == no {
        return yes;
    }
    match (yes.as_str(), no.as_str()) {
        ("true", "false") => test.clone(),
        ("false", "true") => format!("!({test})"),
        ("true", _) => format!("({test}) || ({no})"),
        ("false", _) => format!("!({test}) && ({no})"),
        (_, "true") => format!("!({test}) || ({yes})"),
        (_, "false") => format!("({test}) && ({yes})"),
        _ => format!("(({test}) && ({yes})) || (!({test}) && ({no}))"),
    }
}

fn initial<'a>(f: &'a FnDef, index: usize, var: &str) -> Option<&'a Expr> {
    f.body.stmts[..index].iter().rev().find_map(|s| match s {
        Stmt::Let {
            name,
            mutable: true,
            ty: None | Some(TypeExpr::U64),
            value,
            ..
        } if name == var => Some(value),
        _ => None,
    })
}

pub(super) fn candidate(f: &FnDef, index: usize) -> Option<String> {
    let Stmt::While {
        cond: Expr::Binary {
            op: BinOp::Lt, lhs, ..
        },
        body,
        ..
    } = &f.body.stmts[index]
    else {
        return None;
    };
    let Expr::Var(counter, _) = lhs.as_ref() else {
        return None;
    };
    let [
        Stmt::If {
            cond:
                Expr::Binary {
                    op: BinOp::Lt,
                    lhs: guard,
                    rhs,
                    ..
                },
            then_blk,
            else_blk,
            ..
        },
        advance,
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    let [change] = then_blk.stmts.as_slice() else {
        return None;
    };
    let (acc, stride) = update(change)?;
    let Expr::Var(test, _) = guard.as_ref() else {
        return None;
    };
    if body.tail.is_some()
        || then_blk.tail.is_some()
        || acc == counter
        || update(advance)? != (counter, 1)
        || stride <= 0
        || !matches!(initial(f, index, counter)?, Expr::IntLit(0, _))
    {
        return None;
    }
    let scalar = |value: &Expr| match value {
        Expr::IntLit(n, _) if *n >= 0 => Some(n.to_string()),
        Expr::Var(name, _)
            if f.params
                .iter()
                .any(|p| p.name == *name && p.mode == ParamMode::Read && p.ty == TypeExpr::U64) =>
        {
            Some(name.clone())
        }
        _ => None,
    };
    let cap = scalar(rhs)?;
    let seed = scalar(initial(f, index, acc)?)?;
    if test != counter && !(test == acc && seed == "0" && stride == 1) {
        return None;
    }
    let later = if let Some(other) = else_blk {
        let [change] = other.stmts.as_slice() else {
            return None;
        };
        let (target, step) = update(change)?;
        if other.tail.is_some() || target != acc || test != counter || step <= 0 || step == stride {
            return None;
        }
        step
    } else {
        0
    };
    let at = |x: &str| {
        let delta = if stride == 1 {
            x.to_owned()
        } else {
            format!("{x} * {stride}")
        };
        if seed == "0" {
            format!("{acc} == {delta}")
        } else {
            format!("{acc} == {seed} + {delta}")
        }
    };
    // A normalized count h means seed + h*stride + (i-h)*later.
    // Keep the subtraction inside the selected arm so i < cap is safe.
    let mut saturated = at(&cap);
    let mut zero_count = format!("{acc} == {seed}");
    if later != 0 {
        saturated.push_str(&format!(" + ({counter} - {cap}) * {later}"));
        zero_count.push_str(&format!(" + {counter} * {later}"));
    }
    let predicates = [
        format!("{counter} < {cap}"),
        at(counter),
        saturated,
        zero_count,
    ];
    Some(render(classifier()?, u16::MAX, &predicates))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learned_table_classifies_thresholds_and_all_three_obligation_types() {
        let mut evidence = vec![];
        let mask = synthesize(|hypothesis, sample| {
            eprintln!("{hypothesis:04x} -> {sample:?}");
            evidence.push(sample);
        })
        .expect("the four predicates suffice");
        eprintln!("proved {mask:04x} in {} rounds", evidence.len() + 1);
        assert!(evidence.iter().any(|s| matches!(s, Sample::Negative(_))));
        assert!(evidence.iter().any(|s| matches!(s, Sample::Positive(_))));
        for i in 0..6 {
            for c in 0..6 {
                for a in 0..6 {
                    let v = u8::from(i < c)
                        | u8::from(a == i) << 1
                        | u8::from(a == c) << 2
                        | u8::from(a == 0) << 3;
                    assert_eq!(mask & (1 << v) != 0, a == i.min(c));
                }
            }
        }
    }
}
