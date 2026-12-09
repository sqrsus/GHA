use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};

use crate::cert::certs::CertService;
use crate::core::config;

/// Anything the relay can read from and write to: a plain socket, or one with
/// TLS on top. Boxing keeps `Conn` a single concrete type, which is what makes
/// the byte-level relay (and its tests over `tokio::io::duplex`) possible.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

#[derive(Debug)]
pub enum ConnError {
    Timeout,
    Closed,
    TooLong,
    Io(io::Error),
}

impl std::fmt::Display for ConnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnError::Timeout => write!(f, "读取超时"),
            ConnError::Closed => write!(f, "连接已关闭"),
            ConnError::TooLong => write!(f, "请求头过长"),
            ConnError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ConnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConnError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ConnError {
    fn from(e: io::Error) -> Self {
        ConnError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, ConnError>;

/// `Conn` : buffered reads over a possibly-encrypted stream.
/// The io is held as `Option` so the tunnel can take ownership of it and split
/// it into two independently driven halves; every accessor tolerates `None`
/// (already released or aborted) and degrades to a closed connection.
pub struct Conn {
    io: Option<Box<dyn Io>>,
    buf: Vec<u8>,
    /// Reused read buffer (#7): `fill` used to allocate `BUF_SIZE` bytes on
    /// every call, which on a busy proxy is one allocation per read.
    scratch: Vec<u8>,
    /// Filled in by the caller: the SNI for a TLS client connection, or the
    /// upstream host for an outbound one.
    pub host: String,
    pub port: u16,
    pub peer: String,
    peer_certs: Vec<CertificateDer<'static>>,
    closed: bool,
}

impl Conn {
    pub fn new<S: Io + 'static>(stream: S, peer: impl Into<String>) -> Self {
        Self {
            io: Some(Box::new(stream)),
            buf: Vec::new(),
            scratch: vec![0u8; config::BUF_SIZE],
            host: String::new(),
            port: 0,
            peer: peer.into(),
            peer_certs: Vec::new(),
            closed: false,
        }
    }

    pub fn set_peer_certs(&mut self, certs: Vec<CertificateDer<'static>>) {
        self.peer_certs = certs;
    }

    pub fn peer_certs(&self) -> &[CertificateDer<'static>] {
        &self.peer_certs
    }

    /// True while there is buffered data left over from a previous read.
    pub fn has_buffered(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Hands the underlying stream and any buffered bytes to the caller.
    /// Used by the tunnel, which needs to read and write in both directions at
    /// once. The version shares one object across two coroutines; Rust
    /// needs the halves to be owned, so the buffer is drained first.
    pub fn into_parts(mut self) -> (Vec<u8>, Option<Box<dyn Io>>) {
        self.closed = true;
        (std::mem::take(&mut self.buf), self.io.take())
    }

    fn stream(&mut self) -> Result<&mut Box<dyn Io>> {
        self.io
            .as_mut()
            .ok_or_else(|| ConnError::Io(io::Error::new(io::ErrorKind::NotConnected, "已关闭")))
    }

    /// `_fill` — one read into the buffer.
    async fn fill(&mut self, timeout: Option<Duration>) -> Result<bool> {
        // Taken out for the duration of the read so the stream borrow and the
        // buffer borrow do not overlap; capacity is kept, so the buffer is still
        // reused (#7).
        let mut scratch = std::mem::take(&mut self.scratch);
        let stream = self.stream()?;
        let read = match timeout {
            Some(limit) => tokio::time::timeout(limit, stream.read(&mut scratch)).await,
            None => Ok(stream.read(&mut scratch).await),
        };
        let read = match read {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => {
                self.scratch = scratch;
                return Err(ConnError::Io(error));
            }
            Err(_) => {
                self.scratch = scratch;
                return Err(ConnError::Timeout);
            }
        };
        if read == 0 {
            self.scratch = scratch;
            return Ok(false);
        }
        self.buf.extend_from_slice(&scratch[..read]);
        self.scratch = scratch;
        Ok(true)
    }

    /// `read_until` .
    /// Returns the bytes up to and including `sep`. On EOF the remainder is
    /// returned as-is, which is how the relay notices a truncated head; an EOF
    /// on an empty buffer is `Closed`.
    ///
    /// The three outcomes are deliberately distinct so callers cannot confuse
    /// them:
    /// - `Ok(data)` where `data` ends with `sep`: a complete head.
    /// - `Ok(data)` where `data` does *not` end with `sep`: EOF arrived with
    ///   a partial head. Callers detect this with `ends_with` and close.
    /// - `Err(Closed)`: EOF on an empty buffer — the peer sent nothing.
    /// - `Err(Timeout)` / `Err(TooLong)` / `Err(Io)`: the read failed.
    ///
    /// The `limit` is enforced at the top of every iteration, which is also
    /// immediately after every `fill` (a single read can add up to `BUF_SIZE`
    /// bytes, so the buffer can jump past `limit` without the separator ever
    /// appearing). The separator is searched *before* the limit is checked:
    /// a buffer that overshot the limit may still hold the separator inside
    /// it, and that head is perfectly valid.
    pub async fn read_until(
        &mut self,
        sep: &[u8],
        limit: usize,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>> {
        let deadline = timeout.map(|limit| tokio::time::Instant::now() + limit);
        loop {
            // Search first: the separator wins even when the buffer as a
            // whole is over the limit.
            if let Some(index) = find(&self.buf, sep) {
                let end = index + sep.len();
                if end > limit {
                    return Err(ConnError::TooLong);
                }
                let data = self.buf.drain(..end).collect();
                return Ok(data);
            }
            // No separator: reject once the buffer outgrows the limit.
            if self.buf.len() > limit {
                return Err(ConnError::TooLong);
            }
            let remaining = match deadline {
                None => None,
                Some(deadline) => {
                    let now = tokio::time::Instant::now();
                    if deadline <= now {
                        return Err(ConnError::Timeout);
                    }
                    Some(deadline - now)
                }
            };
            if !self.fill(remaining).await? {
                // EOF: hand back whatever is buffered so the relay can notice
                // a truncated head; an empty buffer means the peer closed
                // without sending anything, which is a closed connection.
                if self.buf.is_empty() {
                    return Err(ConnError::Closed);
                }
                return Ok(std::mem::take(&mut self.buf));
            }
            // The loop restarts here, so the separator search and the limit
            // check above both run again right after this fill: a read that
            // jumped the buffer past `limit` without delivering the separator
            // is rejected on the next iteration, and one that delivered the
            // separator inside the limit returns the head.
        }
    }

    /// `read_some` : serve from the buffer first, so bytes that
    /// arrived together with a head are not lost.
    pub async fn read_some(&mut self, size: usize, timeout: Option<Duration>) -> Result<Vec<u8>> {
        if !self.buf.is_empty() {
            let take = size.min(self.buf.len());
            return Ok(self.buf.drain(..take).collect());
        }
        let mut scratch = vec![0u8; size.max(1)];
        let stream = self.stream()?;
        let read = match timeout {
            Some(limit) => tokio::time::timeout(limit, stream.read(&mut scratch)).await,
            None => Ok(stream.read(&mut scratch).await),
        };
        match read {
            Ok(Ok(0)) => Ok(Vec::new()),
            Ok(Ok(read)) => {
                scratch.truncate(read);
                Ok(scratch)
            }
            Ok(Err(error)) => Err(ConnError::Io(error)),
            Err(_) => Err(ConnError::Timeout),
        }
    }

    /// `feed` — push bytes back to the front of the buffer.
    pub fn feed(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.buf.splice(0..0, data.iter().copied());
    }

    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let stream = self.stream()?;
        stream.write_all(data).await?;
        stream.flush().await?;
        Ok(())
    }

    pub async fn drain(&mut self) -> Result<()> {
        let stream = self.stream()?;
        stream.flush().await?;
        Ok(())
    }

    pub async fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(mut stream) = self.io.take() {
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        }
    }

    /// `abort` — drop the socket without a TLS shutdown, used
    /// when a tunnel is torn down mid-flight.
    pub fn abort(&mut self) {
        self.closed = true;
        self.io = None;
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A stream that yields buffered bytes before touching the socket.
/// Needed because the ClientHello sniff already consumed the first bytes: the
/// TLS acceptor has to see them again.
pub struct Prefixed<S> {
    prefix: Vec<u8>,
    offset: usize,
    inner: S,
}

impl<S> Prefixed<S> {
    pub fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            offset: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if self.offset < self.prefix.len() {
            let remaining = self.prefix.len() - self.offset;
            let take = remaining.min(buf.remaining());
            let start = self.offset;
            buf.put_slice(&self.prefix[start..start + take]);
            self.offset += take;
            return std::task::Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Does this prefix look like a TLS handshake record?
/// `None` means "not enough bytes yet". This replaces `parse_client_hello`'s
/// magic-byte check ; `0x16` is the handshake content type and
/// `0x03` the first byte of every TLS version we care about.
pub fn sniff_tls(prefix: &[u8]) -> Option<bool> {
    if prefix.len() < 2 {
        return None;
    }
    Some(prefix[0] == 0x16 && prefix[1] == 0x03)
}

/// Server side: inspect the ClientHello, pick the certificate for its SNI, then
/// drive the handshake. Returns the connection and the SNI (if any).
pub async fn accept(
    prefix: Vec<u8>,
    stream: TcpStream,
    certs: &Arc<CertService>,
) -> Result<(Conn, Option<String>)> {
    let peer = stream
        .peer_addr()
        .map(|address| address.to_string())
        .unwrap_or_else(|_| "?".to_string());
    let prefixed = Prefixed::new(prefix, stream);
    let acceptor =
        tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), prefixed);
    let started = tokio::time::timeout(
        Duration::from_secs_f64(config::TLS_HANDSHAKE_TIMEOUT),
        acceptor,
    )
    .await
    .map_err(|_| ConnError::Timeout)?
    .map_err(|error| ConnError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;

    let sni = started.client_hello().server_name().map(str::to_string);
    let config = certs.config_for_sni(sni.as_deref());
    let stream = tokio::time::timeout(
        Duration::from_secs_f64(config::TLS_HANDSHAKE_TIMEOUT),
        started.into_stream(config),
    )
    .await
    .map_err(|_| ConnError::Timeout)?
    .map_err(|error| ConnError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;

    let mut conn = Conn::new(stream, peer);
    conn.host = sni.clone().unwrap_or_default();
    Ok((conn, sni))
}

/// Client side: connect to an upstream address with the proxy's own client
/// config. The caller supplies the SNI, which `config.DomainConfig::sni_for`
/// may have rewritten or blanked out.
pub async fn connect(
    stream: TcpStream,
    config: Arc<rustls::ClientConfig>,
    server_name: Option<&str>,
    host: &str,
    port: u16,
) -> Result<Conn> {
    let peer = stream
        .peer_addr()
        .map(|address| address.to_string())
        .unwrap_or_else(|_| "?".to_string());
    // No SNI supplied (github.com and api.github.com deliberately send none):
    // rustls still needs a name, and the verify layer ignores name mismatches,
    // so the connection's own host is the closest truthful value.
    let name = server_name.unwrap_or(host);
    let server_name = ServerName::try_from(name)
        .map_err(|_| ConnError::Io(io::Error::new(io::ErrorKind::InvalidInput, "域名不可用")))?
        .to_owned();
    let connector = tokio_rustls::TlsConnector::from(config);
    let stream = tokio::time::timeout(
        Duration::from_secs_f64(config::CONNECT_TIMEOUT),
        connector.connect(server_name, stream),
    )
    .await
    .map_err(|_| ConnError::Timeout)?
    .map_err(|error| ConnError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;

    let peer_certs = stream
        .get_ref()
        .1
        .peer_certificates()
        .map(|certs| certs.to_vec())
        .unwrap_or_default();
    let mut conn = Conn::new(stream, peer);
    conn.host = host.to_string();
    conn.port = port;
    conn.set_peer_certs(peer_certs);
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_until_separator_and_keeps_the_rest() {
        let (mut client, server) = tokio::io::duplex(1024);
        client.write_all(b"head\r\n\r\nbody").await.unwrap();
        let mut conn = Conn::new(server, "test");
        let head = conn.read_until(b"\r\n\r\n", 1024, None).await.unwrap();
        assert_eq!(head, b"head\r\n\r\n");
        let body = conn.read_some(64, None).await.unwrap();
        assert_eq!(body, b"body");
    }

    #[tokio::test]
    async fn eof_with_partial_data_returns_it() {
        let (mut client, server) = tokio::io::duplex(64);
        client.write_all(b"partial").await.unwrap();
        drop(client);
        let mut conn = Conn::new(server, "test");
        let data = conn.read_until(b"\r\n\r\n", 1024, None).await.unwrap();
        assert_eq!(data, b"partial");
    }

    #[tokio::test]
    async fn eof_on_empty_buffer_is_closed() {
        let (client, server) = tokio::io::duplex(64);
        drop(client);
        let mut conn = Conn::new(server, "test");
        let error = conn.read_until(b"\r\n\r\n", 1024, None).await.unwrap_err();
        assert!(matches!(error, ConnError::Closed));
    }

    #[tokio::test]
    async fn oversized_head_is_rejected() {
        let (mut client, server) = tokio::io::duplex(4096);
        client.write_all(&vec![b'a'; 512]).await.unwrap();
        let mut conn = Conn::new(server, "test");
        // No separator will ever arrive, and the buffer outgrows the limit.
        let error = conn.read_until(b"\r\n\r\n", 256, None).await.unwrap_err();
        assert!(matches!(error, ConnError::TooLong));
    }

    #[tokio::test]
    async fn a_single_fill_overshooting_the_limit_is_rejected() {
        // The separator never arrives and one read delivers more than `limit`
        // bytes at once: the post-fill check must reject it without spinning.
        let (mut client, server) = tokio::io::duplex(4096);
        client.write_all(&vec![b'a'; 4096]).await.unwrap();
        let mut conn = Conn::new(server, "test");
        let error = conn.read_until(b"\r\n\r\n", 256, None).await.unwrap_err();
        assert!(matches!(error, ConnError::TooLong));
    }

    #[tokio::test]
    async fn overshoot_with_separator_inside_the_limit_returns_the_head() {
        // One read delivers more than `limit` bytes, but the separator sits
        // inside the limit: the head is returned and the remainder stays
        // buffered for the next read.
        let (mut client, server) = tokio::io::duplex(4096);
        let mut payload = vec![b'a'; 100];
        payload.extend_from_slice(b"head\r\n\r\n");
        payload.extend_from_slice(&[b'a'; 200]);
        client.write_all(&payload).await.unwrap();
        let mut conn = Conn::new(server, "test");
        let head = conn.read_until(b"\r\n\r\n", 128, None).await.unwrap();
        // 100 'a's + "head" + the 4-byte separator.
        assert_eq!(head.len(), 108);
        assert!(head.ends_with(b"head\r\n\r\n"));
        assert!(head.starts_with(&[b'a'; 100][..]));
        let rest = conn.read_some(4096, None).await.unwrap();
        assert_eq!(rest, &[b'a'; 200][..]);
    }

    #[tokio::test]
    async fn nothing_to_read_times_out() {
        let (_client, server) = tokio::io::duplex(64);
        let mut conn = Conn::new(server, "test");
        let error = conn
            .read_until(b"\r\n\r\n", 1024, Some(Duration::from_millis(20)))
            .await
            .unwrap_err();
        assert!(matches!(error, ConnError::Timeout));
    }

    #[tokio::test]
    async fn feed_prepends() {
        let (mut client, server) = tokio::io::duplex(64);
        client.write_all(b"tail\r\n\r\n").await.unwrap();
        let mut conn = Conn::new(server, "test");
        conn.feed(b"head\r\n\r\n");
        let first = conn.read_until(b"\r\n\r\n", 1024, None).await.unwrap();
        assert_eq!(first, b"head\r\n\r\n");
        let second = conn.read_until(b"\r\n\r\n", 1024, None).await.unwrap();
        assert_eq!(second, b"tail\r\n\r\n");
    }

    #[test]
    fn tls_sniffing_needs_two_bytes() {
        assert_eq!(sniff_tls(&[]), None);
        assert_eq!(sniff_tls(&[0x16]), None);
        assert_eq!(sniff_tls(&[0x16, 0x03]), Some(true));
        assert_eq!(sniff_tls(b"GET "), Some(false));
        assert_eq!(sniff_tls(&[0x15, 0x03]), Some(false));
    }

    #[tokio::test]
    async fn prefixed_stream_replays_then_reads() {
        let (mut client, server) = tokio::io::duplex(64);
        client.write_all(b"live").await.unwrap();
        let mut prefixed = Prefixed::new(b"cached".to_vec(), server);
        let mut out = Vec::new();
        let mut chunk = [0u8; 16];
        let read = prefixed.read(&mut chunk).await.unwrap();
        out.extend_from_slice(&chunk[..read]);
        let read = prefixed.read(&mut chunk).await.unwrap();
        out.extend_from_slice(&chunk[..read]);
        assert_eq!(out, b"cachedlive");
    }
}
