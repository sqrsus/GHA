//! Port of `server.py` — the five-listener GitHub accelerator.
//!
//! Split (#10) out of the former single 1700-line `proxy.rs` into:
//! * [`message`] — request/response parsing, framing, helpers;
//! * [`relay`] — upstream connection, body relay, CONNECT tunnel;
//! * this module — the listener set, dispatch and per-connection handlers.

mod message;
mod relay;

pub use message::{Request, Response, ProxyError, split_authority, is_pac_request};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::certs::CertService;
use crate::config::{self, DomainSet};
use crate::logging::LogFn;
use crate::proxy::message::{error_response, split_crlf, Stats, HEAD_END, MAX_HELLO};
use crate::proxy::relay::peer_of;
use crate::resolver::DomainResolver;
use crate::tls::{self, Conn, ConnError};

/// Decrements the live-connection counter when a relay task finishes or is
/// aborted on shutdown. Tokio drops the task future, so `Drop` always runs.
struct ConnectionGuard(Arc<Stats>);

impl ConnectionGuard {
    fn new(stats: Arc<Stats>) -> Self {
        stats.connection_opened();
        Self(stats)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.connection_closed();
    }
}

#[derive(Clone)]
enum Kind {
    Https,
    Http,
    Proxy,
    Git,
    Ssh,
}

pub struct GhxServer {
    resolver: Arc<DomainResolver>,
    certs: Arc<CertService>,
    domain_set: Arc<DomainSet>,
    host: String,
    stats: Arc<Stats>,
    log: LogFn,
    ports: Mutex<BTreeMap<String, u16>>,
    closing: Arc<AtomicBool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl GhxServer {
    /// `GhxServer.__init__` (`server.py:199`).
    pub fn new(
        resolver: Arc<DomainResolver>,
        certs: Arc<CertService>,
        domain_set: Arc<DomainSet>,
        log: LogFn,
    ) -> Arc<Self> {
        Arc::new(Self {
            resolver,
            certs,
            domain_set,
            host: "127.0.0.1".to_string(),
            stats: Arc::new(Stats::default()),
            log,
            ports: Mutex::new(BTreeMap::new()),
            closing: Arc::new(AtomicBool::new(false)),
            tasks: Mutex::new(Vec::new()),
        })
    }

    pub fn stats(&self) -> Arc<Stats> {
        Arc::clone(&self.stats)
    }

    pub fn ports(&self) -> BTreeMap<String, u16> {
        self.ports.lock().expect("port lock").clone()
    }

    pub fn port(&self, name: &str) -> u16 {
        self.ports
            .lock()
            .expect("port lock")
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    /// `start` (`server.py:216`): pick every port up front, bind all five, and
    /// only then start accepting.
    ///
    /// `strict` refuses to fall back to a higher HTTPS port. That is the
    /// hosts-file mode: the hosts entries carry no port, so a browser would
    /// still dial 443 and nothing would answer. In PAC mode the port is
    /// advertised, so falling back is fine.
    pub async fn start(self: &Arc<Self>, strict: bool) -> Result<BTreeMap<String, u16>, String> {
        // Bind each port for real as it is chosen (#5): the socket stays owned
        // by the returned listener, so nothing can steal the port between the
        // probe and the bind.
        let (https_listener, https_port) = config::bind_port(
            config::HTTPS_PORT_BASE,
            &[],
            self.host.as_str(),
        )
        .await?;
        if strict && https_port != config::HTTPS_PORT_BASE {
            return Err(format!(
                "端口 {} 已被占用，浏览器只会连到这个端口，请先腾出它再启动",
                config::HTTPS_PORT_BASE
            ));
        }
        let mut used: Vec<u16> = vec![https_port];
        let (http_listener, http_port) = config::bind_port(
            config::HTTP_PORT_BASE,
            &used,
            self.host.as_str(),
        )
        .await?;
        used.push(http_port);
        let (git_listener, git_port) = config::bind_port(
            config::GIT_PORT_BASE,
            &used,
            self.host.as_str(),
        )
        .await?;
        used.push(git_port);
        let (ssh_listener, ssh_port) = config::bind_port(
            config::SSH_PORT_BASE,
            &used,
            self.host.as_str(),
        )
        .await?;
        used.push(ssh_port);
        let (proxy_listener, proxy_port) = config::bind_port(
            config::PROXY_PORT_BASE,
            &used,
            self.host.as_str(),
        )
        .await?;

        let mut ports = BTreeMap::new();
        ports.insert("https".to_string(), https_port);
        ports.insert("http".to_string(), http_port);
        ports.insert("git".to_string(), git_port);
        ports.insert("ssh".to_string(), ssh_port);
        ports.insert("proxy".to_string(), proxy_port);
        *self.ports.lock().expect("port lock") = ports.clone();

        self.spawn_acceptor(https_listener, Kind::Https);
        self.spawn_acceptor(http_listener, Kind::Http);
        self.spawn_acceptor(proxy_listener, Kind::Proxy);
        self.spawn_acceptor(git_listener, Kind::Git);
        self.spawn_acceptor(ssh_listener, Kind::Ssh);
        Ok(ports)
    }

    fn spawn_acceptor(self: &Arc<Self>, listener: TcpListener, kind: Kind) {
        let me = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                if me.closing.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept().await {
                    Ok((stream, _addr)) => {
                        let _ = stream.set_nodelay(true);
                        let worker = Arc::clone(&me);
                        let kind = kind.clone();
                        let task = tokio::spawn(async move {
                            let _guard = ConnectionGuard::new(worker.stats());
                            worker.dispatch(kind, stream).await;
                        });
                        me.track(task);
                    }
                    Err(_) => {
                        if me.closing.load(Ordering::SeqCst) {
                            return;
                        }
                        // A transient accept error (EMFILE, ECONNABORTED) must
                        // not kill the listener.
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        });
        self.track(handle);
    }

    fn track(&self, handle: JoinHandle<()>) {
        let mut tasks = self.tasks.lock().expect("task lock");
        if tasks.len() > 512 {
            tasks.retain(|task| !task.is_finished());
        }
        tasks.push(handle);
    }

    /// `stop` (`server.py:259`): stop accepting, then abort every live
    /// connection. Aborting the task drops the socket, which is what the Python
    /// version's `conn.abort()` achieves.
    pub async fn stop(&self) {
        self.closing.store(true, Ordering::SeqCst);
        let tasks: Vec<JoinHandle<()>> = self.tasks.lock().expect("task lock").drain(..).collect();
        for task in tasks {
            task.abort();
        }
    }

    async fn dispatch(self: Arc<Self>, kind: Kind, stream: TcpStream) {
        match kind {
            Kind::Https => self.handle_https(stream).await,
            Kind::Http => self.handle_http(stream).await,
            Kind::Proxy => self.handle_proxy(stream).await,
            Kind::Git => self.handle_git(stream).await,
            Kind::Ssh => self.handle_ssh(stream).await,
        }
    }

    /// `_handle_https` (`server.py:274`).
    async fn handle_https(&self, mut stream: TcpStream) {
        let peer = peer_of(&stream);
        let mut prefix: Vec<u8> = Vec::new();
        let mut chunk = vec![0u8; 4096];
        loop {
            let read = timeout(
                Duration::from_secs_f64(config::HEAD_TIMEOUT),
                stream.read(&mut chunk),
            )
            .await;
            let read = match read {
                Ok(Ok(0)) => return,
                Ok(Ok(read)) => read,
                Ok(Err(_)) | Err(_) => return,
            };
            prefix.extend_from_slice(&chunk[..read]);
            match tls::sniff_tls(&prefix) {
                None => {
                    if prefix.len() >= MAX_HELLO {
                        return;
                    }
                }
                Some(false) => {
                    // Plain HTTP arriving on 443: the Python version falls
                    // through to the reverse proxy in http mode.
                    let mut conn = Conn::new(stream, peer);
                    conn.feed(&prefix);
                    self.reverse_http(conn, "http", 80, None).await;
                    return;
                }
                Some(true) => break,
            }
        }

        match tls::accept(prefix, stream, &self.certs).await {
            Ok((conn, _sni)) => self.reverse_http(conn, "https", 443, None).await,
            Err(error) => {
                if !matches!(error, ConnError::Io(_)) {
                    (self.log)(&format!("https 握手异常：{error}"));
                }
            }
        }
    }

    /// `_handle_http` (`server.py:313`).
    async fn handle_http(&self, stream: TcpStream) {
        let peer = peer_of(&stream);
        let conn = Conn::new(stream, peer);
        self.reverse_http(conn, "http", 80, None).await;
    }

    /// `_handle_proxy` (`server.py:324`).
    async fn handle_proxy(&self, stream: TcpStream) {
        let peer = peer_of(&stream);
        let mut conn = Conn::new(stream, peer);
        let head = match conn
            .read_until(
                HEAD_END,
                config::MAX_HEADER,
                Some(Duration::from_secs_f64(config::HEAD_TIMEOUT)),
            )
            .await
        {
            Ok(head) if head.ends_with(HEAD_END) => head,
            _ => return,
        };
        let first_line = String::from_utf8_lossy(split_crlf(&head).first().copied().unwrap_or(b""))
            .into_owned();
        let parts: Vec<&str> = first_line.split(' ').collect();
        if parts.len() < 2 {
            return;
        }
        let method = parts[0].to_ascii_uppercase();
        let target = parts[1];
        if method == "CONNECT" {
            match split_authority(target, 443) {
                Ok((host, port)) => self.tunnel(conn, &host, port).await,
                Err(error) => {
                    let _ = conn.write(&error_response(error.status, &error.message)).await;
                }
            }
            return;
        }
        if is_pac_request(target.as_bytes()) {
            self.serve_pac(&mut conn).await;
            return;
        }
        self.reverse_http(conn, "http", 80, Some(head)).await;
    }

    /// `_handle_git` / `_handle_ssh` (`server.py:352`).
    async fn handle_git(&self, stream: TcpStream) {
        self.raw_reverse(stream, "github.com", 9418).await;
    }

    async fn handle_ssh(&self, stream: TcpStream) {
        self.raw_reverse(stream, "github.com", 22).await;
    }
}
