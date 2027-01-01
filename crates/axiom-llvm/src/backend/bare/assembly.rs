use crate::ast::{Param, ParamMode, TypeExpr};
use std::collections::BTreeSet;

pub(super) fn validate_extern(name: &str, params: &[Param], ret: &TypeExpr) -> Result<(), String> {
    let output = name == "bare_asm_out";
    if !(2..=8).contains(&params.len())
        || params.iter().enumerate().any(|(i, p)| {
            p.mode != ParamMode::Read || p.ty != if i < 2 { TypeExpr::Str } else { TypeExpr::U64 }
        })
        || *ret
            != if output {
                TypeExpr::U64
            } else {
                TypeExpr::Unit
            }
    {
        let result = if output { "u64" } else { "unit" };
        return Err(format!(
            "{name} expects (str, str, up to six u64 inputs) -> {result}"
        ));
    }
    Ok(())
}

// Only full-width general purpose registers. Keep stack, frame, link and
// platform registers out of both fixed operands and clobbers.
fn registers(target: &str) -> Result<&'static [&'static str], String> {
    match target {
        "x86_64-unknown-none" => Ok(&[
            "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
            "r14", "r15",
        ]),
        "aarch64-unknown-none" => Ok(&[
            "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13",
            "x14", "x15", "x16", "x17", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26",
            "x27", "x28",
        ]),
        "riscv64-unknown-none" => Ok(&[
            "x5", "x6", "x7", "x9", "x10", "x11", "x12", "x13", "x14", "x15", "x16", "x17", "x18",
            "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28", "x29", "x30",
            "x31",
        ]),
        _ => Err(format!("unsupported assembly target {target}")),
    }
}

fn riscv_register(name: &str) -> String {
    let aliases = [
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ];
    match aliases.iter().position(|&alias| name == alias) {
        Some(i) => format!("x{i}"),
        None => name.into(),
    }
}

fn template(code: &str, operands: usize) -> Result<(), String> {
    if code.trim().is_empty() || code.contains('\0') {
        return Err("assembly requires a nonempty string without NUL".into());
    }
    let mut bytes = code.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'$' {
            continue;
        }
        match bytes.next() {
            Some(b'$') => {}
            Some(n @ b'0'..=b'9')
                if usize::from(n - b'0') < operands
                    && !bytes.peek().is_some_and(u8::is_ascii_digit) => {}
            _ => {
                return Err(format!(
                    "invalid assembly template operand (expected $$ or $N with N < {operands})"
                ));
            }
        }
    }
    Ok(())
}

pub(in crate::backend) fn constraints(
    target: &str,
    code: &str,
    spec: &str,
    output: bool,
    inputs: usize,
) -> Result<String, String> {
    let operands = inputs + usize::from(output);
    template(code, operands)?;
    let mut used = BTreeSet::new();
    let mut tied = false;
    let mut result = Vec::new();
    let available = registers(target)?;
    let mut required = 0;
    let spec = spec.trim();
    for (i, part) in spec.split(',').filter(|_| !spec.is_empty()).enumerate() {
        let part = part.trim();
        let (prefix, body) = if output && i == 0 {
            let body = part
                .strip_prefix('=')
                .ok_or("expected an output constraint (=r or ={reg})")?;
            if let Some(reg) = body.strip_prefix('&') {
                ("=&", reg)
            } else {
                ("=", body)
            }
        } else if i < operands {
            if part == "0" {
                if !output || tied {
                    return Err("invalid or duplicate tie to output 0".into());
                }
                tied = true;
                result.push("0".into());
                continue;
            }
            ("", part)
        } else {
            (
                "~",
                part.strip_prefix('~')
                    .ok_or("expected a clobber after assembly operands")?,
            )
        };
        if body == "r" && prefix != "~" {
            required += 1;
            result.push(format!("{prefix}r"));
            continue;
        }
        let name = body
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .ok_or_else(|| format!("invalid assembly constraint '{part}'"))?;
        let name = if prefix == "~" && matches!(name, "memory" | "cc") {
            name.into()
        } else {
            let reg = if target == "riscv64-unknown-none" {
                riscv_register(name)
            } else {
                name.to_owned()
            };
            if !available.contains(&reg.as_str()) {
                return Err(format!("invalid register '{name}' for {target}"));
            }
            required += 1;
            reg
        };
        if !used.insert(name.clone()) {
            return Err(format!(
                "duplicate register or clobber '{name}' (use 0 for a tie)"
            ));
        }
        result.push(format!("{prefix}{{{name}}}"));
    }
    if result.len() < operands {
        return Err(format!("expected {operands} assembly operand constraints"));
    }
    // Do not leave the allocator fewer registers than the requested r operands.
    if required > available.len() {
        return Err("too many assembly registers".into());
    }
    for name in ["memory", "cc"] {
        if !used.contains(name) {
            result.push(format!("~{{{name}}}"));
        }
    }
    Ok(result.join(","))
}
