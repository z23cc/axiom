//! Translate the canonical ABI to Full-SSA's i64 handles and word-aligned aggregates.
use super::*;
use linear_mem::emit_wasm_memcpy_bytes;

impl Abi {
    pub(in crate::backend) fn flat(&self) -> Vec<u8> {
        match self {
            Self::Bool => vec![VAL_I32],
            Self::Float => vec![VAL_F64],
            Self::Signed | Self::Unsigned => vec![VAL_I64],
            Self::Text | Self::Bytes => vec![VAL_I32; 2],
            Self::Record(_, fields) => fields.iter().flat_map(|(_, t)| t.flat()).collect(),
            Self::Result(ok, err) => {
                let mut flat = vec![VAL_I32];
                flat.extend(ok.flat());
                for (i, t) in err.flat().into_iter().enumerate() {
                    if i + 1 == flat.len() {
                        flat.push(t)
                    } else if flat[i + 1] != t {
                        flat[i + 1] = VAL_I64
                    }
                }
                flat
            }
        }
    }

    // (size, alignment) of canonical memory, including record tail padding.
    fn layout(&self) -> (u32, u32) {
        match self {
            Self::Bool => (1, 1),
            Self::Record(_, fields) => {
                let (mut size, mut align) = (0u32, 1);
                for (_, t) in fields {
                    let (s, a) = t.layout();
                    size = size.next_multiple_of(a) + s;
                    align = align.max(a);
                }
                (size.next_multiple_of(align), align)
            }
            Self::Result(ok, err) => {
                let (s, a) = ok.layout();
                let (t, b) = err.layout();
                let align = a.max(b);
                (align + s.max(t).next_multiple_of(align), align)
            }
            _ => (8, 8),
        }
    }

    // One word per flat slot, including the discriminant and largest payload.
    fn store_param(&self, code: &mut Vec<u8>, ptr: u32, slot: u32, params: &[u8]) {
        match self {
            Self::Record(_, fields) => {
                let mut off = 0;
                for (_, ty) in fields {
                    ty.store_param(code, ptr + off * 8, slot + off, params);
                    off += ty.flat().len() as u32;
                }
            }
            Self::Result(ok, err) => {
                Abi::Bool.store_param(code, ptr, slot, params);
                get(code, slot);
                if params[slot as usize] == VAL_I64 {
                    code.push(0xa7)
                }
                code.extend([4, 0x40]);
                err.store_param(code, ptr + 8, slot + 1, params);
                code.push(5);
                ok.store_param(code, ptr + 8, slot + 1, params);
                code.push(0xb);
            }
            _ => {
                addr(code, ptr);
                get(code, slot);
                match params[slot as usize] {
                    VAL_I32 => code.push(0xad),
                    VAL_F64 => code.push(0xbd),
                    _ => {}
                }
                code.extend([0x37, 3, 0]);
            }
        }
    }

    fn copy_result(&self, code: &mut Vec<u8>, src: u32, offset: u32, dst: u32) {
        match self {
            Self::Record(_, fields) => {
                let mut off = offset;
                let mut out = 0u32;
                for (_, ty) in fields {
                    let (size, align) = ty.layout();
                    out = out.next_multiple_of(align);
                    ty.copy_result(code, src, off, dst + out);
                    off += ty.flat().len() as u32 * 8;
                    out += size;
                }
            }
            Self::Result(ok, err) => {
                Abi::Bool.copy_result(code, src, offset, dst);
                get(code, src);
                code.extend([0x29, 3]);
                write_u32_leb(code, offset);
                code.extend([0x50, 4, 0x40]);
                let payload = dst + self.layout().1;
                ok.copy_result(code, src, offset + 8, payload);
                code.push(5);
                err.copy_result(code, src, offset + 8, payload);
                code.push(0xb);
            }
            _ => {
                addr(code, dst);
                get(code, src);
                code.extend([0x29, 3]);
                write_u32_leb(code, offset);
                if matches!(self, Self::Bool) {
                    code.extend([0x3c, 0, 0])
                } else {
                    code.extend([0x37, 3, 0])
                }
            }
        }
    }
}

fn get(code: &mut Vec<u8>, local: u32) {
    code.push(0x20);
    write_u32_leb(code, local)
}
fn call(code: &mut Vec<u8>, func: u32) {
    code.push(0x10);
    write_u32_leb(code, func)
}
fn addr(code: &mut Vec<u8>, ptr: u32) {
    code.push(0x41);
    write_i64_sleb(code, i64::from(ptr as i32))
}

// No imports or reentrant calls. Scratch remains valid through canonical lifting.
fn reserve(pool: &mut WasmMemPool, size: u32) -> u32 {
    let ptr = pool.heap_base();
    pool.data_bytes
        .resize((ptr - WASM_DATA_BASE + size) as usize, 0);
    ptr
}

pub(super) fn realloc(alloc: u32, free: u32) -> Vec<u8> {
    // Match packed Vec storage. The 8-byte prefix also accommodates str.len,
    // and the trailing 5 bytes leave room for a NUL and word reads.
    let mut code = vec![1, 2, VAL_I32];
    get(&mut code, 3);
    addr(&mut code, u32::MAX - 13);
    code.push(0x4d); // le_u
    code.extend(TRAP_UNLESS);
    get(&mut code, 3);
    code.extend([0x41, 13, 0x6a]);
    call(&mut code, alloc);
    code.extend([0x41, 8, 0x6a]);
    code.extend([0x21, 4]);
    get(&mut code, 0);
    code.extend([4, 0x40]);
    get(&mut code, 1);
    get(&mut code, 3);
    code.push(0x4b);
    code.extend([4, 0x40, 0x20, 3, 0x21, 1, 0xb]);
    emit_wasm_memcpy_bytes(4, 0, 1, 5, &mut code);
    get(&mut code, 0);
    code.extend([0x41, 8, 0x6b]);
    call(&mut code, free);
    code.extend([0xb, 0x20, 4, 0xb]);
    code
}

pub(super) fn adapter(
    sig: &Signature,
    entry: u32,
    pool: &mut WasmMemPool,
    boundary: Option<[u32; 3]>,
    dynamic: Option<[u32; 3]>,
) -> Result<(WasmSignature, Vec<u8>), String> {
    let params: Vec<_> = sig.params.iter().flat_map(Abi::flat).collect();
    if params.len() > 16 {
        return Err("expected at most 16 flattened component parameters".into());
    }
    let tmp = params.len() as u32;
    let mut code = vec![1, 1, VAL_I32];
    let mut borrowed = Vec::new();
    if let Some([from, enter, ..]) = boundary {
        call(&mut code, from);
        call(&mut code, enter)
    }
    let mut slot = 0;
    for ty in &sig.params {
        match ty {
            Abi::Text | Abi::Bytes => {
                let [_, _, vec_new] = dynamic.unwrap();
                borrowed.push(slot);
                if matches!(ty, Abi::Text) {
                    // Empty strings may be lowered without calling realloc.
                    get(&mut code, slot);
                    code.extend([0x41, 4, 0x6b]);
                    addr(&mut code, reserve(pool, 8));
                    get(&mut code, slot);
                    code.extend([0x1b, 0x22, tmp as u8]);
                    get(&mut code, slot + 1);
                    code.extend([0x36, 2, 0]);
                    get(&mut code, tmp);
                    get(&mut code, slot + 1);
                    code.extend([0x6a, 0x41, 0, 0x3a, 0, 4]);
                    get(&mut code, tmp);
                    code.push(0xad);
                } else {
                    // Allocate only the Vec header in this call's scope.
                    let ptr = reserve(pool, 8);
                    addr(&mut code, ptr);
                    call(&mut code, vec_new);
                    code.extend([0xa7, 0x22, tmp as u8, 0xad, 0x37, 3, 0]);
                    for (offset, param) in [(0, slot), (4, slot + 1), (8, slot + 1)] {
                        get(&mut code, tmp);
                        get(&mut code, param);
                        code.extend([0x36, 2, offset]);
                    }
                    addr(&mut code, ptr);
                    code.push(0xad);
                }
            }
            Abi::Record(..) | Abi::Result(..) => {
                let ptr = reserve(pool, ty.flat().len() as u32 * 8);
                ty.store_param(&mut code, ptr, slot, &params);
                addr(&mut code, ptr);
                code.push(0xad);
            }
            _ => get(&mut code, slot),
        }
        slot += ty.flat().len() as u32;
    }
    call(&mut code, entry);
    let mut result = Vec::new();
    match &sig.result {
        None => code.push(0x1a),
        Some(ty @ (Abi::Result(..) | Abi::Record(..))) => {
            // Read the returned frame immediately, before another call can reuse it.
            code.push(0xa7);
            let flat = ty.flat();
            if flat.len() == 1 {
                let t = flat[0];
                code.extend([if t == VAL_F64 { 0x2b } else { 0x29 }, 3, 0]);
                if t == VAL_I32 {
                    code.push(0xa7)
                }
                result.push(t);
            } else {
                let ptr = reserve(pool, ty.layout().0);
                code.extend([0x21, tmp as u8]);
                ty.copy_result(&mut code, tmp, 0, ptr);
                addr(&mut code, ptr);
                result.push(VAL_I32);
            }
        }
        Some(ty) => result = ty.flat(),
    }
    if let Some([_, free, _]) = dynamic {
        for ptr in borrowed {
            get(&mut code, ptr);
            code.extend([4, 0x40]);
            get(&mut code, ptr);
            code.extend([0x41, 8, 0x6b]);
            call(&mut code, free);
            code.push(0xb);
        }
    }
    if let Some([_, _, exit]) = boundary {
        call(&mut code, exit)
    }
    code.push(0xb);
    Ok(((params, result), code))
}
