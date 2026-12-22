use anyhow::{Context, Result, ensure};
use image::{DynamicImage, RgbaImage};
use std::ops::Range;

use super::files::PREVIEW_EDGE;

const EDGE: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Crop {
    fn fits(self, (width, height): (u32, u32)) -> bool {
        (1..=EDGE).contains(&self.w)
            && (1..=EDGE).contains(&self.h)
            && self.x.checked_add(self.w).is_some_and(|x| x <= width)
            && self.y.checked_add(self.h).is_some_and(|y| y <= height)
    }

    pub(super) fn extract(self, data: &DynamicImage) -> Result<RgbaImage> {
        ensure!(
            self.fits((data.width(), data.height())),
            "Invalid image detail crop"
        );
        let count = (self.w * self.h) as usize;
        let rows = (self.y..self.y + self.h).map(|y| {
            let start = y as usize * data.width() as usize + self.x as usize;
            start..start + self.w as usize
        });
        let pixels = match data {
            DynamicImage::ImageRgba8(image) => {
                let source = image.as_raw().as_chunks::<4>().0;
                let mut output = Vec::with_capacity(count);
                for row in rows {
                    output.extend_from_slice(&source[row]);
                }
                output
            }
            DynamicImage::ImageRgb8(image) => {
                let source = image.as_raw().as_chunks::<3>().0;
                let mut output = Vec::with_capacity(count);
                for row in rows {
                    output.extend(source[row].iter().map(|&[r, g, b]| [r, g, b, 255]));
                }
                output
            }
            _ => return Ok(data.crop_imm(self.x, self.y, self.w, self.h).into_rgba8()),
        };
        let mut result = RgbaImage::from_raw(self.w, self.h, pixels.into_flattened())
            .context("Invalid image detail dimensions")?;
        result.set_color_space(data.color_space())?;
        Ok(result)
    }
}

fn visible(source: u32, origin: f32, extent: f32, clip: f32, length: f32) -> Option<Range<u32>> {
    if ![origin, extent, clip, length]
        .into_iter()
        .all(f32::is_finite)
        || extent <= 0.0
        || length <= 0.0
    {
        return None;
    }
    let offset = f64::from(clip) - f64::from(origin);
    let extent = f64::from(extent);
    let start = offset.max(0.0);
    let end = (offset + f64::from(length)).min(extent);
    if end <= start {
        return None;
    }
    let first = (start * f64::from(source) / extent).floor() as u32;
    let last = ((end * f64::from(source) / extent).ceil() as u32).min(source);
    (first < last && last - first <= EDGE).then_some(first..last)
}

fn padded(source: u32, visible: Range<u32>) -> (u32, u32) {
    let span = visible.end - visible.start;
    let padding = (span / 4).max(128);
    let length = (span + 2 * padding).min(EDGE).min(source);
    let origin = visible
        .start
        .saturating_sub((length - span) / 2)
        .min(source - length);
    (origin, length)
}

pub(super) fn plan(
    size: (u32, u32),
    rect: (f32, f32, f32, f32),
    viewport: (f32, f32, f32, f32),
    device_scale: f32,
    current: Option<Crop>,
) -> Option<Crop> {
    let (width, height) = size;
    let longest = width.max(height);
    if longest <= PREVIEW_EDGE
        || width == 0
        || height == 0
        || !device_scale.is_finite()
        || device_scale <= 0.0
    {
        return None;
    }
    let needs_detail = |pixels: u32, logical: f32| {
        let edge = u64::from(longest);
        let preview = ((u64::from(pixels) * u64::from(PREVIEW_EDGE) + edge / 2) / edge).max(1);
        preview < u64::from(pixels) && f64::from(logical) * f64::from(device_scale) > preview as f64
    };
    if !needs_detail(width, rect.2) && !needs_detail(height, rect.3) {
        return None;
    }
    let horizontal = visible(width, rect.0, rect.2, viewport.0, viewport.2)?;
    let vertical = visible(height, rect.1, rect.3, viewport.1, viewport.3)?;
    if current.is_some_and(|crop| {
        crop.fits(size)
            && crop.x <= horizontal.start
            && crop.y <= vertical.start
            && crop.x + crop.w >= horizontal.end
            && crop.y + crop.h >= vertical.end
    }) {
        return None;
    }
    let (x, w) = padded(width, horizontal);
    let (y, h) = padded(height, vertical);
    Some(Crop { x, y, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn device_scale_changes_demand_without_shifting_source_pixels() {
        let size = (6144, 3072);
        let bounds = (-1024.0, -512.0, 3072.0, 1536.0);
        let clip = (0.0, 0.0, 640.0, 320.0);
        assert_eq!(plan(size, bounds, clip, 0.8, None), None);
        assert_eq!(plan((2560, 1280), bounds, clip, 2.0, None), None);
        assert!(plan((4096, 2048), bounds, clip, 2.0, None).is_some());
        let crop = plan(size, bounds, clip, 2.0, None).unwrap();
        assert_eq!(crop.x * 2 + crop.w, 2 * 2048 + 1280);
        assert_eq!(crop.y * 2 + crop.h, 2 * 1024 + 640);
        assert_eq!(plan(size, bounds, clip, 3.0, None), Some(crop));
        assert_eq!(
            plan(size, (0.0, 0.0, 2048.0, 1024.0), clip, 1.25, None),
            None
        );
    }

    #[test]
    fn magnified_lens_uses_the_expanded_image_and_small_clip() {
        let size = (6000, 3000);
        let expanded = (-5400.0, -2700.0, 12000.0, 6000.0);
        let lens = (500.0, 200.0, 200.0, 200.0);
        let crop = plan(size, expanded, lens, 1.0, None).unwrap();
        assert_eq!((2 * crop.x + crop.w, 2 * crop.y + crop.h), size);
        assert!((101..1024).contains(&crop.w));
        assert_eq!(crop.w, crop.h);
        let moved = (560.0, 150.0, 200.0, 200.0);
        assert_eq!(plan(size, expanded, moved, 1.0, Some(crop)), None);
    }

    #[test]
    fn clips_partial_pixels_and_shifts_padding_at_source_edges() {
        let size = (6001, 49);
        let bounds = (25.25, 12.5, 6001.0, 49.0);
        let left = plan(size, bounds, (0.0, 0.0, 25.5, 12.75), 1.0, None).unwrap();
        assert_eq!((left.x, left.y, left.h), (0, 0, 49));
        let right = plan(size, bounds, (6026.0, 61.25, 3.0, 1.0), 1.0, None).unwrap();
        assert_eq!((right.x + right.w, right.y + right.h), size);
        assert_eq!(
            plan(size, bounds, (6026.25, 12.5, 1.0, 1.0), 1.0, None),
            None
        );
    }

    #[test]
    fn replans_only_after_the_visible_area_leaves_the_crop() {
        let size = (10000, 8000);
        let clip = (0.0, 0.0, 1000.0, 800.0);
        let pan = |x: f32, current| plan(size, (-x, -3000.0, 10000.0, 8000.0), clip, 1.0, current);
        let first = pan(4000.0, None).unwrap();
        let limit = (first.x + first.w - 1000) as f32;
        assert!(limit > 4000.0);
        assert_eq!(pan(limit, Some(first)), None);
        let next = pan(limit + 0.25, Some(first)).unwrap();
        assert!(next.x > first.x);
        assert_eq!(pan(limit + 0.25, Some(next)), None);
        assert_eq!(
            pan(
                4000.0,
                Some(Crop {
                    x: u32::MAX,
                    ..first
                })
            ),
            Some(first)
        );
    }

    #[test]
    fn caps_both_axes_and_rejects_invalid_geometry() {
        let size = (8000, 12000);
        let rect = (0.0, 0.0, 8000.0, 12000.0);
        let clip = (100.0, 200.0, 4096.0, 4096.0);
        let crop = plan(size, rect, clip, 1.0, None).unwrap();
        assert_eq!((crop.x, crop.y, crop.w, crop.h), (100, 200, EDGE, EDGE));
        assert_eq!(plan((0, 12000), rect, clip, 1.0, None), None);
        for v in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(plan(size, rect, clip, v, None), None);
            assert_eq!(plan(size, (0.0, 0.0, v, 12000.0), clip, 1.0, None), None);
            assert_eq!(plan(size, rect, (0.0, 0.0, 100.0, v), 1.0, None), None);
        }
        for clip in [
            (0.0, 0.0, 4096.25, 1.0),
            (0.0, 0.0, 1.0, 4097.0),
            (f32::NAN, 0.0, 100.0, 100.0),
            (0.0, f32::NEG_INFINITY, 100.0, 100.0),
        ] {
            assert_eq!(plan(size, rect, clip, 1.0, None), None);
        }
    }

    #[test]
    fn extracts_exact_rgb_rgba_and_high_depth_pixels() -> Result<()> {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_fn(11, 9, |x, y| {
            Rgba([x as u8, y as u8, (x * y) as u8, (x + y) as u8])
        }));
        let crop = Crop {
            x: 3,
            y: 2,
            w: 8,
            h: 5,
        };
        for source in [
            DynamicImage::ImageRgb8(image.to_rgb8()),
            DynamicImage::ImageRgba16(image.to_rgba16()),
            image,
        ] {
            let expected = source.crop_imm(3, 2, 8, 5).into_rgba8();
            assert_eq!(crop.extract(&source)?, expected);
            for invalid in [
                Crop { x: 4, ..crop },
                Crop {
                    y: u32::MAX,
                    ..crop
                },
                Crop { w: 0, ..crop },
            ] {
                assert!(invalid.extract(&source).is_err());
            }
        }
        Ok(())
    }
}
