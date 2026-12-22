use anyhow::{Context, Result, bail, ensure};
use half::{bf16, f16};
use safetensors::{Dtype, SafeTensors};
use std::{fs::File, io::Read, path::Path};

pub struct Pulse {
    pub scale: u32,
    pub channels: usize,
    pub stem: Vec<f32>,
    pub blocks: Vec<[Vec<f32>; 2]>,
    pub head: Vec<f32>,
    pub bias: Vec<f32>,
}

pub fn validate(weights: &Path) -> Result<u32> {
    Ok(Pulse::load(weights)?.scale)
}

impl Pulse {
    pub fn load(path: &Path) -> Result<Self> {
        const MAX_FILE: u64 = 32 * 1024 * 1024;
        let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
        let info = file.metadata()?;
        ensure!(info.is_file(), "Select a PULSE safetensors file");
        ensure!(info.len() <= MAX_FILE, "PULSE model exceeds 32 MiB");
        let mut bytes = Vec::with_capacity(info.len() as usize);
        file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_FILE as usize,
            "PULSE model exceeds 32 MiB"
        );
        Self::parse(&bytes).with_context(|| format!("Invalid PULSE model at {}", path.display()))
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let header = bytes.first_chunk().context("Missing safetensors header")?;
        ensure!(
            u64::from_le_bytes(*header) <= 1_048_576,
            "Oversized safetensors header"
        );
        let weights = SafeTensors::deserialize(bytes)?;
        let channels = match weights.tensor("stem.weight")?.shape() {
            &[n @ 1..=128, 3, 3, 3] => n,
            _ => bail!("Expected an RGB PULSE stem with 1 to 128 channels"),
        };
        let scale = match weights.tensor("head.0.bias")?.shape() {
            [12] => 2,
            [48] => 4,
            _ => bail!("Expected a 2× or 4× PULSE head"),
        };
        let phases = 3 * (scale * scale) as usize;
        ensure!(
            (5..=51).contains(&weights.len()) && weights.len() % 2 == 1,
            "Expected 1 to 24 pairs of PULSE block tensors"
        );
        let read = |name: &str, shape: &[usize]| -> Result<Vec<f32>> {
            let tensor = weights.tensor(name)?;
            ensure!(
                tensor.shape() == shape,
                "Invalid shape for {name}, expected {shape:?}"
            );
            let bytes = tensor.data();
            let values: Vec<f32> = match tensor.dtype() {
                Dtype::F32 => bytes
                    .as_chunks()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes)
                    .collect(),
                Dtype::F16 => bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|b| f16::from_le_bytes(*b).to_f32())
                    .collect(),
                Dtype::BF16 => bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|b| bf16::from_le_bytes(*b).to_f32())
                    .collect(),
                _ => bail!("Expected F32, F16 or BF16 weights for {name}"),
            };
            ensure!(
                values.iter().all(|v| v.is_finite()),
                "Non-finite weights in {name}"
            );
            Ok(values)
        };
        let stem = read("stem.weight", &[channels, 3, 3, 3])?;
        let head = read("head.0.weight", &[phases, channels, 3, 3])?;
        let bias = read("head.0.bias", &[phases])?;
        let mut blocks = Vec::new();
        for i in 0..(weights.len() - 3) / 2 {
            let shape = [channels, channels, 3, 3];
            blocks.push([
                read(&format!("body.{i}.conv1.weight"), &shape)?,
                read(&format!("body.{i}.conv2.weight"), &shape)?,
            ]);
        }
        Ok(Self {
            scale,
            channels,
            stem,
            blocks,
            head,
            bias,
        })
    }

    pub fn overlap(&self) -> u32 {
        (2 * self.blocks.len() + 2) as u32
    }
}

fn sharp(x: f32) -> f32 {
    let d = x.abs();
    if d <= 0.5 {
        17.0 / 16.0 - 1.75 * d * d
    } else if d <= 1.5 {
        d * d - 2.75 * d + 1.75
    } else if d <= 2.5 {
        -0.125 * (d - 2.5).powi(2)
    } else {
        0.0
    }
}

pub fn magic_kernel(scale: u32) -> Vec<f32> {
    if !(1..=4).contains(&scale) {
        return Vec::new();
    }
    let mut kernels = Vec::with_capacity((3 * scale * scale * 25) as usize);
    let coeff =
        |phase: u32, offset: i32| sharp((phase as f32 + 0.5) / scale as f32 - 0.5 - offset as f32);
    for _ in 0..3 {
        for y in 0..scale {
            for x in 0..scale {
                for dy in -2..=2 {
                    for dx in -2..=2 {
                        kernels.push(coeff(y, dy) * coeff(x, dx));
                    }
                }
            }
        }
    }
    kernels
}
