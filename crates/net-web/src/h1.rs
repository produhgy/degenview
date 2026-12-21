//! HTTP/1.1 as bytes, for code that speaks it to a socket (ureq writes a request and parses an
//! answer). In the browser there is no socket: the app's `service::net` hands ureq a transport
//! that reads the request it wrote with [`parse_request`], sends it through the relay, and gives
//! ureq the relay's answer back as bytes from [`format_response`]. Pure, so tested natively.

/// A request as written on the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct H1Request {
    pub method: String,
    /// The request target as written: a path and query (`/v1/messages?x=1`), or an absolute URL
    /// (a request to a proxy).
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl H1Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The absolute URL asked for, given the scheme and authority the connection was made to.
    pub fn url(&self, scheme: &str, authority: &str) -> String {
        if self.target.contains("://") {
            self.target.clone()
        } else {
            format!("{scheme}://{authority}{}", self.target)
        }
    }

    /// The headers worth sending on: not those that describe this connection or its framing,
    /// which the relay's own request sets for itself.
    pub fn end_to_end_headers(&self) -> Vec<(&str, &str)> {
        self.headers
            .iter()
            .filter(|(name, _)| {
                !is_hop_header(name) && !name.eq_ignore_ascii_case("accept-encoding")
            })
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect()
    }
}

fn is_hop_header(name: &str) -> bool {
    [
        "host",
        "connection",
        "keep-alive",
        "proxy-connection",
        "transfer-encoding",
        "content-length",
        "te",
        "trailer",
        "upgrade",
        "expect",
    ]
    .iter()
    .any(|hop| name.eq_ignore_ascii_case(hop))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The head or body has not all arrived.
    Incomplete,
    Malformed(&'static str),
}

/// Reads one whole request from `bytes`: its head, and its body framed by `Content-Length` or
/// chunked.
pub fn parse_request(bytes: &[u8]) -> Result<H1Request, ParseError> {
    let head_end = find(bytes, b"\r\n\r\n").ok_or(ParseError::Incomplete)?;
    let head = std::str::from_utf8(&bytes[..head_end])
        .map_err(|_| ParseError::Malformed("head is not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(ParseError::Malformed("no request line"))?;
    let mut parts = request_line.split(' ');
    let method = parts.next().filter(|m| !m.is_empty());
    let target = parts.next().filter(|t| !t.is_empty());
    let (Some(method), Some(target), Some(version)) = (method, target, parts.next()) else {
        return Err(ParseError::Malformed("bad request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(ParseError::Malformed("not HTTP/1"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or(ParseError::Malformed("bad header line"))?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let mut request = H1Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
        body: Vec::new(),
    };
    let rest = &bytes[head_end + 4..];
    let chunked = request
        .header("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    if chunked {
        request.body = dechunk(rest)?;
    } else if let Some(length) = request.header("content-length") {
        let length: usize = length
            .parse()
            .map_err(|_| ParseError::Malformed("bad content-length"))?;
        if rest.len() < length {
            return Err(ParseError::Incomplete);
        }
        request.body = rest[..length].to_vec();
    }
    Ok(request)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, ParseError> {
    let mut body = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n").ok_or(ParseError::Incomplete)?;
        let size_text = std::str::from_utf8(&rest[..line_end])
            .map_err(|_| ParseError::Malformed("bad chunk size"))?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| ParseError::Malformed("bad chunk size"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        if rest.len() < size + 2 {
            return Err(ParseError::Incomplete);
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// An answer as ureq reads it off the wire: the status line, the headers but those of the relay's
/// own connection (the body arrives decoded, whole and once), a `Content-Length` of the body as
/// given, and `Connection: close`, since no second request is sent on this "connection".
pub fn format_response(status: u16, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} {}\r\n", reason(status)).into_bytes();
    for (name, value) in headers {
        if is_hop_header(name) || name.eq_ignore_ascii_case("content-encoding") {
            continue;
        }
        // A header value may not hold a line break; the relay never sends one, but be sure.
        if value.contains(['\r', '\n']) || name.contains(['\r', '\n', ':']) {
            continue;
        }
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "content-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(body);
    out
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_with_a_length_is_read_whole_and_only_once_it_has_all_arrived() {
        let wire = b"POST /v1/messages?beta=1 HTTP/1.1\r\nHost: api.anthropic.com\r\nx-api-key: k\r\nContent-Type: application/json\r\nContent-Length: 7\r\nAccept-Encoding: gzip\r\n\r\n{\"a\":1}";
        assert_eq!(
            parse_request(&wire[..wire.len() - 1]),
            Err(ParseError::Incomplete)
        );
        let request = parse_request(wire).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url("https", "api.anthropic.com"),
            "https://api.anthropic.com/v1/messages?beta=1"
        );
        assert_eq!(request.body, b"{\"a\":1}");
        assert_eq!(
            request.end_to_end_headers(),
            [("x-api-key", "k"), ("Content-Type", "application/json")]
        );
    }

    #[test]
    fn a_chunked_body_is_put_back_together() {
        let wire = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n6;x=y\r\npedia \r\n0\r\n\r\n";
        assert_eq!(parse_request(wire).unwrap().body, b"Wikipedia ");
        assert_eq!(parse_request(&wire[..20]), Err(ParseError::Incomplete));
    }

    #[test]
    fn a_get_has_no_body_and_a_proxy_target_is_kept_whole() {
        let request = parse_request(b"GET http://h.io/x HTTP/1.1\r\n\r\n").unwrap();
        assert!(request.body.is_empty());
        assert_eq!(request.url("https", "ignored"), "http://h.io/x");
        assert!(matches!(
            parse_request(b"NONSENSE\r\n\r\n"),
            Err(ParseError::Malformed(_))
        ));
    }

    #[test]
    fn an_answer_is_framed_by_its_length_and_closes_the_connection() {
        let headers = vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("content-encoding".to_owned(), "gzip".to_owned()),
            ("content-length".to_owned(), "999".to_owned()),
            ("transfer-encoding".to_owned(), "chunked".to_owned()),
            ("set-cookie".to_owned(), "a=1".to_owned()),
            ("set-cookie".to_owned(), "b=2".to_owned()),
            ("x-bad".to_owned(), "evil\r\nInjected: 1".to_owned()),
        ];
        let wire = format_response(404, &headers, b"{}");
        assert_eq!(
            String::from_utf8(wire).unwrap(),
            "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\nset-cookie: a=1\r\nset-cookie: b=2\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}"
        );
    }
}
