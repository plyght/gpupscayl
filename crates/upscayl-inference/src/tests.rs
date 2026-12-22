use super::*;
use half::{bf16, f16};
use image::Rgb;
use safetensors::{Dtype, serialize, tensor::TensorView};
use std::{io::Write, sync::atomic::Ordering};
use tempfile::NamedTempFile;

fn model(scale: usize, dtype: Dtype, multiplier: f32) -> NamedTempFile {
    let phases = scale * scale;
    let mut stem = vec![0.0; 27];
    stem[4] = 1.0;
    let mut head = vec![0.0; 3 * phases * 9];
    let mut bias = vec![0.0; 3 * phases];
    for p in 0..phases {
        head[9 * p + 4] = multiplier;
        bias[p + phases] = p as f32 / 255.0;
    }
    let mut center = vec![0.0; 9];
    center[4] = 1.0;
    let tensors = [
        ("stem.weight", vec![1, 3, 3, 3], stem),
        ("body.0.conv1.weight", vec![1, 1, 3, 3], center.clone()),
        ("body.0.conv2.weight", vec![1, 1, 3, 3], center),
        ("head.0.weight", vec![3 * phases, 1, 3, 3], head),
        ("head.0.bias", vec![3 * phases], bias),
    ]
    .map(|(name, shape, values)| {
        let bytes: Vec<u8> = match dtype {
            Dtype::F16 => values
                .iter()
                .flat_map(|&v| f16::from_f32(v).to_le_bytes())
                .collect(),
            Dtype::BF16 => values
                .iter()
                .flat_map(|&v| bf16::from_f32(v).to_le_bytes())
                .collect(),
            _ => values.iter().flat_map(|v| v.to_le_bytes()).collect(),
        };
        (name, shape, bytes)
    });
    let views = tensors
        .iter()
        .map(|(name, shape, bytes)| (*name, TensorView::new(dtype, shape.clone(), bytes).unwrap()));
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(&serialize(views, None).unwrap()).unwrap();
    file
}

#[test]
fn block_residual_and_subpixel_order_for_supported_precisions() -> Result<()> {
    for dtype in [Dtype::F16, Dtype::BF16, Dtype::F32] {
        for scale in [2, 4] {
            let weights = model(scale as usize, dtype, 0.5);
            assert_eq!(validate(weights.path())?, scale);
            let input = RgbImage::from_pixel(1, 1, Rgb([40, 100, 235]));
            let sr = pulse(
                &input,
                weights.path(),
                0,
                &AtomicBool::new(false),
                &mut |_| {},
            )?;
            assert_eq!(sr.dimensions(), (scale, scale));
            for (phase, color) in sr.pixels().enumerate() {
                assert_eq!(*color, Rgb([100, 100 + phase as u8, 235]));
            }
        }
    }
    Ok(())
}

#[test]
fn invalid_models_are_rejected_before_inference() -> Result<()> {
    assert!(validate(model(2, Dtype::I32, 1.0).path()).is_err());
    assert!(validate(model(3, Dtype::F32, 1.0).path()).is_err());
    assert!(validate(model(4, Dtype::F32, f32::NAN).path()).is_err());
    let truncated = model(4, Dtype::F32, 1.0);
    truncated.as_file().set_len(75)?;
    assert!(validate(truncated.path()).is_err());
    let huge = NamedTempFile::new()?;
    huge.as_file().set_len(33 * 1024 * 1024)?;
    assert!(validate(huge.path()).is_err());
    Ok(())
}

#[test]
fn each_kernel_phase_preserves_flat_color() {
    for s in [2, 4] {
        let values = magic_kernel(s);
        assert_eq!(values.len(), 3 * (s * s) as usize * 25);
        for phase in values.as_chunks::<25>().0 {
            assert!((phase.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        }
    }
}

#[test]
fn fixed_size_tiles_cover_odd_dimensions_once_without_seams() -> Result<()> {
    let input = RgbImage::from_fn(37, 21, |x, y| Rgb([(3 * x) as u8, (7 * y) as u8, 241]));
    let mut progress = Vec::new();
    let cancel = AtomicBool::new(false);
    let output = run_tiled(
        &input,
        1,
        10,
        3,
        &cancel,
        &mut |v| progress.push(v),
        |rgb, w, h| {
            assert_eq!((w, h), (16, 16));
            Ok(rgb.to_vec())
        },
    )?;
    assert_eq!(output, input);
    assert_eq!(progress.len(), 9);
    assert_eq!(progress[0], 0.0);
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.windows(2).all(|p| p[0] < p[1]));
    Ok(())
}

#[test]
fn tiled_and_whole_predictions_match_at_borders_and_intersections() -> Result<()> {
    let weights = model(4, Dtype::F32, 0.25);
    let input = RgbImage::from_fn(29, 33, |x, y| {
        Rgb([(x * y) as u8, (7 * y) as u8, (9 * x) as u8])
    });
    let cancel = AtomicBool::new(false);
    let whole = pulse(&input, weights.path(), 0, &cancel, &mut |_| {})?;
    let tiled = pulse(&input, weights.path(), 11, &cancel, &mut |_| {})?;
    assert_eq!(whole.dimensions(), (116, 132));
    assert!(
        whole
            .as_raw()
            .iter()
            .zip(tiled.as_raw())
            .all(|(&a, &b)| a.abs_diff(b) <= 1)
    );
    Ok(())
}

#[test]
fn cancellation_stops_at_the_next_tile() {
    let cancel = AtomicBool::new(false);
    let input = RgbImage::new(21, 17);
    let mut calls = 0;
    let result = run_tiled(
        &input,
        1,
        9,
        1,
        &cancel,
        &mut |progress| {
            if progress > 0.0 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
        |rgb, _, _| {
            calls += 1;
            Ok(rgb.to_vec())
        },
    );
    assert_eq!(calls, 1);
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert!(
        pulse(&input, Path::new(""), 0, &cancel, &mut |_| {})
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
}

#[test]
fn prepared_model_can_resume_on_a_new_image_after_cancellation() -> Result<()> {
    let prepared = CpuPulse::load(model(2, Dtype::F32, 0.5).path())?;
    let cancel = AtomicBool::new(false);
    let mut steps = Vec::new();
    let result = prepared.upscale(&RgbImage::new(51, 42), 0, &cancel, &mut |v| {
        steps.push(v);
        if v > 0.0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(steps, [0.0, 0.5]);
    cancel.store(false, Ordering::Relaxed);
    for (w, h) in [(1, 90), (37, 1), (263, 49)] {
        let image = RgbImage::from_pixel(w, h, Rgb([40, 100, 235]));
        let mut last = -1.0;
        let output = prepared.upscale(&image, 0, &cancel, &mut |v| {
            assert!(v > last);
            last = v;
        })?;
        assert_eq!(last, 1.0);
        assert_eq!(output.dimensions(), (2 * w, 2 * h));
        for (x, y, color) in output.enumerate_pixels() {
            let phase = (2 * (y % 2) + x % 2) as u8;
            assert_eq!(*color, Rgb([100, 100 + phase, 235]));
        }
    }
    Ok(())
}

#[test]
fn invalid_shapes_and_pixels_return_errors() {
    let cancel = AtomicBool::new(false);
    let test = |w: u32, tile: u32, values: Vec<f32>| {
        run_tiled(
            &RgbImage::new(w, 1),
            2,
            tile,
            0,
            &cancel,
            &mut |_| {},
            |_, _, _| Ok(values.clone()),
        )
    };
    assert!(test(0, 1, vec![]).is_err());
    assert!(test(1, 0, vec![]).is_err());
    assert!(test(1, 1, vec![0.0; 11]).is_err());
    assert!(test(1, 1, vec![f32::INFINITY; 12]).is_err());
}

#[test]
fn winograd_matches_scalar_convolution_with_zero_padding() -> Result<()> {
    for (w, h) in [
        (1, 1),
        (2, 7),
        (5, 3),
        (8, 8),
        (17, 15),
        (27, 95),
        (79, 121),
    ] {
        let values = |n| {
            (0..n)
                .map(|i| ((i * 37 % 29) as f32 - 14.0) / 15.0)
                .collect::<Vec<_>>()
        };
        let weights = values(3 * 2 * 9);
        let input = values(w * h * 3);
        let mut result = vec![0.0; w * h * 2];
        let layer = Conv::new(3, 2, &weights);
        Workspace::new(w, h).convolve(&layer, &input, &mut result, Activation::Linear)?;
        for c in 0..2 {
            for y in 0..h {
                for x in 0..w {
                    let mut expected = 0.0;
                    for i in 0..3 {
                        for dy in 0..3 {
                            for dx in 0..3 {
                                if !(1..=w).contains(&(x + dx)) || !(1..=h).contains(&(y + dy)) {
                                    continue;
                                }
                                let v = input[(i * h + y + dy - 1) * w + x + dx - 1];
                                expected += v * weights[((c * 3 + i) * 3 + dy) * 3 + dx];
                            }
                        }
                    }
                    assert!((expected - result[(c * h + y) * w + x]).abs() < 0.0001);
                }
            }
        }
    }
    Ok(())
}
