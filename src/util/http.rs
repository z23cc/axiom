//! The part of HTTP/1.1 that the local servers need: one complete request, one reply, close.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

/// The most that the request line and the headers may have.
const HEAD: usize = 64 << 10;
/// The most that a body may have.
const BODY: usize = 16 << 20;
/// How long a client may take to send its request, and to take each part of the reply.
const TIME: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    pub body: String,
}

/// The status line of a request that is refused.
pub type Refusal = &'static str;

const BAD: Refusal = "400 Bad Request";
const TOO_SLOW: Refusal = "408 Request Timeout";
const NO_LENGTH: Refusal = "411 Length Required";
const TOO_LARGE: Refusal = "413 Content Too Large";

impl Request {
    /// The value of a header that may occur once.
    pub fn header(&self, name: &str) -> Result<Option<&str>, Refusal> {
        let mut values = self
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str());
        match (values.next(), values.next()) {
            (value, None) => Ok(value),
            _ => Err(BAD),
        }
    }

    /// Refuses a request that a page of another site makes, also one whose name now has the
    /// address of this machine.
    pub fn from_this_site(&self, port: u16) -> Result<(), Refusal> {
        const FOREIGN: Refusal = "403 Forbidden";
        let host = self.header("Host")?.ok_or(BAD)?;
        let same_host = ["127.0.0.1", "localhost", "[::1]"].iter().any(|name| {
            // A browser leaves out the port 80.
            port == 80 && host.eq_ignore_ascii_case(name)
                || host.eq_ignore_ascii_case(&format!("{name}:{port}"))
        });
        let same_origin = self
            .header("Origin")?
            .is_none_or(|origin| origin.eq_ignore_ascii_case(&format!("http://{host}")));
        if same_host && same_origin {
            Ok(())
        } else {
            Err(FOREIGN)
        }
    }

    fn parse(head: &str) -> Option<Request> {
        let mut lines = head.split("\r\n");
        let mut start = lines.next()?.split(' ');
        let (method, path) = (start.next()?, start.next()?);
        let version = start.next()?;
        if start.next().is_some() || !version.starts_with("HTTP/1.") || !path.starts_with('/') {
            return None;
        }
        let headers = lines.map(|line| {
            let (name, value) = line.split_once(':')?;
            let token = !name.is_empty() && !name.contains(|c: char| c.is_whitespace());
            token.then(|| (name.to_owned(), value.trim().to_owned()))
        });
        Some(Request {
            method: method.to_owned(),
            path: path.to_owned(),
            headers: headers.collect::<Option<_>>()?,
            body: String::new(),
        })
    }

    fn length(&self) -> Result<usize, Refusal> {
        if self.header("Transfer-Encoding")?.is_some() {
            return Err(NO_LENGTH);
        }
        match self.header("Content-Length")? {
            None if self.method == "POST" => Err(NO_LENGTH),
            None => Ok(0),
            Some(n) if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) => Err(BAD),
            Some(n) => match n.parse() {
                Ok(n) if n <= BODY => Ok(n),
                _ => Err(TOO_LARGE),
            },
        }
    }
}

/// Adds what arrives before `end` to `bytes`. Returns false at the end of the input.
fn more(stream: &mut TcpStream, bytes: &mut Vec<u8>, end: Instant) -> Result<bool, Refusal> {
    let left = end.saturating_duration_since(Instant::now());
    // A zero timeout is an error, and here it means the same as a late read.
    stream.set_read_timeout(Some(left)).map_err(|_| TOO_SLOW)?;
    let mut buffer = [0; 1 << 14];
    let n = stream.read(&mut buffer).map_err(|_| TOO_SLOW)?;
    bytes.extend_from_slice(&buffer[..n]);
    Ok(n > 0)
}

/// Reads one complete request. `None` is a connection that closed without one. `admit` sees the
/// request before its body is read.
pub fn read_request(
    stream: &mut TcpStream,
    admit: impl FnOnce(&Request) -> Result<(), Refusal>,
) -> Result<Option<Request>, Refusal> {
    let end = Instant::now() + TIME;
    let _ = stream.set_write_timeout(Some(TIME));
    let mut bytes = Vec::new();
    let mut searched = 0;
    let head = loop {
        let found = bytes[searched..].windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(at) = found {
            break searched + at;
        }
        searched = bytes.len().saturating_sub(3);
        if bytes.len() > HEAD {
            return Err("431 Request Header Fields Too Large");
        }
        if !more(stream, &mut bytes, end)? {
            return if bytes.is_empty() { Ok(None) } else { Err(BAD) };
        }
    };
    let text = std::str::from_utf8(&bytes[..head]).map_err(|_| BAD)?;
    let mut request = Request::parse(text).ok_or(BAD)?;
    admit(&request)?;
    let length = request.length()?;
    let mut body = bytes.split_off(head + 4);
    if body.len() < length && request.header("Expect")?.is_some() {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    while body.len() < length {
        if !more(stream, &mut body, end)? {
            return Err(BAD);
        }
    }
    body.truncate(length);
    request.body = String::from_utf8(body).map_err(|_| BAD)?;
    Ok(Some(request))
}

/// Tells the client why its request is not answered.
pub fn refuse(stream: &mut TcpStream, refusal: Refusal) -> io::Result<()> {
    respond(stream, refusal, "text/plain", refusal.as_bytes())?;
    // A close with unread input can take the reply away from the client.
    stream.shutdown(Shutdown::Write)?;
    let end = Instant::now() + Duration::from_secs(1);
    let mut rest = Vec::new();
    while let Ok(true) = more(stream, &mut rest, end) {
        rest.clear();
    }
    Ok(())
}

/// Sends the only reply of a connection. `status` is like `200 OK`.
pub fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::Request;

    #[test]
    fn only_port_80_can_be_left_out_of_an_address() {
        let found = [
            (80, "localhost", "http://localhost"),
            (80, "localhost:80", "http://localhost:80"),
            (80, "evil.example", "http://evil.example"),
            (80, "localhost", "http://localhost:8080"),
            (8080, "localhost:8080", "http://localhost:8080"),
            (8080, "localhost", "http://localhost"),
            (8080, "localhost:8080", "http://localhost"),
        ]
        .map(|(port, host, origin)| {
            let head = format!("GET / HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}");
            Request::parse(&head).unwrap().from_this_site(port).is_ok()
        });
        assert_eq!(found, [true, true, false, false, true, false, false]);
    }
}
