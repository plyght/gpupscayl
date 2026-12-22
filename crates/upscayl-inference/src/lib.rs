mod model;
mod tiles;
mod winograd;

pub use model::{Pulse, magic_kernel, validate};
pub use tiles::run_tiled;
pub use winograd::transform_filter;

use anyhow::Result;
use image::RgbImage;
use rayon::prelude::*;
use std::{path::Path, sync::atomic::AtomicBool};
use tiles::check_cancel;
use winograd::{Activation, Conv, Workspace};

pub struct CpuPulse {
    stem: Conv,
    blocks: Vec<[Conv; 2]>,
    head: Conv,
    bias: Vec<f32>,
    kernel: Vec<f32>,
    channels: usize,
    scale: usize,
    overlap: u32,
}

impl CpuPulse {
    pub fn load(path: &Path) -> Result<Self> {
        let weights = Pulse::load(path)?;
        let overlap = weights.overlap();
        let c = weights.channels;
        Ok(Self {
            stem: Conv::new(3, c, &weights.stem),
            blocks: weights
                .blocks
                .into_iter()
                .map(|block| block.map(|w| Conv::new(c, c, &w)))
                .collect(),
            head: Conv::new(c, weights.bias.len(), &weights.head),
            bias: weights.bias,
            kernel: magic_kernel(weights.scale),
            channels: c,
            scale: weights.scale as usize,
            overlap,
        })
    }

    pub fn upscale(
        &self,
        input: &RgbImage,
        tile_size: u32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<RgbImage> {
        check_cancel(cancel)?;
        let halo = 2 * self.overlap;
        let span = match self.channels {
            1..=64 => 256,
            65..=96 => 224,
            _ => 192,
        };
        let limit = if tile_size == 0 {
            span - halo
        } else {
            tile_size.min(span - halo)
        };
        let fit = |length: u32| {
            let inner = length.saturating_sub(halo).max(1);
            inner.div_ceil(inner.div_ceil(limit))
        };
        let tile = (fit(input.width()), fit(input.height()));
        let width = input.width().min(tile.0 + halo) as usize;
        let height = input.height().min(tile.1 + halo) as usize;
        let pixels = width * height;
        let mut conv = Workspace::new(width, height);
        let mut stem = vec![0.0; pixels * self.channels];
        let mut features = vec![0.0; stem.len()];
        let mut hidden = vec![0.0; pixels * self.channels.max(self.bias.len())];
        tiles::predict_tiled(
            input,
            self.scale as u32,
            tile,
            self.overlap,
            cancel,
            progress,
            |input, w, h, report| {
                conv.convolve(&self.stem, input, &mut stem, Activation::Linear)?;
                features.copy_from_slice(&stem);
                for (i, [first, second]) in self.blocks.iter().enumerate() {
                    check_cancel(cancel)?;
                    let layer = &mut hidden[..stem.len()];
                    conv.convolve(first, &features, layer, Activation::Relu)?;
                    check_cancel(cancel)?;
                    conv.convolve(second, layer, &mut features, Activation::Residual)?;
                    report((i + 1) as f32 / (self.blocks.len() + 1) as f32);
                }
                check_cancel(cancel)?;
                for (value, skip) in features.iter_mut().zip(&stem) {
                    *value += skip;
                }
                let residual = &mut hidden[..pixels * self.bias.len()];
                conv.convolve(&self.head, &features, residual, Activation::Linear)?;
                check_cancel(cancel)?;
                Ok(self.reconstruct(input, residual, w, h))
            },
        )
    }

    fn reconstruct(&self, input: &[f32], residual: &[f32], w: usize, h: usize) -> Vec<f32> {
        let s = self.scale;
        let pixels = w * h;
        let mut output = vec![0.0; pixels * 3 * s * s];
        output
            .par_chunks_mut(w * s * s)
            .enumerate()
            .for_each(|(i, rows)| {
                let c = i / h;
                let y = i % h;
                let plane = &input[c * pixels..(c + 1) * pixels];
                for x in 0..w {
                    let grid: [[f32; 5]; 5] = std::array::from_fn(|dy| {
                        let cy = (y + dy).saturating_sub(2).min(h - 1);
                        std::array::from_fn(|dx| {
                            plane[cy * w + (x + dx).saturating_sub(2).min(w - 1)]
                        })
                    });
                    for dy in 0..s {
                        for dx in 0..s {
                            let p = (c * s + dy) * s + dx;
                            let kernel = &self.kernel[25 * p..25 * (p + 1)];
                            let base = grid
                                .as_flattened()
                                .iter()
                                .zip(kernel)
                                .map(|(a, b)| a * b)
                                .sum::<f32>();
                            rows[(dy * w + x) * s + dx] =
                                base + (residual[p * pixels + y * w + x] + self.bias[p]);
                        }
                    }
                }
            });
        output
    }
}

pub fn pulse(
    input: &RgbImage,
    weights: &Path,
    tile_size: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<RgbImage> {
    check_cancel(cancel)?;
    CpuPulse::load(weights)?.upscale(input, tile_size, cancel, progress)
}

#[cfg(test)]
mod tests;
