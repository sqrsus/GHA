use std::collections::BTreeMap;
use std::path::PathBuf;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// `CREATE_NO_WINDOW`: keep `certutil` / `ipconfig` / `git` from flashing a
/// console window on a GUI launch.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[allow(unused_variables)]
pub fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

pub const BEGIN_MARK: &str = "# ghx begin";
pub const END_MARK: &str = "# ghx end";
pub const CONFLICT_MARK: &str = "# ghx: ";
pub const CRLF: &str = "\r\n";

#[derive(Debug)]
pub enum HostsError {
    Permission,
    Io(String),
}

impl std::fmt::Display for HostsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostsError::Permission => write!(f, "没有写入 hosts 的权限，请以管理员身份运行"),
            HostsError::Io(msg) => write!(f, "写入 hosts 失败：{msg}"),
        }
    }
}

impl std::error::Error for HostsError {}

/// `supported` — the takeover paths are Windows-only.
pub const fn supported() -> bool {
    cfg!(windows)
}

pub fn hosts_path() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    PathBuf::from(root).join("System32\\drivers\\etc\\hosts")
}

pub fn state_file() -> PathBuf {
    crate::core::config::home_dir().join("state.json")
}

// ---------------------------------------------------------------------------
// hosts
// ---------------------------------------------------------------------------

/// `_read_hosts` : decode as UTF-8 (with BOM detection), fall back to
/// lossy UTF-8 for legacy encodings. Hosts entries (IP/domain) are always
/// ASCII; only comments may use non-ASCII, which lossy decoding preserves
/// as best-effort without a large encoding table.
pub fn read_hosts() -> Result<(String, &'static str), HostsError> {
    let raw = std::fs::read(hosts_path()).map_err(|error| HostsError::Io(error.to_string()))?;
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok((String::from_utf8_lossy(&raw[3..]).into_owned(), "utf-8"));
    }
    match std::str::from_utf8(&raw) {
        Ok(text) => Ok((text.to_string(), "utf-8")),
        Err(_) => Ok((String::from_utf8_lossy(&raw).into_owned(), "utf-8")),
    }
}

fn encode(text: &str, _encoding: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

#[allow(dead_code)]
fn decode(raw: &[u8], encoding: &str) -> Result<String, ()> {
    match encoding {
        "utf-8" => std::str::from_utf8(raw).map(str::to_string).map_err(|_| ()),
        _ => std::str::from_utf8(raw).map(str::to_string).map_err(|_| ()),
    }
}

/// In-place write. `std::fs::write` truncates the existing file, keeping its
/// ACL and owner, which a temp-file rename would not.
fn write_hosts(text: &str, encoding: &str) -> Result<(), HostsError> {
    std::fs::write(hosts_path(), encode(text, encoding)).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => HostsError::Permission,
        _ => HostsError::Io(error.to_string()),
    })
}

pub fn hosts_applied() -> bool {
    match read_hosts() {
        Ok((text, _)) => text.contains(BEGIN_MARK),
        Err(_) => false,
    }
}

/// `can_write_hosts` — probes write access without changing
/// the file. False means PAC mode.
pub fn can_write_hosts() -> bool {
    if !supported() || !hosts_path().is_file() {
        return false;
    }
    std::fs::OpenOptions::new()
        .append(true)
        .open(hosts_path())
        .is_ok()
}

fn strip_block(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(lines.len());
    let mut inside = false;
    let mut found = false;
    for line in lines {
        if line.trim() == BEGIN_MARK {
            inside = true;
            found = true;
            continue;
        }
        if line.trim() == END_MARK {
            inside = false;
            continue;
        }
        if !inside {
            out.push(line);
        }
    }
    (out, found)
}

fn is_conflicting(line: &str, domain_set: &crate::core::config::DomainSet) -> bool {
    let stripped = line.trim();
    if stripped.is_empty() || stripped.starts_with('#') {
        return false;
    }
    let normalized = stripped.replace('\t', " ");
    let items: Vec<&str> = normalized
        .split(' ')
        .filter(|item| !item.is_empty())
        .collect();
    if items.len() < 2 {
        return false;
    }
    domain_set.matches(items[1].trim_matches('.'))
}

/// `apply_hosts` — write the managed block.
pub fn apply_hosts(
    domains: &[&str],
    domain_set: &crate::core::config::DomainSet,
) -> Result<bool, HostsError> {
    if !supported() {
        return Ok(false);
    }
    let (text, encoding) = read_hosts()?;
    // `CRLF if CRLF in text or "\r\n" not in text else "\n"` — keep the
    // file's own line ending, and default to CRLF for a single-line file.
    let newline = if !text.contains('\n') || text.contains(CRLF) {
        CRLF
    } else {
        "\n"
    };
    let mut lines = strip_block(split_lines(&text)).0;
    for line in lines.iter_mut() {
        if is_conflicting(line, domain_set) {
            *line = format!("{CONFLICT_MARK}{line}");
        }
    }
    let mut block: Vec<String> = vec![BEGIN_MARK.to_string()];
    block.extend(domains.iter().map(|domain| format!("127.0.0.1 {domain}")));
    block.push(END_MARK.to_string());

    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.push(String::new());
    lines.extend(block);
    lines.push(String::new());

    write_hosts(&lines.join(newline), encoding)?;
    flush_dns();
    Ok(true)
}

/// `restore_hosts` : drop the block and un-comment whatever we
/// had to disable.
pub fn restore_hosts() -> bool {
    if !supported() || !hosts_path().is_file() {
        return false;
    }
    let Ok((text, encoding)) = read_hosts() else {
        return false;
    };
    let newline = if text.contains(CRLF) { CRLF } else { "\n" };
    let (mut lines, found) = strip_block(split_lines(&text));
    let mut restored = false;
    for line in lines.iter_mut() {
        if let Some(rest) = line.strip_prefix(CONFLICT_MARK) {
            *line = rest.to_string();
            restored = true;
        }
    }
    if !found && !restored {
        return false;
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let text = format!("{}{newline}", lines.join(newline));
    if write_hosts(&text, encoding).is_err() {
        return false;
    }
    flush_dns();
    true
}

/// Splits on either line ending like `str.splitlines`, keeping empty
/// interior lines and dropping the trailing newline.
fn split_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => out.push(std::mem::take(&mut current)),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `flush_dns` .
/// calls `dnsapi.DnsFlushResolverCache` first and then shells out to
/// `ipconfig /flushdns`. The Windows crate does not expose that entry point
/// (it lives in `dnsapi.dll` without a metadata binding), and `ipconfig` does
/// the same cache flush, so only the subprocess path remains.
pub fn flush_dns() {
    #[cfg(windows)]
    {
        if !supported() {
            return;
        }
        let mut command = std::process::Command::new("ipconfig");
        command.arg("/flushdns");
        hide_console(&mut command);
        let _ = command.output();
    }
}

// ---------------------------------------------------------------------------
// WinINet
// ---------------------------------------------------------------------------

pub const VALUE_ENABLE: &str = "ProxyEnable";
pub const VALUE_SERVER: &str = "ProxyServer";
pub const VALUE_OVERRIDE: &str = "ProxyOverride";
pub const VALUE_AUTOCONFIG: &str = "AutoConfigURL";
#[cfg(windows)]
const REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

/// `notify_change` — tells WinINet to re-read the settings.
pub fn notify_change() {
    #[cfg(windows)]
    {
        if !supported() {
            return;
        }
        const SETTINGS_CHANGED: u32 = 39;
        const REFRESH: u32 = 37;
        // SAFETY: these only poke global proxy state.
        unsafe {
            let _ = windows::Win32::Networking::WinInet::InternetSetOptionW(
                None,
                SETTINGS_CHANGED,
                None,
                0,
            );
            let _ = windows::Win32::Networking::WinInet::InternetSetOptionW(None, REFRESH, None, 0);
        }
    }
}

/// `system_proxy` : `(ProxyEnable, ProxyServer)`.
#[allow(dead_code)]
pub fn system_proxy() -> (u32, String) {
    #[cfg(windows)]
    {
        (
            reg_read_dword(VALUE_ENABLE).unwrap_or(0),
            reg_read_string(VALUE_SERVER).unwrap_or_default(),
        )
    }
    #[cfg(not(windows))]
    {
        (0, String::new())
    }
}

/// The current `ProxyOverride` value, read-only. Used to snapshot *before* any
/// write, so `state.json` can be persisted first (defect fix #2).
pub fn proxy_override_value() -> Option<String> {
    reg_read_string(VALUE_OVERRIDE)
}

/// Reads the current `AutoConfigURL` registry value, for transactional
/// restore: only restore when the value still points at our PAC URL.
pub fn auto_config_url() -> Option<String> {
    reg_read_string(VALUE_AUTOCONFIG)
}

/// `proxy_override_add` : append patterns to the current list.
/// The pre-existing value is deliberately *not* returned: the caller snapshots
/// it with [`proxy_override_value`] before calling, so the original text —
/// spacing included, or the absence of the key — survives verbatim. Returning
/// it from here would hand back a lossy copy (`unwrap_or_default` erases the
/// "no value" case, and a trimmed rewrite loses the original formatting).
/// Fails loudly when the registry write fails (defect #3) — the hosts takeover
/// itself does not depend on it.
pub fn proxy_override_add(patterns: &[String]) -> Result<(), String> {
    let previous = reg_read_string(VALUE_OVERRIDE).unwrap_or_default();
    let mut items: Vec<String> = previous
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect();
    for pattern in patterns {
        if !items.contains(pattern) {
            items.push(pattern.clone());
        }
    }
    if !reg_write_string(VALUE_OVERRIDE, &items.join(";")) {
        return Err(format!("无法写入注册表值 {VALUE_OVERRIDE}"));
    }
    notify_change();
    Ok(())
}

/// Removes `ProxyOverride` entirely.
/// This is the faithful restore when the value did not exist before the
/// takeover: writing an empty string back would leave a value behind where
/// there was none, which is exactly what makes the old snapshot lossy.
pub fn proxy_override_delete() -> bool {
    let ok = reg_delete(VALUE_OVERRIDE);
    if ok {
        notify_change();
    }
    ok
}

/// Returns false when the registry write failed (defect #3).
pub fn proxy_override_set(value: &str) -> bool {
    let ok = reg_write_string(VALUE_OVERRIDE, value);
    if ok {
        notify_change();
    }
    ok
}

/// The three values `enable_pac` snapshots before it changes them. Field names
/// match the registry names, which is also the snapshot key layout.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ProxySnapshot {
    #[serde(
        rename = "ProxyEnable",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub enable: Option<u32>,
    #[serde(
        rename = "ProxyServer",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub server: Option<String>,
    #[serde(
        rename = "AutoConfigURL",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub auto_config: Option<String>,
}

impl ProxySnapshot {
    pub fn is_empty(&self) -> bool {
        self.enable.is_none() && self.server.is_none() && self.auto_config.is_none()
    }
}

/// Reads the three values `enable_pac` is about to overwrite.
pub fn proxy_snapshot() -> ProxySnapshot {
    ProxySnapshot {
        enable: reg_read_dword(VALUE_ENABLE),
        server: reg_read_string(VALUE_SERVER),
        auto_config: reg_read_string(VALUE_AUTOCONFIG),
    }
}

/// `enable_pac` — snapshot, then point WinINet at the PAC.
pub fn enable_pac(pac_url: &str) -> ProxySnapshot {
    let snapshot = proxy_snapshot();
    apply_pac(pac_url);
    snapshot
}

/// The write half of `enable_pac`, callable after `state.json` already records
/// the snapshot. Writes three registry values in order; returns which ones
/// succeeded so the caller can roll back partial writes (#1).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PacApplyResult {
    pub enable_written: bool,
    pub server_deleted: bool,
    pub auto_config_written: bool,
}

impl PacApplyResult {
    pub fn all_ok(&self) -> bool {
        self.enable_written && self.server_deleted && self.auto_config_written
    }
}

pub fn apply_pac(pac_url: &str) -> PacApplyResult {
    let enable_written = reg_write_dword(VALUE_ENABLE, 0);
    let server_deleted = reg_delete(VALUE_SERVER);
    let auto_config_written = reg_write_string(VALUE_AUTOCONFIG, pac_url);
    if enable_written && server_deleted && auto_config_written {
        notify_change();
    }
    PacApplyResult {
        enable_written,
        server_deleted,
        auto_config_written,
    }
}

/// Roll back a partial PAC apply: restore each value that was written.
pub fn rollback_pac(result: &PacApplyResult) {
    if result.enable_written || result.server_deleted || result.auto_config_written {
        // We can't know the original values here; just clear everything
        // to a safe state (proxy disabled, no auto-config).
        reg_write_dword(VALUE_ENABLE, 0);
        reg_delete(VALUE_SERVER);
        reg_delete(VALUE_AUTOCONFIG);
        notify_change();
    }
}

/// `restore_auto_config` . Returns false when a write failed
/// (#3); the caller keeps the snapshot so a later attempt can retry.
pub fn restore_auto_config(snapshot: &ProxySnapshot) -> bool {
    if snapshot.is_empty() {
        return true;
    }
    let ok = reg_write_dword(VALUE_ENABLE, snapshot.enable.unwrap_or(0))
        && match &snapshot.server {
            Some(value) => reg_write_string(VALUE_SERVER, value),
            None => reg_delete(VALUE_SERVER),
        }
        && match &snapshot.auto_config {
            Some(value) => reg_write_string(VALUE_AUTOCONFIG, value),
            None => reg_delete(VALUE_AUTOCONFIG),
        };
    if ok {
        notify_change();
    }
    ok
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn reg_read_dword(name: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    };
    let path = wide(REG_PATH);
    let value = wide(name);
    let mut key = Default::default();
    // SAFETY: the handle is closed on both exits; the buffer matches `size`.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return None;
        }
        let mut kind = Default::default();
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut data: u32 = 0;
        let status = RegQueryValueExW(
            key,
            PCWSTR(value.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if status.is_err() || kind != REG_DWORD {
            return None;
        }
        Some(data)
    }
}

#[cfg(windows)]
fn reg_read_string(name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ,
        REG_SZ,
    };
    let path = wide(REG_PATH);
    let value = wide(name);
    let mut key = Default::default();
    // SAFETY: `size` is queried first, the buffer is then allocated to match.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return None;
        }
        let mut kind = Default::default();
        let mut size: u32 = 0;
        if RegQueryValueExW(
            key,
            PCWSTR(value.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
        .is_err()
            || size == 0
        {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let status = RegQueryValueExW(
            key,
            PCWSTR(value.as_ptr()),
            None,
            Some(&mut kind),
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if status.is_err() || !(kind == REG_SZ || kind == REG_EXPAND_SZ) {
            return None;
        }
        let wide_text: Vec<u16> = buffer
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&wide_text))
    }
}

#[cfg(windows)]
fn reg_write_string(name: &str, value: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    let path = wide(REG_PATH);
    let key_name = wide(name);
    let data = wide(value);
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(
            data.as_ptr() as *const u8,
            data.len() * std::mem::size_of::<u16>(),
        )
    };
    let mut key = Default::default();
    // SAFETY: `data` outlives the call.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        let ok = RegSetValueExW(key, PCWSTR(key_name.as_ptr()), None, REG_SZ, Some(bytes)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

#[cfg(windows)]
fn reg_write_dword(name: &str, value: u32) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD,
    };
    let path = wide(REG_PATH);
    let key_name = wide(name);
    let bytes = value.to_le_bytes();
    let mut key = Default::default();
    // SAFETY: `bytes` outlives the call.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        let ok = RegSetValueExW(
            key,
            PCWSTR(key_name.as_ptr()),
            None,
            REG_DWORD,
            Some(&bytes),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

/// A missing value is the expected common case and counts as success.
#[cfg(windows)]
fn reg_delete(name: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };
    let path = wide(REG_PATH);
    let key_name = wide(name);
    let mut key = Default::default();
    // SAFETY: the key handle is closed on both exits.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        // `RegDeleteValueW` reports `WIN32_ERROR` directly (not a `Result`).
        let code = RegDeleteValueW(key, PCWSTR(key_name.as_ptr()));
        // Deleting a value that is not there already restored it.
        let ok = code == ERROR_SUCCESS || code == ERROR_FILE_NOT_FOUND;
        let _ = RegCloseKey(key);
        ok
    }
}

// Non-Windows stubs keep `--check` and the unit tests compiling on the WSL host.

#[cfg(not(windows))]
fn reg_read_dword(_name: &str) -> Option<u32> {
    None
}
#[cfg(not(windows))]
fn reg_read_string(_name: &str) -> Option<String> {
    None
}
#[cfg(not(windows))]
fn reg_write_string(_name: &str, _value: &str) -> bool {
    true
}
#[cfg(not(windows))]
fn reg_write_dword(_name: &str, _value: u32) -> bool {
    true
}
#[cfg(not(windows))]
fn reg_delete(_name: &str) -> bool {
    true
}

// ---------------------------------------------------------------------------
// git config
// ---------------------------------------------------------------------------

pub const GIT_PROXY_KEYS: [&str; 4] = [
    "http.https://github.com/.proxy",
    "https.https://github.com/.proxy",
    "http.https://codeload.github.com/.proxy",
    "https.https://codeload.github.com/.proxy",
];

/// Per-URL `sslVerify` (defect fix #3): only the two intercepted hosts get
/// verification relaxed, so an unrelated repository that relies on a corporate
/// certificate keeps working. The global `http.sslverify` is left alone.
pub const GIT_SSLVERIFY_KEYS: [&str; 2] = [
    "http.https://github.com/.sslVerify",
    "http.https://codeload.github.com/.sslVerify",
];

fn git_run(args: &[&str]) -> (bool, String) {
    let mut command = std::process::Command::new("git");
    command.args(args);
    hide_console(&mut command);
    match command.output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            (output.status.success(), text.trim().to_string())
        }
        Err(_) => (false, String::new()),
    }
}

pub fn git_available() -> bool {
    git_run(&["--version"]).0
}

pub fn git_sslverify() -> Option<String> {
    let (ok, out) = git_run(&["config", "--global", "--get", "http.sslverify"]);
    if ok && !out.is_empty() {
        Some(out)
    } else {
        None
    }
}

pub fn git_get_many(keys: &[&str]) -> BTreeMap<String, Option<String>> {
    keys.iter()
        .map(|key| {
            let (ok, out) = git_run(&["config", "--global", "--get", key]);
            let value = if ok && !out.is_empty() {
                Some(out)
            } else {
                None
            };
            ((*key).to_string(), value)
        })
        .collect()
}

pub fn git_set_many(snapshot: &BTreeMap<String, Option<String>>) {
    for (key, value) in snapshot {
        match value {
            None => {
                git_run(&["config", "--global", "--unset-all", key]);
            }
            Some(value) => {
                git_run(&["config", "--global", key, value]);
            }
        }
    }
}

pub fn git_sslverify_snapshot() -> BTreeMap<String, Option<String>> {
    git_get_many(&GIT_SSLVERIFY_KEYS)
}

/// Sets (or clears, with `None`) the per-URL `sslVerify` for both hosts.
pub fn set_git_sslverify_per_url(value: Option<&str>) {
    let snapshot: BTreeMap<String, Option<String>> = GIT_SSLVERIFY_KEYS
        .iter()
        .map(|key| ((*key).to_string(), value.map(str::to_string)))
        .collect();
    git_set_many(&snapshot);
}

pub fn git_proxy_snapshot() -> BTreeMap<String, Option<String>> {
    git_get_many(&GIT_PROXY_KEYS)
}

pub fn git_proxy_apply(port: u16) {
    let value = format!("http://127.0.0.1:{port}");
    for key in GIT_PROXY_KEYS {
        git_run(&["config", "--global", key, &value]);
    }
}

pub fn git_proxy_restore(snapshot: &BTreeMap<String, Option<String>>) {
    git_set_many(snapshot);
}

// ---------------------------------------------------------------------------
// state.json
// ---------------------------------------------------------------------------

/// Everything the takeover changed, written **before** the change is made so an
/// interrupted start-up can always be undone (defect fix #2).
/// `override` holds the registry value verbatim (`None` = the key did not
/// exist); `override_applied` records whether it was actually written, which is
/// what tells recovery to put the old value back or to delete the key again.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TakeoverState {
    #[serde(default, deserialize_with = "null_as_default")]
    pub ports: BTreeMap<String, u16>,
    #[serde(default)]
    pub mode: String,
    #[serde(default, rename = "override")]
    pub override_value: Option<String>,
    #[serde(default)]
    pub override_applied: bool,
    /// The exact ProxyOverride value we wrote, for transactional restore:
    /// recovery only restores when the current value matches this exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_written: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub pac: ProxySnapshot,
    #[serde(default)]
    pub pac_apply_result: PacApplyResult,
    #[serde(default)]
    pub pac_url_written: Option<String>,
    #[serde(default)]
    pub hosts_attempted: bool,
    #[serde(default)]
    pub hosts_applied: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub git_proxy: BTreeMap<String, Option<String>>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub sslverify_urls: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub at: f64,
}

/// A `null` where an object is expected is treated as "absent".
/// Not a compatibility shim: `null` is simply the most common way a hand-edited
/// or truncated state file fails, and losing the whole record over one `null`
/// would mean losing the restore instructions it carries.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    let value = <Option<T> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(value.unwrap_or_default())
}

/// Fails loudly when the file cannot be written (#2): the caller logs it, an
/// interrupted takeover is then still recoverable from `state.json`.
pub fn save_state(state: &TakeoverState) -> std::io::Result<()> {
    let mut data = state.clone();
    data.pid = std::process::id();
    data.at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|delta| delta.as_secs_f64())
        .unwrap_or(0.0);
    write_json(&state_file(), &data)
}

pub fn load_state() -> Option<TakeoverState> {
    let text = std::fs::read_to_string(state_file()).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_state() -> std::io::Result<()> {
    // A missing state file means there is nothing to undo, which is success.
    match std::fs::remove_file(state_file()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_json(path: &std::path::Path, payload: &impl serde::Serialize) -> std::io::Result<()> {
    let Ok(text) = serde_json::to_string_pretty(payload) else {
        return Err(std::io::Error::other("state payload does not serialize"));
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// `pid_alive` — decides whether a leftover `state.json`
/// belongs to a live instance or to a crash.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: the handle is closed as soon as it is opened.
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(handle) => {
                    let _ = CloseHandle(handle);
                    true
                }
                Err(_) => false,
            }
        }
    }
    #[cfg(not(windows))]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}

/// #1: Acquire a process-lifetime named mutex to prevent two instances
/// from running simultaneously. Returns true when this instance owns
/// the lock; false when another instance is already running.
/// The handle is intentionally leaked (never closed) so it lives for
/// the entire process lifetime, which is what makes it a real lock.
pub fn acquire_instance_lock() -> bool {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        // SAFETY: the mutex name is a fixed constant; the handle is
        // leaked via mem::forget so it outlives all other cleanup.
        unsafe {
            let name: Vec<u16> = "Global\\gha_single_instance\0".encode_utf16().collect();
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            match handle {
                Ok(h) => {
                    let _ = h;
                    GetLastError() != ERROR_ALREADY_EXISTS
                }
                Err(_) => false,
            }
        }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_stripping_is_marker_based() {
        let lines = split_lines("a\n# ghx begin\n127.0.0.1 github.com\n# ghx end\nb\n");
        let (out, found) = strip_block(lines);
        assert!(found);
        assert_eq!(out, vec!["a", "b"]);
    }

    #[test]
    fn missing_block_reports_not_found() {
        let (out, found) = strip_block(split_lines("a\r\nb\r\n"));
        assert!(!found);
        assert_eq!(out, vec!["a", "b"]);
    }

    #[test]
    fn conflict_detection_ignores_comments_and_short_lines() {
        let set = crate::core::config::DomainSet::new();
        assert!(is_conflicting("1.2.3.4 github.com", &set));
        assert!(is_conflicting("1.2.3.4\traw.githubusercontent.com", &set));
        assert!(!is_conflicting("# 1.2.3.4 github.com", &set));
        assert!(!is_conflicting("127.0.0.1", &set));
        assert!(!is_conflicting("", &set));
        assert!(!is_conflicting("1.2.3.4 example.org", &set));
    }

    #[test]
    fn split_lines_handles_both_endings_and_trailing_newline() {
        assert_eq!(split_lines("a\r\nb\nc"), vec!["a", "b", "c"]);
        assert_eq!(split_lines("a\r\n"), vec!["a"]);
        assert_eq!(split_lines(""), Vec::<String>::new());
    }

    #[test]
    fn utf8_round_trips() {
        let text = "# 注释\r\n127.0.0.1 github.com\r\n";
        let bytes = encode(text, "utf-8");
        assert_eq!(String::from_utf8(bytes).unwrap(), text);
    }

    #[test]
    fn utf8_decode_rejects_invalid() {
        assert!(decode(b"plain", "utf-8").is_ok());
        assert!(decode(&[0xFF, 0xFE, 0x00], "utf-8").is_err());
    }

    #[test]
    fn state_round_trips_through_json() {
        let mut state = TakeoverState {
            mode: "hosts".to_string(),
            override_value: Some("localhost".to_string()),
            override_applied: true,
            ..Default::default()
        };
        state.ports.insert("https".to_string(), 443);
        state
            .sslverify_urls
            .insert(GIT_SSLVERIFY_KEYS[0].to_string(), Some("false".to_string()));
        let text = serde_json::to_string(&state).unwrap();
        let back: TakeoverState = serde_json::from_str(&text).unwrap();
        assert_eq!(back.mode, "hosts");
        assert_eq!(back.ports["https"], 443);
        assert_eq!(back.override_value.as_deref(), Some("localhost"));
        assert!(back.override_applied);
    }

    #[test]
    fn absent_override_survives_the_round_trip_as_absent() {
        // The snapshot must keep "the key did not exist" distinct from "the key
        // held an empty string": recovery deletes in the first case and writes
        // in the second, and writing an empty value leaves a key behind.
        let state = TakeoverState {
            override_applied: true,
            override_value: None,
            ..Default::default()
        };
        let back: TakeoverState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(back.override_applied);
        assert!(back.override_value.is_none());

        let spaced = TakeoverState {
            override_value: Some(" localhost; *.local ".to_string()),
            ..Default::default()
        };
        let back: TakeoverState =
            serde_json::from_str(&serde_json::to_string(&spaced).unwrap()).unwrap();
        assert_eq!(back.override_value.as_deref(), Some(" localhost; *.local "));
    }
}
