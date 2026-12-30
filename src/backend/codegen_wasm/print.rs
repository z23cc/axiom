//! `Console.print`: one call writes one line, with a space between the values, in the same text as
//! the interpreter.

use super::collections::{RtHelper, WasmRtHelpers};
use super::{write_i64_sleb, write_u32_leb, WasmMemPool};
use crate::ast::*;
use crate::opt::shorthand::{each_expr, each_part, Part};
use crate::opt::ssa::{SsaFn, SsaOp, SsaType};
use std::collections::BTreeMap;

/// Address of the word that holds the `StrBuf` of the line. Below it is the scratch of WASI calls.
pub(super) const LINE_SLOT: i32 = 64;
/// Address of the word that holds the `Vec` that `f64_text` calculates in.
pub(super) const LIMBS_SLOT: i32 = 72;

/// No identifier has a `#`, so these names cannot meet a name of the program.
pub(super) const F64_TEXT: &str = "f64_text#";
pub(super) const PRINT_MAIN: &str = "print_main#";

/// Adds the functions of `print.ax`, and for WASI the one that prints the result of `main`.
pub(super) fn add_print_functions(m: &mut Module, is_wasi: bool) -> Result<(), String> {
    let mut source = format!("module print\n{}", include_str!("print.ax"));
    if is_wasi {
        source.push_str("fn print_main() uses {Console} { Console.print(main()); }\n");
    }
    let module = crate::frontend::parser::parse_module(&source).map_err(|e| format!("{e:?}"))?;
    for mut item in module.items {
        if let Item::Fn(f) = &mut item {
            f.name.push('#');
            rename_calls(Part::Block(&mut f.body));
        }
        m.items.push(item);
    }
    Ok(())
}

/// Removes the function that prints the result of `main` if that is `()`. `m` must be specialized,
/// because an alias hides the type before that.
pub(super) fn keep_unit_main_silent(m: &mut Module) {
    let silent = m.items.iter().any(|item| {
        matches!(item, Item::Fn(f)
            if f.name == "main" && SsaType::from_type_expr(&f.ret_ty) == SsaType::Unit)
    });
    if silent {
        m.items
            .retain(|item| !matches!(item, Item::Fn(f) if f.name == PRINT_MAIN));
    }
}

fn rename_calls(part: Part<'_>) {
    match part {
        Part::Block(b) => each_expr(b, &mut |e| rename_calls(Part::Expr(e))),
        Part::Expr(e) => {
            if let Expr::Call { callee, .. } = e {
                if callee != "main" {
                    callee.push('#');
                }
            }
            each_part(e, &mut rename_calls);
        }
    }
}

pub(super) fn prints(ssa: &SsaFn) -> bool {
    let mut insts = ssa.blocks.iter().flat_map(|bb| &bb.insts);
    insts.any(|inst| matches!(inst.op, SsaOp::Print { .. }))
}

pub(super) fn prints_f64(ssa: &SsaFn) -> bool {
    let mut floats = Vec::new();
    floats.extend(ssa.params.iter().map(|(_, ty, id)| (ty, *id)));
    for bb in &ssa.blocks {
        floats.extend(bb.phis.iter().map(|phi| (&phi.ty, phi.id)));
        floats.extend(bb.insts.iter().map(|inst| (&inst.ty, inst.id)));
    }
    floats.retain(|(ty, _)| **ty == SsaType::F64);
    let mut insts = ssa.blocks.iter().flat_map(|bb| &bb.insts);
    insts.any(|inst| match &inst.op {
        SsaOp::Print { args } => args.iter().any(|v| floats.iter().any(|(_, id)| id == v)),
        _ => false,
    })
}

/// `values` holds the type and the Wasm local of each value. `line` is an i64 scratch local, and
/// `end` is the helper that gives the line to the host.
pub(super) fn emit_print(
    values: &[(&SsaType, u32)],
    line: u32,
    end: RtHelper,
    fn_indices: &BTreeMap<String, u32>,
    helpers: &mut WasmRtHelpers,
    mem_pool: &mut WasmMemPool,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let mut p = Printer {
        line,
        helpers,
        mem_pool,
        out,
    };
    p.call(RtHelper::PrintBegin);
    p.local(0x21, line);
    for (i, &(ty, value)) in values.iter().enumerate() {
        if i > 0 {
            p.byte(b' ');
        }
        match ty {
            SsaType::Str => {
                p.local(0x20, line);
                p.local(0x20, value);
                p.call(RtHelper::StrBufPushStr);
            }
            SsaType::Bool => {
                p.local(0x20, line);
                p.text("true");
                p.text("false");
                p.local(0x20, value);
                p.out.push(0x1B); // select
                p.call(RtHelper::StrBufPushStr);
            }
            SsaType::Unit => p.word("()"),
            SsaType::U64 => {
                p.local(0x20, line);
                p.local(0x20, value);
                p.call(RtHelper::StrBufPushU64);
            }
            SsaType::I64 => {
                p.negative(value);
                p.out.extend([0x04, 0x40]); // if
                p.byte(b'-');
                p.out.push(0x0B);
                p.local(0x20, line);
                p.int(0);
                p.local(0x20, value);
                p.out.push(0x7D); // i64.sub
                p.local(0x20, value);
                p.negative(value);
                p.out.push(0x1B); // select
                p.call(RtHelper::StrBufPushU64);
            }
            SsaType::F64 => {
                p.local(0x20, value);
                p.out.push(0xBD); // i64.reinterpret_f64
                p.int(LINE_SLOT.into());
                p.int(LIMBS_SLOT.into());
                p.out.push(0x10);
                let callee = fn_indices.get(F64_TEXT);
                write_u32_leb(p.out, *callee.ok_or("the f64 formatter is missing")?);
                p.out.push(0x1A); // drop unit
            }
            SsaType::Agg(TypeExpr::Key(table)) => {
                p.word(&format!("Key<{table}>#"));
                p.local(0x20, line);
                p.local(0x20, value);
                p.call(RtHelper::StrBufPushU64);
            }
            SsaType::Agg(_) | SsaType::Ptr(_) => {
                return Err(
                    "`Console.print` of a struct, enum or collection is not available on Wasm"
                        .into(),
                )
            }
        }
    }
    p.local(0x20, line);
    p.call(end);
    Ok(())
}

struct Printer<'a> {
    line: u32,
    helpers: &'a mut WasmRtHelpers,
    mem_pool: &'a mut WasmMemPool,
    out: &'a mut Vec<u8>,
}

impl Printer<'_> {
    fn call(&mut self, helper: RtHelper) {
        self.out.push(0x10);
        write_u32_leb(self.out, self.helpers.require(helper, self.mem_pool));
    }

    fn local(&mut self, opcode: u8, local: u32) {
        self.out.push(opcode);
        write_u32_leb(self.out, local);
    }

    fn int(&mut self, n: i64) {
        self.out.push(0x42);
        write_i64_sleb(self.out, n);
    }

    fn text(&mut self, s: &str) {
        let addr = self.mem_pool.intern_str(s);
        self.int(addr.into());
    }

    fn word(&mut self, s: &str) {
        self.local(0x20, self.line);
        self.text(s);
        self.call(RtHelper::StrBufPushStr);
    }

    fn byte(&mut self, b: u8) {
        self.local(0x20, self.line);
        self.int(b.into());
        self.call(RtHelper::StrBufPushByte);
    }

    fn negative(&mut self, value: u32) {
        self.local(0x20, value);
        self.int(0);
        self.out.push(0x53); // i64.lt_s
    }
}
