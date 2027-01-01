use std::path::Path;
use std::process::{Command, Output};

fn run(command: &mut Command) -> Result<Output, String> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let result = command
        .output()
        .map_err(|e| format!("cannot run {tool}: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "{tool} failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(result)
}

fn linker() -> Result<Command, String> {
    if Command::new("ld.lld")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Ok(Command::new("ld.lld"));
    }
    // rust-lld lives alongside the host target's lib directory.
    let result = run(Command::new("rustc").args(["--print", "target-libdir"]))?;
    let libdir = String::from_utf8(result.stdout).map_err(|e| e.to_string())?;
    let host = Path::new(libdir.trim())
        .parent()
        .ok_or("invalid rustc target-libdir")?;
    let mut lld = Command::new(
        host.join("bin")
            .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX)),
    );
    lld.args(["-flavor", "gnu"]);
    Ok(lld)
}

pub(super) fn build(
    ir: &str,
    target: &str,
    output: &Path,
    script: Option<&Path>,
    object: bool,
) -> Result<(), String> {
    // LLVM IR also needs noredzone on each definition, even with -mno-red-zone.
    let flags: &[&str] = match target {
        "aarch64-unknown-none" | "x86_64-unknown-none" => &["-mgeneral-regs-only", "-mno-red-zone"],
        "riscv64-unknown-none" => &["-march=rv64imac", "-mabi=lp64", "-mcmodel=medany"],
        _ => return Err(format!("unsupported bare target: {target}")),
    };
    let tmp =
        tempfile::tempdir().map_err(|e| format!("cannot create bare build directory: {e}"))?;
    let source = tmp.path().join("module.ll");
    std::fs::write(&source, ir).map_err(|e| format!("cannot write bare IR: {e}"))?;
    let intermediate = tmp.path().join("module.o");
    // Neither driver should interpret a path beginning with @ as a response file.
    let output = std::path::absolute(output).map_err(|e| e.to_string())?;
    let obj = if object { &output } else { &intermediate };
    run(Command::new("clang")
        .args([
            "-target",
            target,
            "-x",
            "ir",
            "-c",
            "-O2",
            "-ffreestanding",
            "-fno-pic",
        ])
        .args(flags)
        .arg(source)
        .arg("-o")
        .arg(obj))?;
    if object {
        return Ok(());
    }
    let mut ld = linker()?;
    ld.args(["-static", "--entry=_start", "--fatal-warnings"]);
    if let Some(path) = script {
        ld.arg("-T")
            .arg(std::path::absolute(path).map_err(|e| e.to_string())?);
    }
    run(ld.arg(obj).arg("-o").arg(output))?;
    Ok(())
}
