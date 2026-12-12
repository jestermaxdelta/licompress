//! Loaf, the Compurr mascot (docs/plan/CONTRACTS.md section 9).
//!
//! Pure: no Win32, no clock, no timers, no file access, no allocation in `Anim::input`. Time comes
//! in as `now_ms` and leaves as `Schedule`. Drawing uses `tiny-skia` into a caller-supplied buffer.
//!
//! One display list (`scene`) is built from the pose by the shape code (`art`); the rasteriser, the
//! SVG writer, the drop halo and `hit` all read that same list.

mod anim;
mod art;
mod glyphs;
mod scene;

use tiny_skia::PixmapMut;

pub use anim::Anim;
use scene::Xf;

/// Loaf is drawn on a 96-unit grid (NAME.md) placed inside a square canvas of 128 units.
/// The crate owns the layout inside the canvas (ring, pill, badge, shadow).
pub const CANVAS_UNITS: f32 = 128.0;

/// Side of the widget's square canvas in device pixels: round(body_dip x 128 / 96 x dpi / 96).
pub fn canvas_px(body_dip: u32, dpi: u32) -> u32 {
    let px = (u64::from(body_dip) * 128 * u64::from(dpi) + 96 * 96 / 2) / (96 * 96);
    u32::try_from(px).unwrap_or(u32::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Sleep,
    Sit,
    Blink,
    Alert,
    Refuse,
    Gulp,
    KneadA,
    KneadB,
    Paused,
    Loaf,
    Shrug,
    Sad,
    Carried,
    Petted,
}

impl Mood {
    pub const ALL: [Mood; 14] = [
        Mood::Sleep,
        Mood::Sit,
        Mood::Blink,
        Mood::Alert,
        Mood::Refuse,
        Mood::Gulp,
        Mood::KneadA,
        Mood::KneadB,
        Mood::Paused,
        Mood::Loaf,
        Mood::Shrug,
        Mood::Sad,
        Mood::Carried,
        Mood::Petted,
    ];

    /// Lower-case, for file names, in the order of `ALL`: "sleep", "sit", "blink", "alert",
    /// "refuse", "gulp", "knead-a", "knead-b", "paused", "loaf", "shrug", "sad", "carried", "petted".
    pub fn name(self) -> &'static str {
        match self {
            Mood::Sleep => "sleep",
            Mood::Sit => "sit",
            Mood::Blink => "blink",
            Mood::Alert => "alert",
            Mood::Refuse => "refuse",
            Mood::Gulp => "gulp",
            Mood::KneadA => "knead-a",
            Mood::KneadB => "knead-b",
            Mood::Paused => "paused",
            Mood::Loaf => "loaf",
            Mood::Shrug => "shrug",
            Mood::Sad => "sad",
            Mood::Carried => "carried",
            Mood::Petted => "petted",
        }
    }
}

/// "-63%", "≈0%", a tick, "3", the unpack glyph (an open box with an arrow out of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pill {
    Saved(u8),
    AboutZero,
    Check,
    Count(u16),
    Unpack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    None,
    Warn,
    Error,
    Queue(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Things a pose can carry on top of its mood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extra {
    None,
    /// A small heart above the head (fifth petting stroke).
    Heart,
    /// Asleep against a screen edge: Loaf peeks over that edge of the canvas, ears and eyes only.
    Tuck(Side),
    /// 0..=1 progress of the roll (seven clicks in 2 s); the body turns once about its centre.
    Roll(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub mood: Mood,
    /// -1..=1 per axis; where the eyes point.
    pub look: (f32, f32),
    /// Squash and stretch about the feet; (1, 1) at rest.
    pub scale: (f32, f32),
    /// Radians.
    pub lean: f32,
    /// 0..=1 ring; None = no ring.
    pub progress: Option<f32>,
    /// Ring drawn in the lighter "checking" colour.
    pub verifying: bool,
    pub pill: Option<Pill>,
    pub badge: Badge,
    pub extra: Extra,
}

impl Pose {
    /// The resting pose of a mood: no ring, no pill, no badge, no extra.
    pub fn rest(mood: Mood) -> Pose {
        Pose {
            mood,
            look: (0.0, 0.0),
            scale: (1.0, 1.0),
            lean: 0.0,
            progress: None,
            verifying: false,
            pill: None,
            badge: Badge::None,
            extra: Extra::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    BgraPremul,
    RgbaPremul,
}

/// Margin of the drop halo around everything drawn, in canvas units (8 DIP at the 96 DIP body size).
pub const HALO_UNITS: f32 = 8.0;

/// Renders the widget. `px` is size x size x 4 bytes and is fully overwritten (transparent where
/// nothing is drawn). Detail tier is chosen from `size`.
/// With `halo`, every pixel that would be fully transparent but lies within `HALO_UNITS` of the body
/// outline, the pill, the badge or the ring is written as premultiplied (0, 0, 0, 1): invisible, yet
/// it makes a layered window take mouse input and drops there. Everything further out stays alpha 0,
/// so clicks pass through to whatever is underneath. `hit` returns `Body` inside the halo.
/// While a progress ring is drawn, the whole disc inside the ring belongs to the halo too, so
/// there is no click-through hole between Loaf and the ring.
pub fn draw(px: &mut [u8], size: u32, pose: &Pose, order: Channels, halo: bool) {
    let Some(mut pixmap) = PixmapMut::from_bytes(px, size, size) else {
        return;
    };
    pixmap.data_mut().fill(0);
    let scene = art::widget(pose, size);
    let k = size as f32 / CANVAS_UNITS;
    scene.raster(&mut pixmap, Xf::scale(k, k), order == Channels::BgraPremul);
    if halo {
        mark_halo(px, size, &scene);
    }
}

/// Writes (0, 0, 0, 1) into every transparent pixel whose centre lies inside the halo. The test
/// per pixel is the same float expression `hit` evaluates, so the two agree pixel for pixel.
fn mark_halo(px: &mut [u8], size: u32, scene: &scene::Scene) {
    let sil = scene.silhouette();
    let (sil_y0, sil_y1) = sil.y_bounds();
    if sil_y0 > sil_y1 {
        return;
    }
    let n = size as usize;
    let side = size as f32;
    let unit = |i: usize| ((i as f32 + 0.5) / side) * CANVAS_UNITS;
    // About the first pixel whose centre is at or past `v`; the loops below make it exact.
    let near = |v: f32| ((v * (side / CANVAS_UNITS) + 0.5).max(0.0) as usize).min(n);
    for (py, line) in px.chunks_exact_mut(n * 4).enumerate() {
        let y = unit(py);
        if y < sil_y0 || y > sil_y1 {
            continue;
        }
        let mut mark = |from: usize, to: usize| {
            for p in line[from * 4..to * 4].as_chunks_mut::<4>().0 {
                if p[3] == 0 {
                    *p = [0, 0, 0, 1];
                }
            }
        };
        // One run of pixels already marked on this row, and the interval that made it. The
        // parts of a silhouette overlap many times over; what falls inside the run is skipped.
        let (mut run_lo, mut run_hi) = (0, 0);
        let (mut run_a, mut run_b) = (f32::MAX, f32::MIN);
        sil.row(y, |a, b| {
            if run_a <= a && b <= run_b {
                return (run_a, run_b);
            }
            // The pixels whose centre lies in [a, b] are lo..hi.
            let mut lo = near(a);
            while lo > 0 && unit(lo - 1) >= a {
                lo -= 1;
            }
            while lo < n && unit(lo) < a {
                lo += 1;
            }
            let mut hi = near(b);
            while hi < n && unit(hi) <= b {
                hi += 1;
            }
            while hi > lo && unit(hi - 1) > b {
                hi -= 1;
            }
            if lo < hi {
                if run_lo == run_hi {
                    mark(lo, hi);
                    (run_lo, run_hi, run_a, run_b) = (lo, hi, a, b);
                } else if lo > run_hi || hi < run_lo {
                    mark(lo, hi);
                } else {
                    if lo < run_lo {
                        mark(lo, run_lo);
                    }
                    if hi > run_hi {
                        mark(run_hi, hi);
                    }
                    (run_lo, run_hi) = (run_lo.min(lo), run_hi.max(hi));
                    (run_a, run_b) = (run_a.min(a), run_b.max(b));
                }
            }
            (run_a, run_b)
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Working,
    Done,
    Warn,
    Error,
    Paused,
}

/// Renders a tray icon: straight-alpha RGBA, size x size x 4 bytes, size 16..=256 (the tray uses
/// 16..=64; the 256 px entry of `compurr.ico` is the Idle drawing).
/// `progress` draws the working bar. The loaf pose is used for Done.
pub fn draw_tray(px: &mut [u8], size: u32, state: TrayState, progress: Option<f32>) {
    let Some(mut pixmap) = PixmapMut::from_bytes(px, size, size) else {
        return;
    };
    pixmap.data_mut().fill(0);
    let scene = art::tray(state, progress, size);
    let k = size as f32 / 96.0;
    scene.raster(&mut pixmap, Xf::scale(k, k), false);
    // tiny-skia draws premultiplied; an icon wants straight alpha.
    for p in px.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a == 255 {
            continue;
        }
        if a == 0 {
            *p = [0; 4];
            continue;
        }
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

/// The same drawing as `draw`, as a standalone SVG document `size` px square.
pub fn to_svg(pose: &Pose, size: u32) -> String {
    art::widget(pose, size).svg(size, CANVAS_UNITS)
}

/// The same drawing as `draw_tray`, as SVG.
pub fn tray_svg(state: TrayState, progress: Option<f32>, size: u32) -> String {
    art::tray(state, progress, size).svg(size, 96.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    Body,
    Pill,
}

/// Canvas size whose detail tier `hit` measures against: every canvas the app shows (a 64 DIP body
/// or larger, at 96 DPI or more: 85 px and up) has the full tier.
const HIT_SIZE: u32 = 128;

/// What is under a point. `x`, `y` are 0..=1 across the canvas. It takes no size and answers for
/// the Full detail tier, which every canvas the app creates uses (85 px and up); it agrees with the
/// halo mask of `draw` pixel for pixel there.
pub fn hit(pose: &Pose, x: f32, y: f32) -> Hit {
    if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
        return Hit::Nothing;
    }
    let scene = art::widget(pose, HIT_SIZE);
    hit_scene(&scene, &scene.silhouette(), x * CANVAS_UNITS, y * CANVAS_UNITS)
}

/// `hit` on a scene that is already built; `x`, `y` in canvas units.
fn hit_scene(scene: &scene::Scene, sil: &scene::Silhouette, x: f32, y: f32) -> Hit {
    if let Some((c, hw, hh)) = scene.pill {
        let dx = ((x - c.0).abs() - (hw - hh)).max(0.0);
        if dx.hypot(y - c.1) <= hh {
            return Hit::Pill;
        }
    }
    if sil.contains(x, y) { Hit::Body } else { Hit::Nothing }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// 0..=1 across the canvas.
    PointerMove {
        x: f32,
        y: f32,
    },
    PointerLeave,
    /// A press and release without a drag, on the body.
    Click,
    /// The user started moving the window.
    DragStart,
    DragEnd,
    /// Files (or not) are over the widget.
    DropHover {
        accept: bool,
        count: u32,
        unpack: bool,
    },
    DropLeave,
    Dropped,
    /// `fraction` is None while scanning.
    JobProgress {
        fraction: Option<f32>,
        verifying: bool,
    },
    /// `saved_percent` is None for an extraction.
    JobDone {
        saved_percent: Option<u8>,
        warnings: bool,
    },
    JobFailed,
    JobPaused(bool),
    /// Jobs waiting behind the running one.
    Queue(u8),
    /// The user clicked the result; return to Sit (also from Sleep).
    Acknowledge,
    /// Hidden, locked, display off, full-screen app.
    Suspend(bool),
    /// The window now rests flush against that work-area edge (None: it does not).
    Edge(Option<Side>),
    Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub redraw: bool,
    /// None = no timer.
    pub next_tick_ms: Option<u32>,
    pub tolerance_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// Everything: reaction tweens, blink, knead at 4 pose changes a second.
    Full,
    /// Reaction tweens to the user's own input still play (each at most 300 ms); no ambient
    /// motion: no blink, knead alternates once a second; the ring still moves.
    Reduced,
    /// No tweens at all, no blink, no knead; every change is one instant pose; the ring still moves.
    Minimal,
}

#[cfg(test)]
mod tests;
