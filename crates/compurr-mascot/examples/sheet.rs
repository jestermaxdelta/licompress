//! Writes every mood, extra and tray state as PNG and SVG, plus contact sheets.
//!
//!     cargo run --release -p compurr-mascot --example sheet -- <folder> [<sheet folder>]
//!
//! Into <folder>: `<mood>-<size>.png` (16..192) and `<mood>.svg` (192 px) for every mood,
//! `tray-<state>-<size>.png` (16..32) and `tray-<state>.svg` (32 px), `extra-<name>.svg`,
//! `pill-unpack.svg` and `ring-checking.svg` (192 px) with their `-<size>.png` (16..192), and
//! `halo-96.png` and `halo-ring-96.png` (the drop halo of the sit pose and of a pose with the
//! progress ring, drawn opaque).
//! Into <sheet folder> (default <folder>): `sheet-<background>.png`, one contact sheet per
//! background, and every SVG with the one PNG of its own size (the golden renders in
//! assets/mascot). tools/check_svg.py compares each SVG with the PNG of the same size.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use compurr_mascot::{
    Badge, Channels, Extra, Mood, Pill, Pose, Side, TrayState, draw, draw_tray, to_svg, tray_svg,
};

type Error = Box<dyn std::error::Error>;

const SIZES: [u32; 9] = [16, 20, 24, 32, 48, 64, 96, 128, 192];
const SHEET_SIZES: [u32; 8] = [16, 24, 32, 48, 64, 96, 128, 192];
const TRAY_SIZES: [u32; 4] = [16, 20, 24, 32];
const SVG_SIZE: u32 = 192;
const TRAY_SVG_SIZE: u32 = 32;

const TRAY: [(TrayState, &str, Option<f32>); 6] = [
    (TrayState::Idle, "idle", None),
    (TrayState::Working, "working", Some(0.6)),
    (TrayState::Done, "done", None),
    (TrayState::Warn, "warn", None),
    (TrayState::Error, "error", None),
    (TrayState::Paused, "paused", Some(0.6)),
];

const BACKGROUNDS: [(&str, [u8; 3]); 5] = [
    ("dark", [0x1C, 0x1C, 0x1C]),
    ("light", [0xF3, 0xF3, 0xF3]),
    ("night", [0x0E, 0x15, 0x12]),
    ("paper", [0xF3, 0xF6, 0xEE]),
    ("blue", [0x3B, 0x6E, 0xA8]),
];

/// How each mood is shown: with the ring, pill or badge it usually carries.
fn showcase(mood: Mood) -> Pose {
    let mut pose = Pose::rest(mood);
    match mood {
        Mood::KneadA | Mood::KneadB | Mood::Gulp => {
            pose.progress = Some(0.42);
        }
        Mood::Paused => pose.progress = Some(0.42),
        Mood::Loaf => pose.pill = Some(Pill::Saved(63)),
        Mood::Shrug => pose.pill = Some(Pill::AboutZero),
        Mood::Alert => pose.pill = Some(Pill::Count(3)),
        Mood::Sad => pose.badge = Badge::Error,
        _ => {}
    }
    pose
}

/// The extras, and the two overlays no mood's showcase carries: the unpack pill and the ring
/// while checking.
fn extras() -> Vec<(&'static str, Pose)> {
    let with = |mood: Mood, extra: Extra| Pose { extra, ..Pose::rest(mood) };
    vec![
        ("extra-heart", with(Mood::Petted, Extra::Heart)),
        ("extra-tuck-left", with(Mood::Sleep, Extra::Tuck(Side::Left))),
        ("extra-tuck-right", with(Mood::Sleep, Extra::Tuck(Side::Right))),
        ("extra-tuck-top", with(Mood::Sleep, Extra::Tuck(Side::Top))),
        ("extra-tuck-bottom", with(Mood::Sleep, Extra::Tuck(Side::Bottom))),
        ("extra-roll", with(Mood::Petted, Extra::Roll(0.3))),
        ("pill-unpack", Pose { pill: Some(Pill::Unpack), ..Pose::rest(Mood::Alert) }),
        (
            "ring-checking",
            Pose { progress: Some(0.85), verifying: true, ..Pose::rest(Mood::KneadB) },
        ),
    ]
}

fn main() -> Result<(), Error> {
    let mut args = std::env::args_os().skip(1);
    let dir = PathBuf::from(args.next().ok_or("usage: sheet <folder> [<sheet folder>]")?);
    let sheet_dir = args.next().map(PathBuf::from).unwrap_or_else(|| dir.clone());
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(&sheet_dir)?;
    let mut files = 0;
    // The SVG and the PNG it is checked against also go beside the sheets.
    let golden = (sheet_dir != dir).then_some(&sheet_dir);

    let moods = Mood::ALL.map(|mood| (mood.name(), showcase(mood)));
    for (name, pose) in moods.into_iter().chain(extras()) {
        for size in SIZES {
            let px = straight(&widget(&pose, size, false));
            let file = format!("{name}-{size}.png");
            write_png(&dir.join(&file), size, size, &px)?;
            files += 1;
            if let (Some(golden), SVG_SIZE) = (golden, size) {
                write_png(&golden.join(&file), size, size, &px)?;
                files += 1;
            }
        }
        let svg = to_svg(&pose, SVG_SIZE);
        for folder in std::iter::once(&dir).chain(golden) {
            std::fs::write(folder.join(format!("{name}.svg")), &svg)?;
            files += 1;
        }
    }
    for (state, name, progress) in TRAY {
        for size in TRAY_SIZES {
            let px = tray(state, progress, size);
            let file = format!("tray-{name}-{size}.png");
            write_png(&dir.join(&file), size, size, &px)?;
            files += 1;
            if let (Some(golden), TRAY_SVG_SIZE) = (golden, size) {
                write_png(&golden.join(&file), size, size, &px)?;
                files += 1;
            }
        }
        let svg = tray_svg(state, progress, TRAY_SVG_SIZE);
        for folder in std::iter::once(&dir).chain(golden) {
            std::fs::write(folder.join(format!("tray-{name}.svg")), &svg)?;
            files += 1;
        }
    }
    let sit = Pose::rest(Mood::Sit);
    write_png(&dir.join("halo-96.png"), 96, 96, &halo_picture(&sit, 96))?;
    let ring = showcase(Mood::KneadA);
    write_png(&dir.join("halo-ring-96.png"), 96, 96, &halo_picture(&ring, 96))?;
    files += 2;

    for (name, bg) in BACKGROUNDS {
        let (w, h, px) = contact_sheet(bg);
        write_png(&sheet_dir.join(format!("sheet-{name}.png")), w, h, &px)?;
        files += 1;
    }
    println!("{files} files written");
    Ok(())
}

/// Premultiplied RGBA.
fn widget(pose: &Pose, size: u32, halo: bool) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    draw(&mut px, size, pose, Channels::RgbaPremul, halo);
    px
}

/// Straight RGBA.
fn tray(state: TrayState, progress: Option<f32>, size: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    draw_tray(&mut px, size, state, progress);
    px
}

/// A pose with every halo pixel painted opaque Sun yellow, so the halo can be seen.
fn halo_picture(pose: &Pose, size: u32) -> Vec<u8> {
    let plain = widget(pose, size, false);
    let mut out = widget(pose, size, true);
    for (o, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(plain.as_chunks::<4>().0) {
        if o != p {
            *o = [0xFF, 0xD1, 0x66, 0xFF];
        }
    }
    straight(&out)
}

fn straight(premul: &[u8]) -> Vec<u8> {
    let mut px = premul.to_vec();
    for p in px.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        for c in &mut p[..3] {
            let color = (u32::from(*c) * 255 + a / 2).checked_div(a).unwrap_or(0);
            *c = color.min(255) as u8;
        }
    }
    px
}

/// Rows of moods and extras at every sheet size in two columns, then the tray states.
fn contact_sheet(bg: [u8; 3]) -> (u32, u32, Vec<u8>) {
    const MARGIN: u32 = 32;
    const GAP: u32 = 16;
    const ROW: u32 = 192;
    let mut rows: Vec<Pose> = Mood::ALL.iter().map(|&m| showcase(m)).collect();
    rows.extend(extras().into_iter().map(|(_, pose)| pose));
    let per_column = rows.len().div_ceil(2) as u32;
    let row_width: u32 = SHEET_SIZES.iter().sum::<u32>() + GAP * (SHEET_SIZES.len() as u32 - 1);
    let w = MARGIN * 2 + row_width * 2 + MARGIN;
    let tray_top = MARGIN + per_column * (ROW + GAP) + MARGIN;
    let h = tray_top + 32 + MARGIN;
    let mut sheet = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..w * h {
        sheet.extend_from_slice(&[bg[0], bg[1], bg[2], 255]);
    }
    for (i, pose) in rows.iter().enumerate() {
        let column = i as u32 / per_column;
        let row = i as u32 % per_column;
        let mut x = MARGIN + column * (row_width + MARGIN);
        let y = MARGIN + row * (ROW + GAP);
        for size in SHEET_SIZES {
            let px = widget(pose, size, false);
            blit(&mut sheet, w, x, y + (ROW - size) / 2, size, &px, true);
            x += size + GAP;
        }
    }
    let mut x = MARGIN;
    for (state, _, progress) in TRAY {
        for size in TRAY_SIZES {
            let px = tray(state, progress, size);
            blit(&mut sheet, w, x, tray_top + (32 - size) / 2, size, &px, false);
            x += size + 8;
        }
        x += 32;
    }
    (w, h, sheet)
}

/// Composites a size x size image over the opaque sheet.
fn blit(sheet: &mut [u8], w: u32, x: u32, y: u32, size: u32, px: &[u8], premultiplied: bool) {
    for row in 0..size {
        for col in 0..size {
            let s = ((row * size + col) * 4) as usize;
            let d = (((y + row) * w + x + col) * 4) as usize;
            let a = u32::from(px[s + 3]);
            for c in 0..3 {
                let src = u32::from(px[s + c]);
                let src = if premultiplied { src * 255 } else { src * a };
                let dst = u32::from(sheet[d + c]) * (255 - a);
                sheet[d + c] = ((src + dst + 127) / 255).min(255) as u8;
            }
        }
    }
}

fn write_png(path: &Path, w: u32, h: u32, straight: &[u8]) -> Result<(), Error> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(straight)?;
    writer.finish()?;
    Ok(())
}
