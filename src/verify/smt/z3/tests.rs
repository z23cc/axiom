use super::*;

#[test]
fn unavailable_or_inconclusive_entry_checks_never_pass() {
    for reply in [
        Ok(z3_pool::Z3Reply {
            status: "unknown".into(),
            model_raw: String::new(),
        }),
        Ok(z3_pool::Z3Reply {
            status: "(error \"invalid assertion\")".into(),
            model_raw: String::new(),
        }),
        Err("z3 unavailable".into()),
    ] {
        let (status, note) = classify_preconditions(reply).unwrap_err();
        assert_eq!(status, VerifyStatus::FallbackSim);
        assert!(note.starts_with("PRECONDITION_UNKNOWN"));
    }
}
