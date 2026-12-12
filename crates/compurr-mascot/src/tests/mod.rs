//! Drawing, halo, hit, SVG and golden tests. The state machine is tested in `anim/tests.rs`.

use super::*;
use crate::scene::Scene;

/// Sizes the sheet writes.
const SHEET_SIZES: [u32; 9] = [16, 20, 24, 32, 48, 64, 96, 128, 192];
/// Canvases the app shows: 64, 96 and 128 DIP bodies at 100, 125, 150, 175 and 200 % scale.
const APP_SIZES: [u32; 12] = [85, 107, 128, 149, 160, 171, 192, 213, 224, 256, 299, 341];
const TRAY_SIZES: [u32; 7] = [16, 20, 24, 32, 40, 48, 64];
const TRAY_STATES: [TrayState; 6] = [
    TrayState::Idle,
    TrayState::Working,
    TrayState::Done,
    TrayState::Warn,
    TrayState::Error,
    TrayState::Paused,
];

#[test]
fn canvas_px_matches_contract() {
    assert_eq!(canvas_px(96, 96), 128);
    assert_eq!(canvas_px(128, 96), 171);
    assert_eq!(canvas_px(128, 192), 341);
    assert_eq!(canvas_px(64, 144), 128);
    assert_eq!(canvas_px(64, 96), 85);
    for body in [64, 96, 128] {
        for dpi in [96, 120, 144, 168, 192] {
            assert!(APP_SIZES.contains(&canvas_px(body, dpi)), "{body} {dpi}");
        }
    }
}

#[test]
fn mood_names_in_contract_order() {
    let names = [
        "sleep", "sit", "blink", "alert", "refuse", "gulp", "knead-a", "knead-b", "paused", "loaf",
        "shrug", "sad", "carried", "petted",
    ];
    assert_eq!(Mood::ALL.map(Mood::name), names);
    assert_eq!(Mood::ALL[0], Mood::Sleep);
    assert_eq!(Mood::ALL[13], Mood::Petted);
}

fn with(mood: Mood, f: impl FnOnce(&mut Pose)) -> Pose {
    let mut pose = Pose::rest(mood);
    f(&mut pose);
    pose
}

/// Every mood and extra, alone and with everything around it.
fn poses() -> Vec<Pose> {
    let mut v: Vec<Pose> = Mood::ALL.iter().map(|&m| Pose::rest(m)).collect();
    for mood in Mood::ALL {
        v.push(with(mood, |p| {
            p.progress = Some(0.42);
            p.pill = Some(Pill::Saved(63));
            p.badge = Badge::Queue(12);
            p.look = (1.0, -1.0);
        }));
    }
    v.push(with(Mood::Petted, |p| p.extra = Extra::Heart));
    for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
        v.push(with(Mood::Sleep, |p| p.extra = Extra::Tuck(side)));
    }
    for t in [0.0, 0.125, 0.25, 0.5, 0.75, 1.0] {
        v.push(with(Mood::Petted, |p| p.extra = Extra::Roll(t)));
    }
    v.push(with(Mood::Shrug, |p| p.pill = Some(Pill::AboutZero)));
    v.push(with(Mood::Loaf, |p| {
        p.pill = Some(Pill::Check);
        p.badge = Badge::Warn;
    }));
    v.push(with(Mood::Alert, |p| p.pill = Some(Pill::Count(u16::MAX))));
    v.push(with(Mood::Alert, |p| p.pill = Some(Pill::Unpack)));
    v.push(with(Mood::Loaf, |p| p.pill = Some(Pill::Unpack)));
    v.push(with(Mood::Sad, |p| p.badge = Badge::Error));
    v.push(with(Mood::KneadB, |p| {
        p.progress = Some(0.85);
        p.verifying = true;
        p.badge = Badge::Queue(3);
    }));
    v.push(with(Mood::Paused, |p| p.progress = Some(1.0)));
    v.push(with(Mood::KneadA, |p| p.progress = Some(0.0)));
    v
}

fn render(pose: &Pose, size: u32, halo: bool) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    draw(&mut px, size, pose, Channels::RgbaPremul, halo);
    px
}

fn assert_inside(scene: &Scene, pose: &Pose, what: &str) {
    let (x0, y0, x1, y1) = scene.bounds(0);
    let tuck = match pose.extra {
        Extra::Tuck(side) => Some(side),
        _ => None,
    };
    let ok = (x0 >= 0.0 || tuck == Some(Side::Left))
        && (x1 <= CANVAS_UNITS || tuck == Some(Side::Right))
        && (y0 >= 0.0 || tuck == Some(Side::Top))
        && (y1 <= CANVAS_UNITS || tuck == Some(Side::Bottom));
    assert!(ok, "{what}: {pose:?} reaches {x0} {y0} {x1} {y1}");
}

#[test]
fn every_pose_draws_inside_the_canvas() {
    for pose in poses() {
        for size in SHEET_SIZES.into_iter().chain(APP_SIZES) {
            let px = render(&pose, size, false);
            let n = size as usize;
            let mut opaque = 0;
            for p in px.as_chunks::<4>().0 {
                assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "not premultiplied");
                opaque += usize::from(p[3] == 255);
            }
            assert!(opaque > n * n / 50, "{pose:?} at {size}: almost empty");
            assert_inside(&art::widget(&pose, size), &pose, &format!("{size} px"));
            if size >= 64 {
                let a = |x: usize, y: usize| px[(y * n + x) * 4 + 3];
                let edge = |side: Side| match side {
                    Side::Left => (0..n).all(|y| a(0, y) == 0),
                    Side::Right => (0..n).all(|y| a(n - 1, y) == 0),
                    Side::Top => (0..n).all(|x| a(x, 0) == 0),
                    Side::Bottom => (0..n).all(|x| a(x, n - 1) == 0),
                };
                for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
                    if pose.extra == Extra::Tuck(side) {
                        assert!(!edge(side), "{pose:?}: the tuck must reach its edge");
                    } else {
                        assert!(edge(side), "{pose:?} at {size}: drawn on the {side:?} edge");
                    }
                }
            }
        }
    }
}

/// Every pose the state machine produces during a run of interactions stays inside the canvas.
#[test]
fn animated_poses_stay_inside() {
    for motion in [Motion::Full, Motion::Reduced, Motion::Minimal] {
        let mut anim = Anim::new(motion, 3);
        let mut now = 1_000;
        let script = [
            Input::Tick,
            Input::Click,
            Input::DragStart,
            Input::DragEnd,
            Input::DropHover { accept: true, count: 12_345, unpack: false },
            Input::DropHover { accept: false, count: 0, unpack: false },
            Input::Dropped,
            Input::JobProgress { fraction: Some(0.4), verifying: false },
            Input::Queue(200),
            Input::Click,
            Input::JobPaused(true),
            Input::JobPaused(false),
            Input::JobDone { saved_percent: Some(100), warnings: true },
            Input::Click,
            Input::Click,
            Input::Click,
            Input::Click,
            Input::Click,
            Input::Click,
            Input::Click,
            Input::JobFailed,
            Input::Edge(Some(Side::Left)),
        ];
        for input in script {
            anim.input(input, now);
            for _ in 0..80 {
                let pose = anim.pose(now);
                assert_inside(&art::widget(&pose, 171), &pose, "animated");
                now += 4;
                if now % 16 == 0 {
                    anim.input(Input::Tick, now);
                }
            }
        }
    }
}

#[test]
fn bgra_is_rgba_with_red_and_blue_swapped() {
    for pose in poses().iter().take(20) {
        let rgba = render(pose, 96, true);
        let mut bgra = vec![0u8; rgba.len()];
        draw(&mut bgra, 96, pose, Channels::BgraPremul, true);
        for (a, b) in rgba.as_chunks::<4>().0.iter().zip(bgra.as_chunks::<4>().0) {
            assert_eq!([a[2], a[1], a[0], a[3]], *b);
        }
    }
}

#[test]
fn draw_overwrites_the_whole_buffer() {
    let mut px = vec![0xAB; 96 * 96 * 4];
    draw(&mut px, 96, &Pose::rest(Mood::Sit), Channels::RgbaPremul, false);
    assert_eq!(px, render(&Pose::rest(Mood::Sit), 96, false));
}

#[test]
fn odd_values_do_not_break_drawing() {
    let odd = [f32::NAN, f32::INFINITY, -f32::INFINITY, 1e9, -1e9];
    for v in odd {
        let pose = with(Mood::Carried, |p| {
            p.look = (v, v);
            p.scale = (v, v);
            p.lean = v;
            p.progress = Some(v);
            p.extra = Extra::Roll(v);
        });
        let px = render(&pose, 128, true);
        assert!(px.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
        let _ = to_svg(&pose, 64);
        let _ = hit(&pose, v, 0.5);
    }
    // Wrong buffer sizes are ignored, not a panic.
    let mut small = vec![0u8; 10];
    draw(&mut small, 96, &Pose::rest(Mood::Sit), Channels::RgbaPremul, true);
    draw_tray(&mut small, 16, TrayState::Idle, None);
}

/// The halo: alpha 0 at the corners, alpha >= 1 within 8 units of everything drawn, exactly
/// (0, 0, 0, 1) where it adds anything, and `hit` agreeing with it pixel for pixel.
#[test]
fn halo_covers_the_drawing_and_hit_agrees() {
    let poses = [
        Pose::rest(Mood::Sit),
        Pose::rest(Mood::Sleep),
        with(Mood::Alert, |p| p.pill = Some(Pill::Count(7))),
        with(Mood::KneadA, |p| {
            p.progress = Some(0.6);
            p.badge = Badge::Queue(2);
        }),
        with(Mood::Loaf, |p| {
            p.pill = Some(Pill::Saved(63));
            p.badge = Badge::Warn;
        }),
        with(Mood::Petted, |p| p.extra = Extra::Heart),
        with(Mood::Petted, |p| p.extra = Extra::Roll(0.3)),
        with(Mood::Sleep, |p| p.extra = Extra::Tuck(Side::Right)),
        with(Mood::Carried, |p| p.scale = (0.94, 1.08)),
        with(Mood::Shrug, |p| p.pill = Some(Pill::AboutZero)),
        with(Mood::Alert, |p| p.pill = Some(Pill::Unpack)),
        with(Mood::KneadB, |p| {
            p.progress = Some(0.85);
            p.verifying = true;
            p.pill = Some(Pill::Saved(100));
        }),
        with(Mood::Paused, |p| p.progress = Some(0.42)),
    ];
    for pose in &poses {
        for size in APP_SIZES {
            check_halo(pose, size);
        }
    }
}

/// Poses that carry a progress ring.
fn ring_poses() -> [Pose; 5] {
    [
        with(Mood::KneadA, |p| p.progress = Some(0.0)),
        with(Mood::KneadB, |p| {
            p.progress = Some(0.85);
            p.verifying = true;
            p.badge = Badge::Queue(3);
        }),
        with(Mood::Gulp, |p| {
            p.progress = Some(0.3);
            p.scale = (0.96, 1.07);
        }),
        with(Mood::Paused, |p| p.progress = Some(0.42)),
        with(Mood::Alert, |p| {
            p.progress = Some(1.0);
            p.pill = Some(Pill::Unpack);
        }),
    ]
}

/// While a ring is drawn, the whole disc inside it takes the pointer and drops: no pixel of the
/// disc is a click-through hole, in the mask or in `hit`.
#[test]
fn the_ring_disc_has_no_click_through_hole() {
    for pose in &ring_poses() {
        for size in APP_SIZES {
            let n = size as usize;
            let halo = render(pose, size, true);
            let scene = art::widget(pose, size);
            let sil = scene.silhouette();
            let centre = |i: usize| (i as f32 + 0.5) / size as f32;
            let mut disc = 0;
            for y in 0..n {
                for x in 0..n {
                    let (ux, uy) = (centre(x) * CANVAS_UNITS, centre(y) * CANVAS_UNITS);
                    if (ux - art::RING_C.0).hypot(uy - art::RING_C.1) > art::RING_OUTER {
                        continue;
                    }
                    disc += 1;
                    let what = format!("{pose:?} at {size}: ({x}, {y})");
                    assert!(halo[(y * n + x) * 4 + 3] >= 1, "{what} is a hole in the mask");
                    assert_ne!(hit_scene(&scene, &sil, ux, uy), Hit::Nothing, "{what}");
                    // The public function, on every pixel of the disc at one size.
                    if size == 128 {
                        assert_ne!(hit(pose, centre(x), centre(y)), Hit::Nothing, "{what}");
                    }
                }
            }
            // The disc is most of the canvas: 58.5 of 64 units of radius.
            assert!(disc > n * n / 2, "{disc}");
        }
    }
    // Without a ring there is no disc: the gap between the ears lets clicks through.
    let pose = Pose::rest(Mood::KneadA);
    assert_eq!(hit(&pose, 0.5, 6.0 / CANVAS_UNITS), Hit::Nothing);
    let ringed = with(Mood::KneadA, |p| p.progress = Some(0.5));
    assert_eq!(hit(&ringed, 0.5, 6.0 / CANVAS_UNITS), Hit::Body);
}

/// The halo reaches 8.5 units from the drawn geometry (`HALO_UNITS` to a pixel's centre plus half
/// a unit). Measured where the geometry is a plain circle and nothing else is near: up and to the
/// left of the ring, whose outer edge is 58.5 units from its centre.
#[test]
fn halo_reaches_8_5_units() {
    assert_eq!(HALO_UNITS, 8.0);
    let reach = art::RING_OUTER + HALO_UNITS + 0.5;
    let pose = with(Mood::KneadA, |p| p.progress = Some(0.5));
    for size in APP_SIZES {
        let n = size as usize;
        let halo = render(&pose, size, true);
        let centre = |i: usize| (i as f32 + 0.5) / size as f32 * CANVAS_UNITS;
        let (mut inside, mut outside) = (0, 0);
        for y in 0..n {
            for x in 0..n {
                let (ux, uy) = (centre(x), centre(y));
                if ux > 40.0 || uy > 40.0 {
                    continue;
                }
                let d = (ux - art::RING_C.0).hypot(uy - art::RING_C.1);
                let covered = halo[(y * n + x) * 4 + 3] >= 1;
                // The ring is drawn with Bezier arcs, which leave a circle by 0.02 units at most.
                if d <= reach - 0.03 {
                    assert!(covered, "{size}: ({x}, {y}) is {d} units from the centre");
                    inside += 1;
                } else if d >= reach + 0.03 {
                    assert!(!covered, "{size}: ({x}, {y}) is {d} units from the centre");
                    outside += 1;
                }
            }
        }
        assert!(inside > 0 && outside > 0, "{size}: {inside} {outside}");
    }
}

fn check_halo(pose: &Pose, size: u32) {
    let n = size as usize;
    let plain = render(pose, size, false);
    let halo = render(pose, size, true);
    let a = |buf: &[u8], x: usize, y: usize| buf[(y * n + x) * 4 + 3];
    for (x, y) in [(0, 0), (n - 1, 0), (0, n - 1), (n - 1, n - 1)] {
        assert_eq!(a(&halo, x, y), 0, "{pose:?} at {size}: corner");
    }
    for (p, h) in plain.as_chunks::<4>().0.iter().zip(halo.as_chunks::<4>().0) {
        if p[3] == 0 {
            assert!(*h == [0, 0, 0, 0] || *h == [0, 0, 0, 1], "{h:?}");
        } else {
            assert_eq!(p, h);
        }
    }
    // Within 8 units of the edge of every drawn pixel.
    let r = HALO_UNITS * size as f32 / CANVAS_UNITS;
    let ri = r.floor() as isize;
    let drawn = |x: isize, y: isize| {
        (0..n as isize).contains(&x) && (0..n as isize).contains(&y) && {
            a(&plain, x as usize, y as usize) >= 128
        }
    };
    let mut halo_px = 0;
    for y in 0..n as isize {
        for x in 0..n as isize {
            halo_px += usize::from(a(&halo, x as usize, y as usize) == 1);
            let edge = drawn(x, y)
                && !(drawn(x - 1, y) && drawn(x + 1, y) && drawn(x, y - 1) && drawn(x, y + 1));
            if !edge {
                continue;
            }
            for dy in -ri..=ri {
                for dx in -ri..=ri {
                    let (xx, yy) = (x + dx, y + dy);
                    if (dx * dx + dy * dy) as f32 > r * r
                        || !(0..n as isize).contains(&xx)
                        || !(0..n as isize).contains(&yy)
                    {
                        continue;
                    }
                    assert!(
                        a(&halo, xx as usize, yy as usize) >= 1,
                        "{pose:?} at {size}: ({xx}, {yy}) is {dx}, {dy} px from ({x}, {y})"
                    );
                }
            }
        }
    }
    assert!(halo_px > 0);
    // `hit` against the mask, every pixel.
    let scene = art::widget(pose, size);
    let sil = scene.silhouette();
    let centre = |i: usize| (i as f32 + 0.5) / size as f32;
    for y in 0..n {
        for x in 0..n {
            let h = hit_scene(&scene, &sil, centre(x) * CANVAS_UNITS, centre(y) * CANVAS_UNITS);
            assert_eq!(
                h != Hit::Nothing,
                a(&halo, x, y) >= 1,
                "{pose:?} at {size}: hit {h:?} at ({x}, {y})"
            );
            if (x * 7 + y * 13) % 97 == 0 {
                assert_eq!(hit(pose, centre(x), centre(y)), h);
            }
        }
    }
}

#[test]
fn hit_finds_body_and_pill() {
    let pose = with(Mood::Loaf, |p| p.pill = Some(Pill::Saved(42)));
    assert_eq!(hit(&pose, 0.5, 111.5 / 128.0), Hit::Pill);
    assert_eq!(hit(&pose, 0.5, 0.45), Hit::Body);
    assert_eq!(hit(&pose, 0.01, 0.01), Hit::Nothing);
    assert_eq!(hit(&pose, -0.1, 0.5), Hit::Nothing);
    assert_eq!(hit(&pose, f32::NAN, 0.5), Hit::Nothing);
    assert_eq!(hit(&Pose::rest(Mood::Sit), 0.5, 111.5 / 128.0), Hit::Nothing);
    // The unpack pill is a pill like the others.
    let unpack = with(Mood::Alert, |p| p.pill = Some(Pill::Unpack));
    assert_eq!(hit(&unpack, 0.5, 111.5 / 128.0), Hit::Pill);
    assert_eq!(hit(&unpack, 0.5 + 16.0 / 128.0, 111.5 / 128.0), Hit::Body);
    assert_eq!(hit(&unpack, 0.5, 0.45), Hit::Body);
}

/// The unpack glyph is its own drawing at every size, on its own pill.
#[test]
fn unpack_pill_is_drawn() {
    for size in SHEET_SIZES.into_iter().chain(APP_SIZES) {
        let unpack = render(&with(Mood::Alert, |p| p.pill = Some(Pill::Unpack)), size, false);
        let count = render(&with(Mood::Alert, |p| p.pill = Some(Pill::Count(1))), size, false);
        let bare = render(&Pose::rest(Mood::Alert), size, false);
        assert_ne!(unpack, count, "{size}");
        assert_ne!(unpack, bare, "{size}");
    }
    // From 32 px up the glyph has ink of its own inside the pill: dark pixels on the paper.
    for size in [32, 48, 64, 96, 128, 192] {
        let pose = with(Mood::Alert, |p| p.pill = Some(Pill::Unpack));
        let px = render(&pose, size, false);
        let scene = art::widget(&pose, size);
        let (c, hw, hh) = scene.pill.unwrap();
        let k = size as f32 / CANVAS_UNITS;
        let n = size as usize;
        let mut ink = 0;
        for y in 0..n {
            for x in 0..n {
                let (ux, uy) = ((x as f32 + 0.5) / k, (y as f32 + 0.5) / k);
                let inner = (ux - c.0).abs() < hw - 5.0 && (uy - c.1).abs() < hh - 5.0;
                let p = &px[(y * n + x) * 4..][..4];
                ink += usize::from(inner && p[3] == 255 && p[1] < 0x60);
            }
        }
        assert!(ink >= 6, "{size} px: {ink} ink pixels in the unpack pill");
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Rendered pixels per mood at 96 px. A change to the art changes these on purpose: look at the
/// sheet, then paste the printed table.
const GOLDEN: [(Mood, u64); 14] = [
    (Mood::Sleep, 0x6980f8f59f135da4),
    (Mood::Sit, 0xe626468dc08c85d5),
    (Mood::Blink, 0x3a2a2944b7191f61),
    (Mood::Alert, 0xa9bd20b4b094aac0),
    (Mood::Refuse, 0x9e31b77bc94cb9c4),
    (Mood::Gulp, 0x4565b51a20964a57),
    (Mood::KneadA, 0x910187345b27866f),
    (Mood::KneadB, 0x7206c9b1194c2e98),
    (Mood::Paused, 0x0e25de674d1cc719),
    (Mood::Loaf, 0x4dde1b63c6b8e9d7),
    (Mood::Shrug, 0x5e2ac60be3d979d3),
    (Mood::Sad, 0x5d74afa9e91ed913),
    (Mood::Carried, 0x38a0271e9a44c3bd),
    (Mood::Petted, 0xa631991867aa4c84),
];

#[test]
fn golden_hashes() {
    let actual: Vec<(Mood, u64)> =
        Mood::ALL.iter().map(|&m| (m, fnv(&render(&Pose::rest(m), 96, false)))).collect();
    let table: String =
        actual.iter().map(|(m, h)| format!("    (Mood::{m:?}, 0x{h:016x}),\n")).collect();
    assert_eq!(actual, GOLDEN, "new table:\n{table}");
    let mut seen: Vec<u64> = actual.iter().map(|&(_, h)| h).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), Mood::ALL.len(), "two moods draw the same");
}

/// The overlays the moods above do not carry: the unpack pill in both its forms and the ring
/// while packing, checking and paused. Canvas size, pose, hash; pasted like `GOLDEN`.
const GOLDEN_OVERLAYS: [u64; 5] = [
    0x9ef32c02db553ed8,
    0xc2cb4436a34ea281,
    0x512f947f1704d3bb,
    0xa01de6e2eea40dd9,
    0xb7057a9b877c8516,
];

#[test]
fn golden_overlay_hashes() {
    let ring = |mood: Mood, progress: f32, verifying: bool| {
        with(mood, |p| {
            p.progress = Some(progress);
            p.verifying = verifying;
        })
    };
    let unpack = with(Mood::Alert, |p| p.pill = Some(Pill::Unpack));
    let cases = [
        (96, unpack),
        (32, unpack),
        (96, ring(Mood::KneadA, 0.42, false)),
        (96, ring(Mood::KneadB, 0.85, true)),
        (96, ring(Mood::Paused, 0.42, false)),
    ];
    let actual = cases.map(|(size, pose)| fnv(&render(&pose, size, false)));
    let table: String = actual
        .iter()
        .map(|h| {
            format!(
                "    0x{h:016x},
"
            )
        })
        .collect();
    assert_eq!(
        actual, GOLDEN_OVERLAYS,
        "new table:
{table}"
    );
    let mut seen = actual.to_vec();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), actual.len(), "two overlays draw the same");
}

/// A small XML well-formedness check: one root, matching tags, quoted unique attributes, no stray
/// `<` or `&`.
fn well_formed(xml: &str) -> Result<(), String> {
    let mut stack: Vec<&str> = Vec::new();
    let mut roots = 0;
    let mut rest = xml;
    let entity =
        |s: &str| ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"].iter().any(|e| s.starts_with(e));
    let check_text = |t: &str| -> Result<(), String> {
        for (i, c) in t.char_indices() {
            if c == '&' && !entity(&t[i..]) {
                return Err(format!("stray & in {t:?}"));
            }
        }
        Ok(())
    };
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').ok_or("unclosed end tag")?;
            let name = r[..end].trim();
            if stack.pop() != Some(name) {
                return Err(format!("unexpected </{name}>"));
            }
            rest = &r[end + 1..];
        } else if let Some(r) = rest.strip_prefix('<') {
            let end = r.find('>').ok_or("unclosed tag")?;
            let mut tag = &r[..end];
            let empty = tag.ends_with('/');
            if empty {
                tag = &tag[..tag.len() - 1];
            }
            let name_end = tag.find(char::is_whitespace).unwrap_or(tag.len());
            let name = &tag[..name_end];
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == ':') {
                return Err(format!("bad tag name {name:?}"));
            }
            let mut attrs = tag[name_end..].trim();
            let mut names = Vec::new();
            while !attrs.is_empty() {
                let eq = attrs.find('=').ok_or("attribute without value")?;
                let key = attrs[..eq].trim();
                if key.is_empty() || names.contains(&key) {
                    return Err(format!("bad or repeated attribute {key:?}"));
                }
                names.push(key);
                let after = attrs[eq + 1..].trim_start();
                let quote = after.chars().next().ok_or("missing value")?;
                if quote != '"' && quote != '\'' {
                    return Err("unquoted attribute".into());
                }
                let close = after[1..].find(quote).ok_or("unclosed attribute")?;
                let value = &after[1..1 + close];
                if value.contains('<') {
                    return Err("< in attribute".into());
                }
                check_text(value)?;
                attrs = after[close + 2..].trim_start();
            }
            if stack.is_empty() {
                roots += 1;
            }
            if !empty {
                stack.push(name);
            }
            rest = &r[end + 1..];
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = &rest[..end];
            if stack.is_empty() && !text.trim().is_empty() {
                return Err("text outside the root".into());
            }
            check_text(text)?;
            rest = &rest[end..];
        }
    }
    if !stack.is_empty() || roots != 1 {
        return Err(format!("open tags {stack:?}, roots {roots}"));
    }
    Ok(())
}

fn self_contained(svg: &str) -> Result<(), String> {
    let lower = svg.to_ascii_lowercase();
    for bad in ["href", "url(", "@import", "<image", "<script", "<foreignobject", "<use", "<style"]
    {
        if lower.contains(bad) {
            return Err(format!("contains {bad}"));
        }
    }
    let links = lower.matches("://").count();
    let ns = lower.matches("xmlns=\"http://www.w3.org/2000/svg\"").count();
    if links != 1 || ns != 1 {
        return Err("a reference other than the SVG namespace".into());
    }
    Ok(())
}

#[test]
fn svg_is_well_formed_and_self_contained() {
    assert!(well_formed("<a><b x=\"1\"/></a>").is_ok());
    assert!(well_formed("<a><b></a>").is_err());
    assert!(well_formed("<a x=\"1\" x=\"2\"/>").is_err());
    assert!(well_formed("<a>&</a>").is_err());
    for pose in poses() {
        for size in [16, 192] {
            let svg = to_svg(&pose, size);
            well_formed(&svg).unwrap_or_else(|e| panic!("{pose:?}: {e}\n{svg}"));
            self_contained(&svg).unwrap_or_else(|e| panic!("{pose:?}: {e}"));
            assert!(svg.starts_with("<svg") && svg.contains(&format!("width=\"{size}\"")));
        }
    }
    for state in TRAY_STATES {
        for size in TRAY_SIZES {
            let svg = tray_svg(state, Some(0.5), size);
            well_formed(&svg).unwrap_or_else(|e| panic!("{state:?}: {e}"));
            self_contained(&svg).unwrap_or_else(|e| panic!("{state:?}: {e}"));
        }
    }
}

#[test]
fn tray_icons() {
    for state in TRAY_STATES {
        for size in TRAY_SIZES.into_iter().chain([256]) {
            for progress in [None, Some(0.0), Some(0.5), Some(1.0), Some(f32::NAN)] {
                let mut px = vec![0u8; (size * size * 4) as usize];
                draw_tray(&mut px, size, state, progress);
                let opaque = px.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
                assert!(opaque > (size * size / 8) as usize, "{state:?} {size}");
                let (x0, y0, x1, y1) = art::tray(state, progress, size).bounds(0);
                let inside = |v: f32| (-1e-3..=96.001).contains(&v);
                assert!(
                    inside(x0) && inside(y0) && inside(x1) && inside(y1),
                    "{state:?} {size}: {x0} {y0} {x1} {y1}"
                );
            }
        }
    }
    // Every size from 16 to 256 px draws, inside its square.
    for size in 16..=256 {
        let mut px = vec![0u8; (size * size * 4) as usize];
        draw_tray(&mut px, size, TrayState::Idle, None);
        let opaque = px.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
        assert!(opaque > (size * size / 8) as usize, "{size}");
        let (x0, y0, x1, y1) = art::tray(TrayState::Idle, None, size).bounds(0);
        assert!(x0 >= -1e-3 && y0 >= -1e-3 && x1 <= 96.001 && y1 <= 96.001, "{size}");
    }
    // The six states differ at 16 px.
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for state in TRAY_STATES {
        let mut px = vec![0u8; 16 * 16 * 4];
        draw_tray(&mut px, 16, state, Some(0.5));
        assert!(!seen.contains(&px), "{state:?} looks like another state");
        seen.push(px);
    }
}

/// Frame time of a 128 DIP body at 100 % (171 px) and 200 % (341 px), halo included, for the
/// busiest poses: at work (ring, badge), a result (pill, badge, sparkles) and the unpack hover.
/// The budget is 3 ms and 8 ms; the goal at 171 px is 1 ms. Run alone, in release:
/// `cargo test --release -p compurr-mascot --lib frame_time -- --ignored --nocapture`.
#[test]
#[ignore]
fn frame_time() {
    let poses = [
        (
            "working",
            with(Mood::KneadA, |p| {
                p.progress = Some(0.85);
                p.verifying = true;
                p.badge = Badge::Queue(3);
                p.look = (0.5, -0.25);
            }),
        ),
        (
            "result",
            with(Mood::Loaf, |p| {
                p.pill = Some(Pill::Saved(63));
                p.badge = Badge::Warn;
            }),
        ),
        (
            "unpack",
            with(Mood::Alert, |p| {
                p.pill = Some(Pill::Unpack);
                p.look = (0.5, -0.25);
            }),
        ),
        ("sit", Pose::rest(Mood::Sit)),
    ];
    for (size, limit_ms) in [(171u32, 3.0), (341, 8.0)] {
        for (name, pose) in &poses {
            let mut px = vec![0u8; (size * size * 4) as usize];
            let mut median = |halo: bool| {
                let mut times: Vec<f64> = (0..300)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        draw(&mut px, size, pose, Channels::BgraPremul, halo);
                        t.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                (times[150], times[285])
            };
            let (plain, _) = median(false);
            let (median, p95) = median(true);
            println!(
                "frame at {size} px, {name}: median {median:.3} ms, 95th percentile {p95:.3} ms                  (without the halo {plain:.3} ms)"
            );
            assert!(median <= limit_ms, "{size} px {name}: {median} ms");
        }
    }
}
