use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, Notify};

use crate::cert::certs::CertService;
use crate::core::config::{self, DomainSet, Endpoints};
use crate::logging::LogFn;
use crate::net::proxy::GhxServer;
use crate::net::resolver::DomainResolver;
use crate::system::syscfg::{self, ProxySnapshot, TakeoverState};

/// `CORE_WARMUP_TIMEOUT`.
pub const CORE_WARMUP_TIMEOUT: f64 = 12.0;
/// `STOP_WATCHDOG_MS` in the UI.
pub const STOP_WATCHDOG: std::time::Duration = std::time::Duration::from_millis(12_000);
/// Default parallelism for the warm-up sweep ( uses 6).
const WARM_CONCURRENCY: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    /// `("listening", ports, uid)`
    Listening,
    /// `("running", ports, uid)`
    Running,
    /// `("error", message, uid)`
    Error(String),
    /// `("stopped", "", uid)`
    Stopped,
}

#[derive(Debug, Clone)]
pub enum Event {
    State {
        uid: u64,
        state: RunState,
    },
    Warmup {
        uid: u64,
        done: usize,
        total: usize,
    },
    Takeover {
        uid: u64,
        mode: String,
        count: usize,
    },
    Log {
        uid: u64,
        message: String,
    },
    Resolved {
        uid: u64,
        host: String,
        count: usize,
    },
}

impl Event {
    /// The run this event belongs to. Consumers drop events whose uid does
    /// not match the engine they currently hold, so a late event from an
    /// already-stopped run can never touch the new one (defect #1).
    pub fn uid(&self) -> u64 {
        match self {
            Event::State { uid, .. }
            | Event::Warmup { uid, .. }
            | Event::Takeover { uid, .. }
            | Event::Log { uid, .. }
            | Event::Resolved { uid, .. } => *uid,
        }
    }
}

/// How the system settings are currently redirected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hosts,
    Pac,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hosts => "hosts",
            Mode::Pac => "pac",
        }
    }
}

/// Every external change, with everything needed to undo it.
/// Dropping this value restores the system; that is defect fix #1, and it is
/// what makes "hosts points at us but the listener died" impossible to reach.
pub struct Takeover {
    mode: Mode,
    /// The registry value as it was before the takeover (`None` = absent).
    override_value: Option<String>,
    /// Whether `override_value` was actually written; without this flag `None`
    /// cannot be told apart from "we never touched the key".
    override_applied: bool,
    /// The value we wrote to ProxyOverride, for transactional restore.
    override_written: Option<String>,
    pac: ProxySnapshot,
    pac_applied: bool,
    /// Which PAC registry values were actually written, for rollback.
    pac_apply_result: Option<crate::system::syscfg::PacApplyResult>,
    /// The PAC URL we wrote to the registry, for transactional restore.
    pac_url_written: Option<String>,
    /// Whether we attempted hosts takeover (even if it failed and fell back).
    hosts_attempted: bool,
    /// Whether hosts file was successfully written.
    hosts_applied: bool,
    git_proxy: BTreeMap<String, Option<String>>,
    git_proxy_applied: bool,
    sslverify_urls: BTreeMap<String, Option<String>>,
    sslverify_applied: bool,
    restored: bool,
    log: LogFn,
}

impl Takeover {
    /// Three-phase transaction: plan (read every snapshot) → journal (persist
    /// the intent) → execute (apply the writes), committing the journal after
    /// every stage. A crash at any point then leaves `state.json` describing
    /// exactly which writes landed, which is what recovery needs to undo the
    /// takeover precisely instead of guessing.
    fn begin(
        ports: &BTreeMap<String, u16>,
        preferred: Mode,
        domain_set: &DomainSet,
        log: LogFn,
    ) -> Self {
        // Phase 1 (plan): read everything we might overwrite before a single
        // write happens, so the journal describes the pre-takeover state.
        let override_value = syscfg::proxy_override_value();
        let pac = syscfg::proxy_snapshot();
        let git_available = syscfg::git_available();
        let git_proxy = if git_available && preferred == Mode::Pac {
            syscfg::git_proxy_snapshot()
        } else {
            BTreeMap::new()
        };
        let sslverify_urls = if git_available && preferred == Mode::Hosts {
            syscfg::git_sslverify_snapshot()
        } else {
            BTreeMap::new()
        };

        let mut takeover = Self {
            mode: preferred,
            // Both snapshots go into the state file written in phase 2; only
            // the one matching the mode is actually applied.
            override_value: override_value.clone(),
            override_applied: false,
            override_written: None,
            pac: pac.clone(),
            pac_applied: false,
            pac_apply_result: None,
            pac_url_written: None,
            hosts_attempted: false,
            hosts_applied: false,
            git_proxy,
            git_proxy_applied: false,
            sslverify_urls,
            sslverify_applied: false,
            restored: false,
            log,
        };

        // Phase 2 (journal): persist the intent before touching anything. If
        // the state file cannot be written there is nothing to recover from,
        // so the takeover is aborted and the system is left exactly as it was.
        if let Err(error) = takeover.write_state(ports) {
            (takeover.log)(&format!(
                "状态文件写入失败，放弃接管以保持系统原样：{error}"
            ));
            return takeover;
        }

        // Phase 3 (execute). Every stage below commits the journal right after
        // its writes, so a crash between a write and the next state.json
        // update still leaves recovery an accurate record.
        if preferred == Mode::Hosts {
            takeover.hosts_attempted = true;
            match syscfg::proxy_override_add(&domain_set.patterns()) {
                // Keep the phase-1 snapshot rather than the value echoed back by
                // the write: only the original `Option` (and the exact bytes it
                // held) can restore "absent" as absent.
                Ok(()) => {
                    takeover.override_applied = true;
                    takeover.override_written = syscfg::proxy_override_value();
                    // Commit: a crash before this point must know the key really
                    // was written, so recovery puts a value back or deletes.
                    if let Err(error) = takeover.write_state(ports) {
                        (takeover.log)(&format!(
                            "ProxyOverride 已写入，但状态文件更新失败：{error}"
                        ));
                    }
                }
                // Not fatal: the hosts takeover itself does not depend on it,
                // but the caller needs to know the snapshot is not restorable.
                Err(message) => {
                    (takeover.log)(&format!(
                        "ProxyOverride 写入注册表失败（hosts 接管不受影响）：{message}"
                    ));
                }
            }
            // `apply_hosts` may still fail (hosts file locked by the AV, etc.);
            // the documented fallback is PAC mode.
            match syscfg::apply_hosts(config::HOSTS_DOMAINS, domain_set) {
                Ok(true) => {
                    takeover.hosts_applied = true;
                    if git_available {
                        syscfg::set_git_sslverify_per_url(Some("false"));
                        takeover.sslverify_applied = true;
                    }
                    // Commit: without this, a crash right after a successful
                    // hosts write leaves the block in the file with no record
                    // that it has to come out again.
                    if let Err(error) = takeover.write_state(ports) {
                        (takeover.log)(&format!("hosts 已接管，但状态文件更新失败：{error}"));
                    }
                    (takeover.log)("已接管 hosts");
                    return takeover;
                }
                Ok(false) | Err(_) => {
                    (takeover.log)("hosts 写入失败，改用系统代理");
                    takeover.mode = Mode::Pac;
                    takeover.sslverify_urls.clear();
                    // Cross-validation of the fallback: a failed write must not
                    // leave our block behind half-written. If the block is
                    // present anyway, strip it before switching to PAC; if the
                    // strip also fails, record the block as applied so recovery
                    // retries instead of losing it.
                    if syscfg::hosts_applied() {
                        if syscfg::restore_hosts() {
                            (takeover.log)("hosts 残留块已清理");
                        } else {
                            (takeover.log)("hosts 残留块清理失败，按已接管状态记录");
                            takeover.hosts_applied = true;
                        }
                    }
                }
            }
        }

        // PAC path (either chosen up front or as the fallback above).
        takeover.pac = syscfg::proxy_snapshot();
        takeover.git_proxy = if git_available {
            syscfg::git_proxy_snapshot()
        } else {
            BTreeMap::new()
        };
        if let Err(error) = takeover.write_state(ports) {
            (takeover.log)(&format!(
                "状态文件写入失败，放弃系统代理接管以保持系统原样：{error}"
            ));
            return takeover;
        }
        let pac_url = takeover.pac_url(ports);
        let pac_result = syscfg::apply_pac(&pac_url);
        if pac_result.all_ok() {
            takeover.pac_applied = true;
            takeover.pac_url_written = Some(pac_url);
        } else {
            takeover.pac_apply_result = Some(pac_result.clone());
            (takeover.log)("系统代理部分写入失败，正在回滚");
            syscfg::rollback_pac(&pac_result);
        }
        // Commit: the journal must record which PAC values actually landed, so
        // recovery can tell a partial apply from a clean one.
        if let Err(error) = takeover.write_state(ports) {
            (takeover.log)(&format!("系统代理已写入，但状态文件更新失败：{error}"));
        }
        if git_available {
            syscfg::git_proxy_apply(*ports.get("proxy").unwrap_or(&config::PROXY_PORT_BASE));
            takeover.git_proxy_applied = true;
            if let Err(error) = takeover.write_state(ports) {
                (takeover.log)(&format!("git 代理已写入，但状态文件更新失败：{error}"));
            }
        }
        takeover
    }

    fn pac_url(&self, ports: &BTreeMap<String, u16>) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            ports
                .get("proxy")
                .copied()
                .unwrap_or(config::PROXY_PORT_BASE),
            config::PAC_PATH
        )
    }

    fn write_state(&self, ports: &BTreeMap<String, u16>) -> Result<(), String> {
        let state = TakeoverState {
            ports: ports.clone(),
            mode: self.mode.as_str().to_string(),
            override_value: self.override_value.clone(),
            override_applied: self.override_applied,
            override_written: self.override_written.clone(),
            pac: self.pac.clone(),
            pac_apply_result: self.pac_apply_result.clone().unwrap_or_default(),
            pac_url_written: self.pac_url_written.clone(),
            hosts_attempted: self.hosts_attempted,
            hosts_applied: self.hosts_applied,
            git_proxy: self.git_proxy.clone(),
            sslverify_urls: if self.mode == Mode::Hosts {
                self.sslverify_urls.clone()
            } else {
                BTreeMap::new()
            },
            ..Default::default()
        };
        syscfg::save_state(&state)
            .map_err(|error| format!("状态文件写入失败，进程中断后可能无法自动恢复：{error}"))
    }

    /// `_restore` . Idempotent, so `Drop` and the normal path can
    /// both call it.
    pub fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        // No catch_unwind here: the release profile uses panic=abort, and the
        // body only calls Windows FFI that reports failures as bools.
        let mut failures: Vec<String> = Vec::new();
        if self.hosts_applied && !syscfg::restore_hosts() {
            failures.push("hosts 文件还原失败".to_string());
        }
        // Transactional restore for ProxyOverride: only restore when the
        // current value still equals what we wrote. If the user changed it
        // externally, preserve their value and log a conflict.
        if self.override_applied {
            let current = syscfg::proxy_override_value();
            if override_still_ours(&self.override_written, &current) {
                let restored = match self.override_value.as_deref() {
                    Some(previous) => syscfg::proxy_override_set(previous),
                    None => syscfg::proxy_override_delete(),
                };
                if !restored {
                    failures.push("ProxyOverride 还原失败".to_string());
                }
            } else {
                (self.log)("ProxyOverride 已被外部修改，跳过还原以保留用户更改");
            }
            self.override_applied = false;
        }
        // Transactional restore for AutoConfig: only restore when the
        // current AutoConfigURL still points at our PAC URL.
        if self.pac_applied {
            if let Some(ref pac_url) = self.pac_url_written {
                let current_url = syscfg::auto_config_url();
                if current_url.as_deref() == Some(pac_url.as_str()) {
                    if !syscfg::restore_auto_config(&self.pac) {
                        failures.push("系统代理还原失败".to_string());
                    }
                } else {
                    (self.log)("系统代理已被外部修改，跳过还原以保留用户更改");
                }
            } else {
                if !syscfg::restore_auto_config(&self.pac) {
                    failures.push("系统代理还原失败".to_string());
                }
            }
            self.pac_applied = false;
        }
        if self.git_proxy_applied {
            syscfg::git_proxy_restore(&self.git_proxy);
            self.git_proxy_applied = false;
        }
        if self.sslverify_applied {
            // Restore the per-URL snapshot taken at begin (None = the key was
            // unset before us), exactly like the crash-recovery path — clearing
            // unconditionally would delete values the user had set themselves.
            syscfg::git_set_many(&self.sslverify_urls);
            self.sslverify_applied = false;
        }
        if failures.is_empty() {
            if let Err(error) = syscfg::clear_state() {
                failures.push(format!("状态文件清除失败：{error}"));
            }
        }
        // Only mark restored when everything succeeded; on partial failure
        // keep the state file so --recover can retry (#3).
        if !failures.is_empty() {
            self.restored = false;
            (self.log)(&format!(
                "系统设置还原部分失败：{}（恢复记录已保留，可下次启动或 --recover 重试）",
                failures.join("；")
            ));
        }
    }
}

impl Drop for Takeover {
    fn drop(&mut self) {
        self.restore();
    }
}

/// `still_ours` : whether the registry value still holds exactly what we
/// wrote, which is what makes restoring safe. `(None, None)` means we
/// deleted the key and it is still absent. Any other combination means the
/// value was changed externally and must be preserved, not overwritten.
fn override_still_ours(written: &Option<String>, current: &Option<String>) -> bool {
    match (written, current) {
        (Some(written), Some(current)) => current == written,
        (None, None) => true, // we deleted the key, it's still absent
        _ => false,
    }
}

/// `recover_from_state` : undo whatever a killed instance left
/// behind. Returns true when something actually needed repairing.
pub fn recover_from_state() -> bool {
    let Some(state) = syscfg::load_state() else {
        return syscfg::restore_hosts();
    };
    if syscfg::pid_alive(state.pid) {
        return false;
    }
    // Validate the journal before acting on it: an unknown mode is suspicious
    // (hand-edited or truncated file), but restore still runs — skipping would
    // strand the system half-taken-over, which is the worse failure.
    if state.mode != "hosts" && state.mode != "pac" {
        eprintln!("gha: 状态文件模式未知（{}），仍按记录尝试还原", state.mode);
    }
    let mut failures: Vec<String> = Vec::new();
    // Transactional restore for ProxyOverride: compare current value
    // with the exact value we wrote before restoring (#4).
    if state.override_applied {
        let current = syscfg::proxy_override_value();
        if override_still_ours(&state.override_written, &current) {
            if let Some(previous) = state.override_value.as_deref() {
                if !syscfg::proxy_override_set(previous) {
                    failures.push("ProxyOverride 还原失败".to_string());
                }
            } else if !syscfg::proxy_override_delete() {
                failures.push("ProxyOverride 删除失败".to_string());
            }
        } else {
            eprintln!("gha: ProxyOverride 已被外部修改，跳过还原");
        }
    }
    // Transactional restore for AutoConfig: compare current URL with
    // what we wrote before restoring (#4).
    if !state.pac.is_empty() {
        let current_url = syscfg::auto_config_url();
        if let Some(ref written_url) = state.pac_url_written {
            if current_url.as_deref() == Some(written_url.as_str()) {
                if !syscfg::restore_auto_config(&state.pac) {
                    failures.push("系统代理还原失败".to_string());
                }
            } else {
                eprintln!("gha: 系统代理已被外部修改，跳过还原");
            }
        } else {
            if !syscfg::restore_auto_config(&state.pac) {
                failures.push("系统代理还原失败".to_string());
            }
        }
    }
    if !state.git_proxy.is_empty() {
        syscfg::git_proxy_restore(&state.git_proxy);
    }
    if !state.sslverify_urls.is_empty() {
        syscfg::git_set_many(&state.sslverify_urls);
    }
    if state.hosts_applied && !syscfg::restore_hosts() {
        failures.push("hosts 文件还原失败".to_string());
    }
    if failures.is_empty() {
        if let Err(error) = syscfg::clear_state() {
            failures.push(format!("状态文件清除失败：{error}"));
        }
    }
    if !failures.is_empty() {
        eprintln!(
            "gha 系统设置还原部分失败：{}（恢复记录已保留）",
            failures.join("；")
        );
    }
    true
}

/// `Engine` . Runs as one task on the shared runtime; the UI holds
/// a handle and drives it through `stop`.
pub struct Engine {
    pub uid: u64,
    events: mpsc::UnboundedSender<Event>,
    domain_set: Arc<DomainSet>,
    stop_requested: AtomicBool,
    notify: Notify,
    server: Mutex<Option<Arc<GhxServer>>>,
    ports: Mutex<BTreeMap<String, u16>>,
    log: LogFn,
}

static RUNNER_UID: AtomicU64 = AtomicU64::new(1);

impl Engine {
    pub fn new(
        events: mpsc::UnboundedSender<Event>,
        domain_set: Arc<DomainSet>,
        log: LogFn,
    ) -> Arc<Self> {
        Arc::new(Self {
            uid: RUNNER_UID.fetch_add(1, Ordering::SeqCst),
            events,
            domain_set,
            stop_requested: AtomicBool::new(false),
            notify: Notify::new(),
            server: Mutex::new(None),
            ports: Mutex::new(BTreeMap::new()),
            log,
        })
    }

    pub fn server(&self) -> Option<Arc<GhxServer>> {
        self.server.lock().expect("server slot").clone()
    }

    pub fn ports(&self) -> BTreeMap<String, u16> {
        self.ports.lock().expect("port slot").clone()
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn log(&self, message: &str) {
        (self.log)(message);
        self.emit(Event::Log {
            uid: self.uid,
            message: message.to_string(),
        });
    }

    /// `stop` .
    pub fn stop(&self) {
        self.stop_requested.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// `_main` .
    pub async fn run(self: Arc<Self>) {
        let result = self.run_inner().await;
        if let Err(message) = result {
            if !self.stop_requested.load(Ordering::SeqCst) {
                self.emit(Event::State {
                    uid: self.uid,
                    state: RunState::Error(message),
                });
            }
        }
        self.emit(Event::State {
            uid: self.uid,
            state: RunState::Stopped,
        });
    }

    async fn run_inner(self: &Arc<Self>) -> Result<(), String> {
        let home = config::home_dir();
        std::fs::create_dir_all(&home).map_err(|error| format!("无法创建状态目录：{error}"))?;

        let certs = Arc::new(CertService::new());
        let prepared = certs.clone();
        let trust = tokio::task::spawn_blocking(move || {
            prepared.ensure_ca()?;
            prepared.prewarm()?;
            Ok::<bool, crate::cert::certs::CertError>(prepared.install_trust())
        })
        .await
        .map_err(|error| format!("证书准备失败：{error}"))?
        .map_err(|error| error.to_string())?;
        // #8: the trust-install result is not fatal (the proxy still serves),
        // but it must be visible — a silent failure leaves the user debugging
        // TLS errors that have nothing to do with the proxy.
        if trust {
            (self.log)("CA 证书已安装到系统信任库");
        } else {
            (self.log)("CA 证书安装到系统信任库失败，浏览器可能拒绝本地证书");
        }

        if self.stop_requested.load(Ordering::SeqCst) {
            self.cleanup(None, None, None).await;
            return Ok(());
        }

        // Probing hosts writability opens the hosts file, which is blocking
        // filesystem I/O — it runs on a blocking thread instead of stalling a
        // Tokio worker (#5). A failed probe (panic, join error) degrades to
        // PAC mode, which never touches the file.
        let mode = match tokio::task::spawn_blocking(syscfg::can_write_hosts).await {
            Ok(true) => Mode::Hosts,
            _ => Mode::Pac,
        };

        let endpoints = Endpoints::new();
        let on_update: crate::net::resolver::UpdateFn = {
            let engine = Arc::downgrade(self);
            Arc::new(move |host: &str, ips: &[String]| {
                if let Some(engine) = engine.upgrade() {
                    engine.emit(Event::Resolved {
                        uid: engine.uid,
                        host: host.to_string(),
                        count: ips.len(),
                    });
                }
            })
        };
        let resolver = DomainResolver::new(
            endpoints,
            Arc::clone(&self.domain_set),
            Arc::clone(&self.log),
            on_update,
        );
        let server = GhxServer::new(
            Arc::clone(&resolver),
            Arc::clone(&certs),
            Arc::clone(&self.domain_set),
            Arc::clone(&self.log),
        );

        let ports = match server.start(mode == Mode::Hosts).await {
            Ok(ports) => ports,
            Err(error) => {
                resolver.shutdown();
                return Err(error);
            }
        };
        *self.ports.lock().expect("port slot") = ports.clone();
        *self.server.lock().expect("server slot") = Some(Arc::clone(&server));
        self.emit(Event::State {
            uid: self.uid,
            state: RunState::Listening,
        });

        if self.stop_requested.load(Ordering::SeqCst) {
            self.cleanup(Some(server), Some(resolver), None).await;
            return Ok(());
        }

        // Takeover runs on a blocking thread: registry and hosts writes are
        // synchronous and can take tens of milliseconds.
        let domain_set = Arc::clone(&self.domain_set);
        let log = Arc::clone(&self.log);
        let takeover =
            tokio::task::spawn_blocking(move || Takeover::begin(&ports, mode, &domain_set, log))
                .await
                .map_err(|error| format!("接管系统设置失败：{error}"))?;

        self.emit(Event::Takeover {
            uid: self.uid,
            mode: takeover.mode.as_str().to_string(),
            count: config::HOSTS_DOMAINS.len(),
        });
        self.emit(Event::Log {
            uid: self.uid,
            message: format!("接管方式：{}", takeover.mode.as_str()),
        });
        if let Some(mark) = takeover.override_value.as_deref() {
            if takeover.mode == Mode::Hosts && !mark.is_empty() {
                self.emit(Event::Log {
                    uid: self.uid,
                    message: "已写入系统代理例外".to_string(),
                });
            }
        }

        // Warm up the eight core domains, but never block start-up on it.
        let warmup_progress: crate::net::resolver::ProgressFn = {
            let engine = Arc::downgrade(self);
            Arc::new(move |done: usize, total: usize| {
                if let Some(engine) = engine.upgrade() {
                    engine.emit(Event::Warmup {
                        uid: engine.uid,
                        done,
                        total,
                    });
                }
            })
        };
        let core: Vec<String> = config::CORE_DOMAINS
            .iter()
            .map(|host| (*host).to_string())
            .collect();
        let warmed = resolver.test_speed(
            Some(core),
            Some(warmup_progress),
            WARM_CONCURRENCY,
            config::HTTPS_PORT_BASE,
        );
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs_f64(CORE_WARMUP_TIMEOUT),
            warmed,
        )
        .await;

        self.emit(Event::State {
            uid: self.uid,
            state: RunState::Running,
        });

        if !self.stop_requested.load(Ordering::SeqCst) {
            resolver.start_auto_refresh().await;
            // `_warm_rest`: everything outside the core set, in the background.
            let rest = Arc::clone(&resolver);
            tokio::spawn(async move {
                let hosts: Vec<String> = config::HOSTS_DOMAINS
                    .iter()
                    .filter(|host| !config::CORE_DOMAINS.contains(host))
                    .map(|host| (*host).to_string())
                    .collect();
                let _ = rest
                    .test_speed(Some(hosts), None, WARM_CONCURRENCY, config::HTTPS_PORT_BASE)
                    .await;
            });
        }

        // Register the waiter BEFORE checking the flag: `stop` wakes only
        // already-registered waiters, so checking first could miss the wakeup
        // and leave the engine waiting forever.
        let notified = self.notify.notified();
        if !self.stop_requested.load(Ordering::SeqCst) {
            notified.await;
        }
        self.cleanup(Some(server), Some(resolver), Some(takeover))
            .await;
        Ok(())
    }

    /// `_cleanup` , in the same order: stop refreshing, close the
    /// listeners, restore the system.
    async fn cleanup(
        &self,
        server: Option<Arc<GhxServer>>,
        resolver: Option<Arc<DomainResolver>>,
        takeover: Option<Takeover>,
    ) {
        if let Some(resolver) = resolver {
            resolver.shutdown();
            resolver.stop_auto_refresh().await;
        }
        if let Some(server) = server {
            server.stop().await;
        }
        if let Some(mut takeover) = takeover {
            // Explicit restore first so a blocking-thread call cannot be
            // skipped by task abortion; Drop is the safety net.
            let _ = tokio::task::spawn_blocking(move || takeover.restore()).await;
        }
        *self.server.lock().expect("server slot") = None;
        self.log("已恢复系统设置");
    }
}

/// The `mode` field of a saved state, for diagnostics and the CLI.
pub fn saved_mode() -> Option<String> {
    syscfg::load_state().map(|state| state.mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_restore_is_idempotent() {
        let mut takeover = Takeover {
            mode: Mode::Hosts,
            override_value: None,
            override_applied: false,
            override_written: None,
            pac: ProxySnapshot::default(),
            pac_applied: false,
            pac_apply_result: None,
            pac_url_written: None,
            hosts_attempted: false,
            hosts_applied: false,
            git_proxy: BTreeMap::new(),
            git_proxy_applied: false,
            sslverify_urls: BTreeMap::new(),
            sslverify_applied: false,
            restored: true,
            log: crate::logging::noop_sink(),
        };
        // Nothing to undo, and a second call must be a no-op rather than a
        // second round of registry writes.
        takeover.restore();
        takeover.restore();
    }

    #[test]
    fn restore_undoes_a_key_that_did_not_exist_before() {
        // `override_value: None` + `applied` is the "we created the value" case:
        // restore has to run the delete path, not skip it (skipping is what left
        // an empty value behind) and not write an empty string.
        let mut takeover = Takeover {
            mode: Mode::Hosts,
            override_value: None,
            override_applied: true,
            override_written: None,
            pac: ProxySnapshot::default(),
            pac_applied: false,
            pac_apply_result: None,
            pac_url_written: None,
            hosts_attempted: false,
            hosts_applied: false,
            git_proxy: BTreeMap::new(),
            git_proxy_applied: false,
            sslverify_urls: BTreeMap::new(),
            sslverify_applied: false,
            restored: false,
            log: crate::logging::noop_sink(),
        };
        takeover.restore();
        assert!(!takeover.override_applied);
        // Idempotent: a second restore must not try to delete anything again.
        takeover.restore();
    }

    #[test]
    fn pac_url_points_at_the_proxy_port() {
        let takeover = Takeover {
            mode: Mode::Pac,
            override_value: None,
            override_applied: false,
            override_written: None,
            pac: ProxySnapshot::default(),
            pac_applied: false,
            pac_apply_result: None,
            pac_url_written: None,
            hosts_attempted: false,
            hosts_applied: false,
            git_proxy: BTreeMap::new(),
            git_proxy_applied: false,
            sslverify_urls: BTreeMap::new(),
            sslverify_applied: false,
            restored: false,
            log: crate::logging::noop_sink(),
        };
        let mut ports = BTreeMap::new();
        ports.insert("proxy".to_string(), 38457u16);
        assert_eq!(takeover.pac_url(&ports), "http://127.0.0.1:38457/proxy.pac");
    }

    #[test]
    fn mode_names_match() {
        assert_eq!(Mode::Hosts.as_str(), "hosts");
        assert_eq!(Mode::Pac.as_str(), "pac");
    }

    #[test]
    fn override_still_ours_compares_exactly() {
        // The written value still in place: restoring is safe.
        assert!(override_still_ours(
            &Some("a;b".to_string()),
            &Some("a;b".to_string())
        ));
        // We deleted the key and it is still absent: restoring means staying deleted.
        assert!(override_still_ours(&None, &None));
        // The value changed externally: preserve the user's change, do not restore.
        assert!(!override_still_ours(
            &Some("a;b".to_string()),
            &Some("a".to_string())
        ));
        // We wrote a value but the key is gone again: somebody removed it.
        assert!(!override_still_ours(&Some("a;b".to_string()), &None));
        // We never wrote, but a value exists now: not ours to remove.
        assert!(!override_still_ours(&None, &Some("a".to_string())));
    }
}
