mod compute;
mod devices;

use anyhow::{Context, Result, ensure};
use compute::{Dispatch, Gpu};
pub use devices::{Adapter, adapters};
use image::RgbImage;
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use upscayl_inference::{Pulse, magic_kernel, run_tiled, transform_filter};
use wgpu::{Buffer, BufferUsages as Usage, ComputePipeline};

pub struct GpuPulse {
    gpu: Gpu,
    scale: u32,
    channels: u32,
    overlap: u32,
    layers: Vec<Layer>,
    kernel: Buffer,
    prepare: ComputePipeline,
    multiply: ComputePipeline,
    restore: ComputePipeline,
    reconstruct: ComputePipeline,
}

#[derive(Clone, Copy)]
#[repr(u32)]
enum Mode {
    Stem = 0,
    Relu = 1,
    Residual = 2,
    Skip = 3,
    Head = 4,
}

struct Layer {
    mode: Mode,
    inputs: u32,
    outputs: u32,
    weights: Buffer,
}

fn pack(inputs: usize, outputs: usize, weights: &[f32]) -> Result<Vec<f32>> {
    let stride = outputs.next_multiple_of(4);
    let mut values = vec![0.0; 36 * inputs * stride];
    for (i, kernel) in weights.as_chunks::<9>().0.iter().enumerate() {
        let channel = i % inputs;
        let output = i / inputs;
        for (k, value) in transform_filter(*kernel).into_iter().enumerate() {
            values[(k * inputs + channel) * stride + output] = value;
        }
    }
    ensure!(
        values.iter().all(|v| v.is_finite()),
        "PULSE filter overflow"
    );
    Ok(values)
}

impl GpuPulse {
    pub fn load(weights: &Path, allow_software: bool) -> Result<Self> {
        Self::load_on(weights, allow_software, None)
    }

    pub fn load_on(weights: &Path, allow_software: bool, adapter: Option<&str>) -> Result<Self> {
        let gpu = Gpu::open(allow_software, adapter)?
            .context("No compatible Vulkan or DirectX 12 GPU found")?;
        Self::new(gpu, Pulse::load(weights)?)
    }

    fn new(gpu: Gpu, model: Pulse) -> Result<Self> {
        let shader = gpu
            .device
            .create_shader_module(wgpu::include_wgsl!("pulse.wgsl"));
        gpu.check()?;
        let pipeline = |entry| -> Result<_> {
            let pipeline = gpu
                .device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                });
            gpu.check()?;
            Ok(pipeline)
        };
        let prepare = pipeline("prepare")?;
        let multiply = pipeline("multiply")?;
        let restore = pipeline("restore")?;
        let reconstruct = pipeline("reconstruct")?;

        let channels = model.channels;
        let mut layers = Vec::with_capacity(2 * model.blocks.len() + 2);
        let mut add = |mode, inputs, outputs, weights: &[f32]| -> Result<()> {
            let packed = pack(inputs, outputs, weights)?;
            layers.push(Layer {
                mode,
                inputs: inputs as u32,
                outputs: outputs as u32,
                weights: gpu.upload("PULSE filters", &packed, Usage::STORAGE)?,
            });
            Ok(())
        };
        add(Mode::Stem, 3, channels, &model.stem)?;
        for (index, [first, second]) in model.blocks.iter().enumerate() {
            add(Mode::Relu, channels, channels, first)?;
            let mode = if index + 1 == model.blocks.len() {
                Mode::Skip
            } else {
                Mode::Residual
            };
            add(mode, channels, channels, second)?;
        }
        add(Mode::Head, channels, model.bias.len(), &model.head)?;
        let mut kernel = magic_kernel(model.scale);
        kernel.extend_from_slice(&model.bias);
        let kernel = gpu.upload("PULSE reconstruction", &kernel, Usage::STORAGE)?;
        gpu.queue.submit([]);
        gpu.check()?;
        Ok(Self {
            gpu,
            scale: model.scale,
            channels: channels as u32,
            overlap: model.overlap(),
            layers,
            kernel,
            prepare,
            multiply,
            restore,
            reconstruct,
        })
    }

    pub fn name(&self) -> &str {
        &self.gpu.name
    }

    pub fn upscale(
        &self,
        input: &RgbImage,
        tile_size: u32,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<RgbImage> {
        self.gpu.check()?;
        let span = match self.channels {
            1..=64 => 256,
            65..=96 => 224,
            _ => 192,
        };
        let limit = span - 2 * self.overlap;
        let tile = if tile_size == 0 {
            limit
        } else {
            tile_size.min(limit)
        };
        let mut workspace = None;
        run_tiled(
            input,
            self.scale,
            tile,
            self.overlap,
            cancel,
            progress,
            |rgb, width, height| {
                let buffers = match &mut workspace {
                    Some(buffers) => buffers,
                    None => workspace.insert(self.workspace(width as u32, height as u32)?),
                };
                buffers.predict(&self.gpu, rgb, cancel)
            },
        )
    }

    fn workspace(&self, width: u32, height: u32) -> Result<Workspace<'_>> {
        let gpu = &self.gpu;
        let pixels = width * height;
        let columns = width.div_ceil(4);
        let blocks = (columns * height.div_ceil(4)).next_multiple_of(32);
        let phases = 3 * self.scale * self.scale;
        let channels = self.channels;
        let max_channels = channels.max(phases);
        let input = gpu.buffer("RGB", 3 * pixels, Usage::STORAGE | Usage::COPY_DST)?;
        let stem = gpu.buffer("Stem", channels * pixels, Usage::STORAGE)?;
        let features = gpu.buffer("Features", channels * pixels, Usage::STORAGE)?;
        let hidden = gpu.buffer("Hidden", max_channels * pixels, Usage::STORAGE)?;
        let prepared = gpu.buffer(
            "PULSE transform and output",
            (36 * blocks * channels.max(3)).max(phases * pixels),
            Usage::STORAGE | Usage::COPY_SRC,
        )?;
        let products = gpu.buffer(
            "PULSE products",
            36 * blocks * max_channels.next_multiple_of(4),
            Usage::STORAGE,
        )?;
        let staging = gpu.buffer(
            "PULSE readback",
            phases * pixels,
            Usage::COPY_DST | Usage::MAP_READ,
        )?;
        let mut steps = Vec::with_capacity(3 * self.layers.len() + 1);
        for layer in &self.layers {
            let (source, target) = match layer.mode {
                Mode::Stem => (&input, &features),
                Mode::Relu | Mode::Head => (&features, &hidden),
                Mode::Residual | Mode::Skip => (&hidden, &features),
            };
            let shape = gpu.upload(
                "PULSE shape",
                &[
                    width,
                    height,
                    columns,
                    blocks,
                    layer.inputs,
                    layer.outputs,
                    layer.mode as u32,
                    self.scale,
                ],
                Usage::UNIFORM,
            )?;
            steps.push(Dispatch::new(
                gpu,
                &self.prepare,
                [(0, &shape), (1, source), (2, &prepared)],
                [blocks.div_ceil(64), layer.inputs, 1],
            )?);
            steps.push(Dispatch::new(
                gpu,
                &self.multiply,
                [
                    (0, &shape),
                    (6, &prepared),
                    (7, &layer.weights),
                    (8, &products),
                ],
                [blocks / 32, layer.outputs.div_ceil(32), 36],
            )?);
            steps.push(Dispatch::new(
                gpu,
                &self.restore,
                [(0, &shape), (1, &products), (2, target), (3, &stem)],
                [blocks.div_ceil(64), layer.outputs, 1],
            )?);
            if matches!(layer.mode, Mode::Head) {
                steps.push(Dispatch::new(
                    gpu,
                    &self.reconstruct,
                    [
                        (0, &shape),
                        (1, &hidden),
                        (2, &prepared),
                        (4, &input),
                        (5, &self.kernel),
                    ],
                    [
                        (width * self.scale).div_ceil(8),
                        (height * self.scale).div_ceil(8),
                        3,
                    ],
                )?);
            }
        }
        Ok(Workspace {
            input,
            output: prepared,
            staging,
            steps,
        })
    }
}

struct Workspace<'a> {
    input: Buffer,
    output: Buffer,
    staging: Buffer,
    steps: Vec<Dispatch<'a>>,
}

impl Workspace<'_> {
    fn predict(&self, gpu: &Gpu, rgb: &[f32], cancel: &AtomicBool) -> Result<Vec<f32>> {
        ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
        gpu.queue
            .write_buffer(&self.input, 0, bytemuck::cast_slice(rgb));
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            for step in &self.steps {
                step.encode(&mut pass);
            }
        }
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.staging, 0, self.staging.size());
        gpu.check()?;
        ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
        gpu.read(encoder, &self.staging, cancel)
    }
}

#[cfg(test)]
mod tests;
