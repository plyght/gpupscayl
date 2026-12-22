use anyhow::Result;
use image::{
    ExtendedColorType, Rgba, RgbaImage,
    codecs::ico::{IcoEncoder, IcoFrame},
};
use std::{
    fs::{self, File},
    path::Path,
};

fn box_distance(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let x = x.abs() - half + radius;
    let y = y.abs() - half + radius;
    (x.max(0.0).powi(2) + y.max(0.0).powi(2)).sqrt() + x.max(y).min(0.0) - radius
}

fn arrow_distance(x: f32, y: f32) -> f32 {
    let x = 18.1 - x;
    let y = y - 5.9;
    let diagonal = ((x + y) * 0.5).clamp(0.0, 9.1);
    let segment = |dx: f32, dy: f32| dx * dx + dy * dy;
    segment(x - diagonal, y - diagonal)
        .min(segment(x - x.clamp(0.0, 8.9), y))
        .min(segment(x, y - y.clamp(0.0, 8.9)))
        .sqrt()
        - 1.18
}

pub(super) fn render(size: u32) -> RgbaImage {
    let unit = 29.0 / size as f32;
    let coverage = |d: f32| (0.5 - d / unit).clamp(0.0, 1.0);
    RgbaImage::from_fn(size, size, |col, row| {
        let x = (col as f32 + 0.5) * unit - 2.5;
        let y = (row as f32 + 0.5) * unit - 2.2;
        let edge = box_distance(x - 12.0, y - 12.0, 12.0, 5.65);
        let face = coverage(edge);
        let shadow = box_distance(x - 12.0, y - 12.54, 12.0, 5.65);
        let alpha = face + (1.0 - face) * 0.27 * (1.0 - shadow / 1.85).clamp(0.0, 1.0).powi(2);
        if alpha == 0.0 {
            return Rgba([0; 4]);
        }
        let gradient = ((x + 2.0 * y) / 72.0).clamp(0.0, 1.0);
        let rim = (1.0 - coverage(edge + 0.15)) * (1.0 - 2.0 * gradient) * 42.0;
        let blue = [
            157.0 - 92.0 * gradient,
            215.0 - 66.0 * gradient,
            255.0 - 5.0 * gradient,
        ];
        let ink = [7.0, 25.0, 46.0];
        let pixels = [
            (3.6, 7.7, 0.14),
            (7.5, 11.6, 0.25),
            (3.6, 15.5, 0.32),
            (11.4, 15.5, 0.24),
            (7.5, 19.4, 0.40),
        ];
        let mut opacity = 0.0_f32;
        for (cx, cy, strength) in pixels {
            opacity = opacity.max(coverage(box_distance(x - cx, y - cy, 1.82, 0.26)) * strength);
        }
        let arrow = coverage(arrow_distance(x, y));
        let light = (1.0 - opacity) * (1.0 - arrow) * face / alpha;
        let channel = |i: usize| (ink[i] + (blue[i] + rim - ink[i]) * light).round() as u8;
        Rgba([
            channel(0),
            channel(1),
            channel(2),
            (alpha * 255.0).round() as u8,
        ])
    })
}

pub(super) fn iconset(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    for size in [16, 32, 128, 256, 512] {
        for (suffix, factor) in [("", 1), ("@2x", 2)] {
            let file = path.join(format!("icon_{size}x{size}{suffix}.png"));
            render(size * factor).save(file)?;
        }
    }
    Ok(())
}

pub(super) fn windows(path: &Path) -> Result<()> {
    let mut frames = Vec::new();
    for size in [16, 24, 32, 48, 64, 128, 256] {
        frames.push(IcoFrame::as_png(
            &render(size),
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(File::create(path)?).encode_images(&frames)?;
    Ok(())
}
