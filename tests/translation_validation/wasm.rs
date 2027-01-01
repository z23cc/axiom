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

    fn expect(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.take(bytes.len())? != bytes {
            return Err("unsupported Wasm control flow".into());
        }
        Ok(())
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

#[derive(Clone)]
enum Value {
    Word(String),
    Flag(String),
    Pc,
}

fn word(value: Option<Value>) -> Result<String, String> {
    match value {
        Some(Value::Word(v)) => Ok(v),
        _ => Err("expected i64 operand".into()),
    }
}

pub fn encode(bytes: &[u8], name: &str, arity: usize) -> Result<String, String> {
    let mut code = body(bytes, name, arity)?;
    let mut locals: Vec<_> = (0..arity).map(|i| Value::Word(format!("x{i}"))).collect();
    for _ in 0..code.index()? {
        let n = code.index()?;
        let zero = match code.byte()? {
            0x7e => Value::Word("(_ bv0 64)".into()),
            0x7f => Value::Flag("false".into()),
            _ => return Err("unsupported Wasm local type".into()),
        };
        if n > 4096 - locals.len() {
            return Err("unsupported Wasm locals".into());
        }
        locals.resize(locals.len() + n, zero);
    }
    let mut smt = Formula::new("dst");
    let result = if code.0.first() == Some(&0x41) {
        diamond(&mut code, &mut locals, arity, &mut smt)?
    } else {
        let mut stack = run_until(&mut code, &mut locals, &mut smt, "true", 0x0b)?;
        if stack.len() != 1 {
            return Err("expected a single Wasm result at end".into());
        }
        word(stack.pop())?
    };
    if !code.0.is_empty() {
        return Err("trailing Wasm instructions".into());
    }
    Ok(smt.finish(&result))
}

// The scalar dispatcher checks a concrete pc before every block. Accept only
// 0 -> {1,2} -> 3 -> return, with each transfer branching to the loop header.
fn diamond(
    code: &mut Bytes,
    locals: &mut [Value],
    arity: usize,
    smt: &mut Formula,
) -> Result<String, String> {
    if !matches!(locals.get(arity), Some(Value::Flag(_))) {
        return Err("expected i32 dispatcher local".into());
    }
    locals[arity] = Value::Pc;
    let pc = arity as u8;
    let block = |id| [0x20, pc, 0x41, id, 0x46, 0x04, 0x40];
    code.expect(&[0x41, 0, 0x21, pc, 0x03, 0x40])?;
    code.expect(&block(0))?;
    let stack = run_until(code, locals, smt, "true", 0x04)?;
    let [Value::Flag(cond)] = stack.as_slice() else {
        return Err("expected a single i32 branch condition".into());
    };
    code.expect(&[0x40, 0x41])?;
    let yes = code.byte()?;
    code.expect(&[0x21, pc, 0x0c, 2, 0x05, 0x41])?;
    let no = code.byte()?;
    code.expect(&[0x21, pc, 0x0c, 2, 0x0b, 0x0b])?;
    if !matches!((yes, no), (1, 2) | (2, 1)) {
        return Err("unsupported branch destinations".into());
    }

    let mut left = locals.to_vec();
    let mut right = locals.to_vec();
    let negated = format!("(not {cond})");
    for id in [2, 1] {
        code.expect(&block(id))?;
        let (arm, path) = if id == yes {
            (&mut left, cond)
        } else {
            (&mut right, &negated)
        };
        if !run_until(code, arm, smt, path, 0x41)?.is_empty() {
            return Err("expected empty stack at jump".into());
        }
        code.expect(&[3, 0x21, pc, 0x0c, 1, 0x0b])?;
    }
    code.expect(&block(3))?;
    code.expect(&[0x20])?;
    let result = code.index()?;
    code.expect(&[0x0f, 0x0b, 0x0b, 0x00, 0x0b])?;
    let a = word(left.get(result).cloned())?;
    let b = word(right.get(result).cloned())?;
    Ok(format!("(ite {cond} {a} {b})"))
}

fn run_until(
    code: &mut Bytes,
    locals: &mut [Value],
    smt: &mut Formula,
    path: &str,
    stop: u8,
) -> Result<Vec<Value>, String> {
    let mut stack = Vec::new();
    loop {
        let op = code.byte()?;
        match op {
            _ if op == stop => return Ok(stack),
            0x1b => {
                // Both operands were evaluated before select, including any faults.
                let Some(Value::Flag(test)) = stack.pop() else {
                    return Err("expected i32 select condition".into());
                };
                let no = word(stack.pop())?;
                let yes = word(stack.pop())?;
                stack.push(Value::Word(smt.value(format!("(ite {test} {yes} {no})"))));
            }
            0x20 | 0x21 => {
                let local = locals.get_mut(code.index()?).ok_or("invalid local index")?;
                if matches!(local, Value::Pc) {
                    return Err("unexpected dispatcher local access".into());
                }
                if op == 0x20 {
                    stack.push(local.clone());
                } else {
                    let value = stack.pop().ok_or("missing local.set value")?;
                    if std::mem::discriminant(local) != std::mem::discriminant(&value) {
                        return Err("local.set type mismatch".into());
                    }
                    *local = value;
                }
            }
            0x42 => stack.push(Value::Word(format!("(_ bv{} 64)", code.constant()?))),
            0x45 => {
                let Some(Value::Flag(test)) = stack.pop() else {
                    return Err("expected i32 operand".into());
                };
                stack.push(Value::Flag(format!("(not {test})")));
            }
            // A check is `if unreachable end`.
            0x04 => {
                code.expect(&[0x40, 0x00, 0x0b])?;
                let Some(Value::Flag(test)) = stack.pop() else {
                    return Err("expected i32 condition".into());
                };
                smt.trap_if(path, &test);
            }
            _ => {
                let operator = match op {
                    0x51 => "=",
                    0x52 => "distinct",
                    0x54 => "bvult",
                    0x56 => "bvugt",
                    0x58 => "bvule",
                    0x5a => "bvuge",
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
                let mut rhs = word(stack.pop())?;
                let lhs = word(stack.pop())?;
                if matches!(op, 0x80 | 0x82) {
                    smt.trap_if_zero(path, &rhs);
                }
                if matches!(op, 0x86..=0x88) {
                    rhs = format!("(bvand {rhs} (_ bv63 64))");
                }
                let term = format!("({operator} {lhs} {rhs})");
                stack.push(if op <= 0x5a {
                    Value::Flag(term)
                } else {
                    Value::Word(smt.value(term))
                });
            }
        }
    }
}
