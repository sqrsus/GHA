//! Port of `resolver.py` — one address table per host.
//!
//! For every GitHub host the resolver merges cached addresses, fresh DoH
//! answers and built-in hints, measures a real TCP connect for each candidate,
//! then keeps them ordered by round-trip time. The first three are reused for as
//! long as their TTL allows; a failed connection lets the caller fall through to
//! the next candidate.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::config::{self, DomainSet};
use crate::dns::DnsClient;
use crate::logging::LogFn;
use crate::net;
use crate::store::Endpoints;

pub const COLD_TIMEOUT: f64 = 12.0;

/// How long an idle per-host refresh lock stays in the map (#4).
const LOCK_TTL: Duration = Duration::from_secs(3600);

pub type UpdateFn = Arc<dyn Fn(&str, &[String]) + Send + Sync>;
pub type ProgressFn = Arc<dyn Fn(usize, usize) + Send + Sync>;

#[derive(Default)]
struct Inner {
    addresses: HashMap<String, Vec<String>>,
    domain_address: HashMap<(String, String), Instant>,
    elapsed: HashMap<(String, u16), (Option<f64>, Instant)>,
    /// Timestamped so idle entries can be pruned instead of accumulating (#4).
    locks: HashMap<String, (Arc<Mutex<()>>, Instant)>,
}

pub struct DomainResolver {
    endpoints: Mutex<Endpoints>,
    domain_set: Arc<DomainSet>,
    dns: Arc<DnsClient>,
    log: LogFn,
    on_update: UpdateFn,
    inner: Mutex<Inner>,
    closing: AtomicBool,
    refresh_task: Mutex<Option<JoinHandle<()>>>,
}

impl DomainResolver {
    pub fn new(
        endpoints: Endpoints,
        domain_set: Arc<DomainSet>,
        log: LogFn,
        on_update: UpdateFn,
    ) -> Arc<Self> {
        Arc::new(Self {
            endpoints: Mutex::new(endpoints),
            domain_set,
            dns: Arc::new(DnsClient::new()),
            log,
            on_update,
            inner: Mutex::new(Inner::default()),
            closing: AtomicBool::new(false),
            refresh_task: Mutex::new(None),
        })
    }

    /// The Python API returns `list[str]`; so do we. Callers iterate the list
    /// and try each address in order.
    pub async fn addresses(&self, host: &str) -> Vec<String> {
        let host = config::normalize_host(host);
        self.inner
            .lock()
            .await
            .addresses
            .get(&host)
            .cloned()
            .unwrap_or_default()
    }

    /// `invalidate` (`resolver.py:33`) — drop everything we know about a host so
    /// the next attempt re-resolves from scratch.
    pub async fn invalidate(&self, host: &str) {
        let host = config::normalize_host(host);
        if host.is_empty() {
            return;
        }
        {
            let mut inner = self.inner.lock().await;
            inner.addresses.remove(&host);
            inner.domain_address.retain(|(name, _), _| name != &host);
        }
        self.dns.reset_state().await;
    }

    /// `DomainResolver.resolve` (`resolver.py:41`).
    ///
    /// Yields the literal address for IP targets and all non-GitHub hosts
    /// untouched (the OS resolver handles those), otherwise the ordered
    /// candidates capped at `MAX_CANDIDATES`.
    pub async fn resolve(self: &Arc<Self>, host: &str, port: u16) -> Vec<String> {
        let host = config::normalize_host(host);
        if host.is_empty() {
            return Vec::new();
        }
        if net::is_ip_literal(&host) {
            return vec![host];
        }
        if !self.domain_set.matches(&host) {
            return vec![host];
        }

        let mut addresses = self.addresses(&host).await;
        if addresses.is_empty() {
            let me = Arc::clone(self);
            let name = host.clone();
            // Python uses `wait_for(shield(refresh(...)))`: the timeout only
            // stops the *wait*, the refresh itself keeps running. Spawning a
            // task and dropping the handle on timeout reproduces that.
            let task = tokio::spawn(async move { me.refresh(&name, port, false).await });
            match timeout(Duration::from_secs_f64(COLD_TIMEOUT), task).await {
                Ok(Ok(list)) => addresses = list,
                _ => addresses = self.addresses(&host).await,
            }
        }
        addresses.truncate(config::MAX_CANDIDATES);
        addresses
    }

    /// `DomainResolver.refresh` (`resolver.py:65`).
    pub async fn refresh(self: &Arc<Self>, host: &str, port: u16, force: bool) -> Vec<String> {
        let host = config::normalize_host(host);
        if host.is_empty() {
            return Vec::new();
        }
        let lock = {
            let mut inner = self.inner.lock().await;
            // Prune idle entries instead of letting the map grow forever (#4).
            if inner.locks.len() > 256 {
                let now = Instant::now();
                inner.locks.retain(|_, (_, stamp)| now.duration_since(*stamp) < LOCK_TTL);
            }
            let entry = inner
                .locks
                .entry(host.clone())
                .or_insert_with(|| (Arc::new(Mutex::new(())), Instant::now()));
            entry.1 = Instant::now();
            entry.0.clone()
        };
        let _guard = lock.lock().await;

        if !force {
            let existing = self.inner.lock().await.addresses.get(&host).cloned();
            if let Some(existing) = existing {
                if !existing.is_empty() {
                    return existing;
                }
            }
        }

        let now = Instant::now();
        let mut candidates: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // 1. Still-valid entries from the previous round.
        {
            let inner = self.inner.lock().await;
            if let Some(existing) = inner.addresses.get(&host) {
                for address in existing {
                    let fresh = inner
                        .domain_address
                        .get(&(host.clone(), address.clone()))
                        .is_some_and(|expires| *expires > now);
                    if fresh && seen.insert(address.clone()) {
                        candidates.push(address.clone());
                    }
                }
            }
        }

        // 2. Fresh DoH answers.
        let resolved = self.dns.resolve(&host).await;
        {
            let mut inner = self.inner.lock().await;
            for address in &resolved {
                inner.domain_address.insert(
                    (host.clone(), address.clone()),
                    now + Duration::from_secs_f64(config::DOMAIN_ADDRESS_TTL),
                );
                if seen.insert(address.clone()) {
                    candidates.push(address.clone());
                }
            }
        }

        // 3. Built-in / user hints, tried even when DNS returned nothing.
        for address in config::hint_ips(&host) {
            if seen.insert(address.clone()) {
                candidates.push(address);
            }
        }

        if candidates.is_empty() {
            return self.addresses(&host).await;
        }

        // 4. Measure every candidate's TCP connect time in parallel.
        let mut set = JoinSet::new();
        for address in &candidates {
            let me = Arc::clone(self);
            let address = address.clone();
            set.spawn(async move {
                let elapsed = me.measure(&address, port).await;
                (address, elapsed)
            });
        }
        let mut measured: Vec<(String, Option<f64>)> = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(pair) = joined {
                measured.push(pair);
            }
        }

        let mut pairs: Vec<(String, f64)> = measured
            .into_iter()
            .filter_map(|(address, elapsed)| elapsed.map(|value| (address, value)))
            .collect();
        pairs.sort_by(|left, right| {
            left.1
                .partial_cmp(&right.1)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut ordered: Vec<String> = pairs.into_iter().map(|(address, _)| address).collect();
        if ordered.is_empty() {
            ordered = candidates;
        }

        let previous = {
            let mut inner = self.inner.lock().await;
            let previous = inner.addresses.get(&host).cloned();
            inner.addresses.insert(host.clone(), ordered.clone());
            previous
        };

        self.endpoints.lock().await.add(&host);

        if previous.as_deref() != Some(ordered.as_slice()) {
            let top = ordered
                .iter()
                .take(config::MAX_IP_COUNT)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            (self.log)(&format!("{host} -> [{top}]"));
            (self.on_update)(&host, &ordered);
        }
        ordered
    }

    /// `_measure` (`resolver.py:111`) — real TCP connect, cached per
    /// `(address, port)` with separate TTLs for success and failure.
    async fn measure(&self, address: &str, port: u16) -> Option<f64> {
        let key = (address.to_string(), port);
        let now = Instant::now();
        {
            let inner = self.inner.lock().await;
            if let Some((value, expires)) = inner.elapsed.get(&key) {
                if now < *expires {
                    return *value;
                }
            }
        }
        let started = Instant::now();
        let outcome = timeout(
            Duration::from_secs_f64(config::SPEED_CONNECT_TIMEOUT),
            TcpStream::connect((address, port)),
        )
        .await;
        match outcome {
            Ok(Ok(stream)) => {
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                drop(stream);
                self.inner.lock().await.elapsed.insert(
                    key,
                    (
                        Some(elapsed),
                        Instant::now() + Duration::from_secs_f64(config::ELAPSED_TTL_OK),
                    ),
                );
                Some(elapsed)
            }
            _ => {
                self.inner.lock().await.elapsed.insert(
                    key,
                    (
                        None,
                        Instant::now() + Duration::from_secs_f64(config::ELAPSED_TTL_BAD),
                    ),
                );
                None
            }
        }
    }

    /// `test_speed` (`resolver.py:131`) — warm-up sweep with progress.
    pub async fn test_speed(
        self: &Arc<Self>,
        hosts: Option<Vec<String>>,
        progress: Option<ProgressFn>,
        concurrency: usize,
        port: u16,
    ) {
        let targets = match hosts {
            Some(list) if !list.is_empty() => list,
            _ => {
                let known = self.endpoints.lock().await.hosts();
                if known.is_empty() {
                    config::CORE_DOMAINS
                        .iter()
                        .map(|host| (*host).to_string())
                        .collect()
                } else {
                    known
                }
            }
        };

        // Least-warmed hosts first, exactly like the Python sort.
        let mut keyed: Vec<(usize, String)> = Vec::with_capacity(targets.len());
        {
            let inner = self.inner.lock().await;
            for host in targets {
                let count = inner.addresses.get(&host).map(Vec::len).unwrap_or(0);
                keyed.push((count, host));
            }
        }
        keyed.sort_by_key(|(count, _)| *count);
        let targets: Vec<String> = keyed.into_iter().map(|(_, host)| host).collect();

        let total = targets.len();
        if let Some(report) = &progress {
            report(0, total);
        }
        let gate = Arc::new(Semaphore::new(concurrency.max(1)));
        let done = Arc::new(AtomicUsize::new(0));
        let mut set = JoinSet::new();
        for host in targets {
            let me = Arc::clone(self);
            let gate = Arc::clone(&gate);
            let done = Arc::clone(&done);
            let progress = progress.clone();
            set.spawn(async move {
                let permit = gate.acquire_owned().await;
                if !me.closing.load(Ordering::SeqCst) {
                    let _ = me.refresh(&host, port, true).await;
                }
                drop(permit);
                let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some(report) = progress {
                    report(finished, total);
                }
            });
        }
        while set.join_next().await.is_some() {}
    }

    /// `start_auto_refresh` (`resolver.py:160`) — 5 s delay, then refresh every
    /// known host once per second, forever.
    pub async fn start_auto_refresh(self: &Arc<Self>) {
        let mut slot = self.refresh_task.lock().await;
        if slot.is_some() {
            return;
        }
        let me = Arc::clone(self);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(5.0)).await;
            while !me.closing.load(Ordering::SeqCst) {
                let hosts = {
                    let endpoints = me.endpoints.lock().await;
                    let known = endpoints.hosts();
                    if known.is_empty() {
                        config::CORE_DOMAINS
                            .iter()
                            .map(|host| (*host).to_string())
                            .collect()
                    } else {
                        known
                    }
                };
                for host in hosts {
                    if me.closing.load(Ordering::SeqCst) {
                        return;
                    }
                    let _ = me.refresh(&host, config::HTTPS_PORT_BASE, true).await;
                }
                me.endpoints.lock().await.save(false);
                tokio::time::sleep(Duration::from_secs_f64(config::REFRESH_PAUSE)).await;
            }
        });
        *slot = Some(handle);
    }

    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    /// Aborts the background refresher; called from `shutdown`.
    pub async fn stop_auto_refresh(&self) {
        if let Some(handle) = self.refresh_task.lock().await.take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver() -> Arc<DomainResolver> {
        DomainResolver::new(
            Endpoints::with_path(std::env::temp_dir().join("gha-resolver-test.json")),
            Arc::new(DomainSet::new()),
            crate::logging::noop_sink(),
            Arc::new(|_host: &str, _ips: &[String]| {}),
        )
    }

    #[tokio::test]
    async fn ip_literals_pass_through_without_resolution() {
        let resolver = resolver();
        assert_eq!(resolver.resolve("1.1.1.1", 443).await, vec!["1.1.1.1"]);
        assert_eq!(resolver.resolve("::1", 443).await, vec!["::1"]);
    }

    #[tokio::test]
    async fn foreign_hosts_are_left_to_the_system_resolver() {
        let resolver = resolver();
        assert_eq!(
            resolver.resolve("example.org", 443).await,
            vec!["example.org"]
        );
        assert_eq!(
            resolver.resolve("Example.ORG.", 443).await,
            vec!["example.org"]
        );
    }

    #[tokio::test]
    async fn invalidate_is_idempotent() {
        let resolver = resolver();
        resolver.invalidate("github.com").await;
        resolver.invalidate("").await;
        assert!(resolver.addresses("github.com").await.is_empty());
    }
}
