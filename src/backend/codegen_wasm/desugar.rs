//! Rewrites that run before SSA lowering, so that one emitter can compile every body.
//!
//! - WebAssembly has one thread, so the statements of `parallel` and the turns of `par_for` run in
//!   order, as they do in the interpreter.
//! - A `@server` block becomes a call of a host function. SSA lowering would otherwise compile the
//!   body of the block into the client.

use super::RpcSiteBinding;
use crate::ast::*;
use crate::opt::shorthand::{each_part, each_stmt_part, Part};
use std::collections::BTreeMap;

/// The number of words that `env.rpc_call` carries to the server.
pub(super) const RPC_ARGS: usize = 3;

/// No identifier has a `#`, so a program cannot declare or call such a function itself.
const RPC_PREFIX: &str = "rpc#";

/// The endpoint that a call of a rewritten `@server` block goes to.
pub(super) fn rpc_id(callee: &str) -> Option<i32> {
    callee.strip_prefix(RPC_PREFIX)?.parse().ok()
}

/// Returns the number of `@server` blocks that became calls.
pub(super) fn desugar(
    m: &mut Module,
    bindings: &BTreeMap<(String, usize), RpcSiteBinding>,
) -> Result<usize, String> {
    let mut endpoints = BTreeMap::new();
    let mut sites = 0;
    for item in &mut m.items {
        let Item::Fn(f) = item else { continue };
        let mut pass = Desugar {
            fn_name: &f.name,
            params: &f.params,
            bindings,
            endpoints: &mut endpoints,
            sites: 0,
            in_par_for: false,
            error: None,
        };
        pass.block(&mut f.body);
        if let Some(error) = pass.error {
            return Err(format!("wasm: {error} in `{}`", f.name));
        }
        let expected = bindings.keys().filter(|(name, _)| *name == f.name).count();
        if pass.sites != expected {
            return Err(format!(
                "wasm: `{}` has {} @server blocks, but {expected} RPC bindings",
                f.name, pass.sites
            ));
        }
        sites += pass.sites;
    }
    m.items.extend(endpoints.into_values().map(Item::ExternFn));
    Ok(sites)
}

struct Desugar<'a> {
    fn_name: &'a str,
    params: &'a [Param],
    bindings: &'a BTreeMap<(String, usize), RpcSiteBinding>,
    endpoints: &'a mut BTreeMap<i32, ExternFnDef>,
    sites: usize,
    in_par_for: bool,
    error: Option<String>,
}

impl Desugar<'_> {
    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        }
    }

    fn block(&mut self, b: &mut Block) {
        for mut stmt in std::mem::take(&mut b.stmts) {
            let outer = self.in_par_for;
            self.in_par_for |= matches!(stmt, Stmt::ParFor { .. });
            each_stmt_part(&mut stmt, &mut |part| self.part(part));
            self.in_par_for = outer;
            match stmt {
                Stmt::Parallel { body, .. } => {
                    b.stmts.extend(body.stmts);
                    b.stmts.extend(body.tail.map(|tail| Stmt::ExprStmt {
                        span: tail.span(),
                        expr: *tail,
                    }));
                }
                Stmt::ParFor {
                    var,
                    start,
                    end,
                    body,
                    span,
                    reduce: _,
                } => b.stmts.push(Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    span,
                }),
                stmt => {
                    if self.in_par_for && matches!(stmt, Stmt::Return { .. }) {
                        self.refuse("`return` inside `par_for` is not supported".into());
                    }
                    b.stmts.push(stmt);
                }
            }
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        if let Expr::TierRpc { span, .. } = e {
            let span = *span;
            match self.rpc_call(span) {
                Ok(call) => *e = call,
                Err(error) => self.refuse(error),
            }
        } else {
            each_part(e, &mut |part| self.part(part));
        }
    }

    fn refuse(&mut self, error: String) {
        self.error.get_or_insert(error);
    }

    fn rpc_call(&mut self, span: Span) -> Result<Expr, String> {
        let site = self.sites;
        self.sites += 1;
        let binding = self
            .bindings
            .get(&(self.fn_name.to_string(), site))
            .ok_or_else(|| format!("missing RPC binding for @server block #{site}"))?;
        if binding.captured_vars.len() > RPC_ARGS {
            return Err(format!(
                "@server block #{site} uses {} values of the client, but a call carries {RPC_ARGS}",
                binding.captured_vars.len()
            ));
        }
        let mut params = Vec::new();
        for name in &binding.captured_vars {
            let param = self
                .params
                .iter()
                .find(|p| p.name == *name)
                .ok_or_else(|| {
                    format!("@server block #{site} uses `{name}`, which is not a parameter")
                })?;
            if !is_word(&param.ty) {
                return Err(format!(
                    "@server block #{site} uses `{name}`, and only integers and bools go to the server"
                ));
            }
            params.push(Param {
                mode: ParamMode::Read,
                ..param.clone()
            });
        }
        let callee = format!("{RPC_PREFIX}{}", binding.rpc_id);
        self.endpoints.insert(
            binding.rpc_id,
            ExternFnDef {
                name: callee.clone(),
                params,
                ret_ty: TypeExpr::U64,
                uses: None,
                trusted_stdlib: false,
                is_priv: false,
                origin_module: None,
                span,
            },
        );
        let captured = binding.captured_vars.iter();
        Ok(Expr::Call {
            callee,
            args: captured
                .map(|name| CallArg::read(Expr::Var(name.clone(), span)))
                .collect(),
            span,
        })
    }
}

fn is_word(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Key(_) => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_word(inner),
        _ => false,
    }
}
