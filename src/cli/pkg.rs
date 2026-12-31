//! Package CLI. Inspection shares the resolver and native discovery with builds.
use super::{argument, native};
use crate::frontend::resolve::{self, Mode};
use crate::migrate::render_pkg_audit_json;
use serde_json::json;
use std::{path::Path, process};

pub(super) fn help(machine: bool) {
    if machine {
        println!(
            "{}",
            json!({
               "schema_version":1,"ok":true,"commands":["inspect","resolve","check","audit","native"],
               "usage":"axiom pkg COMMAND [dir] [--json] [--locked] [--offline]",
               "default_dir":".","default_command":"check",
               "read_only":["inspect"],"always_offline":["inspect"],
               "may_write_lock":["resolve","check","audit","native"],
               "may_fetch":["resolve","check","audit","native"],
               "may_compile":["native"],"native_only":["--trust-native NAME"],
               "exit_codes":{"0":"success","1":"operation failed","2":"invalid arguments or audit violations"}
            })
        );
    } else {
        println!(
            "axiom pkg COMMAND [dir] [--json] [--locked] [--offline]
  inspect  Show dependencies, lock status and native trust requirements offline, without writes
  resolve  Resolve dependencies and write axiom.lock
  check    Audit capabilities (alias: audit, also axiom pkg DIR)
  native   Compile adapters, repeat --trust-native NAME for approved external packages
Directory defaults to . for each command. Use --locked --offline for local replay."
        );
    }
}

pub(super) fn fail(machine: bool, code: &str, message: &str) -> ! {
    let hint = match code {
        "INVALID_ARGUMENT" => "Read axiom pkg --help --json for accepted commands and flags.",
        "LOCK_MISSING" => "Resolve the workspace with axiom pkg resolve before locked replay.",
        "LOCK_STALE" => {
            "Review manifest changes before refreshing axiom.lock with axiom pkg resolve."
        }
        "LOCK_INVALID" => "Check the lock format and restore a known good axiom.lock.",
        "CHECKSUM_MISMATCH" => {
            "Compare dependency contents with the committed lock before making changes."
        }
        "OFFLINE_MISS" => {
            "With network access, populate the cache using axiom pkg resolve --locked."
        }
        "DEPENDENCY_CONFLICT" => {
            "Compare version constraints and sources across workspace manifests."
        }
        "MANIFEST_MISSING" | "MISSING_DEPENDENCY" => {
            "Check the project directory and dependency paths in axiom.toml."
        }
        "NATIVE_TRUST_REQUIRED" => {
            "Inspect the recipe and obtain approval before granting --trust-native NAME."
        }
        "NATIVE_RECIPE_INVALID" => "Check native.json and the adapter source paths.",
        "NATIVE_BUILD_FAILED" => "Check compiler output and required native libraries.",
        "AUDIT_FAILED" => "Check package sources and capability declarations.",
        _ => "Check axiom.toml, package sources and the selected workspace.",
    };
    if machine {
        println!(
            "{}",
            json!({"schema_version":1,"ok":false,"error":{"code":code,"message":message,"hint":hint}})
        );
    } else {
        eprintln!("axiom pkg: {message}");
    }
    process::exit(if code == "INVALID_ARGUMENT" { 2 } else { 1 })
}

fn report(r: &resolve::Resolution, machine: bool, inspect: bool) {
    let recipes =
        native::discover(r).unwrap_or_else(|e| fail(machine, "NATIVE_RECIPE_INVALID", &e));
    let lock = r.workspace_root.join("axiom.lock");
    let status = if r.lock_present { "current" } else { "missing" };
    let trust = |a: &native::Discovery| if a.bundled { "bundled" } else { "required" };
    if machine {
        let edges: Vec<_> = r
            .edges()
            .map(|(from, name, to)| json!({"from":from,"name":name,"to":to}))
            .collect();
        let native: Vec<_> = recipes
            .iter()
            .map(|a| json!({"name":a.package.name,"recipe":a.path,"trust":trust(a)}))
            .collect();
        println!(
            "{}",
            json!({"schema_version":1,"ok":true,"workspace_root":r.workspace_root,
        "lock":{"path":lock,"status":status},"members":r.members,"packages":r.packages,"edges":edges,"native":native})
        );
    } else {
        println!(
            "Resolved {} dependencies for {} members",
            r.packages.len(),
            r.members.len()
        );
        for pkg in &r.packages {
            println!("{} {} ({})", pkg.name, pkg.version, pkg.source);
        }
        if inspect {
            println!("{}: {status}", lock.display());
            for (from, name, to) in r.edges() {
                println!("{} -> {name} ({})", from.display(), to.display());
            }
            for recipe in &recipes {
                println!(
                    "{}: native trust {} ({})",
                    recipe.package.name,
                    trust(recipe),
                    recipe.path.display()
                );
            }
        }
    }
}

pub(super) fn dispatch(path: &Path, args: &[String], json_flag: bool) {
    let subcommand = args[2].as_str();
    let target_dir = match (subcommand, argument(args, 3)) {
        ("check" | "audit" | "resolve" | "native" | "inspect", dir) => {
            Path::new(dir.unwrap_or("."))
        }
        (_, None) => path,
        (first, Some(_)) => fail(
            json_flag,
            "INVALID_ARGUMENT",
            &format!("two arguments need 'check' first, not '{first}'"),
        ),
    };
    if subcommand != "native" && args.iter().any(|a| a == "--trust-native") {
        fail(
            json_flag,
            "INVALID_ARGUMENT",
            "--trust-native only applies to pkg native",
        );
    }
    let mode = match subcommand {
        "inspect" => Mode::Inspect,
        "resolve" => Mode::Resolve,
        "native" => Mode::Automatic,
        _ => Mode::Audit,
    };
    let resolution = resolve::for_pkg(target_dir, args, mode)
        .unwrap_or_else(|e| fail(json_flag, e.code, &e.message));
    if mode != Mode::Audit {
        let graph = resolution.expect("only audits can defer missing dependencies");
        if mode != Mode::Automatic {
            return report(&graph, json_flag, mode == Mode::Inspect);
        }
        let plan =
            native::Plan::load(graph, args).unwrap_or_else(|e| fail(json_flag, e.code, &e.message));
        plan.compile(false, &mut Vec::new())
            .unwrap_or_else(|e| fail(json_flag, "NATIVE_BUILD_FAILED", &e));
        let names = plan.names();
        if json_flag {
            println!("{}", json!({"schema_version":1,"ok":true,"native":names}));
        } else {
            println!(
                "Compiled {} native adapters: {}",
                names.len(),
                names.join(", ")
            );
        }
        return;
    }
    let fallback = [target_dir.to_path_buf()];
    let members = resolution
        .as_ref()
        .map_or(&fallback[..], |r| r.members.as_slice());
    let mut failed = false;
    let mut json = Vec::new();
    for member in members {
        let rep = crate::ai::package::verify_resolved(member, resolution.as_ref())
            .unwrap_or_else(|e| fail(json_flag, "AUDIT_FAILED", &e));
        failed |= !rep.passed;
        if json_flag {
            json.push(render_pkg_audit_json(&rep));
        } else {
            println!(
                "=== Axiom Capability-Sandboxed Package Audit: `{}` ({}) ===",
                rep.package_name, rep.package_csg_hash
            );
            println!(
                "  Files: {} | Deps: {} | Status: {}",
                rep.files_checked,
                rep.deps_checked,
                if rep.passed {
                    "✓ SANDBOX PASSED"
                } else {
                    "✗ SANDBOX VIOLATED"
                }
            );
            if rep.allowed_capabilities.is_none() {
                println!(
                                "  Note: axiom.toml has no `allow` list, so every capability not in `deny` is allowed."
                            );
            }
            for v in &rep.violations {
                println!(
                    "  ✗ [{}] {}::{}: {}",
                    v.code, v.package, v.symbol, v.message
                );
            }
        }
    }
    if json_flag {
        if json.len() == 1 {
            println!("{}", json[0]);
        } else {
            println!("[{}]", json.join(","));
        }
    }
    if failed {
        process::exit(2);
    }
}
