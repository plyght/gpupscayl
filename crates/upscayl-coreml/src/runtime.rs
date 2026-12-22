use crate::session::Session;
use anyhow::{Context, Result, ensure};
use coreml_rs::{
    CacheConfig, ComputePlatform, CoreMLModel, FallbackPolicy, FeatureMap, FeatureValue, MLArray,
    ModelOptions, PredictOptions,
};
use directories::ProjectDirs;
use image::RgbImage;
use ndarray::Array4;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use upscayl_inference::{Pulse, run_tiled};

pub(super) fn load(spec: Vec<u8>, cache_dir: Option<PathBuf>) -> Result<CoreMLModel> {
    let options = ModelOptions {
        compute_platform: ComputePlatform::CpuAndANE,
        fallback_policy: FallbackPolicy::Ordered {
            order: vec![ComputePlatform::CpuAndANE, ComputePlatform::CpuAndGpu],
            retry_on_predict: true,
        },
        load_timeout: Some(Duration::from_secs(120)),
        cache: cache_dir.map(|dir| CacheConfig {
            dir,
            max_entries: Some(16),
            ..Default::default()
        }),
        ..Default::default()
    };
    let cached = || -> Result<CoreMLModel> {
        let mut source = tempfile::Builder::new().suffix(".mlmodel").tempfile()?;
        source.write_all(&spec)?;
        Ok(CoreMLModel::load_path(source.path(), &options)?)
    };
    cached().or_else(|error| {
        CoreMLModel::load_bytes(spec, &options)
            .with_context(|| format!("Core ML could not load PULSE from disk ({error}) or memory"))
    })
}

pub(super) fn predict(
    model: &CoreMLModel,
    input: &[f32],
    width: usize,
    height: usize,
    scale: usize,
) -> Result<Vec<f32>> {
    let tile = Array4::from_shape_vec((1, 3, height, width), input.to_vec())?;
    let features = FeatureMap::from([(
        "input".into(),
        FeatureValue::MultiArray(MLArray::Float32Array(tile.into_dyn())),
    )]);
    let mut result = model
        .predict(&features, &PredictOptions::default())
        .context("Core ML could not process this tile")?;
    let Some(FeatureValue::MultiArray(array)) = result.remove("output") else {
        anyhow::bail!("Core ML returned no PULSE output");
    };
    let pixels = array.try_into_f32()?;
    ensure!(
        pixels.shape() == [1, 3, height * scale, width * scale] && pixels.is_standard_layout(),
        "Core ML returned an unexpected tile shape"
    );
    let (pixels, offset) = pixels.into_raw_vec_and_offset();
    ensure!(offset == Some(0), "Core ML returned an offset buffer");
    Ok(pixels)
}

pub struct CoreMlPulse {
    session: Session<CoreMLModel>,
    cache_dir: Option<PathBuf>,
}

impl CoreMlPulse {
    pub fn new(pulse: Pulse) -> Self {
        Self {
            session: Session::new(pulse),
            cache_dir: ProjectDirs::from("org", "upscayl", "Upscayl GPUI")
                .map(|dirs| dirs.cache_dir().join("CoreML")),
        }
    }

    pub fn upscale(
        &mut self,
        input: &RgbImage,
        tile_size: u32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<RgbImage> {
        let scale = self.session.scale;
        let tile = if tile_size == 0 { 192 } else { tile_size };
        run_tiled(
            input,
            scale,
            tile,
            self.session.overlap,
            cancel,
            progress,
            |input, width, height| {
                self.session.with_model(
                    (width as u32, height as u32),
                    cancel,
                    |spec| load(spec, self.cache_dir.clone()),
                    |model| predict(model, input, width, height, scale as usize),
                )
            },
        )
    }
}

pub fn pulse(
    input: &RgbImage,
    weights: &Path,
    tile_size: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<RgbImage> {
    ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
    CoreMlPulse::new(Pulse::load(weights)?).upscale(input, tile_size, cancel, progress)
}
