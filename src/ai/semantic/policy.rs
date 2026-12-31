use super::{Analysis, Head};
use crate::ast::{Block, Expr, Item, Module};
use crate::smt::{
    index::{walk_block, Node},
    VerifyStatus,
};
use crate::synth::preserves_clauses;
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct CommitPolicy {
    pub proof_regression: bool,
    pub spec_weakening: bool,
    pub capability_escalation: bool,
    pub test_deletion: bool,
}

// Use declared names so linker renumbering cannot match unrelated functions.
fn proofs(analysis: &Analysis) -> BTreeMap<String, VerifyStatus> {
    let program = &analysis.program;
    let name = |n: &str| program.qualified_name(n).unwrap_or_else(|| n.to_owned());
    if let Some(current) = analysis.cache.current_proofs() {
        return current.map(|(n, p)| (name(n), p.status.clone())).collect();
    }
    analysis
        .cache
        .clone()
        .check_in_place(program.whole())
        .verifications
        .into_iter()
        .map(|v| (name(&v.fn_name), v.status))
        .collect()
}

fn assertions(body: &Block) -> Vec<&Expr> {
    let mut checks = Vec::new();
    walk_block(body, &mut |node| {
        if let Node::Expr(e @ Expr::Call { callee, .. }) = node {
            if matches!(callee.as_str(), "assert" | "assert_eq") {
                checks.push(e);
            }
        }
    });
    checks
}

impl CommitPolicy {
    pub(super) fn check(&self, old: &Head, new: &Head) -> Result<(), String> {
        if self.spec_weakening || self.capability_escalation || self.test_deletion {
            for (path, text) in old.snapshot.files().iter() {
                let next = new
                    .snapshot
                    .files()
                    .get(path)
                    .ok_or("missing candidate file")?;
                if text == next {
                    continue;
                }
                let (before, _) = old
                    .analysis
                    .program
                    .original(path, text)
                    .ok_or("missing baseline module")?;
                let (after, _) = new
                    .analysis
                    .program
                    .original(path, next)
                    .ok_or("missing candidate module")?;
                self.check_module(path, before, after)?;
            }
        }
        if self.proof_regression {
            let after = proofs(&new.analysis);
            for (name, status) in proofs(&old.analysis) {
                if status == VerifyStatus::Proven && after.get(&name) != Some(&VerifyStatus::Proven)
                {
                    let now = after.get(&name).map_or("UNVERIFIED", VerifyStatus::as_str);
                    return Err(format!(
                        "--forbid-proof-regression: {name}: PROVEN -> {now}"
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_module(&self, path: &str, before: &Module, after: &Module) -> Result<(), String> {
        let mut functions = BTreeMap::new();
        let mut tests = BTreeMap::new();
        for item in &before.items {
            match item {
                Item::Fn(f) => {
                    functions.insert(&f.name, f);
                }
                Item::Test(t) => {
                    tests.insert(&t.name, t);
                }
                _ => {}
            }
        }
        for item in &after.items {
            match item {
                Item::Fn(f) => {
                    let prior = functions.remove(&f.name);
                    if self.capability_escalation {
                        if let Some(cap) = f
                            .uses
                            .iter()
                            .find(|c| !prior.is_some_and(|p| p.uses.contains(c)))
                        {
                            return Err(format!(
                                "--forbid-capability-escalation: {path}::{} added {cap}",
                                f.name
                            ));
                        }
                    }
                    if self.spec_weakening
                        && prior.is_some_and(|p| {
                            !preserves_clauses(&p.requires, &f.requires)
                                || !preserves_clauses(&p.ensures, &f.ensures)
                                || (!p.ensures.is_empty() && p.ensures_bind != f.ensures_bind)
                        })
                    {
                        return Err(format!(
                            "--forbid-spec-weakening: {path}::{} lost a contract clause",
                            f.name
                        ));
                    }
                }
                Item::Test(t) if self.test_deletion => {
                    if let Some(previous) = tests.remove(&t.name) {
                        let mut checks = assertions(&t.body);
                        for assertion in assertions(&previous.body) {
                            let Some(i) = checks
                                .iter()
                                .position(|e| crate::fmt::same_meaning(*e, assertion))
                            else {
                                return Err(format!(
                                    "--forbid-test-deletion: {path}::{} lost an assertion",
                                    t.name
                                ));
                            };
                            checks.swap_remove(i);
                        }
                    }
                }
                _ => {}
            }
        }
        if self.test_deletion {
            if let Some(name) = tests.keys().next() {
                return Err(format!("--forbid-test-deletion: removed {path}::{name}"));
            }
        }
        if self.spec_weakening {
            if let Some(f) = functions
                .values()
                .find(|f| !f.requires.is_empty() || !f.ensures.is_empty())
            {
                return Err(format!(
                    "--forbid-spec-weakening: removed {path}::{}",
                    f.name
                ));
            }
        }
        Ok(())
    }
}
