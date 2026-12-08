//! Port of `dnsclient.py` — several encrypted-DNS sources raced together.
//!
//! Differences from the Python original, all deliberate and behaviour-neutral:
//! * the blocking `urllib` calls move to async rustls + a hand-rolled HTTP/1.1
//!   GET, so the 16-thread pool disappears;
//! * `asyncio.wait(FIRST_COMPLETED)` becomes a `JoinSet` loop, which is
//!   cancel-safe in exactly the same way.
//!
//! Everything else — the four endpoints, the 0.6 s grace window after the first
//! answer, the per-`(server, domain)` TTL cache, the dead-server quarantine and
//! even the duplicated `STATE_TTL` branches — is kept identical.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::config;
use crate::http1::{self, HttpError};
use crate::net;

/// How long an idle per-key serialization lock stays in the map (#4).
const LOCK_TTL: Duration = Duration::from_secs(3600);

/// `dnsclient.py:57`
pub const DOH_SERVERS: &[(&str, &str)] = &[
    ("doh.pub", "https://doh.pub/dns-query"),
    ("alidns", "https://dns.alidns.com/resolve"),
    ("cloudflare", "https://cloudflare-dns.com/dns-query"),
    ("google", "https://dns.google/resolve"),
];

pub const SYSTEM_SERVER: &str = "system";
pub const RESOLVE_GRACE: f64 = 0.6;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DnsError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("TLS 失败：{0}")]
    Tls(String),
}

// `ring` is required (not `aws-lc-rs`) because the Windows cross-build must not
// depend on cmake/nasm. rustls marks the ring provider deprecated because it
// lacks post-quantum key exchange; that is an acceptable trade-off for a LAN
// tool and is recorded in the porting notes.
#[allow(deprecated)]
fn client_config() -> Result<Arc<rustls::ClientConfig>, DnsError> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    // `ring` (not `aws-lc-rs`) keeps the Windows cross-build free of cmake/nasm.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for certificate in native.certs {
        let _ = roots.add(certificate);
    }
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| DnsError::Tls(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

fn split_https_url(url: &str) -> Result<(String, u16, String), DnsError> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| DnsError::Message(format!("不是 https 地址：{url}")))?;
    let (authority, mut path) = match rest.find('/') {
        Some(index) => (&rest[..index], rest[index..].to_string()),
        None => (rest, "/".to_string()),
    };
    if path.is_empty() {
        path.push('/');
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| DnsError::Message(format!("端口非法：{port}")))?,
        ),
        None => (authority.to_string(), 443),
    };
    Ok((host, port, path))
}

/// `_doh_query` (`dnsclient.py:73`) — JSON API over HTTPS, no proxy.
pub async fn doh_query(
    endpoint: &str,
    domain: &str,
    timeout_secs: f64,
) -> Result<(Vec<String>, f64), DnsError> {
    let (host, port, path) = split_https_url(endpoint)?;
    // Python interpolates the domain verbatim; keep that (no percent-encoding)
    // so the query string matches byte for byte.
    let target = format!("{path}?name={domain}&type=A");
    let request = http1::build_get(&host, &target, &format!("gha/{}", config::VERSION));

    let fetch = async {
        let mut addresses = tokio::net::lookup_host((host.as_str(), port)).await?;
        let address = addresses
            .next()
            .ok_or_else(|| DnsError::Message(format!("{host} 没有可用地址")))?;
        let tcp = TcpStream::connect(address).await?;
        let _ = tcp.set_nodelay(true);
        let server_name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| DnsError::Tls(format!("非法服务名：{host}")))?;
        let connector = TlsConnector::from(client_config()?);
        let mut tls = connector
            .connect(server_name, tcp)
            .await
            .map_err(|error| DnsError::Tls(error.to_string()))?;
        tls.write_all(request.as_bytes()).await?;
        tls.flush().await?;
        let raw = http1::read_all_capped(&mut tls, MAX_BODY).await?;
        let (head_bytes, remainder) =
            http1::split_head(&raw).ok_or(HttpError::IncompleteHead)?;
        let head = http1::parse_head(head_bytes)?;
        if head.status != 200 {
            return Err(DnsError::Message(format!("HTTP {}", head.status)));
        }
        let body = if head.is_chunked() {
            http1::decode_chunked(remainder)?
        } else {
            remainder.to_vec()
        };
        Ok::<Vec<u8>, DnsError>(body)
    };

    let body = timeout(Duration::from_secs_f64(timeout_secs), fetch)
        .await
        .map_err(|_| DnsError::Message("解析超时".to_string()))??;
    parse_doh_payload(&body)
}

/// Parses the DoH JSON body. Skips non-`A` answers, non-public addresses and
/// keeps the smallest TTL seen (starting from `DNS_TTL_MIN`, like Python).
pub fn parse_doh_payload(body: &[u8]) -> Result<(Vec<String>, f64), DnsError> {
    let payload: Value = serde_json::from_slice(body)
        .map_err(|error| DnsError::Message(format!("响应不是 JSON：{error}")))?;
    let status = payload
        .get("Status")
        .or_else(|| payload.get("status"))
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    if status != 0 {
        return Err(DnsError::Message(format!("状态码 {status}")));
    }
    let answers = payload
        .get("Answer")
        .or_else(|| payload.get("answer"))
        .and_then(|value| value.as_array());
    let mut addresses = Vec::new();
    let mut ttl = config::DNS_TTL_MIN;
    for answer in answers.into_iter().flatten() {
        if answer.get("type").and_then(|value| value.as_i64()) != Some(1) {
            continue;
        }
        let Some(data) = answer.get("data").and_then(|value| value.as_str()) else {
            continue;
        };
        let data = data.trim();
        if !net::is_public_ipv4(data) {
            continue;
        }
        addresses.push(data.to_string());
        if let Some(value) = answer.get("TTL").and_then(|value| value.as_f64()) {
            if value > 0.0 {
                ttl = ttl.min(value);
            }
        }
    }
    Ok((addresses, ttl))
}

/// `_system_query` (`dnsclient.py:101`) — A records only, public addresses only.
pub async fn system_query(domain: &str) -> Result<(Vec<String>, f64), DnsError> {
    let infos = tokio::net::lookup_host((domain, 0)).await?;
    let mut addresses = Vec::new();
    for info in infos {
        if let std::net::IpAddr::V4(address) = info.ip() {
            let text = address.to_string();
            if net::is_public_ipv4(&text) {
                addresses.push(text);
            }
        }
    }
    Ok((addresses, config::DNS_TTL_MIN * 2.0))
}

type LookupKey = (String, String);
/// A per-key serialization lock plus the time it was last used (#4 pruning).
type LockEntry = (Arc<Mutex<()>>, Instant);

/// Small LRU for lookup results (#4): evicts the oldest entry at the cap
/// instead of wiping every cached domain at once.
struct LookupCache {
    cap: usize,
    map: HashMap<LookupKey, (Vec<String>, Instant)>,
    order: VecDeque<LookupKey>,
}

impl LookupCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &LookupKey) -> Option<&(Vec<String>, Instant)> {
        if self.map.contains_key(key) {
            self.order.retain(|entry| entry != key);
            self.order.push_back(key.clone());
        }
        self.map.get(key)
    }

    fn insert(&mut self, key: LookupKey, value: (Vec<String>, Instant)) {
        if self.map.contains_key(&key) {
            self.order.retain(|entry| entry != &key);
        } else if self.map.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

pub struct DnsClient {
    timeout: f64,
    lookups: Mutex<LookupCache>,
    state: Mutex<HashMap<String, (bool, Instant)>>,
    /// Per-key serialization locks, timestamped so stale entries get pruned
    /// instead of accumulating forever (#4).
    locks: Mutex<HashMap<LookupKey, LockEntry>>,
}

impl DnsClient {
    pub fn new() -> Self {
        Self::with_timeout(config::DNS_RESOLVE_TIMEOUT)
    }

    pub fn with_timeout(timeout: f64) -> Self {
        Self {
            timeout,
            lookups: Mutex::new(LookupCache::new(4096)),
            state: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn servers(&self) -> Vec<String> {
        let mut names: Vec<String> = DOH_SERVERS
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
        names.push(SYSTEM_SERVER.to_string());
        names
    }

    async fn available(&self, server: &str) -> bool {
        let mut state = self.state.lock().await;
        match state.get(server) {
            None => true,
            Some((ok, expires)) => {
                if Instant::now() > *expires {
                    state.remove(server);
                    true
                } else {
                    *ok
                }
            }
        }
    }

    /// `_mark` (`dnsclient.py:123`). Python computes
    /// `ttl = STATE_TTL if not ok else STATE_TTL`, i.e. both branches are the
    /// same; kept as-is so quarantine timing matches.
    async fn mark(&self, server: &str, ok: bool) {
        let expires = Instant::now() + Duration::from_secs_f64(config::STATE_TTL);
        self.state
            .lock()
            .await
            .insert(server.to_string(), (ok, expires));
    }

    async fn lookup(&self, server: &str, domain: &str) -> Result<Vec<String>, DnsError> {
        let key = (server.to_string(), domain.to_string());
        if let Some((addresses, expires)) = self.lookups.lock().await.get(&key) {
            if Instant::now() < *expires {
                return Ok(addresses.clone());
            }
        }
        let lock = {
            let mut locks = self.locks.lock().await;
            // Prune stale entries instead of letting the map grow forever (#4).
            if locks.len() > 8192 {
                let now = Instant::now();
                locks.retain(|_, (_, stamp)| now.duration_since(*stamp) < LOCK_TTL);
            }
            let entry = locks
                .entry(key.clone())
                .or_insert_with(|| (Arc::new(Mutex::new(())), Instant::now()));
            entry.1 = Instant::now();
            entry.0.clone()
        };
        let _guard = lock.lock().await;
        if let Some((addresses, expires)) = self.lookups.lock().await.get(&key) {
            if Instant::now() < *expires {
                return Ok(addresses.clone());
            }
        }

        let result = if server == SYSTEM_SERVER {
            system_query(domain).await
        } else {
            let endpoint = DOH_SERVERS
                .iter()
                .find(|(name, _)| name == &server)
                .map(|(_, url)| *url)
                .ok_or_else(|| DnsError::Message(format!("未知 DNS 源：{server}")))?;
            doh_query(endpoint, domain, self.timeout).await
        };

        let (addresses, ttl) = match result {
            Ok(value) => value,
            Err(error) => {
                self.mark(server, false).await;
                return Err(DnsError::Message(format!("{server}: {error}")));
            }
        };
        self.mark(server, true).await;

        let now = Instant::now();
        let expires = if addresses.is_empty() {
            now + Duration::from_secs_f64(config::DNS_EMPTY_TTL)
        } else {
            let ttl = ttl.clamp(config::DNS_TTL_MIN, config::DNS_TTL_MAX);
            now + Duration::from_secs_f64(ttl)
        };
        let mut lookups = self.lookups.lock().await;
        lookups.insert(key, (addresses.clone(), expires));
        Ok(addresses)
    }

    pub async fn reset_state(&self) {
        self.state.lock().await.clear();
        self.lookups.lock().await.clear();
    }

    /// `DnsClient.resolve` (`dnsclient.py:161`): race every healthy source,
    /// take the first batch, then allow a 0.6 s grace window for the rest.
    pub async fn resolve(self: &Arc<Self>, domain: &str) -> Vec<String> {
        let mut servers = Vec::new();
        for server in self.servers() {
            if self.available(&server).await {
                servers.push(server);
            }
        }
        if servers.is_empty() {
            return Vec::new();
        }

        let mut set = JoinSet::new();
        for server in servers {
            let client = Arc::clone(self);
            let domain = domain.to_string();
            let name = server.clone();
            set.spawn(async move {
                let result = client.lookup(&name, &domain).await;
                (name, result)
            });
        }

        let deadline = Instant::now() + Duration::from_secs_f64(self.timeout);
        let mut grace: Option<Instant> = None;
        let mut seen: Vec<String> = Vec::new();
        let mut seen_set: HashSet<String> = HashSet::new();

        loop {
            if set.is_empty() {
                break;
            }
            let now = Instant::now();
            let limit = match grace {
                Some(grace_at) => grace_at.min(deadline),
                None => deadline,
            };
            if now >= limit {
                break;
            }
            match timeout(limit - now, set.join_next()).await {
                Ok(Some(Ok((_name, Ok(addresses))))) => {
                    for address in addresses {
                        if seen_set.insert(address.clone()) {
                            seen.push(address);
                        }
                    }
                }
                // A failed source is simply skipped; it was already marked dead.
                Ok(Some(Ok((_name, Err(_))))) => {}
                Ok(Some(Err(_))) => {}
                Ok(None) => break,
                Err(_) => break,
            }
            if !seen.is_empty() && grace.is_none() {
                grace = Some(Instant::now() + Duration::from_secs_f64(RESOLVE_GRACE));
            }
        }

        set.abort_all();
        while set.join_next().await.is_some() {}
        seen
    }
}

impl Default for DnsClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_answer_list_and_keeps_smallest_ttl() {
        let body = br#"{
            "Status": 0,
            "Answer": [
                {"name": "github.com.", "type": 1, "TTL": 60, "data": "140.82.112.3"},
                {"name": "github.com.", "type": 1, "TTL": 20, "data": "140.82.112.4"},
                {"name": "github.com.", "type": 5, "TTL": 60, "data": "alias.github.com."},
                {"name": "github.com.", "type": 1, "TTL": 60, "data": "10.0.0.1"},
                {"name": "github.com.", "type": 28, "TTL": 60, "data": "2001:db8::1"}
            ]
        }"#;
        let (addresses, ttl) = parse_doh_payload(body).expect("payload");
        assert_eq!(addresses, vec!["140.82.112.3", "140.82.112.4"]);
        assert_eq!(ttl, 20.0);
    }

    #[test]
    fn parses_lowercase_keys() {
        let body = br#"{"status":0,"answer":[{"type":1,"data":"185.199.108.133"}]}"#;
        let (addresses, ttl) = parse_doh_payload(body).expect("payload");
        assert_eq!(addresses, vec!["185.199.108.133"]);
        assert_eq!(ttl, config::DNS_TTL_MIN);
    }

    #[test]
    fn rejects_non_zero_status() {
        let body = br#"{"Status": 3}"#;
        assert!(parse_doh_payload(body).is_err());
    }

    #[test]
    fn rejects_garbage_json() {
        assert!(parse_doh_payload(b"not json").is_err());
    }

    #[test]
    fn splits_doh_endpoints() {
        let (host, port, path) = split_https_url("https://doh.pub/dns-query").expect("url");
        assert_eq!(host, "doh.pub");
        assert_eq!(port, 443);
        assert_eq!(path, "/dns-query");

        let (host, port, path) = split_https_url("https://dns.google/resolve").expect("url");
        assert_eq!(host, "dns.google");
        assert_eq!(path, "/resolve");
        assert_eq!(port, 443);
    }

    #[tokio::test]
    async fn system_query_returns_only_public_v4() {
        // `localhost` resolves to 127.0.0.1, which is filtered out.
        let (addresses, ttl) = system_query("localhost").await.expect("query");
        assert!(addresses.is_empty());
        assert_eq!(ttl, 60.0);
    }

    #[tokio::test]
    async fn mark_quarantines_a_failing_source() {
        let client = DnsClient::new();
        assert!(client.available("google").await);
        client.mark("google", false).await;
        assert!(!client.available("google").await);
        client.mark("google", true).await;
        assert!(client.available("google").await);
    }

    #[tokio::test]
    async fn cache_hits_do_not_touch_the_network() {
        let client = DnsClient::new();
        let expires = Instant::now() + Duration::from_secs(30);
        client.lookups.lock().await.insert(
            ("google".to_string(), "github.com".to_string()),
            (vec!["140.82.112.3".to_string()], expires),
        );
        let addresses = client.lookup("google", "github.com").await.expect("hit");
        assert_eq!(addresses, vec!["140.82.112.3"]);
    }
}
