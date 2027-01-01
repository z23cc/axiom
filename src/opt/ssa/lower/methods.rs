//! Full-SSA builtin/stdlib method & instance method lowering.

use super::*;
use crate::opt::shorthand::{Demand, demand};
use crate::verify::builtins::TEXT;
use crate::verify::expr_ty::{
    converts_to_elem, only_counts, vec_elem_arg, vec_elem_ty, word_vec_elem, wrong_elem_in_closure,
};

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    pub(super) fn emit_rt(
        &mut self,
        callee: &str,
        args: &[ValueId],
        ret_ty: TypeExpr,
        span: Span,
    ) -> ValueId {
        self.emit_ty(
            ret_ty,
            SsaOp::RuntimeCall {
                callee: callee.to_string(),
                args: args.iter().map(|&v| (ParamMode::Read, v)).collect(),
            },
            span,
        )
    }

    pub(super) fn emit_rt_bool_i64(
        &mut self,
        callee: &str,
        args: &[ValueId],
        span: Span,
    ) -> ValueId {
        let raw = self.emit_rt(callee, args, TypeExpr::U64, span);
        self.emit_ty(TypeExpr::Bool, SsaOp::IntToBool(raw), span)
    }

    pub(super) fn emit_rt_bool_i8(
        &mut self,
        callee: &str,
        args: &[ValueId],
        span: Span,
    ) -> ValueId {
        self.emit_rt(callee, args, TypeExpr::Bool, span)
    }

    /// Stops the program if an argument of an operation of `Str` is wrong.
    fn require_argument(
        &mut self,
        demand: Demand,
        args: &[CallArg],
        values: &[ValueId],
        span: Span,
    ) {
        let (Demand::Pattern(nth) | Demand::Byte(nth)) = demand;
        // An optimization can write out more values than the program.
        match &args[nth].expr {
            Expr::StrLit(text, _) if !text.is_empty() => return,
            Expr::IntLit(0..=255, _) => return,
            _ => {}
        }
        let (op, value, limit) = match demand {
            Demand::Pattern(_) => {
                let text = &[values[nth]];
                let len = self.emit_rt("axiom_str_len", text, TypeExpr::U64, span);
                (BinOp::Gt, len, 0)
            }
            Demand::Byte(_) => {
                let byte = self.coerce(values[nth], &TypeExpr::U64, span);
                (BinOp::Le, byte, 255)
            }
        };
        let limit = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(limit), span);
        let cond = self.binary(&TypeExpr::Bool, op, value, limit, span);
        let fault = Fault::Assertion;
        self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond, fault }, span);
    }

    /// An operation of `TEXT`. The runtime takes a start and a length. If the end is before the
    /// start, the length is behind every text, so nothing is equal.
    fn lower_text_method(&mut self, method: &str, args: &[ValueId], span: Span) -> Option<ValueId> {
        let text = args[0];
        let word = |ctx: &mut Self, nth: usize| ctx.coerce(args[nth], &TypeExpr::U64, span);
        Some(match method {
            "byte_at" | "byte_at_or" => {
                let at = word(self, 1);
                // The runtime already gives 0 outside the text.
                let mut insts = self.blocks[self.cur_bb].insts.iter();
                if method == "byte_at_or"
                    && insts.any(|i| i.id == args[2] && matches!(i.op, SsaOp::ConstInt(0)))
                {
                    let callee = "axiom_str_byte_at";
                    return Some(self.emit_rt(callee, &[text, at], TypeExpr::U64, span));
                }
                let len = self.emit_rt("axiom_str_len", &[text], TypeExpr::U64, span);
                let cond = self.binary(&TypeExpr::Bool, BinOp::Lt, at, len, span);
                if method == "byte_at" {
                    let fault = Fault::Byte;
                    self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond, fault }, span);
                    return Some(self.emit_rt(
                        "axiom_str_byte_at",
                        &[text, at],
                        TypeExpr::U64,
                        span,
                    ));
                }
                let byte = self.emit_rt("axiom_str_byte_at", &[text, at], TypeExpr::U64, span);
                let select = SsaOp::Select {
                    cond,
                    then_val: byte,
                    else_val: word(self, 2),
                };
                self.emit_ty(TypeExpr::U64, select, span)
            }
            "slice_eq" => {
                let (start, end) = (word(self, 1), word(self, 2));
                let len = self.word(BinOp::WrapSub, end, start, span);
                self.emit_rt_bool_i8("axiom_str_eq_slice", &[text, start, len, args[3]], span)
            }
            "slices_eq" => {
                let [a, b, c, d] = [1, 2, 3, 4].map(|nth| word(self, nth));
                let first = self.word(BinOp::WrapSub, b, a, span);
                let second = self.word(BinOp::WrapSub, d, c, span);
                self.emit_rt_bool_i8("axiom_str_slice_eq", &[text, a, first, c, second], span)
            }
            _ => return None,
        })
    }

    /// The word that takes `val` through a channel or into a spawned task. A struct or an enum goes
    /// in a heap packet, a `Ctx`, which `coerce` opens for the receiver.
    fn message_word(&mut self, val: ValueId, span: Span) -> ValueId {
        let mut message = val;
        if let Some(words) = self.packet_words(&self.val_ty(val)) {
            let words = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(words as i128), span);
            let ctx = TypeExpr::Named(CTX.into());
            message = self.emit_rt("axiom_ctx_alloc", &[words], ctx, span);
            self.emit_store(message, val, span);
        }
        self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(message), span)
    }

    /// The words that a packet with a value of type `ty` needs on every backend, or `None` for a
    /// type that is a word itself.
    pub(super) fn packet_words(&self, ty: &TypeExpr) -> Option<usize> {
        crate::verify::expr_ty::packet_words(
            ty,
            &|name| self.module.structs.get(name).copied(),
            &|name| self.module.typestates.get(name).copied(),
        )
    }

    pub(super) fn lower_method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        span: Span,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<ValueId, String> {
        if let ("U64" | "I64", "from_bits", [arg]) = (receiver, method, args) {
            let word = self.lower_expr(&arg.expr, env)?;
            let target = if receiver == "U64" {
                TypeExpr::U64
            } else {
                TypeExpr::I64
            };
            // Coerce keeps the word intact and gives consumers the new signedness.
            return Ok(self.coerce(word, &target, span));
        }
        // 1. Table operations
        if let Some(&tdef) = self.module.tables.get(receiver) {
            return match method {
                "clear" => Ok(self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::TableOp(SsaTableOp::Clear {
                        table: receiver.into(),
                    }),
                    span,
                )),
                "len" => Ok(self.emit_ty(
                    TypeExpr::U64,
                    SsaOp::TableOp(SsaTableOp::Len {
                        table: receiver.into(),
                    }),
                    span,
                )),
                "insert" => {
                    let mut cargs = Vec::with_capacity(args.len());
                    for (arg, col) in args.iter().zip(tdef.fields.iter()) {
                        let v = self.lower_expr(&arg.expr, env)?;
                        cargs.push(self.coerce(v, &col.ty, span));
                    }
                    Ok(self.emit_ty(
                        TypeExpr::Key(receiver.into()),
                        SsaOp::TableOp(SsaTableOp::Insert {
                            table: receiver.into(),
                            args: cargs,
                        }),
                        span,
                    ))
                }
                "reserve" => {
                    let cap = self.lower_expr(&args[0].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::Reserve {
                            table: receiver.into(),
                            cap,
                        }),
                        span,
                    ))
                }
                "fill_seq" => {
                    let n = self.lower_expr(&args[0].expr, env)?;
                    let start = self.lower_expr(&args[1].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::FillSeq {
                            table: receiver.into(),
                            n,
                            start,
                        }),
                        span,
                    ))
                }
                "sum" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.sum expects column ident".into());
                    };
                    Ok(self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::TableOp(SsaTableOp::Sum {
                            table: receiver.into(),
                            col: col.clone(),
                        }),
                        span,
                    ))
                }
                "add_all" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.add_all expects column ident".into());
                    };
                    let delta = self.lower_expr(&args[1].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::AddAll {
                            table: receiver.into(),
                            col: col.clone(),
                            delta,
                        }),
                        span,
                    ))
                }
                "map_gpu" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.map_gpu expects column ident".into());
                    };
                    let mul = self.lower_expr(&args[1].expr, env)?;
                    let add = self.lower_expr(&args[2].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::MapGpu {
                            table: receiver.into(),
                            col: col.clone(),
                            mul,
                            add,
                        }),
                        span,
                    ))
                }
                "map_reduce_sum_gpu" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err(
                            "ssa lower: table.map_reduce_sum_gpu expects column ident".into()
                        );
                    };
                    let mul = self.lower_expr(&args[1].expr, env)?;
                    let add = self.lower_expr(&args[2].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::TableOp(SsaTableOp::MapReduceSumGpu {
                            table: receiver.into(),
                            col: col.clone(),
                            mul,
                            add,
                        }),
                        span,
                    ))
                }
                "gpu_apply" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply expects column ident".into());
                    };
                    let Some(Expr::Var(gpu_fn, _)) = args.get(1).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply expects @gpu fn name".into());
                    };
                    let extra = match args.get(2) {
                        Some(a) => Some(self.lower_expr(&a.expr, env)?),
                        None => None,
                    };
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::GpuApply {
                            table: receiver.into(),
                            col: col.clone(),
                            gpu_fn: gpu_fn.clone(),
                            extra,
                        }),
                        span,
                    ))
                }
                "gpu_apply2" => {
                    let Some(Expr::Var(col_a, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects first column ident".into());
                    };
                    let Some(Expr::Var(col_b, _)) = args.get(1).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects second column ident".into());
                    };
                    let Some(Expr::Var(gpu_fn, _)) = args.get(2).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects @gpu fn name".into());
                    };
                    let extra = match args.get(3) {
                        Some(a) => Some(self.lower_expr(&a.expr, env)?),
                        None => None,
                    };
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::GpuApply2 {
                            table: receiver.into(),
                            col_a: col_a.clone(),
                            col_b: col_b.clone(),
                            gpu_fn: gpu_fn.clone(),
                            extra,
                        }),
                        span,
                    ))
                }
                _ => Err(format!(
                    "ssa lower: unknown table method {receiver}.{method}"
                )),
            };
        }

        // 2. Special static methods (`Task.spawn`, `Console.print`, `Ctx.*`, `Clock.*`, etc.)
        match (receiver, method) {
            ("Task", "spawn") => {
                let Some(Expr::Var(wname, _)) = args.first().map(|a| &a.expr) else {
                    return Err("ssa lower: Task.spawn expects worker fn name".into());
                };
                let faddr = self.emit_ty(
                    TypeExpr::Named("HttpHandler".into()),
                    SsaOp::FnAddr(wname.clone()),
                    span,
                );
                let ctx = self.lower_expr(&args[1].expr, env)?;
                return Ok(self.emit_rt("axiom_spawn_task", &[faddr, ctx], TypeExpr::Unit, span));
            }
            ("Task", "spawn_inline") => {
                let Some(Expr::Var(wname, _)) = args.first().map(|a| &a.expr) else {
                    return Err("ssa lower: Task.spawn_inline expects worker fn name".into());
                };
                let faddr = self.emit_ty(
                    TypeExpr::Named("HttpHandler".into()),
                    SsaOp::FnAddr(wname.clone()),
                    span,
                );
                let mut call_args = Vec::with_capacity(5);
                call_args.push(faddr);
                for a in args.iter().skip(1).take(4) {
                    let v = self.lower_expr(&a.expr, env)?;
                    call_args.push(self.message_word(v, span));
                }
                while call_args.len() < 5 {
                    call_args.push(self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(0), span));
                }
                return Ok(self.emit_rt(
                    "axiom_spawn_task_inline",
                    &call_args,
                    TypeExpr::Unit,
                    span,
                ));
            }
            ("Task", "join_all") => {
                return Ok(self.emit_rt("axiom_spawn_wait_all", &[], TypeExpr::Unit, span));
            }
            ("Console", "print") => {
                let mut pvals = Vec::with_capacity(args.len());
                for a in args {
                    let val = self.lower_expr(&a.expr, env)?;
                    pvals.push(self.printable(val, span)?);
                }
                self.emit_ty(TypeExpr::Unit, SsaOp::Print { args: pvals }, span);
                return Ok(self.emit_unit(span));
            }
            ("Clock", "unix_seconds") => {
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalClockNow, span));
            }
            ("Rand", "next_u64") => {
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalRandNext, span));
            }
            ("Rand", "range") if args.len() == 2 => {
                let lo = self.lower_expr(&args[0].expr, env)?;
                let hi = self.lower_expr(&args[1].expr, env)?;
                return Ok(self.emit_rt("axiom_rand_range", &[lo, hi], TypeExpr::U64, span));
            }
            ("AuditLog", "record") => {
                for a in args {
                    let _ = self.lower_expr(&a.expr, env)?;
                }
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalAuditRecord, span));
            }
            (CTX, "set") => {
                let p = self.lower_expr(&args[0].expr, env)?;
                let idx = self.lower_expr(&args[1].expr, env)?;
                let val = self.lower_expr(&args[2].expr, env)?;
                let boxed = self.message_word(val, span);
                return Ok(self.emit_rt("axiom_ctx_set", &[p, idx, boxed], TypeExpr::Unit, span));
            }
            (CTX, m)
                if matches!(
                    m,
                    "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr"
                ) =>
            {
                let p = self.lower_expr(&args[0].expr, env)?;
                let idx = self.lower_expr(&args[1].expr, env)?;
                let raw = self.emit_rt("axiom_ctx_get", &[p, idx], TypeExpr::U64, span);
                let target_ty = match m {
                    "get_f64" => TypeExpr::F64,
                    "get_i64" => TypeExpr::I64,
                    "get_bool" => TypeExpr::Bool,
                    "get_ptr" => TypeExpr::Named(CTX.into()),
                    _ => TypeExpr::U64,
                };
                return Ok(self.emit_ty(
                    target_ty.clone(),
                    SsaOp::UnboxI64 {
                        val: raw,
                        to_ty: target_ty,
                    },
                    span,
                ));
            }
            _ => {}
        }

        if let ("push_str", [arg], Some(slot)) = (method, args, env.get(receiver).cloned())
            && let (Expr::FormatStr { parts, .. }, TypeExpr::Named(ty)) = (&arg.expr, &slot.ty)
            && ty == "StrBuf"
        {
            return self.lower_push_format_str(&slot, parts, env, span);
        }

        // 3. Evaluate arguments for remaining static and instance calls
        let mut eval_args = Vec::with_capacity(args.len());
        for a in args {
            eval_args.push(self.lower_expr(&a.expr, env)?);
        }

        if let Some(demand) = demand(method).filter(|_| receiver == "Str") {
            self.require_argument(demand, args, &eval_args, span);
        }

        // Static runtime methods
        if let (Some(elem), "new" | "with_capacity") = (self.wide_elem(receiver), method) {
            return self.lower_wide_vec_new(receiver, &elem, eval_args.first().copied(), span);
        }
        let static_res = match (receiver, method) {
            ("Clock", "monotonic_us") => {
                Some(self.emit_rt("axiom_timer_us", &[], TypeExpr::U64, span))
            }
            ("Str", "len") => Some(self.emit_rt("axiom_str_len", &eval_args, TypeExpr::U64, span)),
            ("Str", "eq") => Some(self.emit_rt_bool_i64("axiom_str_eq", &eval_args, span)),
            ("Str", "contains") => {
                Some(self.emit_rt_bool_i64("axiom_str_contains", &eval_args, span))
            }
            ("Str", "concat") => {
                Some(self.emit_rt("axiom_str_concat", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "to_u64") => {
                Some(self.emit_rt("axiom_str_to_u64", &eval_args, TypeExpr::U64, span))
            }
            ("Str", "slice") => {
                Some(self.emit_rt("axiom_str_slice", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "trim") => {
                Some(self.emit_rt("axiom_str_trim", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "starts_with") => {
                Some(self.emit_rt_bool_i64("axiom_str_starts_with", &eval_args, span))
            }
            ("Str", "ends_with") => {
                Some(self.emit_rt_bool_i64("axiom_str_ends_with", &eval_args, span))
            }
            ("Str", "replace") => {
                Some(self.emit_rt("axiom_str_replace", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "split") => Some(self.emit_rt(
                "axiom_str_split",
                &eval_args,
                TypeExpr::Named("Vec<str>".into()),
                span,
            )),
            ("Str", "join") => {
                Some(self.emit_rt("axiom_str_join", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "to_lower") => {
                Some(self.emit_rt("axiom_str_to_lower", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "to_upper") => {
                Some(self.emit_rt("axiom_str_to_upper", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "byte_at") => {
                Some(self.emit_rt("axiom_str_byte_at", &eval_args, TypeExpr::U64, span))
            }
            ("Str", "find_byte") => {
                let b = self.coerce(eval_args[1], &TypeExpr::U64, span);
                let from = self.coerce(eval_args[2], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_str_find_byte",
                    &[eval_args[0], b, from],
                    TypeExpr::I64,
                    span,
                ))
            }
            ("Str", "count_byte") => {
                let b = self.coerce(eval_args[1], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_str_count_byte",
                    &[eval_args[0], b],
                    TypeExpr::U64,
                    span,
                ))
            }
            ("Str", "parse_u64_at") => {
                let pos = self.coerce(eval_args[1], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_str_parse_u64_at",
                    &[eval_args[0], pos],
                    TypeExpr::U64,
                    span,
                ))
            }
            ("Str", "eq_slice") => {
                Some(self.emit_rt_bool_i8("axiom_str_eq_slice", &eval_args, span))
            }
            ("Str", "slice_eq") => {
                Some(self.emit_rt_bool_i8("axiom_str_slice_eq", &eval_args, span))
            }
            (TEXT, _) => self.lower_text_method(method, &eval_args, span),
            ("Clock", "monotonic_ms") => {
                Some(self.emit_rt("axiom_time_now_ms", &[], TypeExpr::U64, span))
            }
            ("Clock", "monotonic_ns") => {
                Some(self.emit_rt("axiom_time_now_ns", &[], TypeExpr::U64, span))
            }
            ("Fs", "__read_text") | ("Io", "__env") => {
                let callee = match receiver {
                    "Fs" => "axiom_fs_find_text",
                    _ => "axiom_io_find_env",
                };
                let texts = TypeExpr::Named("Vec<str>".into());
                Some(self.emit_rt(callee, &eval_args, texts, span))
            }
            ("Fs", "write_text") => {
                Some(self.emit_rt_bool_i64("axiom_fs_write_text", &eval_args, span))
            }
            ("Io", "argc") => Some(self.emit_rt("axiom_io_argc", &[], TypeExpr::U64, span)),
            ("Io", "arg") => Some(self.emit_rt("axiom_io_arg", &eval_args, TypeExpr::Str, span)),
            ("Io", "exit") => Some(self.emit_rt("axiom_io_exit", &eval_args, TypeExpr::Unit, span)),
            ("Io", "read_file") => {
                Some(self.emit_rt("axiom_io_read_file", &eval_args, TypeExpr::Str, span))
            }
            ("Io", "read_sibling") => {
                Some(self.emit_rt("axiom_io_read_sibling", &eval_args, TypeExpr::Str, span))
            }
            ("Io", "check_z3_buf") => {
                Some(self.emit_rt("axiom_io_check_z3_buf", &[], TypeExpr::U64, span))
            }
            ("Out", "reset") => Some(self.emit_rt("axiom_out_reset", &[], TypeExpr::Unit, span)),
            ("Out", "str") => Some(self.emit_rt("axiom_out_str", &eval_args, TypeExpr::Unit, span)),
            ("Out", "u64") => Some(self.emit_rt("axiom_out_u64", &eval_args, TypeExpr::Unit, span)),
            ("Out", "byte") => {
                Some(self.emit_rt("axiom_out_byte", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "snapshot") => {
                Some(self.emit_rt("axiom_out_snapshot", &[], TypeExpr::Str, span))
            }
            ("Out", "sign_macho") => {
                Some(self.emit_rt("axiom_out_sign_macho", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "append_cert") => {
                Some(self.emit_rt("axiom_out_append_cert", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "slice") => {
                Some(self.emit_rt("axiom_out_slice", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "len") => Some(self.emit_rt("axiom_out_len", &[], TypeExpr::U64, span)),
            ("Out", "write_file") => {
                Some(self.emit_rt_bool_i8("axiom_out_write_file", &eval_args, span))
            }
            ("Out", "write_exec_file") => {
                Some(self.emit_rt_bool_i8("axiom_out_write_exec_file", &eval_args, span))
            }
            ("Gpu", "matmul_f32") => {
                Some(self.emit_rt("axiom_gpu_matmul_f32", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16_relu") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16_relu", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16_gelu") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16_gelu", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "rmsnorm") => {
                Some(self.emit_rt("axiom_gpu_rmsnorm", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "mlp_f16") => {
                Some(self.emit_rt("axiom_gpu_mlp_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "softmax") => {
                Some(self.emit_rt("axiom_gpu_softmax", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "flash_attention_f16") => Some(self.emit_rt(
                "axiom_gpu_flash_attention_f16",
                &eval_args,
                TypeExpr::F64,
                span,
            )),
            ("Gpu", "transformer_block_f16") => Some(self.emit_rt(
                "axiom_gpu_transformer_block_f16",
                &eval_args,
                TypeExpr::F64,
                span,
            )),
            ("Gpu", "gemv_q4_f16") => {
                Some(self.emit_rt("axiom_gpu_gemv_q4_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Net", "http_serve") => {
                Some(self.emit_rt("axiom_net_http_serve_bg", &eval_args, TypeExpr::U64, span))
            }
            ("Net", "http_get") => {
                Some(self.emit_rt("axiom_net_http_get", &eval_args, TypeExpr::Str, span))
            }
            ("Net", "http_post") => {
                Some(self.emit_rt("axiom_net_http_post", &eval_args, TypeExpr::Str, span))
            }
            (vec, "new") if word_vec_elem(vec).is_some() => {
                Some(self.emit_rt("axiom_vec_new", &[], TypeExpr::Named(receiver.into()), span))
            }
            ("Vec", "new_f64") => Some(self.emit_rt(
                "axiom_vec_new",
                &[],
                TypeExpr::Named("Vec<f64>".into()),
                span,
            )),
            ("Vec", "new_str") => Some(self.emit_rt(
                "axiom_vec_new",
                &[],
                TypeExpr::Named("Vec<str>".into()),
                span,
            )),
            ("Vec", "new_u8") => Some(self.emit_rt(
                "axiom_vec_u8_new",
                &[],
                TypeExpr::Named("Vec<u8>".into()),
                span,
            )),
            ("Vec", "new_f32") => Some(self.emit_rt(
                "axiom_vec_f32_new",
                &[],
                TypeExpr::Named("Vec<f32>".into()),
                span,
            )),
            ("Vec", "zeroed" | "zeroed_u8") => {
                let len = self.coerce(eval_args[0], &TypeExpr::U64, span);
                let (callee, ty) = if method == "zeroed_u8" {
                    ("axiom_vec_u8_zeroed", "Vec<u8>")
                } else {
                    ("axiom_vec_zeroed", "Vec")
                };
                Some(self.emit_rt(callee, &[len], TypeExpr::Named(ty.into()), span))
            }
            (vec, "with_capacity") if word_vec_elem(vec).is_some() => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_with_capacity",
                    &[cap],
                    TypeExpr::Named(receiver.into()),
                    span,
                ))
            }
            ("Vec", "with_capacity_f64") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_with_capacity",
                    &[cap],
                    TypeExpr::Named("Vec<f64>".into()),
                    span,
                ))
            }
            ("Vec", "with_capacity_str") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_with_capacity",
                    &[cap],
                    TypeExpr::Named("Vec<str>".into()),
                    span,
                ))
            }
            ("Vec", "with_capacity_u8") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_u8_with_capacity",
                    &[cap],
                    TypeExpr::Named("Vec<u8>".into()),
                    span,
                ))
            }
            ("Vec", "with_capacity_f32") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_f32_with_capacity",
                    &[cap],
                    TypeExpr::Named("Vec<f32>".into()),
                    span,
                ))
            }
            ("Map", "new") => {
                Some(self.emit_rt("axiom_map_new", &[], TypeExpr::Named("Map".into()), span))
            }
            ("Map", "with_capacity") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_map_with_capacity",
                    &[cap],
                    TypeExpr::Named("Map".into()),
                    span,
                ))
            }
            ("Map", "new_str") | ("StrMap", "new") => Some(self.emit_rt(
                "axiom_smap_new",
                &[],
                TypeExpr::Named("Map<str,u64>".into()),
                span,
            )),
            ("Map", "with_capacity_str") | ("StrMap", "with_capacity") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_smap_with_capacity",
                    &[cap],
                    TypeExpr::Named("Map<str,u64>".into()),
                    span,
                ))
            }
            ("Channel", "new") => Some(self.emit_rt(
                "axiom_chan_new",
                &[],
                TypeExpr::Named("Channel".into()),
                span,
            )),
            (r, "new") if r.starts_with("Channel<") && r.ends_with('>') => {
                Some(self.emit_rt("axiom_chan_new", &[], TypeExpr::Named(r.to_string()), span))
            }
            (r, "new") if r.starts_with("Map<") && r.ends_with('>') => {
                let sym = if r.starts_with("Map<str,") {
                    "axiom_smap_new"
                } else {
                    "axiom_map_new"
                };
                Some(self.emit_rt(sym, &[], TypeExpr::Named(r.to_string()), span))
            }
            (r, "with_capacity") if r.starts_with("Map<") && r.ends_with('>') => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                let sym = if r.starts_with("Map<str,") {
                    "axiom_smap_with_capacity"
                } else {
                    "axiom_map_with_capacity"
                };
                Some(self.emit_rt(sym, &[cap], TypeExpr::Named(r.to_string()), span))
            }
            (CTX, "alloc") => Some(self.emit_rt(
                "axiom_ctx_alloc",
                &eval_args,
                TypeExpr::Named(CTX.into()),
                span,
            )),
            (CTX, "free") => Some(self.emit_rt("axiom_ctx_free", &eval_args, TypeExpr::Unit, span)),
            ("StrBuf", "new") => Some(self.emit_rt(
                "axiom_strbuf_new",
                &[],
                TypeExpr::Named("StrBuf".into()),
                span,
            )),
            ("StrBuf", "with_capacity") => {
                let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_strbuf_with_capacity",
                    &[cap],
                    TypeExpr::Named("StrBuf".into()),
                    span,
                ))
            }
            ("Tensor", "zeros") => Some(self.emit_rt(
                "axiom_tensor_zeros",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "fill") => Some(self.emit_rt(
                "axiom_tensor_fill",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "arange") => Some(self.emit_rt(
                "axiom_tensor_arange",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "load_gguf") => Some(self.emit_rt(
                "axiom_tensor_load_gguf",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Arena", "freed_bytes") => {
                Some(self.emit_rt("axiom_arena_freed_bytes", &[], TypeExpr::U64, span))
            }
            ("Mem", "live_allocs") => {
                Some(self.emit_rt("axiom_mem_live_allocs", &[], TypeExpr::U64, span))
            }
            ("Mem", "freed_allocs") => {
                Some(self.emit_rt("axiom_mem_freed_allocs", &[], TypeExpr::U64, span))
            }
            _ => None,
        };
        if let Some(v) = static_res {
            return Ok(v);
        }

        // 4. Instance handle methods (`Vec`, `Vec<f64>`, `Vec<str>`, `Map`, `Map<K,V>`, `Channel`, `Tensor`)
        let Some(slot) = env.get(receiver).cloned() else {
            return Err(format!("ssa lower: unsupported method {receiver}.{method}"));
        };
        let h = self.emit_load(slot.ptr, &slot.ty, span);
        self.lower_instance_method(h, &slot.ty, receiver, method, &eval_args, span)
    }

    pub(super) fn lower_instance_method(
        &mut self,
        h: ValueId,
        recv_ty: &TypeExpr,
        receiver: &str,
        method: &str,
        eval_args: &[ValueId],
        span: Span,
    ) -> Result<ValueId, String> {
        if let "__drop" | "__retain" | "__last" = method {
            let kind = match recv_ty {
                TypeExpr::Named(n) if n.starts_with("Channel<") => "chan",
                TypeExpr::Named(n) if n.starts_with("Map<str,") => "smap",
                TypeExpr::Named(n) if n.starts_with("Map<") => "map",
                TypeExpr::Named(n) if n == "Vec<u8>" => "vec_u8",
                TypeExpr::Named(n) if n == "Vec<f32>" => "vec_f32",
                TypeExpr::Named(n) if n.starts_with("Vec<") => "vec",
                TypeExpr::Named(n) => match n.as_str() {
                    "Vec" => "vec",
                    "Map" => "map",
                    "StrMap" => "smap",
                    "Channel" => "chan",
                    "Tensor" => "tensor",
                    "StrBuf" => "strbuf",
                    _ => return Ok(self.emit_unit(span)),
                },
                _ => return Ok(self.emit_unit(span)),
            };
            let callee = format!("axiom_{kind}{}", &method[1..]);
            if method == "__last" {
                return Ok(self.emit_rt_bool_i64(&callee, &[h], span));
            }
            return Ok(self.emit_rt(&callee, &[h], TypeExpr::Unit, span));
        }

        if let TypeExpr::Named(n) = recv_ty {
            if let Some(elem) = self.wide_elem(n) {
                return self.lower_wide_vec_method((h, n, &elem), method, eval_args, span);
            }
            // The checker does not know the types of all values that a closure gets or returns, or
            // that a generic function gets.
            let element = vec_elem_ty(n);
            if let (Some(elem), Some(&v)) = (
                element.as_ref(),
                vec_elem_arg(method).and_then(|nth| eval_args.get(nth)),
            ) {
                let found = unwrap_ty(&self.val_ty(v));
                let only_counts = n == "Vec" && only_counts(&found);
                if &found != elem && !only_counts && !converts_to_elem(&found, elem) {
                    let wrong = wrong_elem_in_closure(n, &written(&found));
                    return Err(format!("[TYPE_MISMATCH] line {}: {wrong}", span.line));
                }
            }
            // `Vec.pop` of the library calls it, if there is an element.
            if let (Some(elem), "pop", "Vec<f64>" | "Vec<str>") = (&element, method, n.as_str()) {
                let val = self.emit_rt("axiom_vec_pop", &[h], TypeExpr::U64, span);
                let to_ty = elem.clone();
                let unbox = SsaOp::UnboxI64 { val, to_ty };
                return Ok(self.emit_ty(elem.clone(), unbox, span));
            }
            match n.as_str() {
                _ if word_vec_elem(n).is_some() => {
                    let elem = element.unwrap();
                    return match method {
                        "push" => {
                            let val = if elem == TypeExpr::I64
                                || self.val_ty(eval_args[0]) == TypeExpr::U64
                            {
                                eval_args[0]
                            } else {
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span)
                            };
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, val)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let word = self.emit_ty(
                                if elem == TypeExpr::Bool {
                                    TypeExpr::U64
                                } else {
                                    elem.clone()
                                },
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            );
                            Ok(if elem == TypeExpr::Bool {
                                self.emit_ty(TypeExpr::Bool, SsaOp::IntToBool(word), span)
                            } else {
                                word
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let val = if elem == TypeExpr::I64
                                || self.val_ty(eval_args[1]) == TypeExpr::U64
                            {
                                eval_args[1]
                            } else {
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span)
                            };
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        "pop" => {
                            if elem == TypeExpr::Bool {
                                Ok(self.emit_rt_bool_i64("axiom_vec_pop", &[h], span))
                            } else {
                                Ok(self.emit_rt("axiom_vec_pop", &[h], elem, span))
                            }
                        }
                        "sort" => {
                            let sort = if elem == TypeExpr::I64 {
                                "axiom_vec_sort_i64"
                            } else {
                                "axiom_vec_sort"
                            };
                            Ok(self.emit_rt(sort, &[h], TypeExpr::Unit, span))
                        }
                        "reverse" => {
                            Ok(self.emit_rt("axiom_vec_reverse", &[h], TypeExpr::Unit, span))
                        }
                        "clear" => Ok(self.emit_rt("axiom_vec_clear", &[h], TypeExpr::Unit, span)),
                        "contains" => {
                            let val = if self.val_ty(eval_args[0]) == TypeExpr::U64 {
                                eval_args[0]
                            } else {
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span)
                            };
                            Ok(self.emit_rt_bool_i64("axiom_vec_contains", &[h, val], span))
                        }
                        "slice" => {
                            let s = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let e = self.coerce(eval_args[1], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_vec_slice",
                                &[h, s, e],
                                TypeExpr::Named(n.clone()),
                                span,
                            ))
                        }
                        "wrapping_sum" => Ok(self.emit_rt("axiom_vec_sum", &[h], elem, span)),
                        "byte_size" => {
                            Ok(self.emit_rt("axiom_vec_bytes", &[h], TypeExpr::U64, span))
                        }
                        "reserve" => {
                            let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt("axiom_vec_reserve", &[h, cap], TypeExpr::Unit, span))
                        }
                        _ => Err(format!("ssa lower: unknown Vec method '{method}'")),
                    };
                }
                "Vec<f64>" => {
                    return match method {
                        "push" => {
                            let val = self.coerce(eval_args[0], &TypeExpr::F64, span);
                            let bits = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(val), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, bits)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let raw = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            );
                            Ok(self.emit_ty(
                                TypeExpr::F64,
                                SsaOp::UnboxI64 {
                                    val: raw,
                                    to_ty: TypeExpr::F64,
                                },
                                span,
                            ))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let val = self.coerce(eval_args[1], &TypeExpr::F64, span);
                            let bits = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(val), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val: bits,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        "sum" => Ok(self.emit_rt("axiom_vec_sum_f64", &[h], TypeExpr::F64, span)),
                        "sort" => {
                            Ok(self.emit_rt("axiom_vec_sort_f64", &[h], TypeExpr::Unit, span))
                        }
                        "reverse" => {
                            Ok(self.emit_rt("axiom_vec_reverse", &[h], TypeExpr::Unit, span))
                        }
                        "clear" => Ok(self.emit_rt("axiom_vec_clear", &[h], TypeExpr::Unit, span)),
                        "contains" => {
                            let val = self.coerce(eval_args[0], &TypeExpr::F64, span);
                            Ok(self.emit_rt_bool_i64("axiom_vec_contains_f64", &[h, val], span))
                        }
                        "slice" => {
                            let s = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let e = self.coerce(eval_args[1], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_vec_slice",
                                &[h, s, e],
                                TypeExpr::Named("Vec<f64>".into()),
                                span,
                            ))
                        }
                        "byte_size" => {
                            Ok(self.emit_rt("axiom_vec_bytes", &[h], TypeExpr::U64, span))
                        }
                        "reserve" => {
                            let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt("axiom_vec_reserve", &[h, cap], TypeExpr::Unit, span))
                        }
                        _ => Err(format!("ssa lower: unknown Vec<f64> method '{method}'")),
                    };
                }
                "Vec<u8>" => {
                    return match method {
                        "push" => {
                            let val = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            self.assert_below(val, 256, span);
                            Ok(self.emit_rt("axiom_vec_u8_push", &[h, val], TypeExpr::Unit, span))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let sym = if method == "get_unchecked" {
                                "axiom_vec_u8_get_unchecked"
                            } else {
                                "axiom_vec_u8_get"
                            };
                            Ok(self.emit_rt(sym, &[h, idx], TypeExpr::U64, span))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let val = self.coerce(eval_args[1], &TypeExpr::U64, span);
                            self.assert_below(val, 256, span);
                            let sym = if method == "set_unchecked" {
                                "axiom_vec_u8_set_unchecked"
                            } else {
                                "axiom_vec_u8_set"
                            };
                            Ok(self.emit_rt(sym, &[h, idx, val], TypeExpr::Unit, span))
                        }
                        "len" => Ok(self.emit_rt("axiom_vec_u8_len", &[h], TypeExpr::U64, span)),
                        "pop" => Ok(self.emit_rt("axiom_vec_u8_pop", &[h], TypeExpr::U64, span)),
                        "wrapping_sum" => {
                            Ok(self.emit_rt("axiom_vec_u8_sum", &[h], TypeExpr::U64, span))
                        }
                        "__freeze_utf8" => {
                            Ok(self.emit_rt("axiom_vec_u8_freeze_utf8", &[h], TypeExpr::Str, span))
                        }
                        "__copy_utf8" => {
                            Ok(self.emit_rt("axiom_vec_u8_copy_utf8", &[h], TypeExpr::Str, span))
                        }
                        "byte_size" => {
                            Ok(self.emit_rt("axiom_vec_u8_bytes", &[h], TypeExpr::U64, span))
                        }
                        "reserve" => {
                            let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_vec_u8_reserve",
                                &[h, cap],
                                TypeExpr::Unit,
                                span,
                            ))
                        }
                        _ => Err(format!("ssa lower: unknown Vec<u8> method '{method}'")),
                    };
                }
                "Vec<f32>" => {
                    return match method {
                        "push" => {
                            let val = self.coerce(eval_args[0], &TypeExpr::F64, span);
                            Ok(self.emit_rt("axiom_vec_f32_push", &[h, val], TypeExpr::Unit, span))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let sym = if method == "get_unchecked" {
                                "axiom_vec_f32_get_unchecked"
                            } else {
                                "axiom_vec_f32_get"
                            };
                            Ok(self.emit_rt(sym, &[h, idx], TypeExpr::F64, span))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let val = self.coerce(eval_args[1], &TypeExpr::F64, span);
                            let sym = if method == "set_unchecked" {
                                "axiom_vec_f32_set_unchecked"
                            } else {
                                "axiom_vec_f32_set"
                            };
                            Ok(self.emit_rt(sym, &[h, idx, val], TypeExpr::Unit, span))
                        }
                        "len" => Ok(self.emit_rt("axiom_vec_f32_len", &[h], TypeExpr::U64, span)),
                        "pop" => Ok(self.emit_rt("axiom_vec_f32_pop", &[h], TypeExpr::F64, span)),
                        "sum" => Ok(self.emit_rt("axiom_vec_f32_sum", &[h], TypeExpr::F64, span)),
                        "byte_size" => {
                            Ok(self.emit_rt("axiom_vec_f32_bytes", &[h], TypeExpr::U64, span))
                        }
                        "reserve" => {
                            let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_vec_f32_reserve",
                                &[h, cap],
                                TypeExpr::Unit,
                                span,
                            ))
                        }
                        _ => Err(format!("ssa lower: unknown Vec<f32> method '{method}'")),
                    };
                }
                "Vec<str>" => {
                    return match method {
                        "push" => {
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, bits)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let raw = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            );
                            Ok(self.emit_ty(
                                TypeExpr::Str,
                                SsaOp::UnboxI64 {
                                    val: raw,
                                    to_ty: TypeExpr::Str,
                                },
                                span,
                            ))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val: bits,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        "reserve" => {
                            let cap = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt("axiom_vec_reserve", &[h, cap], TypeExpr::Unit, span))
                        }
                        "sort" => {
                            Ok(self.emit_rt("axiom_vec_sort_str", &[h], TypeExpr::Unit, span))
                        }
                        "reverse" => {
                            Ok(self.emit_rt("axiom_vec_reverse", &[h], TypeExpr::Unit, span))
                        }
                        "clear" => Ok(self.emit_rt("axiom_vec_clear", &[h], TypeExpr::Unit, span)),
                        "contains" => Ok(self.emit_rt_bool_i64(
                            "axiom_vec_contains_str",
                            &[h, eval_args[0]],
                            span,
                        )),
                        "slice" => {
                            let s = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let e = self.coerce(eval_args[1], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_vec_slice",
                                &[h, s, e],
                                TypeExpr::Named("Vec<str>".into()),
                                span,
                            ))
                        }
                        _ => Err(format!("ssa lower: unknown Vec<str> method '{method}'")),
                    };
                }
                "StrBuf" => {
                    return match method {
                        "push_str" => Ok(self.emit_rt(
                            "axiom_strbuf_push_str",
                            &[h, eval_args[0]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "push_slice" => {
                            let s = self.coerce(eval_args[1], &TypeExpr::U64, span);
                            let e = self.coerce(eval_args[2], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_strbuf_push_slice",
                                &[h, eval_args[0], s, e],
                                TypeExpr::Unit,
                                span,
                            ))
                        }
                        "push_byte" => {
                            let b = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_rt(
                                "axiom_strbuf_push_byte",
                                &[h, b],
                                TypeExpr::Unit,
                                span,
                            ))
                        }
                        "push_u64" => {
                            let v = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(
                                self.emit_rt(
                                    "axiom_strbuf_push_u64",
                                    &[h, v],
                                    TypeExpr::Unit,
                                    span,
                                ),
                            )
                        }
                        "len" => Ok(self.emit_rt("axiom_strbuf_len", &[h], TypeExpr::U64, span)),
                        "clear" => {
                            Ok(self.emit_rt("axiom_strbuf_clear", &[h], TypeExpr::Unit, span))
                        }
                        "as_str" => {
                            Ok(self.emit_rt("axiom_strbuf_as_str", &[h], TypeExpr::Str, span))
                        }
                        _ => Err(format!("ssa lower: unknown StrBuf method '{method}'")),
                    };
                }
                "Tensor" => {
                    return match method {
                        "rows" => Ok(self.emit_rt("axiom_tensor_rows", &[h], TypeExpr::U64, span)),
                        "cols" => Ok(self.emit_rt("axiom_tensor_cols", &[h], TypeExpr::U64, span)),
                        "get" => Ok(self.emit_rt(
                            "axiom_tensor_get",
                            &[h, eval_args[0], eval_args[1]],
                            TypeExpr::F64,
                            span,
                        )),
                        "set" => Ok(self.emit_rt(
                            "axiom_tensor_set",
                            &[h, eval_args[0], eval_args[1], eval_args[2]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "sum" => Ok(self.emit_rt("axiom_tensor_sum", &[h], TypeExpr::F64, span)),
                        "add" => Ok(self.emit_rt(
                            "axiom_tensor_add",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "matmul" => Ok(self.emit_rt(
                            "axiom_tensor_matmul",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "gelu" => Ok(self.emit_rt(
                            "axiom_tensor_gelu",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "softmax" => Ok(self.emit_rt(
                            "axiom_tensor_softmax",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "rmsnorm" => Ok(self.emit_rt(
                            "axiom_tensor_rmsnorm",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "mse_loss" => Ok(self.emit_rt(
                            "axiom_tensor_mse_loss",
                            &[h, eval_args[0]],
                            TypeExpr::F64,
                            span,
                        )),
                        "backward_mse" => Ok(self.emit_rt(
                            "axiom_tensor_backward_mse",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "linear_backward_w" => Ok(self.emit_rt(
                            "axiom_tensor_linear_backward_w",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "sgd_step" => Ok(self.emit_rt(
                            "axiom_tensor_sgd_step",
                            &[h, eval_args[0], eval_args[1]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "save_gguf" => Ok(self.emit_rt_bool_i64(
                            "axiom_tensor_save_gguf",
                            &[h, eval_args[0]],
                            span,
                        )),
                        "quantize_q4" => Ok(self.emit_rt(
                            "axiom_tensor_quantize_q4",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "matmul_q4" => Ok(self.emit_rt(
                            "axiom_tensor_matmul_q4",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "transpose" => Ok(self.emit_rt(
                            "axiom_tensor_transpose",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "silu" => Ok(self.emit_rt(
                            "axiom_tensor_silu",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "rope" => Ok(self.emit_rt(
                            "axiom_tensor_rope",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "argmax" => {
                            Ok(self.emit_rt("axiom_tensor_argmax", &[h], TypeExpr::U64, span))
                        }
                        _ => Err(format!("ssa lower: unknown Tensor method '{method}'")),
                    };
                }
                _ => {}
            }
            if let Some(tys) = crate::verify::check::parse_map_kv_tys(n) {
                return self.lower_map_method(h, tys, method, eval_args, span);
            }
            if let Some(elem_ty) = crate::verify::check::parse_channel_elem_ty(n) {
                return match method {
                    "send" => {
                        let sent = self.val_ty(eval_args[0]);
                        if self.packet_words(&sent).is_some()
                            != self.packet_words(&elem_ty).is_some()
                        {
                            return Err(format!(
                                "ssa lower: a value of type `{}` cannot go through a `{n}`; use a channel of one enum",
                                written(&sent)
                            ));
                        }
                        let boxed = self.message_word(eval_args[0], span);
                        Ok(self.emit_rt("axiom_chan_send", &[h, boxed], TypeExpr::Unit, span))
                    }
                    "recv" => {
                        let raw = self.emit_rt("axiom_chan_recv", &[h], TypeExpr::U64, span);
                        let word_ty = match self.packet_words(&elem_ty) {
                            Some(_) => TypeExpr::Named(CTX.into()),
                            None => elem_ty.clone(),
                        };
                        let word = self.emit_ty(
                            word_ty.clone(),
                            SsaOp::UnboxI64 {
                                val: raw,
                                to_ty: word_ty,
                            },
                            span,
                        );
                        Ok(self.coerce(word, &elem_ty, span))
                    }
                    "len" => Ok(self.emit_rt("axiom_chan_len", &[h], TypeExpr::U64, span)),
                    _ => Err(format!("ssa lower: unknown Channel method '{method}'")),
                };
            }
            let mangled = format!("{n}__{method}");
            if let Some(callee_def) = self.module.fns.get(mangled.as_str()).cloned()
                && callee_def
                    .params
                    .first()
                    .is_some_and(|p| p.mode != ParamMode::Mut)
            {
                let mut call_args = Vec::with_capacity(1 + eval_args.len());
                call_args.push((callee_def.params[0].mode, h));
                for (i, &av) in eval_args.iter().enumerate() {
                    let p = callee_def.params.get(i + 1);
                    let mode = p.map_or(ParamMode::Read, |p| p.mode);
                    let cv = if let Some(p) = p {
                        self.coerce(av, &p.ty, span)
                    } else {
                        av
                    };
                    call_args.push((mode, cv));
                }
                if call_args.iter().all(|(mode, _)| *mode != ParamMode::Mut)
                    && call_args.len() == callee_def.params.len()
                    && let Some(f) = self.opens(&mangled)
                {
                    return self.open_call(f, &call_args, span);
                }
                let pure = self.module.is_pure(mangled.as_str());
                let ret_ty = unwrap_ty(&callee_def.ret_ty);
                return Ok(self.emit_ty(
                    ret_ty,
                    SsaOp::Call {
                        callee: mangled,
                        args: call_args,
                        pure,
                    },
                    span,
                ));
            }
        }
        Err(format!("ssa lower: unsupported method {receiver}.{method}"))
    }
}
