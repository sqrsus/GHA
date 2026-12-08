use std::sync::atomic::{AtomicU64, Ordering};

pub const CRLF: &[u8] = b"\r\n";
pub const HEAD_END: &[u8] = b"\r\n\r\n";

/// Headers that describe the connection, not the message, and are therefore
/// dropped when the relay re-frames it .
const HOP_HEADERS: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authorization",
    "te",
    "trailer",
    "upgrade",
];

/// `MAX_HELLO` — no longer a hard ceiling for the ClientHello (the acceptor
/// streams it); kept as the point where a silent client is dropped.
pub const MAX_HELLO: usize = 16 * 1024;

#[derive(Debug)]
pub struct ProxyError {
    pub status: u16,
    pub message: String,
}

impl ProxyError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ProxyError {}

/// `FlowStats` .
#[derive(Debug, Default)]
pub struct Stats {
    requests: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
}

impl Stats {
    pub fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.requests.load(Ordering::Relaxed),
            self.bytes_up.load(Ordering::Relaxed),
            self.bytes_down.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn add_request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn add_bytes(&self, size: usize, upload: bool) {
        if upload {
            self.bytes_up.fetch_add(size as u64, Ordering::Relaxed);
        } else {
            self.bytes_down.fetch_add(size as u64, Ordering::Relaxed);
        }
    }
}

// ---------------------------------------------------------------------------
// messages
// ---------------------------------------------------------------------------

/// `Request` . Header names and values stay as bytes so a
/// non-ASCII value survives the round trip untouched (decodes latin-1,
/// which is the same 1:1 mapping, and re-encodes it).
#[derive(Debug)]
pub struct Request {
    pub method: String,
    pub target: Vec<u8>,
    pub version: String,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(_, value)| value.as_slice())
    }

    fn header_text(&self, name: &str) -> String {
        self.header(name)
            .map(|value| String::from_utf8_lossy(value).into_owned())
            .unwrap_or_default()
    }

    /// Collects all values for a given header name (case-insensitive).
    /// Used to detect duplicate same-name headers that could enable
    /// request smuggling (e.g. multiple `Transfer-Encoding` headers).
    fn header_all(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
            .collect()
    }

    pub fn keep_alive(&self) -> bool {
        let connection = self.header_text("connection").to_ascii_lowercase();
        if self.version.eq_ignore_ascii_case("HTTP/1.0") {
            return connection.contains("keep-alive");
        }
        !connection.contains("close")
    }

    /// Kept for parity with ; the relay keys off the 101 status
    /// instead, exactly like the version.
    #[allow(dead_code)]
    pub fn upgrade(&self) -> bool {
        self.header("upgrade")
            .is_some_and(|value| !value.is_empty())
    }

    /// `body_framing` : `("chunked"|"length"|"none", size)`.
    /// Rejects the request-smuggling vectors: `Transfer-Encoding` together with
    /// `Content-Length`, a `Transfer-Encoding` this proxy cannot decode, and
    /// duplicate `Content-Length` headers that disagree (a lone duplicate with
    /// one identical value is legal per RFC 7230 §3.3.2 and is forwarded).
    pub fn body_framing(&self) -> Result<(&'static str, usize), ProxyError> {
        let te_headers = self.header_all("transfer-encoding");
        if te_headers.len() > 1 {
            return Err(ProxyError::new(400, "重复的 Transfer-Encoding 头"));
        }
        let transfer_encoding = te_headers
            .first()
            .map(|v| v.to_ascii_lowercase())
            .unwrap_or_default();
        if !transfer_encoding.is_empty() {
            // Strict token parsing: split on commas, trim, require "chunked"
            // as an exact token, reject duplicates and unknown encodings.
            let tokens: Vec<&str> = transfer_encoding
                .split(',')
                .map(|t| t.trim())
                .filter(|t| !t.is_empty())
                .collect();
            let chunked_count = tokens.iter().filter(|t| **t == "chunked").count();
            if chunked_count == 0 {
                return Err(ProxyError::new(400, "不支持的 Transfer-Encoding"));
            }
            if chunked_count > 1 {
                return Err(ProxyError::new(400, "Transfer-Encoding 重复出现 chunked"));
            }
            for token in &tokens {
                if *token != "chunked" {
                    return Err(ProxyError::new(400, "不支持的 Transfer-Encoding"));
                }
            }
            if !self.header_text("content-length").is_empty() {
                return Err(ProxyError::new(
                    400,
                    "Transfer-Encoding 与 Content-Length 同时出现",
                ));
            }
            return Ok(("chunked", 0));
        }
        let lengths: Vec<String> = self
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
            .map(|(_, value)| String::from_utf8_lossy(value).trim().to_string())
            .collect();
        match lengths.len() {
            0 => Ok(("none", 0)),
            1 => match lengths[0].parse::<usize>() {
                Ok(value) if lengths[0].bytes().all(|byte| byte.is_ascii_digit()) => {
                    Ok(("length", value))
                }
                _ => Err(ProxyError::new(400, "Content-Length 格式错误")),
            },
            _ => {
                let first = &lengths[0];
                if lengths.iter().all(|length| length == first) {
                    first
                        .parse::<usize>()
                        .map(|value| ("length", value))
                        .map_err(|_| ProxyError::new(400, "Content-Length 数值过大"))
                } else {
                    Err(ProxyError::new(400, "重复且冲突的 Content-Length"))
                }
            }
        }
    }

    pub fn parse(head: &[u8], default_scheme: &str, default_port: u16) -> Result<Self, ProxyError> {
        // #9: parse with httparse instead of a hand-rolled splitter, so header
        // validation (token names, obs-fold rejection, malformed lines) matches
        // what every other HTTP stack does.
        let mut slots = [httparse::EMPTY_HEADER; 128];
        let mut request = httparse::Request::new(&mut slots);
        match request.parse(head) {
            Ok(httparse::Status::Complete(_)) => {}
            Ok(httparse::Status::Partial) => {
                return Err(ProxyError::new(400, "请求头不完整"));
            }
            Err(_) => return Err(ProxyError::new(400, "请求头格式错误")),
        }
        let mut parsed = Request {
            method: request
                .method
                .ok_or_else(|| ProxyError::new(400, "请求行格式错误"))?
                .to_string()
                .to_ascii_uppercase(),
            target: request.path.unwrap_or("/").as_bytes().to_vec(),
            version: match request.version {
                Some(1) => "HTTP/1.1".to_string(),
                Some(0) => "HTTP/1.0".to_string(),
                _ => "HTTP/1.1".to_string(),
            },
            headers: Vec::new(),
            scheme: default_scheme.to_string(),
            host: String::new(),
            port: 0,
            path: b"/".to_vec(),
        };
        for header in request.headers.iter() {
            if header.name.is_empty() {
                continue;
            }
            parsed
                .headers
                .push((header.name.as_bytes().to_vec(), trim(header.value).to_vec()));
        }

        let target = parsed.target.clone();
        let lower = String::from_utf8_lossy(&target).to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let (scheme, host, port, path) = split_url(&target, default_scheme, default_port)
                .ok_or_else(|| ProxyError::new(400, "目标地址格式错误"))?;
            parsed.scheme = scheme;
            parsed.host = host;
            parsed.port = port;
            parsed.path = path;
        } else {
            let host_header = parsed.header_text("host");
            let (host, port) = split_host_header(&host_header, default_port);
            parsed.host = host;
            parsed.port = port;
            parsed.path = target;
        }
        parsed.host = parsed
            .host
            .replace(['[', ']'], "")
            .trim_end_matches('.')
            .to_string();
        Ok(parsed)
    }

    /// `Request.build` .
    pub fn build(&self, keep_alive: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(self.method.as_bytes());
        out.push(b' ');
        out.extend_from_slice(&self.path);
        out.push(b' ');
        out.extend_from_slice(self.version.as_bytes());
        out.extend_from_slice(b"\r\n");
        // RFC 7230 §6.1: hop-by-hop headers are the fixed list plus whatever
        // this message's own `Connection` header names. Forwarding those would
        // let the client and the upstream disagree about the connection.
        let dropped = hop_header_names(&self.headers);
        for (name, value) in &self.headers {
            if is_hop_header(name)
                || dropped
                    .iter()
                    .any(|header| name.eq_ignore_ascii_case(header.as_bytes()))
            {
                continue;
            }
            out.extend_from_slice(name);
            out.extend_from_slice(b": ");
            out.extend_from_slice(value);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(if keep_alive {
            b"Connection: keep-alive\r\n"
        } else {
            b"Connection: close\r\n"
        });
        out.extend_from_slice(b"\r\n");
        out
    }
}

/// `Response` .
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub version: String,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub reason: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(_, value)| value.as_slice())
    }

    fn header_text(&self, name: &str) -> String {
        self.header(name)
            .map(|value| String::from_utf8_lossy(value).into_owned())
            .unwrap_or_default()
    }

    /// Collects all values for a given header name (case-insensitive).
    fn header_all(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
            .collect()
    }

    /// Framing of the response body, mirroring `Request::body_framing`. A
    /// conflicting framing from upstream is a protocol violation: the caller
    /// must close both legs instead of guessing a boundary.
    pub fn body_framing(&self) -> Result<&'static str, ProxyError> {
        let te_headers = self.header_all("transfer-encoding");
        if te_headers.len() > 1 {
            return Err(ProxyError::new(502, "上游返回重复的 Transfer-Encoding 头"));
        }
        let transfer_encoding = te_headers
            .first()
            .map(|v| v.to_ascii_lowercase())
            .unwrap_or_default();
        if !transfer_encoding.is_empty() {
            let tokens: Vec<&str> = transfer_encoding
                .split(',')
                .map(|t| t.trim())
                .filter(|t| !t.is_empty())
                .collect();
            let chunked_count = tokens.iter().filter(|t| **t == "chunked").count();
            if chunked_count == 0 {
                return Err(ProxyError::new(502, "上游返回了不支持的 Transfer-Encoding"));
            }
            if chunked_count > 1 {
                return Err(ProxyError::new(
                    502,
                    "上游 Transfer-Encoding 重复出现 chunked",
                ));
            }
            for token in &tokens {
                if *token != "chunked" {
                    return Err(ProxyError::new(502, "上游返回了不支持的 Transfer-Encoding"));
                }
            }
            if !self.header_text("content-length").is_empty() {
                return Err(ProxyError::new(
                    502,
                    "上游同时返回 Transfer-Encoding 与 Content-Length",
                ));
            }
            return Ok("chunked");
        }
        let lengths: Vec<String> = self
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
            .map(|(_, value)| String::from_utf8_lossy(value).trim().to_string())
            .collect();
        match lengths.len() {
            0 => Ok("eof"),
            1 => match lengths[0].parse::<usize>() {
                Ok(_) if lengths[0].bytes().all(|byte| byte.is_ascii_digit()) => Ok("length"),
                _ => Err(ProxyError::new(502, "上游 Content-Length 格式错误")),
            },
            _ => {
                let first = &lengths[0];
                if lengths.iter().all(|length| length == first) {
                    first
                        .parse::<usize>()
                        .map(|_| "length")
                        .map_err(|_| ProxyError::new(502, "上游 Content-Length 数值过大"))
                } else {
                    Err(ProxyError::new(502, "上游重复且冲突的 Content-Length"))
                }
            }
        }
    }

    pub fn length(&self) -> usize {
        self.header_text("content-length").parse().unwrap_or(0)
    }

    pub fn keep_alive(&self) -> bool {
        let connection = self.header_text("connection").to_ascii_lowercase();
        if self.version.eq_ignore_ascii_case("HTTP/1.0") {
            return connection.contains("keep-alive");
        }
        !connection.contains("close")
    }

    pub fn parse(head: &[u8]) -> Result<Self, ProxyError> {
        // #9: same httparse basis as `Request::parse`.
        let mut slots = [httparse::EMPTY_HEADER; 128];
        let mut parsed = httparse::Response::new(&mut slots);
        match parsed.parse(head) {
            Ok(httparse::Status::Complete(_)) => {}
            Ok(httparse::Status::Partial) => {
                return Err(ProxyError::new(502, "上游响应头不完整"));
            }
            Err(_) => return Err(ProxyError::new(502, "上游响应格式错误")),
        }
        let mut response = Response {
            status: parsed
                .code
                .ok_or_else(|| ProxyError::new(502, "上游响应状态异常"))?,
            version: match parsed.version {
                Some(1) => "HTTP/1.1".to_string(),
                Some(0) => "HTTP/1.0".to_string(),
                _ => "HTTP/1.1".to_string(),
            },
            headers: Vec::new(),
            reason: parsed.reason.unwrap_or("").to_string(),
        };
        for header in parsed.headers.iter() {
            if header.name.is_empty() {
                continue;
            }
            response
                .headers
                .push((header.name.as_bytes().to_vec(), trim(header.value).to_vec()));
        }
        Ok(response)
    }

    /// `Response.build` : the reason phrase is kept, and a
    /// missing one must not leave a trailing space.
    pub fn build(&self, keep_alive: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(self.version.as_bytes());
        out.push(b' ');
        out.extend_from_slice(self.status.to_string().as_bytes());
        if !self.reason.is_empty() {
            out.push(b' ');
            out.extend_from_slice(self.reason.as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        let dropped = hop_header_names(&self.headers);
        for (name, value) in &self.headers {
            if is_hop_header(name)
                || dropped
                    .iter()
                    .any(|header| name.eq_ignore_ascii_case(header.as_bytes()))
            {
                continue;
            }
            out.extend_from_slice(name);
            out.extend_from_slice(b": ");
            out.extend_from_slice(value);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(if keep_alive {
            b"Connection: keep-alive\r\n"
        } else {
            b"Connection: close\r\n"
        });
        out.extend_from_slice(b"\r\n");
        out
    }
}

/// Names of the hop-by-hop headers for one message: the fixed list plus every
/// token the message's own `Connection` header declares (RFC 7230 §6.1).
fn hop_header_names(headers: &[(Vec<u8>, Vec<u8>)]) -> Vec<String> {
    let mut names: Vec<String> = HOP_HEADERS.iter().map(|name| name.to_string()).collect();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case(b"connection") {
            for token in String::from_utf8_lossy(value).split(',') {
                let token = token.trim().to_ascii_lowercase();
                if !token.is_empty() && !names.iter().any(|existing| existing == &token) {
                    names.push(token);
                }
            }
        }
    }
    names
}

pub(crate) fn is_hop_header(name: &[u8]) -> bool {
    HOP_HEADERS
        .iter()
        .any(|hop| name.eq_ignore_ascii_case(hop.as_bytes()))
}

/// `_error_response` .
pub fn error_response(status: u16, message: &str) -> Vec<u8> {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let body = format!("ghx: {message}\n").into_bytes();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(&body);
    out
}

pub(crate) fn split_crlf(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index + 1 < data.len() {
        if data[index] == b'\r' && data[index + 1] == b'\n' {
            out.push(&data[start..index]);
            index += 2;
            start = index;
        } else {
            index += 1;
        }
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

pub(crate) fn trim(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &bytes[start..end]
}

/// Absolute-form target: `scheme://authority/path?query`.
pub(crate) fn split_url(
    target: &[u8],
    default_scheme: &str,
    default_port: u16,
) -> Option<(String, String, u16, Vec<u8>)> {
    let separator = target.windows(3).position(|window| window == b"://")?;
    let scheme = String::from_utf8_lossy(&target[..separator]).to_ascii_lowercase();
    let rest = &target[separator + 3..];
    let authority_end = rest
        .iter()
        .position(|byte| *byte == b'/' || *byte == b'?')
        .unwrap_or(rest.len());
    let authority = String::from_utf8_lossy(&rest[..authority_end]).into_owned();
    let tail = &rest[authority_end..];
    let fallback_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = split_host_header(&authority, fallback_port);
    let mut path: Vec<u8> = if tail.starts_with(b"/") {
        tail.to_vec()
    } else if tail.starts_with(b"?") {
        let mut value = b"/".to_vec();
        value.extend_from_slice(tail);
        value
    } else {
        b"/".to_vec()
    };
    if path.is_empty() {
        path = b"/".to_vec();
    }
    let scheme = if scheme.is_empty() {
        default_scheme.to_string()
    } else {
        scheme
    };
    let port = if port == 0 { default_port } else { port };
    Some((scheme, host.trim_end_matches('.').to_string(), port, path))
}

/// `Host:` header or authority: `example.com[:port]`, `[::1][:port]`.
pub(crate) fn split_host_header(value: &str, default_port: u16) -> (String, u16) {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('[') {
        let (host, tail) = match rest.split_once(']') {
            Some((host, tail)) => (host, tail),
            None => (rest, ""),
        };
        let port_text = tail.trim_start_matches(':');
        let port = if !port_text.is_empty() && port_text.bytes().all(|byte| byte.is_ascii_digit()) {
            port_text.parse().unwrap_or(default_port)
        } else {
            default_port
        };
        return (host.to_ascii_lowercase(), port);
    }
    match value.rsplit_once(':') {
        Some((host, port_text))
            if !port_text.is_empty() && port_text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            (
                host.to_ascii_lowercase(),
                port_text.parse().unwrap_or(default_port),
            )
        }
        _ => (value.to_ascii_lowercase(), default_port),
    }
}

/// `_split_authority` for CONNECT targets.
pub fn split_authority(target: &str, default_port: u16) -> Result<(String, u16), ProxyError> {
    let target = target.trim();
    if target.is_empty() {
        return Err(ProxyError::new(400, "空目标"));
    }
    Ok(split_host_header(target, default_port))
}

/// `_is_pac_request` .
pub fn is_pac_request(target: &[u8]) -> bool {
    let text = String::from_utf8_lossy(target);
    let path = match text.find("://") {
        Some(index) => {
            let after = &text[index + 3..];
            match after.find('/') {
                Some(offset) => after[offset..].to_string(),
                None => "/".to_string(),
            }
        }
        None => text.into_owned(),
    };
    let path = path.split('?').next().unwrap_or("");
    path.trim_end_matches('/').ends_with("proxy.pac")
}

pub(crate) fn response_keep_alive(response: Option<&Response>) -> bool {
    response.is_some_and(Response::keep_alive)
}

// ---------------------------------------------------------------------------
// server
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::Stats;

    #[test]
    fn counters_track_requests_and_traffic() {
        let stats = Stats::default();
        assert_eq!(stats.snapshot(), (0, 0, 0));
        stats.add_request();
        stats.add_bytes(10, true);
        stats.add_bytes(20, false);
        assert_eq!(stats.snapshot(), (1, 10, 20));
    }
}
