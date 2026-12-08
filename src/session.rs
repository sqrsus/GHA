//! Front-end state that is not tied to any OS call.
//!
//! The window module owns the engine handle and the message loop; everything
//! here is plain data, which keeps the interesting decisions (when the ball
//! counts as running, what the menu item says, how a burst of traffic is
//! smoothed into a spin speed) unit-testable on the Linux host.

use std::time::Instant;

/// Smoothing time constant of the throughput meter, in seconds.
const RATE_SMOOTH_SECS: f32 = 0.35;
/// The meter ignores samples closer together than this, in seconds.
const MIN_SAMPLE_SECS: f32 = 0.04;

/// Whether the accelerator is on. Mirrors the engine's own lifecycle, but from
/// the front end's point of view: there is no separate "warm-up" phase here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Starting,
    Running,
    Stopping,
    Error,
}

impl Phase {
    /// Green while the tunnel is up; gold for every other phase.
    pub fn is_active(self) -> bool {
        matches!(self, Phase::Running)
    }

    /// A click on the ball is ignored while a transition is in flight, so a
    /// double click cannot queue a start behind a stop.
    pub fn is_settled(self) -> bool {
        !matches!(self, Phase::Starting | Phase::Stopping)
    }
}

/// Context-menu label for the toggle item. It has to read as the action the
/// click performs, so it flips once acceleration is live.
pub fn toggle_label(phase: Phase) -> &'static str {
    if matches!(phase, Phase::Running | Phase::Stopping) {
        "停止加速"
    } else {
        "一键加速"
    }
}

/// Turns the proxy's monotonic byte counters into a smoothed throughput in
/// bytes/s. Sampling is cheap enough to run on every animation frame, so a
/// burst reaches the spin speed almost immediately; the exponential average
/// keeps a single frame from spiking it.
#[derive(Debug, Default)]
pub struct RateMeter {
    total: u64,
    at: Option<Instant>,
    rate: f32,
}

impl RateMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes/s currently measured. Zero means "no traffic".
    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// Forget the previous counter, for a fresh engine instance.
    pub fn reset(&mut self) {
        self.total = 0;
        self.at = None;
        self.rate = 0.0;
    }

    /// Feed one reading of the cumulative byte counter.
    pub fn sample(&mut self, total: u64, now: Instant) {
        let Some(at) = self.at else {
            // The first reading only establishes a baseline: there is no
            // interval to divide by yet.
            self.at = Some(now);
            self.total = total;
            return;
        };
        let dt = (now - at).as_secs_f32();
        if !dt.is_finite() || dt < MIN_SAMPLE_SECS {
            return;
        }
        self.at = Some(now);
        let bytes = total.saturating_sub(self.total);
        self.total = total;
        self.blend(bytes as f32 / dt, dt);
    }

    fn blend(&mut self, instant: f32, dt: f32) {
        let weight = 1.0 - (-dt / RATE_SMOOTH_SECS).exp();
        self.rate += (instant - self.rate) * weight;
        if self.rate < 0.5 {
            self.rate = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_menu_label_names_the_action() {
        assert_eq!(toggle_label(Phase::Idle), "一键加速");
        assert_eq!(toggle_label(Phase::Error), "一键加速");
        assert_eq!(toggle_label(Phase::Running), "停止加速");
        assert_eq!(toggle_label(Phase::Stopping), "停止加速");
    }

    #[test]
    fn the_ball_turns_green_only_once_the_tunnel_is_up() {
        assert!(Phase::Running.is_active());
        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping, Phase::Error] {
            assert!(!phase.is_active(), "{phase:?} must not look active");
        }
    }

    #[test]
    fn a_transition_in_flight_ignores_clicks() {
        assert!(!Phase::Starting.is_settled());
        assert!(!Phase::Stopping.is_settled());
        assert!(Phase::Idle.is_settled());
        assert!(Phase::Running.is_settled());
        assert!(Phase::Error.is_settled());
    }

    #[test]
    fn a_still_line_measures_zero() {
        let mut meter = RateMeter::new();
        let start = Instant::now();
        meter.sample(1_000, start);
        meter.sample(1_000, start + Duration::from_millis(100));
        assert_eq!(meter.rate(), 0.0);
    }

    #[test]
    fn a_steady_line_converges_on_its_throughput() {
        let mut meter = RateMeter::new();
        let start = Instant::now();
        let per_tick = 1_048_576u64 / 10; // ~1 MiB/s in 100 ms steps
        meter.sample(0, start);
        for step in 1..=20u64 {
            meter.sample(per_tick * step, start + Duration::from_millis(100 * step));
        }
        // 1 MiB/s within 10%: the smoothing has settled by then.
        assert!(
            (meter.rate() - 1_048_576.0).abs() < 104_857.0,
            "measured {}",
            meter.rate()
        );
    }

    #[test]
    fn a_reset_counter_does_not_send_the_meter_negative() {
        let mut meter = RateMeter::new();
        let start = Instant::now();
        meter.sample(0, start);
        meter.sample(9_000_000, start + Duration::from_millis(100));
        let before = meter.rate();
        // A new server instance starts its counters at zero again.
        meter.sample(0, start + Duration::from_millis(200));
        assert!(meter.rate() >= 0.0);
        assert!(meter.rate() < before, "the meter must fall, not spike");
    }

    #[test]
    fn a_new_baseline_skips_the_first_interval() {
        let mut meter = RateMeter::new();
        let start = Instant::now();
        meter.sample(5_000_000, start);
        meter.sample(5_000_000, start + Duration::from_millis(100));
        // The jump from zero to five megabytes happened before the baseline,
        // so it must not be reported as a burst.
        assert_eq!(meter.rate(), 0.0);
    }
}
