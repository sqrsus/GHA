//! gha — GitHub access accelerator.
//! The interface is a single layered Win32 window painted by [`ui::ball`]; the
//! front end's own state lives in [`ui::session`], which is free of OS calls so it
//! still unit-tests on the Linux host.

pub mod app;
pub mod cert;
pub mod core;
pub mod net;
pub mod system;
pub mod ui;

/// Default log sink: mirrors the original `bus.put(("log", msg))` call,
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
