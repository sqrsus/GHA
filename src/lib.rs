//! gha — GitHub access accelerator (Rust rewrite of the Python original).
//!
//! Module layout mirrors the Python source one-to-one:
//!
//! | Python        | Rust          | Notes                                            |
//! |---------------|---------------|--------------------------------------------------|
//! | `config.py`   | [`config`]    | constants, domain policy, wildcard matching      |
//! | `store.py`    | [`store`]     | `usage.json` / `endpoints.json`                  |
//! | `dnsclient.py`| [`dns`]       | multi-source DoH race + system resolver          |
//! | `resolver.py` | [`resolver`]  | per-host address table, RTT ordering             |
//! | —             | [`http1`]     | hand-rolled HTTP/1.1 head parse for DoH + relay  |
//! | —             | [`net`]       | public-IPv4 / literal-IP predicates              |
//! | `certs.py`    | [`certs`]     | CA + leaf issuance, in-process via rcgen         |
//! | `tlsio.py`    | [`tls`]       | ClientHello/SNI + TLS streams                    |
//! | `server.py`   | [`proxy`]     | listeners and HTTP relay                         |
//! | `syscfg.py`   | [`syscfg`]    | hosts / registry / git takeover                  |
//! | `main.py`     | [`engine`], [`window`] | orchestration and the floating ball    |
//!
//! The interface is a single layered Win32 window painted by [`ball`]; the
//! front end's own state lives in [`session`], which is free of OS calls so it
//! still unit-tests on the Linux host.

/// Software rasteriser for the floating ball. Free of Win32 imports on
/// purpose: the geometry and the lighting model stay unit-testable on the
/// Linux host, like the rest of the core.
pub mod ball;
pub mod certs;
pub mod config;
pub mod dns;
pub mod engine;
pub mod http1;
pub mod net;
pub mod proxy;
pub mod resolver;
/// Front-end state shared by the window and the (platform-free) tests.
pub mod session;
pub mod store;
pub mod syscfg;
pub mod tls;
/// The layered Win32 window and its message loop.
#[cfg(windows)]
pub mod window;

/// Default log sink: mirrors the Python version's `bus.put(("log", msg))`,
/// which the UI renders in its status area.
pub mod logging {
    use std::sync::Arc;

    pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

    /// Logs to stderr with a `gha:` prefix. The GUI replaces this with a
    /// channel-backed sink so messages can be shown in the window.
    pub fn stderr_sink() -> LogFn {
        Arc::new(|message: &str| eprintln!("gha: {message}"))
    }

    pub fn noop_sink() -> LogFn {
        Arc::new(|_message: &str| {})
    }
}
