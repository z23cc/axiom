//! What `axiom` keeps between two runs lies in a folder that only its user can open.
#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

#[path = "support/process.rs"]
mod process;

use std::fs::{self, Permissions};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = "module m
fn sq(x: u64) -> u64 requires { x < 100 } ensures |r| { r == x * x } { x * x }
fn main() -> u64 { sq(7) }";
const COMMANDS: [&str; 3] = ["build main.ax -o app", "run main.ax --jit", "check main.ax"];

/// A folder for temporary files with a program in it, and the place of the private folder.
fn folder(name: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("ax-own-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.ax"), PROGRAM).unwrap();
    let user = fs::metadata(&root).unwrap().uid();
    let own = root.join(format!("axiom-{user}"));
    (root, own)
}

/// The exit code of `axiom` and all that it says.
fn axiom(root: &Path, line: &str) -> (Option<i32>, String) {
    axiom_with(root, root, line)
}

/// `axiom` in the folder `root` with its temporary files in `shared`.
fn axiom_with(shared: &Path, root: &Path, line: &str) -> (Option<i32>, String) {
    // `process::run` sets TMPDIR to `root`.
    let mut command = Command::new("env");
    command.arg(format!("TMPDIR={}", shared.display()));
    command.arg(env!("CARGO_BIN_EXE_axiom"));
    command.args(line.split(' '));
    command.env("XDG_STATE_HOME", root.join("state"));
    let (status, out, err) = process::run(command, root);
    (status.code(), out + &err)
}

fn names(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).into_iter().flatten();
    let mut names: Vec<_> = files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The names of the runtime archive, the machine code and the proofs that `COMMANDS` keep.
fn kept(root: &Path, own: &Path) -> Vec<String> {
    let mut names = [names(root), names(own)].concat();
    names.retain(|name| name.ends_with(".a") || name.ends_with(".bin"));
    assert_eq!(names.len(), 3, "{names:?}");
    names
}

#[test]
fn only_the_private_folder_is_added_to_the_temporary_folder() {
    let (root, own) = folder("layout");
    let codes = COMMANDS.map(|line| axiom(&root, line).0);
    kept(&root, &own);
    let mode = fs::metadata(&own).map(|own| own.mode() & 0o777).ok();
    let found = names(&root);
    fs::remove_dir_all(&root).unwrap();
    let private = own.file_name().unwrap().to_str().unwrap();
    // The commands run in this folder, too, so it also has what they make for the project.
    let expected = [
        ".axiom", "app", private, "main.ax", "state", "stderr", "stdout",
    ];
    assert_eq!((codes, mode), ([Some(0); 3], Some(0o700)));
    assert_eq!(found, expected);
}

#[test]
fn a_planted_file_is_not_used_and_a_planted_link_is_not_followed() {
    let (first, own) = folder("names");
    for line in COMMANDS {
        axiom(&first, line);
    }
    let mut names = kept(&first, &own);
    fs::remove_dir_all(first).unwrap();

    let (root, _) = folder("planted");
    let victims = root.join("victims");
    fs::create_dir(&victims).unwrap();
    for name in &names {
        fs::write(victims.join(name), "mine").unwrap();
        symlink(victims.join(name), root.join(name)).unwrap();
    }
    let codes = COMMANDS.map(|line| axiom(&root, line).0);
    names.retain(|name| fs::read(victims.join(name)).unwrap() != b"mine");
    fs::remove_dir_all(root).unwrap();
    assert_eq!((codes, names), ([Some(0); 3], vec![]));
}

#[test]
fn a_tournament_does_not_touch_names_that_others_can_guess() {
    let source = "module m\nfn f(x: u64) -> u64 { x }\nfn main() -> u64 { f(7) }";
    // The tournament runs in this process, so its number is known. A build replaces what is at
    // the name of its output and follows no link there, so each file itself has to stay.
    let taken = |n| {
        let name = format!("axiom_tourn_{}_{n}", std::process::id());
        let file = std::env::temp_dir().join(name);
        fs::write(&file, "mine").unwrap();
        file
    };
    let taken: Vec<PathBuf> = (1..=8).map(taken).collect();
    let report = axiom::oracle::run_patch_tournament(source, "f", &["{ x }".to_owned()]);
    let is_kept = |file: &&PathBuf| fs::read(file).is_ok_and(|text| text == b"mine");
    let kept = taken.iter().filter(is_kept).count();
    for file in &taken {
        let _ = fs::remove_file(file);
    }
    let report = report.unwrap();
    assert!(report.candidates[0].insn_count.is_some(), "{report:?}");
    assert_eq!(kept, taken.len());
}

#[test]
fn a_temporary_folder_where_others_can_replace_files_is_refused() {
    let mut wrong = Vec::new();
    for (kind, mode, refused) in [
        ("open", 0o777, true),
        ("sticky", 0o1777, false),
        ("link", 0o700, false),
    ] {
        let (root, own) = folder("shared");
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, Permissions::from_mode(mode)).unwrap();
        let shared = match kind {
            "link" => {
                symlink(&target, root.join("link")).unwrap();
                root.join("link")
            }
            _ => target.clone(),
        };
        let refusal = format!("no temporary files in '{}': ", shared.display());
        for line in [COMMANDS[0], COMMANDS[1], "daemon"] {
            if line == "daemon" && !refused {
                continue; // It would go on until someone stops it.
            }
            let fails = refused && line != COMMANDS[1];
            let (code, said) = axiom_with(&shared, &root, line);
            let named = said.contains(&refusal) && said.contains("set TMPDIR");
            if (code, named) != (Some(i32::from(fails)), fails) {
                wrong.push(format!("{kind}, {line}: exit {code:?}\n{said}"));
            }
        }
        let private = own.file_name().unwrap().to_str().unwrap();
        let expected = if refused { vec![] } else { vec![private] };
        if names(&target) != expected {
            wrong.push(format!("{kind}: {:?}", names(&target)));
        }
        fs::remove_dir_all(root).unwrap();
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_private_folder_that_others_can_change_is_refused_and_left_alone() {
    let mut wrong = Vec::new();
    for kind in ["link", "file", "open folder"] {
        let (root, own) = folder("bad");
        let behind = root.join("behind");
        fs::create_dir(&behind).unwrap();
        fs::set_permissions(&behind, Permissions::from_mode(0o700)).unwrap();
        match kind {
            "link" => symlink(&behind, &own).unwrap(),
            "file" => fs::write(&own, "text").unwrap(),
            _ => {
                fs::create_dir(&own).unwrap();
                fs::set_permissions(&own, Permissions::from_mode(0o755)).unwrap();
            }
        }
        let state = || {
            let file = fs::symlink_metadata(&own).unwrap();
            let text = fs::read_to_string(&own).ok();
            (file.ino(), file.mode(), text, names(&own))
        };
        let before = state();
        let refusal = format!("{} is not a private folder of this user", own.display());
        for (line, code) in [
            ("daemon", 1),
            (COMMANDS[0], 1),
            (COMMANDS[1], 0),
            (COMMANDS[2], 0),
        ] {
            let (found, said) = axiom(&root, line);
            if found != Some(code) || said.contains(&refusal) != (code == 1) {
                wrong.push(format!("{kind}, {line}: exit {found:?}\n{said}"));
            }
        }
        if state() != before {
            wrong.push(format!("{kind}: {before:?} is now {:?}", state()));
        }
        fs::remove_dir_all(root).unwrap();
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
