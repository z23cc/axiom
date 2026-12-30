use crate::acp;
use crate::ast::*;
use crate::codegen_wasm::{emit_wasm_module, RpcSiteBinding};
use crate::csg::semantic_hash;
use crate::durable_sqlite::generate_schema_sql;
use crate::fmt;
use crate::json;
use crate::smt::VerifyStatus;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct RpcEndpoint {
    pub id: i32,
    pub name: String,
    pub client_fn: String,
    pub params: Vec<(String, TypeExpr)>,
    pub ret_ty: TypeExpr,
    pub uses: Vec<String>,
    pub hash: String,
    pub secret_safe: bool,
}

#[derive(Debug, Clone)]
pub struct SplitBundle {
    pub module_name: String,
    pub server_module: Module,
    pub client_module: Module,
    pub rpc_endpoints: Vec<RpcEndpoint>,
    pub schema_sql: String,
    pub client_wasm: Vec<u8>,
    pub client_exports: Vec<String>,
    pub rpc_manifest_json: String,
    pub client_bridge_mjs: String,
}

/// Automatic Multi-Tier Full-Stack Slicer:
/// Takes a single verified `.ax` module and splits it into:
///   1. Server module (durable tables + `@server` fns + auto-extracted typed RPC handlers)
///   2. Client module compiled directly to `client.wasm` (zero `@server` secrets included!)
///   3. `schema.sql` for ACID SQLite persistence
///   4. `rpc_manifest.json` + `client_bridge.mjs` typed ESM bridge
pub fn split_fullstack(m: &Module) -> Result<SplitBundle, String> {
    // 1. Verify Tier 0 + Tier 1 before splitting!
    let report = acp::analyze_module(m);
    if report.tier0.has_errors() {
        return Err(format!(
            "cannot split module with Tier 0 errors:\n{}",
            acp::render_check_human(&report)
        ));
    }
    if report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::ProofFailed)
    {
        return Err(format!(
            "cannot split module with failed Tier 1 Z3 proofs:\n{}",
            acp::render_check_human(&report)
        ));
    }

    let mut server_items: Vec<Item> = Vec::new();
    let mut client_items: Vec<Item> = Vec::new();
    let mut rpc_endpoints: Vec<RpcEndpoint> = Vec::new();
    let mut rpc_bindings: BTreeMap<(String, usize), RpcSiteBinding> = BTreeMap::new();

    for item in &m.items {
        match item {
            Item::Struct(_) | Item::Typestate(_) | Item::Effect(_) => {
                server_items.push(item.clone());
                client_items.push(item.clone());
            }
            Item::ExternFn(_) | Item::Test(_) => {
                server_items.push(item.clone());
            }
            Item::Table(t) => {
                if t.tier == Tier::Client {
                    client_items.push(item.clone());
                } else {
                    server_items.push(item.clone());
                }
            }
            Item::Fn(f) => {
                if f.tier == Tier::Client {
                    // Extract every `@server { ... }` RPC block inside this `@client` function!
                    let param_types: BTreeMap<String, TypeExpr> = f
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect();
                    let mut site_idx = 0usize;
                    extract_rpcs_from_block(
                        &f.body,
                        f,
                        &param_types,
                        &mut site_idx,
                        &mut rpc_endpoints,
                        &mut rpc_bindings,
                        &mut server_items,
                    );
                    client_items.push(Item::Fn(f.clone()));
                } else if f.tier == Tier::Server {
                    server_items.push(Item::Fn(f.clone()));
                } else {
                    // Shared functions go to server, and scalar pure helpers also go to client
                    server_items.push(Item::Fn(f.clone()));
                    if f.uses.is_empty() && f.name != "main" {
                        client_items.push(Item::Fn(f.clone()));
                    }
                }
            }
            Item::TypeAlias(_) | Item::Trait(_) | Item::Impl(_) => {
                server_items.push(item.clone());
                client_items.push(item.clone());
            }
        }
    }

    let server_module = Module {
        name: format!("{}_server", m.name),
        imports: Vec::new(),
        items: server_items,
        public_symbols: std::collections::BTreeSet::new(),
        private_symbols: std::collections::BTreeSet::new(),
        pure_modules: m.pure_modules.clone(),
        visibility_violations: Vec::new(),
    };
    let client_module = Module {
        name: format!("{}_client", m.name),
        imports: Vec::new(),
        items: client_items,
        public_symbols: std::collections::BTreeSet::new(),
        private_symbols: std::collections::BTreeSet::new(),
        pure_modules: m.pure_modules.clone(),
        visibility_violations: Vec::new(),
    };

    let schema_sql = generate_schema_sql(m);
    let wasm_res = emit_wasm_module(&client_module, &rpc_bindings)?;

    let rpc_manifest_json =
        build_rpc_manifest_json(&m.name, &rpc_endpoints, &wasm_res.exported_fns);
    let client_bridge_mjs =
        build_client_bridge_mjs(&m.name, &rpc_endpoints, &wasm_res.exported_fns);

    Ok(SplitBundle {
        module_name: m.name.clone(),
        server_module,
        client_module,
        rpc_endpoints,
        schema_sql,
        client_wasm: wasm_res.bytes,
        client_exports: wasm_res.exported_fns,
        rpc_manifest_json,
        client_bridge_mjs,
    })
}

pub fn write_split_bundle(bundle: &SplitBundle, out_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {}", out_dir.display(), e))?;
    fs::write(
        out_dir.join("server.ax"),
        fmt::format_module(&bundle.server_module),
    )
    .map_err(|e| e.to_string())?;
    fs::write(out_dir.join("client.wasm"), &bundle.client_wasm).map_err(|e| e.to_string())?;
    fs::write(out_dir.join("schema.sql"), &bundle.schema_sql).map_err(|e| e.to_string())?;
    fs::write(out_dir.join("rpc_manifest.json"), &bundle.rpc_manifest_json)
        .map_err(|e| e.to_string())?;
    fs::write(out_dir.join("client_bridge.mjs"), &bundle.client_bridge_mjs)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn extract_rpcs_from_block(
    blk: &Block,
    client_fn: &FnDef,
    param_types: &BTreeMap<String, TypeExpr>,
    site_idx: &mut usize,
    endpoints: &mut Vec<RpcEndpoint>,
    bindings: &mut BTreeMap<(String, usize), RpcSiteBinding>,
    server_items: &mut Vec<Item>,
) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                extract_rpcs_from_expr(
                    value,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
            }
            Stmt::Return { value: Some(v), .. } => {
                extract_rpcs_from_expr(
                    v,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                extract_rpcs_from_expr(
                    cond,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
                extract_rpcs_from_block(
                    then_blk,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
                if let Some(eb) = else_blk {
                    extract_rpcs_from_block(
                        eb,
                        client_fn,
                        param_types,
                        site_idx,
                        endpoints,
                        bindings,
                        server_items,
                    );
                }
            }
            Stmt::While { cond, body, .. } => {
                extract_rpcs_from_expr(
                    cond,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
                extract_rpcs_from_block(
                    body,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                extract_rpcs_from_expr(
                    start,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
                extract_rpcs_from_expr(
                    end,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
                extract_rpcs_from_block(
                    body,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
            }
            _ => {}
        }
    }
    if let Some(ref tail) = blk.tail {
        extract_rpcs_from_expr(
            tail,
            client_fn,
            param_types,
            site_idx,
            endpoints,
            bindings,
            server_items,
        );
    }
}

fn extract_rpcs_from_expr(
    expr: &Expr,
    client_fn: &FnDef,
    param_types: &BTreeMap<String, TypeExpr>,
    site_idx: &mut usize,
    endpoints: &mut Vec<RpcEndpoint>,
    bindings: &mut BTreeMap<(String, usize), RpcSiteBinding>,
    server_items: &mut Vec<Item>,
) {
    match expr {
        Expr::TierRpc {
            tier: Tier::Server,
            body,
            span,
        } => {
            let rpc_id = endpoints.len() as i32;
            let cur_site = *site_idx;
            *site_idx += 1;

            let mut free_vars = BTreeSet::new();
            collect_vars_in_block(body, &mut free_vars);

            let mut captured_params = Vec::new();
            let mut captured_names = Vec::new();
            for p in &client_fn.params {
                if free_vars.contains(&p.name) {
                    captured_params.push(Param {
                        mode: ParamMode::Read,
                        name: p.name.clone(),
                        ty: p.ty.clone(),
                        span: p.span,
                    });
                    captured_names.push(p.name.clone());
                }
            }

            let rpc_name = format!("__rpc_{}_{}", client_fn.name, cur_site);
            let rpc_fn = FnDef {
                tier: Tier::Server,
                reactive: false,
                memo: false,
                fast_math: false,
                is_priv: false,
                origin_module: client_fn.origin_module.clone(),
                name: rpc_name.clone(),
                type_params: Vec::new(),
                type_bounds: Vec::new(),
                params: captured_params.clone(),
                ret_ty: TypeExpr::U64,
                uses: client_fn.uses.clone(),
                fails: client_fn.fails.clone(),
                requires: Vec::new(),
                ensures_bind: None,
                ensures: Vec::new(),
                decreases: None,
                body: body.clone(),
                span: *span,
            };

            let hash = semantic_hash(&fmt::format_item(&Item::Fn(rpc_fn.clone())), &[]);
            let secret_safe = captured_params.iter().all(|p| !p.ty.is_secret());

            endpoints.push(RpcEndpoint {
                id: rpc_id,
                name: rpc_name,
                client_fn: client_fn.name.clone(),
                params: captured_params
                    .iter()
                    .map(|p| (p.name.clone(), p.ty.clone()))
                    .collect(),
                ret_ty: TypeExpr::U64,
                uses: client_fn.uses.clone(),
                hash,
                secret_safe,
            });
            bindings.insert(
                (client_fn.name.clone(), cur_site),
                RpcSiteBinding {
                    rpc_id,
                    captured_vars: captured_names,
                },
            );
            server_items.push(Item::Fn(rpc_fn));
        }
        Expr::Binary { lhs, rhs, .. } => {
            extract_rpcs_from_expr(
                lhs,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
            extract_rpcs_from_expr(
                rhs,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
        }
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => {
            extract_rpcs_from_expr(
                inner,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                extract_rpcs_from_expr(
                    &a.expr,
                    client_fn,
                    param_types,
                    site_idx,
                    endpoints,
                    bindings,
                    server_items,
                );
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            extract_rpcs_from_expr(
                cond,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
            extract_rpcs_from_block(
                then_blk,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
            extract_rpcs_from_block(
                else_blk,
                client_fn,
                param_types,
                site_idx,
                endpoints,
                bindings,
                server_items,
            );
        }
        _ => {}
    }
}

fn collect_vars_in_block(blk: &Block, out: &mut BTreeSet<String>) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => collect_vars_in_expr(value, out),
            Stmt::Return { value: Some(v), .. } => collect_vars_in_expr(v, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_vars_in_expr(cond, out);
                collect_vars_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_vars_in_block(eb, out);
                }
            }
            _ => {}
        }
    }
    if let Some(ref t) = blk.tail {
        collect_vars_in_expr(t, out);
    }
}

fn collect_vars_in_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            out.insert(n.clone());
        }
        Expr::TableIndex { key, .. } => collect_vars_in_expr(key, out),
        Expr::FieldAccess { expr: x, .. }
        | Expr::Unary { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. } => collect_vars_in_expr(x, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_vars_in_expr(lhs, out);
            collect_vars_in_expr(rhs, out);
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                collect_vars_in_expr(&a.expr, out);
            }
        }
        _ => {}
    }
}

fn build_rpc_manifest_json(
    mod_name: &str,
    endpoints: &[RpcEndpoint],
    client_exports: &[String],
) -> String {
    let eps: Vec<String> = endpoints
        .iter()
        .map(|ep| {
            let params: Vec<String> = ep
                .params
                .iter()
                .map(|(n, t)| format!("{{\"name\": {}, \"type\": {}}}", json::esc(n), json::esc(&t.display())))
                .collect();
            format!(
                "{{\"id\": {}, \"endpoint\": {}, \"path\": {}, \"from_client_fn\": {}, \"hash\": {}, \"params\": {}, \"return_type\": {}, \"uses\": {}, \"secret_leak_checked\": {}}}",
                ep.id,
                json::esc(&ep.name),
                json::esc(&format!("/rpc/{}", ep.name)),
                json::esc(&ep.client_fn),
                json::esc(&ep.hash),
                json::raw_array(&params),
                json::esc(&ep.ret_ty.display()),
                json::str_array(&ep.uses),
                ep.secret_safe
            )
        })
        .collect();

    format!(
        "{{\n  \"module\": {},\n  \"client_wasm_exports\": {},\n  \"rpc_endpoints\": {}\n}}",
        json::esc(mod_name),
        json::str_array(client_exports),
        json::raw_array(&eps)
    )
}

fn build_client_bridge_mjs(
    mod_name: &str,
    endpoints: &[RpcEndpoint],
    client_exports: &[String],
) -> String {
    let mut table_entries = Vec::new();
    for ep in endpoints {
        table_entries.push(format!(
            "  {}: {{ name: \"{}\", path: \"/rpc/{}\", arity: {} }},",
            ep.id,
            ep.name,
            ep.name,
            ep.params.len()
        ));
    }

    format!(
        "// Auto-generated by Axiom Full-Stack Multi-Tier Compiler (module `{mod_name}`)\n\
         // Zero Secret<owner, T> values exist in this client bundle (verified at Tier 0).\n\
         import fs from 'node:fs';\n\
         import {{ execFileSync }} from 'node:child_process';\n\n\
         export const RPC_TABLE = {{\n{table}\n}};\n\n\
         export function createHttpRpcTransport(baseUrl) {{\n\
           return (rpcId, a0, a1, a2) => {{\n\
             const ep = RPC_TABLE[rpcId];\n\
             if (!ep) throw new Error(`Unknown Axiom RPC id: ${{rpcId}}`);\n\
             const args = [a0, a1, a2].slice(0, ep.arity).map((v) => Number(v));\n\
             const payload = JSON.stringify({{ args }});\n\
             const raw = execFileSync(process.execPath, [\n\
               '-e',\n\
               `fetch(${{JSON.stringify(baseUrl + ep.path)}}, {{ method: 'POST', headers: {{ 'content-type': 'application/json' }}, body: ${{JSON.stringify(payload)}} }}).then(r => r.text()).then(t => process.stdout.write(t));`\n\
             ], {{ encoding: 'utf8' }});\n\
             const parsed = JSON.parse(raw);\n\
             if (parsed.error) throw new Error(parsed.error);\n\
             return BigInt(parsed.result);\n\
           }};\n\
         }}\n\n\
         export async function loadAxiomClient(wasmPath, {{ baseUrl, rpcHandler }} = {{}}) {{\n\
           const bytes = fs.readFileSync(wasmPath);\n\
           const handler = rpcHandler || createHttpRpcTransport(baseUrl || 'http://127.0.0.1:8787');\n\
           let clock = 1700000001n;\n\
           let wasmMemory = null;\n\
           const {{ instance }} = await WebAssembly.instantiate(bytes, {{\n\
             env: {{\n\
               rpc_call: (id, a0, a1, a2) => handler(id, a0, a1, a2),\n\
               clock_now: () => ++clock,\n\
               console_str: (ptr, len) => console.log(new TextDecoder().decode(new Uint8Array(wasmMemory.buffer, ptr, len))),\n\
             }},\n\
           }});\n\
           wasmMemory = instance.exports.memory;\n\
           return {{\n\
             exports: instance.exports,\n\
             exportedNames: {exports_json},\n\
           }};\n\
         }}\n",
        mod_name = mod_name,
        table = table_entries.join("\n"),
        exports_json = json::str_array(client_exports)
    )
}
