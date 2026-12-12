//! Writes the app icon, Loaf idle as the tray draws it, with 16, 20, 24, 32, 40, 48, 64 and 256 px
//! images (32-bit BMP entries, the 256 px one as PNG).
//!
//!     cargo run --release -p compurr-mascot --example icon -- assets/win/compurr.ico
//!
//! The file is written under a temporary name in the same folder and then renamed over the old
//! one, so a build reading it never sees half a file. Beside it goes the same drawing as
//! `<name>.svg`, 256 px, which tools/check_svg.py compares with the icon's 256 px image.

use std::path::PathBuf;

use compurr_mascot::{TrayState, draw_tray, tray_svg};

const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(std::env::args_os().nth(1).ok_or("usage: icon <file.ico>")?);
    let images: Vec<Vec<u8>> = SIZES
        .iter()
        .map(|&size| {
            let mut px = vec![0u8; (size * size * 4) as usize];
            draw_tray(&mut px, size, TrayState::Idle, None);
            if size >= 256 { png(size, &px) } else { dib(size, &px) }
        })
        .collect::<Result<_, _>>()?;

    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(SIZES.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * SIZES.len() as u32;
    for (&size, image) in SIZES.iter().zip(&images) {
        let side = if size >= 256 { 0 } else { size as u8 };
        ico.extend_from_slice(&[side, side, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(image.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in &images {
        ico.extend_from_slice(image);
    }

    let mut temp = path.clone().into_os_string();
    temp.push(".tmp");
    std::fs::write(&temp, &ico)?;
    std::fs::rename(&temp, &path)?;
    std::fs::write(path.with_extension("svg"), tray_svg(TrayState::Idle, None, 256))?;
    println!("{} bytes, {} images: {}", ico.len(), SIZES.len(), path.display());
    Ok(())
}

/// A 32-bit icon bitmap: header, BGRA rows bottom up, then the 1-bit mask (set where transparent).
fn dib(size: u32, rgba: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let n = size as usize;
    let mask_row = n.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + n * n * 4 + mask_row * n);
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    let image_bytes = (n * n * 4 + mask_row * n) as u32;
    for v in [0u32, image_bytes, 0, 0, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for row in rgba.chunks_exact(n * 4).rev() {
        for p in row.as_chunks::<4>().0 {
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    for row in rgba.chunks_exact(n * 4).rev() {
        let mut bits = vec![0u8; mask_row];
        for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
            if p[3] == 0 {
                bits[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&bits);
    }
    Ok(out)
}

fn png(size: u32, rgba: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(out)
}
