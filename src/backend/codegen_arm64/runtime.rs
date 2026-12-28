use super::*;

impl Arm64Emitter {
    pub(super) fn is_str_expr(&self, e: &Expr) -> bool {
        match e {
            Expr::StrLit(_, _) | Expr::FormatStr { .. } => true,
            Expr::Var(n, _) => self.str_vars.contains(n),
            Expr::Sanitize { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Comptime { expr, .. } => self.is_str_expr(expr),
            Expr::MethodCall {
                receiver, method, ..
            } => {
                (receiver == "Str" && method == "concat")
                    || (receiver == "Fs" && method == "read_text")
                    || (receiver == "Json" && method == "get_str")
                    || (receiver == "Net" && (method == "http_get" || method == "http_post"))
                    || (self.vec_str_vars.contains(receiver)
                        && (method == "get" || method == "get_unchecked"))
                    || (self.tok_vars.contains(receiver) && method == "decode")
                    || (self.jdoc_vars.contains(receiver) && method == "get_str")
                    || (method == "recv"
                        && self.chan_elem_types.get(receiver) == Some(&TypeExpr::Str))
                    || (method == "get" && self.map_val_types.get(receiver) == Some(&TypeExpr::Str))
            }
            _ => false,
        }
    }

    pub(super) fn emit_jit_c_call_f64_last(
        &mut self,
        sym: &str,
        int_exprs: &[&Expr],
        f64_expr: &Expr,
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        for e in int_exprs {
            self.emit_expr(e)?;
            self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
        }
        self.emit_expr(f64_expr)?;
        self.emit(enc_fmov_d_from_x(0, 0)); // FMOV D0, X0
        for ri in (0..int_exprs.len()).rev() {
            self.emit(0xf841_07e0 | (ri as u32));
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    fn emit_jit_c_handle_method_f64_last(
        &mut self,
        sym: &str,
        recv_var: &str,
        int_args: &[CallArg],
        f64_arg: &CallArg,
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined JIT handle `{}`", recv_var))?;
        self.emit_load_slot(slot);
        self.emit(0xf81f_0fe0); // push handle
        for a in int_args {
            self.emit_expr(&a.expr)?;
            self.emit(0xf81f_0fe0);
        }
        self.emit_expr(&f64_arg.expr)?;
        self.emit(enc_fmov_d_from_x(0, 0)); // FMOV D0, X0
        let total = 1 + int_args.len();
        for ri in (0..total).rev() {
            self.emit(0xf841_07e0 | (ri as u32));
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    pub(super) fn emit_jit_c_call(&mut self, sym: &str, arg_exprs: &[&Expr]) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        if arg_exprs.len() == 1 {
            self.emit_expr(arg_exprs[0])?;
        } else if arg_exprs.len() > 1 {
            for e in arg_exprs {
                self.emit_expr(e)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
            }
            for ri in (0..arg_exprs.len()).rev() {
                self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
            }
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0)); // FMOV X0, D0
        }
        Ok(())
    }

    fn emit_jit_c_handle_method(
        &mut self,
        sym: &str,
        recv_var: &str,
        args: &[CallArg],
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined JIT handle `{}`", recv_var))?;
        if args.is_empty() {
            self.emit_load_slot(slot);
        } else {
            self.emit_load_slot(slot);
            self.emit(0xf81f_0fe0); // STR X0 (handle), [SP, #-16]!
            for a in args {
                self.emit_expr(&a.expr)?;
                self.emit(0xf81f_0fe0);
            }
            let total = 1 + args.len();
            for ri in (0..total).rev() {
                self.emit(0xf841_07e0 | (ri as u32));
            }
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    pub(super) fn emit_jit_runtime_method(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
    ) -> Result<(), String> {
        let exprs: Vec<&Expr> = args.iter().map(|a| &a.expr).collect();
        match (receiver, method) {
            ("Vec", "new") | ("Vec", "new_f64") | ("Vec", "new_str") => {
                self.emit_jit_c_call("axiom_vec_new", &[])
            }
            ("Map", "new") => self.emit_jit_c_call("axiom_map_new", &[]),
            ("Map", "new_str") | ("StrMap", "new") => self.emit_jit_c_call("axiom_smap_new", &[]),
            (r, "new") if r.starts_with("Map<str,") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_smap_new", &[])
            }
            (r, "new") if r.starts_with("Map<") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_map_new", &[])
            }
            ("Channel", "new") => self.emit_jit_c_call("axiom_chan_new", &[]),
            (r, "new") if r.starts_with("Channel<") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_chan_new", &[])
            }
            ("Ctx", "alloc") => self.emit_jit_c_call("axiom_ctx_alloc", &exprs),
            ("Ctx", "set") => self.emit_jit_c_call("axiom_ctx_set", &exprs),
            ("Ctx", "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr") => {
                self.emit_jit_c_call("axiom_ctx_get", &exprs)
            }
            ("Ctx", "free") => self.emit_jit_c_call("axiom_ctx_free", &exprs),
            ("Task", "join_all") => self.emit_jit_c_call("axiom_spawn_wait_all", &[]),
            ("Task", "spawn") => {
                let Some((addr, _)) =
                    crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_spawn_task")
                else {
                    return Err("unknown JIT symbol `axiom_spawn_task`".into());
                };
                let fn_name = match args.first().map(|a| &a.expr) {
                    Some(Expr::Var(n, _)) => n.clone(),
                    _ => return Err("Task.spawn expects worker fn name in --jit".into()),
                };
                let patch_site = self.words.len();
                self.fn_addr_patches.push((patch_site, fn_name));
                self.emit(0xd503_201f); // NOP -> ADR X0, fn_name
                self.emit(0xf81f_0fe0); // push worker fn ptr
                self.emit_expr(&args[1].expr)?;
                self.emit(0xf81f_0fe0); // push ctx ptr
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit(0xf841_07e0); // LDR X0, [SP], #16
                self.emit_imm64_reg(16, addr);
                self.emit(0xd63f_0200); // BLR X16
                Ok(())
            }
            ("Net", "http_serve") => self.emit_jit_c_call("axiom_net_http_serve_bg", &exprs),
            ("Net", "http_get") => self.emit_jit_c_call("axiom_net_http_get", &exprs),
            ("Net", "http_post") => self.emit_jit_c_call("axiom_net_http_post", &exprs),
            ("Tensor", "zeros") => self.emit_jit_c_call("axiom_tensor_zeros", &exprs),
            ("Tensor", "fill") if exprs.len() == 3 => {
                self.emit_jit_c_call_f64_last("axiom_tensor_fill", &exprs[0..2], exprs[2])
            }
            ("Tensor", "arange") => self.emit_jit_c_call("axiom_tensor_arange", &exprs),
            ("Tensor", "load_gguf") => self.emit_jit_c_call("axiom_tensor_load_gguf", &exprs),
            ("KvCache", "new") => self.emit_jit_c_call("axiom_kv_new", &exprs),
            ("HttpRouter", "new") => self.emit_jit_c_call("axiom_http_router_new", &[]),
            ("Gguf", "new") => self.emit_jit_c_call("axiom_gguf_new", &[]),
            ("Gguf", "open") => self.emit_jit_c_call("axiom_gguf_open", &exprs),
            ("Arena", "freed_bytes") => self.emit_jit_c_call("axiom_arena_freed_bytes", &[]),
            ("Mem", "live_allocs") => self.emit_jit_c_call("axiom_mem_live_allocs", &[]),
            ("Mem", "freed_allocs") => self.emit_jit_c_call("axiom_mem_freed_allocs", &[]),
            ("Tokenizer", "new") => self.emit_jit_c_call("axiom_tokenizer_new", &[]),
            ("Gpu", "matmul_f32") => self.emit_jit_c_call("axiom_gpu_matmul_f32", &exprs),
            ("Gpu", "matmul_f16") => self.emit_jit_c_call("axiom_gpu_matmul_f16", &exprs),
            ("Gpu", "matmul_f16_relu") => self.emit_jit_c_call("axiom_gpu_matmul_f16_relu", &exprs),
            ("Gpu", "matmul_f16_gelu") => self.emit_jit_c_call("axiom_gpu_matmul_f16_gelu", &exprs),
            ("Gpu", "rmsnorm") => self.emit_jit_c_call("axiom_gpu_rmsnorm", &exprs),
            ("Gpu", "mlp_f16") => self.emit_jit_c_call("axiom_gpu_mlp_f16", &exprs),
            ("Gpu", "softmax") => self.emit_jit_c_call("axiom_gpu_softmax", &exprs),
            ("Gpu", "flash_attention_f16") => {
                self.emit_jit_c_call("axiom_gpu_flash_attention_f16", &exprs)
            }
            ("Gpu", "transformer_block_f16") => {
                self.emit_jit_c_call("axiom_gpu_transformer_block_f16", &exprs)
            }
            ("Gpu", "gemv_q4_f16") => self.emit_jit_c_call("axiom_gpu_gemv_q4_f16", &exprs),
            ("Str", "len") => self.emit_jit_c_call("axiom_str_len", &exprs),
            ("Str", "eq") => self.emit_jit_c_call("axiom_str_eq", &exprs),
            ("Str", "contains") => self.emit_jit_c_call("axiom_str_contains", &exprs),
            ("Str", "concat") => self.emit_jit_c_call("axiom_str_concat", &exprs),
            ("Str", "to_u64") => self.emit_jit_c_call("axiom_str_to_u64", &exprs),
            ("Str", "slice") => self.emit_jit_c_call("axiom_str_slice", &exprs),
            ("Str", "trim") => self.emit_jit_c_call("axiom_str_trim", &exprs),
            ("Str", "starts_with") => self.emit_jit_c_call("axiom_str_starts_with", &exprs),
            ("Str", "ends_with") => self.emit_jit_c_call("axiom_str_ends_with", &exprs),
            ("Str", "replace") => self.emit_jit_c_call("axiom_str_replace", &exprs),
            ("Time", "now_ms") => self.emit_jit_c_call("axiom_time_now_ms", &exprs),
            ("Time", "now_ns") => self.emit_jit_c_call("axiom_time_now_ns", &exprs),
            ("Fs", "read_text") => self.emit_jit_c_call("axiom_fs_read_text", &exprs),
            ("Fs", "write_text") => self.emit_jit_c_call("axiom_fs_write_text", &exprs),
            ("Json", "parse") => self.emit_jit_c_call("axiom_json_parse", &exprs),
            ("Json", "get_u64") => self.emit_jit_c_call("axiom_json_get_u64", &exprs),
            ("Json", "get_str") => self.emit_jit_c_call("axiom_json_get_str", &exprs),
            (r, m) if self.vec_vars.contains(r) || self.vec_str_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "get_unchecked" => "axiom_vec_get_unchecked",
                    "set" => "axiom_vec_set",
                    "set_unchecked" => "axiom_vec_set_unchecked",
                    "len" => "axiom_vec_len",
                    "pop" => "axiom_vec_pop",
                    "sum" => "axiom_vec_sum",
                    "__drop" => "axiom_vec_drop",
                    _ => return Err(format!("unknown Vec method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.vec_f64_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "get_unchecked" => "axiom_vec_get_unchecked",
                    "set" => "axiom_vec_set",
                    "set_unchecked" => "axiom_vec_set_unchecked",
                    "len" => "axiom_vec_len",
                    "sum" => "axiom_vec_sum_f64",
                    "__drop" => "axiom_vec_drop",
                    _ => return Err(format!("unknown Vec<f64> method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.map_vars.contains(r) => {
                let sym = match m {
                    "set" => "axiom_map_set",
                    "get" => "axiom_map_get",
                    "has" => "axiom_map_has",
                    "len" => "axiom_map_len",
                    "remove" => "axiom_map_remove",
                    "__drop" => "axiom_map_drop",
                    _ => return Err(format!("unknown Map method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.smap_vars.contains(r) => {
                let sym = match m {
                    "set" => "axiom_smap_set",
                    "get" => "axiom_smap_get",
                    "has" => "axiom_smap_has",
                    "len" => "axiom_smap_len",
                    "remove" => "axiom_smap_remove",
                    "__drop" => "axiom_smap_drop",
                    _ => return Err(format!("unknown Map<str,V> method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.chan_vars.contains(r) => {
                let sym = match m {
                    "send" => "axiom_chan_send",
                    "recv" => "axiom_chan_recv",
                    "len" => "axiom_chan_len",
                    "__retain" => "axiom_chan_retain",
                    "__drop" => "axiom_chan_drop",
                    _ => return Err(format!("unknown Channel method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.tensor_vars.contains(r) => match m {
                "set" if args.len() == 3 => self.emit_jit_c_handle_method_f64_last(
                    "axiom_tensor_set",
                    r,
                    &args[0..2],
                    &args[2],
                ),
                "sgd_step" if args.len() == 2 => self.emit_jit_c_handle_method_f64_last(
                    "axiom_tensor_sgd_step",
                    r,
                    &args[0..1],
                    &args[1],
                ),
                _ => {
                    let sym = match m {
                        "rows" => "axiom_tensor_rows",
                        "cols" => "axiom_tensor_cols",
                        "get" => "axiom_tensor_get",
                        "sum" => "axiom_tensor_sum",
                        "add" => "axiom_tensor_add",
                        "matmul" => "axiom_tensor_matmul",
                        "gelu" => "axiom_tensor_gelu",
                        "softmax" => "axiom_tensor_softmax",
                        "rmsnorm" => "axiom_tensor_rmsnorm",
                        "mse_loss" => "axiom_tensor_mse_loss",
                        "backward_mse" => "axiom_tensor_backward_mse",
                        "linear_backward_w" => "axiom_tensor_linear_backward_w",
                        "save_gguf" => "axiom_tensor_save_gguf",
                        "quantize_q4" => "axiom_tensor_quantize_q4",
                        "matmul_q4" => "axiom_tensor_matmul_q4",
                        "transpose" => "axiom_tensor_transpose",
                        "silu" => "axiom_tensor_silu",
                        "rope" => "axiom_tensor_rope",
                        "argmax" => "axiom_tensor_argmax",
                        "__drop" => "axiom_tensor_drop",
                        _ => return Err(format!("unknown Tensor method `{}.{}` in --jit", r, m)),
                    };
                    self.emit_jit_c_handle_method(sym, r, args)
                }
            },
            (r, m) if self.kv_vars.contains(r) => {
                let sym = match m {
                    "append" => "axiom_kv_append",
                    "len" => "axiom_kv_len",
                    "attend" => "axiom_kv_attend",
                    "__drop" => "axiom_kv_drop",
                    _ => return Err(format!("unknown KvCache method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.router_vars.contains(r) => {
                if m == "route_fn" {
                    let Some((addr, _)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(
                        "axiom_http_router_route_fn",
                    ) else {
                        return Err("unknown JIT symbol `axiom_http_router_route_fn`".into());
                    };
                    let fn_name =
                        match args.get(2).map(|a| &a.expr) {
                            Some(Expr::Var(n, _)) => n.clone(),
                            _ => return Err(
                                "HttpRouter.route_fn expects a function name as 3rd arg in --jit"
                                    .into(),
                            ),
                        };
                    let (slot, _) = self
                        .lookup_var(r)
                        .ok_or_else(|| format!("undefined JIT handle `{}`", r))?;
                    self.emit_load_slot(slot);
                    self.emit(0xf81f_0fe0); // push router handle
                    self.emit_expr(&args[0].expr)?;
                    self.emit(0xf81f_0fe0); // push method
                    self.emit_expr(&args[1].expr)?;
                    self.emit(0xf81f_0fe0); // push path
                                            // Emit placeholder patched in finalize_code to `ADR X0, <fn_name>`
                    let patch_site = self.words.len();
                    self.fn_addr_patches.push((patch_site, fn_name));
                    self.emit(0xd503_201f); // NOP -> ADR X0, fn_name
                    self.emit(0xf81f_0fe0); // push fn ptr
                    for ri in (0..4).rev() {
                        self.emit(0xf841_07e0 | (ri as u32));
                    }
                    self.emit_imm64_reg(16, addr);
                    self.emit(0xd63f_0200); // BLR X16
                    return Ok(());
                }
                let sym = match m {
                    "route" => "axiom_http_router_route",
                    "route_method" => "axiom_http_router_route_method",
                    "serve" => "axiom_http_router_serve",
                    "serve_async" => "axiom_http_router_serve_async",
                    "__drop" => "axiom_http_router_drop",
                    _ => return Err(format!("unknown HttpRouter method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.gguf_vars.contains(r) => {
                let sym = match m {
                    "add_tensor" => "axiom_gguf_add_tensor",
                    "add_q4_tensor" => "axiom_gguf_add_q4_tensor",
                    "set_meta_u64" => "axiom_gguf_set_meta_u64",
                    "get_meta_u64" => "axiom_gguf_get_meta_u64",
                    "save" => "axiom_gguf_save",
                    "count" => "axiom_gguf_count",
                    "get_tensor" => "axiom_gguf_get_tensor",
                    "__drop" => "axiom_gguf_drop",
                    _ => return Err(format!("unknown Gguf method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.jdoc_vars.contains(r) => {
                let sym = match m {
                    "is_valid" => "axiom_json_doc_is_valid",
                    "len" => "axiom_json_doc_len",
                    "has" => "axiom_json_doc_has",
                    "get_u64" => "axiom_json_doc_get_u64",
                    "get_str" => "axiom_json_doc_get_str",
                    "get_bool" => "axiom_json_doc_get_bool",
                    "__drop" => "axiom_json_doc_drop",
                    _ => return Err(format!("unknown JsonDoc method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.tok_vars.contains(r) => {
                let sym = match m {
                    "add_token" => "axiom_tokenizer_add_token",
                    "vocab_size" => "axiom_tokenizer_vocab_size",
                    "encode" => "axiom_tokenizer_encode",
                    "decode" => "axiom_tokenizer_decode",
                    "__drop" => "axiom_tokenizer_drop",
                    _ => return Err(format!("unknown Tokenizer method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            _ => Err(format!(
                "`--jit` ARM64 backend does not support method `{}.{}` — use default `axiom build`",
                receiver, method
            )),
        }
    }
}
