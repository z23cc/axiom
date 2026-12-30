pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn str_array(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|s| esc(s)).collect();
    format!("[{}]", inner.join(", "))
}

pub fn raw_array(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    // Keep the token intact for large integers and JSON-RPC IDs.
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Object(map) => map.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => n.parse().ok(),
            _ => None,
        }
    }

    pub(crate) fn rpc_id(&self) -> Option<String> {
        match self.get("id")? {
            Self::Null => Some("null".into()),
            Self::String(s) => Some(esc(s)),
            Self::Number(n) => Some(n.clone()),
            _ => None,
        }
    }
}

pub fn get_str(json: &str, key: &str) -> Option<String> {
    Some(parse(json)?.get(key)?.as_str()?.to_owned())
}

/// Parse one complete JSON value, rejecting duplicate names and nesting beyond 128 containers.
pub fn parse(input: &str) -> Option<Value> {
    parse_nested(input, 128)
}

/// Like `parse`, with nesting up to `depth`. The caller needs a stack for it.
pub(crate) fn parse_nested(input: &str, depth: usize) -> Option<Value> {
    let mut parser = Parser(input);
    let value = parser.value(depth)?;
    parser.space();
    parser.0.is_empty().then_some(value)
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn space(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        self.space();
        if self.eat("null") {
            return Some(Value::Null);
        }
        if self.eat("true") {
            return Some(Value::Bool(true));
        }
        if self.eat("false") {
            return Some(Value::Bool(false));
        }
        match self.0.as_bytes().first()? {
            b'"' => self.string().map(Value::String),
            b'-' | b'0'..=b'9' => self.number(),
            b'{' if depth > 0 => {
                let mut map = BTreeMap::new();
                self.container("{", "}", |p| {
                    let key = p.string()?;
                    p.space();
                    if !p.eat(":") {
                        return None;
                    }
                    if map.insert(key, p.value(depth - 1)?).is_some() {
                        return None;
                    }
                    Some(())
                })?;
                Some(Value::Object(map))
            }
            b'[' if depth > 0 => {
                let mut items = Vec::new();
                self.container("[", "]", |p| {
                    items.push(p.value(depth - 1)?);
                    Some(())
                })?;
                Some(Value::Array(items))
            }
            _ => None,
        }
    }

    fn container(
        &mut self,
        open: &str,
        close: &str,
        mut item: impl FnMut(&mut Self) -> Option<()>,
    ) -> Option<()> {
        self.eat(open);
        self.space();
        if self.eat(close) {
            return Some(());
        }
        loop {
            item(self)?;
            self.space();
            if self.eat(close) {
                return Some(());
            }
            if !self.eat(",") {
                return None;
            }
            self.space();
        }
    }

    fn digits(&mut self) -> Option<()> {
        let before = self.0.len();
        self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
        (self.0.len() < before).then_some(())
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.0;
        self.eat("-");
        if !self.eat("0") {
            self.digits()?;
        }
        if self.eat(".") {
            self.digits()?;
        }
        if self.eat("e") || self.eat("E") {
            if !self.eat("+") {
                self.eat("-");
            }
            self.digits()?;
        }
        Some(Value::Number(
            start[..start.len() - self.0.len()].to_owned(),
        ))
    }

    fn hex_quad(&mut self) -> Option<u32> {
        let digits = self.0.get(..4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.0 = &self.0[4..];
        u32::from_str_radix(digits, 16).ok()
    }

    fn unicode(&mut self) -> Option<char> {
        let high = self.hex_quad()?;
        if !(0xd800..=0xdbff).contains(&high) {
            return char::from_u32(high);
        }
        if !self.eat("\\u") {
            return None;
        }
        let low = self.hex_quad()?;
        if !(0xdc00..=0xdfff).contains(&low) {
            return None;
        }
        char::from_u32(0x10000 + ((high - 0xd800) << 10) + low - 0xdc00)
    }

    fn string(&mut self) -> Option<String> {
        if !self.eat("\"") {
            return None;
        }
        let mut out = String::new();
        loop {
            // Each delimiter is ASCII, so both slices end on UTF-8 boundaries.
            let end = self
                .0
                .bytes()
                .position(|b| matches!(b, b'"' | b'\\' | 0..=31))?;
            out.push_str(&self.0[..end]);
            let marker = self.0.as_bytes()[end];
            self.0 = &self.0[end + 1..];
            match marker {
                b'"' => return Some(out),
                b'\\' => {}
                _ => return None,
            }
            let mut chars = self.0.chars();
            let escape = chars.next()?;
            self.0 = chars.as_str();
            out.push(match escape {
                '"' | '\\' | '/' => escape,
                'b' => '\x08',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => self.unicode()?,
                _ => return None,
            });
        }
    }
}
