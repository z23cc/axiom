use crate::doc::{query::Query, Index};
use std::path::Path;

pub(super) fn load(path: Option<&Path>, public_only: bool, verify: bool) -> Result<Index, String> {
    match path {
        None => Index::standard_library(),
        Some(p) => {
            let ws = crate::workspace::load_workspace(p)?;
            let mut index = Index::project(&ws, public_only)?;
            if verify {
                crate::doc::verification::annotate(&ws, &mut index)?;
            }
            Ok(index)
        }
    }
}

pub(super) fn export(path: &Path, public_only: bool, verify: bool) -> Result<(), String> {
    let index = load(
        (path != Path::new("--stdlib")).then_some(path),
        public_only,
        verify,
    )?;
    println!(
        "{}",
        serde_json::to_string(&index).map_err(|e| e.to_string())?
    );
    Ok(())
}

pub(super) fn run(action: &str, text: &str, args: &[String]) -> Result<(), String> {
    let mut query = Query {
        action: action.into(),
        text: text.into(),
        ..Default::default()
    };
    let mut path = None;
    let mut public_only = false;
    let mut json = false;
    let mut verify = false;
    let mut words = args.iter().map(String::as_str);
    while let Some(flag) = words.next() {
        let mut value = || words.next().expect("validated by options::arrange");
        match flag {
            "--path" => path = Some(Path::new(value())),
            "--public-only" => public_only = true,
            "--verify" => verify = true,
            "--json" => json = true,
            "--kind" => query.kind = Some(value().into()),
            "--effect" => query.effect = Some(value().into()),
            "--module" => query.module = Some(value().into()),
            "--input" => query.input = Some(value().into()),
            "--returns" => query.returns = Some(value().into()),
            "--pure" => query.pure = true,
            "--level" => query.level = Some(value().into()),
            "--budget" => query.budget = Some(value().parse().unwrap()),
            "--limit" => query.limit = Some(value().parse().unwrap()),
            _ => unreachable!(),
        }
    }
    let result = load(path, public_only, verify).and_then(|idx| query.execute(&idx));
    match result {
        Ok(value) if json || action == "context" => println!("{value}"),
        Ok(value) if matches!(action, "show" | "search" | "related") => {
            for row in value["results"].as_array().unwrap() {
                println!(
                    "{}\n{}",
                    row["path"].as_str().unwrap_or_default(),
                    row["signature"].as_str().unwrap_or_default()
                );
                if let Some(docs) = row["docs"].as_str() {
                    println!(
                        "{}\n",
                        if action == "show" {
                            docs
                        } else {
                            docs.lines().next().unwrap_or_default()
                        }
                    );
                }
            }
            if value["truncated"] == true {
                println!("More matches available. Increase --limit or narrow the search.");
            }
        }
        Ok(value) => println!("{value:#}"),
        Err(error) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"schema":crate::doc::query::SCHEMA,"error":error})
                );
            }
            return Err(error);
        }
    }
    Ok(())
}
