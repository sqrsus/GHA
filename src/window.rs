//! The floating ball window: a layered Win32 window painted from the buffer
//! [`crate::ball`] rasterises, plus the accelerator it fronts.
//!
//! There is no GUI framework here — a window class, a message loop and
//! `UpdateLayeredWindow`. The pixel buffer carries per-pixel alpha, so the
//! window needs no frame to strip and no region to clip: the transparent parts
//! simply are transparent, and `WM_NCHITTEST` keeps clicks outside the sphere
//! going to whatever is underneath.
//!
//! The whole interface is the ball. A double left click toggles the tunnel, a
//! right click opens the native context menu (一键加速 / 停止加速, 关于, 退出),
//! and dragging it moves it.

use std::ffi::c_void;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, ValidateRect, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, KillTimer, LoadCursorW,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    UpdateLayeredWindow, CS_DBLCLKS, GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
    IDC_ARROW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND,
    MB_TOPMOST, MB_YESNO, MF_SEPARATOR, MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ball::{self, Geometry, Pixel, Renderer, Spin};
use crate::config::DomainSet;
use crate::engine::{self, Engine, Event, RunState, STOP_WATCHDOG};
use crate::session::{self, Phase, RateMeter};
use crate::store::Usage;

const CLASS_NAME: PCWSTR = w!("GhaFloatingBall");
const WINDOW_NAME: PCWSTR = w!("GitHub一键加速");
/// Opened by the context menu's 「关于」 item.
const REPO_URL: &str = "https://github.com/sqrsus/GHA";
/// Timer that advances the spin animation.
const TIMER_SPIN: usize = 1;
/// Timer that drains engine events, samples throughput and checks deadlines.
/// Only armed while there is something to watch, so an idle ball is silent.
const TIMER_POLL: usize = 2;
/// How often the engine is polled. Fast enough that a state change or a burst
/// of traffic reaches the ball without a visible lag, slow enough to be free.
const POLL_MS: u32 = 100;
/// How often usage totals are written to disk.
const USAGE_SAVE_MS: u64 = 1_000;
/// How long the ball waits for the engine to put the system settings back.
const EXIT_GRACE: Duration = Duration::from_secs(4);
/// Preview mode: spin as if a fast line were flowing.
const DEMO_RATE: f32 = 4.0 * 1024.0 * 1024.0;

/// What `main` asks the front end for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Show the running ball spinning without starting the engine.
    pub demo: bool,
    /// Close the window by itself, for the smoke test.
    pub selftest: bool,
}

/// A 32-bit top-down DIB plus the memory DC that selects it. Everything the
/// window ever shows goes through this one bitmap.
struct Surface {
    hdc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut Pixel,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        // SAFETY: a screen DC is always available; every object created below
        // is owned by the returned Surface and released in Drop.
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let hdc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if hdc.is_invalid() {
                return None;
            }

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negative height selects a top-down bitmap, so row 0 is the
                    // top of the window and our buffer is in the obvious order.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let created = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let bitmap = match created {
                Ok(bitmap) => bitmap,
                Err(_) => {
                    let _ = DeleteDC(hdc);
                    return None;
                }
            };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(hdc);
                return None;
            }
            let previous = SelectObject(hdc, bitmap.into());
            Some(Self {
                hdc,
                bitmap,
                previous,
                bits: bits as *mut Pixel,
                width,
                height,
            })
        }
    }

    fn write(&self, pixels: &[Pixel]) {
        let count = (self.width as usize) * (self.height as usize);
        debug_assert_eq!(pixels.len(), count);
        // SAFETY: the DIB owns `count` pixels and `pixels` has exactly that
        // many, so the copy stays inside both buffers.
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, count.min(pixels.len()));
        }
    }

    fn present(&self, window: HWND) {
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: `self.hdc` holds a valid DIB section of exactly `size`, and
        // `window` is a live layered window.
        unsafe {
            let _ = UpdateLayeredWindow(
                window,
                None,
                None,
                Some(&size),
                Some(self.hdc),
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: undoing exactly what `new` did, in reverse order.
        unsafe {
            if !self.previous.is_invalid() {
                SelectObject(self.hdc, self.previous);
            }
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

/// A left-button press in flight: where the cursor was and where the window
/// was, both in screen pixels, so the window follows the pointer exactly.
struct Drag {
    cursor: POINT,
    origin: (i32, i32),
}

impl Drag {
    /// Movement past this many pixels is a drag rather than a click, which is
    /// what keeps a slightly shaky double click from moving the ball.
    const THRESHOLD: i32 = 2;
}

/// Everything the window procedure needs, hung off `GWLP_USERDATA`.
struct BallWindow {
    renderer: Renderer,
    surface: Surface,
    spin: Spin,
    /// When the last animation frame was produced.
    last_frame: Instant,
    /// Frame interval currently armed, 0 when no timer is running.
    spin_interval: u32,
    /// Poll interval currently armed, 0 when no timer is running.
    poll_interval: u32,
    demo: bool,

    runtime: Option<tokio::runtime::Handle>,
    events_tx: UnboundedSender<Event>,
    events_rx: UnboundedReceiver<Event>,
    engine: Option<Arc<Engine>>,
    phase: Phase,
    /// Notices are queued here by the event handler and by start-up checks so
    /// that nothing blocks on a modal dialog inside the message path.
    notice: Option<String>,
    /// Set while a message box owns the thread, so the timer cannot re-enter
    /// the poll and stack another dialog on top of it.
    dialog: bool,

    usage: Usage,
    usage_mark: (u64, u64, u64),
    usage_server: Option<usize>,
    usage_at: Instant,
    stop_deadline: Option<Instant>,

    rate: RateMeter,
    stale_checked: bool,
    selftest_deadline: Option<Instant>,
    drag: Option<Drag>,
}

impl BallWindow {
    fn new(
        window: HWND,
        scale: f32,
        options: Options,
        runtime: Option<tokio::runtime::Handle>,
        events_tx: UnboundedSender<Event>,
        events_rx: UnboundedReceiver<Event>,
    ) -> Option<Self> {
        let geometry = Geometry::for_scale(scale);
        let surface = Surface::new(geometry.size as i32, geometry.size as i32)?;
        let color = if options.demo {
            ball::ACTIVE_COLOR
        } else {
            ball::IDLE_COLOR
        };
        let mut this = Self {
            renderer: Renderer::new(geometry, color),
            surface,
            spin: Spin::default(),
            last_frame: Instant::now(),
            spin_interval: 0,
            poll_interval: 0,
            demo: options.demo,
            runtime,
            events_tx,
            events_rx,
            engine: None,
            phase: Phase::Idle,
            notice: None,
            dialog: false,
            usage: Usage::fresh(),
            usage_mark: (0, 0, 0),
            usage_server: None,
            usage_at: Instant::now(),
            stop_deadline: None,
            rate: RateMeter::new(),
            stale_checked: false,
            selftest_deadline: options
                .selftest
                .then(|| Instant::now() + Duration::from_millis(1_800)),
            drag: None,
        };
        this.repaint(window);
        Some(this)
    }

    /// First paint is already done; this arms the timers and undoes whatever a
    /// killed instance left behind.
    fn start(&mut self, window: HWND) {
        if !self.stale_checked {
            self.check_stale();
        }
        self.sync_timers(window);
    }

    /// The colour the ball should be wearing right now.
    fn paint_color(&self) -> [u8; 3] {
        if self.demo || self.phase.is_active() {
            ball::ACTIVE_COLOR
        } else {
            ball::IDLE_COLOR
        }
    }

    /// Angular speed the ball should be heading for right now.
    fn target(&self) -> f32 {
        if self.demo {
            ball::spin_target_for(DEMO_RATE)
        } else if self.phase.is_active() {
            ball::spin_target_for(self.rate.rate())
        } else {
            0.0
        }
    }

    fn repaint(&mut self, window: HWND) {
        let pixels = self.renderer.frame(Some(&self.spin));
        self.surface.write(pixels);
        self.surface.present(window);
    }

    /// Repaint only when the ball's colour actually changed.
    fn set_phase(&mut self, window: HWND, phase: Phase) {
        if self.phase == phase {
            return;
        }
        let before = self.paint_color();
        self.phase = phase;
        if self.paint_color() != before {
            self.renderer = Renderer::new(self.renderer.geometry(), self.paint_color());
            self.repaint(window);
        }
        self.sync_timers(window);
    }

    fn start_boost(&mut self, window: HWND) {
        if !crate::syscfg::supported() {
            self.notice = Some("自动接管系统设置目前只支持 Windows。".to_string());
            return;
        }
        if self.engine.is_some() {
            return;
        }
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        self.set_phase(window, Phase::Starting);
        self.usage_mark = (0, 0, 0);
        self.usage_server = None;
        // Fresh counters: do not let the previous session's total spike the
        // spin meter on the first frame.
        self.rate.reset();

        let engine = Engine::new(
            self.events_tx.clone(),
            Arc::new(DomainSet::new()),
            Arc::new(|message: &str| eprintln!("gha: {message}")),
        );
        self.engine = Some(Arc::clone(&engine));
        runtime.spawn(async move { engine.run().await });
    }

    fn stop_boost(&mut self, window: HWND) {
        self.set_phase(window, Phase::Stopping);
        match self.engine.as_ref() {
            Some(engine) => {
                engine.stop();
                self.stop_deadline = Some(Instant::now() + STOP_WATCHDOG);
            }
            None => {
                self.stop_deadline = None;
                self.set_phase(window, Phase::Idle);
            }
        }
    }

    /// Double click and the menu's first item do the same thing.
    fn toggle_boost(&mut self, window: HWND) {
        if !self.phase.is_settled() {
            return;
        }
        if self.phase.is_active() {
            self.stop_boost(window);
        } else {
            self.start_boost(window);
        }
    }

    fn stop_watchdog(&mut self, window: HWND) {
        if self.phase != Phase::Stopping {
            return;
        }
        self.settle_usage();
        self.engine = None;
        self.stop_deadline = None;
        self.set_phase(window, Phase::Idle);
        self.notice = Some(
            "后台线程没有在预期时间内退出，已复位。\n如果仍然无法上网，请重新双击悬浮球加速再停止。"
                .to_string(),
        );
    }

    fn on_event(&mut self, window: HWND, event: Event) {
        // Events from an earlier run must not touch the current one: the uid
        // filter drops everything that outlived its engine.
        let Some(current) = self.engine.as_ref().map(|engine| engine.uid) else {
            return;
        };
        if event.uid() != current {
            return;
        }
        match event {
            Event::State { state, .. } => match state {
                RunState::Listening => {}
                RunState::Running => {
                    if self.phase == Phase::Starting {
                        self.set_phase(window, Phase::Running);
                    }
                }
                RunState::Error(message) => {
                    self.set_phase(window, Phase::Error);
                    self.notice = Some(format!("启动失败：{message}"));
                }
                RunState::Stopped => {
                    self.settle_usage();
                    self.engine = None;
                    self.stop_deadline = None;
                    self.set_phase(window, Phase::Idle);
                }
            },
            // Warm-up counters, the takeover summary and log lines had a home
            // in the removed window; the ball has nowhere to put them.
            Event::Warmup { .. } | Event::Takeover { .. } | Event::Log { .. } => {}
            Event::Resolved { .. } => {}
        }
    }

    fn drain_events(&mut self, window: HWND) {
        for _ in 0..200 {
            match self.events_rx.try_recv() {
                Ok(event) => self.on_event(window, event),
                Err(_) => break,
            }
        }
    }

    /// Accumulate the delta since the previous sample, tolerating a counter
    /// reset when the server instance changes.
    fn track_usage(&mut self, server: &Arc<crate::proxy::GhxServer>) {
        let pointer = Arc::as_ptr(server) as usize;
        if self.usage_server != Some(pointer) {
            self.usage_server = Some(pointer);
            self.usage_mark = (0, 0, 0);
        }
        let current = server.stats().snapshot();
        let mark = self.usage_mark;
        if current.0 < mark.0 || current.1 < mark.1 || current.2 < mark.2 {
            self.usage_mark = current;
            return;
        }
        let delta = (current.0 - mark.0, current.1 - mark.1, current.2 - mark.2);
        if delta == (0, 0, 0) {
            return;
        }
        self.usage_mark = current;
        self.usage.add(delta.0, delta.1, delta.2);
    }

    fn settle_usage(&mut self) {
        if let Some(engine) = self.engine.as_ref() {
            if let Some(server) = engine.server() {
                self.track_usage(&server);
            }
        }
        self.usage.save(true);
    }

    /// Feed the meter the proxy's cumulative byte counters.
    fn sample_rate(&mut self, now: Instant) {
        let total = self
            .engine
            .as_ref()
            .and_then(|engine| engine.server())
            .map(|server| {
                let snapshot = server.stats().snapshot();
                snapshot.1.saturating_add(snapshot.2)
            })
            .unwrap_or(0);
        self.rate.sample(total, now);
    }

    /// `_check_stale` (`main.py:375`): undo what a killed instance left behind.
    fn check_stale(&mut self) {
        self.stale_checked = true;
        if !crate::syscfg::supported() {
            return;
        }
        if engine::recover_from_state() {
            self.notice = Some(
                "上次程序异常退出，系统设置还停在加速状态。\n这会让浏览器无法正常访问，已为你还原。"
                    .to_string(),
            );
        }
    }

    /// One animation step: ease the speed towards the target, redraw, and keep
    /// the timer alive only while something is actually moving.
    fn step_spin(&mut self, window: HWND) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        let was_visible = self.spin.visible();
        self.spin.advance(dt, self.target());
        if self.spin.visible() || was_visible {
            // The final still frame goes out too, so the seams are erased.
            self.repaint(window);
        }
        self.sync_timers(window);
    }

    /// One poll of everything the ball does not get told about: engine events,
    /// usage totals, throughput, the stop watchdog and the smoke test.
    ///
    /// It deliberately does *not* advance or draw the animation. The spin timer
    /// owns every frame; stepping here as well used to redraw the seams at the
    /// poll rate on top of the animation timer, so a spinning ball rendered
    /// about 72 frames a second instead of 62 for no visible gain.
    fn poll(&mut self, window: HWND) {
        if self.dialog {
            return;
        }
        self.drain_events(window);

        if self.phase == Phase::Stopping
            && self
                .stop_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.stop_watchdog(window);
        }
        self.sample_rate(Instant::now());
        if self.usage_at.elapsed() >= Duration::from_millis(USAGE_SAVE_MS) {
            self.usage_at = Instant::now();
            if let Some(engine) = self.engine.as_ref() {
                if let Some(server) = engine.server() {
                    self.track_usage(&server);
                }
            }
        }

        if let Some(deadline) = self.selftest_deadline {
            if Instant::now() >= deadline {
                self.exit_now(window);
                return;
            }
        }
        if let Some(message) = self.notice.take() {
            self.notify(window, &message);
        }
        self.sync_timers(window);
    }

    /// Something worth watching: the engine, a transition in flight, or the
    /// self-test's deadline. A settled idle ball passes nothing and keeps no
    /// timer, which is why it measures as zero CPU.
    fn needs_poll(&self) -> bool {
        self.engine.is_some() || self.selftest_deadline.is_some() || !self.phase.is_settled()
    }

    fn sync_timers(&mut self, window: HWND) {
        if self.needs_poll() {
            self.arm_poll(window, POLL_MS);
        } else {
            self.disarm_poll(window);
        }
        // The spin timer is now the only thing that advances the animation, so
        // it has to be armed by the *target* as well as by the current speed:
        // a ball stopped at zero that is asked to turn would otherwise wait for
        // a frame that never comes. (The poll used to supply that first step.)
        match ball::frame_interval_ms(self.spin.speed, self.target()) {
            Some(interval) => self.arm_spin(window, interval),
            None => self.disarm_spin(window),
        }
    }

    fn arm_spin(&mut self, window: HWND, interval: u32) {
        if self.spin_interval == interval {
            return;
        }
        // SAFETY: `window` is a live window owned by this process.
        if unsafe { SetTimer(Some(window), TIMER_SPIN, interval, None) } != 0 {
            self.spin_interval = interval;
        }
    }

    fn disarm_spin(&mut self, window: HWND) {
        if self.spin_interval == 0 {
            return;
        }
        // SAFETY: killing the timer this window owns.
        unsafe {
            let _ = KillTimer(Some(window), TIMER_SPIN);
        }
        self.spin_interval = 0;
    }

    fn arm_poll(&mut self, window: HWND, interval: u32) {
        if self.poll_interval == interval {
            return;
        }
        // SAFETY: same as `arm_spin`.
        if unsafe { SetTimer(Some(window), TIMER_POLL, interval, None) } != 0 {
            self.poll_interval = interval;
        }
    }

    fn disarm_poll(&mut self, window: HWND) {
        if self.poll_interval == 0 {
            return;
        }
        // SAFETY: same as `disarm_spin`.
        unsafe {
            let _ = KillTimer(Some(window), TIMER_POLL);
        }
        self.poll_interval = 0;
    }

    /// Rebuild for a new DPI. Returns the new window edge in physical pixels.
    fn retune(&mut self, window: HWND, scale: f32) -> i32 {
        let geometry = Geometry::for_scale(scale);
        let edge = geometry.size as i32;
        if edge == self.surface.width {
            return edge;
        }
        if let Some(surface) = Surface::new(edge, edge) {
            self.renderer = Renderer::new(geometry, self.paint_color());
            self.surface = surface;
            self.repaint(window);
        } else {
            return self.surface.width;
        }
        edge
    }

    fn begin_drag(&mut self, window: HWND) {
        let mut cursor = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: both calls only read state and take valid out-pointers.
        let ready = unsafe {
            GetCursorPos(&mut cursor).is_ok() && GetWindowRect(window, &mut rect).is_ok()
        };
        if !ready {
            return;
        }
        self.drag = Some(Drag {
            cursor,
            origin: (rect.left, rect.top),
        });
        // SAFETY: capture is released in `end_drag`, which every button path
        // reaches.
        unsafe {
            SetCapture(window);
        }
    }

    /// Move the window with the pointer. Deliberately not
    /// `WM_NCLBUTTONDOWN`/`HTCAPTION`: handing the drag to the window manager
    /// runs its own modal loop, which swallows the `WM_LBUTTONDBLCLK` the
    /// ball's toggle depends on.
    fn drag_to(&mut self, window: HWND) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        let mut cursor = POINT::default();
        // SAFETY: reading the pointer position.
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            return;
        }
        let dx = cursor.x - drag.cursor.x;
        let dy = cursor.y - drag.cursor.y;
        if dx.abs() < Drag::THRESHOLD && dy.abs() < Drag::THRESHOLD {
            return;
        }
        let (x, y) = (drag.origin.0 + dx, drag.origin.1 + dy);
        // SAFETY: repositioning our own window; the size and the Z-order stay
        // as they are, so the ball remains always-on-top.
        unsafe {
            let _ = SetWindowPos(
                window,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Ends a left-button press. The spot the ball was dropped at is not
    /// recorded: the next start puts it back in the corner of the work area, so
    /// the ball cannot be lost on a monitor that has since been unplugged.
    fn end_drag(&mut self) {
        if self.drag.take().is_none() {
            return;
        }
        // SAFETY: paired with the SetCapture in `begin_drag`.
        unsafe {
            let _ = ReleaseCapture();
        }
    }

    /// Right click: a native popup menu, so it can extend past the 56 px window
    /// instead of being clipped by it.
    fn open_menu(&mut self, window: HWND) {
        self.end_drag();
        let action = popup_menu(window, session::toggle_label(self.phase));
        match action {
            Some(MenuAction::Toggle) => self.toggle_boost(window),
            Some(MenuAction::About) => open_url(REPO_URL),
            Some(MenuAction::Quit) => self.request_exit(window),
            None => {}
        }
    }

    /// Exit from the menu. Stopping the accelerator is the part that needs a
    /// confirmation, because it silently changes the system proxy settings.
    fn request_exit(&mut self, window: HWND) {
        if self.engine.is_some() && !self.confirm(window, "加速仍在运行，退出会停止加速。继续？")
        {
            return;
        }
        self.exit_now(window);
    }

    fn exit_now(&mut self, window: HWND) {
        self.selftest_deadline = None;
        self.notice = None;
        if let Some(engine) = self.engine.as_ref() {
            engine.stop();
            // Give the engine a moment to put the system settings back before
            // the process goes away. Pumping the queue here keeps the ball
            // painted and lets the engine's events land.
            let deadline = Instant::now() + EXIT_GRACE;
            while Instant::now() < deadline {
                self.drain_events(window);
                if self.engine.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.settle_usage();
        // SAFETY: tearing down our own window ends the message loop through
        // the WM_DESTROY path.
        unsafe {
            let _ = DestroyWindow(window);
        }
    }

    /// The ball has no window to show errors in, so notices are message boxes
    /// owned by it, which keeps them above an always-on-top ball.
    fn notify(&mut self, window: HWND, text: &str) {
        let body = HSTRING::from(text);
        let caption = HSTRING::from("GitHub一键加速");
        self.dialog = true;
        // SAFETY: a message box owned by our window, dismissed by the user.
        unsafe {
            MessageBoxW(
                Some(window),
                PCWSTR(body.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
            );
        }
        self.dialog = false;
    }

    /// Yes/no prompt. The default button is 「否」 so an accidental Enter keeps
    /// the app alive.
    fn confirm(&mut self, window: HWND, text: &str) -> bool {
        let body = HSTRING::from(text);
        let caption = HSTRING::from("GitHub一键加速");
        self.dialog = true;
        // SAFETY: as above; the answer drives a plain boolean.
        let answer = unsafe {
            MessageBoxW(
                Some(window),
                PCWSTR(body.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST,
            ) == IDYES
        };
        self.dialog = false;
        answer
    }
}

impl Drop for BallWindow {
    fn drop(&mut self) {
        // A window destroyed by the system (log-off, session end) never went
        // through `exit_now`; make sure the system settings and the usage file
        // do not keep the state of a run that is gone.
        if let Some(engine) = self.engine.as_ref() {
            engine.stop();
        }
        if let Some(engine) = self.engine.as_ref() {
            if let Some(server) = engine.server() {
                self.track_usage(&server);
            }
        }
        self.usage.save(true);
    }
}

/// What the context menu came back with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MenuAction {
    Toggle,
    About,
    Quit,
}

const CMD_TOGGLE: usize = 1;
const CMD_ABOUT: usize = 2;
const CMD_QUIT: usize = 3;

/// Make the ball the foreground window. Windows only lets the foreground
/// process raise its own windows, and an always-on-top ball does not stay
/// foreground once the user works elsewhere. Without this the popup menu is
/// created but never painted nor dismissible.
fn force_foreground(window: HWND) {
    // SAFETY: attaching to the foreground thread's input queue is the
    // documented way around that restriction, and it is detached again before
    // returning.
    unsafe {
        if GetForegroundWindow() == window {
            return;
        }
        let foreground = GetForegroundWindow();
        if foreground.is_invalid() {
            return;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let this_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0
            && foreground_thread != this_thread
            && AttachThreadInput(this_thread, foreground_thread, true).as_bool();
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        if attached {
            let _ = AttachThreadInput(this_thread, foreground_thread, false);
        }
    }
}

/// Show the context menu at the cursor and wait for a choice.
/// `TrackPopupMenu` runs its own modal loop, so this blocks until the menu
/// closes — which is exactly what the message handler wants.
fn popup_menu(window: HWND, toggle_label: &str) -> Option<MenuAction> {
    // SAFETY: the menu is created and destroyed here; `TrackPopupMenu` is a
    // documented modal call and touches only our window.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        // The label must outlive the `AppendMenuW` call that copies it.
        let toggle: HSTRING = HSTRING::from(toggle_label);
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE, PCWSTR(toggle.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_ABOUT, w!("关于"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("退出"));

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        // The menu is its own top-level window: with the ball as foreground
        // window it closes when the user clicks elsewhere, which otherwise
        // silently fails for a never-activated popup.
        force_foreground(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        // Documented fix for the menu refusing to close on an outside click.
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        match chosen.0 as usize {
            CMD_TOGGLE => Some(MenuAction::Toggle),
            CMD_ABOUT => Some(MenuAction::About),
            CMD_QUIT => Some(MenuAction::Quit),
            _ => None,
        }
    }
}

/// Open a URL in the user's default browser.
fn open_url(url: &str) {
    let verb = HSTRING::from("open");
    let file = HSTRING::from(url);
    // SAFETY: `ShellExecuteW` takes owned strings and returns a shell handle
    // that is not used here.
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Work area of the primary monitor, as (left, top, right, bottom) in physical
/// pixels.
///
/// `rcWork` is the monitor rectangle minus the taskbar, any docked app bar and
/// the window manager's own margins, so the ball can never be placed under the
/// taskbar no matter which edge it is docked to. Asking the monitor — rather
/// than `SPI_GETWORKAREA` — is also what makes this correct on a multi-monitor
/// desktop, where the primary monitor's origin need not be (0, 0).
fn work_area() -> (i32, i32, i32, i32) {
    // SAFETY: `MonitorFromPoint` only reads its argument and the returned
    // handle; `GetMonitorInfoW` fills a live, correctly sized MONITORINFO.
    // MONITOR_DEFAULTTOPRIMARY always yields a handle, even on a session with
    // no display attached.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return (0, 0, 1280, 720);
        }
        let work = info.rcWork;
        (work.left, work.top, work.right, work.bottom)
    }
}

/// Clicks outside the sphere belong to whatever is underneath. A layered
/// window already passes clicks through fully transparent pixels, but the
/// halo is faintly opaque, so the silhouette is tested explicitly.
///
/// SAFETY: `lparam` carries the screen coordinates Windows sent with
/// `WM_NCHITTEST`; the rect is filled from our own window.
unsafe fn hit_test(window: HWND, lparam: LPARAM) -> LRESULT {
    let packed = lparam.0 as u32;
    let x = (packed & 0xffff) as u16 as i16 as i32;
    let y = ((packed >> 16) & 0xffff) as u16 as i16 as i32;

    let mut rect = RECT::default();
    if GetWindowRect(window, &mut rect).is_err() {
        return LRESULT(HTCLIENT as isize);
    }
    let center_x = (rect.left + rect.right) as f32 * 0.5;
    let center_y = (rect.top + rect.bottom) as f32 * 0.5;
    // One pixel of slack so the very edge of the sphere stays clickable.
    let radius = (rect.right - rect.left) as f32 * 0.5 - 0.5;
    let dx = x as f32 - center_x;
    let dy = y as f32 - center_y;
    if dx * dx + dy * dy <= radius * radius {
        LRESULT(HTCLIENT as isize)
    } else {
        // Let the message fall through to the window below the ball.
        LRESULT(HTTRANSPARENT as isize)
    }
}

fn build_runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .ok()
}

/// Show the ball and pump messages until the window closes.
pub fn run(options: Options) -> ExitCode {
    // Preview mode spins a hard-coded rate and never starts the engine, so it
    // does not need a runtime at all.
    let runtime = if options.demo {
        None
    } else {
        match build_runtime() {
            Some(runtime) => Some(runtime),
            None => return ExitCode::FAILURE,
        }
    };
    let handle = runtime.as_ref().map(|runtime| runtime.handle().clone());
    let (events_tx, events_rx) = mpsc::unbounded_channel();

    // SAFETY: this is the GUI thread; the instance handle and the class are
    // process-wide and stay alive for the whole message loop.
    unsafe {
        let instance = match GetModuleHandleW(None) {
            Ok(module) => module,
            Err(_) => return ExitCode::FAILURE,
        };
        let class = WNDCLASSW {
            // CS_DBLCLKS makes the system send WM_LBUTTONDBLCLK using the
            // user's own double-click interval, instead of us guessing 400 ms.
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE::from(instance),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return ExitCode::FAILURE;
        }

        let scale = GetDpiForSystem() as f32 / 96.0;
        let geometry = Geometry::for_scale(scale);
        let edge = geometry.size as i32;
        // Always the bottom-right corner of the primary monitor's work area.
        // Nothing is remembered, so a monitor that was unplugged, rearranged or
        // rescaled since the last run cannot leave the ball off-screen; asking
        // the monitor for `rcWork` (rather than SPI_GETWORKAREA) also keeps it
        // above the taskbar wherever the taskbar happens to be docked.
        let (x, y) = geometry.default_origin(work_area(), ball::edge_margin(scale));

        let created = CreateWindowExW(
            // LAYERED gives per-pixel alpha, TOOLWINDOW keeps it off the
            // taskbar and out of Alt+Tab, NOACTIVATE stops it stealing focus
            // from whatever the user is doing.
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS_NAME,
            WINDOW_NAME,
            WS_POPUP,
            x,
            y,
            edge,
            edge,
            None,
            None,
            Some(HINSTANCE::from(instance)),
            None,
        );
        let window = match created {
            Ok(window) if !window.is_invalid() => window,
            _ => return ExitCode::FAILURE,
        };

        let ball = match BallWindow::new(window, scale, options, handle, events_tx, events_rx) {
            Some(ball) => ball,
            None => {
                let _ = DestroyWindow(window);
                return ExitCode::FAILURE;
            }
        };
        SetWindowLongPtrW(
            window,
            GWLP_USERDATA,
            Box::into_raw(Box::new(ball)) as isize,
        );
        // Timers may only be armed once GWLP_USERDATA holds the state.
        if let Some(ball) = ball_at(window) {
            (*ball).start(window);
        }

        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        let mut message = MSG::default();
        loop {
            let received = GetMessageW(&mut message, None, 0, 0);
            if received.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    // Give the engine a moment to finish restoring the system settings.
    if let Some(runtime) = runtime {
        runtime.shutdown_timeout(Duration::from_secs(3));
    }
    ExitCode::SUCCESS
}

/// The live state hung off the window, or null before it is set.
///
/// SAFETY: only valid on the GUI thread, and only after the pointer in
/// `GWLP_USERDATA` was installed.
fn ball_at(window: HWND) -> Option<*mut BallWindow> {
    let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut BallWindow;
    (!pointer.is_null()).then_some(pointer)
}

/// SAFETY: called by Windows on the GUI thread with a handle this module
/// created; `GWLP_USERDATA` holds either null or a live `BallWindow`.
unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = ball_at(window);
    match message {
        // A layered window never paints through WM_PAINT: the compositor
        // already has the pixels we pushed. Claim the message to stop the
        // system from generating a repaint storm.
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(window), None);
            LRESULT(0)
        }
        // Clicks outside the sphere belong to the window underneath.
        WM_NCHITTEST => hit_test(window, lparam),
        WM_TIMER => {
            if let Some(ball) = state {
                let this = &mut *ball;
                match wparam.0 {
                    TIMER_SPIN => this.step_spin(window),
                    TIMER_POLL => this.poll(window),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(ball) = state {
                (*ball).begin_drag(window);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(ball) = state {
                (*ball).drag_to(window);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(ball) = state {
                (*ball).end_drag();
            }
            LRESULT(0)
        }
        // The second press of a double click arrives as this message, not as
        // another WM_LBUTTONDOWN, so it is the toggle's trigger.
        WM_LBUTTONDBLCLK => {
            if let Some(ball) = state {
                (*ball).end_drag();
                (*ball).toggle_boost(window);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(ball) = state {
                (*ball).open_menu(window);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if let Some(ball) = state {
                let dpi = (wparam.0 & 0xffff) as u32;
                let this = &mut *ball;
                let edge = this.retune(window, dpi as f32 / 96.0);
                let suggested = lparam.0 as *const RECT;
                if !suggested.is_null() {
                    let rect = *suggested;
                    let _ = SetWindowPos(
                        window,
                        None,
                        rect.left,
                        rect.top,
                        edge,
                        edge,
                        SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(ball) = state {
                drop(Box::from_raw(ball));
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}
