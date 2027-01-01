//! Validation of a finished module, after the algorithm in the appendix of the WebAssembly
//! specification. It knows only the sections and instructions that this backend uses. Everything
//! else is an error, so that a new instruction gets its typing rule here first.

use super::{VAL_F64, VAL_I32, VAL_I64, WASM_PAGE};
use std::collections::BTreeSet;

const V128: u8 = 0x7B;
const VOID: u8 = 0x40;
/// The limit that the engines share.
const MAX_LOCALS: usize = 50_000;

pub(super) fn validate_module(wasm: &[u8]) -> Result<(), String> {
    let mut r = Reader {
        bytes: wasm,
        pos: 0,
    };
    if r.take(8)? != b"\0asm\x01\0\0\0" {
        return Err("bad header".into());
    }
    let mut m = Module::default();
    let mut last = 0;
    while !r.at_end() {
        let id = r.byte()?;
        if id <= last {
            return Err(format!("section {id} after section {last}"));
        }
        last = id;
        let size = r.u32()? as usize;
        let mut section = Reader {
            bytes: r.take(size)?,
            pos: 0,
        };
        m.section(id, &mut section)
            .map_err(|e| format!("section {id}: {e}"))?;
        if !section.at_end() {
            return Err(format!("section {id} has bytes after its last entry"));
        }
    }
    if m.bodies != m.funcs.len() - m.imported {
        return Err("a function has no body".into());
    }
    Ok(())
}

#[derive(Clone, Default)]
struct FuncType {
    params: Vec<u8>,
    results: Vec<u8>,
}

#[derive(Default)]
struct Module {
    types: Vec<FuncType>,
    funcs: Vec<usize>,
    imported: usize,
    bodies: usize,
    memory_pages: Option<u32>,
    globals: Vec<(u8, bool)>,
}

impl Module {
    fn section(&mut self, id: u8, r: &mut Reader) -> Result<(), String> {
        let count = r.u32()?;
        if id == 10 && count as usize != self.funcs.len() - self.imported {
            return Err(format!("{count} bodies for the declared functions"));
        }
        let mut exports = BTreeSet::new();
        for nth in 0..count {
            match id {
                1 => {
                    if r.byte()? != 0x60 {
                        return Err("not a function type".into());
                    }
                    let ty = FuncType {
                        params: r.val_types()?,
                        results: r.val_types()?,
                    };
                    self.types.push(ty);
                }
                2 => {
                    r.name()?;
                    r.name()?;
                    if r.byte()? != 0 {
                        return Err("only functions are imported".into());
                    }
                    self.declare_func(r)?;
                    self.imported += 1;
                }
                3 => self.declare_func(r)?,
                5 => {
                    if nth > 0 || r.byte()? != 0 {
                        return Err("expected one memory with a minimum only".into());
                    }
                    let pages = r.u32()?;
                    if pages > 65536 {
                        return Err(format!("{pages} pages of memory"));
                    }
                    self.memory_pages = Some(pages);
                }
                6 => {
                    let ty = r.val_type()?;
                    let mutable = match r.byte()? {
                        0 => false,
                        1 => true,
                        _ => return Err("bad mutability".into()),
                    };
                    if ty != VAL_I32 {
                        return Err("only i32 globals are used".into());
                    }
                    r.i32_const_expr()?;
                    self.globals.push((ty, mutable));
                }
                7 => {
                    let name = r.name()?;
                    let limit = match r.byte()? {
                        0 => self.funcs.len(),
                        2 => usize::from(self.memory_pages.is_some()),
                        3 => self.globals.len(),
                        kind => return Err(format!("export `{name}` has kind {kind}")),
                    };
                    if r.u32()? as usize >= limit {
                        return Err(format!("export `{name}` names nothing"));
                    }
                    if !exports.insert(name) {
                        return Err(format!("two exports have the name `{name}`"));
                    }
                }
                10 => {
                    let size = r.u32()? as usize;
                    let func = self.imported + self.bodies;
                    let mut body = Reader {
                        bytes: r.take(size)?,
                        pos: 0,
                    };
                    Body::check(self, &self.types[self.funcs[func]], &mut body)
                        .map_err(|e| format!("function {func} at byte {}: {e}", body.pos))?;
                    self.bodies += 1;
                }
                11 => {
                    if r.u32()? != 0 {
                        return Err("only active data segments are used".into());
                    }
                    let start = r.i32_const_expr()? as u32 as u64;
                    let len = r.u32()? as usize;
                    r.take(len)?;
                    let pages = self.memory_pages.ok_or("there is no memory")? as u64;
                    if start + len as u64 > pages * WASM_PAGE as u64 {
                        return Err(format!("{len} bytes of data do not fit {pages} pages"));
                    }
                }
                _ => return Err("not used by this backend".into()),
            }
        }
        Ok(())
    }

    fn declare_func(&mut self, r: &mut Reader) -> Result<(), String> {
        let ty = r.u32()? as usize;
        if ty >= self.types.len() {
            return Err(format!("no type {ty}"));
        }
        self.funcs.push(ty);
        Ok(())
    }
}

struct Frame {
    opcode: u8,
    result: Vec<u8>,
    height: usize,
    unreachable: bool,
}

struct Body<'a> {
    module: &'a Module,
    locals: Vec<u8>,
    /// `None` is a value of any type, in code that is never reached.
    stack: Vec<Option<u8>>,
    frames: Vec<Frame>,
}

impl Body<'_> {
    fn check(module: &Module, ty: &FuncType, r: &mut Reader) -> Result<(), String> {
        let mut locals = ty.params.clone();
        for _ in 0..r.u32()? {
            let n = r.u32()? as usize;
            let ty = r.val_type()?;
            if locals.len() + n > MAX_LOCALS {
                return Err("too many locals".into());
            }
            locals.resize(locals.len() + n, ty);
        }
        let mut body = Body {
            module,
            locals,
            stack: Vec::new(),
            frames: Vec::new(),
        };
        body.enter(0, ty.results.clone());
        while !body.frames.is_empty() {
            let opcode = r.byte()?;
            body.instruction(opcode, r)
                .map_err(|e| format!("opcode {opcode:#04x}: {e}"))?;
        }
        if !r.at_end() {
            return Err("code after the end of the function".into());
        }
        Ok(())
    }

    fn enter(&mut self, opcode: u8, result: Vec<u8>) {
        self.frames.push(Frame {
            opcode,
            result,
            height: self.stack.len(),
            unreachable: false,
        });
    }

    fn leave(&mut self) -> Result<Frame, String> {
        let result = self.top().result.clone();
        self.pop_all(&result)?;
        let frame = self.frames.pop().unwrap();
        if self.stack.len() != frame.height {
            return Err("values are left on the stack".into());
        }
        Ok(frame)
    }

    fn top(&mut self) -> &mut Frame {
        self.frames
            .last_mut()
            .expect("the function itself is a frame")
    }

    fn pop(&mut self) -> Result<Option<u8>, String> {
        let (height, unreachable) = (self.top().height, self.top().unreachable);
        if self.stack.len() > height {
            return Ok(self.stack.pop().unwrap());
        }
        match unreachable {
            true => Ok(None),
            false => Err("the stack is empty".into()),
        }
    }

    fn pop_all(&mut self, types: &[u8]) -> Result<(), String> {
        for want in types.iter().rev() {
            match self.pop()? {
                Some(found) if found != *want => {
                    return Err(format!("expected {}, found {}", name(*want), name(found)));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn push_all(&mut self, types: &[u8]) {
        self.stack.extend(types.iter().copied().map(Some));
    }

    fn apply(&mut self, params: &[u8], results: &[u8]) -> Result<(), String> {
        self.pop_all(params)?;
        self.push_all(results);
        Ok(())
    }

    fn never_continues(&mut self) {
        let height = self.top().height;
        self.stack.truncate(height);
        self.top().unreachable = true;
    }

    /// The types that a branch to the frame `depth` levels up carries.
    fn label(&self, depth: u32) -> Result<Vec<u8>, String> {
        let nth = self.frames.len().checked_sub(1 + depth as usize);
        let frame = &self.frames[nth.ok_or("a branch leaves the function")?];
        Ok(match frame.opcode {
            0x03 => Vec::new(),
            _ => frame.result.clone(),
        })
    }

    fn memory(&self, r: &mut Reader, align: u32) -> Result<(), String> {
        if self.module.memory_pages.is_none() {
            return Err("there is no memory".into());
        }
        if r.u32()? > align {
            return Err("the alignment is too large".into());
        }
        r.u32()?;
        Ok(())
    }

    fn instruction(&mut self, opcode: u8, r: &mut Reader) -> Result<(), String> {
        match opcode {
            0x00 => self.never_continues(),
            0x02..=0x04 => {
                let result = match r.byte()? {
                    VOID => Vec::new(),
                    ty => vec![val_type(ty)?],
                };
                if opcode == 0x04 {
                    self.pop_all(&[VAL_I32])?;
                }
                self.enter(opcode, result);
            }
            0x05 => {
                let frame = self.leave()?;
                if frame.opcode != 0x04 {
                    return Err("`else` without `if`".into());
                }
                self.enter(0x05, frame.result);
            }
            0x0B => {
                let frame = self.leave()?;
                if frame.opcode == 0x04 && !frame.result.is_empty() {
                    return Err("an `if` with a value has no `else`".into());
                }
                self.push_all(&frame.result);
            }
            0x0C => {
                let types = self.label(r.u32()?)?;
                self.pop_all(&types)?;
                self.never_continues();
            }
            0x0D => {
                let types = self.label(r.u32()?)?;
                self.pop_all(&[VAL_I32])?;
                self.apply(&types, &types)?;
            }
            0x0F => {
                let types = self.frames[0].result.clone();
                self.pop_all(&types)?;
                self.never_continues();
            }
            0x10 => {
                let func = r.u32()? as usize;
                let ty = self.module.funcs.get(func).ok_or("no such function")?;
                let ty = &self.module.types[*ty];
                self.apply(&ty.params, &ty.results)?;
            }
            0x1A => {
                self.pop()?;
            }
            0x1B => {
                self.pop_all(&[VAL_I32])?;
                let (a, b) = (self.pop()?, self.pop()?);
                if a.is_some() && b.is_some() && a != b || a.or(b) == Some(V128) {
                    return Err("select needs two numbers of one type".into());
                }
                self.stack.push(a.or(b));
            }
            0x20..=0x22 => {
                let local = r.u32()? as usize;
                let ty = [*self.locals.get(local).ok_or("no such local")?];
                if opcode != 0x20 {
                    self.pop_all(&ty)?;
                }
                if opcode != 0x21 {
                    self.push_all(&ty);
                }
            }
            0x23 | 0x24 => {
                let global = r.u32()? as usize;
                let (ty, mutable) = *self.module.globals.get(global).ok_or("no such global")?;
                if opcode == 0x23 {
                    self.push_all(&[ty]);
                } else if mutable {
                    self.pop_all(&[ty])?;
                } else {
                    return Err("the global is constant".into());
                }
            }
            0x28..=0x3E => {
                let (align, ty, is_store) = match opcode {
                    0x28 => (2, VAL_I32, false),
                    0x29 => (3, VAL_I64, false),
                    0x2B => (3, VAL_F64, false),
                    0x2D => (0, VAL_I32, false),
                    0x31 => (0, VAL_I64, false),
                    0x36 => (2, VAL_I32, true),
                    0x37 => (3, VAL_I64, true),
                    0x39 => (3, VAL_F64, true),
                    0x3A => (0, VAL_I32, true),
                    0x3C => (0, VAL_I64, true),
                    _ => return Err("unknown instruction".into()),
                };
                self.memory(r, align)?;
                if is_store {
                    self.pop_all(&[VAL_I32, ty])?;
                } else {
                    self.apply(&[VAL_I32], &[ty])?;
                }
            }
            0x3F | 0x40 => {
                if r.byte()? != 0 || self.module.memory_pages.is_none() {
                    return Err("there is no memory".into());
                }
                let params: &[u8] = if opcode == 0x40 { &[VAL_I32] } else { &[] };
                self.apply(params, &[VAL_I32])?;
            }
            0x41 => {
                r.i32()?;
                self.push_all(&[VAL_I32]);
            }
            0x42 => {
                r.signed(64)?;
                self.push_all(&[VAL_I64]);
            }
            0x44 => {
                r.take(8)?;
                self.push_all(&[VAL_F64]);
            }
            0xFD => self.simd(r)?,
            _ => {
                let (params, result) = numeric(opcode).ok_or("unknown instruction")?;
                self.apply(params, &[result])?;
            }
        }
        Ok(())
    }

    fn simd(&mut self, r: &mut Reader) -> Result<(), String> {
        let op = r.u32()?;
        let lane = |r: &mut Reader| match r.byte()? {
            0 | 1 => Ok(()),
            lane => Err(format!("no lane {lane}")),
        };
        match op {
            0 => {
                self.memory(r, 4)?;
                self.apply(&[VAL_I32], &[V128])
            }
            11 => {
                self.memory(r, 4)?;
                self.pop_all(&[VAL_I32, V128])
            }
            12 => {
                r.take(16)?;
                self.push_all(&[V128]);
                Ok(())
            }
            18 => self.apply(&[VAL_I64], &[V128]),
            20 => self.apply(&[VAL_F64], &[V128]),
            29 => {
                lane(r)?;
                self.apply(&[V128], &[VAL_I64])
            }
            33 => {
                lane(r)?;
                self.apply(&[V128], &[VAL_F64])
            }
            // v128.not
            77 => self.apply(&[V128], &[V128]),
            // v128.bitselect
            82 => self.apply(&[V128; 3], &[V128]),
            // i64x2.shl, shr_s, shr_u
            203..=205 => self.apply(&[V128, VAL_I32], &[V128]),
            // The bitwise, i64x2 and f64x2 operations with two operands.
            78..=81 | 206 | 209 | 213..=219 | 240..=243 => self.apply(&[V128; 2], &[V128]),
            _ => Err(format!("unknown vector instruction {op}")),
        }
    }
}

fn numeric(opcode: u8) -> Option<(&'static [u8], u8)> {
    const I32: u8 = VAL_I32;
    const I64: u8 = VAL_I64;
    const F64: u8 = VAL_F64;
    Some(match opcode {
        0x45 => (&[I32], I32),
        0x46..=0x4F | 0x6A..=0x78 => (&[I32, I32], I32),
        0x50 | 0xA7 => (&[I64], I32),
        0x51..=0x5A => (&[I64, I64], I32),
        0x61..=0x66 => (&[F64, F64], I32),
        0x67..=0x69 => (&[I32], I32),
        0x79..=0x7B => (&[I64], I64),
        0x7C..=0x8A => (&[I64, I64], I64),
        0x99..=0x9F => (&[F64], F64),
        0xA0..=0xA6 => (&[F64, F64], F64),
        0xAC | 0xAD => (&[I32], I64),
        0xB0 | 0xB1 | 0xBD => (&[F64], I64),
        0xB9 | 0xBA | 0xBF => (&[I64], F64),
        _ => return None,
    })
}

fn val_type(byte: u8) -> Result<u8, String> {
    match byte {
        VAL_I32 | VAL_I64 | VAL_F64 | V128 => Ok(byte),
        _ => Err(format!("unknown type {byte:#04x}")),
    }
}

fn name(ty: u8) -> &'static str {
    match ty {
        VAL_I32 => "i32",
        VAL_I64 => "i64",
        VAL_F64 => "f64",
        _ => "v128",
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let rest = &self.bytes[self.pos..];
        let taken = rest.get(..n).ok_or("unexpected end")?;
        self.pos += n;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        let mut value = 0u64;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return u32::try_from(value).map_err(|_| "a number is too large".into());
            }
        }
        Err("a number is too long".into())
    }

    fn signed(&mut self, bits: u32) -> Result<i64, String> {
        let mut value = 0i128;
        for shift in (0..bits).step_by(7) {
            let byte = self.byte()?;
            value |= i128::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                let unused = 127 - shift - 6;
                let value = value << unused >> unused;
                let limit = 1i128 << (bits - 1);
                if value < -limit || value >= limit {
                    return Err("a number is too large".into());
                }
                return Ok(value as i64);
            }
        }
        Err("a number is too long".into())
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.signed(32)? as i32)
    }

    /// `i32.const n; end`
    fn i32_const_expr(&mut self) -> Result<i32, String> {
        if self.byte()? != 0x41 {
            return Err("expected i32.const".into());
        }
        let value = self.i32()?;
        match self.byte()? {
            0x0B => Ok(value),
            _ => Err("expected the end of a constant".into()),
        }
    }

    fn name(&mut self) -> Result<&'a str, String> {
        let len = self.u32()? as usize;
        std::str::from_utf8(self.take(len)?).map_err(|_| "a name is not UTF-8".into())
    }

    fn val_type(&mut self) -> Result<u8, String> {
        val_type(self.byte()?)
    }

    fn val_types(&mut self) -> Result<Vec<u8>, String> {
        (0..self.u32()?).map(|_| self.val_type()).collect()
    }
}
