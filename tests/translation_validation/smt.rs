use std::io::Write;
use std::process::{Command, Stdio};

pub struct Formula {
    prefix: &'static str,
    definitions: Vec<String>,
    faults: Vec<String>,
}

impl Formula {
    pub fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            definitions: vec![],
            faults: vec![],
        }
    }

    pub fn value(&mut self, expression: String) -> String {
        let name = format!("{}{}", self.prefix, self.definitions.len());
        self.definitions
            .push(format!("(define-fun {name} () (_ BitVec 64) {expression})"));
        name
    }

    pub fn trap_if_zero(&mut self, path: &str, divisor: &str) {
        self.trap_if(path, &format!("(= {divisor} (_ bv0 64))"));
    }

    pub fn trap_if(&mut self, path: &str, condition: &str) {
        self.faults.push(format!("(and {path} {condition})"));
    }

    pub fn finish(self, result: &str) -> String {
        let p = self.prefix;
        format!(
            "{}\n(define-fun {p}_value () (_ BitVec 64) {result})\n\
             (define-fun {p}_trap () Bool (or false {}))",
            self.definitions.join("\n"),
            self.faults.join(" ")
        )
    }
}

fn solve(query: &str) -> Result<String, String> {
    let mut child = Command::new("z3")
        .args(["-in", "-smt2", "-T:10"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Z3 required for translation validation: {e}"))?;
    let sent = child.stdin.take().unwrap().write_all(query.as_bytes());
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    let text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("Z3 failed ({}): {text}", output.status));
    }
    Ok(text.trim().to_owned())
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Equivalent,
    Counterexample(String),
}

pub fn compare(arity: usize, source: &str, target: &str) -> Result<Verdict, String> {
    let mut query = String::from("(set-logic QF_BV)\n");
    for i in 0..arity {
        query.push_str(&format!("(declare-const x{i} (_ BitVec 64))\n"));
    }
    // SMT division is total. If both executions trap, their SMT values are irrelevant.
    query.push_str(&format!(
        "{source}\n{target}\n\
         (assert (or (distinct src_trap dst_trap)\n\
                     (and (not src_trap) (distinct src_value dst_value))))\n\
         (check-sat)\n"
    ));
    match solve(&query)?.as_str() {
        "unsat" => Ok(Verdict::Equivalent),
        "sat" => {
            let inputs = (0..arity).map(|i| format!("x{i} ")).collect::<String>();
            query.push_str(&format!(
                "(get-value ({inputs}src_trap dst_trap src_value dst_value))\n"
            ));
            let model = solve(&query)?;
            let values = model.strip_prefix("sat\n").ok_or("missing Z3 model")?;
            Ok(Verdict::Counterexample(values.to_owned()))
        }
        other => Err(format!("inconclusive solver result: {other}")),
    }
}
