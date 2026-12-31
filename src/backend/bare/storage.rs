use crate::ast::*;

pub(super) fn emit(f: &ExternFnDef, target: &str) -> Result<String, String> {
    if !matches!(
        target,
        "aarch64-unknown-none" | "x86_64-unknown-none" | "riscv64-unknown-none"
    ) {
        return Err(format!("unsupported bare storage target {target}"));
    }
    let link = f.link_name.as_str();
    if !f.params.is_empty()
        || f.ret_ty != TypeExpr::U64
        || !matches!(f.uses.as_deref(), Some([effect]) if effect == "Ffi")
    {
        return Err(format!("{link} requires () -> u64 uses {{ Ffi }}"));
    }

    let definition = if let Some(spec) = link.strip_prefix("bare_bss_") {
        let (spec, width) = match spec.strip_prefix("bytes_") {
            Some(bytes) => (bytes, 1),
            None => (spec, 8),
        };
        let (head, align) = split(spec, "alignment")?;
        let (name, count) = split(head, "count")?;
        check_name(name)?;
        let count = decimal(count)?;
        let align = decimal(align)?;
        if count == 0 || count > i32::MAX as u64 / width {
            return Err("bare BSS size must be 1..=2147483647 bytes".into());
        }
        if !align.is_power_of_two() || !(width..=4096).contains(&align) {
            return Err(format!(
                "bare BSS alignment must be a power of two in {width}..=4096"
            ));
        }
        let bits = width * 8;
        format!("global [{count} x i{bits}] zeroinitializer, section \".bss\", align {align}")
    } else if let Some(spec) = link.strip_prefix("bare_rodata_bytes_") {
        let (name, hex) = split(spec, "hex bytes")?;
        check_name(name)?;
        if hex.is_empty() || hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("bare rodata requires nonempty hexadecimal byte pairs".into());
        }
        let len = hex.len() / 2;
        let mut literal = String::with_capacity(3 * len);
        for index in (0..hex.len()).step_by(2) {
            literal.push('\\');
            literal.push_str(&hex[index..index + 2]);
        }
        format!("constant [{len} x i8] c\"{literal}\", section \".rodata\", align 1")
    } else if let Some(spec) = link.strip_prefix("bare_rodata_") {
        let (name, value) = split(spec, "value")?;
        check_name(name)?;
        let value = decimal(value)?;
        format!("constant i64 {value}, section \".rodata\", align 8")
    } else {
        return Err(format!("unknown bare storage intrinsic {link}"));
    };

    Ok(format!(
        "@.{link} = private {definition}\n\
         define i64 @{link}() noredzone {{\n  ret i64 ptrtoint (ptr @.{link} to i64)\n}}\n"
    ))
}

fn split<'a>(spec: &'a str, field: &str) -> Result<(&'a str, &'a str), String> {
    spec.rsplit_once('_')
        .ok_or_else(|| format!("missing bare storage {field}"))
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.as_bytes()[0].is_ascii_digit()
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("bare storage name must be an ASCII identifier".into());
    }
    Ok(())
}

fn decimal(value: &str) -> Result<u64, String> {
    if value.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(number) = value.parse() {
            return Ok(number);
        }
    }
    Err(format!(
        "expected decimal u64 in bare storage, got '{value}'"
    ))
}
