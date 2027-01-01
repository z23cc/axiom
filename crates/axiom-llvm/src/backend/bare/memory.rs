use crate::ast::*;

pub(super) fn emit(f: &ExternFnDef, target: &str) -> Result<String, String> {
    if !matches!(
        target,
        "aarch64-unknown-none" | "x86_64-unknown-none" | "riscv64-unknown-none"
    ) {
        return Err(format!("unsupported bare memory target {target}"));
    }
    let name = f.link_name.as_str();
    let unknown = || format!("unsupported bare memory intrinsic {name}");
    let (args, ret, body): (&[&str], _, _) = if let Some(op) = name.strip_prefix("bare_volatile_") {
        let (read, width) = if let Some(width) = op.strip_prefix("read") {
            (true, width)
        } else if let Some(width) = op.strip_prefix("write") {
            (false, width)
        } else {
            return Err(unknown());
        };
        let align = match width {
            "8" => 1,
            "16" => 2,
            "32" => 4,
            "64" => 8,
            _ => return Err(unknown()),
        };
        if read {
            let load = format!("%value = load volatile i{width}, ptr %ptr, align {align}");
            let body = if width == "64" {
                format!("{load}\n  ret i64 %value")
            } else {
                format!("{load}\n  %wide = zext i{width} %value to i64\n  ret i64 %wide")
            };
            (&["addr"], TypeExpr::U64, body)
        } else {
            let value = if width == "64" {
                "store volatile i64 %value".to_string()
            } else {
                format!("%low = trunc i64 %value to i{width}\n  store volatile i{width} %low")
            };
            (
                &["addr", "value"],
                TypeExpr::Unit,
                format!("{value}, ptr %ptr, align {align}\n  ret void"),
            )
        }
    } else {
        let (op, suffix) = name.rsplit_once('_').ok_or_else(unknown)?;
        // A failed cmpxchg only reads and cannot have release semantics.
        let (order, failure) = match suffix {
            "relaxed" => ("monotonic", "monotonic"),
            "acquire" => ("acquire", "acquire"),
            "release" => ("release", "monotonic"),
            "acqrel" => ("acq_rel", "acquire"),
            "seqcst" => ("seq_cst", "seq_cst"),
            _ => return Err(unknown()),
        };
        match op {
            "bare_atomic_load" if matches!(suffix, "relaxed" | "acquire" | "seqcst") => (
                &["addr"],
                TypeExpr::U64,
                format!("%value = load atomic i64, ptr %ptr {order}, align 8\n  ret i64 %value"),
            ),
            "bare_atomic_store" if matches!(suffix, "relaxed" | "release" | "seqcst") => (
                &["addr", "value"],
                TypeExpr::Unit,
                format!("store atomic i64 %value, ptr %ptr {order}, align 8\n  ret void"),
            ),
            "bare_atomic_cas" => (
                &["addr", "expected", "desired"],
                TypeExpr::U64,
                format!(
                    "%pair = cmpxchg ptr %ptr, i64 %expected, i64 %desired {order} {failure}, align 8\n  %old = extractvalue {{ i64, i1 }} %pair, 0\n  ret i64 %old"
                ),
            ),
            "bare_fence" if suffix != "relaxed" => {
                (&[], TypeExpr::Unit, format!("fence {order}\n  ret void"))
            }
            _ => return Err(unknown()),
        }
    };
    if f.params.len() != args.len()
        || f.params
            .iter()
            .any(|p| p.ty != TypeExpr::U64 || p.mode != ParamMode::Read)
        || f.ret_ty != ret
        || !matches!(f.uses.as_deref(), Some([effect]) if effect == "Ffi")
    {
        let params = vec!["u64"; args.len()].join(", ");
        return Err(format!(
            "invalid signature for {name}: expected ({params}) -> {} uses {{ Ffi }}",
            ret.display()
        ));
    }
    let result = if ret == TypeExpr::Unit { "void" } else { "i64" };
    let params = args
        .iter()
        .map(|arg| format!("i64 %{arg}"))
        .collect::<Vec<_>>()
        .join(", ");
    let ptr = if args.is_empty() {
        ""
    } else {
        "  %ptr = inttoptr i64 %addr to ptr\n"
    };
    Ok(format!(
        "define {result} @{name}({params}) noredzone {{\nentry:\n{ptr}  {body}\n}}\n"
    ))
}
