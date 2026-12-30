# HTTP values without sockets

A pure module can inspect a request and build a response using strings.
The caller supplies the complete request and owns transport and framing.

```axiom
pure module echo

fn reply(raw: str) -> str uses {} {
    if !Http.valid_request_line(raw) {
        return Http.response("400 Bad Request", "text/plain", "");
    }
    Http.response("200 OK", "text/plain", Http.parse_body(raw))
}
```

`Http.valid_request_line` checks only the first line. It requires a nonempty
HTTP token for the method, one space, a nonempty target of visible ASCII
bytes (33–126), one space, and `HTTP/1.0` or `HTTP/1.1` followed by CRLF.
It leaves URI syntax, headers, body lengths and transfer coding to the caller.
The extractors remain permissive and can be used independently.

- `parse_method`, `parse_target` and `parse_path` read the request line.
  The target retains the query and the path drops it.
- `parse_query(raw_or_target, key)` returns the first matching raw value
  from an ampersand-separated query. It performs no URL decoding.
- `parse_header(raw, name)` matches names case-insensitively in ASCII,
  trims the value and stops at the first blank line.
- `parse_body(raw)` returns everything after the first CRLF CRLF or LF LF,
  including any later separators. Missing and empty values both yield `""`.
- `match_route(pattern, path)` and `route_param(pattern, path, name)`
  match whole paths, skipping repeated slashes and ignoring the query.
  A segment such as `:id` captures one nonempty segment.
- `response(status, content_type, body)` builds an HTTP/1.1 string with
  the byte length of the body and `Connection: close`. Supply trusted
  single-line status and content type strings. The builder inserts them
  verbatim.

Keep `HttpRouter` in an ordinary module. It owns the native router handle,
registers routes and requires `Net` to serve. Pure helpers need no router.
