//! Software rasteriser for the floating ball.
//!
//! The interface is a single layered Win32 window painted from a 32-bit pixel
//! buffer, so nothing in the GUI needs a graphics stack. At roughly 37 logical
//! pixels across the sphere is cheap enough to shade on the CPU: the static part
//! (halo, matte body, lit rim) is rasterised once into a cache, and an
//! animation frame is that cache plus the rotating seams.
//!
//! Keeping this module free of `windows` imports is deliberate — the geometry
//! and the lighting model are then unit-testable on the Linux host, which is
//! how the rest of the crate is verified.

/// One premultiplied pixel in the layout `UpdateLayeredWindow` expects:
/// `0xAARRGGBB`, which lands in memory as B, G, R, A on little-endian.
pub type Pixel = u32;

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Logical edge the artwork below was drawn against. Proportions in this module
/// are expressed relative to it, so the ball can be resized without redrawing
/// anything: the inset, the rim arc and the seam widths all follow the window.
const BALL_DESIGN_SIZE_LOGICAL: f32 = 56.0;
/// How much of that design size is actually used on screen. Two thirds keeps
/// the ball a presence at the screen edge rather than a thing to look at.
const BALL_DISPLAY_FRACTION: f32 = 2.0 / 3.0;

/// Window edge in logical pixels, and the inset that leaves room for the halo.
pub const BALL_SIZE_LOGICAL: f32 = BALL_DESIGN_SIZE_LOGICAL * BALL_DISPLAY_FRACTION;
pub const BALL_INSET_LOGICAL: f32 = 4.0 * BALL_DISPLAY_FRACTION;

/// Gap the ball keeps from the corner of its work area, in logical pixels.
pub const EDGE_MARGIN_LOGICAL: f32 = 20.0;

/// That gap in physical pixels. Kept next to the geometry it belongs to, so a
/// 200 % desktop moves the ball twice as far from the corner as a 100 % one
/// instead of gluing it to the edge.
pub fn edge_margin(scale: f32) -> i32 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (EDGE_MARGIN_LOGICAL * scale).round() as i32
}

/// Matte gold while idle, green while the tunnel is up.
pub const IDLE_COLOR: [u8; 3] = [0xf2, 0xc4, 0x3a];
pub const ACTIVE_COLOR: [u8; 3] = [0x2e, 0xa0, 0x43];

/// Over-sample grid per axis. 4x4 is enough to give the silhouette a smooth
/// edge without a separate coverage pass.
const SUPERSAMPLE: u32 = 4;

/// How far the halo reaches past the sphere, as a multiple of the radius.
const HALO_SCALE: f32 = 1.14;
/// Peak alpha of that halo, at the sphere's rim.
const HALO_ALPHA: f32 = 34.0;
/// Alpha of the thin lit arc along the upper edge.
const RIM_ARC_ALPHA: f32 = 110.0;

/// Spin dynamics of the active ball. Its surface seams turn while traffic is
/// flowing, and the angular speed follows the live throughput so a busy line
/// visibly whips the ball around while an idle one lets it settle.
pub const SPIN_MIN_RAD_PER_SEC: f32 = 1.15;
pub const SPIN_MAX_RAD_PER_SEC: f32 = 8.6;
/// Throughput window, in bytes/s, mapped across the whole speed range.
const SPIN_RATE_FLOOR: f32 = 512.0;
const SPIN_RATE_CEIL: f32 = 12.0 * 1024.0 * 1024.0;
/// Exponential approach rates: spin up quickly, coast down slowly.
const SPIN_UP_PER_SEC: f32 = 6.0;
const SPIN_DOWN_PER_SEC: f32 = 1.7;
/// Below this the seams are gone and the ball counts as still.
const SPIN_STOP_RAD_PER_SEC: f32 = 0.02;

/// Frame interval while the ball turns fast, and while it barely turns. Both
/// are set by [`frame_interval_ms`]; a ball with nothing to animate gets no
/// timer at all.
pub const FRAME_MS_FAST: u32 = 16;
pub const FRAME_MS_SLOW: u32 = 33;
/// Above this angular speed the short interval is worth it: at 8.6 rad/s a
/// 33 ms frame would move a meridian about 16 degrees.
const FAST_SPIN_RAD_PER_SEC: f32 = 3.0;

/// How often to draw a turning ball, in milliseconds; `None` means "do not
/// animate at all", which is what lets an idle ball keep no timer.
///
/// The interval follows whichever is faster — the speed the ball has or the
/// speed it is heading for — so a ball that has just been given a target starts
/// on the fast cadence instead of easing up from the slow one, and a ball
/// coasting down to rest keeps animating until it actually stops.
pub fn frame_interval_ms(speed: f32, target: f32) -> Option<u32> {
    let speed = if speed.is_finite() {
        speed.max(0.0)
    } else {
        0.0
    };
    let target = if target.is_finite() {
        target.max(0.0)
    } else {
        0.0
    };
    if speed <= SPIN_STOP_RAD_PER_SEC && target <= 0.0 {
        return None;
    }
    Some(if speed.max(target) > FAST_SPIN_RAD_PER_SEC {
        FRAME_MS_FAST
    } else {
        FRAME_MS_SLOW
    })
}

/// Seam geometry. The lines are meridians of a sphere whose axis is tilted, so
/// the rotation reads in three dimensions rather than as a flat swirl.
const SEAM_MERIDIANS: usize = 5;
const SEAM_STEPS: usize = 36;
const SEAM_TILT: f32 = 0.42;
/// Meridians are only drawn on the near hemisphere.
const SEAM_NEAR_Z: f32 = 0.05;
/// Groove and its lit side, in logical pixels.
const SEAM_WIDTH: f32 = 1.25;
const SHEEN_WIDTH: f32 = 0.8;
const SHEEN_OFFSET: (f32, f32) = (0.9, -0.4);
const SHEEN_ALPHA: f32 = 0.36;

/// Physical-pixel layout of the ball inside its window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub size: u32,
    pub center: (f32, f32),
    pub radius: f32,
}

impl Geometry {
    /// Layout for a window at `scale` (1.0 == 96 dpi).
    pub fn for_scale(scale: f32) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let size = (BALL_SIZE_LOGICAL * scale).round().clamp(24.0, 512.0) as u32;
        let radius = (size as f32 / 2.0 - BALL_INSET_LOGICAL * scale).max(4.0);
        let center = size as f32 / 2.0;
        Self {
            size,
            center: (center, center),
            radius,
        }
    }

    pub fn halo_radius(&self) -> f32 {
        self.radius * HALO_SCALE
    }

    /// Top-left corner that puts the ball in the bottom-right corner of the
    /// work area, `margin` in from each edge. The work area already stops at
    /// the taskbar, so the ball lands just above it.
    ///
    /// Every bound is floored at the work area's origin: a work area smaller
    /// than the ball would otherwise turn the clamp into a negative position,
    /// which is off-screen on the primary monitor (it starts at 0, 0).
    pub fn default_origin(&self, work: (i32, i32, i32, i32), margin: i32) -> (i32, i32) {
        let (left, top, right, bottom) = work;
        let size = self.size as i32;
        let x = (right - size - margin).max(left);
        let y = (bottom - size - margin).max(top);
        (x, y)
    }
}

/// Rotation of the ball, in radians and radians per second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spin {
    pub angle: f32,
    pub speed: f32,
}

impl Spin {
    /// Whether anything is drawn on the surface at all.
    pub fn visible(&self) -> bool {
        self.speed > SPIN_STOP_RAD_PER_SEC
    }

    /// Ease the speed towards `target` (rad/s) over `dt` seconds and carry the
    /// angle along. The approach is exponential with an asymmetric rate, so
    /// the ball picks up immediately but takes its time to coast down; that is
    /// what makes a burst of traffic feel like momentum instead of a toggle.
    pub fn advance(&mut self, dt: f32, target: f32) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let target = if target.is_finite() && target > 0.0 {
            target
        } else {
            0.0
        };
        let rate = if target > self.speed {
            SPIN_UP_PER_SEC
        } else {
            SPIN_DOWN_PER_SEC
        };
        let blend = 1.0 - (-rate * dt).exp();
        self.speed += (target - self.speed) * blend;
        if self.speed < SPIN_STOP_RAD_PER_SEC {
            self.speed = 0.0;
        }
        self.angle = (self.angle + self.speed * dt) % std::f32::consts::TAU;
    }
}

/// Angular speed for a throughput sample, in rad/s. The mapping is linear in
/// log(bytes/s) between the floor and the ceiling, so a trickle and a fast line
/// are both readable, and no traffic means no rotation at all.
pub fn spin_target_for(bytes_per_sec: f32) -> f32 {
    if !bytes_per_sec.is_finite() || bytes_per_sec < 1.0 {
        return 0.0;
    }
    let lo = SPIN_RATE_FLOOR.log10();
    let hi = SPIN_RATE_CEIL.log10();
    let t = ((bytes_per_sec.log10() - lo) / (hi - lo)).clamp(0.0, 1.0);
    SPIN_MIN_RAD_PER_SEC + (SPIN_MAX_RAD_PER_SEC - SPIN_MIN_RAD_PER_SEC) * t
}

/// The cached static rendering plus the scratch buffers an animation frame
/// needs. Everything is allocated once: a frame is a copy of the static body
/// with the seams composited over it, which is what keeps a spinning ball as
/// cheap as a still one.
pub struct Renderer {
    geometry: Geometry,
    albedo: [u8; 3],
    /// Halo + shaded body + lit rim, premultiplied.
    body: Vec<Pixel>,
    /// The frame last handed out, valid for the current `Spin`.
    frame: Vec<Pixel>,
    /// Per-pixel coverage of the dark groove and its lit side, 0..1.
    groove: Vec<f32>,
    sheen: Vec<f32>,
    /// Every pixel the previous frame's seams touched, groove and lit side
    /// together. The next frame puts exactly these back, which is what keeps a
    /// frame proportional to the seam area instead of to the whole canvas.
    touched: Vec<u32>,
    /// The pixels this frame's lit side and groove wrote, so composition can
    /// visit them instead of scanning the frame.
    lit: Vec<u32>,
    dark: Vec<u32>,
    /// Reused point list for one meridian run.
    run: Vec<(f32, f32)>,
}

impl Renderer {
    pub fn new(geometry: Geometry, albedo: [u8; 3]) -> Self {
        let body = render_body(&geometry, albedo);
        let count = body.len();
        Self {
            geometry,
            albedo,
            frame: body.clone(),
            body,
            groove: vec![0.0; count],
            sheen: vec![0.0; count],
            touched: Vec::with_capacity(1024),
            lit: Vec::with_capacity(1024),
            dark: Vec::with_capacity(1024),
            run: Vec::with_capacity(SEAM_STEPS + 1),
        }
    }

    pub fn geometry(&self) -> Geometry {
        self.geometry
    }

    pub fn albedo(&self) -> [u8; 3] {
        self.albedo
    }

    /// The static body, without seams.
    pub fn snapshot(&self) -> &[Pixel] {
        &self.body
    }

    /// The frame for a given rotation. Idle frames share the cached body, so a
    /// still ball costs no work at all.
    ///
    /// An animated frame only touches the pixels that carry a seam: the
    /// previous frame's are put back, the new ones are composed. Copying the
    /// whole body and scanning the whole canvas instead would make a 56 px ball
    /// and a 512 px one pay the same per-pixel overhead for a few hundred
    /// seam pixels.
    pub fn frame(&mut self, spin: Option<&Spin>) -> &[Pixel] {
        let Some(spin) = spin.filter(|spin| spin.visible()) else {
            return &self.body;
        };
        self.restore();
        self.lit.clear();
        self.dark.clear();

        let mut groove = Mask {
            coverage: &mut self.groove,
            touched: &mut self.dark,
        };
        let mut sheen = Mask {
            coverage: &mut self.sheen,
            touched: &mut self.lit,
        };
        rasterise_seams(&self.geometry, spin, &mut groove, &mut sheen, &mut self.run);
        composite_seams(
            &mut self.frame,
            self.albedo,
            &self.sheen,
            &self.lit,
            &self.groove,
            &self.dark,
        );

        self.touched.extend_from_slice(&self.lit);
        self.touched.extend_from_slice(&self.dark);
        &self.frame
    }

    /// Undo the previous frame: put its seam pixels back the way the cached
    /// body has them and zero their coverage.
    ///
    /// `coverage == 0` doubles as "this pixel was never written this frame",
    /// and that only holds because every pixel a frame touches is zeroed here
    /// before the next one starts.
    fn restore(&mut self) {
        for index in self.touched.drain(..) {
            let index = index as usize;
            self.frame[index] = self.body[index];
            self.groove[index] = 0.0;
            self.sheen[index] = 0.0;
        }
    }
}

/// Colour of one point on the ball: Lambert diffuse from a key light in the
/// upper left, a bounce from below and a Fresnel-style rim light. There is no
/// specular term — the ball is deliberately matte. `nx`/`ny` are the point in
/// the unit disk (screen space, y down).
pub fn sphere_point_color(nx: f32, ny: f32, albedo: [u8; 3]) -> [u8; 3] {
    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
    // Key light: upper left, slightly in front of the ball.
    let lambert = (nx * -0.44 + ny * -0.52 + nz * 0.73).max(0.0);
    let rim = (1.0 - nz).powf(2.6) * 0.55;
    // Light bouncing off the surface the ball floats above.
    let bounce = (ny * 0.55 + nx * 0.18).max(0.0) * (1.0 - nz).powf(2.0) * 0.24;
    let body = 0.30 + 0.92 * lambert + bounce;
    let glow = lighten(albedo, 0.62);
    let channel = |base: u8, rim_base: u8| -> u8 {
        (base as f32 * body + rim_base as f32 * rim).clamp(0.0, 255.0) as u8
    };
    [
        channel(albedo[0], glow[0]),
        channel(albedo[1], glow[1]),
        channel(albedo[2], glow[2]),
    ]
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let lerp = |x: u8, y: u8| -> u8 {
        ((x as f32) * (1.0 - t) + (y as f32) * t)
            .clamp(0.0, 255.0)
            .round() as u8
    };
    [lerp(a[0], b[0]), lerp(a[1], b[1]), lerp(a[2], b[2])]
}

pub fn lighten(color: [u8; 3], t: f32) -> [u8; 3] {
    mix(color, [255, 255, 255], t)
}

pub fn darken(color: [u8; 3], t: f32) -> [u8; 3] {
    mix(color, [0, 0, 0], t)
}

/// Pack a premultiplied pixel, clamping each channel to the alpha so rounding
/// error can never violate the premultiplied invariant Windows expects.
#[inline]
fn pack(alpha: f32, r: f32, g: f32, b: f32) -> Pixel {
    let a = alpha.clamp(0.0, 255.0).round();
    let ceiling = a;
    let channel = |value: f32| -> u32 { value.clamp(0.0, ceiling).round() as u32 };
    ((a as u32) << 24) | (channel(r) << 16) | (channel(g) << 8) | channel(b)
}

/// Source-over of an unmultiplied colour onto a premultiplied destination.
#[inline]
fn blend_over(dst: Pixel, color: [u8; 3], alpha: f32) -> Pixel {
    let sa = alpha.clamp(0.0, 255.0);
    if sa < 0.5 {
        return dst;
    }
    let inv = 1.0 - sa / 255.0;
    let da = ((dst >> 24) & 0xff) as f32;
    let dr = ((dst >> 16) & 0xff) as f32;
    let dg = ((dst >> 8) & 0xff) as f32;
    let db = (dst & 0xff) as f32;
    let out_a = sa + da * inv;
    let out_r = color[0] as f32 * (sa / 255.0) + dr * inv;
    let out_g = color[1] as f32 * (sa / 255.0) + dg * inv;
    let out_b = color[2] as f32 * (sa / 255.0) + db * inv;
    pack(out_a, out_r, out_g, out_b)
}

/// Rasterise the static layers into a fresh premultiplied buffer.
fn render_body(geometry: &Geometry, albedo: [u8; 3]) -> Vec<Pixel> {
    let size = geometry.size as usize;
    let mut pixels = vec![0u32; size * size];
    let (cx, cy) = geometry.center;
    let radius = geometry.radius;
    let halo = geometry.halo_radius();
    // The halo hangs slightly below the sphere, which reads as weight.
    let halo_cy = cy + radius * 0.06;
    let inv_radius = 1.0 / radius;
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    let step = 1.0 / SUPERSAMPLE as f32;

    for y in 0..size {
        for x in 0..size {
            let (mut acc_r, mut acc_g, mut acc_b, mut acc_a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f32 + (sx as f32 + 0.5) * step;
                    let py = y as f32 + (sy as f32 + 0.5) * step;
                    let dx = px - cx;
                    let dy = py - cy;
                    if dx * dx + dy * dy <= radius * radius {
                        let color = sphere_point_color(dx * inv_radius, dy * inv_radius, albedo);
                        acc_r += color[0] as f32;
                        acc_g += color[1] as f32;
                        acc_b += color[2] as f32;
                        acc_a += 255.0;
                        continue;
                    }
                    // Falloff outside the silhouette: the only depth cue a
                    // transparent window can carry (a cast shadow would be
                    // clipped away).
                    let hx = px - cx;
                    let hy = py - halo_cy;
                    let distance = (hx * hx + hy * hy).sqrt();
                    if distance < halo {
                        let t = (distance - radius) / (halo - radius);
                        let a = HALO_ALPHA * (1.0 - t.clamp(0.0, 1.0)).powf(2.4);
                        if a > 0.5 {
                            acc_r += albedo[0] as f32 * a / 255.0;
                            acc_g += albedo[1] as f32 * a / 255.0;
                            acc_b += albedo[2] as f32 * a / 255.0;
                            acc_a += a;
                        }
                    }
                }
            }
            if acc_a < 0.5 {
                continue;
            }
            // Both accumulators are already premultiplied, so one divide by
            // the sample count finishes the average.
            pixels[y * size + x] = pack(
                acc_a / samples,
                acc_r / samples,
                acc_g / samples,
                acc_b / samples,
            );
        }
    }

    draw_rim_arc(&mut pixels, geometry, albedo);
    pixels
}

/// A thin bright arc along the lit edge, which detaches the ball from a
/// wallpaper of a similar tone. It is an edge light, not a specular highlight.
///
/// Coverage is resolved per pixel from the exact distance to the arc, not by
/// dabbing the stroke along its length: stamping a brush at sub-pixel steps
/// blends the same pixel several times and the line saturates to white.
fn draw_rim_arc(pixels: &mut [Pixel], geometry: &Geometry, albedo: [u8; 3]) {
    let scale = geometry.size as f32 / BALL_DESIGN_SIZE_LOGICAL;
    let ring = geometry.radius - 1.3 * scale;
    if ring <= 2.0 {
        return;
    }
    let width = scale.max(0.75);
    let half = width * 0.5;
    let color = lighten(albedo, 0.70);
    let (cx, cy) = geometry.center;
    let start = PI * 1.12;
    let end = start + PI * 0.76;
    let edge = geometry.size as i32;
    let reach = ring + half + 1.0;

    for y in 0..edge {
        let dy = y as f32 + 0.5 - cy;
        for x in 0..edge {
            let dx = x as f32 + 0.5 - cx;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance < ring - half - 1.0 || distance > reach {
                continue;
            }
            // atan2 gives -pi..pi; the arc is defined in 0..tau so shift into
            // that range rather than splitting the test in two.
            let mut angle = dy.atan2(dx);
            if angle < 0.0 {
                angle += TAU;
            }
            if angle < start || angle > end {
                continue;
            }
            let radial = (distance - ring).abs();
            let coverage = (half + 0.5 - radial).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            let index = (y as usize) * geometry.size as usize + x as usize;
            pixels[index] = blend_over(pixels[index], color, RIM_ARC_ALPHA * coverage);
        }
    }
}

/// One coverage mask plus the list of pixels the frame wrote into it.
///
/// Recording the writes is what lets composition visit a few hundred pixels
/// instead of the whole canvas; the list is also what the next frame uses to
/// find what has to be undone.
struct Mask<'a> {
    coverage: &'a mut [f32],
    touched: &'a mut Vec<u32>,
}

impl Mask<'_> {
    /// Keep the strongest coverage, and remember the first write to a pixel.
    #[inline]
    fn put(&mut self, index: usize, value: f32) {
        if value > self.coverage[index] {
            if self.coverage[index] == 0.0 {
                self.touched.push(index as u32);
            }
            self.coverage[index] = value;
        }
    }
}

/// Rasterise the rotating seams into two coverage masks: the dark groove and
/// the lit side that sits just above it.
///
/// Coverage is the maximum over the segments that touch a pixel, never the
/// sum. Neighbouring segments overlap by design (dense samples, round caps),
/// and summing them would blend the same pixel several times — the groove
/// would go flat black at the joints and the line would look beaded.
///
/// The masks arrive clear: the previous frame zeroed every pixel it wrote in
/// [`Renderer::restore`], and no other pixel is ever written.
fn rasterise_seams(
    geometry: &Geometry,
    spin: &Spin,
    groove: &mut Mask,
    sheen: &mut Mask,
    run: &mut Vec<(f32, f32)>,
) {
    let speed = (spin.speed / SPIN_MAX_RAD_PER_SEC).clamp(0.0, 1.0);
    if speed <= 0.01 {
        return;
    }

    let scale = geometry.size as f32 / BALL_DESIGN_SIZE_LOGICAL;
    let radius = geometry.radius;
    let (cx, cy) = geometry.center;
    let (sin_t, cos_t) = (SEAM_TILT.sin(), SEAM_TILT.cos());
    let groove_half = (SEAM_WIDTH * scale).max(0.75) * 0.5;
    let sheen_half = (SHEEN_WIDTH * scale).max(0.6) * 0.5;
    let offset = (SHEEN_OFFSET.0 * scale, SHEEN_OFFSET.1 * scale);
    let size = geometry.size;
    // Fast spin reads as strobing with a single stroke; lagging ghosts restore
    // the sense of motion.
    let ghosts = if speed > 0.18 { 2 } else { 0 };

    for ghost in 0..=ghosts {
        let lag = ghost as f32 * (0.05 + 0.13 * speed);
        let fade = if ghost == 0 { 1.0 } else { 0.42 / ghost as f32 };
        let base = spin.angle - lag;
        for meridian in 0..SEAM_MERIDIANS {
            let lon = base + meridian as f32 * TAU / SEAM_MERIDIANS as f32;
            let (sin_v, cos_v) = (lon.sin(), lon.cos());
            run.clear();
            let mut depth_sum = 0.0f32;
            for step in 0..=SEAM_STEPS {
                let lat = -FRAC_PI_2 + (step as f32 / SEAM_STEPS as f32) * PI;
                let (sin_u, cos_u) = (lat.sin(), lat.cos());
                let z = cos_u * cos_v;
                if z > SEAM_NEAR_Z {
                    let sx = cos_u * sin_v * radius;
                    let sy = -sin_u * radius;
                    run.push((cx + sx * cos_t - sy * sin_t, cy + sx * sin_t + sy * cos_t));
                    depth_sum += z.clamp(0.0, 1.0);
                } else {
                    flush_seam_run(
                        run.as_slice(),
                        depth_sum,
                        speed,
                        fade,
                        size,
                        groove,
                        sheen,
                        groove_half,
                        sheen_half,
                        offset,
                    );
                    run.clear();
                    depth_sum = 0.0;
                }
            }
            flush_seam_run(
                run.as_slice(),
                depth_sum,
                speed,
                fade,
                size,
                groove,
                sheen,
                groove_half,
                sheen_half,
                offset,
            );
        }
    }
}

/// Depth fades a whole run at once. Per-segment alpha made the groove look
/// frayed where a meridian curves away from the viewer.
#[allow(clippy::too_many_arguments)]
fn flush_seam_run(
    run: &[(f32, f32)],
    depth_sum: f32,
    speed: f32,
    fade: f32,
    size: u32,
    groove: &mut Mask,
    sheen: &mut Mask,
    groove_half: f32,
    sheen_half: f32,
    offset: (f32, f32),
) {
    if run.len() < 2 {
        return;
    }
    let depth = depth_sum / run.len() as f32;
    let alpha = ((64.0 + 92.0 * speed) * (0.35 + 0.65 * depth) * fade) / 255.0;
    stamp_run(sheen, size, run, sheen_half, offset, alpha * SHEEN_ALPHA);
    stamp_run(groove, size, run, groove_half, (0.0, 0.0), alpha);
}

/// Lay a run of points down as overlapping capsules, keeping the strongest
/// coverage per pixel.
fn stamp_run(
    mask: &mut Mask,
    size: u32,
    points: &[(f32, f32)],
    half: f32,
    offset: (f32, f32),
    alpha: f32,
) {
    if points.len() < 2 || alpha <= 0.0 {
        return;
    }
    let mut previous = (points[0].0 + offset.0, points[0].1 + offset.1);
    for point in &points[1..] {
        let current = (point.0 + offset.0, point.1 + offset.1);
        stamp_capsule(mask, size, previous, current, half, alpha);
        previous = current;
    }
}

/// Distance-to-segment coverage for one capsule. The extra half pixel of
/// reach is the antialiasing fringe, so the stroke has no hard edge.
///
/// Only the fringe needs the square root: inside `reach - 1` the capsule is
/// solid, and outside `reach` it contributes nothing, so both cases are
/// decided on squared distances.
fn stamp_capsule(mask: &mut Mask, size: u32, a: (f32, f32), b: (f32, f32), half: f32, alpha: f32) {
    let reach = half + 0.5;
    let min_x = ((a.0.min(b.0) - reach).floor().max(0.0)) as i32;
    let max_x = ((a.0.max(b.0) + reach).ceil()).min(size as f32) as i32;
    let min_y = ((a.1.min(b.1) - reach).floor().max(0.0)) as i32;
    let max_y = ((a.1.max(b.1) + reach).ceil()).min(size as f32) as i32;
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let length_sq = vx * vx + vy * vy;
    let solid = (reach - 1.0).max(0.0);
    let solid_sq = solid * solid;
    let reach_sq = reach * reach;
    let stride = size as usize;

    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let along = if length_sq > 1.0e-9 {
                (((px - a.0) * vx + (py - a.1) * vy) / length_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dx = px - (a.0 + vx * along);
            let dy = py - (a.1 + vy * along);
            let distance_sq = dx * dx + dy * dy;
            if distance_sq >= reach_sq {
                continue;
            }
            let coverage = if distance_sq <= solid_sq {
                1.0
            } else {
                reach - distance_sq.sqrt()
            };
            mask.put(y as usize * stride + x as usize, coverage * alpha);
        }
    }
}

/// Source-over the masks onto the frame, lit side first so the groove reads as
/// a groove rather than two crossing lines.
///
/// Only fully opaque pixels take a seam. The stroke's antialiasing fringe
/// reaches up to a pixel past the meridian, and a meridian runs all the way to
/// the silhouette, so without this gate a dark speck would land on the halo
/// just outside the ball — and it would also thicken the silhouette itself.
///
/// Both passes walk the list of pixels the masks actually wrote, which is the
/// whole point of the lists: the frame is otherwise untouched and the canvas
/// size stops mattering.
fn composite_seams(
    frame: &mut [Pixel],
    albedo: [u8; 3],
    sheen: &[f32],
    lit: &[u32],
    groove: &[f32],
    dark: &[u32],
) {
    let gloss = lighten(albedo, 0.38);
    for &index in lit {
        let index = index as usize;
        if frame[index] >> 24 == 255 && sheen[index] > 0.0 {
            frame[index] = blend_over(frame[index], gloss, 255.0 * sheen[index]);
        }
    }
    let seam = darken(albedo, 0.62);
    for &index in dark {
        let index = index as usize;
        if frame[index] >> 24 == 255 && groove[index] > 0.0 {
            frame[index] = blend_over(frame[index], seam, 255.0 * groove[index]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> Geometry {
        Geometry::for_scale(1.0)
    }

    fn at(renderer: &Renderer, x: u32, y: u32) -> Pixel {
        let size = renderer.geometry().size;
        renderer.snapshot()[(y * size + x) as usize]
    }

    /// Pixel at the middle of the canvas. Tests probe the sphere by offset from
    /// here rather than by absolute coordinates, so resizing the ball moves the
    /// probe with it.
    fn middle(renderer: &Renderer) -> (u32, u32) {
        let half = renderer.geometry().size / 2;
        (half, half)
    }

    fn spinner(angle: f32, speed: f32) -> Spin {
        Spin { angle, speed }
    }

    /// Pixels that differ between the animated frame and the static body.
    fn changed_pixels(renderer: &mut Renderer, spin: &Spin) -> usize {
        let body = renderer.snapshot().to_vec();
        renderer
            .frame(Some(spin))
            .iter()
            .zip(body.iter())
            .filter(|(a, b)| a != b)
            .count()
    }

    fn luma(pixel: Pixel) -> u32 {
        ((pixel >> 16) & 0xff) + ((pixel >> 8) & 0xff) + (pixel & 0xff)
    }

    #[test]
    fn geometry_matches_the_logical_window() {
        let g = geometry();
        // 56 px design size at two thirds is a 37 px window.
        assert_eq!(g.size, 37);
        let expected = g.size as f32 / 2.0 - BALL_INSET_LOGICAL;
        assert!((g.radius - expected).abs() < 0.01, "radius {}", g.radius);
        // The halo must still fit inside the window, or it gets clipped.
        assert!(g.halo_radius() < g.size as f32 / 2.0);
    }

    #[test]
    fn geometry_scales_with_dpi() {
        let g = Geometry::for_scale(1.5);
        // 37 px at 150 % rounds to 56 physical pixels; the inset is 2.67
        // logical pixels, so the radius is 28 - 4 == 24.
        assert_eq!(g.size, 56);
        assert!((g.radius - 24.0).abs() < 0.01, "radius {}", g.radius);
        // Same proportions, so the ball looks identical at any DPI.
        let ratio = (BALL_SIZE_LOGICAL / 2.0 - BALL_INSET_LOGICAL) / BALL_SIZE_LOGICAL;
        assert!((g.radius / g.size as f32 - ratio).abs() < 0.01);
    }

    #[test]
    fn geometry_survives_a_nonsense_scale() {
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let g = Geometry::for_scale(scale);
            assert!((24..=512).contains(&g.size), "size {} for {scale}", g.size);
            assert!(g.radius > 0.0);
        }
    }

    #[test]
    fn corners_are_fully_transparent() {
        let renderer = Renderer::new(geometry(), IDLE_COLOR);
        let last = renderer.geometry().size - 1;
        for (x, y) in [(0, 0), (last, 0), (0, last), (last, last)] {
            assert_eq!(
                at(&renderer, x, y) >> 24,
                0,
                "corner ({x},{y}) is not clear"
            );
        }
    }

    #[test]
    fn the_sphere_is_opaque_at_its_centre() {
        let renderer = Renderer::new(geometry(), IDLE_COLOR);
        let (cx, cy) = middle(&renderer);
        let centre = at(&renderer, cx, cy);
        assert_eq!(centre >> 24, 255);
    }

    #[test]
    fn the_lit_side_is_brighter_than_the_shadow_side() {
        let renderer = Renderer::new(geometry(), IDLE_COLOR);
        let (cx, cy) = middle(&renderer);
        // Upper left is where the key light sits; lower right is the shadow.
        // The offsets are a quarter of the radius either side of the centre.
        let step = (renderer.geometry().radius * 0.25) as u32;
        let lit = luma(at(&renderer, cx - step, cy - step));
        let shadow = luma(at(&renderer, cx + step, cy + step));
        assert!(lit > shadow, "lit {lit} should exceed shadow {shadow}");
    }

    #[test]
    fn the_active_ball_is_green_and_the_idle_ball_is_gold() {
        let idle = Renderer::new(geometry(), IDLE_COLOR);
        let active = Renderer::new(geometry(), ACTIVE_COLOR);
        let (cx, cy) = middle(&idle);
        let gold = at(&idle, cx, cy);
        let green = at(&active, cx, cy);
        let (gr, gg, gb) = ((gold >> 16) & 0xff, (gold >> 8) & 0xff, gold & 0xff);
        let (ar, ag, ab) = ((green >> 16) & 0xff, (green >> 8) & 0xff, green & 0xff);
        assert!(gr > gg && gg > gb, "idle rgb {gr},{gg},{gb}");
        assert!(ag > ar && ag > ab, "active rgb {ar},{ag},{ab}");
    }

    #[test]
    fn the_silhouette_is_antialiased() {
        let renderer = Renderer::new(geometry(), IDLE_COLOR);
        let size = renderer.geometry().size;
        // Somewhere along the rim there has to be a partly transparent pixel,
        // otherwise the sphere would have a hard stair-stepped edge.
        let mut partial = 0;
        for y in 0..size {
            for x in 0..size {
                let a = at(&renderer, x, y) >> 24;
                if a > 0 && a < 255 {
                    partial += 1;
                }
            }
        }
        assert!(partial > 40, "only {partial} antialiased pixels");
    }

    #[test]
    fn every_pixel_stays_premultiplied() {
        let renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let size = renderer.geometry().size;
        for y in 0..size {
            for x in 0..size {
                let pixel = at(&renderer, x, y);
                let a = pixel >> 24;
                let r = (pixel >> 16) & 0xff;
                let g = (pixel >> 8) & 0xff;
                let b = pixel & 0xff;
                assert!(r <= a && g <= a && b <= a, "({x},{y}) {r},{g},{b} over {a}");
            }
        }
    }

    #[test]
    fn the_halo_alpha_falls_off_away_from_the_sphere() {
        let renderer = Renderer::new(geometry(), IDLE_COLOR);
        let g = renderer.geometry();
        let (_, cy) = middle(&renderer);
        // Walk out from the right edge of the sphere along the middle row. The
        // halo is nudged down a little, so the band *above* the sphere is only
        // about a pixel wide and the samples there would be mostly the
        // sphere's own antialiasing; sideways the band is its full width.
        let first = (g.center.0 + g.radius + 0.5).ceil() as u32;
        let alphas: Vec<u8> = (first..g.size)
            .map(|x| (at(&renderer, x, cy) >> 24) as u8)
            .collect();
        let inner = alphas[0];
        assert!(inner > 0, "no halo at the rim: {alphas:?}");
        assert!(inner < 40, "halo too strong: {inner}");
        // Monotonic outwards, so the halo reads as a glow and not as a ring.
        assert!(
            alphas.windows(2).all(|pair| pair[0] >= pair[1]),
            "halo is not monotonic: {alphas:?}"
        );
    }

    #[test]
    fn the_default_origin_sits_in_the_bottom_right_corner() {
        let g = Geometry::for_scale(1.0);
        let edge = g.size as i32;
        let (x, y) = g.default_origin((0, 0, 1920, 1040), 20);
        assert_eq!(x, 1920 - edge - 20);
        // The work area already stops at the taskbar, so this is the row just
        // above it rather than the bottom of the screen.
        assert_eq!(y, 1040 - edge - 20);

        // A primary monitor to the left of (0, 0) has a negative work area.
        let (x, _) = g.default_origin((-1920, 0, 0, 1080), 20);
        assert_eq!(x, -edge - 20);

        // A work area smaller than the ball still yields its top-left corner
        // instead of a negative position, which would be off-screen.
        assert_eq!(g.default_origin((0, 0, 20, 20), 20), (0, 0));
    }

    #[test]
    fn the_corner_placement_tracks_the_dpi() {
        // A 150 % desktop: the ball is 56 physical pixels across and keeps a
        // 30 px gap, which is what a hard-coded gap would get wrong — the ball
        // would creep into the corner as the scale rises.
        let scale = 1.5;
        let g = Geometry::for_scale(scale);
        assert_eq!(g.size, 56);
        assert_eq!(edge_margin(1.0), 20);
        assert_eq!(edge_margin(scale), 30);
        assert_eq!(
            g.default_origin((0, 0, 1920, 1032), edge_margin(scale)),
            (1920 - 56 - 30, 1032 - 56 - 30)
        );
        // A nonsense scale falls back to 100 % rather than a zero gap.
        assert_eq!(edge_margin(f32::NAN), 20);
        assert_eq!(edge_margin(0.0), 20);
    }

    #[test]
    fn a_still_ball_draws_no_seams() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let rest = spinner(1.7, 0.0);
        assert_eq!(changed_pixels(&mut renderer, &rest), 0);
        // No spin at all takes the same branch, and shares the cached body.
        assert_eq!(renderer.frame(None).as_ptr(), renderer.snapshot().as_ptr());
    }

    #[test]
    fn a_spinning_ball_draws_seams_on_its_surface() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let spin = spinner(0.0, SPIN_MAX_RAD_PER_SEC);
        let changed = changed_pixels(&mut renderer, &spin);
        // Five meridians over a 48 px sphere: a few hundred pixels at least.
        assert!(changed > 150, "only {changed} pixels changed");
        // ...but nothing like the whole ball, or the shading is gone.
        assert!(changed < 1400, "{changed} pixels changed");
    }

    #[test]
    fn the_seams_turn_with_the_angle() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let mut first = Vec::new();
        renderer
            .frame(Some(&spinner(0.0, SPIN_MAX_RAD_PER_SEC)))
            .iter()
            .for_each(|pixel| first.push(*pixel));
        let mut second = Vec::new();
        renderer
            .frame(Some(&spinner(0.6, SPIN_MAX_RAD_PER_SEC)))
            .iter()
            .for_each(|pixel| second.push(*pixel));
        let moved = first
            .iter()
            .zip(second.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(moved > 100, "only {moved} pixels moved for a 0.6 rad turn");
    }

    #[test]
    fn the_seams_stay_inside_the_silhouette() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let body = renderer.snapshot().to_vec();
        let aspect = renderer.geometry().size;
        let spin = spinner(0.0, SPIN_MAX_RAD_PER_SEC);
        let frame: Vec<Pixel> = renderer.frame(Some(&spin)).to_vec();
        let mut drawn = 0;
        for (index, (pixel, base)) in frame.iter().zip(body.iter()).enumerate() {
            if pixel == base {
                continue;
            }
            // A seam may only shade a pixel the body already painted solid:
            // never introduce alpha outside the sphere, and never thicken the
            // antialiased silhouette.
            let (x, y) = (index as u32 % aspect, index as u32 / aspect);
            assert_eq!(base >> 24, 255, "seam touched a partial pixel at ({x},{y})");
            assert_eq!(pixel >> 24, 255, "seam changed alpha at ({x},{y})");
            drawn += 1;
        }
        assert!(drawn > 150, "only {drawn} seam pixels drawn");
    }

    #[test]
    fn the_groove_does_not_double_blend() {
        let renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let count = renderer.geometry().size.pow(2) as usize;
        let mut groove = vec![0.0; count];
        let mut sheen = vec![0.0; count];
        let mut dark = Vec::new();
        let mut lit = Vec::new();
        let mut run = Vec::new();
        rasterise_seams(
            &renderer.geometry(),
            &spinner(0.0, SPIN_MAX_RAD_PER_SEC),
            &mut Mask {
                coverage: &mut groove,
                touched: &mut dark,
            },
            &mut Mask {
                coverage: &mut sheen,
                touched: &mut lit,
            },
            &mut run,
        );
        // One run has a single alpha for its whole length; only a meridian
        // whose samples overlap itself could push coverage above that. Summed
        // coverage (the bug the rim arc had) would drive the joints to 1.0.
        let peak = groove.iter().fold(0.0f32, |a, b| a.max(*b));
        let ceiling = (64.0 + 92.0) / 255.0;
        assert!(peak <= ceiling + 1.0e-3, "groove peak {peak} > {ceiling}");
        assert!(peak > 0.4, "groove too faint: {peak}");
        let lit = sheen.iter().fold(0.0f32, |a, b| a.max(*b));
        assert!(lit > 0.0 && lit < peak, "sheen {lit} vs groove {peak}");
    }

    #[test]
    fn a_seam_keeps_most_of_the_shading_underneath() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let body = renderer.snapshot().to_vec();
        let spin = spinner(0.0, SPIN_MAX_RAD_PER_SEC);
        let frame: Vec<Pixel> = renderer.frame(Some(&spin)).to_vec();
        let worst = frame
            .iter()
            .zip(body.iter())
            .filter(|(pixel, base)| pixel != base && *base >> 24 == 255)
            .map(|(pixel, base)| luma(*pixel) as f32 / luma(*base).max(1) as f32)
            .fold(1.0f32, f32::min);
        // The darkest a groove may go is a shade, not a hole in the ball.
        assert!(worst > 0.40, "darkest seam pixel kept only {worst:.2}");
    }

    #[test]
    fn every_animation_frame_stays_premultiplied() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let spin = spinner(0.9, SPIN_MAX_RAD_PER_SEC);
        let size = renderer.geometry().size;
        for pixel in renderer.frame(Some(&spin)) {
            let a = pixel >> 24;
            assert!(
                ((pixel >> 16) & 0xff) <= a && ((pixel >> 8) & 0xff) <= a && (pixel & 0xff) <= a,
                "not premultiplied at {size}px: {pixel:08x}"
            );
        }
    }

    #[test]
    fn faster_spin_leaves_more_traces() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        let slow = changed_pixels(&mut renderer, &spinner(0.4, SPIN_MIN_RAD_PER_SEC));
        let fast = changed_pixels(&mut renderer, &spinner(0.4, SPIN_MAX_RAD_PER_SEC));
        assert!(fast > slow, "slow {slow} fast {fast}");
    }

    #[test]
    fn the_seams_scale_with_dpi() {
        let mut renderer = Renderer::new(Geometry::for_scale(2.0), ACTIVE_COLOR);
        let spin = spinner(0.2, SPIN_MAX_RAD_PER_SEC);
        let changed = changed_pixels(&mut renderer, &spin);
        // A 2x ball is four times the area, so it carries roughly four times
        // the seam pixels; a few hundred would mean the stroke did not scale.
        assert!(changed > 900, "only {changed} pixels changed at 2x");
    }

    /// The incremental frame has to be indistinguishable from one drawn from
    /// scratch — that is the invariant the dirty-region bookkeeping rests on.
    #[test]
    fn an_animated_frame_matches_a_freshly_drawn_one() {
        let mut marching = Renderer::new(geometry(), ACTIVE_COLOR);
        let mut spin = spinner(0.0, SPIN_MAX_RAD_PER_SEC);
        for _ in 0..8 {
            let carried: Vec<Pixel> = marching.frame(Some(&spin)).to_vec();
            let mut fresh = Renderer::new(geometry(), ACTIVE_COLOR);
            assert_eq!(
                carried,
                fresh.frame(Some(&spin)).to_vec(),
                "angle {} diverged from a fresh renderer",
                spin.angle
            );
            spin.advance(1.0 / 60.0, SPIN_MAX_RAD_PER_SEC);
        }
    }

    /// A still frame hands out the cached body even though the frame buffer
    /// still holds the previous seams, and the next rotation starts clean.
    #[test]
    fn a_still_frame_between_two_spins_leaves_nothing_behind() {
        let mut renderer = Renderer::new(geometry(), ACTIVE_COLOR);
        renderer.frame(Some(&spinner(0.0, SPIN_MAX_RAD_PER_SEC)));
        assert_eq!(renderer.frame(None).as_ptr(), renderer.snapshot().as_ptr());
        let later = spinner(2.2, SPIN_MAX_RAD_PER_SEC);
        let carried: Vec<Pixel> = renderer.frame(Some(&later)).to_vec();
        let mut fresh = Renderer::new(geometry(), ACTIVE_COLOR);
        assert_eq!(carried, fresh.frame(Some(&later)).to_vec());
    }

    /// What the bookkeeping buys: a frame writes a few hundred pixels, not the
    /// 3 136 of a 56 px canvas (and certainly not the 262 144 of a 512 px one).
    #[test]
    fn a_frame_only_touches_the_pixels_it_draws() {
        for scale in [1.0f32, 2.0] {
            let mut renderer = Renderer::new(Geometry::for_scale(scale), ACTIVE_COLOR);
            let spin = spinner(0.5, SPIN_MAX_RAD_PER_SEC);
            let frame: Vec<Pixel> = renderer.frame(Some(&spin)).to_vec();
            let body = renderer.snapshot().to_vec();
            let changed = frame
                .iter()
                .zip(body.iter())
                .filter(|(a, b)| a != b)
                .count();
            let touched = renderer.lit.len() + renderer.dark.len();
            assert!(touched > 0, "no seam pixels recorded at {scale}x");
            // Every pixel that changed was composited, so the lists cover them.
            assert!(touched >= changed, "touched {touched} < changed {changed}");
            let canvas = renderer.geometry().size.pow(2) as usize;
            assert!(
                touched * 4 < canvas * 3,
                "touched {touched} of {canvas} at {scale}x"
            );
        }
    }

    #[test]
    fn a_still_ball_with_nothing_to_reach_keeps_no_timer() {
        assert_eq!(frame_interval_ms(0.0, 0.0), None);
        assert_eq!(frame_interval_ms(SPIN_STOP_RAD_PER_SEC, 0.0), None);
        // Junk must not turn into a busy loop.
        assert_eq!(frame_interval_ms(f32::NAN, f32::NAN), None);
        assert_eq!(frame_interval_ms(-3.0, -1.0), None);
    }

    /// The animation timer is armed by the target, not just by the current
    /// speed — otherwise a stopped ball that is asked to turn would never get
    /// a frame, since the poll no longer draws one.
    #[test]
    fn a_ball_that_has_just_been_asked_to_turn_gets_a_timer() {
        assert_eq!(
            frame_interval_ms(0.0, SPIN_MAX_RAD_PER_SEC),
            Some(FRAME_MS_FAST)
        );
        assert_eq!(
            frame_interval_ms(0.0, SPIN_MIN_RAD_PER_SEC),
            Some(FRAME_MS_SLOW)
        );
        // Coasting down keeps drawing until the ball really stops.
        assert_eq!(frame_interval_ms(4.0, 0.0), Some(FRAME_MS_FAST));
        assert_eq!(frame_interval_ms(1.0, 0.0), Some(FRAME_MS_SLOW));
    }

    #[test]
    fn spin_speed_follows_throughput() {
        assert_eq!(spin_target_for(0.0), 0.0);
        assert_eq!(spin_target_for(-5.0), 0.0);
        assert_eq!(spin_target_for(f32::NAN), 0.0);
        let trickle = spin_target_for(SPIN_RATE_FLOOR);
        assert!((trickle - SPIN_MIN_RAD_PER_SEC).abs() < 1.0e-3, "{trickle}");
        let line = spin_target_for(SPIN_RATE_CEIL);
        assert!((line - SPIN_MAX_RAD_PER_SEC).abs() < 1.0e-3, "{line}");
        // Monotonic across the whole window, and clamped outside it.
        let mut previous = 0.0;
        for step in 0..40 {
            let rate = SPIN_RATE_FLOOR * 10f32.powf(step as f32 * 0.12);
            let speed = spin_target_for(rate);
            assert!(speed >= previous, "not monotonic at {rate}");
            previous = speed;
        }
        assert!((spin_target_for(1.0e12) - SPIN_MAX_RAD_PER_SEC).abs() < 1.0e-3);
    }

    #[test]
    fn spin_up_and_coast_down_are_smooth() {
        let mut spin = Spin::default();
        // 60 Hz for a second: spin-up must arrive but never overshoot.
        for _ in 0..60 {
            spin.advance(1.0 / 60.0, 6.0);
        }
        assert!(
            spin.speed > 5.9 && spin.speed < 6.0,
            "spin-up {}",
            spin.speed
        );
        assert!(spin.angle > 0.0 && spin.angle < TAU);

        // Cutting traffic coasts down, deliberately slower than it spun up.
        let mut coasting = spin;
        for _ in 0..10 {
            coasting.advance(1.0 / 60.0, 0.0);
        }
        assert!(coasting.speed > 4.0, "coasted too fast: {}", coasting.speed);
        for _ in 0..600 {
            coasting.advance(1.0 / 60.0, 0.0);
        }
        assert_eq!(coasting.speed, 0.0);
        assert!(!coasting.visible());
    }

    #[test]
    fn a_nonsense_frame_time_cannot_teleport_the_ball() {
        let mut spin = spinner(0.0, 4.0);
        spin.advance(f32::NAN, 8.0);
        spin.advance(-1.0, 8.0);
        spin.advance(10.0, 8.0);
        assert!(spin.speed.is_finite() && spin.angle.is_finite());
        assert!(spin.speed <= SPIN_MAX_RAD_PER_SEC);
    }

    /// Where an animation frame's time actually goes: the whole canvas (copy,
    /// two mask fills, a full scan) or just the seams.
    ///
    /// Ignored by default because a timing run on a CI runner says more about
    /// the runner than about the code; run it with
    /// `cargo test --release -- --ignored --nocapture frame_time_per_scale`.
    #[test]
    #[ignore = "timing measurement; run with --ignored --nocapture"]
    fn frame_time_per_scale() {
        // 1x is the usual 56 px ball; 2x is a 200 % desktop; 9x sits at the
        // 512 px ceiling `Geometry::for_scale` clamps to.
        for scale in [1.0f32, 1.5, 2.0, 9.0] {
            for speed in [SPIN_MIN_RAD_PER_SEC, SPIN_MAX_RAD_PER_SEC] {
                let mut renderer = Renderer::new(Geometry::for_scale(scale), ACTIVE_COLOR);
                let mut spin = spinner(0.0, speed);
                for _ in 0..20 {
                    renderer.frame(Some(&spin));
                    spin.advance(1.0 / 60.0, speed);
                }
                let runs = 300;
                let start = std::time::Instant::now();
                for _ in 0..runs {
                    renderer.frame(Some(&spin));
                    spin.advance(1.0 / 60.0, speed);
                }
                let per_frame = start.elapsed().as_secs_f64() * 1.0e6 / runs as f64;
                println!(
                    "scale {scale:>4.1} speed {speed:>5.2} rad/s -> {:>3} px, {per_frame:>8.1} us/frame",
                    renderer.geometry().size
                );
                // Loose enough for a loaded machine, tight enough to catch a
                // frame that fell off a cliff.
                assert!(per_frame < 20_000.0, "{per_frame} us/frame");
            }
        }
    }

    /// The same measurement for the still path, which should cost nothing.
    #[test]
    #[ignore = "timing measurement; run with --ignored --nocapture"]
    fn still_frame_costs_nothing() {
        let mut renderer = Renderer::new(Geometry::for_scale(9.0), ACTIVE_COLOR);
        let runs = 300;
        let start = std::time::Instant::now();
        for _ in 0..runs {
            std::hint::black_box(renderer.frame(None));
        }
        let per_frame = start.elapsed().as_secs_f64() * 1.0e6 / runs as f64;
        println!("still frame, 512 px canvas: {per_frame:>8.1} us/frame");
        assert!(per_frame < 100.0, "{per_frame} us/frame for a still ball");
    }
}
