//! Floating ball rendering, Win32 window and front-end state.

/// Software rasteriser for the floating ball. Free of Win32 imports on
/// purpose: the geometry and the lighting model stay unit-testable on the
/// Linux host, like the rest of the core.
pub mod ball;

/// Front-end state shared by the window and the (platform-free) tests.
pub mod session;

/// The layered Win32 window and its message loop.
#[cfg(windows)]
pub mod window;
