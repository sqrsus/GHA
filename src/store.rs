//! Port of `store.py` — `endpoints.json` and `usage.json`.
//!
//! Both files keep the Python layout byte-for-byte: same file names, same key
//! order, same 2-space pretty printing, same "write temp then replace"
//! strategy, same 5-second save throttle.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;

pub const ENDPOINTS_VERSION: u32 = 1;
pub const ENDPOINTS_SAVE_INTERVAL: Duration = Duration::from_secs(5);
pub const USAGE_VERSION: u32 = 1;
pub const USAGE_SAVE_INTERVAL: Duration = Duration::from_secs(5);

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_secs_f64())
        .unwrap_or(0.0)
}

/// Write JSON through a temporary file and a rename, so a crash mid-write can
/// never leave a half-written record behind.
pub(crate) fn write_json_atomic(path: &Path, payload: &impl Serialize) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(payload)?;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

#[derive(Serialize, Deserialize)]
struct EndpointsPayload {
    version: u32,
    hosts: Vec<String>,
}

/// `Endpoints` (`store.py:9`): hosts that were resolved at least once, used to
/// warm the next start-up.
pub struct Endpoints {
    path: PathBuf,
    hosts: Vec<String>,
    seen: HashSet<String>,
    dirty: bool,
    last_save: Option<Instant>,
}

impl Endpoints {
    pub fn new() -> Self {
        Self::with_path(config::endpoints_file())
    }

    pub fn with_path(path: PathBuf) -> Self {
        let mut store = Self {
            path,
            hosts: Vec::new(),
            seen: HashSet::new(),
            dirty: false,
            last_save: None,
        };
        store.load();
        store
    }

    pub fn load(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        let Some(object) = payload.as_object() else {
            return;
        };
        let Some(hosts) = object.get("hosts").and_then(|value| value.as_array()) else {
            return;
        };
        for host in hosts {
            let Some(text) = host.as_str() else { continue };
            let name = config::normalize_host(text);
            if !name.is_empty() && self.seen.insert(name.clone()) {
                self.hosts.push(name);
            }
        }
    }

    pub fn save(&mut self, force: bool) {
        if !self.dirty {
            return;
        }
        if !force {
            if let Some(last) = self.last_save {
                if last.elapsed() < ENDPOINTS_SAVE_INTERVAL {
                    return;
                }
            }
        }
        let payload = EndpointsPayload {
            version: ENDPOINTS_VERSION,
            hosts: self.hosts.clone(),
        };
        if write_json_atomic(&self.path, &payload).is_ok() {
            self.dirty = false;
            self.last_save = Some(Instant::now());
        }
    }

    pub fn hosts(&self) -> Vec<String> {
        self.hosts.clone()
    }

    pub fn add(&mut self, host: &str) {
        let host = config::normalize_host(host);
        if host.is_empty() || !self.seen.insert(host.clone()) {
            return;
        }
        self.hosts.push(host);
        self.dirty = true;
        self.save(false);
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Serialize, Deserialize)]
struct UsagePayload {
    version: u32,
    requests: u64,
    bytes_up: u64,
    bytes_down: u64,
    since: f64,
    updated: f64,
}

/// `Usage` (`store.py:56`): cumulative request count and traffic, persisted
/// across runs.
pub struct Usage {
    path: PathBuf,
    pub requests: u64,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub since: f64,
    pub updated: f64,
    dirty: bool,
    last_save: Option<Instant>,
}

impl Usage {
    pub fn new() -> Self {
        Self::with_path(config::usage_file())
    }

    /// A brand-new record for a fresh run: counters start at zero and the
    /// previous run's file is overwritten immediately, so stale numbers can
    /// never resurrect.
    pub fn fresh() -> Self {
        let mut usage = Self {
            path: config::usage_file(),
            requests: 0,
            bytes_up: 0,
            bytes_down: 0,
            since: unix_now(),
            updated: 0.0,
            dirty: true,
            last_save: None,
        };
        usage.save(true);
        usage
    }

    pub fn with_path(path: PathBuf) -> Self {
        let mut usage = Self {
            path,
            requests: 0,
            bytes_up: 0,
            bytes_down: 0,
            since: 0.0,
            updated: 0.0,
            dirty: false,
            last_save: None,
        };
        usage.load();
        usage
    }

    pub fn load(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        let Some(object) = payload.as_object() else {
            return;
        };
        // Python clamps each counter with `max(0, int(...))`; negative or
        // non-numeric values reset the whole record to zero.
        let read_count = |key: &str| -> Option<u64> {
            let value = object.get(key)?;
            let number = value
                .as_u64()
                .or_else(|| value.as_f64().map(|n| n.max(0.0) as u64))
                .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))?;
            Some(number)
        };
        match (
            read_count("requests"),
            read_count("bytes_up"),
            read_count("bytes_down"),
        ) {
            (Some(requests), Some(bytes_up), Some(bytes_down)) => {
                self.requests = requests;
                self.bytes_up = bytes_up;
                self.bytes_down = bytes_down;
                self.since = object.get("since").and_then(|v| v.as_f64()).unwrap_or(0.0);
                self.updated = object
                    .get("updated")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
            }
            _ => {
                self.requests = 0;
                self.bytes_up = 0;
                self.bytes_down = 0;
                self.since = 0.0;
                self.updated = 0.0;
            }
        }
    }

    pub fn save(&mut self, force: bool) {
        if !self.dirty {
            return;
        }
        if !force {
            if let Some(last) = self.last_save {
                if last.elapsed() < USAGE_SAVE_INTERVAL {
                    return;
                }
            }
        }
        let now = unix_now();
        let payload = UsagePayload {
            version: USAGE_VERSION,
            requests: self.requests,
            bytes_up: self.bytes_up,
            bytes_down: self.bytes_down,
            since: self.since,
            updated: now,
        };
        if write_json_atomic(&self.path, &payload).is_ok() {
            self.updated = now;
            self.last_save = Some(Instant::now());
            self.dirty = false;
        }
    }

    pub fn add(&mut self, requests: u64, bytes_up: u64, bytes_down: u64) {
        if requests == 0 && bytes_up == 0 && bytes_down == 0 {
            return;
        }
        if self.since <= 0.0 {
            self.since = unix_now();
        }
        self.requests = self.requests.saturating_add(requests);
        self.bytes_up = self.bytes_up.saturating_add(bytes_up);
        self.bytes_down = self.bytes_down.saturating_add(bytes_down);
        self.dirty = true;
        self.save(false);
    }

    pub fn total_bytes(&self) -> u64 {
        self.bytes_up + self.bytes_down
    }
}

impl Default for Usage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gha-store-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn endpoints_round_trip_and_dedupe() {
        let dir = temp_dir("endpoints");
        let path = dir.join("endpoints.json");

        let mut endpoints = Endpoints::with_path(path.clone());
        endpoints.add("GitHub.com.");
        endpoints.add("github.com");
        endpoints.add("api.github.com");
        endpoints.save(true);
        assert_eq!(endpoints.hosts(), vec!["github.com", "api.github.com"]);

        let reloaded = Endpoints::with_path(path);
        assert_eq!(reloaded.hosts(), vec!["github.com", "api.github.com"]);
    }

    #[test]
    fn endpoints_payload_matches_python_layout() {
        let dir = temp_dir("layout");
        let path = dir.join("endpoints.json");
        let mut endpoints = Endpoints::with_path(path.clone());
        endpoints.add("github.com");
        endpoints.save(true);
        let text = std::fs::read_to_string(&path).expect("read back");
        assert_eq!(
            text,
            "{\n  \"version\": 1,\n  \"hosts\": [\n    \"github.com\"\n  ]\n}"
        );
    }

    #[test]
    fn endpoints_tolerate_corrupt_files() {
        let dir = temp_dir("corrupt");
        let path = dir.join("endpoints.json");
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(b"{ not json").expect("write");
        let endpoints = Endpoints::with_path(path);
        assert!(endpoints.hosts().is_empty());
    }

    #[test]
    fn usage_reads_the_python_written_shape() {
        let dir = temp_dir("usage-read");
        let path = dir.join("usage.json");
        std::fs::write(
            &path,
            r#"{
  "version": 1,
  "requests": 42,
  "bytes_up": 1024,
  "bytes_down": 2048,
  "since": 1765000000.5,
  "updated": 1765000100.25
}"#,
        )
        .expect("write fixture");

        let mut usage = Usage::with_path(path);
        assert_eq!(usage.requests, 42);
        assert_eq!(usage.bytes_up, 1024);
        assert_eq!(usage.bytes_down, 2048);
        assert_eq!(usage.since, 1765000000.5);
        assert_eq!(usage.total_bytes(), 3072);

        usage.add(1, 10, 20);
        assert_eq!(usage.requests, 43);
        assert_eq!(usage.total_bytes(), 3102);
    }

    #[test]
    fn usage_resets_on_non_numeric_counters() {
        let dir = temp_dir("usage-bad");
        let path = dir.join("usage.json");
        std::fs::write(&path, r#"{"requests": "oops", "bytes_up": 1}"#).expect("write fixture");
        let usage = Usage::with_path(path);
        assert_eq!(usage.requests, 0);
        assert_eq!(usage.bytes_up, 0);
    }

    #[test]
    fn usage_save_is_throttled_unless_forced() {
        let dir = temp_dir("throttle");
        let path = dir.join("usage.json");
        let mut usage = Usage::with_path(path.clone());
        usage.add(1, 0, 0);
        let first = std::fs::read_to_string(&path).expect("first save");
        assert!(first.contains("\"requests\": 1"));

        // A second add lands inside the 5 s window, so nothing is written.
        usage.add(5, 0, 0);
        assert_eq!(std::fs::read_to_string(&path).expect("unchanged"), first);

        usage.save(true);
        let forced = std::fs::read_to_string(&path).expect("forced save");
        assert!(forced.contains("\"requests\": 6"));
    }
}
