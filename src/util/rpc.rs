//! JSON-RPC 2.0 as the language server and the MCP server speak it.

use crate::json::{self, esc, Value};
use std::fmt;
use std::io::{self, BufRead, Read};

pub const PARSE_ERROR: i32 = -32700;
pub const INVALID_REQUEST: i32 = -32600;
pub const METHOD_NOT_FOUND: i32 = -32601;
pub const INVALID_PARAMS: i32 = -32602;

/// The bytes of the longest message.
pub const LIMIT: usize = 64 << 20;

/// The result of a request as JSON, or a code and a message.
pub type Answer = Result<String, (i32, String)>;

pub struct Call<'a> {
    pub method: &'a str,
    pub params: &'a Value,
    /// A notification has no id, and nobody reads its answer.
    pub id: Option<String>,
}

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// The next line up to `limit` bytes, or `None` at the end of the input.
pub fn read_line(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut input = reader.take(limit as u64 + 1);
    input.read_until(b'\n', &mut line)?;
    if line.len() > limit {
        return Err(invalid("the message is too long"));
    }
    Ok((!line.is_empty()).then_some(line))
}

/// The next body behind a `Content-Length` header, or `None` at the end of the input.
///
/// After an error nobody knows where the next message starts.
pub fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    const HEAD: usize = 64 << 10;
    let mut length = None;
    let mut room = HEAD;
    loop {
        let Some(line) = read_line(reader, room)? else {
            return match room == HEAD {
                true => Ok(None),
                false => Err(io::ErrorKind::UnexpectedEof.into()),
            };
        };
        room -= line.len();
        let line = std::str::from_utf8(&line).map_err(|_| invalid("a header is not text"))?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("a header has no colon"))?;
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            let digits = value.bytes().all(|b| b.is_ascii_digit());
            let number = value.parse().ok().filter(|_| digits && length.is_none());
            length = Some(number.ok_or_else(|| invalid("the Content-Length is not valid"))?);
        }
    }
    let length: usize = length.ok_or_else(|| invalid("a message has no Content-Length"))?;
    if length > LIMIT {
        return Err(invalid("the message is too long"));
    }
    let mut body = Vec::new();
    reader.take(length as u64).read_to_end(&mut body)?;
    if body.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(body))
}

fn reply(id: &str, answer: Answer) -> String {
    let member = match answer {
        Ok(result) => format!("\"result\":{result}"),
        Err((code, text)) => format!("\"error\":{{\"code\":{code},\"message\":{}}}", esc(&text)),
    };
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},{member}}}")
}

fn one(message: &Value, handle: &mut impl FnMut(&Call) -> Answer) -> Option<String> {
    let id = message.rpc_id();
    let refuse = |text: &str| {
        let id = id.as_deref().unwrap_or("null");
        Some(reply(id, Err((INVALID_REQUEST, text.into()))))
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return refuse("a message needs \"jsonrpc\": \"2.0\"");
    }
    if message.get("id").is_some() && id.is_none() {
        return refuse("an id is a string or a number");
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // The servers ask nothing, so an answer to them has no meaning.
        let answer = message.get("result").or(message.get("error")).is_some();
        return match answer && message.get("method").is_none() {
            true => None,
            false => refuse("a request needs a method"),
        };
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    if matches!(params, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
        return refuse("params is an object or a list");
    }
    let call = Call { method, params, id };
    let answer = handle(&call);
    call.id.map(|id| reply(&id, answer))
}

/// What the client gets for a message or a batch, if it gets anything.
pub fn answer(message: &[u8], mut handle: impl FnMut(&Call) -> Answer) -> Option<String> {
    let text = std::str::from_utf8(message).ok();
    match text.and_then(json::parse) {
        None => Some(reply(
            "null",
            Err((PARSE_ERROR, "the message is not JSON".into())),
        )),
        Some(Value::Array(batch)) if !batch.is_empty() => {
            let replies = batch.iter().filter_map(|m| one(m, &mut handle));
            let replies: Vec<String> = replies.collect();
            (!replies.is_empty()).then(|| format!("[{}]", replies.join(",")))
        }
        Some(message) => one(&message, &mut handle),
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, items: Vec<String>, open: char, close: char| {
            write!(f, "{open}{}{close}", items.join(","))
        };
        match self {
            Self::Null => f.write_str("null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Number(n) => f.write_str(n),
            Self::String(s) => f.write_str(&esc(s)),
            Self::Array(items) => list(f, items.iter().map(Self::to_string).collect(), '[', ']'),
            Self::Object(map) => {
                let members = map.iter().map(|(k, v)| format!("{}:{v}", esc(k)));
                list(f, members.collect(), '{', '}')
            }
        }
    }
}

/// Whether `args` are what the JSON schema `schema` of a tool wants.
pub(crate) fn check_fields(schema: &Value, args: &Value) -> Result<(), String> {
    let Value::Object(given) = args else {
        return Err("the arguments are not an object".into());
    };
    let Some(Value::Object(known)) = schema.get("properties") else {
        return Ok(());
    };
    for (key, value) in given {
        let wanted = known
            .get(key)
            .ok_or_else(|| format!("unknown argument '{key}'"))?;
        check_value(wanted, value).map_err(|e| format!("'{key}' {e}"))?;
    }
    let required = schema.get("required").and_then(Value::as_array);
    let required = required.into_iter().flatten().filter_map(Value::as_str);
    let missing = required.into_iter().find(|key| !given.contains_key(*key));
    if let Some(key) = missing {
        return Err(format!("the argument '{key}' is missing"));
    }
    Ok(())
}

/// Source-based tools also need at least one of their advertised input locations.
pub fn check_arguments(schema: &Value, args: &Value) -> Result<(), String> {
    check_fields(schema, args)?;
    if schema
        .get("properties")
        .and_then(|p| p.get("workspace_root"))
        .is_some()
        && (args.get("session").is_some() || args.get("workspace_root").is_some())
    {
        return Ok(());
    }
    let places = ["source", "file", "root", "entry"];
    let places: Vec<&str> = places
        .into_iter()
        .filter(|p| {
            schema
                .get("properties")
                .and_then(|props| props.get(p))
                .is_some()
        })
        .collect();
    if !places.is_empty() && !places.iter().any(|p| args.get(p).is_some()) {
        return Err(format!("one of '{}' is needed", places.join("', '")));
    }
    Ok(())
}

fn check_value(schema: &Value, value: &Value) -> Result<(), String> {
    let wanted = schema.get("type").and_then(Value::as_str);
    let fits = match wanted.unwrap_or_default() {
        "string" => matches!(value, Value::String(_)),
        "boolean" => matches!(value, Value::Bool(_)),
        "integer" => value.as_u64().is_some(),
        "array" => matches!(value, Value::Array(_)),
        "object" => matches!(value, Value::Object(_)),
        _ => true,
    };
    if !fits {
        let wanted = wanted.unwrap_or_default();
        return Err(match wanted {
            "integer" => "is not a whole number from 0 to 2^64 - 1".into(),
            _ => format!("is not of type {wanted}"),
        });
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        if !choices.contains(value) {
            let choices: Vec<String> = choices.iter().map(Value::to_string).collect();
            return Err(format!("is not one of {}", choices.join(", ")));
        }
    }
    let limit = |key| schema.get(key).and_then(Value::as_u64);
    let size = match value {
        Value::Array(items) => items.len() as u64,
        _ => value.as_u64().unwrap_or_default(),
    };
    let least = limit("minimum").or(limit("minItems")).unwrap_or(0);
    let most = limit("maximum").or(limit("maxItems")).unwrap_or(u64::MAX);
    if size < least || size > most {
        return Err(match most {
            u64::MAX => format!("is less than {least}"),
            _ => format!("is not in the range from {least} to {most}"),
        });
    }
    if let (Some(items), Value::Array(values)) = (schema.get("items"), value) {
        for value in values {
            check_value(items, value).map_err(|e| format!("has an item that {e}"))?;
        }
    }
    Ok(())
}
