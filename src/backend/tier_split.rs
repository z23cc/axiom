//! Splits one checked program into a server and a client that calls it.

use crate::acp;
use crate::ast::*;
use crate::check::check_module;
use crate::codegen_wasm::emit_wasm_module_with_str_abi;
use crate::durable_sqlite::{generate_schema_sql, Codec};
use crate::fmt;
use crate::json;
use crate::parser::parse_module;
use crate::stdlib::without_linked;
use parts::{part, Part};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

mod parts;

/// The only description of an endpoint. The manifest, the imports of `client.wasm`, the bridge and
/// the server follow it.
#[derive(Debug, Clone)]
pub struct RpcEndpoint {
    pub name: String,
    pub client_fn: String,
    pub params: Vec<Param>,
    /// How each argument is sent.
    pub(crate) arg_codecs: Vec<Codec>,
    pub ret_ty: TypeExpr,
    /// How the result is sent. `None` is a block without a value.
    pub(crate) result_codec: Option<Codec>,
    pub uses: Vec<String>,
    pub hash: String,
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

/// Takes one checked module and makes:
///   1. The server module: what `@server` functions, `main` and the `@server` blocks of the client
///      reach, and the tables
///   2. `client.wasm`: what `@client` functions reach
///   3. `schema.sql` for the durable tables
///   4. `rpc_manifest.json` and `client_bridge.mjs`, which connect them
pub fn split_fullstack(m: &Module) -> Result<SplitBundle, String> {
    let report = acp::analyze_module(m);
    if !report.allows_codegen() {
        return Err(format!(
            "cannot split a module with verification errors:\n{}",
            acp::render_check_human(&report)
        ));
    }

    if !(m.items.iter()).any(|item| matches!(item, Item::Fn(f) if f.tier == Tier::Client)) {
        return Err("the program has no `@client` function".into());
    }
    let Part {
        items: client_items,
        endpoints,
        handlers,
    } = part(m, Tier::Client)?;
    let mut with_handlers = m.clone();
    (with_handlers.items).extend(handlers.into_iter().map(Item::Fn));
    let server_items = part(&with_handlers, Tier::Server)?.items;
    let module = |part: &str, items: Vec<Item>| {
        without_linked(Module {
            name: format!("{}_{part}", m.name),
            imports: Vec::new(),
            items,
            public_symbols: Default::default(),
            private_symbols: Default::default(),
            pure_modules: m.pure_modules.clone(),
            visibility_violations: Vec::new(),
        })
    };
    let server_module = module("server", server_items);
    let client_module = module("client", client_items);

    let report = acp::analyze_module(&server_module);
    if !report.allows_codegen() {
        return Err(format!(
            "the server part does not pass the checks without the client. The server cannot call `@client` functions, and it checks no condition that is only in the client:\n{}",
            acp::render_check_human(&report)
        ));
    }
    let wasm = emit_wasm_module_with_str_abi(&client_module, &rpc_imports(&endpoints))?;

    Ok(SplitBundle {
        module_name: m.name.clone(),
        schema_sql: generate_schema_sql(&server_module),
        rpc_manifest_json: build_rpc_manifest_json(&m.name, &endpoints, &wasm.exported_fns),
        client_bridge_mjs: build_client_bridge_mjs(&m.name, &endpoints, &wasm.exported_fns),
        server_module,
        client_module,
        rpc_endpoints: endpoints,
        client_wasm: wasm.bytes,
        client_exports: wasm.exported_fns,
    })
}

pub fn write_split_bundle(bundle: &SplitBundle, out_dir: &Path) -> Result<(), String> {
    let server = fmt::format_module(&bundle.server_module);
    let written = parse_module(&server).map_err(|e| {
        let at = e.span;
        format!("server.ax:{}:{}: {}", at.line, at.col, e.message)
    })?;
    let checked = check_module(&written);
    if let Some(d) = checked.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!("server.ax:{}:{}: {}", d.line, d.col, d.message));
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {}", out_dir.display(), e))?;
    let files: [(&str, &[u8]); 5] = [
        ("server.ax", server.as_bytes()),
        ("client.wasm", &bundle.client_wasm),
        ("schema.sql", bundle.schema_sql.as_bytes()),
        ("rpc_manifest.json", bundle.rpc_manifest_json.as_bytes()),
        ("client_bridge.mjs", bundle.client_bridge_mjs.as_bytes()),
    ];
    for (name, content) in files {
        let path = out_dir.join(name);
        fs::write(&path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn rpc_imports(endpoints: &[RpcEndpoint]) -> BTreeMap<String, ExternFnDef> {
    let import = |ep: &RpcEndpoint| ExternFnDef {
        name: ep.name.clone(),
        link_name: ep.name.clone(),
        params: (ep.params.iter().zip(&ep.arg_codecs))
            .map(|(p, codec)| Param {
                ty: codec.ty(),
                ..p.clone()
            })
            .collect(),
        ret_ty: ep.result_codec.as_ref().map_or(TypeExpr::Unit, Codec::ty),
        uses: None,
        trusted_stdlib: false,
        is_priv: false,
        origin_module: None,
        c_signature: None,
        span: Span::default(),
    };
    endpoints
        .iter()
        .map(|ep| (ep.name.clone(), import(ep)))
        .collect()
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
                .map(|p| {
                    let (name, ty) = (json::esc(&p.name), json::esc(&p.ty.display()));
                    format!("{{\"name\": {name}, \"type\": {ty}}}")
                })
                .collect();
            // A type with a `Secret` in it cannot be in the client.
            format!(
                "{{\"endpoint\": {}, \"path\": {}, \"from_client_fn\": {}, \"hash\": {}, \"params\": {}, \"return_type\": {}, \"uses\": {}, \"secret_leak_checked\": true}}",
                json::esc(&ep.name),
                json::esc(&format!("/rpc/{}", ep.name)),
                json::esc(&ep.client_fn),
                json::esc(&ep.hash),
                json::raw_array(&params),
                json::esc(&ep.ret_ty.display()),
                json::str_array(&ep.uses),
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
    let mut out = format!(
        "// Made by `axiom split` from the module `{mod_name}`\n{}\nconst ENDPOINTS = {{\n",
        include_str!("tier_split/client_bridge.mjs")
    );
    for ep in endpoints {
        let params: Vec<String> = ep.arg_codecs.iter().map(|c| c.ty().display()).collect();
        let result = ep.result_codec.as_ref().map_or(TypeExpr::Unit, Codec::ty);
        out.push_str(&format!(
            "  {}: {{ path: {}, params: {}, result: {} }},\n",
            json::esc(&ep.name),
            json::esc(&format!("/rpc/{}", ep.name)),
            json::str_array(&params),
            json::esc(&result.display())
        ));
    }
    let exports = json::str_array(client_exports);
    out.push_str(&format!("}};\nconst EXPORTED_NAMES = {exports};\n"));
    out
}
