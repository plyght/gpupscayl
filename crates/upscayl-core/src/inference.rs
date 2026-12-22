use crate::{Options, files};
use anyhow::{Context, Result, ensure};
use image::{DynamicImage, GenericImageView, GrayImage, RgbImage, Rgba, RgbaImage, imageops};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub hardware: bool,
}

pub fn adapters() -> Vec<Adapter> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        upscayl_gpu::adapters()
            .into_iter()
            .map(|adapter| Adapter {
                id: adapter.id,
                name: adapter.name,
                hardware: adapter.hardware,
            })
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    #[default]
    Auto,
    Cpu,
    CoreMl,
    Gpu,
}

impl Engine {
    pub const HAS_COREML: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    pub const HAS_GPU: bool = cfg!(any(target_os = "linux", target_os = "windows"));

    pub fn supported(self) -> bool {
        match self {
            Self::CoreMl => Self::HAS_COREML,
            Self::Gpu => Self::HAS_GPU,
            _ => true,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Cpu => "CPU",
            Self::CoreMl => "Core ML",
            Self::Gpu => "GPU",
        }
    }

    pub fn preferred(self) -> Self {
        match self {
            Self::Auto if Self::HAS_COREML => Self::CoreMl,
            Self::Auto if Self::HAS_GPU => Self::Gpu,
            Self::Auto => Self::Cpu,
            other => other,
        }
    }
}

pub(crate) struct Inference<'a> {
    pub options: &'a Options,
    pub weights: &'a Path,
    pub native: u32,
    pub overlap: u32,
    pub cancel: &'a AtomicBool,
    pub engine: Engine,
    pub cpu: Option<upscayl_inference::CpuPulse>,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub coreml: Option<upscayl_coreml::CoreMlPulse>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub gpu: Option<upscayl_gpu::GpuPulse>,
}

pub(crate) enum Update {
    Progress(f32),
    #[cfg(any(
        target_os = "linux",
        target_os = "windows",
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    Notice(String),
}

impl Inference<'_> {
    pub fn pass(
        &mut self,
        image: DynamicImage,
        target: (u32, u32),
        mut report: impl FnMut(Update),
    ) -> Result<DynamicImage> {
        let (w, h) = image.dimensions();
        let native_size = (w * self.native, h * self.native);
        let pixels = u64::from(native_size.0) * u64::from(native_size.1);
        let split = files::validate_size(native_size.0, native_size.1).is_err()
            || (target != native_size && pixels > 40_000_000)
            || (self.options.tta && pixels > 24_000_000);
        let (input, alpha) = channels(image);
        let rgb = if split {
            let report = std::cell::RefCell::new(&mut report);
            crate::strips::upscale(
                &input,
                self.native,
                target,
                self.overlap,
                self.cancel,
                &mut |f| report.borrow_mut()(Update::Progress(f)),
                |patch, progress| {
                    self.predict_patch(patch, &mut |update| match update {
                        Update::Progress(f) => progress(f),
                        #[cfg(any(
                            target_os = "linux",
                            target_os = "windows",
                            all(target_os = "macos", target_arch = "aarch64")
                        ))]
                        other => report.borrow_mut()(other),
                    })
                },
            )?
        } else {
            let rgb = self.predict_patch(&input, &mut report)?;
            ensure!(
                rgb.dimensions() == native_size,
                "Model returned unexpected dimensions"
            );
            rgb
        };
        drop(input);
        ensure!(!self.cancel.load(Ordering::Relaxed), "Cancelled");
        let output = DynamicImage::ImageRgb8(rgb);
        let output = if target == output.dimensions() {
            output
        } else {
            files::resize(&output, target.0, target.1)?
        };
        let Some(alpha) = alpha else {
            return Ok(output);
        };
        let alpha =
            files::resize(&DynamicImage::ImageLuma8(alpha), target.0, target.1)?.into_luma8();
        let rgb = output.into_rgb8();
        let result = RgbaImage::from_fn(target.0, target.1, |x, y| {
            let [r, g, b] = rgb.get_pixel(x, y).0;
            Rgba([r, g, b, alpha.get_pixel(x, y)[0]])
        });
        Ok(DynamicImage::ImageRgba8(result))
    }

    fn predict_patch(
        &mut self,
        input: &RgbImage,
        report: &mut dyn FnMut(Update),
    ) -> Result<RgbImage> {
        if self.options.tta {
            self.augment(input, report)
        } else {
            self.predict(input, report)
        }
    }

    fn predict(&mut self, input: &RgbImage, report: &mut dyn FnMut(Update)) -> Result<RgbImage> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if self.engine == Engine::CoreMl {
            let result = self
                .coreml
                .as_mut()
                .context("Core ML was not prepared")?
                .upscale(input, self.options.tile_size, self.cancel, &mut |f| {
                    report(Update::Progress(f))
                });
            match result {
                Err(e)
                    if self.options.engine == Engine::Auto
                        && !self.cancel.load(Ordering::Relaxed) =>
                {
                    report(Update::Notice(format!(
                        "Core ML failed. Continuing on CPU. {e:#}"
                    )));
                    self.coreml = None;
                    self.engine = Engine::Cpu;
                }
                other => return other,
            }
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if self.engine == Engine::Gpu {
            let result = (|| {
                if self.gpu.is_none() {
                    let gpu = upscayl_gpu::GpuPulse::load_on(
                        self.weights,
                        self.options.engine == Engine::Gpu,
                        self.options.adapter.as_deref(),
                    )?;
                    report(Update::Notice(format!("Using {}", gpu.name())));
                    self.gpu = Some(gpu);
                }
                self.gpu.as_ref().unwrap().upscale(
                    input,
                    self.options.tile_size,
                    self.cancel,
                    &mut |f| report(Update::Progress(f)),
                )
            })();
            match result {
                Err(e)
                    if self.options.engine == Engine::Auto
                        && !self.cancel.load(Ordering::Relaxed) =>
                {
                    report(Update::Notice(format!("Using CPU. {e:#}")));
                    self.gpu = None;
                    self.engine = Engine::Cpu;
                }
                other => return other,
            }
        }
        ensure!(
            self.engine == Engine::Cpu,
            "{} is unavailable on this system",
            self.engine.label()
        );
        if self.cpu.is_none() {
            self.cpu = Some(upscayl_inference::CpuPulse::load(self.weights)?);
        }
        self.cpu
            .as_ref()
            .unwrap()
            .upscale(input, self.options.tile_size, self.cancel, &mut |f| {
                report(Update::Progress(f))
            })
    }

    fn augment(&mut self, input: &RgbImage, report: &mut dyn FnMut(Update)) -> Result<RgbImage> {
        let width = input.width() * self.native;
        let height = input.height() * self.native;
        let mut sums = vec![0_u16; width as usize * height as usize * 3];
        for n in 0..8 {
            ensure!(!self.cancel.load(Ordering::Relaxed), "Cancelled");
            let turned = transform(input, n);
            let result = self.predict(&turned, &mut |update| match update {
                Update::Progress(f) => report(Update::Progress((n as f32 + f) / 8.)),
                #[cfg(any(
                    target_os = "linux",
                    target_os = "windows",
                    all(target_os = "macos", target_arch = "aarch64")
                ))]
                other => report(other),
            })?;
            let restored = transform(&result, inverse(n));
            ensure!(
                restored.dimensions() == (width, height),
                "Model returned unexpected dimensions"
            );
            for (sum, value) in sums.iter_mut().zip(restored.into_raw()) {
                *sum += u16::from(value);
            }
        }
        RgbImage::from_raw(
            width,
            height,
            sums.into_iter().map(|s| ((s + 4) / 8) as u8).collect(),
        )
        .context("Failed to combine augmented images")
    }
}

fn transform(image: &RgbImage, index: u8) -> RgbImage {
    let mut out = match index % 4 {
        0 => image.clone(),
        1 => imageops::rotate90(image),
        2 => imageops::rotate180(image),
        _ => imageops::rotate270(image),
    };
    if index >= 4 {
        imageops::flip_horizontal_in_place(&mut out);
    }
    out
}

fn inverse(index: u8) -> u8 {
    match index {
        1 => 3,
        3 => 1,
        other => other,
    }
}

fn channels(image: DynamicImage) -> (RgbImage, Option<GrayImage>) {
    if !image.color().has_alpha() {
        return (image.into_rgb8(), None);
    }
    let rgba = image.into_rgba8();
    let (w, h) = rgba.dimensions();
    let alpha = GrayImage::from_fn(w, h, |x, y| image::Luma([rgba.get_pixel(x, y)[3]]));
    let rgb = RgbImage::from_fn(w, h, |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        if a == 0 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let nx = x.saturating_add_signed(dx);
                    let ny = y.saturating_add_signed(dy);
                    if let Some(p) = rgba.get_pixel_checked(nx, ny)
                        && p[3] > 0
                    {
                        return image::Rgb([p[0], p[1], p[2]]);
                    }
                }
            }
        }
        image::Rgb([r, g, b])
    });
    (rgb, Some(alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_augmentations_are_distinct_and_invertible() {
        let original = RgbImage::from_fn(3, 5, |x, y| image::Rgb([x as u8, y as u8, 0]));
        let mut seen = std::collections::HashSet::new();
        for n in 0..8 {
            let next = transform(&original, n);
            assert_eq!(transform(&next, inverse(n)), original);
            assert!(seen.insert(next.into_raw()));
        }
    }

    #[test]
    fn transparency_does_not_bleed_black_into_edges() {
        let rgba = RgbaImage::from_fn(2, 3, |x, _| {
            if x == 0 {
                Rgba([50, 75, 100, 140])
            } else {
                Rgba([0; 4])
            }
        });
        let (rgb, alpha) = channels(DynamicImage::ImageRgba8(rgba));
        assert_eq!(rgb.get_pixel(1, 0).0, [50, 75, 100]);
        assert_eq!(alpha.unwrap().as_raw(), &[140, 0, 140, 0, 140, 0]);
    }
}
