use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, RootCertStore, ServerConfig};

use crate::core::config;

pub const CA_DAYS: i64 = 3650;
pub const LEAF_DAYS: i64 = 365;
/// `LEAF_RENEW_AFTER = 300 * 86400`.
pub const LEAF_RENEW_AFTER: Duration = Duration::from_secs(300 * 86_400);
pub const FALLBACK_NAME: &str = "gha-local";

#[derive(Debug)]
pub enum CertError {
    Io(std::io::Error),
    Generate(String),
    MissingCa,
    BadCaKey(String),
}

impl std::fmt::Display for CertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CertError::Io(e) => write!(f, "根证书目录不可写：{e}"),
            CertError::Generate(msg) => write!(f, "本机证书生成失败：{msg}"),
            CertError::MissingCa => write!(f, "根证书不存在"),
            CertError::BadCaKey(msg) => write!(f, "根证书私钥无法读取：{msg}"),
        }
    }
}

impl std::error::Error for CertError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CertError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for CertError {
    fn from(e: std::io::Error) -> Self {
        CertError::Io(e)
    }
}

type Result<T> = std::result::Result<T, CertError>;

/// The root CA, in the two forms we need: PEM text for re-parsing and the
/// parsed key for signing. Both live in one struct so a reload is atomic.
struct Ca {
    cert_pem: String,
    key: KeyPair,
    cert_der: CertificateDer<'static>,
}

impl Ca {
    fn issuer(&self) -> Issuer<'_, &KeyPair> {
        // `Issuer::from_ca_cert_pem` re-reads the parsed extensions (key usage,
        // key id method, subject). Cheap next to the signature itself, and it
        // keeps `Ca` free of a self-referential borrow.
        Issuer::from_ca_cert_pem(&self.cert_pem, &self.key)
            .expect("CA PEM was validated when it was loaded")
    }
}

pub struct CertService {
    ca: Mutex<Option<Arc<Ca>>>,
    leaves: Mutex<HashMap<String, Arc<CertifiedKey>>>,
    servers: Mutex<HashMap<String, Arc<ServerConfig>>>,
    clients: Mutex<HashMap<bool, Arc<ClientConfig>>>,
    thumbprint: OnceLock<String>,
}

impl CertService {
    pub fn new() -> Self {
        // rustls needs a process-wide provider before any config is built; the
        // second call (a second service in tests) is a harmless no-op. The
        // `ring` backend is chosen deliberately: `aws-lc-rs` needs cmake+nasm,
        // which the WSL cross-compile host does not have.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        Self {
            ca: Mutex::new(None),
            leaves: Mutex::new(HashMap::new()),
            servers: Mutex::new(HashMap::new()),
            clients: Mutex::new(HashMap::new()),
            thumbprint: OnceLock::new(),
        }
    }

    /// `ensure_ca` : true when a new root was created.
    /// A CA key that exists but cannot be parsed is moved aside and replaced,
    /// because the alternative — failing every start-up — leaves the user with
    /// no way back into the app. The new root is installed right after this in
    /// `Engine::start`, so the trust store converges again.
    pub fn ensure_ca(&self) -> Result<bool> {
        std::fs::create_dir_all(config::ca_dir())?;
        std::fs::create_dir_all(config::leaf_dir())?;

        let cert_path = config::ca_cert_file();
        let key_path = config::ca_key_file();
        if cert_path.is_file() && key_path.is_file() {
            if self.load_ca(&cert_path, &key_path).is_ok() {
                return Ok(false);
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|delta| delta.as_secs())
                .unwrap_or(0);
            for path in [&cert_path, &key_path] {
                let backup = PathBuf::from(format!("{}.bad-{stamp}", path.display()));
                let _ = std::fs::rename(path, backup);
            }
            // Leaves were signed by the old root and are useless now.
            let _ = std::fs::remove_dir_all(config::leaf_dir());
            std::fs::create_dir_all(config::leaf_dir())?;
        }

        let key = KeyPair::generate().map_err(|error| CertError::Generate(error.to_string()))?;
        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|error| CertError::Generate(error.to_string()))?;
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Constrained(1));
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
        ];
        params.not_before = window_start();
        params.not_after = window_end(CA_DAYS);
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "GHA");
        params.distinguished_name = name;

        let cert = params
            .self_signed(&key)
            .map_err(|error| CertError::Generate(error.to_string()))?;

        write_private(&key_path, key.serialize_pem().as_bytes())?;
        write_public(&cert_path, cert.pem().as_bytes())?;

        let ca = Ca {
            cert_pem: cert.pem(),
            key,
            cert_der: cert.der().clone(),
        };
        *self.ca.lock().expect("ca lock") = Some(Arc::new(ca));
        Ok(true)
    }

    fn load_ca(&self, cert_path: &Path, key_path: &Path) -> Result<Arc<Ca>> {
        if let Some(ca) = self.ca.lock().expect("ca lock").as_ref() {
            return Ok(Arc::clone(ca));
        }
        let cert_pem = std::fs::read_to_string(cert_path)?;
        let key_pem = std::fs::read_to_string(key_path)?;
        let key =
            KeyPair::from_pem(&key_pem).map_err(|error| CertError::BadCaKey(error.to_string()))?;
        Issuer::from_ca_cert_pem(&cert_pem, &key)
            .map_err(|error| CertError::BadCaKey(error.to_string()))?;
        let cert_der = pem_to_der(&cert_pem)
            .ok_or_else(|| CertError::BadCaKey("根证书不是有效的 PEM".to_string()))?;
        let ca = Arc::new(Ca {
            cert_pem,
            key,
            cert_der,
        });
        *self.ca.lock().expect("ca lock") = Some(Arc::clone(&ca));
        Ok(ca)
    }

    fn ca(&self) -> Result<Arc<Ca>> {
        self.load_ca(&config::ca_cert_file(), &config::ca_key_file())
    }

    /// `thumbprint` : SHA-1 of the DER body, upper-case hex.
    pub fn thumbprint(&self) -> String {
        self.thumbprint
            .get_or_init(|| {
                let Ok(ca) = self.ca() else {
                    return String::new();
                };
                use ring::digest;
                let digest =
                    digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, ca.cert_der.as_ref());
                digest
                    .as_ref()
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect()
            })
            .clone()
    }

    /// `install_trust` : try the per-user store, then the
    /// machine store. Both attempts are made so a machine-scope success is not
    /// lost when the user store is read-only.
    pub fn install_trust(&self) -> bool {
        let cert = config::ca_cert_file();
        if !cert.is_file() {
            return false;
        }
        #[cfg(windows)]
        {
            let mut ok = false;
            for extra in [["-user", "Root"], ["Root", ""]] {
                let mut command = std::process::Command::new("certutil");
                command.arg("-addstore").arg("-f");
                for item in extra {
                    if !item.is_empty() {
                        command.arg(item);
                    }
                }
                command.arg(&cert);
                crate::system::syscfg::hide_console(&mut command);
                if command
                    .output()
                    .map(|output| output.status.success())
                    .unwrap_or(false)
                {
                    ok = true;
                }
            }
            ok
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// `_pick_name` .
    pub fn pick_name(domain: &str) -> String {
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        if domain.is_empty() {
            return FALLBACK_NAME.to_string();
        }
        if config::HOSTS_DOMAINS.contains(&domain.as_str())
            || config::WILDCARD_DOMAINS.contains(&domain.as_str())
        {
            return domain;
        }
        let labels: Vec<&str> = domain.split('.').collect();
        for count in 1..labels.len() {
            let wildcard = format!("*.{}", labels[count..].join("."));
            if config::WILDCARD_DOMAINS.contains(&wildcard.as_str()) {
                return wildcard;
            }
        }
        FALLBACK_NAME.to_string()
    }

    /// `_ensure_leaf` — reuse an existing pair for 300 days.
    pub fn ensure_leaf(&self, name: &str) -> Result<Arc<CertifiedKey>> {
        if let Some(cached) = self.leaves.lock().expect("leaf lock").get(name) {
            return Ok(Arc::clone(cached));
        }
        let stem = safe_name(name);
        let crt = config::leaf_dir().join(format!("{stem}.crt"));
        let key = config::leaf_dir().join(format!("{stem}.key"));
        let fresh = |path: &Path| -> bool {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age < LEAF_RENEW_AFTER)
        };
        let certified = if crt.is_file() && key.is_file() && fresh(&crt) && fresh(&key) {
            match load_certified(&crt, &key) {
                Ok(certified) => certified,
                // A half-written pair from a previous crash: re-issue.
                Err(_) => self.issue_leaf(name, &crt, &key)?,
            }
        } else {
            self.issue_leaf(name, &crt, &key)?
        };
        let certified = Arc::new(certified);
        self.leaves
            .lock()
            .expect("leaf lock")
            .insert(name.to_string(), Arc::clone(&certified));
        Ok(certified)
    }

    fn issue_leaf(&self, name: &str, crt: &Path, key_path: &Path) -> Result<CertifiedKey> {
        let ca = self.ca()?;
        let leaf_key =
            KeyPair::generate().map_err(|error| CertError::Generate(error.to_string()))?;
        let mut names: Vec<String> = if name == FALLBACK_NAME {
            // One certificate for every host we take over, so a stray SNI never
            // pays for an issuance.
            let mut list: Vec<String> = config::HOSTS_DOMAINS
                .iter()
                .chain(config::WILDCARD_DOMAINS.iter())
                .map(|item| (*item).to_string())
                .collect();
            list.push("localhost".to_string());
            list
        } else {
            let mut list = vec![name.to_string()];
            if let Some(base) = name.strip_prefix("*.") {
                list.push(base.to_string());
            }
            list
        };
        // Always present, matching the `,IP:127.0.0.1,DNS:localhost` suffix.
        names.dedup();
        names.push("127.0.0.1".to_string());
        names.push("localhost".to_string());

        let mut params = CertificateParams::new(names.clone())
            .map_err(|error| CertError::Generate(error.to_string()))?;
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        params.not_before = window_start();
        params.not_after = window_end(LEAF_DAYS);
        let mut subject = DistinguishedName::new();
        subject.push(
            DnType::CommonName,
            names.first().map(String::as_str).unwrap_or(name),
        );
        params.distinguished_name = subject;

        let certificate = params
            .signed_by(&leaf_key, &ca.issuer())
            .map_err(|error| CertError::Generate(error.to_string()))?;

        let chain = vec![certificate.der().clone(), ca.cert_der.clone()];
        let key_der = PrivatePkcs8KeyDer::from(leaf_key.serialize_der());
        let signing =
            rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(key_der))
                .map_err(|error| CertError::Generate(error.to_string()))?;

        write_private(key_path, leaf_key.serialize_pem().as_bytes())?;
        write_public(crt, certificate.pem().as_bytes())?;

        Ok(CertifiedKey::new(chain, signing))
    }

    /// `context_for` — the server config for one leaf name.
    pub fn server_config(&self, name: &str) -> Result<Arc<ServerConfig>> {
        if let Some(cached) = self.servers.lock().expect("server lock").get(name) {
            return Ok(Arc::clone(cached));
        }
        let certified = self.ensure_leaf(name)?;
        let config = Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_cert_resolver(resolver_for(certified)),
        );
        self.servers
            .lock()
            .expect("server lock")
            .insert(name.to_string(), Arc::clone(&config));
        Ok(config)
    }

    /// `server_context` : the fallback config used when the
    /// ClientHello carries no SNI or an unknown one.
    pub fn fallback_config(&self) -> Result<Arc<ServerConfig>> {
        self.server_config(FALLBACK_NAME)
    }

    /// The config for one SNI, falling back to `gha-local` exactly like the
    /// `on_sni` callback.
    pub fn config_for_sni(&self, sni: Option<&str>) -> Arc<ServerConfig> {
        let name = sni.map(CertService::pick_name).unwrap_or_default();
        let name = if name.is_empty() {
            FALLBACK_NAME.to_string()
        } else {
            name
        };
        match self.server_config(&name) {
            Ok(config) => config,
            Err(_) => self
                .fallback_config()
                .unwrap_or_else(|_| Arc::new(placeholder_config())),
        }
    }

    /// `prewarm` : issue every leaf the fallback covers.
    /// With openssl this needed a 6-thread pool; in-process issuance is
    /// sub-millisecond, so it runs serially and the caller decides whether to
    /// put it on a blocking thread.
    pub fn prewarm(&self) -> Result<()> {
        let mut names: Vec<String> = config::HOSTS_DOMAINS
            .iter()
            .chain(config::WILDCARD_DOMAINS.iter())
            .map(|item| (*item).to_string())
            .collect();
        names.push(FALLBACK_NAME.to_string());
        let mut seen = HashSet::new();
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            // One bad name must not abort the whole warm-up.
            let _ = self.ensure_leaf(&name);
        }
        Ok(())
    }

    /// `client_context` : chain verification against the system
    /// root store, **host name deliberately not checked** — the name policy is
    /// applied per domain in `proxy::verify_peer`, exactly as in
    pub fn client_config(&self) -> Result<Arc<ClientConfig>> {
        self.client_config_with(true)
    }

    /// Same config, with control over whether the SNI extension is sent.
    /// `github.com` and `api.github.com` are configured with `tls_sni = false`
    /// , i.e. passes `server_hostname=None` and the
    /// handshake carries no SNI at all. rustls always sends SNI for a DNS name,
    /// so the only way to keep that behaviour is `enable_sni = false`, which is
    /// a per-config flag — hence the two cached configs.
    pub fn client_config_with(&self, enable_sni: bool) -> Result<Arc<ClientConfig>> {
        if let Some(config) = self.clients.lock().expect("client lock").get(&enable_sni) {
            return Ok(Arc::clone(config));
        }
        let mut roots = RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        for cert in native.certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            return Err(CertError::Generate(
                "系统根证书库为空，无法校验证书".to_string(),
            ));
        }
        let verifier = Arc::new(LenientVerifier::new(
            rustls::client::WebPkiServerVerifier::builder(Arc::new(roots))
                .build()
                .map_err(|error| CertError::Generate(error.to_string()))?,
        ));
        let mut config = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        config.enable_sni = enable_sni;
        // No ALPN on purpose: advertising h2 would make upstream switch
        // protocols and the HTTP/1.1 relay would stop making sense.
        let config = Arc::new(config);
        self.clients
            .lock()
            .expect("client lock")
            .insert(enable_sni, Arc::clone(&config));
        Ok(config)
    }
}

impl Default for CertService {
    fn default() -> Self {
        Self::new()
    }
}

/// Wraps a concrete certified key in a resolver (single-cert configs need one).
fn resolver_for(certified: Arc<CertifiedKey>) -> Arc<dyn rustls::server::ResolvesServerCert> {
    #[derive(Debug)]
    struct Single(Arc<CertifiedKey>);
    impl rustls::server::ResolvesServerCert for Single {
        fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(Arc::clone(&self.0))
        }
    }
    Arc::new(Single(certified))
}

fn placeholder_config() -> ServerConfig {
    ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(NullResolver))
}

#[derive(Debug)]
struct NullResolver;

impl rustls::server::ResolvesServerCert for NullResolver {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        None
    }
}

/// `check_hostname=False, verify_mode=CERT_REQUIRED`, in rustls terms.
/// `WebPkiServerVerifier` reports `NotValidForName` *after* it has built and
/// validated the chain, so swallowing exactly that error gives us "chain must
/// be valid, name may not match" without re-implementing path validation.
#[derive(Debug)]
struct LenientVerifier {
    inner: Arc<rustls::client::WebPkiServerVerifier>,
}

impl LenientVerifier {
    fn new(inner: Arc<rustls::client::WebPkiServerVerifier>) -> Self {
        Self { inner }
    }
}
impl rustls::client::danger::ServerCertVerifier for LenientVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &rustls::pki_types::ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        use rustls::client::danger::ServerCertVerified;
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => Ok(verified),
            // Name mismatch only: the chain itself was accepted.
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName)) => {
                Ok(ServerCertVerified::assertion())
            }
            Err(error) => Err(error),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// `cert_names` — every DNS name and IP in the peer cert.
pub fn cert_names(cert: &CertificateDer<'_>) -> Vec<String> {
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(cert.as_ref()) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    if let Ok(Some(san)) = parsed.subject_alternative_name() {
        for name in &san.value.general_names {
            match name {
                x509_parser::extensions::GeneralName::DNSName(value) => {
                    names.push(value.to_ascii_lowercase())
                }
                x509_parser::extensions::GeneralName::IPAddress(raw) if raw.len() == 4 => {
                    names.push(format!("{}.{}.{}.{}", raw[0], raw[1], raw[2], raw[3]))
                }
                _ => {}
            }
        }
    }
    for attribute in parsed.subject().iter_common_name() {
        if let Ok(value) = attribute.as_str() {
            names.push(value.to_ascii_lowercase());
        }
    }
    names
}

/// `name_matches` : exact, or `*.` with an equal label count.
pub fn name_matches(names: &[String], domain: &str) -> bool {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    for name in names {
        if *name == domain {
            return true;
        }
        if let Some(base) = name.strip_prefix('*') {
            if domain.ends_with(base) && domain.matches('.').count() == name.matches('.').count() {
                return true;
            }
        }
    }
    false
}

/// `_safe_name` .
pub fn safe_name(domain: &str) -> String {
    let name = domain
        .trim_matches('.')
        .to_ascii_lowercase()
        .replace("*.", "wildcard.");
    let filtered: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if filtered.is_empty() {
        FALLBACK_NAME.to_string()
    } else {
        filtered
    }
}

fn load_certified(crt_path: &Path, key_path: &Path) -> Result<CertifiedKey> {
    let cert_pem = std::fs::read_to_string(crt_path)?;
    let key_pem = std::fs::read_to_string(key_path)?;
    let leaf = pem_to_der(&cert_pem).ok_or_else(|| CertError::Generate("叶证书不是 PEM".into()))?;
    // The issued leaf is followed by the CA in the chain we hand to rustls; the
    // file on disk holds only the leaf, so append the root when it is present.
    let mut chain = vec![leaf];
    if let Ok(ca_pem) = std::fs::read_to_string(config::ca_cert_file()) {
        if let Some(ca_der) = pem_to_der(&ca_pem) {
            chain.push(ca_der);
        }
    }
    let signing = load_signing_key(&key_pem)?;
    Ok(CertifiedKey::new(chain, signing))
}

pub fn load_signing_key(pem: &str) -> Result<Arc<dyn rustls::sign::SigningKey>> {
    let key_pair =
        rcgen::KeyPair::from_pem(pem).map_err(|error| CertError::Generate(error.to_string()))?;
    let key_der = PrivatePkcs8KeyDer::from(key_pair.serialize_der());
    rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(key_der))
        .map_err(|error| CertError::Generate(error.to_string()))
}

/// Minimal base64 decoder (standard alphabet, ignores whitespace and padding).
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    // Strip whitespace and padding, then decode in groups of 4.
    let cleaned: Vec<u8> = input
        .as_bytes()
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    let mut out = Vec::with_capacity(cleaned.len() * 3 / 4);
    let mut i = 0;
    while i + 3 < cleaned.len() {
        let a = val(cleaned[i])?;
        let b = val(cleaned[i + 1])?;
        let c = val(cleaned[i + 2])?;
        let d = val(cleaned[i + 3])?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
        i += 4;
    }
    // Handle remaining bytes (from padding).
    let rem = cleaned.len() % 4;
    if rem == 2 {
        let a = val(cleaned[i])?;
        let b = val(cleaned[i + 1])?;
        out.push((a << 2) | (b >> 4));
    } else if rem == 3 {
        let a = val(cleaned[i])?;
        let b = val(cleaned[i + 1])?;
        let c = val(cleaned[i + 2])?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
    }
    Some(out)
}

pub fn pem_to_der(pem: &str) -> Option<CertificateDer<'static>> {
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let start = pem.find(begin)?;
    let after_begin = start + begin.len();
    let end_pos = pem[after_begin..].find(end)? + after_begin;
    let content = &pem[after_begin..end_pos];
    let bytes = base64_decode(content)?;
    Some(CertificateDer::from(bytes))
}

fn window_start() -> time::OffsetDateTime {
    // One hour of back-dating absorbs clock skew between peers.
    time::OffsetDateTime::now_utc() - time::Duration::hours(1)
}

fn window_end(days: i64) -> time::OffsetDateTime {
    window_start() + time::Duration::days(days)
}

/// Leaf and CA keys both land in `.key` files that only this user should read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn write_public(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snis_map_to_the_shortest_covering_certificate() {
        assert_eq!(CertService::pick_name("github.com"), "github.com");
        assert_eq!(CertService::pick_name("API.GitHub.com."), "api.github.com");
        assert_eq!(
            CertService::pick_name("foo.github.com"),
            "*.github.com",
            "one label deep is covered by the wildcard"
        );
        // `a.b.github.com` still maps to `*.github.com`: `pick_name` takes the
        // first wildcard it finds walking right-to-left, exactly like
        // (The cert itself only matches one extra label, so such an SNI is
        // served but rejected by the client's name check — unchanged.)
        assert_eq!(CertService::pick_name("a.b.github.com"), "*.github.com");
        assert_eq!(
            CertService::pick_name("avatars.githubusercontent.com"),
            "avatars.githubusercontent.com"
        );
        assert_eq!(CertService::pick_name(""), FALLBACK_NAME);
    }

    #[test]
    fn safe_names_stay_within_the_filesystem() {
        assert_eq!(safe_name("github.com"), "github.com");
        assert_eq!(safe_name("*.github.com"), "wildcard.github.com");
        assert_eq!(safe_name("bad/../../etc"), "bad_.._.._etc");
        // "/" survives as "_" — `re.sub` does the same, and the
        // fallback name only kicks in when nothing is left at all.
        assert_eq!(safe_name("./"), "_");
        assert_eq!(safe_name("."), FALLBACK_NAME);
    }

    #[test]
    fn name_matching_follows() {
        let names = vec!["github.com".to_string(), "*.github.io".to_string()];
        assert!(name_matches(&names, "github.com"));
        assert!(name_matches(&names, "GITHUB.com."));
        assert!(name_matches(&names, "user.github.io"));
        assert!(!name_matches(&names, "a.user.github.io"));
        assert!(!name_matches(&names, "github.io"));
        assert!(!name_matches(&names, "notgithub.com"));
    }

    #[test]
    fn wildcard_matching_counts_labels() {
        // `*.github.io` has one dot; `user.github.io` has two -> covered.
        assert!(name_matches(&["*.github.io".into()], "user.github.io"));
        // `*.co.uk` has two dots; `a.b.co.uk` has three -> not covered.
        assert!(!name_matches(&["*.co.uk".into()], "a.b.co.uk"));
    }

    // The tests below touch `GHX_HOME`, which is process-wide state, so they
    // take a lock and restore the variable afterwards.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn sandbox(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gha-certs-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|delta| delta.subsec_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("GHX_HOME", &dir);
        dir
    }

    /// A CA written by the build is RSA + openssl. Reusing it is what
    /// keeps an existing install's trusted root valid after the upgrade.
    const RSA_CA_CERT: &str = include_str!("../../tests/fixtures/rsa-ca.crt");
    const RSA_CA_KEY: &str = include_str!("../../tests/fixtures/rsa-ca.key");

    #[test]
    fn ca_is_created_once_then_reused() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _dir = sandbox("gen");
        let service = CertService::new();

        assert!(service.ensure_ca().expect("generate ca"));
        assert!(config::ca_cert_file().is_file());
        assert!(config::ca_key_file().is_file());
        assert!(
            !service.ensure_ca().expect("reuse ca"),
            "second call reuses"
        );
        assert_eq!(service.thumbprint().len(), 40);

        let leaf = service.ensure_leaf("github.com").expect("issue leaf");
        assert_eq!(leaf.cert.len(), 2, "leaf plus root in the chain");
        assert!(config::leaf_dir().join("github.com.crt").is_file());
        let names = cert_names(&leaf.cert[0]);
        assert!(names.contains(&"github.com".to_string()));
        assert!(names.contains(&"localhost".to_string()));

        // A fresh service must read the same files back, not re-issue.
        let reopened = CertService::new();
        assert!(!reopened.ensure_ca().expect("reload ca"));
        let again = reopened.ensure_leaf("github.com").expect("reload leaf");
        assert_eq!(again.cert.len(), 2);
        assert_eq!(again.cert[1], leaf.cert[1], "same root");

        std::env::remove_var("GHX_HOME");
    }

    #[test]
    fn fallback_leaf_covers_every_taken_over_host() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _dir = sandbox("fallback");
        let service = CertService::new();
        service.ensure_ca().expect("ca");
        let leaf = service.ensure_leaf(FALLBACK_NAME).expect("fallback leaf");
        let names = cert_names(&leaf.cert[0]);
        for host in config::HOSTS_DOMAINS {
            assert!(names.contains(&host.to_string()), "missing {host}");
        }
        assert!(names.contains(&"*.githubusercontent.com".to_string()));
        assert!(names.contains(&"127.0.0.1".to_string()));
        std::env::remove_var("GHX_HOME");
    }

    #[test]
    fn existing() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _dir = sandbox("rsa");
        std::fs::create_dir_all(config::ca_dir()).unwrap();
        std::fs::create_dir_all(config::leaf_dir()).unwrap();
        std::fs::write(config::ca_cert_file(), RSA_CA_CERT).unwrap();
        std::fs::write(config::ca_key_file(), RSA_CA_KEY).unwrap();

        let service = CertService::new();
        assert!(
            !service.ensure_ca().expect("reuse existing ca"),
            "an existing root must never be regenerated"
        );
        let leaf = service
            .ensure_leaf("api.github.com")
            .expect("issue from rsa ca");
        assert_eq!(leaf.cert.len(), 2);
        // The chain's second entry is the untouched root.
        let expected = pem_to_der(RSA_CA_CERT).expect("parse fixture");
        assert_eq!(leaf.cert[1].as_ref(), expected.as_ref());
        std::env::remove_var("GHX_HOME");
    }

    #[test]
    fn unusable_ca_is_replaced_instead_of_bricking_startup() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _dir = sandbox("broken");
        std::fs::create_dir_all(config::ca_dir()).unwrap();
        std::fs::write(config::ca_cert_file(), "not a certificate").unwrap();
        std::fs::write(config::ca_key_file(), "not a key").unwrap();

        let service = CertService::new();
        assert!(service.ensure_ca().expect("replace broken ca"));
        assert!(pem_to_der(&std::fs::read_to_string(config::ca_cert_file()).unwrap()).is_some());
        std::env::remove_var("GHX_HOME");
    }
}
