//! The relay half of `server.py` (#10): reverse proxying, body relaying and
//! the CONNECT tunnel. These are inherent `GhxServer` methods split out of the
//! former single file; `mod.rs` keeps the listener set and dispatch.

use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::certs;
use crate::config;
use crate::logging::LogFn;
use crate::proxy::message::{
    error_response, is_pac_request, response_keep_alive, ProxyError, Request, Response, Stats,
    CRLF, HEAD_END,
};
use crate::tls::{self, Conn, ConnError};

use super::GhxServer;

impl GhxServer {
    pub(crate) async fn reverse_http(
        &self,
        mut client: Conn,
        default_scheme: &str,
        default_port: u16,
        first_head: Option<Vec<u8>>,
    ) {
        let mut upstream: Option<Conn> = None;
        let mut upstream_key: Option<(String, String, u16)> = None;
        let mut head = first_head;
        let idle = Some(Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT));

        while !self.closing.load(Ordering::SeqCst) {
            let head_bytes = match head.take() {
                Some(bytes) => bytes,
                None => match client.read_until(HEAD_END, config::MAX_HEADER, idle).await {
                    Ok(bytes) => bytes,
                    Err(_) => break,
                },
            };
            if !head_bytes.ends_with(HEAD_END) {
                break;
            }
            let request = match Request::parse(&head_bytes, default_scheme, default_port) {
                Ok(request) => request,
                Err(error) => {
                    let _ = client
                        .write(&error_response(error.status, &error.message))
                        .await;
                    break;
                }
            };

            let absolute_form = {
                let lower = String::from_utf8_lossy(&request.target).to_ascii_lowercase();
                lower.starts_with("http://") || lower.starts_with("https://")
            };
            if !request.host.is_empty() && is_pac_request(&request.path) && !absolute_form {
                self.serve_pac(&mut client).await;
                break;
            }
            if request.host.is_empty() {
                let _ = client.write(&error_response(400, "缺少 Host")).await;
                break;
            }
            self.stats.add_request();

            // Body framing is resolved here, before `open_upstream` and before
            // a single byte reaches the upstream. A conflicting
            // `Transfer-Encoding`/`Content-Length`, an encoding we cannot
            // decode, or a malformed length is a client error we can still
            // answer with a 400; checking it inside the body relay meant the
            // request head had already gone out, so the upstream saw half a
            // request followed by an abort.
            let framing = match request.body_framing() {
                Ok(framing) => framing,
                Err(error) => {
                    let _ = client
                        .write(&error_response(error.status, &error.message))
                        .await;
                    break;
                }
            };

            let key = (request.host.clone(), request.scheme.clone(), request.port);
            if upstream.is_none() || upstream_key.as_ref() != Some(&key) {
                if let Some(mut old) = upstream.take() {
                    old.close().await;
                }
                match self
                    .open_upstream(&request.host, &request.scheme, request.port)
                    .await
                {
                    Ok(conn) => {
                        upstream = Some(conn);
                        upstream_key = Some(key);
                    }
                    Err(error) => {
                        let _ = client
                            .write(&error_response(error.status, &error.message))
                            .await;
                        break;
                    }
                }
            }
            let Some(up) = upstream.as_mut() else { break };
            let keep_alive = request.keep_alive();
            let payload = request.build(keep_alive);
            self.stats.add_bytes(payload.len(), true);

            let relayed = async {
                up.write(&payload).await?;
                self.relay_request_body(&mut client, up, framing).await?;
                self.relay_response(&mut client, up, &request).await
            }
            .await;

            let (response, body_ok) = match relayed {
                Ok(pair) => pair,
                Err(error) => {
                    if !matches!(error, ConnError::Closed | ConnError::Timeout) {
                        (self.log)(&format!("中继中断：{error}"));
                    }
                    if let Some(mut dead) = upstream.take() {
                        dead.close().await;
                    }
                    break;
                }
            };
            if response.as_ref().is_some_and(|item| item.status == 101) {
                // Protocol switch: the raw head already went out verbatim, and
                // from here the two sides are one byte pipe.
                if let Some(upstream) = upstream.take() {
                    self.pump(client, upstream).await;
                }
                return;
            }
            if !keep_alive || !body_ok {
                break;
            }
            if upstream.is_some() && !response_keep_alive(response.as_ref()) {
                if let Some(mut dead) = upstream.take() {
                    dead.close().await;
                }
                upstream_key = None;
            }
        }

        if let Some(mut up) = upstream {
            up.close().await;
        }
    }

    /// `_open_upstream` (`server.py:425`).
    async fn open_upstream(&self, host: &str, scheme: &str, port: u16) -> Result<Conn, ProxyError> {
        let port = if port == 0 {
            if scheme == "https" {
                443
            } else {
                80
            }
        } else {
            port
        };
        let settings = self.domain_set.config_or_default(host);
        let mut errors: Vec<String> = Vec::new();

        for address in self.resolver.resolve(host, port).await {
            let connected = timeout(
                Duration::from_secs_f64(config::CONNECT_TIMEOUT),
                TcpStream::connect((address.as_str(), port)),
            )
            .await;
            let stream = match connected {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => {
                    errors.push(format!("{address}: {error}"));
                    continue;
                }
                Err(_) => {
                    errors.push(format!("{address}: 连接超时"));
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);

            if scheme != "https" {
                let mut conn = Conn::new(stream, address);
                conn.host = host.to_string();
                conn.port = port;
                return Ok(conn);
            }
            let sni = settings.sni_for(host, &address);
            let client_config = self
                .certs
                .client_config_with(settings.tls_sni)
                .map_err(|error| ProxyError::new(502, error.to_string()))?;
            match tls::connect(stream, client_config, sni.as_deref(), host, port).await {
                Ok(conn) => {
                    self.verify_peer(&conn, host, &settings)?;
                    return Ok(conn);
                }
                Err(error) => {
                    errors.push(format!("{address}: {error}"));
                    continue;
                }
            }
        }

        let detail = errors
            .last()
            .cloned()
            .unwrap_or_else(|| "没有可用地址".to_string());
        self.resolver.invalidate(host).await;
        Err(ProxyError::new(502, format!("无法连接 {host}（{detail}）")))
    }

    /// `_verify_peer` (`server.py:461`): IP literals are exempt; a chain with no
    /// names at all is a failure; a name mismatch is tolerated only when the
    /// domain policy says so.
    fn verify_peer(
        &self,
        conn: &Conn,
        host: &str,
        settings: &config::DomainConfig,
    ) -> Result<(), ProxyError> {
        if host.parse::<IpAddr>().is_ok() {
            return Ok(());
        }
        let Some(leaf) = conn.peer_certs().first().cloned() else {
            return Err(ProxyError::new(502, format!("{host} 没有提供证书")));
        };
        let names = certs::cert_names(&leaf);
        if names.is_empty() {
            return Err(ProxyError::new(502, format!("{host} 没有提供证书")));
        }
        if certs::name_matches(&names, host) {
            return Ok(());
        }
        if settings.tls_ignore_name_mismatch {
            return Ok(());
        }
        Err(ProxyError::new(502, format!("{host} 的证书与域名不符")))
    }

    /// `_relay_request_body` (`server.py:474`).
    ///
    /// `framing` arrives already validated by the caller, which is what lets a
    /// malformed body produce a 400 before the upstream is involved.
    async fn relay_request_body(
        &self,
        client: &mut Conn,
        upstream: &mut Conn,
        framing: (&'static str, usize),
    ) -> Result<(), ConnError> {
        match framing {
            ("chunked", _) => self.relay_chunked(client, upstream, true).await,
            ("length", length) if length > 0 => {
                self.relay_exact(client, upstream, length, true).await
            }
            _ => Ok(()),
        }
    }

    /// `_relay_response` (`server.py:480`).
    ///
    /// Informational responses are forwarded raw and uncounted; `101` is
    /// forwarded verbatim (hop headers included, because `Upgrade` is the
    /// point) and ends the HTTP phase.
    async fn relay_response(
        &self,
        client: &mut Conn,
        upstream: &mut Conn,
        request: &Request,
    ) -> Result<(Option<Response>, bool), ConnError> {
        let idle = Some(Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT));
        let (head, response) = loop {
            let head = upstream
                .read_until(HEAD_END, config::MAX_HEADER, idle)
                .await?;
            if !head.ends_with(HEAD_END) {
                return Err(ConnError::Closed);
            }
            let parsed = match Response::parse(&head) {
                Ok(parsed) => parsed,
                Err(error) => {
                    (self.log)(&error.message);
                    return Err(ConnError::Io(std::io::Error::other(error.message)));
                }
            };
            if (100..200).contains(&parsed.status) && parsed.status != 101 {
                client.write(&head).await?;
                continue;
            }
            break (head, parsed);
        };

        if response.status == 101 {
            self.stats.add_bytes(head.len(), false);
            client.write(&head).await?;
            return Ok((Some(response), false));
        }

        let keep_alive = request.keep_alive() && response.keep_alive();
        let head_out = response.build(keep_alive);
        self.stats.add_bytes(head_out.len(), false);
        client.write(&head_out).await?;

        if request.method == "HEAD" || response.status == 204 || response.status == 304 {
            return Ok((Some(response), keep_alive));
        }
        match response.body_framing() {
            Ok("chunked") => {
                self.relay_chunked(upstream, client, false).await?;
                Ok((Some(response), keep_alive))
            }
            Ok("length") => {
                self.relay_exact(upstream, client, response.length(), false)
                    .await?;
                Ok((Some(response), keep_alive))
            }
            Ok(_) => {
                self.relay_eof(upstream, client).await?;
                Ok((Some(response), false))
            }
            Err(error) => {
                (self.log)(&error.message);
                Err(ConnError::Io(std::io::Error::other(error.message)))
            }
        }
    }

    /// `_relay_exact` (`server.py:511`).
    async fn relay_exact(
        &self,
        src: &mut Conn,
        dst: &mut Conn,
        size: usize,
        upload: bool,
    ) -> Result<(), ConnError> {
        let idle = Some(Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT));
        let mut left = size;
        while left > 0 {
            let chunk = src.read_some(left.min(config::BUF_SIZE), idle).await?;
            if chunk.is_empty() {
                return Err(ConnError::Closed);
            }
            left = left.saturating_sub(chunk.len());
            self.stats.add_bytes(chunk.len(), upload);
            dst.write(&chunk).await?;
        }
        Ok(())
    }

    /// `_relay_chunked` (`server.py:520`): the chunk framing itself is relayed;
    /// only the length line is interpreted, to know where a chunk ends.
    async fn relay_chunked(
        &self,
        src: &mut Conn,
        dst: &mut Conn,
        upload: bool,
    ) -> Result<(), ConnError> {
        let idle = Some(Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT));
        loop {
            let line = src.read_until(CRLF, 4096, idle).await?;
            if !line.ends_with(CRLF) {
                return Err(ConnError::Closed);
            }
            self.stats.add_bytes(line.len(), upload);
            dst.write(&line).await?;
            let text = String::from_utf8_lossy(&line);
            let size_text = text.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_text.trim(), 16)
                .map_err(|_| ConnError::Io(std::io::Error::other("分块长度异常")))?;
            if size == 0 {
                loop {
                    let trailer = src.read_until(CRLF, config::MAX_HEADER, idle).await?;
                    self.stats.add_bytes(trailer.len(), upload);
                    dst.write(&trailer).await?;
                    if trailer == CRLF {
                        return Ok(());
                    }
                }
            }
            self.relay_exact(src, dst, size + 2, upload).await?;
        }
    }

    /// `_relay_eof` (`server.py:539`).
    async fn relay_eof(&self, src: &mut Conn, dst: &mut Conn) -> Result<(), ConnError> {
        let idle = Some(Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT));
        loop {
            let chunk = src.read_some(config::BUF_SIZE, idle).await?;
            if chunk.is_empty() {
                return Ok(());
            }
            self.stats.add_bytes(chunk.len(), false);
            dst.write(&chunk).await?;
        }
    }

    /// `_tunnel` (`server.py:551`): CONNECT.
    pub(crate) async fn tunnel(&self, mut client: Conn, host: &str, port: u16) {
        let mut errors: Vec<String> = Vec::new();
        let mut upstream: Option<Conn> = None;
        for address in self.resolver.resolve(host, port).await {
            let connected = timeout(
                Duration::from_secs_f64(config::CONNECT_TIMEOUT),
                TcpStream::connect((address.as_str(), port)),
            )
            .await;
            match connected {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    upstream = Some(Conn::new(stream, address));
                    break;
                }
                Ok(Err(error)) => errors.push(format!("{address}: {error}")),
                Err(_) => errors.push(format!("{address}: 连接超时")),
            }
        }
        let Some(upstream) = upstream else {
            let detail = errors
                .last()
                .cloned()
                .unwrap_or_else(|| "没有可用地址".to_string());
            self.resolver.invalidate(host).await;
            let _ = client
                .write(&error_response(
                    502,
                    &format!("无法连接 {host}:{port}（{detail}）"),
                ))
                .await;
            return;
        };
        if client
            .write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        self.stats.add_request();
        self.pump(client, upstream).await;
    }

    /// `_raw_reverse` (`server.py:576`) — the git:// and ssh listeners.
    pub(crate) async fn raw_reverse(&self, stream: TcpStream, host: &str, port: u16) {
        let peer = peer_of(&stream);
        let client = Conn::new(stream, peer);
        let mut upstream: Option<Conn> = None;
        for address in self.resolver.resolve(host, port).await {
            let connected = timeout(
                Duration::from_secs_f64(config::CONNECT_TIMEOUT),
                TcpStream::connect((address.as_str(), port)),
            )
            .await;
            if let Ok(Ok(stream)) = connected {
                let _ = stream.set_nodelay(true);
                upstream = Some(Conn::new(stream, address));
                break;
            }
        }
        let Some(upstream) = upstream else {
            self.resolver.invalidate(host).await;
            return;
        };
        self.pump(client, upstream).await;
    }

    /// `_pump` (`server.py:601`): both directions until one side ends.
    async fn pump(&self, client: Conn, upstream: Conn) {
        let (client_left, client_io) = client.into_parts();
        let (upstream_left, upstream_io) = upstream.into_parts();
        let (Some(client_io), Some(upstream_io)) = (client_io, upstream_io) else {
            return;
        };
        let (mut client_read, mut client_write) = tokio::io::split(client_io);
        let (mut upstream_read, mut upstream_write) = tokio::io::split(upstream_io);

        // Bytes already buffered belong to the other side and go first.
        if !client_left.is_empty() {
            self.stats.add_bytes(client_left.len(), true);
            let _ = upstream_write.write_all(&client_left).await;
        }
        if !upstream_left.is_empty() {
            self.stats.add_bytes(upstream_left.len(), false);
            let _ = client_write.write_all(&upstream_left).await;
        }

        let upload = pump_direction(
            &mut client_read,
            &mut upstream_write,
            &self.stats,
            true,
            &self.log,
        );
        let download = pump_direction(
            &mut upstream_read,
            &mut client_write,
            &self.stats,
            false,
            &self.log,
        );
        tokio::join!(upload, download);
    }

    /// `pac_text` (`server.py:620`).
    pub fn pac_text(&self) -> String {
        // `self.ports.get('proxy', config.PROXY_PORT_BASE)`: before the server
        // is up the script still names the default port rather than port 0.
        let configured = self.port("proxy");
        let port = if configured == 0 {
            config::PROXY_PORT_BASE
        } else {
            configured
        };
        let proxy = format!("PROXY 127.0.0.1:{port}");
        let mut out = String::from("function FindProxyForURL(url, host){\n");
        out.push_str(&format!("    var gha = '{proxy}';\n"));
        for pattern in self.domain_set.patterns() {
            out.push_str(&format!(
                "    if (shExpMatch(host, '{pattern}')) return gha;\n"
            ));
        }
        out.push_str("    return 'DIRECT';\n}\n");
        out
    }

    /// `_serve_pac` (`server.py:636`).
    pub(crate) async fn serve_pac(&self, conn: &mut Conn) {
        let body = self.pac_text().into_bytes();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut payload = head.into_bytes();
        payload.extend_from_slice(&body);
        let _ = conn.write(&payload).await;
    }
}

/// Stands in for `tokio::io::copy` where a per-read idle timeout and byte
/// accounting are required.
async fn pump_direction<R, W>(src: &mut R, dst: &mut W, stats: &Stats, upload: bool, log: &LogFn)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; config::BUF_SIZE];
    let idle = Duration::from_secs_f64(config::CLIENT_IDLE_TIMEOUT);
    loop {
        let read = match timeout(idle, src.read(&mut buffer)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(read)) => read,
            Ok(Err(error)) => {
                log(&format!("隧道中断：{error}"));
                break;
            }
            Err(_) => {
                log("隧道中断：读取超时");
                break;
            }
        };
        stats.add_bytes(read, upload);
        if let Err(error) = dst.write_all(&buffer[..read]).await {
            log(&format!("隧道中断：{error}"));
            break;
        }
    }
    // Shutting the write half down closes the socket, which unblocks the peer.
    let _ = dst.shutdown().await;
}

pub(crate) fn peer_of(stream: &TcpStream) -> String {
    stream
        .peer_addr()
        .map(|address| address.to_string())
        .unwrap_or_else(|_| "?".to_string())
}

#[cfg(test)]
mod tests {
    use crate::config::DomainSet;
    use crate::proxy::message::{
        error_response, is_pac_request, split_authority, Request, Response,
    };
    use crate::proxy::GhxServer;
    use crate::resolver::DomainResolver;
    use crate::tls::Conn;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_origin_form_request() {
        let raw = b"GET /a?b=1 HTTP/1.1\r\nHost: github.com\r\nUser-Agent: x\r\n\r\n";
        let request = Request::parse(raw, "https", 443).unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.host, "github.com");
        assert_eq!(request.port, 443);
        assert_eq!(request.path, b"/a?b=1");
        assert!(request.keep_alive());
    }

    #[test]
    fn parses_absolute_form_request() {
        let raw = b"GET http://example.org:8080/x?y HTTP/1.1\r\nHost: ignored\r\n\r\n";
        let request = Request::parse(raw, "https", 443).unwrap();
        assert_eq!(request.scheme, "http");
        assert_eq!(request.host, "example.org");
        assert_eq!(request.port, 8080);
        assert_eq!(request.path, b"/x?y");
    }

    #[test]
    fn absolute_form_without_path_gets_a_slash() {
        let raw = b"GET https://github.com?tab=1 HTTP/1.1\r\n\r\n";
        let request = Request::parse(raw, "https", 443).unwrap();
        assert_eq!(request.path, b"/?tab=1");
        assert_eq!(request.port, 443);
    }

    #[test]
    fn host_header_with_port_and_ipv6() {
        let raw = b"GET / HTTP/1.1\r\nHost: raw.githubusercontent.com:8443\r\n\r\n";
        let request = Request::parse(raw, "https", 443).unwrap();
        assert_eq!(request.host, "raw.githubusercontent.com");
        assert_eq!(request.port, 8443);

        let raw = b"GET / HTTP/1.1\r\nHost: [::1]:9000\r\n\r\n";
        let request = Request::parse(raw, "http", 80).unwrap();
        assert_eq!(request.host, "::1");
        assert_eq!(request.port, 9000);
    }

    #[test]
    fn keep_alive_rules_match_http_1_0_and_1_1() {
        let raw = b"GET / HTTP/1.0\r\nHost: a\r\n\r\n";
        assert!(!Request::parse(raw, "http", 80).unwrap().keep_alive());
        let raw = b"GET / HTTP/1.0\r\nHost: a\r\nConnection: keep-alive\r\n\r\n";
        assert!(Request::parse(raw, "http", 80).unwrap().keep_alive());
        let raw = b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n";
        assert!(!Request::parse(raw, "http", 80).unwrap().keep_alive());
    }

    #[test]
    fn body_framing_prefers_chunked() {
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(
            Request::parse(raw, "http", 80)
                .unwrap()
                .body_framing()
                .unwrap(),
            ("chunked", 0)
        );
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 42\r\n\r\n";
        assert_eq!(
            Request::parse(raw, "http", 80)
                .unwrap()
                .body_framing()
                .unwrap(),
            ("length", 42)
        );
    }

    #[test]
    fn transfer_encoding_with_content_length_is_rejected() {
        // Smuggling vector: the proxy and the upstream would read different
        // body lengths.
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\nContent-Length: 9\r\n\r\n";
        let error = Request::parse(raw, "http", 80)
            .unwrap()
            .body_framing()
            .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.message.contains("Transfer-Encoding"));

        // A Transfer-Encoding this proxy cannot decode is rejected too.
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip\r\n\r\n";
        assert!(Request::parse(raw, "http", 80)
            .unwrap()
            .body_framing()
            .is_err());
    }

    #[test]
    fn duplicate_content_length_is_validated() {
        // Identical duplicates are legal (RFC 7230 §3.3.2) and forwarded.
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 7\r\nContent-Length: 7\r\n\r\n";
        assert_eq!(
            Request::parse(raw, "http", 80)
                .unwrap()
                .body_framing()
                .unwrap(),
            ("length", 7)
        );
        // Conflicting duplicates are a smuggling vector: rejected.
        let raw = b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 7\r\nContent-Length: 8\r\n\r\n";
        let error = Request::parse(raw, "http", 80)
            .unwrap()
            .body_framing()
            .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.message.contains("Content-Length"));
    }

    #[test]
    fn connection_header_tokens_are_dropped_on_rebuild() {
        // RFC 7230 §6.1: everything `Connection` names is hop-by-hop for this
        // message, so it must not reach the upstream verbatim.
        let raw = b"GET /x HTTP/1.1\r\nHost: a\r\nConnection: keep-alive, X-Custom-Hop\r\nX-Custom-Hop: 1\r\nX-Ok: 2\r\n\r\n";
        let built = Request::parse(raw, "http", 80).unwrap().build(true);
        let text = String::from_utf8(built).unwrap();
        assert!(text.contains("X-Ok: 2\r\n"));
        assert!(!text.to_ascii_lowercase().contains("x-custom-hop"));
        assert!(text.ends_with("Connection: keep-alive\r\n\r\n"));
    }

    #[test]
    fn rebuild_drops_hop_headers_and_forces_connection() {
        let raw = b"GET /x HTTP/1.1\r\nHost: a\r\nKeep-Alive: timeout=5\r\nProxy-Connection: keep-alive\r\nUpgrade: h2c\r\nX-Ok: 1\r\n\r\n";
        let built = Request::parse(raw, "http", 80).unwrap().build(true);
        let text = String::from_utf8(built).unwrap();
        assert!(text.contains("Host: a\r\n"));
        assert!(text.contains("X-Ok: 1\r\n"));
        assert!(!text.to_ascii_lowercase().contains("keep-alive:"));
        assert!(!text.to_ascii_lowercase().contains("proxy-connection"));
        assert!(!text.to_ascii_lowercase().contains("upgrade:"));
        assert!(text.ends_with("Connection: keep-alive\r\n\r\n"));
    }

    #[test]
    fn non_ascii_header_bytes_survive_a_round_trip() {
        let raw = b"GET / HTTP/1.1\r\nHost: a\r\nX-Name: \xff\xfeok\r\n\r\n".to_vec();
        let request = Request::parse(&raw, "http", 80).unwrap();
        let built = request.build(false);
        assert!(built.windows(4).any(|window| window == b"\xff\xfeok"));
    }

    #[test]
    fn parses_response_status_and_framing() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n";
        let response = Response::parse(raw).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.reason, "OK");
        assert_eq!(response.body_framing().unwrap(), "length");
        assert_eq!(response.length(), 12);

        let raw = b"HTTP/1.1 304 \r\n\r\n";
        let response = Response::parse(raw).unwrap();
        assert_eq!(
            response.build(false),
            b"HTTP/1.1 304\r\nConnection: close\r\n\r\n".to_vec()
        );
    }

    #[test]
    fn bad_status_line_is_a_gateway_error() {
        let error = Response::parse(b"garbage\r\n\r\n").unwrap_err();
        assert_eq!(error.status, 502);
        let error = Response::parse(b"HTTP/1.1 xx no\r\n\r\n").unwrap_err();
        assert_eq!(error.status, 502);
    }

    #[test]
    fn pac_detection_accepts_all_three_forms() {
        assert!(is_pac_request(b"/proxy.pac"));
        assert!(is_pac_request(b"/proxy.pac?x=1"));
        assert!(is_pac_request(b"http://127.0.0.1:38457/proxy.pac"));
        assert!(!is_pac_request(b"/index.html"));
    }

    #[test]
    fn connect_target_split() {
        assert_eq!(
            split_authority("github.com:443", 443).unwrap(),
            ("github.com".to_string(), 443)
        );
        assert_eq!(
            split_authority("github.com", 443).unwrap(),
            ("github.com".to_string(), 443)
        );
        assert_eq!(
            split_authority("[::1]:8080", 443).unwrap(),
            ("::1".to_string(), 8080)
        );
        assert!(split_authority("  ", 443).is_err());
    }

    #[test]
    fn error_response_is_self_describing() {
        let response = error_response(502, "无法连接 github.com（超时）");
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 502 Bad Gateway\r\n"));
        assert!(text.contains("Content-Type: text/plain; charset=utf-8"));
        assert!(text.ends_with("ghx: 无法连接 github.com（超时）\n"));
    }

    // ------------------------------------------------------------------
    // relay integration: a local canned upstream, the proxy in the middle,
    // and a duplex pipe standing in for the browser.
    // ------------------------------------------------------------------

    use crate::certs::CertService;
    use crate::config::Endpoints;
    use tokio::io::DuplexStream;

    fn server() -> Arc<GhxServer> {
        let resolver = DomainResolver::new(
            Endpoints::new(),
            Arc::new(DomainSet::new()),
            crate::logging::noop_sink(),
            Arc::new(|_host: &str, _ips: &[String]| {}),
        );
        GhxServer::new(
            resolver,
            Arc::new(CertService::new()),
            Arc::new(DomainSet::new()),
            crate::logging::noop_sink(),
        )
    }

    /// Serves the canned response for every request on every connection and
    /// returns the bound port. The fake upstream mirrors what the relay
    /// expects: it keeps the connection open until the request says `close`.
    async fn upstream(response: Vec<u8>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let body = response.clone();
                tokio::spawn(async move {
                    let mut scratch = vec![0u8; 8192];
                    loop {
                        match stream.read(&mut scratch).await {
                            Ok(0) => break,
                            Ok(read) => {
                                let _ = stream.write_all(&body).await;
                                let request = &scratch[..read];
                                if request
                                    .windows(17)
                                    .any(|window| window.eq_ignore_ascii_case(b"Connection: close"))
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });
        port
    }

    async fn run_relay(server: Arc<GhxServer>, requests: &[u8]) -> Vec<u8> {
        let (mut browser, proxy_side) = tokio::io::duplex(64 * 1024);
        let worker = tokio::spawn(async move {
            server
                .reverse_http(Conn::new(proxy_side, "test"), "http", 80, None)
                .await;
        });
        browser.write_all(requests).await.unwrap();
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match browser.read(&mut chunk).await {
                Ok(0) => break,
                Ok(read) => out.extend_from_slice(&chunk[..read]),
                Err(_) => break,
            }
        }
        let _ = worker.await;
        out
    }

    #[tokio::test]
    async fn relays_a_length_framed_response() {
        let response =
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\n\r\nhello"
                .to_vec();
        let port = upstream(response).await;
        let request = format!(
            "GET http://127.0.0.1:{port}/hello HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        let server = server();
        let out = run_relay(Arc::clone(&server), request.as_bytes()).await;
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "got {text:?}");
        assert!(text.contains("Content-Type: text/plain\r\n"));
        assert!(text.ends_with("hello"), "got {text:?}");
        assert_eq!(server.stats().snapshot().0, 1);
    }

    #[tokio::test]
    async fn relays_a_chunked_body_byte_for_byte() {
        let response =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
                .to_vec();
        let port = upstream(response).await;
        let request = format!(
            "GET http://127.0.0.1:{port}/chunked HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        let out = run_relay(server(), request.as_bytes()).await;
        let text = String::from_utf8_lossy(&out);
        // The chunk framing must survive untouched: no de-chunking, no re-chunk.
        assert!(
            text.contains("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            "got {text:?}"
        );
    }

    #[tokio::test]
    async fn keeps_the_connection_for_a_second_request() {
        let response =
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: keep-alive\r\n\r\nA".to_vec();
        let port = upstream(response).await;
        let server = server();
        let (mut browser, proxy_side) = tokio::io::duplex(64 * 1024);
        let worker = tokio::spawn({
            let server = Arc::clone(&server);
            async move {
                server
                    .reverse_http(Conn::new(proxy_side, "test"), "http", 80, None)
                    .await;
            }
        });
        let first =
            format!("GET http://127.0.0.1:{port}/one HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        browser.write_all(first.as_bytes()).await.unwrap();
        let mut buffer = vec![0u8; 512];
        let read = browser.read(&mut buffer).await.unwrap();
        let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
        assert!(head.contains("200 OK"), "got {head:?}");
        assert_eq!(server.stats().snapshot().0, 1);

        let second = format!(
            "GET http://127.0.0.1:{port}/two HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        browser.write_all(second.as_bytes()).await.unwrap();
        let read = browser.read(&mut buffer).await.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..read]).contains("200 OK"));
        assert_eq!(server.stats().snapshot().0, 2, "same connection reused");
        drop(browser);
        let _ = worker.await;
    }

    #[tokio::test]
    async fn unreachable_upstream_becomes_a_502() {
        // Bind then drop, so the port is free but nothing listens on it.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let request = format!(
            "GET http://127.0.0.1:{port}/nope HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        let out = run_relay(server(), request.as_bytes()).await;
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
            "got {text:?}"
        );
        assert!(text.contains("无法连接 127.0.0.1"), "got {text:?}");
    }

    #[tokio::test]
    async fn bad_body_framing_is_a_400_before_the_upstream_is_contacted() {
        // A port that is free but has nothing listening on it: if the relay
        // opened the upstream before validating the body, this request would
        // come back as a 502 instead of a 400.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let request = format!(
            "POST http://127.0.0.1:{port}/smuggle HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTransfer-Encoding: chunked\r\nContent-Length: 9\r\nConnection: close\r\n\r\n0\r\n\r\n"
        );
        let out = run_relay(server(), request.as_bytes()).await;
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "got {text:?}"
        );
        assert!(text.contains("Transfer-Encoding"), "got {text:?}");
    }

    #[tokio::test]
    async fn missing_host_is_a_400() {
        let out = run_relay(server(), b"GET /x HTTP/1.1\r\n\r\n").await;
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "got {text:?}"
        );
        assert!(text.contains("缺少 Host"));
    }

    /// Never used at runtime, only to keep the `DuplexStream` import honest on
    /// platforms where the tests above are compiled but skipped.
    #[allow(dead_code)]
    fn _assert_duplex(stream: DuplexStream) -> DuplexStream {
        stream
    }
}
