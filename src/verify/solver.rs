//! Single-query routing. Batched unknowns are retried individually by Tier 1.
//! The public Z3 pool and its on-disk UNSAT cache only see Z3's answers.

pub(super) mod cache_key;

use super::z3_pool::{query_z3, Z3Reply};
use std::io::Write;
use std::process::{Command, Stdio};

pub(crate) fn query(script: &str, model: Option<&str>) -> Result<Z3Reply, String> {
    let reply = query_z3(script, model)?;
    if reply.status == "unknown" {
        if let Some(answer) = retry(script, model) {
            return Ok(answer);
        }
    }
    Ok(reply)
}

// Only consume whole solver settings in the generated preamble. In particular,
// never filter out an assertion or change any part of the encoded formula.
fn problem(script: &str, model: Option<&str>) -> Option<String> {
    let mut body = script.trim_start();
    let mut logic = None;
    while body.starts_with("(set-") {
        let (line, rest) = body.split_once('\n')?;
        match line.trim() {
            l @ ("(set-logic QF_BV)" | "(set-logic QF_BVFP)") if logic.is_none() => logic = Some(l),
            "(set-option :produce-models true)" => {}
            setting => {
                let value = setting
                    .strip_prefix("(set-option :rlimit ")
                    .or_else(|| setting.strip_prefix("(set-option :timeout "))?;
                value.strip_suffix(')')?.parse::<u64>().ok()?;
            }
        }
        body = rest.trim_start();
    }
    let logic = logic?;
    let formula = body.trim_end().strip_suffix("(check-sat)")?;
    if formula.contains("(check-sat") {
        return None;
    }
    Some(format!("{logic}\n{body}\n{}\n", model.unwrap_or_default()))
}

fn retry(script: &str, model: Option<&str>) -> Option<Z3Reply> {
    let input = problem(script, model)?;
    let mut command = Command::new("bitwuzla");
    command
        .args(["-t", "2000", "-m", "--bv-output-format", "16"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    super::z3_pool::close_inherited_descriptors(&mut command);
    let mut child = command.spawn().ok()?;
    let sent = child.stdin.take()?.write_all(input.as_bytes());
    let out = child.wait_with_output().ok()?;
    if sent.is_err() || !out.status.success() || !out.stderr.is_empty() {
        return None;
    }
    decode(std::str::from_utf8(&out.stdout).ok()?, model)
}

fn decode(output: &str, model: Option<&str>) -> Option<Z3Reply> {
    let output = output.trim();
    if output == "unsat" || (output == "sat" && model.is_none()) {
        return Some(Z3Reply {
            status: output.into(),
            model_raw: String::new(),
        });
    }
    let raw = output.strip_prefix("sat\n")?.trim();
    let names = model?
        .trim()
        .strip_prefix("(get-value (")?
        .strip_suffix("))")?;
    // Consumers pair values with request labels by position. Require a complete
    // ordered model of words, Booleans and diff-verify's two-bit fault codes.
    let mut rest = raw.strip_prefix('(')?.strip_suffix(')')?;
    for name in names.split_whitespace() {
        let (pair, tail) = rest.trim_start().strip_prefix('(')?.split_once(')')?;
        let mut fields = pair.split_whitespace();
        if fields.next()? != name {
            return None;
        }
        let value = fields.next()?;
        let word = value
            .strip_prefix("#x")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        if fields.next().is_some()
            || !(word || matches!(value, "true" | "false" | "#b00" | "#b01" | "#b10" | "#b11"))
        {
            return None;
        }
        rest = tail;
    }
    rest.trim().is_empty().then(|| Z3Reply {
        status: "sat".into(),
        model_raw: raw.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_only_accepts_single_word_or_float_queries() {
        let body = "(declare-const x (_ BitVec 64))\n(assert (= x (bvor x x)))\n(check-sat)";
        for header in [
            "(set-option :timeout 2000)\n(set-logic QF_BV)",
            "(set-logic QF_BV)\n        (set-option :timeout 5000)",
            "(set-option :rlimit 100000)\n(set-logic QF_BV)",
            "(set-logic QF_BV)\n(set-option :produce-models true)\n(set-option :rlimit 5000000)",
        ] {
            let script = format!("{header}\n{body}");
            assert_eq!(
                problem(&script, None).unwrap().trim(),
                format!("(set-logic QF_BV)\n{body}")
            );
        }
        for script in [
            "(set-option :rlimit 1)\n(assert (= 1 1))\n(check-sat)",
            "(set-logic QF_LIA)\n(check-sat)",
            "(set-logic QF_BV)\n(set-option :rlimit 1)(assert false)\n(check-sat)",
            "(set-logic QF_BV)\n(check-sat)\n(check-sat)",
        ] {
            assert!(problem(script, None).is_none());
        }
    }

    #[test]
    fn diagnostics_and_incomplete_models_cannot_decide_a_query() {
        let model = Some("(get-value (x y))");
        assert!(decode("unsat\n", model).is_some());
        assert!(decode("sat\n((x true) (y #x8000000000000000))", model).is_some());
        for output in [
            "unknown",
            "unsat\n(error)",
            "sat",
            "sat\n((x true))",
            "sat\n((y true) (x false))",
            "sat\n((x true) (y #xabc))",
            "sat\n((x true) (y false))\nunsat",
        ] {
            assert!(decode(output, model).is_none(), "{output}");
        }
    }

    #[test]
    #[ignore = "requires bitwuzla on PATH"]
    fn real_solver_retries_resource_limited_z3_queries() {
        let prefix = "(set-option :rlimit 1)\n(set-logic QF_BV)\n\
            (declare-const x (_ BitVec 64))\n(declare-const p Bool)\n\
            (define-fun __old_fault () (_ BitVec 2) #b01)\n\
            (assert (= x #x8000000000000000))\n(assert p)\n";
        let words = format!("{prefix}(check-sat)");
        let impossible = format!("{prefix}(assert (bvult x #x8000000000000000))\n(check-sat)");
        let fp = "(set-option :produce-models true)\n(set-option :rlimit 1)\n(set-logic QF_BVFP)\n\
            (declare-const x!bits (_ BitVec 64))\n\
            (define-fun x () (_ FloatingPoint 11 53) ((_ to_fp 11 53) x!bits))\n\
            (assert (fp.eq x (_ +zero 11 53)))\n\
            (assert (fp.lt (fp.div RNE ((_ to_fp 11 53) #x3ff0000000000000) x) (_ +zero 11 53)))\n\
            (check-sat)";
        for script in [words.as_str(), &impossible, fp] {
            assert_eq!(query_z3(script, None).unwrap().status, "unknown");
        }
        let get = Some("(get-value (x p __old_fault))");
        let model = query(&words, get).unwrap();
        assert_eq!(model.status, "sat");
        assert!(model.model_raw.contains("(x #x8000000000000000)"));
        assert!(model.model_raw.contains("(p true)"));
        assert!(model.model_raw.contains("(__old_fault #b01)"));
        assert_eq!(query(&impossible, get).unwrap().status, "unsat");
        let model = query(fp, Some("(get-value (x!bits))")).unwrap();
        assert_eq!(model.status, "sat");
        assert!(model.model_raw.contains("(x!bits #x8000000000000000)"));
        assert_eq!(query_z3(&impossible, get).unwrap().status, "unknown");
    }
}
