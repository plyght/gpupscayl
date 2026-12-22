use anyhow::{Result, ensure};
use image::RgbImage;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
    Ok(())
}

#[derive(Clone, Copy)]
struct Axis {
    origin: u32,
    start: u32,
    end: u32,
}

fn segments(length: u32, tile: u32, overlap: u32) -> impl ExactSizeIterator<Item = Axis> + Clone {
    let span = length.min(tile + 2 * overlap);
    let last = (length - span).div_ceil(tile);
    (0..last + 1).map(move |n| Axis {
        origin: (n * tile).min(length - span),
        start: if n == 0 { 0 } else { n * tile + overlap },
        end: if n == last {
            length
        } else {
            (n + 1) * tile + overlap
        },
    })
}

pub fn run_tiled(
    input: &RgbImage,
    scale: u32,
    tile: u32,
    overlap: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
    mut process: impl FnMut(&[f32], usize, usize) -> Result<Vec<f32>>,
) -> Result<RgbImage> {
    predict_tiled(
        input,
        scale,
        (tile, tile),
        overlap,
        cancel,
        progress,
        |rgb, w, h, _| process(rgb, w, h),
    )
}

pub(super) fn predict_tiled(
    input: &RgbImage,
    scale: u32,
    (tile_w, tile_h): (u32, u32),
    overlap: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
    mut process: impl FnMut(&[f32], usize, usize, &mut dyn FnMut(f32)) -> Result<Vec<f32>>,
) -> Result<RgbImage> {
    check_cancel(cancel)?;
    let (w, h) = input.dimensions();
    ensure!(w != 0 && h != 0, "The image is empty");
    ensure!((1..=4).contains(&scale), "Invalid upscale factor");
    ensure!(
        (1..=1024).contains(&tile_w) && (1..=1024).contains(&tile_h) && overlap <= 128,
        "Invalid PULSE tile size"
    );
    let output_pixels = u64::from(w) * u64::from(h);
    ensure!(
        output_pixels <= 100_000_000 / u64::from(scale * scale),
        "Output exceeds 100 megapixels"
    );
    let mut output = RgbImage::new(w * scale, h * scale);
    let width = w.min(tile_w + 2 * overlap) as usize;
    let height = h.min(tile_h + 2 * overlap) as usize;
    let pixels = width * height;
    let mut rgb = vec![0.0; 3 * pixels];
    let columns = segments(w, tile_w, overlap);
    let rows = segments(h, tile_h, overlap);
    let count = columns.len() * rows.len();
    let mut done = 0;
    progress(0.0);
    for row in rows {
        for col in columns.clone() {
            check_cancel(cancel)?;
            for y in 0..height {
                let start = ((row.origin as usize + y) * w as usize + col.origin as usize) * 3;
                for (x, color) in input.as_raw()[start..start + width * 3]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .enumerate()
                {
                    let i = y * width + x;
                    for c in 0..3 {
                        rgb[c * pixels + i] = color[c] as f32 / 255.0;
                    }
                }
            }
            let sr = process(&rgb, width, height, &mut |step| {
                progress((done as f32 + step) / count as f32);
            })?;
            check_cancel(cancel)?;
            let stride = width * scale as usize;
            let plane = stride * height * scale as usize;
            ensure!(
                sr.len() == 3 * plane,
                "PULSE output has unexpected dimensions"
            );
            let len = ((col.end - col.start) * scale) as usize;
            for y in row.start * scale..row.end * scale {
                let offset = ((y * w + col.start) * scale * 3) as usize;
                let target = &mut output.as_mut()[offset..offset + len * 3];
                let start = (y - row.origin * scale) as usize * stride
                    + ((col.start - col.origin) * scale) as usize;
                for (x, color) in target.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    for c in 0..3 {
                        let v = sr[c * plane + start + x];
                        ensure!(v.is_finite(), "PULSE produced non-finite pixels");
                        color[c] = (v * 255.0 + 0.5) as u8;
                    }
                }
            }
            done += 1;
            progress(done as f32 / count as f32);
        }
    }
    Ok(output)
}
