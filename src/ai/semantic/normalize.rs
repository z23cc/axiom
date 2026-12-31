use crate::{fmt, parser};

/// Format a declaration or a complete function block in a synthetic module.
/// The actual edit is still parsed and validated in its transaction.
pub(crate) fn normalize(code: &str, body: bool) -> Result<String, String> {
    let prefix = if body {
        "module edit\nfn fragment() -> u64 "
    } else {
        "module edit\n"
    };
    let mut src = format!("{prefix}{code}");
    for _ in 0..32 {
        match fmt::format_source(&src) {
            Ok(formatted) => {
                let rest = formatted
                    .strip_prefix("module edit")
                    .ok_or("missing module")?
                    .trim();
                return if body {
                    let block = rest
                        .strip_prefix("fn fragment() -> u64")
                        .ok_or("missing function")?
                        .trim();
                    parser::parse_block_str(block).map_err(|e| e.message)?;
                    Ok(block.to_owned())
                } else {
                    Ok(rest.to_owned())
                };
            }
            Err(err) => {
                let fix = parser::syntax_fix(&src, &err).ok_or(err.message)?;
                if fix.span.start < prefix.len() {
                    return Err("invalid edit fragment".into());
                }
                src.replace_range(fix.span.start..fix.span.end, &fix.replacement);
            }
        }
    }
    Err("too many syntax repairs in edit".into())
}
