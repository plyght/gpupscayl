use crate::files;
use anyhow::{Result, ensure};
use fast_image_resize::{
    ResizeOptions, Resizer,
    images::{TypedCroppedImageMut, TypedImage, TypedImageRef},
    pixels::U8x3,
};
use image::{RgbImage, imageops};
use std::sync::atomic::{AtomicBool, Ordering};

const PATCH_EDGE: u32 = 4352;

struct Span {
    source: u32,
    source_len: u32,
    crop: f64,
    crop_len: f64,
    dest: u32,
    dest_len: u32,
}

struct Axis {
    size: u32,
    spans: Vec<Span>,
}

impl Axis {
    fn new(input: u32, target: u32, native: u32, overlap: u32) -> Self {
        let capacity = PATCH_EDGE / native;
        let limits = |size: u32| {
            let lanczos = (3 * input).div_ceil(size).max(3);
            let halo = overlap + lanczos;
            let safe = capacity.saturating_sub(2 * halo + 1);
            let step = if input <= capacity {
                size
            } else {
                safe * size / input
            };
            (halo, step.min(PATCH_EDGE))
        };
        let mut size = target;
        let (mut halo, mut step) = limits(size);
        if step == 0 {
            size = input.div_ceil(8);
            (halo, step) = limits(size);
        }
        let balanced = size.div_ceil(size.div_ceil(step));
        let spans = (0..size)
            .step_by(balanced as usize)
            .map(|dest| {
                let end = (dest + balanced).min(size);
                let source = (dest * input / size).saturating_sub(halo);
                let stop = ((end * input).div_ceil(size) + halo).min(input);
                let local = |pixel: u32| {
                    f64::from(pixel * input - source * size) * f64::from(native) / f64::from(size)
                };
                let crop = local(dest);
                Span {
                    source,
                    source_len: stop - source,
                    crop,
                    crop_len: local(end) - crop,
                    dest,
                    dest_len: end - dest,
                }
            })
            .collect();
        Self { size, spans }
    }
}

fn resize_into(
    resizer: &mut Resizer,
    source: &RgbImage,
    output: &mut RgbImage,
    (x, y, width, height): (u32, u32, u32, u32),
    options: &ResizeOptions,
) -> Result<()> {
    let src = TypedImageRef::<U8x3>::from_buffer(source.width(), source.height(), source.as_raw())?;
    let dst = TypedImage::<U8x3>::from_buffer(output.width(), output.height(), output.as_mut())?;
    let mut crop = TypedCroppedImageMut::new(dst, x, y, width, height)?;
    resizer.resize_typed(&src, &mut crop, options)?;
    Ok(())
}

pub(crate) fn upscale(
    input: &RgbImage,
    native: u32,
    target: (u32, u32),
    overlap: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
    mut predict: impl FnMut(&RgbImage, &mut dyn FnMut(f32)) -> Result<RgbImage>,
) -> Result<RgbImage> {
    let check = || -> Result<()> {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        Ok(())
    };
    check()?;
    files::validate_size(input.width(), input.height())?;
    files::validate_size(target.0, target.1)?;
    ensure!(matches!(native, 2 | 4), "Invalid PULSE scale");
    ensure!(overlap <= 128, "Invalid PULSE overlap");
    let columns = Axis::new(input.width(), target.0, native, overlap);
    let rows = Axis::new(input.height(), target.1, native, overlap);
    files::validate_size(columns.size, rows.size)?;
    let mut output = RgbImage::new(columns.size, rows.size);
    let mut resizer = Resizer::new();
    let count = (rows.spans.len() * columns.spans.len()) as f32;
    let mut done = 0.0;
    progress(0.0);
    for y in &rows.spans {
        for x in &columns.spans {
            check()?;
            let patch = imageops::crop_imm(input, x.source, y.source, x.source_len, y.source_len)
                .to_image();
            let mut last = 0.0;
            let prediction = predict(&patch, &mut |value| {
                if value > last && value < 1.0 {
                    progress((done + value) / count);
                    last = value;
                }
            })?;
            check()?;
            ensure!(
                prediction.dimensions() == (x.source_len * native, y.source_len * native),
                "Model returned unexpected dimensions"
            );
            let dst = (x.dest, y.dest, x.dest_len, y.dest_len);
            let options = ResizeOptions::new().crop(x.crop, y.crop, x.crop_len, y.crop_len);
            resize_into(&mut resizer, &prediction, &mut output, dst, &options)?;
            check()?;
            done += 1.0;
            if done < count {
                progress(done / count);
            }
        }
    }
    if output.dimensions() != target {
        let mut smaller = RgbImage::new(target.0, target.1);
        resize_into(
            &mut resizer,
            &output,
            &mut smaller,
            (0, 0, target.0, target.1),
            &ResizeOptions::new(),
        )?;
        check()?;
        output = smaller;
    }
    progress(1.0);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn shifted_channels(input: &RgbImage, scale: u32, radius: u32) -> RgbImage {
        let (w, h) = input.dimensions();
        RgbImage::from_fn(w * scale, h * scale, |x, y| {
            let (x, y) = (x / scale, y / scale);
            Rgb([
                input.get_pixel(x.saturating_sub(radius), y.saturating_sub(radius))[0],
                input.get_pixel((x + radius).min(w - 1), (y + radius).min(h - 1))[1],
                input.get_pixel(x, y)[2],
            ])
        })
    }

    #[test]
    fn fractional_resizing_preserves_the_full_filter_and_prediction_neighborhood() -> Result<()> {
        let image = RgbImage::from_fn(2459, 13, |x, y| {
            Rgb([(x * 13 + y) as u8, (x + y * 101) as u8, (x * y) as u8])
        });
        let turned = imageops::rotate90(&image);
        let cancel = AtomicBool::new(false);
        for (input, target) in [(&image, (3191, 17)), (&turned, (17, 3191))] {
            for native in [2, 4] {
                let mut expected = RgbImage::new(target.0, target.1);
                Resizer::new().resize(&shifted_channels(input, native, 26), &mut expected, None)?;
                let mut calls = 0;
                let mut steps = Vec::new();
                let result = upscale(
                    input,
                    native,
                    target,
                    26,
                    &cancel,
                    &mut |v| steps.push(v),
                    |patch, progress| {
                        assert!(patch.width().max(patch.height()) * native <= PATCH_EDGE);
                        calls += 1;
                        progress(0.0);
                        progress(0.5);
                        progress(0.2);
                        progress(1.0);
                        Ok(shifted_channels(patch, native, 26))
                    },
                )?;
                assert!(calls > 1);
                assert_eq!(steps.first(), Some(&0.0));
                assert_eq!(steps.last(), Some(&1.0));
                assert!(steps.windows(2).all(|pair| pair[0] < pair[1]));
                assert_eq!(result.dimensions(), target);
                for (&value, &reference) in result.as_raw().iter().zip(expected.as_raw()) {
                    assert!(value.abs_diff(reference) <= 1);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn native_size_preserves_subpixel_positions_even_at_unaligned_splits() -> Result<()> {
        let input = RgbImage::from_fn(1097, 5, |x, y| Rgb([x as u8, y as u8, 0]));
        let shuffle = |src: &RgbImage| {
            RgbImage::from_fn(src.width() * 4, src.height() * 4, |x, y| {
                let mut color = *src.get_pixel(x / 4, y / 4);
                color[2] = ((y % 4) * 4 + x % 4) as u8;
                color
            })
        };
        let expected = shuffle(&input);
        let result = upscale(
            &input,
            4,
            expected.dimensions(),
            18,
            &AtomicBool::new(false),
            &mut |_| {},
            |patch, _| Ok(shuffle(patch)),
        )?;
        assert_eq!(result, expected);
        Ok(())
    }

    #[test]
    fn large_photos_and_panoramas_have_bounded_contiguous_patches() {
        for (source, target) in [
            (4000, 8000),
            (3000, 6000),
            (4907, 9871),
            (65535, 65535),
            (65535, 12001),
            (65535, 1),
        ] {
            for native in [2, 4] {
                let axis = Axis::new(source, target, native, 50);
                let mut next = 0;
                for span in axis.spans {
                    assert_eq!(span.dest, next);
                    assert!(span.source + span.source_len <= source);
                    assert!(span.source_len * native <= PATCH_EDGE);
                    assert!(span.crop >= 0.0 && span.crop_len > 0.0);
                    assert!(span.crop + span.crop_len <= f64::from(span.source_len * native));
                    let global = f64::from(span.source * native) + span.crop;
                    let reference =
                        f64::from(next) * f64::from(source * native) / f64::from(axis.size);
                    assert!((global - reference).abs() < 1e-8);
                    next += span.dest_len;
                }
                assert_eq!(next, axis.size);
            }
        }
    }

    #[test]
    fn extreme_reductions_use_bounded_intermediates() -> Result<()> {
        let color = Rgb([83, 17, 197]);
        let input = RgbImage::from_pixel(20_001, 1, color);
        let output = upscale(
            &input,
            4,
            (1, 1),
            18,
            &AtomicBool::new(false),
            &mut |_| {},
            |patch, _| {
                assert!(patch.width() * 4 <= PATCH_EDGE);
                Ok(shifted_channels(patch, 4, 18))
            },
        )?;
        assert_eq!(output.dimensions(), (1, 1));
        assert_eq!(*output.get_pixel(0, 0), color);
        Ok(())
    }

    #[test]
    fn cancellation_and_bad_prediction_sizes_stop_before_the_next_patch() {
        let input = RgbImage::new(2301, 3);
        let cancel = AtomicBool::new(false);
        for interrupt in [false, true] {
            let mut calls = 0;
            let err = upscale(
                &input,
                4,
                (4602, 6),
                26,
                &cancel,
                &mut |v| cancel.store(interrupt && v > 0.0, Ordering::Relaxed),
                |patch, report| {
                    calls += 1;
                    report(0.5);
                    Ok(patch.clone())
                },
            )
            .unwrap_err();
            assert_eq!(calls, 1);
            assert_eq!(err.to_string() == "Cancelled", interrupt);
        }
    }
}
