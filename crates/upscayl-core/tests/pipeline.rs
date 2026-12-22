use anyhow::{Context, Result, bail};
use image::{Rgb, RgbImage, Rgba, RgbaImage};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use upscayl_core::{
    Batch, Engine, Event, Export, Options, Scale, Stage,
    files::{self, Format},
};
use upscayl_models::Model;

fn batch(root: &Path) -> Result<Batch> {
    let models_dir = std::env::var_os("UPSCAYL_MODELS_DIR")
        .map(PathBuf::from)
        .context("Set UPSCAYL_MODELS_DIR to the folder containing the installed weights")?;
    let source = root.join("pattern.png");
    RgbImage::from_fn(23, 17, |x, y| {
        Rgb([(x * 12) as u8, (y * 15) as u8, (x * y) as u8])
    })
    .save(&source)?;
    Ok(Batch {
        inputs: vec![source],
        options: Options {
            model: Model::Fast,
            engine: Engine::Cpu,
            tile_size: 32,
            ..Options::default()
        },
        models_dir,
        output_dir: Some(root.join("Output")),
        download: false,
    })
}

fn exports(batch: &Batch) -> Result<Vec<Export>> {
    let mut results = vec![];
    let mut errors = vec![];
    let mut previous = 0.;
    batch.run(&AtomicBool::new(false), |event| match event {
        Event::Saved(export) => results.push(export),
        Event::Failed(error) => errors.push(error),
        Event::Progress(stage, f) => {
            assert_ne!(stage, Stage::Downloading);
            assert!(
                (previous..=1.).contains(&f),
                "{stage:?} emitted {f} after {previous}"
            );
            previous = f;
        }
        Event::Started(_) => previous = 0.,
        _ => {}
    })?;
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    Ok(results)
}

#[test]
#[ignore = "requires all eight catalog files"]
fn all_native_scales_match_onnx_reference_pixels() -> Result<()> {
    compare_catalog(Engine::Cpu, Engine::Cpu, 1)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires all eight catalog files and Core ML"]
fn apple_silicon_auto_uses_core_ml_and_matches_onnx_reference_pixels() -> Result<()> {
    compare_catalog(Engine::Auto, Engine::CoreMl, 8)
}

fn compare_catalog(requested: Engine, expected: Engine, tolerance: u8) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut b = batch(dir.path())?;
    b.options.engine = requested;
    let image = RgbImage::from_fn(9, 7, |x, y| {
        Rgb([
            (x * 26 + y * 7) as u8,
            ((x + y) * 51) as u8,
            ((x * 23) ^ (y * 33)) as u8,
        ])
    });
    image.save(&b.inputs[0])?;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (model, small) in upscayl_models::variants() {
        let file = model.artifact(small).unwrap();
        let reference = fs::read(fixtures.join(file.filename).with_extension("rgb"))?;
        b.options.model = model;
        b.options.scale.factor = file.scale;
        let output = exports(&b)?.remove(0);
        assert_eq!(output.engine, expected, "{}", file.filename);
        let actual = files::decode(&output.path)?.into_rgb8();
        assert_eq!(actual.dimensions(), (9 * file.scale, 7 * file.scale));
        assert_eq!(actual.len(), reference.len());
        let mut total_error = 0usize;
        for (i, (&a, &r)) in actual.iter().zip(&reference).enumerate() {
            let error = a.abs_diff(r);
            assert!(error <= tolerance, "{} at {i}: {a} vs {r}", file.filename);
            total_error += usize::from(error);
        }
        assert!(
            total_error <= reference.len(),
            "{} mean channel error exceeds 1",
            file.filename
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local PULSE Fast weights"]
fn double_pass_augmentation_and_alpha() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut b = batch(dir.path())?;
    b.options.scale = Scale {
        factor: 2,
        double: true,
        width: None,
    };
    b.options.tta = true;
    let rgba = RgbaImage::from_fn(15, 13, |x, y| {
        Rgba([20, 123, (x * y) as u8, if x < 7 { 0 } else { 255 }])
    });
    rgba.save(&b.inputs[0])?;
    let output = exports(&b)?.remove(0);
    assert_eq!(output.dimensions, (60, 52));
    assert_eq!(output.engine, Engine::Cpu);
    let result = files::decode(&output.path)?.to_rgba8();
    assert_eq!(result.get_pixel(0, 0)[3], 0);
    assert_eq!(result.get_pixel(59, 51)[3], 255);
    assert_eq!(rgba, files::decode(&b.inputs[0])?.to_rgba8());
    Ok(())
}

#[test]
#[ignore = "requires local PULSE Fast weights"]
fn batch_protects_sources_and_handles_duplicate_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut b = batch(dir.path())?;
    b.options.overwrite = true;
    let extra = dir.path().join("another");
    fs::create_dir(&extra)?;
    let second = extra.join("pattern.png");
    fs::copy(&b.inputs[0], &second)?;
    let protected = b.options.destination(&second, b.output_dir.as_deref());
    fs::create_dir_all(protected.parent().unwrap())?;
    fs::copy(&b.inputs[0], &protected)?;
    let data = fs::read(&protected)?;
    b.inputs.extend([second, protected.clone()]);
    let out = exports(&b)?;
    assert_eq!(out.len(), 3);
    assert_ne!(out[0].path, out[1].path);
    assert!(
        out.iter()
            .all(|e| e.path != protected && e.dimensions == (92, 68))
    );
    assert_eq!(fs::read(protected)?, data);
    Ok(())
}

#[test]
#[ignore = "requires local PULSE Fast weights"]
fn custom_width_and_multiple_encoders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut b = batch(dir.path())?;
    b.options.scale.width = Some(67);
    for format in [Format::Png, Format::Jpeg, Format::Webp] {
        b.options.format = format;
        let output = exports(&b)?.remove(0);
        assert_eq!(output.dimensions, (67, 50));
        assert_eq!(files::inspect(&output.path)?, output.dimensions);
        assert_eq!(output.bytes, output.path.metadata()?.len());
    }
    Ok(())
}

#[test]
#[ignore = "requires local PULSE Fast weights"]
fn corrupt_input_does_not_block_later_exports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut b = batch(dir.path())?;
    let damaged = dir.path().join("damaged.png");
    fs::write(&damaged, b"not a png")?;
    b.inputs.insert(0, damaged.clone());
    let mut index = usize::MAX;
    let mut failures = vec![];
    let mut saved = vec![];
    b.run(&AtomicBool::new(false), |event| match event {
        Event::Started(i) => index = i,
        Event::Failed(message) => failures.push((index, message)),
        Event::Saved(export) => saved.push((index, export.path)),
        _ => {}
    })?;
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, 0);
    assert!(!failures[0].1.is_empty());
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, 1);
    assert_eq!(files::inspect(&saved[0].1)?, (92, 68));
    assert_eq!(fs::read(damaged)?, b"not a png");
    assert_eq!(fs::read_dir(b.output_dir.unwrap())?.count(), 1);
    Ok(())
}

#[test]
#[ignore = "requires local PULSE Fast weights"]
fn cancelled_job_leaves_no_partial_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let b = batch(dir.path())?;
    let cancel = AtomicBool::new(false);
    let result = b.run(&cancel, |e| match e {
        Event::Progress(Stage::Processing(_), f) if f > 0.02 => {
            cancel.store(true, Ordering::Relaxed)
        }
        Event::Saved(_) | Event::Failed(_) => panic!("Cancelled image must not reach export"),
        _ => {}
    });
    assert!(cancel.load(Ordering::Relaxed));
    assert_eq!(result.unwrap_err().to_string(), "Cancelled");
    assert!(!b.output_dir.unwrap().exists());
    Ok(())
}
