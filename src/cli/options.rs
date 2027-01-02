//! The arguments and options of each command. A command starts only with a line that fits.

use crate::runtime::sim::parse_sim_seed;
use std::ops::RangeInclusive;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// An option without a value.
    Switch,
    Text,
    RepeatedText,
    OneOf(&'static [&'static str]),
    Number,
    /// A number from 1 on.
    Count,
    Percent,
    Port,
    Hex,
}
use Kind::{Count, Hex, Number, OneOf, Percent, Port, RepeatedText, Switch, Text};

type Options = &'static [(&'static str, Kind)];

const CHECKER: (&str, Kind) = ("--checker", OneOf(&["builtin", "carcara", "both"]));
const JSON: Options = &[("--json", Switch)];
const WRITE: Options = &[("--write", Switch), ("--json", Switch)];

/// How many arguments a command takes, and its options.
fn syntax(command: &str) -> Option<(RangeInclusive<usize>, Options)> {
    Some(match command {
        "primer" => (0..=0, &[]),
        "init" => (0..=1, &[("--name", Text)]),
        "run" => (
            1..=1,
            &[
                ("--jit", Switch),
                ("--fn", Text),
                ("--seed", Hex),
                ("--db", Text),
            ],
        ),
        "eval" => (
            1..=2,
            &[
                ("--watch", Switch),
                ("--no-cache", Switch),
                ("--json", Switch),
            ],
        ),
        "build" => (
            1..=1,
            &[
                ("--fast", Switch),
                ("--locked", Switch),
                ("--offline", Switch),
                ("--no-native", Switch),
                ("--trust-native", RepeatedText),
                (
                    "--target",
                    OneOf(&[
                        "native",
                        "arm64-fast",
                        "x86_64-fast",
                        "wasm",
                        "wasi",
                        "aarch64-unknown-none",
                        "x86_64-unknown-none",
                        "riscv64-unknown-none",
                    ]),
                ),
                ("--object", Switch),
                ("--linker-script", Text),
                ("--cert", Switch),
                ("--sign-key", Text),
                ("-o", Text),
                ("--emit", OneOf(&["shared", "static", "component"])),
                ("--export", RepeatedText),
                ("--emit-ssa", Switch),
                ("--emit-llvm", Switch),
                ("--link-object", RepeatedText),
                ("--link-lib", RepeatedText),
                ("--run", Switch),
                ("--debug", Switch),
                ("--str-abi", Switch),
                ("--no-cache", Switch),
            ],
        ),
        "doc" => (
            1..=1,
            &[
                ("-o", Text),
                ("--test", Switch),
                ("--stdlib", Switch),
                ("--public-only", Switch),
                ("--verify", Switch),
                ("--deny-missing-docs", Switch),
                ("--json", Switch),
            ],
        ),
        "test" => (
            1..=1,
            &[
                ("--jit", Switch),
                ("--incremental", Switch),
                ("--filter", Text),
                ("--tag", RepeatedText),
                ("--jobs", Count),
                ("--sandbox", Switch),
                ("--json", Text),
                ("--junit", Text),
                ("--lcov", Text),
            ],
        ),
        "fmt" => (1..=1, &[]),
        "pkg" => (
            1..=2,
            &[
                ("--help", Switch),
                ("-h", Switch),
                ("--json", Switch),
                ("--locked", Switch),
                ("--offline", Switch),
                ("--trust-native", RepeatedText),
            ],
        ),
        "bindgen" => (
            1..=1,
            &[
                ("--module", Text),
                ("--pkg-config", Text),
                ("-o", Text),
                ("--json", Switch),
            ],
        ),
        "split" => (1..=1, &[("-o", Text)]),
        "serve" => (1..=1, &[("--port", Port), ("--db", Text)]),
        "studio" => (0..=0, &[("--port", Port)]),
        "daemon" => (0..=0, &[("--socket", Text), ("--cache-dir", Text)]),
        "bootstrap" => (0..=1, &[("--asm", Switch), ("--obj", Switch)]),
        "inspect-debug" => (1..=1, &[("--pc", Hex), ("--json", Switch)]),
        "check" => (
            1..=1,
            &[
                ("--strength", Switch),
                ("--json", Switch),
                ("--incremental", Switch),
                ("--no-cache", Switch),
                ("--daemon", Text),
            ],
        ),
        "captures" => (1..=1, JSON),
        "prove" => (
            1..=1,
            &[
                ("--fn", Text),
                ("--noninterference", Switch),
                ("--alethe", Text),
                CHECKER,
                ("--json", Switch),
            ],
        ),
        "replay-proof" => (
            1..=1,
            &[
                ("--digest", Text),
                ("--source", Text),
                CHECKER,
                ("--json", Switch),
            ],
        ),
        "verify-bin" => (
            1..=1,
            &[
                ("--trusted-key", Text),
                ("--integrity-only", Switch),
                ("--json", Switch),
            ],
        ),
        "audit" | "trace" | "repo-map" | "superopt" => (1..=1, JSON),
        "explain" => (
            0..=1,
            &[
                ("--json", Switch),
                ("--diagnostic", Switch),
                ("--list", Switch),
            ],
        ),
        "audit-diff" => (
            2..=2,
            &[
                ("--mem", Switch),
                ("--perf", Switch),
                ("--strength", Switch),
                ("--json", Switch),
            ],
        ),
        "diff-verify" | "impact" => (2..=2, JSON),
        "fuzz" => (
            1..=1,
            &[("--fn", Text), ("--iters", Count), ("--json", Switch)],
        ),
        "context-pack" => (
            1..=1,
            &[
                ("--bodies", OneOf(&["focus_only"])),
                ("--focus", Text),
                ("--hops", Number),
                ("--json", Switch),
            ],
        ),
        "slice" => (
            2..=2,
            &[
                ("--bodies", OneOf(&["focus_only"])),
                ("--budget", Number),
                ("--json", Switch),
            ],
        ),
        "holes" => (
            1..=1,
            &[
                ("--live", Switch),
                ("--fn", Text),
                ("--inputs", Text),
                ("--json", Switch),
            ],
        ),
        "patch" => (
            1..=1,
            &[
                ("--fn", Text),
                ("--hole", Text),
                ("--expr", Text),
                ("--body", Text),
                ("--guard", Text),
                ("--ret", Text),
                ("--export-patch", Text),
                ("--new", Text),
                ("--apply-patch", Text),
                ("--verify-equiv", Switch),
                ("--write", Switch),
                ("--json", Switch),
            ],
        ),
        "synth" => (1..=1, WRITE),
        "fix" => (
            1..=1,
            &[
                ("--syntax", Switch),
                ("--write", Switch),
                ("--json", Switch),
            ],
        ),
        "infer-specs" => (
            1..=1,
            &[
                ("--write", Switch),
                ("--strength", Switch),
                ("--json", Switch),
            ],
        ),
        "heal" => (
            1..=1,
            &[("--write", Switch), ("--mem", Switch), ("--json", Switch)],
        ),
        "verify-loop" => (
            1..=1,
            &[("--iters", Count), ("--write", Switch), ("--json", Switch)],
        ),
        "ship" => (
            1..=1,
            &[
                ("-o", Text),
                ("--iters", Count),
                ("--fast", Switch),
                ("--write", Switch),
                ("--json", Switch),
            ],
        ),
        "migrate" => (
            1..=1,
            &[
                ("--from", OneOf(&["auto", "python", "go", "rust"])),
                ("--json", Switch),
            ],
        ),
        // Editors add this option to the command of every language server.
        "lsp" => (0..=0, &[("--stdio", Switch)]),
        "sessions" => (
            0..=0,
            &[
                ("--socket", Text),
                ("--state-dir", Text),
                ("--allow-tests", Switch),
                ("--require-tests", Switch),
                ("--sandbox", Switch),
                ("--forbid-proof-regression", Switch),
                ("--forbid-spec-weakening", Switch),
                ("--forbid-capability-escalation", Switch),
                ("--forbid-test-deletion", Switch),
            ],
        ),
        "mcp" => (
            0..=0,
            &[
                ("--allow-tests", Switch),
                ("--profile", OneOf(&["core", "full"])),
            ],
        ),
        "bench" => (
            0..=1,
            &[
                ("--micro", Switch),
                ("--filter", Text),
                ("--warmup", Number),
                ("--samples", Count),
                ("--iterations", Count),
                ("--json", Switch),
            ],
        ),
        "compare" => (
            0..=0,
            &[("--arena", Switch), ("--quick", Switch), ("--json", Switch)],
        ),
        "profile" => (
            1..=1,
            &[("--mem", Switch), ("--no-live", Switch), ("--json", Switch)],
        ),
        "sim" => (
            1..=1,
            &[
                ("--seeds", Count),
                ("--seed", Text),
                ("--jit", Switch),
                ("--json", Switch),
            ],
        ),
        "cluster-sim" => (
            1..=1,
            &[
                ("--nodes", Count),
                ("--seeds", Count),
                ("--drop-pct", Percent),
                ("--dup-pct", Percent),
                ("--seed", Text),
                ("--json", Switch),
            ],
        ),
        "diff-fuzz" => (
            0..=0,
            &[
                ("--suite", Text),
                ("--seeds", Count),
                ("--seed", Hex),
                ("--json", Switch),
            ],
        ),
        _ => return None,
    })
}

fn within<T: FromStr + PartialOrd>(text: &str, range: RangeInclusive<T>) -> bool {
    text.parse().is_ok_and(|number| range.contains(&number))
}

fn check(kind: Kind, value: &str) -> Result<(), String> {
    let (fits, wanted) = match kind {
        OneOf(names) if names.contains(&value) => return Ok(()),
        OneOf(names) => return Err(format!("one of {}", names.join(", "))),
        Switch => (false, "no value"),
        Text | RepeatedText => (!value.is_empty(), "a value"),
        Number => (within(value, 0..=usize::MAX), "a whole number"),
        Count => (within(value, 1..=usize::MAX), "a whole number from 1 on"),
        Percent => (within(value, 0..=100u64), "a whole number from 0 to 100"),
        Port => (within(value, 0..=u16::MAX), "a port from 0 to 65535"),
        Hex => (parse_sim_seed(value).is_ok(), "a hexadecimal number"),
    };
    fits.then_some(()).ok_or(wanted.into())
}

/// The words after `command` with the arguments first, and then the options with their values.
/// `None` is a command that does not exist.
pub(super) fn arrange(command: &str, words: &[String]) -> Result<Option<Vec<String>>, String> {
    const QUERY: Options = &[
        ("--json", Switch),
        ("--path", Text),
        ("--public-only", Switch),
        ("--verify", Switch),
        ("--kind", Text),
        ("--returns", Text),
        ("--input", Text),
        ("--effect", Text),
        ("--pure", Switch),
        ("--module", Text),
        ("--limit", Count),
        ("--budget", Count),
        ("--level", OneOf(&["summary", "usage", "detail", "deep"])),
    ];
    let query = command == "doc"
        && words.first().is_some_and(|s| {
            matches!(
                s.as_str(),
                "search" | "show" | "contracts" | "examples" | "related" | "context"
            )
        });
    const QUALITY: Options = &[
        ("--json", Switch),
        ("--stdlib", Switch),
        ("--baseline", Text),
    ];
    let quality = command == "doc"
        && matches!(
            words.first().map(String::as_str),
            Some("coverage" | "check" | "drift")
        );
    // Existing paths named like verbs still accept all original export forms.
    let export = (query || quality)
        && std::path::Path::new(&words[0]).exists()
        && (words[1..]
            .iter()
            .all(|w| matches!(w.as_str(), "--json" | "--public-only" | "--verify"))
            || words[1..].iter().any(|w| {
                matches!(w.as_str(), "-o" | "--test" | "--deny-missing-docs")
                    || w.starts_with("-o=")
            }));
    let query = query && !export;
    let quality = quality && !export;
    let spec = if quality {
        Some((2..=2, QUALITY))
    } else if query {
        Some((1..=2, QUERY))
    } else {
        syntax(command)
    };
    let Some((count, known)) = spec else {
        return Ok(None);
    };
    let kind_of = |name: &str| {
        known
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, kind)| *kind)
    };
    let mut arguments = Vec::new();
    let mut options: Vec<String> = Vec::new();
    let mut seen = Vec::new();
    let (words, clang_args) = match command {
        "bindgen" => words.split_at(words.iter().position(|w| w == "--").unwrap_or(words.len())),
        _ => (words, &[][..]),
    };
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if !word.starts_with('-') {
            arguments.push(word.clone());
            continue;
        }
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (word.as_str(), None),
        };
        let kind = kind_of(name).ok_or_else(|| {
            let names: Vec<&str> = known.iter().map(|(name, _)| *name).collect();
            let known = match names.is_empty() {
                true => "none".into(),
                false => names.join(", "),
            };
            format!("unknown option '{name}'. Valid options: {known}")
        })?;
        if kind != RepeatedText && seen.contains(&name) {
            return Err(format!("{name} may only be given once"));
        }
        seen.push(name);
        if name == "--stdlib" && inline.is_none() {
            arguments.push(name.to_owned());
            continue;
        }
        options.push(name.to_owned());
        if kind == Switch && inline.is_none() {
            continue;
        }
        let value = match inline {
            Some(value) if kind_of(value).is_some() => return Err(format!("{name} needs a value")),
            Some(value) => value,
            None => words
                .next()
                .filter(|next| kind_of(next).is_none())
                .map_or("", String::as_str),
        };
        check(kind, value).map_err(|wanted| match value {
            "" => format!("{name} needs {wanted}"),
            _ => format!("{name} needs {wanted}, not '{value}'"),
        })?;
        options.push(value.to_owned());
    }
    if command == "pkg" && (seen.contains(&"--help") || seen.contains(&"-h")) {
        if !arguments.is_empty() || seen.iter().filter(|&&s| s != "--json").count() != 1 {
            return Err("use axiom pkg --help [--json]".into());
        }
        return Ok(Some(options));
    }
    if !count.contains(&arguments.len()) {
        let (least, most) = (count.start(), count.end());
        let wanted = match least == most {
            true => format!("{least}"),
            false => format!("{least} to {most}"),
        };
        return Err(format!(
            "needs {wanted} argument(s), but got {}",
            arguments.len()
        ));
    }
    if command == "explain"
        && (seen.contains(&"--list") != arguments.is_empty()
            || (seen.contains(&"--list") && seen.contains(&"--diagnostic")))
    {
        return Err("expected a file, diagnostic ID or --list".into());
    }
    if quality && (arguments[0] == "drift") != seen.contains(&"--baseline") {
        return Err(
            "doc drift requires --baseline INDEX.json. Omit it for coverage and check".into(),
        );
    }
    if command == "doc"
        && !query
        && seen.contains(&"--verify")
        && (!seen.contains(&"--json") || seen.contains(&"--stdlib"))
    {
        return Err("--verify requires a project path and --json".into());
    }
    if query {
        let action = arguments[0].as_str();
        if action != "search" && arguments.len() != 2 {
            return Err(format!("doc {action} needs a symbol"));
        }
        for name in &seen {
            let valid = match *name {
                "--budget" | "--level" => action == "context",
                "--json" | "--path" | "--public-only" => true,
                "--verify" => seen.contains(&"--path"),
                _ => action == "search",
            };
            if !valid {
                return Err(format!("{name} is not valid for doc {action}"));
            }
        }
        if action == "search" && arguments.len() == 1 {
            arguments.push(String::new());
        }
    } else if command == "doc"
        && seen.contains(&"--json")
        && seen
            .iter()
            .any(|name| matches!(*name, "-o" | "--test" | "--deny-missing-docs"))
    {
        return Err(
            "doc --json exports the index only; omit -o, --test and --deny-missing-docs".into(),
        );
    }
    if command == "bootstrap" && seen.contains(&"--asm") && seen.contains(&"--obj") {
        return Err("choose only one of --asm or --obj".into());
    }
    if command == "bench"
        && (!arguments.is_empty() || !options.is_empty())
        && (arguments.is_empty() || !seen.contains(&"--micro"))
    {
        return Err("project benchmarks need a path and --micro".into());
    }
    if command == "test" && seen.contains(&"--jit") && seen.contains(&"--lcov") {
        return Err("--lcov requires the interpreter, omit --jit".into());
    }
    if command == "build" {
        if options
            .windows(2)
            .any(|p| p[0] == "--target" && p[1].ends_with("-unknown-none"))
        {
            for option in &seen {
                if !matches!(
                    *option,
                    "--target"
                        | "-o"
                        | "--linker-script"
                        | "--object"
                        | "--emit-llvm"
                        | "--no-cache"
                        | "--locked"
                        | "--offline"
                        | "--no-native"
                ) {
                    return Err(format!("{option} is unsupported for freestanding builds"));
                }
            }
            if ["--linker-script", "--object", "--emit-llvm"]
                .iter()
                .filter(|o| seen.contains(o))
                .count()
                > 1
            {
                return Err("choose only one of --linker-script, --object or --emit-llvm".into());
            }
        } else if seen.contains(&"--object") || seen.contains(&"--linker-script") {
            return Err("--object and --linker-script require a freestanding target".into());
        }
        if seen.contains(&"--emit") {
            for required in ["--export", "-o"] {
                if !seen.contains(&required) {
                    return Err(format!("--emit requires {required}"));
                }
            }
            for option in seen {
                if !matches!(
                    option,
                    "--emit" | "--export" | "-o" | "--no-cache" | "--link-object" | "--link-lib"
                ) {
                    return Err(format!("--emit cannot be combined with {option}"));
                }
            }
        } else if seen.contains(&"--export") {
            return Err("--export requires --emit shared, static or component".into());
        }
    }
    arguments.append(&mut options);
    arguments.extend_from_slice(clang_args);
    Ok(Some(arguments))
}
