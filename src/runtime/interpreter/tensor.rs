//! The tensors of a program. The C runtime has them, as it does for a native program.

use super::text::arg_text;
use super::vector::arg_u64;
use super::*;
use crate::backend::jit_rt::*;

fn arg_f64(args: &[Value], nth: usize, default: f64) -> f64 {
    args.get(nth).and_then(Value::as_f64).unwrap_or(default)
}

fn arg_tensor(args: &[Value], nth: usize) -> *mut c_void {
    match args.get(nth) {
        Some(Value::TensorPtr(p)) => *p as *mut c_void,
        _ => std::ptr::null_mut(),
    }
}

impl Interpreter<'_> {
    /// `Tensor.method(args)`, or nothing if `Tensor` has no such method.
    pub(super) fn make_tensor(
        &mut self,
        method: &str,
        args: &[Value],
    ) -> Result<Option<Value>, RuntimeFault> {
        let (rows, cols) = (arg_u64(args, 0), arg_u64(args, 1));
        let world = &mut self.world;
        if matches!(method, "zeros" | "fill" | "arange") {
            world.spend_table(rows, cols)?;
        }
        let tensor = match method {
            "zeros" => world.new_tensor(|| unsafe { axiom_tensor_zeros(rows, cols) }),
            "arange" => world.new_tensor(|| unsafe { axiom_tensor_arange(rows, cols) }),
            "fill" => {
                let n = arg_f64(args, 2, 0.0);
                world.new_tensor(|| unsafe { axiom_tensor_fill(rows, cols, n) })
            }
            "load_gguf" => {
                let path = arg_text(args, 0);
                let load = |path| checked(|| unsafe { axiom_tensor_load_gguf(path) });
                let tensor = world.outside.with_path(&path, load);
                tensor.map(|tensor| world.own_tensor(tensor))
            }
            _ => return Ok(None),
        };
        tensor.map(Some)
    }

    /// `t.method(args)`.
    pub(super) fn call_tensor(
        &mut self,
        t: *mut c_void,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeFault> {
        // SAFETY: the drop pass drops a tensor after its last use.
        let size = |t| unsafe { (axiom_tensor_rows(t), axiom_tensor_cols(t)) };
        let (rows, cols) = size(t);
        let other = arg_tensor(args, 0);
        let (other_rows, other_cols) = size(other);
        let world = &mut self.world;
        if !matches!(method, "rows" | "cols" | "get" | "set") {
            world.spend_table(rows, cols)?;
        }
        match method {
            "matmul" => world.spend_table(rows, other_cols)?,
            "matmul_q4" => world.spend_table(other_rows, rows)?,
            "linear_backward_w" => world.spend_table(cols, other_cols)?,
            _ => {}
        }
        // SAFETY: `t` and `other` are null or tensors, and `path` lives until the end of the call.
        match method {
            "rows" => Ok(Value::U64(rows)),
            "cols" => Ok(Value::U64(cols)),
            "get" => {
                let (r, c) = (arg_u64(args, 0), arg_u64(args, 1));
                Ok(Value::F64(unsafe { axiom_tensor_get(t, r, c) }))
            }
            "set" => {
                let (r, c, n) = (arg_u64(args, 0), arg_u64(args, 1), arg_f64(args, 2, 0.0));
                unsafe { axiom_tensor_set(t, r, c, n) };
                Ok(Value::Unit)
            }
            "sum" => Ok(Value::F64(unsafe { axiom_tensor_sum(t) })),
            "argmax" => Ok(Value::U64(unsafe { axiom_tensor_argmax(t) })),
            "mse_loss" => Ok(Value::F64(unsafe { axiom_tensor_mse_loss(t, other) })),
            "sgd_step" => {
                let rate = arg_f64(args, 1, 0.01);
                unsafe { axiom_tensor_sgd_step(t, other, rate) };
                Ok(Value::Unit)
            }
            "save_gguf" => {
                let path = arg_text(args, 0);
                let save = |path| checked(|| unsafe { axiom_tensor_save_gguf(t, path) });
                let saved = world.outside.with_path(&path, save)?;
                Ok(Value::Bool(saved != 0))
            }
            "rope" => {
                let pos = arg_u64(args, 0);
                world.new_tensor(|| unsafe { axiom_tensor_rope(t, pos) })
            }
            "add" => world.new_tensor(|| unsafe { axiom_tensor_add(t, other) }),
            "matmul" => world.new_tensor(|| unsafe { axiom_tensor_matmul(t, other) }),
            "matmul_q4" => world.new_tensor(|| unsafe { axiom_tensor_matmul_q4(t, other) }),
            "backward_mse" => world.new_tensor(|| unsafe { axiom_tensor_backward_mse(t, other) }),
            "linear_backward_w" => {
                world.new_tensor(|| unsafe { axiom_tensor_linear_backward_w(t, other) })
            }
            "gelu" => world.new_tensor(|| unsafe { axiom_tensor_gelu(t) }),
            "silu" => world.new_tensor(|| unsafe { axiom_tensor_silu(t) }),
            "softmax" => world.new_tensor(|| unsafe { axiom_tensor_softmax(t) }),
            "rmsnorm" => world.new_tensor(|| unsafe { axiom_tensor_rmsnorm(t) }),
            "transpose" => world.new_tensor(|| unsafe { axiom_tensor_transpose(t) }),
            "quantize_q4" => world.new_tensor(|| unsafe { axiom_tensor_quantize_q4(t) }),
            _ => Err(RuntimeFault::RuntimeError(format!(
                "unknown Tensor method '{method}'"
            ))),
        }
    }
}
