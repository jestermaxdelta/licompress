//! Loaf's shapes. Every mood, extra, overlay and tray state is built here, on the 96-unit grid of
//! the masters in docs/plan/NAME.md, from one set of path code.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::glyphs::{self, G};
use crate::scene::{P, Rgb, Scene, Xf};
use crate::{Badge, CANVAS_UNITS, Extra, Mood, Pill, Pose, Side, TrayState};

pub(crate) const INK: Rgb = Rgb(0x14, 0x20, 0x1B);
pub(crate) const PAPER: Rgb = Rgb(0xF3, 0xF6, 0xEE);
const DEW: Rgb = Rgb(0xBD, 0xE8, 0xCF);
const DEW_SHADE: Rgb = Rgb(0x8E, 0xD0, 0xAE);
const DEW_HI: Rgb = Rgb(0xEA, 0xF9, 0xEF);
const CORAL: Rgb = Rgb(0xFF, 0x6B, 0x4A);
const MOSS: Rgb = Rgb(0x1F, 0x7A, 0x54);
const SUN: Rgb = Rgb(0xFF, 0xD1, 0x66);
const BERRY: Rgb = Rgb(0xC2, 0x27, 0x4B);
const ASH: Rgb = Rgb(0xCB, 0xD3, 0xCE);
const ASH_SHADE: Rgb = Rgb(0xA9, 0xB3, 0xAD);
const WHITE: Rgb = Rgb(0xFF, 0xFF, 0xFF);
/// Track of the tray's progress bar: visible on dark and light taskbars.
const TRACK: Rgb = Rgb(0x6B, 0x77, 0x70);

/// Where the 96-unit grid sits inside the 128-unit canvas.
const GRID_AT: P = (16.0, 14.0);
/// Squash, stretch and lean happen about the feet.
const FEET: P = (48.0, 85.0);
/// The roll turns about the middle of the body.
const MIDDLE: P = (48.0, 52.0);
/// Grid row just below the sleeping eyes: the edge of the canvas cuts Loaf here when tucked.
const TUCK_CUT: f32 = 66.0;
/// Below 25 px the cat is drawn 12% larger about its feet, as in the 16 px master.
const TINY_SCALE: f32 = 1.12;

pub(crate) const RING_C: P = (64.0, 62.0);
const RING_R: f32 = 54.0;
/// Width of the ring's ink line.
const RING_INK: f32 = 9.0;
/// The ring's outer edge: the whole disc inside it takes the pointer and drops.
pub(crate) const RING_OUTER: f32 = RING_R + RING_INK / 2.0;
/// Where the packing part of the ring ends and the checking part begins.
const RING_SPLIT: f32 = 0.7;
const PILL_C: P = (64.0, 111.5);
const PILL_H: f32 = 20.0;
const BADGE_C: P = (107.0, 33.0);
const BADGE_R: f32 = 10.5;

/// How much detail a size gets, from the pixel size of the 96-unit grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    /// 24 px and below: one-pixel outline, big eyes, solid nose; no paws, tail or face details.
    Tiny,
    /// 25 to 40 px: paws and tail come back; solid coral nose, one stripe.
    Small,
    /// 41 to 59 px: the whole face; no keyline, no toe ticks.
    Medium,
    /// 60 px and up (every canvas the app shows, 85 px and up): everything, with the paper keyline.
    Full,
}

pub(crate) fn tier(grid_px: f32) -> Tier {
    if grid_px <= 24.0 {
        Tier::Tiny
    } else if grid_px <= 40.0 {
        Tier::Small
    } else if grid_px < 60.0 {
        Tier::Medium
    } else {
        Tier::Full
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Body {
    Sit,
    Loaf,
}

#[derive(Clone, Copy, PartialEq)]
enum Eyes {
    Open,
    Wide,
    Happy,
    Closed,
    Line,
    /// Upper fraction covered by the lid.
    Lidded(f32),
    Squeeze,
    Worried,
}

#[derive(Clone, Copy, PartialEq)]
enum Mouth {
    W,
    Open,
    Flat,
    Frown,
    Wavy,
    Gulp,
}

#[derive(Clone, Copy, PartialEq)]
enum Paws {
    None,
    Down,
    KneadA,
    KneadB,
    Dangle,
    Shrug,
}

#[derive(Clone, Copy, PartialEq)]
enum Tail {
    None,
    Sit,
    Flick,
    Up,
    Low,
    Flat,
    Hang,
    Curl,
}

/// What a mood changes on the cat.
#[derive(Clone, Copy)]
struct Spec {
    body: Body,
    /// Outward turn of the left and right ear (radians) and their height factor.
    ears: (f32, f32, f32),
    eyes: Eyes,
    /// Where the eyes point on their own, before the pose's look.
    gaze: P,
    /// The face moves by this much when the head turns.
    face: P,
    mouth: Mouth,
    paws: Paws,
    tail: Tail,
    blush: f32,
    whiskers: bool,
    ash: bool,
    stretch: P,
    tilt: f32,
}

const SIT: Spec = Spec {
    body: Body::Sit,
    ears: (0.0, 0.0, 1.0),
    eyes: Eyes::Open,
    gaze: (0.0, 0.0),
    face: (0.0, 0.0),
    mouth: Mouth::W,
    paws: Paws::Down,
    tail: Tail::Sit,
    blush: 0.5,
    whiskers: true,
    ash: false,
    stretch: (1.0, 1.0),
    tilt: 0.0,
};

fn spec(mood: Mood) -> Spec {
    match mood {
        Mood::Sit => SIT,
        Mood::Blink => Spec { eyes: Eyes::Line, ..SIT },
        Mood::Sleep => Spec {
            body: Body::Loaf,
            eyes: Eyes::Closed,
            paws: Paws::None,
            tail: Tail::None,
            blush: 0.35,
            ..SIT
        },
        Mood::Loaf => Spec {
            body: Body::Loaf,
            eyes: Eyes::Happy,
            paws: Paws::None,
            tail: Tail::None,
            blush: 0.85,
            ..SIT
        },
        Mood::Alert => Spec {
            ears: (-0.07, -0.07, 1.14),
            eyes: Eyes::Wide,
            mouth: Mouth::Open,
            tail: Tail::Up,
            stretch: (0.95, 1.07),
            ..SIT
        },
        Mood::Refuse => Spec {
            ears: (0.62, 0.62, 0.78),
            eyes: Eyes::Lidded(0.42),
            gaze: (-1.0, 0.2),
            face: (-6.0, 0.5),
            mouth: Mouth::Flat,
            tail: Tail::Low,
            blush: 0.0,
            stretch: (1.0, 0.97),
            tilt: 0.07,
            ..SIT
        },
        Mood::Gulp => Spec {
            ears: (0.2, 0.2, 0.9),
            eyes: Eyes::Squeeze,
            mouth: Mouth::Gulp,
            blush: 0.85,
            stretch: (1.12, 0.86),
            ..SIT
        },
        Mood::KneadA => Spec {
            eyes: Eyes::Happy,
            paws: Paws::KneadA,
            blush: 0.85,
            stretch: (1.04, 0.95),
            ..SIT
        },
        Mood::KneadB => Spec {
            eyes: Eyes::Happy,
            paws: Paws::KneadB,
            tail: Tail::Flick,
            blush: 0.85,
            stretch: (1.0, 1.0),
            ..SIT
        },
        Mood::Paused => {
            Spec { ears: (0.12, 0.12, 0.95), eyes: Eyes::Lidded(0.5), mouth: Mouth::Flat, ..SIT }
        }
        Mood::Shrug => Spec {
            ears: (0.32, 0.04, 0.95),
            gaze: (0.7, -0.6),
            mouth: Mouth::Wavy,
            paws: Paws::Shrug,
            tail: Tail::Low,
            tilt: -0.16,
            ..SIT
        },
        Mood::Sad => Spec {
            ears: (0.78, 0.78, 0.8),
            eyes: Eyes::Worried,
            gaze: (0.0, 0.6),
            mouth: Mouth::Frown,
            tail: Tail::Flat,
            blush: 0.0,
            ash: true,
            stretch: (1.04, 0.94),
            ..SIT
        },
        Mood::Carried => Spec {
            ears: (0.16, 0.16, 1.0),
            eyes: Eyes::Wide,
            gaze: (0.0, 1.0),
            paws: Paws::Dangle,
            tail: Tail::Hang,
            stretch: (0.92, 1.1),
            ..SIT
        },
        Mood::Petted => Spec {
            ears: (0.24, 0.24, 0.94),
            eyes: Eyes::Happy,
            tail: Tail::Curl,
            blush: 0.85,
            stretch: (1.04, 0.95),
            ..SIT
        },
    }
}

/// Pose values the drawing can rely on: finite and in range.
fn clean(pose: &Pose) -> Pose {
    let clamp = |v: f32, lo: f32, hi: f32, def: f32| {
        if v.is_finite() { v.clamp(lo, hi) } else { def }
    };
    Pose {
        look: (clamp(pose.look.0, -1.0, 1.0, 0.0), clamp(pose.look.1, -1.0, 1.0, 0.0)),
        scale: (clamp(pose.scale.0, 0.3, 2.0, 1.0), clamp(pose.scale.1, 0.3, 2.0, 1.0)),
        lean: clamp(pose.lean, -PI, PI, 0.0),
        progress: pose.progress.map(|p| clamp(p, 0.0, 1.0, 0.0)),
        extra: match pose.extra {
            Extra::Roll(t) => Extra::Roll(clamp(t, 0.0, 1.0, 0.0)),
            other => other,
        },
        ..*pose
    }
}

/// The widget: Loaf and everything around it, in canvas units, for a canvas `size` px square.
pub(crate) fn widget(pose: &Pose, size: u32) -> Scene {
    let pose = clean(pose);
    let grid_px = size as f32 * 96.0 / CANVAS_UNITS;
    let tier = tier(grid_px);
    let mut spec = spec(pose.mood);
    // Tucked behind a screen edge: the whiskers would run along the edge.
    spec.whiskers = !matches!(pose.extra, Extra::Tuck(_));
    let mut s = Scene::new();

    if let Some(p) = pose.progress {
        ring(&mut s, p, pose.verifying);
    }

    let layout = match pose.extra {
        Extra::Tuck(side) => {
            let turn = match side {
                Side::Bottom => 0.0,
                Side::Left => FRAC_PI_2,
                Side::Top => PI,
                Side::Right => -FRAC_PI_2,
            };
            let half = CANVAS_UNITS / 2.0;
            Xf::about((half, half), Xf::rotate(turn))
                .then(Xf::translate(GRID_AT.0, CANVAS_UNITS - TUCK_CUT))
        }
        _ => Xf::translate(GRID_AT.0, GRID_AT.1),
    };
    let roll = match pose.extra {
        Extra::Roll(t) => Xf::about(MIDDLE, Xf::rotate(TAU * t)),
        _ => Xf::ID,
    };
    let tiny = if tier == Tier::Tiny {
        Xf::about(FEET, Xf::scale(TINY_SCALE, TINY_SCALE))
    } else {
        Xf::ID
    };
    let xf = layout
        .then(roll)
        .then(Xf::about(FEET, Xf::rotate(pose.lean + spec.tilt)))
        .then(Xf::about(
            FEET,
            Xf::scale(pose.scale.0 * spec.stretch.0, pose.scale.1 * spec.stretch.1),
        ))
        .then(tiny);
    let outline = outline_units(tier, grid_px);
    let first = s.mark();
    cat(&mut s, &spec, tier, outline, pose.look, xf);
    if !matches!(pose.extra, Extra::Tuck(_)) {
        // Tall moods at the smallest sizes would touch the edge: move the cat in.
        s.fit(first, CANVAS_UNITS, 0.5);
    }

    let keyline = tier == Tier::Full;
    let tucked = matches!(pose.extra, Extra::Tuck(_));
    if pose.mood == Mood::Sleep && !tucked {
        zed(&mut s, (104.0, 30.0), keyline);
    }
    if pose.mood == Mood::Loaf {
        sparkle(&mut s, (25.0, 44.0), 8.0, keyline);
        sparkle(&mut s, (106.0, 60.0), 6.0, keyline);
    }
    if pose.extra == Extra::Heart {
        heart(&mut s, (64.0, 12.5), keyline);
    }
    if pose.mood == Mood::Paused {
        // On the ring where the progress stopped, nudged in where the canvas edge is near.
        let turn = pose.progress.unwrap_or(0.0);
        let a = -FRAC_PI_2 + TAU * turn;
        // Disc, keyline and two units of air.
        let reach = PAUSE_R + 3.1 + 2.0;
        let inside = |v: f32| v.clamp(reach, CANVAS_UNITS - reach);
        pause_mark(
            &mut s,
            (inside(RING_C.0 + RING_R * a.cos()), inside(RING_C.1 + RING_R * a.sin())),
            keyline,
        );
    }
    if let Some(pill) = pose.pill {
        pill_shape(&mut s, pill, tier);
    }
    badge(&mut s, pose.badge, BADGE_C, BADGE_R, keyline);
    s
}

/// Width of the ink outline in grid units: 3, or one pixel where that is more.
fn outline_units(tier: Tier, grid_px: f32) -> f32 {
    match tier {
        Tier::Full | Tier::Medium => 3.0,
        Tier::Small => (96.0 / grid_px).max(3.0),
        Tier::Tiny => 96.0 / grid_px / TINY_SCALE,
    }
}

/// A tray icon, in grid units (96 across), for an icon `size` px square.
pub(crate) fn tray(state: TrayState, progress: Option<f32>, size: u32) -> Scene {
    let grid_px = size as f32;
    let tier = tier(grid_px);
    let mood = match state {
        TrayState::Idle | TrayState::Warn => Mood::Sit,
        TrayState::Working => Mood::KneadA,
        TrayState::Done => Mood::Loaf,
        TrayState::Error => Mood::Sad,
        TrayState::Paused => Mood::Paused,
    };
    let mut spec = spec(mood);
    if mood == Mood::Sad {
        // The long sad tail would leave the icon; the badge covers that corner anyway.
        spec.tail = Tail::Sit;
    }
    // The cat fills the square: larger at small sizes (the 16 px master), smaller once the
    // keyline and the tail need room.
    let (k, at, to) = match tier {
        Tier::Tiny => (TINY_SCALE, (48.0, 80.0), (48.0, 88.0)),
        Tier::Small => (1.02, (48.0, 85.0), (46.5, 90.5)),
        Tier::Medium => (0.98, (48.0, 85.0), (46.5, 90.0)),
        Tier::Full => (0.9, (48.0, 85.0), (45.5, 88.5)),
    };
    let xf = Xf::translate(to.0, to.1)
        .then(Xf::scale(k, k))
        .then(Xf::translate(-at.0, -at.1))
        .then(Xf::about(FEET, Xf::rotate(spec.tilt)))
        .then(Xf::about(FEET, Xf::scale(spec.stretch.0, spec.stretch.1)));
    let outline = match tier {
        Tier::Full | Tier::Medium => 3.0,
        _ => 96.0 / grid_px / k,
    }
    .max(if tier == Tier::Small { 3.0 } else { 0.0 });
    let mut s = Scene::new();
    cat(&mut s, &spec, tier, outline, (0.0, 0.0), xf);
    s.fit(0, 96.0, 0.0);

    let px = 96.0 / grid_px;
    let bar = matches!(state, TrayState::Working | TrayState::Paused);
    if let (true, Some(p)) = (bar, progress) {
        // Whole pixels, so the bar stays crisp: a mid-grey track with a Sun fill (Ash when paused).
        let h = (size as f32 / 8.0).round().max(2.0);
        let w = size as f32 - 2.0;
        let fill = (w * p.clamp(0.0, 1.0)).round();
        s.path();
        s.rrect(px, (size as f32 - h) * px, w * px, h * px, 0.0, 0.0);
        s.fill_sil(Xf::ID, TRACK);
        if fill > 0.0 {
            s.path();
            s.rrect(px, (size as f32 - h) * px, fill * px, h * px, 0.0, 0.0);
            s.fill(Xf::ID, if state == TrayState::Paused { ASH } else { SUN });
        }
    }
    let r = if tier == Tier::Tiny { 23.0 } else { 21.0 };
    let ring = px.max(if tier >= Tier::Medium { 3.0 } else { 0.0 });
    let c = 96.0 - r - ring / 2.0;
    let c = if bar && progress.is_some() {
        (c, c - (size as f32 / 8.0).round().max(2.0) * px)
    } else {
        (c, c)
    };
    match state {
        TrayState::Done => tray_badge(&mut s, c, r, ring, MOSS, 'v', PAPER),
        TrayState::Warn => tray_badge(&mut s, c, r, ring, SUN, '!', INK),
        TrayState::Error => tray_badge(&mut s, c, r, ring, BERRY, '!', PAPER),
        TrayState::Paused => {
            disc(&mut s, c, r, PAPER, ring, false);
            pause_bars(&mut s, c, r * 0.95);
        }
        TrayState::Idle | TrayState::Working => {}
    }
    s
}

fn tray_badge(s: &mut Scene, c: P, r: f32, ring: f32, fill: Rgb, glyph: char, ink: Rgb) {
    disc(s, c, r, fill, ring, false);
    text(s, &[glyph], c, r * 1.15, ink);
}

/// The two ears of a body, as triangles (base, apex, base) for the left and the right one.
fn ears(body: Body) -> ([P; 3], [P; 3]) {
    let left = match body {
        Body::Sit => MASTER_LEFT,
        Body::Loaf => [(19.0, 50.0), (21.0, 20.0), (42.0, 35.0)],
    };
    (left, mirror(left))
}

/// The inner ear of the master, which every other ear gets through the same affine map.
const INNER_LEFT: [P; 3] = [(22.0, 34.0), (25.0, 17.0), (37.0, 23.0)];
const MASTER_LEFT: [P; 3] = [(17.0, 42.0), (20.0, 8.0), (45.0, 21.0)];

/// An ear turned outward by `turn` radians about the middle of its base, its apex `k` times as far.
fn turn_ear(t: [P; 3], turn: f32, k: f32) -> [P; 3] {
    let mid = ((t[0].0 + t[2].0) / 2.0, (t[0].1 + t[2].1) / 2.0);
    let apex = (mid.0 + (t[1].0 - mid.0) * k, mid.1 + (t[1].1 - mid.1) * k);
    let r = Xf::about(mid, Xf::rotate(turn));
    [r.apply(t[0]), r.apply(apex), r.apply(t[2])]
}

/// The affine map that takes triangle `a` onto triangle `b`.
fn tri_map(a: [P; 3], b: [P; 3]) -> Xf {
    let (u, v) = ((a[1].0 - a[0].0, a[1].1 - a[0].1), (a[2].0 - a[0].0, a[2].1 - a[0].1));
    let (uu, vv) = ((b[1].0 - b[0].0, b[1].1 - b[0].1), (b[2].0 - b[0].0, b[2].1 - b[0].1));
    let det = u.0 * v.1 - v.0 * u.1;
    // Inverse of [u v], then [uu vv] times it.
    let (i00, i01, i10, i11) = (v.1 / det, -v.0 / det, -u.1 / det, u.0 / det);
    let linear = Xf::linear(
        uu.0 * i00 + vv.0 * i10,
        uu.1 * i00 + vv.1 * i10,
        uu.0 * i01 + vv.0 * i11,
        uu.1 * i01 + vv.1 * i11,
    );
    Xf::translate(b[0].0, b[0].1).then(linear).then(Xf::translate(-a[0].0, -a[0].1))
}

fn mirror(p: [P; 3]) -> [P; 3] {
    p.map(|(x, y)| (96.0 - x, y))
}

#[derive(Clone, Copy)]
struct PawAt {
    x: f32,
    top: f32,
    w: f32,
    h: f32,
    /// Drawn over the body instead of behind it.
    front: bool,
}

const fn paw(x: f32, top: f32, h: f32, front: bool) -> PawAt {
    PawAt { x, top, w: 15.0, h, front }
}

const PAWS_DOWN: [PawAt; 2] = [paw(33.5, 70.0, 15.0, false), paw(62.5, 70.0, 15.0, false)];
const PAWS_KNEAD_A: [PawAt; 2] = [paw(35.0, 61.0, 15.0, true), paw(62.5, 70.0, 15.0, false)];
const PAWS_KNEAD_B: [PawAt; 2] = [paw(33.5, 70.0, 15.0, false), paw(61.0, 61.0, 15.0, true)];
const PAWS_DANGLE: [PawAt; 2] = [paw(34.5, 70.0, 21.0, false), paw(61.5, 70.0, 21.0, false)];
/// Feet down and both front paws held out at the sides.
const PAWS_SHRUG: [PawAt; 4] = [
    paw(33.5, 70.0, 15.0, false),
    paw(62.5, 70.0, 15.0, false),
    PawAt { w: 14.0, ..paw(12.0, 62.0, 12.0, true) },
    PawAt { w: 14.0, ..paw(84.0, 62.0, 12.0, true) },
];

fn paws(p: Paws) -> &'static [PawAt] {
    match p {
        Paws::None | Paws::Down => &PAWS_DOWN,
        Paws::KneadA => &PAWS_KNEAD_A,
        Paws::KneadB => &PAWS_KNEAD_B,
        Paws::Dangle => &PAWS_DANGLE,
        Paws::Shrug => &PAWS_SHRUG,
    }
}

fn tail_path(s: &mut Scene, t: Tail) -> bool {
    let c: [f32; 8] = match t {
        Tail::None => return false,
        Tail::Sit => [76.0, 70.0, 93.0, 72.0, 95.0, 52.0, 85.0, 47.0],
        Tail::Flick => [76.0, 70.0, 93.0, 71.0, 98.0, 56.0, 91.0, 50.0],
        Tail::Up => [76.0, 70.0, 94.0, 69.0, 95.0, 44.0, 86.0, 33.0],
        Tail::Low => [74.0, 74.0, 84.0, 80.0, 92.0, 80.0, 98.0, 75.0],
        Tail::Flat => [72.0, 76.0, 82.0, 82.0, 91.0, 83.0, 98.0, 80.0],
        Tail::Hang => [70.0, 72.0, 80.0, 78.0, 82.0, 88.0, 78.0, 96.0],
        Tail::Curl => [76.0, 70.0, 95.0, 70.0, 98.0, 44.0, 87.0, 37.0],
    };
    s.path();
    s.m(c[0], c[1]);
    s.c(c[2], c[3], c[4], c[5], c[6], c[7]);
    true
}

fn add_body(s: &mut Scene, body: Body) {
    match body {
        Body::Sit => {
            s.m(14.0, 54.0);
            s.c(14.0, 32.0, 28.0, 18.0, 48.0, 18.0);
            s.c(68.0, 18.0, 82.0, 32.0, 82.0, 54.0);
            s.c(82.0, 70.0, 72.0, 78.0, 48.0, 78.0);
            s.c(24.0, 78.0, 14.0, 70.0, 14.0, 54.0);
            s.z();
        }
        Body::Loaf => s.rrect(16.0, 34.0, 64.0, 46.0, 22.0, 20.0),
    }
}

/// Loaf on the grid. `xf` maps the grid onto the scene; `outline` is the ink width in grid units.
fn cat(s: &mut Scene, spec: &Spec, tier: Tier, outline: f32, look: P, xf: Xf) {
    let full = tier == Tier::Full;
    let detailed = tier >= Tier::Medium;
    let limbs = tier >= Tier::Small;
    let (body_fill, shade, muzzle) =
        if spec.ash { (ASH, ASH_SHADE, PAPER) } else { (DEW, DEW_SHADE, DEW_HI) };
    let (left, right) = ears(spec.body);
    let left = turn_ear(left, -spec.ears.0, spec.ears.2);
    let right = turn_ear(right, spec.ears.1, spec.ears.2);
    let paw_set = if spec.body == Body::Loaf || !limbs { None } else { Some(paws(spec.paws)) };
    let paw_path = |s: &mut Scene, p: &PawAt| {
        let r = p.w.min(p.h) / 2.0;
        s.rrect(p.x - p.w / 2.0, p.top, p.w, p.h, r, r);
    };
    let tail = if limbs { spec.tail } else { Tail::None };

    // Sticker keyline: everything again in paper, wider, behind.
    if full {
        s.path();
        s.poly(&left);
        s.poly(&right);
        add_body(s, spec.body);
        if let Some(set) = paw_set {
            for p in set {
                paw_path(s, p);
            }
        }
        s.fill_sil(xf, PAPER);
        s.stroke_sil(xf, PAPER, 8.0);
    }

    if tail_path(s, tail) {
        if full {
            s.stroke_sil(xf, PAPER, 16.0);
        }
        s.stroke_if(xf, INK, 11.0, !full);
        s.stroke(xf, shade, 5.0);
    }

    s.path();
    s.poly(&left);
    s.poly(&right);
    s.fill_if(xf, body_fill, !full);
    s.stroke_if(xf, INK, outline, !full);

    if let Some(set) = paw_set {
        for p in set.iter().filter(|p| !p.front) {
            s.path();
            paw_path(s, p);
            s.fill_if(xf, shade, !full);
            s.stroke_if(xf, INK, outline, !full);
        }
    }

    s.path();
    add_body(s, spec.body);
    s.fill_if(xf, body_fill, !full);
    s.stroke_if(xf, INK, outline, !full);

    if detailed {
        let inner = |t: [P; 3], master: [P; 3], inner: [P; 3]| {
            let m = tri_map(master, t);
            inner.map(|p| m.apply(p))
        };
        s.path();
        s.poly(&inner(left, MASTER_LEFT, INNER_LEFT));
        s.poly(&inner(right, mirror(MASTER_LEFT), mirror(INNER_LEFT)));
        s.fill(xf, shade);
    }

    let dy = if spec.body == Body::Loaf { 9.0 } else { 0.0 };
    // Forehead stripes.
    if tier >= Tier::Small {
        let top = if spec.body == Body::Loaf { 37.5 } else { 22.0 };
        s.path();
        s.m(48.0, top);
        s.l(48.0, top + 8.0 - dy * 0.1);
        if detailed {
            for x in [41.0, 55.0] {
                s.m(x, top + 1.5);
                s.l(x, top + 7.0 - dy * 0.1);
            }
        }
        s.stroke(xf, shade, if detailed { 2.6 } else { 3.6 });
    }

    let face = Xf::translate(spec.face.0, spec.face.1 + dy);
    let gaze = ((look.0 + spec.gaze.0).clamp(-1.0, 1.0), (look.1 + spec.gaze.1).clamp(-1.0, 1.0));
    let eyes_xf = xf.then(face).then(Xf::translate(gaze.0 * 3.0, gaze.1 * 2.5));
    let snout_xf = xf.then(face).then(Xf::translate(gaze.0 * 1.8, gaze.1 * 1.5));

    if detailed && spec.blush > 0.0 {
        s.path();
        s.ellipse(24.0, 60.0, 5.2, 3.2);
        s.ellipse(72.0, 60.0, 5.2, 3.2);
        s.fill_alpha(xf.then(face), CORAL, spec.blush);
    }

    if detailed {
        s.path();
        s.ellipse(48.0, 62.0, 8.0, 5.6);
        s.fill(snout_xf, muzzle);
    }

    eyes(s, spec.eyes, tier, outline, eyes_xf);

    if detailed {
        s.path();
        s.poly(&[(44.6, 57.6), (51.4, 57.6), (48.0, 61.6)]);
        s.fill(snout_xf, CORAL);
        s.stroke(snout_xf, INK, 1.6);
        mouth(s, spec.mouth, snout_xf);
        if spec.whiskers {
            s.path();
            for (a, b) in [((21.0, 57.0), (8.0, 55.0)), ((21.0, 61.5), (8.0, 63.5))] {
                s.m(a.0, a.1);
                s.l(b.0, b.1);
                s.m(96.0 - a.0, a.1);
                s.l(96.0 - b.0, b.1);
            }
            s.stroke_sil(xf.then(face), INK, 1.4);
        }
    } else {
        s.path();
        s.ellipse(48.0, 62.0, 5.0, 4.4);
        s.fill(snout_xf, CORAL);
    }

    if let Some(set) = paw_set {
        for p in set.iter().filter(|p| p.front) {
            s.path();
            paw_path(s, p);
            s.fill_if(xf, shade, !full);
            s.stroke_if(xf, INK, outline, !full);
        }
        if full {
            s.path();
            for p in set {
                let bottom = p.top + p.h;
                for dx in [-2.5, 2.5] {
                    s.m(p.x + dx, bottom - 1.8);
                    s.l(p.x + dx, bottom - 5.0);
                }
            }
            s.stroke(xf, INK, 1.6);
        }
    }

    if spec.eyes == Eyes::Worried && detailed {
        s.path();
        s.m(28.5, 42.0);
        s.l(37.5, 38.5);
        s.m(67.5, 42.0);
        s.l(58.5, 38.5);
        s.stroke(xf.then(face), INK, 2.2);
    }
}

fn eyes(s: &mut Scene, eyes: Eyes, tier: Tier, outline: f32, xf: Xf) {
    let tiny = tier == Tier::Tiny;
    let (lx, rx) = if tiny { (32.0, 64.0) } else { (34.0, 62.0) };
    let cy = 51.0;
    let detailed = tier >= Tier::Medium;
    let line = if tiny {
        outline
    } else if detailed {
        2.6
    } else {
        outline.max(3.0)
    };
    let half = if tiny { 6.0 } else { 4.6 };
    let (erx, ery) = match (tiny, tier) {
        (true, _) => (6.0, 7.0),
        (_, Tier::Small) => (4.9, 6.0),
        _ => (4.4, 5.4),
    };
    match eyes {
        Eyes::Open | Eyes::Wide | Eyes::Worried => {
            let (w, h) = match eyes {
                Eyes::Wide => (erx * 1.18, ery * 1.16),
                Eyes::Worried => (erx * 0.95, ery * 0.92),
                _ => (erx, ery),
            };
            s.path();
            s.ellipse(lx, cy, w, h);
            s.ellipse(rx, cy, w, h);
            s.fill(xf, INK);
            if detailed {
                let r = if eyes == Eyes::Wide { 1.8 } else { 1.5 };
                s.path();
                s.ellipse(lx - 1.4, cy - 2.0, r, r);
                s.ellipse(rx - 1.4, cy - 2.0, r, r);
                if eyes == Eyes::Wide {
                    s.ellipse(lx + 1.8, cy + 2.2, 0.9, 0.9);
                    s.ellipse(rx + 1.8, cy + 2.2, 0.9, 0.9);
                }
                s.fill(xf, WHITE);
            }
        }
        Eyes::Happy | Eyes::Closed | Eyes::Line => {
            s.path();
            for x in [lx, rx] {
                match eyes {
                    Eyes::Happy => {
                        s.m(x - half, cy + 1.6);
                        s.q(x, cy - half * 0.95, x + half, cy + 1.6);
                    }
                    Eyes::Closed => {
                        s.m(x - half, cy - 0.6);
                        s.q(x, cy + half * 0.85, x + half, cy - 0.6);
                    }
                    _ => {
                        s.m(x - half, cy + 0.5);
                        s.l(x + half, cy + 0.5);
                    }
                }
            }
            s.stroke(xf, INK, line);
        }
        Eyes::Lidded(lid) => {
            // The part of the eye below the lid, then the lid itself.
            let y = -1.0 + 2.0 * lid;
            let a0 = y.clamp(-1.0, 1.0).asin();
            s.path();
            for x in [lx, rx] {
                s.arc((x, cy), (erx, ery), a0, PI - a0, true);
                s.z();
            }
            s.fill(xf, INK);
            let ly = cy + ery * y;
            let w = erx * a0.cos() + 1.2;
            s.path();
            for x in [lx, rx] {
                s.m(x - w, ly);
                s.l(x + w, ly);
            }
            s.stroke(xf, INK, if detailed { 1.8 } else { line });
        }
        Eyes::Squeeze => {
            s.path();
            s.m(lx - 3.6, cy - 4.2);
            s.l(lx + 3.4, cy);
            s.l(lx - 3.6, cy + 4.2);
            s.m(rx + 3.6, cy - 4.2);
            s.l(rx - 3.4, cy);
            s.l(rx + 3.6, cy + 4.2);
            s.stroke(xf, INK, line);
        }
    }
}

fn mouth(s: &mut Scene, mouth: Mouth, xf: Xf) {
    s.path();
    match mouth {
        Mouth::W => {
            s.m(43.6, 63.6);
            s.q(45.8, 66.4, 48.0, 63.6);
            s.q(50.2, 66.4, 52.4, 63.6);
        }
        Mouth::Flat => {
            s.m(45.0, 64.6);
            s.l(51.0, 64.6);
        }
        Mouth::Frown => {
            s.m(44.6, 66.2);
            s.q(48.0, 62.8, 51.4, 66.2);
        }
        Mouth::Wavy => {
            s.m(43.8, 64.6);
            s.q(45.9, 62.8, 48.0, 64.6);
            s.q(50.1, 66.4, 52.2, 64.6);
        }
        Mouth::Open | Mouth::Gulp => {
            let (rx, ry, cy) =
                if mouth == Mouth::Gulp { (4.2, 3.9, 66.4) } else { (2.6, 2.9, 65.8) };
            s.ellipse(48.0, cy, rx, ry);
            s.fill(xf, INK);
            s.path();
            s.ellipse(48.0, cy + ry * 0.45, rx * 0.58, ry * 0.4);
            s.fill(xf, CORAL);
            return;
        }
    }
    s.stroke(xf, INK, 1.7);
}

fn ring(s: &mut Scene, p: f32, verifying: bool) {
    s.path();
    s.ellipse(RING_C.0, RING_C.1, RING_R, RING_R);
    // The disc inside the ring belongs to the silhouette, so the ring's own line need not.
    s.disc = Some((RING_C, RING_OUTER));
    s.stroke(Xf::ID, INK, RING_INK);
    s.stroke(Xf::ID, PAPER, 6.0);
    let start = -FRAC_PI_2;
    let packed = if verifying { p.min(RING_SPLIT) } else { p };
    if packed > 0.002 {
        s.path();
        s.arc(RING_C, (RING_R, RING_R), start, start + TAU * packed, true);
        s.stroke(Xf::ID, MOSS, 6.0);
    }
    if verifying && p > RING_SPLIT + 0.002 {
        s.path();
        s.arc(RING_C, (RING_R, RING_R), start + TAU * RING_SPLIT, start + TAU * p, true);
        s.stroke(Xf::ID, DEW_SHADE, 6.0);
    }
}

/// A filled circle with an ink ring (and the paper keyline behind it at full detail).
fn disc(s: &mut Scene, c: P, r: f32, fill: Rgb, ring: f32, keyline: bool) {
    s.path();
    s.ellipse(c.0, c.1, r, r);
    sticker(s, Xf::ID, fill, ring, 4.0, keyline);
}

fn pause_bars(s: &mut Scene, c: P, r: f32) {
    s.path();
    let (w, h) = (r * 0.26, r * 0.95);
    for dx in [-r * 0.27, r * 0.27] {
        s.rrect(c.0 + dx - w / 2.0, c.1 - h / 2.0, w, h, w * 0.3, w * 0.3);
    }
    s.fill(Xf::ID, INK);
}

const PAUSE_R: f32 = 8.5;

fn pause_mark(s: &mut Scene, c: P, keyline: bool) {
    disc(s, c, PAUSE_R, PAPER, 2.2, keyline);
    pause_bars(s, c, PAUSE_R);
}

/// Glyphs centred on `c`, cap height `cap`.
fn text(s: &mut Scene, chars: &[char], c: P, cap: f32, rgb: Rgb) {
    let k = cap / glyphs::CAP_HEIGHT;
    let advance = glyphs::ADVANCE * k;
    let width = advance * chars.len() as f32;
    for (i, &ch) in chars.iter().enumerate() {
        let xf = Xf::translate(c.0 - width / 2.0 + advance * i as f32, c.1 + cap / 2.0)
            .then(Xf::scale(k, -k));
        s.path();
        for g in glyphs::outline(ch) {
            match *g {
                G::M(x, y) => s.m(x, y),
                G::L(x, y) => s.l(x, y),
                G::Q(x1, y1, x, y) => s.q(x1, y1, x, y),
                G::Z => s.z(),
            }
        }
        s.fill(xf, rgb);
    }
}

/// Up to five decimal glyphs for `n`, written into the start of `out`.
fn digits(n: u32, out: &mut [char]) -> usize {
    let mut v = n.min(99_999);
    let mut len = 0;
    loop {
        out[len] = char::from(b'0' + (v % 10) as u8);
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out[..len].reverse();
    len
}

fn pill_shape(s: &mut Scene, pill: Pill, tier: Tier) {
    let keyline = tier == Tier::Full;
    // The unpack glyph has no room in a pill a few pixels high: up to 53 px it gets a larger pill
    // and a blockier glyph, laid out on a grid of 4 units (whole pixels at 32 px).
    let small = pill == Pill::Unpack && tier <= Tier::Small;
    let mut chars = ['0'; 8];
    let n = match pill {
        Pill::Saved(p) => {
            chars[0] = '-';
            let k = digits(u32::from(p), &mut chars[1..]);
            chars[k + 1] = '%';
            k + 2
        }
        Pill::AboutZero => {
            chars[..3].copy_from_slice(&['~', '0', '%']);
            3
        }
        Pill::Check => {
            chars[0] = 'v';
            1
        }
        Pill::Count(c) => digits(u32::from(c), &mut chars),
        Pill::Unpack => {
            chars[0] = if small { 'U' } else { 'u' };
            1
        }
    };
    // Centre, width, height, cap height of the glyphs, ink width.
    let (c, w, h, cap, ink) = match pill {
        Pill::Unpack if small => ((64.0, 106.0), 36.0, 32.0, 20.0, 4.0),
        Pill::Unpack => (PILL_C, 28.0, PILL_H, 13.0, 2.5),
        _ => {
            let advance = glyphs::ADVANCE * 10.5 / glyphs::CAP_HEIGHT;
            let w = (advance * n as f32 + 13.0).max(PILL_H + 4.0);
            (PILL_C, w, PILL_H, 10.5, 2.5)
        }
    };
    s.path();
    s.rrect(c.0 - w / 2.0, c.1 - h / 2.0, w, h, h / 2.0, h / 2.0);
    sticker(s, Xf::ID, PAPER, ink, 4.0, keyline);
    let tint = if matches!(pill, Pill::Check) { MOSS } else { INK };
    text(s, &chars[..n], c, cap, tint);
    s.pill = Some((c, (w + ink) / 2.0, (h + ink) / 2.0));
}

fn badge(s: &mut Scene, badge: Badge, c: P, r: f32, keyline: bool) {
    let (fill, ink) = match badge {
        Badge::None => return,
        Badge::Warn => (SUN, INK),
        Badge::Error => (BERRY, PAPER),
        Badge::Queue(_) => (PAPER, INK),
    };
    disc(s, c, r, fill, 2.5, keyline);
    match badge {
        Badge::Queue(n) => {
            let mut d = ['0'; 5];
            if n > 9 {
                text(s, &['9', '+'], c, 9.0, ink);
            } else {
                let k = digits(u32::from(n), &mut d);
                text(s, &d[..k], c, 11.0, ink);
            }
        }
        _ => text(s, &['!'], c, 12.0, ink),
    }
}

fn heart(s: &mut Scene, c: P, keyline: bool) {
    let xf = Xf::translate(c.0, c.1);
    s.path();
    s.m(0.0, 6.0);
    s.c(-1.4, 4.4, -7.4, 1.6, -7.4, -2.4);
    s.c(-7.4, -5.6, -5.0, -7.2, -2.8, -7.2);
    s.c(-1.3, -7.2, -0.3, -6.4, 0.0, -5.2);
    s.c(0.3, -6.4, 1.3, -7.2, 2.8, -7.2);
    s.c(5.0, -7.2, 7.4, -5.6, 7.4, -2.4);
    s.c(7.4, 1.6, 1.4, 4.4, 0.0, 6.0);
    s.z();
    sticker(s, xf, CORAL, 2.2, 4.5, keyline);
}

fn sparkle(s: &mut Scene, c: P, r: f32, keyline: bool) {
    s.path();
    let inner = r * 0.3;
    for i in 0..4 {
        let a = -FRAC_PI_2 + FRAC_PI_2 * i as f32;
        let (o, n) = (
            (c.0 + r * a.cos(), c.1 + r * a.sin()),
            (c.0 + inner * (a + FRAC_PI_2 / 2.0).cos(), c.1 + inner * (a + FRAC_PI_2 / 2.0).sin()),
        );
        if i == 0 {
            s.m(o.0, o.1);
        } else {
            s.l(o.0, o.1);
        }
        s.l(n.0, n.1);
    }
    s.z();
    sticker(s, Xf::ID, SUN, 1.8, 4.5, keyline);
}

/// Fill with an ink outline and, at full detail, a paper keyline behind.
fn sticker(s: &mut Scene, xf: Xf, fill: Rgb, ink: f32, keyline_pad: f32, keyline: bool) {
    if keyline {
        s.stroke_sil(xf, PAPER, ink + keyline_pad);
    }
    s.fill_sil(xf, fill);
    s.stroke_if(xf, INK, ink, !keyline);
}

fn zed(s: &mut Scene, c: P, keyline: bool) {
    let xf = Xf::translate(c.0, c.1).then(Xf::rotate(-0.12));
    s.path();
    s.m(-5.0, -5.5);
    s.l(5.0, -5.5);
    s.l(-5.0, 5.5);
    s.l(5.0, 5.5);
    if keyline {
        s.stroke_sil(xf, PAPER, 8.0);
    }
    s.stroke_if(xf, INK, 3.2, !keyline);
}
