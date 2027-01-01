//! Sandbox policy at the interpreter boundary. Test blocks have implicit effects in
//! Axiom. Tier 0 checks the explicit uses clauses of their callees before execution.
use super::*;

impl Interpreter<'_> {
    pub(crate) fn run_sandbox_test(&mut self, test: &TestDef) -> Result<(), String> {
        self.world.max_steps = 250_000;
        self.world.sandbox = Some(Vec::new());
        self.run_test(test).map_err(|fault| {
            let events = self.world.sandbox.as_ref().expect("sandbox world");
            format!(
                "{}\nsandbox trace: seed={} steps={} [{}]",
                fault.display(),
                self.world.seed,
                self.world.steps,
                events.join(", ")
            )
        })
    }
}

impl VirtualWorld {
    pub(super) fn sandbox_method(
        &mut self,
        owner: &str,
        method: &str,
        args: &[Value],
    ) -> Result<(), RuntimeFault> {
        let Some(events) = &mut self.sandbox else {
            return Ok(());
        };
        let Some(op) = crate::verify::builtins::lookup(owner, method, true) else {
            return Ok(());
        };
        let owner = op.owner;
        let method = method.trim_start_matches('_');
        if op.effect.is_empty() && owner != "Tensor" {
            return Ok(());
        }
        if events.len() < 128 {
            events.push(format!("{}:{owner}.{method}", self.steps));
        }
        match (owner, method) {
            ("Fs", "read_text" | "write_text")
            | ("Io", "argc" | "arg" | "env" | "read_file" | "read_sibling")
            | ("Clock", "unix_seconds" | "monotonic_ns" | "monotonic_ms" | "monotonic_us")
            | ("Console", "print")
            | ("Net", "node_id")
            | ("Rand", "next_u64" | "range")
            | ("Mem", "live_allocs" | "freed_allocs")
            | ("Task", "join_all")
            | ("Channel", "new")
            | ("Arena", "freed_bytes")
            | ("AuditLog", "record") => Ok(()),
            ("Net", "http_serve") if arg_u64(args, 0) <= 65535 => Ok(()),
            ("Net", "http_get" | "http_post")
                if arg_u64(args, 1) <= 65535
                    && matches!(args.first(), Some(Value::Str(host)) if matches!(host.bytes(), b"127.0.0.1" | b"localhost" | b"::1" | b"[::1]")) =>
            {
                Ok(())
            }
            _ => Err(RuntimeFault::RuntimeError(format!(
                "sandbox denied {owner}.{method}"
            ))),
        }
    }
}
