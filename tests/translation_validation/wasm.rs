use super::smt::Formula;

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.0.split_at_checked(n).ok_or("truncated Wasm")?;
        self.0 = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn index(&mut self) -> Result<usize, String> {
        let mut n = 0u64;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 127) << shift;
            if b < 128 && n <= u32::MAX as u64 {
                return Ok(n as usize);
            }
        }
        Err("invalid u32 LEB".into())
    }

    fn constant(&mut self) -> Result<u64, String> {
        let mut n = 0i128;
        for shift in (0..70).step_by(7) {
            let b = self.byte()?;
            n |= i128::from(b & 127) << shift;
            if b < 128 {
                if b & 64 != 0 {
                    n -= 1i128 << (shift + 7);
                }
                return Ok(i64::try_from(n).map_err(|_| "i64 constant overflow")? as u64);
            }
        }
        Err("invalid i64 LEB".into())
    }

    fn sized(&mut self) -> Result<&'a [u8], String> {
        let len = self.index()?;
        self.take(len)
    }

    fn section(&mut self, id: u8) -> Result<&'a [u8], String> {
        if self.byte()? != id {
            return Err(format!("expected Wasm section {id}"));
        }
        self.sized()
    }
}

// Accept only the scalar backend's single-function layout. Check the actual
// export index, signature and code count rather than relying on emitter metadata.
fn body<'a>(bytes: &'a [u8], name: &str, arity: usize) -> Result<Bytes<'a>, String> {
    let mut module = Bytes(bytes);
    let mut types = vec![
        3,
        0x60,
        0,
        1,
        0x7e,
        0x60,
        2,
        0x7f,
        0x7f,
        0,
        0x60,
        arity as u8,
    ];
    types.extend(std::iter::repeat_n(0x7e, arity));
    types.extend([1, 0x7e]);
    if module.take(8)? != b"\0asm\x01\0\0\0"
        || module.section(1)? != types
        || module.section(2)? != b"\x01\x03env\x09clock_now\0\0"
        || module.section(3)? != [1, 2]
        || module.section(5)? != [1, 0, 1]
    {
        return Err("unsupported Wasm header, signature, imports or memory".into());
    }
    let mut exports = Bytes(module.section(7)?);
    if exports.take(10)? != b"\x02\x06memory\x02\0"
        || exports.sized()? != name.as_bytes()
        || exports.0 != [0, 1]
    {
        return Err("unexpected Wasm exports".into());
    }
    let mut code = Bytes(module.section(10)?);
    if code.index()? != 1 {
        return Err("expected one Wasm function".into());
    }
    let body = code.sized()?;
    if !code.0.is_empty() || !module.0.is_empty() {
        return Err("trailing Wasm bytes".into());
    }
    Ok(Bytes(body))
}

pub fn encode(bytes: &[u8], name: &str, arity: usize) -> Result<String, String> {
    let mut code = body(bytes, name, arity)?;
    let mut locals: Vec<_> = (0..arity).map(|i| format!("x{i}")).collect();
    for _ in 0..code.index()? {
        let n = code.index()?;
        if code.byte()? != 0x7e || n > 4096 - locals.len() {
            return Err("unsupported Wasm locals".into());
        }
        locals.resize(locals.len() + n, "(_ bv0 64)".into());
    }
    let mut smt = Formula::new("dst");
    let mut stack: Vec<String> = Vec::new();
    loop {
        let op = code.byte()?;
        match op {
            0x0b => {
                if !code.0.is_empty() || stack.len() != 1 {
                    return Err("expected a single Wasm result at end".into());
                }
                return Ok(smt.finish(&stack[0]));
            }
            0x20 | 0x21 => {
                let local = locals.get_mut(code.index()?).ok_or("invalid local index")?;
                if op == 0x20 {
                    stack.push(local.clone());
                } else {
                    *local = stack.pop().ok_or("missing local.set value")?;
                }
            }
            0x42 => stack.push(format!("(_ bv{} 64)", code.constant()?)),
            _ => {
                let operator = match op {
                    0x7c => "bvadd",
                    0x7d => "bvsub",
                    0x7e => "bvmul",
                    0x80 => "bvudiv",
                    0x82 => "bvurem",
                    0x83 => "bvand",
                    0x84 => "bvor",
                    0x85 => "bvxor",
                    0x86 => "bvshl",
                    0x87 => "bvashr",
                    0x88 => "bvlshr",
                    _ => return Err(format!("unsupported Wasm opcode 0x{op:02x}")),
                };
                let mut rhs = stack.pop().ok_or("missing right operand")?;
                let lhs = stack.pop().ok_or("missing left operand")?;
                if matches!(op, 0x80 | 0x82) {
                    smt.trap_if_zero(&rhs);
                }
                if matches!(op, 0x86..=0x88) {
                    rhs = format!("(bvand {rhs} (_ bv63 64))");
                }
                stack.push(smt.value(format!("({operator} {lhs} {rhs})")));
            }
        }
    }
}
