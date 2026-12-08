//! Minimal HTTP/1.1 client helpers.
//!
//! Only used for the DoH lookups today (a GET + a bounded body read). The
//! proxy will grow its own byte-level relay on top of the same header parsing
//! rules, so the header/framing model lives here rather than in `dns`.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("响应头不完整")]
    IncompleteHead,
    #[error("响应头格式错误")]
    MalformedHead,
    #[error("响应体超过上限")]
    BodyTooLarge,
    #[error("分块编码错误：{0}")]
    BadChunk(&'static str),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A parsed response head.
#[derive(Debug, Clone)]
pub struct Head {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl Head {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    }

    pub fn is_chunked(&self) -> bool {
        self.header("transfer-encoding")
            .to_ascii_lowercase()
            .contains("chunked")
    }

    pub fn content_length(&self) -> Option<usize> {
        self.header("content-length").trim().parse().ok()
    }
}

/// `Request.build` for the outbound DoH GET.
pub fn build_get(host: &str, target: &str, user_agent: &str) -> String {
    format!(
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nAccept: application/dns-json\r\nUser-Agent: {user_agent}\r\nConnection: close\r\n\r\n"
    )
}

/// Splits a fully buffered response into `(head, remainder)`. The head keeps its
/// terminating CRLF pair because `httparse` needs it to report `Complete`.
pub fn split_head(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let index = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    Some((&raw[..index + 4], &raw[index + 4..]))
}

pub fn parse_head(head: &[u8]) -> Result<Head, HttpError> {
    let mut slots = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut slots);
    match response.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(HttpError::IncompleteHead),
        Err(_) => return Err(HttpError::MalformedHead),
    }
    let status = response.code.ok_or(HttpError::MalformedHead)?;
    let headers = response
        .headers
        .iter()
        .filter(|header| !header.name.is_empty())
        .map(|header| {
            (
                header.name.to_string(),
                String::from_utf8_lossy(header.value).trim().to_string(),
            )
        })
        .collect();
    Ok(Head { status, headers })
}

/// Decodes a chunked body. Trailers are consumed and discarded, matching the
/// proxy's behaviour of forwarding them without interpretation.
pub fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::with_capacity(body.len());
    let mut pos = 0usize;
    loop {
        let line_end = find_crlf(body, pos).ok_or(HttpError::BadChunk("缺少块长度行"))?;
        let line = &body[pos..line_end];
        let size_text = line
            .split(|byte| *byte == b';')
            .next()
            .unwrap_or(line)
            .trim_ascii();
        let size = usize::from_str_radix(
            std::str::from_utf8(size_text).map_err(|_| HttpError::BadChunk("块长度不是 ASCII"))?,
            16,
        )
        .map_err(|_| HttpError::BadChunk("块长度非法"))?;
        pos = line_end + 2;
        if size == 0 {
            // Trailer section: read lines until an empty one.
            loop {
                let trailer_end = find_crlf(body, pos).ok_or(HttpError::BadChunk("缺少 trailer"))?;
                let empty = trailer_end == pos;
                pos = trailer_end + 2;
                if empty {
                    return Ok(out);
                }
            }
        }
        if pos + size > body.len() {
            return Err(HttpError::BadChunk("块数据不完整"));
        }
        out.extend_from_slice(&body[pos..pos + size]);
        pos += size;
        if body.get(pos..pos + 2) != Some(b"\r\n") {
            return Err(HttpError::BadChunk("块结尾缺少 CRLF"));
        }
        pos += 2;
    }
}

fn find_crlf(body: &[u8], from: usize) -> Option<usize> {
    body.get(from..)?
        .windows(2)
        .position(|window| window == b"\r\n")
        .map(|offset| from + offset)
}

/// Reads until EOF or `cap` bytes. A TLS `close_notify` race shows up as
/// `UnexpectedEof`; that is treated as a clean end when data was already read.
pub async fn read_all_capped<R>(reader: &mut R, cap: usize) -> Result<Vec<u8>, HttpError>
where
    R: AsyncRead + Unpin,
{
    let mut out = Vec::with_capacity(4096);
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => return Ok(out),
            Ok(read) => {
                if out.len() + read > cap {
                    return Err(HttpError::BodyTooLarge);
                }
                out.extend_from_slice(&buf[..read]);
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && !out.is_empty() => {
                return Ok(out);
            }
            Err(error) => return Err(HttpError::Io(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_body_with_trailer() {
        let body = b"5\r\nhello\r\n6\r\n world\r\n0\r\nx-trailer: 1\r\n\r\n";
        assert_eq!(decode_chunked(body).unwrap(), b"hello world");
    }

    #[test]
    fn decodes_chunk_with_extension() {
        let body = b"4;foo=bar\r\nwiki\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body).unwrap(), b"wiki");
    }

    #[test]
    fn rejects_truncated_chunk() {
        assert!(decode_chunked(b"5\r\nhel").is_err());
        assert!(decode_chunked(b"zz\r\n").is_err());
    }

    #[test]
    fn parses_head_and_framing() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/dns-json\r\nTransfer-Encoding: chunked\r\n\r\n";
        let (head, rest) = split_head(raw).expect("head");
        assert!(rest.is_empty());
        let head = parse_head(head).expect("parse");
        assert_eq!(head.status, 200);
        assert!(head.is_chunked());
        assert_eq!(head.header("content-type"), "application/dns-json");
        assert_eq!(head.content_length(), None);
    }

    #[test]
    fn builds_get_with_close() {
        let request = build_get("doh.pub", "/dns-query?name=github.com&type=A", "gha/2.0.0");
        assert!(request.starts_with("GET /dns-query?name=github.com&type=A HTTP/1.1\r\n"));
        assert!(request.contains("Host: doh.pub\r\n"));
        assert!(request.ends_with("Connection: close\r\n\r\n"));
    }
}
