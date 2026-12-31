use axiom::ai::semantic::{Transaction, Workspace};
use axiom::patch::{PatchOp, apply_transactional_patch};
use axiom::smt::VerifyStatus;

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn assert_matches_fresh_commit(workspace: &Workspace, tx: Transaction, edits: Vec<PatchOp>) {
    let base = workspace.snapshot();
    let fresh = apply_transactional_patch(base.source(), &PatchOp::Batch(edits)).unwrap();
    assert!(fresh.committed, "{}", fresh.summary);
    assert_eq!(tx.source(), fresh.patched_source);
    let snapshot = workspace.commit(tx).unwrap();
    assert_eq!(snapshot.source(), fresh.patched_source);
}

#[test]
fn changing_a_contracted_fee_body_reuses_both_callers() {
    let source = "module fees
fn calc_fee(amount: u64, bps: u64) -> u64
    requires { amount <= 1000000, bps <= 10000 }
    ensures |fee| { fee <= amount }
{ 0 }

fn settle_a(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |net| { net <= amount }
{ let f = calc_fee(amount, 200); amount - f }

fn settle_b(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |net| { net <= amount }
{ let f = calc_fee(amount, 500); amount - f }
";
    let workspace = Workspace::new(source.into()).unwrap();
    let mut tx = workspace.begin();
    assert_eq!(tx.cache_hits(), 0);
    let fee = replace("calc_fee", "{ (amount * bps) / 10000 }");
    let simplified = replace("calc_fee", "{ let p = amount * bps; p / 10000 }");
    tx.patch(fee.clone()).unwrap();
    tx.patch(simplified.clone()).unwrap();
    assert_eq!(tx.cache_hits(), 2);

    let draft = tx.source().to_owned();
    for body in ["{ true }", "{ 1 }"] {
        assert!(tx.patch(replace("calc_fee", body)).is_err());
        assert_eq!(tx.source(), draft);
        assert_eq!(tx.cache_hits(), 2);
    }
    assert_matches_fresh_commit(&workspace, tx, vec![fee, simplified]);
}

#[test]
fn changing_an_uncontracted_helper_invalidates_the_callers_proof() {
    let source = "module demo
fn helper() -> u64 { 0 }
fn total() -> u64 ensures |r| { r <= 2 } { helper() }
";
    let workspace = Workspace::new(source.into()).unwrap();
    let mut tx = workspace.begin();
    let first = replace("helper", "{ 1 }");
    let caller = replace("total", "{ let n = helper(); n }");
    tx.patch(first.clone()).unwrap();
    tx.patch(caller.clone()).unwrap();
    assert_eq!(tx.cache_hits(), 1);

    let draft = tx.source().to_owned();
    let invalid = replace("helper", "{ 3 }");
    let fresh = apply_transactional_patch(&draft, &invalid).unwrap();
    assert!(!fresh.committed);
    assert!(
        fresh
            .report
            .tier1
            .iter()
            .any(|v| v.fn_name == "total" && v.status == VerifyStatus::ProofFailed)
    );
    assert!(tx.patch(invalid).is_err());
    assert_eq!(tx.source(), draft);
    assert_eq!(tx.cache_hits(), 1);

    let valid = replace("helper", "{ 2 }");
    tx.patch(valid.clone()).unwrap();
    assert_eq!(tx.cache_hits(), 0);
    assert_matches_fresh_commit(&workspace, tx, vec![first, caller, valid]);
}
