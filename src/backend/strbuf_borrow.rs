//! Narrow non-escaping `StrBuf.as_str()` calls to zero-allocation borrows.
//!
//! `axiom_strbuf_as_str` returns an independent copy so `str` has value semantics.
//! When an `as_str()` result is consumed strictly within its defining block by
//! synchronous non-capturing operations, with no intervening mutation or drop of
//! any `StrBuf` or arena, rewriting the call to `axiom_strbuf_borrow_str` avoids
//! heap allocation and preserves the 4-slot `str_len` cache.

use crate::ast::BinOp;
use crate::opt::ssa::{SsaFn, SsaOp, Terminator, ValueId};
use std::collections::{HashMap, HashSet};

pub(crate) fn rewrite_borrowed_strbuf_as_str(ssa: &mut SsaFn) {
    let mut external_uses: HashSet<ValueId> = HashSet::new();
    let mut inst_uses: HashMap<ValueId, Vec<(usize, usize)>> = HashMap::new();

    for (bi, bb) in ssa.blocks.iter().enumerate() {
        for phi in &bb.phis {
            for &(_, v) in &phi.incoming {
                external_uses.insert(v);
            }
        }
        match &bb.term {
            Terminator::Return(Some(v)) => {
                external_uses.insert(*v);
            }
            Terminator::Branch { cond, .. } => {
                external_uses.insert(*cond);
            }
            Terminator::Return(None) | Terminator::Jump(_) | Terminator::Unreachable => {}
        }
        for (ii, inst) in bb.insts.iter().enumerate() {
            inst.op.visit_operands(|v| {
                inst_uses.entry(v).or_default().push((bi, ii));
            });
        }
    }

    let mut to_borrow: Vec<(usize, usize)> = Vec::new();
    for (bi, bb) in ssa.blocks.iter().enumerate() {
        for (def_idx, inst) in bb.insts.iter().enumerate() {
            let SsaOp::RuntimeCall { callee, args } = &inst.op else {
                continue;
            };
            if callee != "axiom_strbuf_as_str" || args.len() != 1 {
                continue;
            }
            let dst = inst.id;
            let sb = args[0].1;
            if external_uses.contains(&dst) {
                continue;
            }
            let uses = inst_uses.get(&dst).map(Vec::as_slice).unwrap_or(&[]);
            if uses.is_empty() {
                to_borrow.push((bi, def_idx));
                continue;
            }
            if !uses
                .iter()
                .all(|&(use_bi, use_idx)| use_bi == bi && use_idx > def_idx)
            {
                continue;
            }
            let last_use_idx = uses.iter().map(|&(_, idx)| idx).max().unwrap();

            let consumers_ok = uses.iter().all(|&(_, use_idx)| {
                consumer_borrows_only(&bb.insts[use_idx].op, dst, sb, use_idx == last_use_idx)
            });
            if !consumers_ok {
                continue;
            }

            let intervening_ok =
                ((def_idx + 1)..last_use_idx).all(|k| op_safe_while_borrowed(&bb.insts[k].op));
            if !intervening_ok {
                continue;
            }

            to_borrow.push((bi, def_idx));
        }
    }

    for (bi, idx) in to_borrow {
        if let SsaOp::RuntimeCall { callee, .. } = &mut ssa.blocks[bi].insts[idx].op {
            *callee = "axiom_strbuf_borrow_str".to_string();
        }
    }
}

fn consumer_borrows_only(op: &SsaOp, dst: ValueId, sb: ValueId, is_last_use: bool) -> bool {
    match op {
        SsaOp::Print { .. } => true,
        SsaOp::BinOp {
            op: BinOp::Eq | BinOp::Ne,
            ..
        } => true,
        SsaOp::RuntimeCall { callee, args } => match callee.as_str() {
            "axiom_str_len"
            | "axiom_str_eq"
            | "axiom_str_contains"
            | "axiom_str_starts_with"
            | "axiom_str_ends_with"
            | "axiom_str_byte_at"
            | "axiom_str_find_byte"
            | "axiom_str_count_byte"
            | "axiom_str_parse_u64_at"
            | "axiom_str_to_u64"
            | "axiom_str_eq_slice"
            | "axiom_str_slice_eq"
            | "axiom_str_slice"
            | "axiom_str_concat"
            | "axiom_str_trim"
            | "axiom_str_replace"
            | "axiom_str_split"
            | "axiom_str_to_lower"
            | "axiom_str_to_upper"
            | "axiom_out_str"
            | "axiom_out_slice"
            | "axiom_out_write_file"
            | "axiom_out_write_exec_file"
            | "axiom_out_append_cert"
            | "axiom_io_read_file"
            | "axiom_io_read_sibling"
            | "axiom_io_env"
            | "axiom_fs_read_text"
            | "axiom_fs_write_text"
            | "axiom_vec_contains_str"
            | "axiom_json_get_u64"
            | "axiom_json_get_str"
            | "axiom_json_parse"
            | "axiom_json_doc_has"
            | "axiom_json_doc_get_u64"
            | "axiom_json_doc_get_str"
            | "axiom_json_doc_get_bool" => true,
            "axiom_smap_get" | "axiom_smap_has" | "axiom_smap_remove" => {
                args.len() == 2 && args[0].1 != dst && args[1].1 == dst
            }
            // Both copy the key (arg 1) into their own allocation, but `set` stores
            // the value (arg 2) as a raw word without copying.
            "axiom_smap_set" | "axiom_smap_packet" => {
                args.len() == 3 && args[0].1 != dst && args[1].1 == dst && args[2].1 != dst
            }
            // Self-append (`sb.push_str(sb.as_str())`) keeps an owned copy so
            // inline push paths never alias source and destination buffers.
            "axiom_strbuf_push_str" | "axiom_strbuf_push_bytes" | "axiom_strbuf_push_slice" => {
                is_last_use
                    && args.len() >= 2
                    && args[0].1 != dst
                    && args[0].1 != sb
                    && args[1].1 == dst
            }
            _ => false,
        },
        _ => false,
    }
}

fn op_safe_while_borrowed(op: &SsaOp) -> bool {
    match op {
        SsaOp::Param(_, _)
        | SsaOp::ParamPtr(_, _)
        | SsaOp::ConstInt(_)
        | SsaOp::ConstFloat(_)
        | SsaOp::ConstBool(_)
        | SsaOp::ConstStr(_)
        | SsaOp::ConstUnit
        | SsaOp::FnAddr(_)
        | SsaOp::Copy(_)
        | SsaOp::BinOp { .. }
        | SsaOp::UnaryOp { .. }
        | SsaOp::Select { .. }
        | SsaOp::Crc32Byte { .. }
        | SsaOp::Alloca(_)
        | SsaOp::Load { .. }
        | SsaOp::FieldAddr { .. }
        | SsaOp::StructInit { .. }
        | SsaOp::FieldGet { .. }
        | SsaOp::VariantInit { .. }
        | SsaOp::VariantTag { .. }
        | SsaOp::VariantField { .. }
        | SsaOp::IntToBool(_)
        | SsaOp::ByteToBool(_)
        | SsaOp::BoxI64(_)
        | SsaOp::UnboxI64 { .. }
        | SsaOp::Coerce { .. }
        | SsaOp::VecGet { .. }
        | SsaOp::VecLen { .. }
        | SsaOp::Print { .. }
        | SsaOp::Assert { .. }
        | SsaOp::Trap
        | SsaOp::GlobalClockNow
        | SsaOp::GlobalRandNext
        | SsaOp::GlobalAuditRecord
        | SsaOp::CtxLoad { .. } => true,
        SsaOp::RuntimeCall { callee, .. } => matches!(
            callee.as_str(),
            "axiom_str_len"
                | "axiom_str_eq"
                | "axiom_str_contains"
                | "axiom_str_starts_with"
                | "axiom_str_ends_with"
                | "axiom_str_byte_at"
                | "axiom_str_find_byte"
                | "axiom_str_count_byte"
                | "axiom_str_parse_u64_at"
                | "axiom_str_to_u64"
                | "axiom_str_eq_slice"
                | "axiom_str_slice_eq"
                | "axiom_str_slice"
                | "axiom_str_concat"
                | "axiom_str_trim"
                | "axiom_str_replace"
                | "axiom_str_split"
                | "axiom_str_join"
                | "axiom_str_to_lower"
                | "axiom_str_to_upper"
                | "axiom_u64_to_str"
                | "axiom_i64_to_str"
                | "axiom_f64_to_str"
                | "axiom_bool_to_str"
                | "axiom_strbuf_len"
                | "axiom_smap_get"
                | "axiom_smap_has"
                | "axiom_smap_len"
                | "axiom_smap_remove"
                | "axiom_smap_set"
                | "axiom_smap_packet"
                | "axiom_map_get"
                | "axiom_map_has"
                | "axiom_map_len"
                | "axiom_map_remove"
                | "axiom_vec_get"
                | "axiom_vec_get_unchecked"
                | "axiom_vec_len"
                | "axiom_vec_contains"
                | "axiom_vec_contains_f64"
                | "axiom_vec_contains_str"
                | "axiom_vec_u8_get"
                | "axiom_vec_u8_get_unchecked"
                | "axiom_vec_u8_len"
                | "axiom_out_str"
                | "axiom_out_slice"
                | "axiom_out_u64"
                | "axiom_out_byte"
                | "axiom_out_len"
                | "axiom_out_write_file"
                | "axiom_out_write_exec_file"
                | "axiom_out_append_cert"
                | "axiom_io_read_file"
                | "axiom_io_read_sibling"
                | "axiom_io_env"
                | "axiom_io_argc"
                | "axiom_io_arg"
                | "axiom_fs_read_text"
                | "axiom_fs_write_text"
                | "axiom_json_get_u64"
                | "axiom_json_get_str"
                | "axiom_json_parse"
                | "axiom_json_doc_is_valid"
                | "axiom_json_doc_len"
                | "axiom_json_doc_has"
                | "axiom_json_doc_get_u64"
                | "axiom_json_doc_get_str"
                | "axiom_json_doc_get_bool"
                | "axiom_console_f64"
                | "axiom_console_f64_stdio"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::backend::codegen_llvm::emit_llvm_ir;
    use crate::parser::parse_module;
    use std::collections::BTreeSet;

    fn llvm_ir(src: &str) -> String {
        let m = parse_module(src).expect("parse");
        emit_llvm_ir(&m, &BTreeSet::new()).expect("llvm ir").0
    }

    #[test]
    fn rewrites_non_escaping_strbuf_as_str_to_borrow() {
        let ir = llvm_ir(
            r#"module m
            fn main() -> u64 {
                let mut sb = StrBuf.new();
                sb.push_str("alpha");
                let mut m = Map<str, u64>.new();
                m.set("alpha", 7);
                Str.len(sb.as_str()) + m.get_or(sb.as_str(), 0)
            }"#,
        );
        assert!(
            ir.contains("call ptr @axiom_strbuf_borrow_str("),
            "expected borrow call in IR"
        );
        assert!(
            !ir.contains("call ptr @axiom_strbuf_as_str("),
            "unexpected owned copy in pure-borrow function"
        );
    }

    #[test]
    fn keeps_owned_copy_for_escaping_or_self_aliasing_strbuf_as_str() {
        let ir = llvm_ir(
            r#"module m
            fn snap(sb: StrBuf) -> str { sb.as_str() }
            fn main() -> u64 {
                let mut sb = StrBuf.new();
                sb.push_str("ab");
                sb.push_str(sb.as_str());
                let kept = snap(sb);
                sb.clear();
                Str.len(kept)
            }"#,
        );
        assert_eq!(
            ir.matches("call ptr @axiom_strbuf_as_str(").count(),
            2,
            "both return-escape and self-append must keep owned axiom_strbuf_as_str"
        );
    }

    #[test]
    fn llvm_console_print_f64_uses_stack_buffered_helper() {
        let ir = llvm_ir(
            r#"module m
            fn main() -> u64 uses { Console } {
                Console.print("v", 1.5);
                0
            }"#,
        );
        assert!(
            ir.contains("call void @axiom_console_f64_stdio("),
            "expected stack-buffered axiom_console_f64_stdio in IR"
        );
        assert!(
            !ir.contains("call ptr @axiom_f64_to_str("),
            "Console.print(f64) must not heap-allocate via axiom_f64_to_str"
        );
    }
}
