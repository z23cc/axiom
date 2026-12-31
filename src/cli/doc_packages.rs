use crate::doc::packages;
use serde_json::json;
use std::{path::Path, process};

pub(super) fn dispatch(words: &[String]) -> bool {
    let Some((action, args)) = words.split_first() else {
        return false;
    };
    if !matches!(
        action.as_str(),
        "deps" | "publish" | "history" | "package" | "diff"
    ) {
        return false;
    }
    // Preserve plain directory exports such as "doc history -o site".
    if Path::new(action).exists()
        && !args.iter().any(|a| a == "--registry" || a == "--")
        && (args
            .iter()
            .all(|a| matches!(a.as_str(), "--json" | "--verify" | "--public-only"))
            || args.iter().any(|a| {
                matches!(a.as_str(), "-o" | "--test" | "--deny-missing-docs")
                    || a.starts_with("-o=")
            }))
    {
        return false;
    }
    let json = args
        .iter()
        .take_while(|s| s.as_str() != "--")
        .any(|s| s == "--json");
    let fail = |message: &str, exit: i32| -> ! {
        if json {
            println!(
                "{}",
                json!({"schema": packages::SCHEMA, "action":action, "error":message})
            );
        }
        eprintln!("axiom doc {action}: {message}");
        process::exit(exit)
    };
    let mut registry = None;
    let mut positional = Vec::new();
    let mut args = args.iter().map(String::as_str);
    let mut seen_json = false;
    while let Some(word) = args.next() {
        match word {
            "--" => {
                positional.extend(args);
                break;
            }
            "--json" if !seen_json => seen_json = true,
            "--registry" if registry.is_none() => {
                let Some(dir) = args.next().filter(|s| !s.is_empty() && !s.starts_with('-')) else {
                    fail("--registry requires a local directory", 2);
                };
                registry = Some(Path::new(dir));
            }
            value
                if value.starts_with('-')
                    && !value.starts_with("--")
                    && positional.is_empty()
                    && matches!(action.as_str(), "package" | "diff" | "history") =>
            {
                positional.push(value)
            }
            value if value.starts_with('-') => {
                fail(&format!("unknown or repeated option {value}"), 2)
            }
            value => positional.push(value),
        }
    }
    let mut result = match (action.as_str(), positional.as_slice(), registry) {
        ("deps", [dir], None) => packages::dependencies(Path::new(dir)),
        ("publish", [dir], Some(root)) => packages::publish(Path::new(dir), root),
        ("history", [name], Some(root)) => packages::history(root, name),
        ("package", [name, version], Some(root)) => packages::package(root, name, version),
        ("diff", [name, old, new], Some(root)) => packages::compare(root, name, old, new),
        _ => fail("invalid arguments, see axiom --help", 2),
    }
    .unwrap_or_else(|e| fail(&e, 1));
    result["schema"] = json!(packages::SCHEMA);
    result["action"] = json!(action);
    if json {
        println!("{result}");
    } else {
        println!("{result:#}");
    }
    true
}
