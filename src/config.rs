//! Port of `config.py` — constants, domain policy tables and matching.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::SystemTime;

use tokio::net::TcpListener;

pub const VERSION: &str = "0.9.7";

pub const SSH_PORT_BASE: u16 = 22;
pub const GIT_PORT_BASE: u16 = 9418;
pub const HTTP_PORT_BASE: u16 = 80;
pub const HTTPS_PORT_BASE: u16 = 443;
pub const PROXY_PORT_BASE: u16 = 38457;
pub const PAC_PATH: &str = "/proxy.pac";

pub const MAX_HEADER: usize = 64 * 1024;
pub const BUF_SIZE: usize = 64 * 1024;
pub const CLIENT_IDLE_TIMEOUT: f64 = 120.0;
pub const HEAD_TIMEOUT: f64 = 30.0;
pub const CONNECT_TIMEOUT: f64 = 10.0;
pub const SPEED_CONNECT_TIMEOUT: f64 = 5.0;
pub const DNS_RESOLVE_TIMEOUT: f64 = 4.0;
pub const TLS_HANDSHAKE_TIMEOUT: f64 = 10.0;

pub const MAX_IP_COUNT: usize = 3;
pub const MAX_CANDIDATES: usize = 8;
pub const DOMAIN_ADDRESS_TTL: f64 = 600.0;
pub const ELAPSED_TTL_OK: f64 = 300.0;
pub const ELAPSED_TTL_BAD: f64 = 60.0;
pub const DNS_TTL_MIN: f64 = 30.0;
pub const DNS_TTL_MAX: f64 = 600.0;
pub const DNS_EMPTY_TTL: f64 = 2.0;
pub const STATE_TTL: f64 = 300.0;
pub const REFRESH_PAUSE: f64 = 1.0;

pub const CA_SUBJECT: &str = "/CN=GHA";

/// State directory: `GHX_HOME` overrides the executable's directory.
/// Python resolves this once at import time; we resolve it per call so tests
/// and the GUI can point it elsewhere before start-up.
pub fn home_dir() -> PathBuf {
    match std::env::var_os("GHX_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => app_dir(),
    }
}

/// #13: canonicalize so a symlinked or junctioned executable path does not
/// silently move the state directory; a failure falls back to the raw path.
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            std::fs::canonicalize(&path).ok().map(|canonical| {
                canonical
                    .parent()
                    .map(|parent| parent.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."))
            })
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn hints_file() -> PathBuf {
    home_dir().join("domains.json")
}

pub fn ca_dir() -> PathBuf {
    home_dir().join("cacert")
}

pub fn ca_cert_file() -> PathBuf {
    ca_dir().join("ghx.crt")
}

pub fn ca_key_file() -> PathBuf {
    ca_dir().join("ghx.key")
}

pub fn leaf_dir() -> PathBuf {
    ca_dir().join("leaf")
}

pub const CORE_DOMAINS: &[&str] = &[
    "github.com",
    "api.github.com",
    "github.githubassets.com",
    "avatars.githubusercontent.com",
    "camo.githubusercontent.com",
    "raw.githubusercontent.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
];

pub const HOSTS_DOMAINS: &[&str] = &[
    "github.com",
    "www.github.com",
    "api.github.com",
    "gist.github.com",
    "githubstatus.com",
    "vscode-auth.github.com",
    "github.githubassets.com",
    "collector.github.com",
    "avatars.githubusercontent.com",
    "camo.githubusercontent.com",
    "favicons.githubusercontent.com",
    "raw.githubusercontent.com",
    "gist.githubusercontent.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "media.githubusercontent.com",
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

pub const WILDCARD_DOMAINS: &[&str] = &[
    "*.github.com",
    "*.githubusercontent.com",
    "*.githubassets.com",
    "*.github.io",
    "*.githubapp.com",
];

/// Per-domain connection policy (`DomainConfig` in `config.py:63`).
///
/// Only the TLS knobs survive. The Python table also carried `ip` / `timeout` /
/// `destination` / `status` / `content_type` / `content_value`, but nothing in
/// this build reads them — the resolver owns addresses, the listener set owns
/// timeouts and the relay owns responses. Carrying them would advertise policy
/// that silently does nothing.
#[derive(Clone, Debug)]
pub struct DomainConfig {
    pub tls_sni: bool,
    pub tls_sni_pattern: String,
    pub tls_ignore_name_mismatch: bool,
}

impl DomainConfig {
    pub fn new(tls_sni: bool) -> Self {
        Self {
            tls_sni,
            tls_sni_pattern: String::new(),
            tls_ignore_name_mismatch: false,
        }
    }

    pub fn ignore_name_mismatch(mut self) -> Self {
        self.tls_ignore_name_mismatch = true;
        self
    }

    /// `config.py:74` — expand `@domain` / `@ipaddress` / `@random`.
    ///
    /// Returns `None` when SNI is disabled or the expansion is empty, which the
    /// caller maps to "send no SNI at all".
    pub fn sni_for(&self, domain: &str, address: &str) -> Option<String> {
        if !self.tls_sni {
            return None;
        }
        let pattern = if self.tls_sni_pattern.is_empty() {
            "@domain"
        } else {
            self.tls_sni_pattern.as_str()
        };
        let mut value = pattern.to_string();
        if value.contains("@domain") {
            value = value.replace("@domain", domain);
        }
        if value.contains("@ipaddress") {
            value = value.replace("@ipaddress", address);
        }
        if value.contains("@random") {
            value = value.replace("@random", &random_decimal());
        }
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    }
}

fn random_decimal() -> String {
    let mut bytes = [0u8; 4];
    if ring_rand(&mut bytes).is_err() {
        // Fallback keeps the function total; the value is only used as a
        // throwaway SNI obfuscator.
        let nanos = std::time::SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        return nanos.to_string();
    }
    u32::from_be_bytes(bytes).to_string()
}

fn ring_rand(bytes: &mut [u8]) -> Result<(), ()> {
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new().fill(bytes).map_err(|_| ())
}

pub fn default_domain_config() -> DomainConfig {
    DomainConfig::new(true)
}

/// `DOMAIN_CONFIGS` — insertion order preserved because `DomainSet` sorts by
/// specificity (segment count, then reversed segments).
pub fn domain_configs() -> Vec<(&'static str, DomainConfig)> {
    vec![
        ("github.com", DomainConfig::new(false)),
        ("api.github.com", DomainConfig::new(false)),
        ("githubstatus.com", DomainConfig::new(false)),
        (
            "gist.github.com",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        ("vscode-auth.github.com", DomainConfig::new(true)),
        (
            "*.github.com",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        (
            "*.github.io",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        (
            "*.githubapp.com",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        (
            "*.githubassets.com",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        (
            "*.githubusercontent.com",
            DomainConfig::new(false).ignore_name_mismatch(),
        ),
        ("*.nuget.org", DomainConfig::new(true)),
        ("*.maven.org", DomainConfig::new(true)),
    ]
}

/// `DomainPattern` (`config.py:130`).
///
/// Python builds a regex with `\*` replaced by `[^.]*`, which can never cross a
/// dot. That is exactly segment-wise matching with equal segment counts, so the
/// regex is not needed here.
#[derive(Clone, Debug)]
pub struct DomainPattern {
    pub text: String,
    segments: Vec<String>,
    key: (usize, Vec<String>),
}

impl DomainPattern {
    pub fn new(text: &str) -> Self {
        let text = text.to_string();
        let segments: Vec<String> = text
            .split('.')
            .map(|segment| segment.to_ascii_lowercase())
            .collect();
        let key = (
            segments.len(),
            segments
                .iter()
                .rev()
                .map(|segment| segment.replace('*', "\u{ffff}"))
                .collect(),
        );
        Self {
            text,
            segments,
            key,
        }
    }

    pub fn matches(&self, domain: &str) -> bool {
        let candidate: Vec<&str> = domain.split('.').collect();
        if candidate.len() != self.segments.len() {
            return false;
        }
        self.segments
            .iter()
            .zip(candidate.iter())
            .all(|(pattern, value)| pattern == "*" || pattern.eq_ignore_ascii_case(value))
    }

    fn sort_key(&self) -> &(usize, Vec<String>) {
        &self.key
    }
}

/// Small LRU used by `DomainSet` (#4): evicts the oldest entry when the cap is
/// reached instead of wiping the whole cache at once.
struct LruCache<V> {
    cap: usize,
    map: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V> LruCache<V> {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<&V> {
        if self.map.contains_key(key) {
            self.order.retain(|entry| entry.as_str() != key);
            self.order.push_back(key.to_string());
        }
        self.map.get(key)
    }

    fn insert(&mut self, key: String, value: V) {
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
}

/// `DomainSet` (`config.py:145`): most-specific-pattern-wins lookup with a
/// bounded cache.
pub struct DomainSet {
    items: Vec<(DomainPattern, DomainConfig)>,
    cache: Mutex<LruCache<Option<DomainConfig>>>,
}

impl DomainSet {
    pub fn new() -> Self {
        Self::from_configs(domain_configs())
    }

    pub fn from_configs(mut configs: Vec<(&'static str, DomainConfig)>) -> Self {
        let mut items: Vec<(DomainPattern, DomainConfig)> = configs
            .drain(..)
            .map(|(text, config)| (DomainPattern::new(text), config))
            .collect();
        items.sort_by(|left, right| left.0.sort_key().cmp(right.0.sort_key()));
        Self {
            items,
            cache: Mutex::new(LruCache::new(4096)),
        }
    }

    pub fn get(&self, domain: &str) -> Option<DomainConfig> {
        let domain = normalize_host(domain);
        if domain.is_empty() {
            return None;
        }
        {
            let mut cache = self.cache.lock().expect("domain cache poisoned");
            if let Some(hit) = cache.get(&domain) {
                return hit.clone();
            }
        }
        let found = self
            .items
            .iter()
            .find(|(pattern, _)| pattern.matches(&domain))
            .map(|(_, config)| config.clone());
        let mut cache = self.cache.lock().expect("domain cache poisoned");
        cache.insert(domain, found.clone());
        found
    }

    pub fn matches(&self, domain: &str) -> bool {
        self.get(domain).is_some()
    }

    pub fn config_or_default(&self, domain: &str) -> DomainConfig {
        self.get(domain).unwrap_or_else(default_domain_config)
    }

    pub fn patterns(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|(pattern, _)| pattern.text.clone())
            .collect()
    }
}

impl Default for DomainSet {
    fn default() -> Self {
        Self::new()
    }
}

/// `config.py` trims whitespace, lowercases and drops a single trailing dot.
pub fn normalize_host(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    trimmed.strip_suffix('.').unwrap_or(&trimmed).to_string()
}

/// `pick_port` (`config.py:182`): first bindable port at or above `base`.
///
/// Kept for callers that only need the number (tests, diagnostics). Production
/// binding goes through [`bind_port`], which holds the socket for real and so
/// has no probe-bind race (#5).
pub fn pick_port(base: u16, used: &[u16]) -> Result<u16, String> {
    for port in base..=u16::MAX {
        if used.contains(&port) {
            continue;
        }
        if can_bind(port) {
            return Ok(port);
        }
    }
    Err(format!("从 {base} 起找不到可用端口"))
}

/// Bind a listener on the first port at or above `base` that is still free,
/// skipping `used`. The returned listener owns the socket, so the port cannot
/// be stolen between the probe and the real bind (#5).
pub async fn bind_port(base: u16, used: &[u16], host: &str) -> Result<(TcpListener, u16), String> {
    for port in base..=u16::MAX {
        if used.contains(&port) {
            continue;
        }
        match TcpListener::bind((host, port)).await {
            Ok(listener) => return Ok((listener, port)),
            Err(_) => continue,
        }
    }
    Err(format!("从 {base} 起找不到可用端口"))
}

pub fn can_bind(port: u16) -> bool {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

pub const BUILTIN_HINTS: &[(&str, &[&str])] = &[
    (
        "release-assets.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "objects.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "raw.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "gist.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "media.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "avatars.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "camo.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "user-images.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "private-user-images.githubusercontent.com",
        &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
    ),
    (
        "github-releases.githubusercontent.com",
        &[
            "185.199.108.154",
            "185.199.109.154",
            "185.199.110.154",
            "185.199.111.154",
        ],
    ),
];

pub type Hints = HashMap<String, Vec<String>>;
type HintsMemo = Option<(SystemTime, Hints)>;

static HINTS_MEMO: Mutex<HintsMemo> = Mutex::new(None);

/// `domain_hints()` (`config.py:253`): `domains.json` re-read on mtime change.
pub fn domain_hints() -> Hints {
    let path = hints_file();
    let stamp = match std::fs::metadata(&path).and_then(|meta| meta.modified()) {
        Ok(stamp) => stamp,
        Err(_) => {
            *HINTS_MEMO.lock().expect("hints memo poisoned") = None;
            return HashMap::new();
        }
    };
    {
        let memo = HINTS_MEMO.lock().expect("hints memo poisoned");
        if let Some((cached_stamp, cached)) = memo.as_ref() {
            if *cached_stamp == stamp {
                return cached.clone();
            }
        }
    }
    let hints = parse_hints(std::fs::read_to_string(&path).ok().as_deref());
    *HINTS_MEMO.lock().expect("hints memo poisoned") = Some((stamp, hints.clone()));
    hints
}

fn is_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64().map(|n| n != 0.0).unwrap_or(true),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(map) => !map.is_empty(),
    }
}

pub fn parse_hints(raw: Option<&str>) -> HashMap<String, Vec<String>> {
    let mut hints = HashMap::new();
    let Some(raw) = raw else {
        return hints;
    };
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(raw) else {
        return hints;
    };
    let Some(object) = payload.as_object() else {
        return hints;
    };
    for (host, raw_value) in object {
        let name = normalize_host(host);
        // Python: `raw.get("ips") or raw.get("ip")` — an empty `ips` falls
        // through to `ip`, so replicate the truthiness check rather than the
        // mere presence check.
        let value = match raw_value {
            serde_json::Value::Object(map) => {
                let ips = map.get("ips").filter(|value| is_truthy(value));
                ips.or_else(|| map.get("ip").filter(|value| is_truthy(value)))
            }
            other => Some(other),
        };
        let Some(value) = value else { continue };
        let items: Vec<String> = match value {
            serde_json::Value::String(text) => vec![text.clone()],
            serde_json::Value::Array(array) => array
                .iter()
                .map(|item| match item {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect(),
            _ => continue,
        };
        let mut addresses = Vec::new();
        for item in items {
            let item = item.trim();
            if IpAddr::from_str(item).is_ok() {
                addresses.push(item.to_string());
            }
        }
        if !name.is_empty() && !addresses.is_empty() {
            hints.insert(name, addresses);
        }
    }
    hints
}

/// `hint_ips()` (`config.py:286`): user hints first, then built-ins, deduped.
pub fn hint_ips(host: &str) -> Vec<String> {
    let host = normalize_host(host);
    let user = domain_hints().remove(&host).unwrap_or_default();
    let builtin: Vec<String> = BUILTIN_HINTS
        .iter()
        .find(|(name, _)| *name == host)
        .map(|(_, ips)| ips.iter().map(|ip| (*ip).to_string()).collect())
        .unwrap_or_default();
    if user.is_empty() {
        return builtin;
    }
    if builtin.is_empty() {
        return user;
    }
    let mut merged = user.clone();
    let mut seen: std::collections::HashSet<String> = user.into_iter().collect();
    for ip in builtin {
        if seen.insert(ip.clone()) {
            merged.push(ip);
        }
    }
    merged
}

// Built-in GitHub endpoints and the in-memory set learned at runtime.
//
// The endpoint list used to live in `endpoints.json`. It is now compiled in:
// every fresh instance starts with the full canonical list, and hosts seen
// while accelerating are added for the current run only. Nothing is written
// to disk any more.

use std::collections::HashSet;

/// Hosts formerly persisted in `endpoints.json`, in their original order.
pub const DEFAULT_ENDPOINTS: &[&str] = &[
    "api.github.com",
    "avatars.githubusercontent.com",
    "camo.githubusercontent.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "github.githubassets.com",
    "github.com",
    "codeload.github.com",
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "favicons.githubusercontent.com",
    "gist.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "media.githubusercontent.com",
    "www.github.com",
    "githubstatus.com",
    "vscode-auth.github.com",
    "collector.github.com",
    "gist.github.com",
];

/// Normalized GitHub hosts known to the current process.
#[derive(Debug)]
pub struct Endpoints {
    hosts: Vec<String>,
    seen: HashSet<String>,
}

impl Endpoints {
    pub fn new() -> Self {
        let mut seen = HashSet::with_capacity(DEFAULT_ENDPOINTS.len());
        let mut hosts = Vec::with_capacity(DEFAULT_ENDPOINTS.len());
        for host in DEFAULT_ENDPOINTS {
            let name = normalize_host(host);
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            hosts.push(name);
        }
        Self { hosts, seen }
    }

    pub fn hosts(&self) -> Vec<String> {
        self.hosts.clone()
    }

    pub fn add(&mut self, host: &str) {
        let host = normalize_host(host);
        if host.is_empty() || !self.seen.insert(host.clone()) {
            return;
        }
        self.hosts.push(host);
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_domains_beat_wildcards() {
        let set = DomainSet::new();
        let config = set.get("github.com").expect("exact match");
        assert!(!config.tls_sni);
        assert!(!config.tls_ignore_name_mismatch);

        let api = set.get("api.github.com").expect("exact api match");
        assert!(!api.tls_sni);

        let sub = set.get("foo.github.com").expect("wildcard match");
        assert!(sub.tls_ignore_name_mismatch);
    }

    #[test]
    fn wildcard_never_crosses_a_dot() {
        let set = DomainSet::new();
        assert!(set.matches("a.github.com"));
        assert!(!set.matches("a.b.github.com"));
        // A bare two-label domain is not covered by a `*.` rule...
        assert!(!set.matches("githubassets.com"));
        // ...but its one-label-deeper child is.
        assert!(set.matches("github.githubassets.com"));
        assert!(set.matches("x.githubusercontent.com"));
    }

    #[test]
    fn matching_is_case_insensitive_and_dot_tolerant() {
        let set = DomainSet::new();
        assert!(set.matches("API.GitHub.com."));
        assert!(set.matches("  raw.githubusercontent.com  "));
        assert!(!set.matches("notgithub.com"));
        assert!(!set.matches("github.com.evil.test"));
    }

    #[test]
    fn unknown_domains_fall_back_to_default() {
        let set = DomainSet::new();
        assert!(set.get("example.org").is_none());
        assert!(set.config_or_default("example.org").tls_sni);
    }

    #[test]
    fn sni_patterns_expand() {
        let mut config = DomainConfig::new(true);
        config.tls_sni_pattern = "img.@domain".into();
        assert_eq!(
            config.sni_for("github.com", "1.2.3.4").as_deref(),
            Some("img.github.com")
        );

        config.tls_sni_pattern = "@ipaddress".into();
        assert_eq!(
            config.sni_for("github.com", "1.2.3.4").as_deref(),
            Some("1.2.3.4")
        );

        config.tls_sni_pattern = String::new();
        assert_eq!(
            config.sni_for("github.com", "1.2.3.4").as_deref(),
            Some("github.com")
        );

        let disabled = DomainConfig::new(false);
        assert!(disabled.sni_for("github.com", "1.2.3.4").is_none());
    }

    #[test]
    fn random_sni_is_numeric() {
        let mut config = DomainConfig::new(true);
        config.tls_sni_pattern = "@random".into();
        let value = config.sni_for("github.com", "").expect("some value");
        assert!(value.chars().all(|c| c.is_ascii_digit()));
        assert!(!value.is_empty());
    }

    #[test]
    fn patterns_are_sorted_by_specificity() {
        let set = DomainSet::new();
        let patterns = set.patterns();
        // "github.com" (2 segments) must come before the two-segment wildcards
        // only if it sorts first by the replaced-segment key; the real contract
        // is that a 3-segment rule always beats a 2-segment rule.
        let index_exact = patterns.iter().position(|p| p == "*.github.com");
        let index_api = patterns.iter().position(|p| p == "gist.github.com");
        assert!(index_api.unwrap() < index_exact.unwrap());
        assert_eq!(patterns.len(), 12);
    }

    #[test]
    fn hints_parse_accepts_both_shapes() {
        let raw = r#"{
            "github.com": {"ips": ["140.82.112.3", "not-an-ip"]},
            "raw.githubusercontent.com": "185.199.108.133",
            "api.github.com": {"ip": "140.82.112.6"},
            "bad.example": {"ips": "nope"}
        }"#;
        let hints = parse_hints(Some(raw));
        assert_eq!(hints["github.com"], vec!["140.82.112.3".to_string()]);
        assert_eq!(
            hints["raw.githubusercontent.com"],
            vec!["185.199.108.133".to_string()]
        );
        assert_eq!(hints["api.github.com"], vec!["140.82.112.6".to_string()]);
        assert!(!hints.contains_key("bad.example"));
    }

    #[test]
    fn hints_parse_survives_garbage() {
        assert!(parse_hints(None).is_empty());
        assert!(parse_hints(Some("{")).is_empty());
        assert!(parse_hints(Some("[1,2,3]")).is_empty());
    }

    #[test]
    fn builtin_hint_lookup_is_stable() {
        let ips = hint_ips("raw.githubusercontent.com");
        assert_eq!(ips.first().map(String::as_str), Some("185.199.108.133"));
        assert_eq!(ips.len(), 4);
        assert!(hint_ips("github.com").is_empty());
    }
    #[test]
    fn a_fresh_store_starts_with_the_builtin_list() {
        let endpoints = Endpoints::new();
        let expected: Vec<String> = DEFAULT_ENDPOINTS
            .iter()
            .map(|host| (*host).to_string())
            .collect();
        assert_eq!(endpoints.hosts(), expected);
    }

    #[test]
    fn add_normalizes_and_dedupes_without_disk() {
        let mut endpoints = Endpoints::new();
        let before = endpoints.hosts().len();

        endpoints.add("GitHub.com.");
        endpoints.add("github.com");
        endpoints.add("api.github.com");
        assert_eq!(endpoints.hosts().len(), before);

        endpoints.add("New.Example.COM.");
        endpoints.add("new.example.com");
        let hosts = endpoints.hosts();
        assert_eq!(hosts.len(), before + 1);
        assert_eq!(hosts[before], "new.example.com");
    }
}
