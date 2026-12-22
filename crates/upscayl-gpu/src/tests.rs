use super::*;
use image::Rgb;
use naga::back::hlsl;
use upscayl_inference::CpuPulse;

#[test]
fn shader_validates() -> Result<()> {
    let source = include_str!("pulse.wgsl");
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|err| anyhow::anyhow!(err.emit_to_string(source)))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|err| anyhow::anyhow!(err.emit_to_string(source)))?;
    let mut text = String::new();
    let translation = hlsl::Writer::new(&mut text, &Default::default(), &Default::default())
        .write(&module, &info, None)?;
    assert_eq!(translation.entry_point_names.len(), 4);
    for name in translation.entry_point_names {
        assert!(text.contains(&name?));
    }
    Ok(())
}

#[test]
fn packs_input_major_filters_and_pads_output_groups() -> Result<()> {
    let filters = (0..2 * 5 * 9).map(|i| i as f32).collect::<Vec<_>>();
    let packed = pack(2, 5, &filters)?;
    assert_eq!(packed.len(), 36 * 2 * 8);
    for (i, kernel) in filters.as_chunks::<9>().0.iter().enumerate() {
        for (k, value) in transform_filter(*kernel).into_iter().enumerate() {
            let row = &packed[(k * 2 + i % 2) * 8..][..8];
            assert_eq!(row[i / 2], value);
            assert_eq!(&row[5..], &[0.0; 3]);
        }
    }
    Ok(())
}

fn pattern(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        Rgb([
            (31 * x + 7 * y) as u8,
            (11 * x * y + 107) as u8,
            (17 * y + x * x) as u8,
        ])
    })
}

fn synthetic() -> Pulse {
    let mut stem = vec![0.0; 5 * 3 * 9];
    stem[4 * 3 * 9 + 4] = 1.0;
    let mut first = vec![0.0; 5 * 5 * 9];
    first[4 * 9 + 4] = 1.0;
    first[(5 + 4) * 9 + 4] = -1.0;
    let mut second = vec![0.0; 5 * 5 * 9];
    second[4 * 5 * 9 + 4] = 1.0;
    second[(4 * 5 + 1) * 9 + 4] = 1.0;
    let mut head = vec![0.0; 12 * 5 * 9];
    for phase in 0..12 {
        head[(phase * 5 + 4) * 9 + 4] = 1.0 / 32.0;
    }
    Pulse {
        scale: 2,
        channels: 5,
        stem,
        blocks: vec![[first, second]; 2],
        head,
        bias: (0..12).map(|p| (p as f32 - 6.0) * 0.005).collect(),
    }
}

#[test]
fn tiled_residual_reconstruction_and_cancellation() -> Result<()> {
    let Some(gpu) = Gpu::open(true, None)? else {
        return Ok(());
    };
    let engine = GpuPulse::new(gpu, synthetic())?;
    let cancel = AtomicBool::new(true);
    let input = pattern(19, 17);
    assert!(
        engine
            .upscale(&input, 4, &cancel, &mut |_| panic!())
            .is_err()
    );
    cancel.store(false, Ordering::Relaxed);
    let result = engine.upscale(&input, 4, &cancel, &mut |step| {
        if step > 0.0 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    cancel.store(false, Ordering::Relaxed);
    let mut steps = Vec::new();
    let output = engine.upscale(&input, 4, &cancel, &mut |p| steps.push(p))?;
    assert_eq!(steps, [0.0, 0.25, 0.5, 0.75, 1.0]);
    assert_eq!(output.dimensions(), (38, 34));
    let kernel = magic_kernel(2);
    for (x, y, pixel) in output.enumerate_pixels() {
        let residual = input.get_pixel(x / 2, y / 2)[0] as f32 * 5.0 / 32.0;
        for channel in 0..3 {
            let phase = channel * 4 + ((y % 2) * 2 + x % 2) as usize;
            let mut value = residual + (phase as f32 - 6.0) * 0.005 * 255.0;
            for dy in 0..5 {
                for dx in 0..5 {
                    let sx = (x / 2 + dx).saturating_sub(2).min(input.width() - 1);
                    let sy = (y / 2 + dy).saturating_sub(2).min(input.height() - 1);
                    value += input.get_pixel(sx, sy)[channel] as f32
                        * kernel[phase * 25 + (dy * 5 + dx) as usize];
                }
            }
            assert!(pixel[channel].abs_diff(value.round() as u8) <= 1);
        }
    }
    Ok(())
}

#[test]
fn rejects_invalid_weights() -> Result<()> {
    let invalid = tempfile::NamedTempFile::new()?;
    for allow_software in [false, true] {
        let error = GpuPulse::load(invalid.path(), allow_software)
            .err()
            .context("Accepted invalid weights")?;
        eprintln!("Software allowed {allow_software}, {error}");
    }
    Ok(())
}

#[test]
fn missing_adapter_does_not_fall_back_to_another_gpu() -> Result<()> {
    let weights = tempfile::NamedTempFile::new()?;
    let missing = "vulkan-ffff-ffff-missing";
    let error = GpuPulse::load_on(weights.path(), true, Some(missing))
        .err()
        .context("Missing adapter was accepted")?
        .to_string();
    assert!(error.contains(missing) && error.contains("unavailable"));
    Ok(())
}

#[test]
fn enumerated_software_requires_explicit_opt_in() -> Result<()> {
    let list = adapters();
    assert_eq!(list, adapters());
    if list.iter().all(|adapter| !adapter.hardware) {
        assert!(Gpu::open(false, None)?.is_none());
    }
    for adapter in list.iter().filter(|a| !a.hardware) {
        let error = Gpu::open(false, Some(&adapter.id))
            .err()
            .context("Software adapter was accepted without opt-in")?
            .to_string();
        assert!(error.contains("software adapter") && error.contains(&adapter.name));
    }
    Ok(())
}

#[test]
fn compare_installed_models() -> Result<()> {
    let Some(directory) = std::env::var_os("UPSCAYL_GPU_TEST_MODELS") else {
        return Ok(());
    };
    let mut paths = std::fs::read_dir(directory)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| path.extension().is_some_and(|v| v == "safetensors"));
    paths.sort();
    ensure!(
        !paths.is_empty(),
        "No PULSE models in UPSCAYL_GPU_TEST_MODELS"
    );
    let mut tested_scales = [false; 5];
    let cancel = AtomicBool::new(false);
    let list = adapters();
    ensure!(!list.is_empty(), "No compatible PULSE adapters");
    for (path, adapter) in paths.iter().zip(list.iter().cycle()) {
        let cpu = CpuPulse::load(path)?;
        let gpu = GpuPulse::load_on(path, true, Some(&adapter.id))?;
        assert_eq!(gpu.name(), adapter.name);
        let mut cases = vec![(17, 11, 0)];
        if !tested_scales[gpu.scale as usize] {
            cases.extend([(1, 1, 0), (61, 43, 20), (97, 57, u32::MAX)]);
            tested_scales[gpu.scale as usize] = true;
        }
        if path
            .file_name()
            .is_some_and(|file| file == "4x_pulse_fast.safetensors")
        {
            cases.push((256, 256, 0));
        }
        for (width, height, tile) in cases {
            let input = pattern(width, height);
            let reference = cpu.upscale(&input, tile, &cancel, &mut |_| {})?;
            let actual = gpu.upscale(&input, tile, &cancel, &mut |_| {})?;
            assert_eq!(reference.dimensions(), actual.dimensions());
            let errors = reference
                .iter()
                .zip(actual.iter())
                .map(|(a, b)| a.abs_diff(*b));
            let max_error = errors.clone().max().unwrap();
            let mean_error = errors.map(f64::from).sum::<f64>() / actual.len() as f64;
            eprintln!(
                "{} on {} {}, {width}×{height}, maximum error {max_error}, mean {mean_error:.6}",
                path.display(),
                adapter.id,
                gpu.name()
            );
            assert!(max_error <= 1 && mean_error < 0.01);
        }
    }
    Ok(())
}
