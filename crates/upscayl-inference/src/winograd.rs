use anyhow::{Context, Result};
use ndarray::{ArrayView3, ArrayViewMut2, ArrayViewMut3, Axis, linalg::general_mat_mul};
use rayon::prelude::*;
use std::{
    array::from_fn,
    ops::{Add, Mul, Sub},
};

#[derive(Clone, Copy, Default)]
struct Pack([f32; 4]);

impl Add for Pack {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Pack(from_fn(|i| self.0[i] + other.0[i]))
    }
}

impl Sub for Pack {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Pack(from_fn(|i| self.0[i] - other.0[i]))
    }
}

impl Mul<Pack> for f32 {
    type Output = Pack;

    fn mul(self, other: Pack) -> Pack {
        Pack(from_fn(|i| self * other.0[i]))
    }
}

pub(super) struct Conv {
    inputs: usize,
    outputs: usize,
    filters: Vec<f32>,
}

#[derive(Clone, Copy)]
pub(super) enum Activation {
    Linear,
    Relu,
    Residual,
}

pub(super) struct Workspace {
    width: usize,
    height: usize,
    scratch: Vec<Band>,
}

#[inline(always)]
fn transform<T: Copy, const N: usize, const M: usize>(
    grid: [[T; N]; N],
    axis: impl Fn([T; N]) -> [T; M],
) -> [[T; M]; M] {
    let rows: [[T; M]; N] = from_fn(|i| axis(grid[i]));
    let cols: [[T; M]; M] = from_fn(|x| axis(from_fn(|y| rows[y][x])));
    from_fn(|y| from_fn(|x| cols[x][y]))
}

#[inline(always)]
fn kernel([a, b, c]: [f32; 3]) -> [f32; 6] {
    [
        a / 4.0,
        -(a + b + c) / 6.0,
        (-a + b - c) / 6.0,
        (a + 2.0 * b + 4.0 * c) / 24.0,
        (a - 2.0 * b + 4.0 * c) / 24.0,
        c,
    ]
}

#[inline(always)]
fn prepare([a, b, c, d, e, f]: [Pack; 6]) -> [Pack; 6] {
    [
        4.0 * a - 5.0 * c + e,
        d + e - 4.0 * (b + c),
        e - d + 4.0 * (b - c),
        e - c + 2.0 * (d - b),
        e - c + 2.0 * (b - d),
        4.0 * b - 5.0 * d + f,
    ]
}

#[inline(always)]
fn restore([a, b, c, d, e, f]: [Pack; 6]) -> [Pack; 4] {
    [
        a + b + c + d + e,
        b - c + 2.0 * (d - e),
        b + c + 4.0 * (d + e),
        b - c + 8.0 * (d - e) + f,
    ]
}

pub fn transform_filter(weights: [f32; 9]) -> [f32; 36] {
    let grid = from_fn(|y| from_fn(|x| weights[y * 3 + x]));
    let transformed = transform(grid, kernel);
    from_fn(|i| transformed[i / 6][i % 6])
}

impl Conv {
    pub fn new(inputs: usize, outputs: usize, weights: &[f32]) -> Self {
        let size = inputs * outputs;
        let mut filters = vec![0.0; 36 * size];
        for (i, w) in weights.as_chunks::<9>().0.iter().enumerate() {
            for (k, v) in transform_filter(*w).into_iter().enumerate() {
                filters[k * size + i] = v;
            }
        }
        Self {
            inputs,
            outputs,
            filters,
        }
    }
}

impl Workspace {
    pub fn new(width: usize, height: usize) -> Self {
        let workers = rayon::current_num_threads().min(height.div_ceil(4));
        Self {
            width,
            height,
            scratch: (0..workers).map(|_| Band::default()).collect(),
        }
    }

    pub fn convolve(
        &mut self,
        layer: &Conv,
        input: &[f32],
        output: &mut [f32],
        activation: Activation,
    ) -> Result<()> {
        const BAND_HEIGHT: usize = 16;
        let (w, h) = (self.width, self.height);
        let chunk = h.div_ceil(4).div_ceil(self.scratch.len()) * 4 * w;
        let mut data = ArrayViewMut2::from_shape((layer.outputs, w * h), output)?;
        data.axis_chunks_iter_mut(Axis(1), chunk)
            .into_par_iter()
            .zip(self.scratch.par_iter_mut())
            .enumerate()
            .try_for_each(|(i, (mut share, band))| -> Result<()> {
                for (j, strip) in share
                    .axis_chunks_iter_mut(Axis(1), BAND_HEIGHT * w)
                    .enumerate()
                {
                    let first = i * chunk / w + j * BAND_HEIGHT;
                    band.apply(layer, input, strip, (w, h), first, activation)?;
                }
                Ok(())
            })
    }
}

#[derive(Default)]
struct Band {
    prepared: Vec<f32>,
    products: Vec<f32>,
    padded: Vec<f32>,
}

fn buffer(storage: &mut Vec<f32>, len: usize) -> &mut [f32] {
    if len > storage.len() {
        storage.resize(len, 0.0);
    }
    &mut storage[..len]
}

impl Band {
    fn apply(
        &mut self,
        layer: &Conv,
        input: &[f32],
        mut output: ArrayViewMut2<'_, f32>,
        (w, h): (usize, usize),
        first: usize,
        activation: Activation,
    ) -> Result<()> {
        let height = output.ncols() / w;
        let cols = w.div_ceil(16) * 4;
        let rows = height.div_ceil(4);
        let blocks = (cols * rows).next_multiple_of(8);
        let stride = 36 * blocks;
        let padded_w = cols * 4 + 2;
        let prepared = buffer(&mut self.prepared, layer.inputs * stride);
        let products = buffer(&mut self.products, layer.outputs * stride);
        let padded = buffer(&mut self.padded, padded_w * (rows * 4 + 2));
        for (packed, plane) in prepared.chunks_mut(stride).zip(input.chunks(w * h)) {
            let packed = packed.as_chunks_mut::<4>().0;
            padded.fill(0.0);
            for y in first.saturating_sub(1)..(first + height + 1).min(h) {
                let dst = (y + 1 - first) * padded_w + 1;
                padded[dst..dst + w].copy_from_slice(&plane[y * w..(y + 1) * w]);
            }
            for by in 0..rows {
                for bx in (0..cols).step_by(4) {
                    let base = by * 4 * padded_w + bx * 4;
                    let grid = from_fn(|dy| {
                        let row = &padded[base + dy * padded_w..][..18];
                        from_fn(|dx| Pack(from_fn(|lane| row[dx + lane * 4])))
                    });
                    let block = transform(grid, prepare);
                    for (k, v) in block.as_flattened().iter().enumerate() {
                        packed[(k * blocks + by * cols + bx) / 4] = v.0;
                    }
                }
            }
        }

        let filters = ArrayView3::from_shape((36, layer.outputs, layer.inputs), &layer.filters)?;
        let data = ArrayView3::from_shape((layer.inputs, 36, blocks), prepared)?;
        let mut sums = ArrayViewMut3::from_shape((layer.outputs, 36, blocks), products)?;
        for (k, mut out) in sums.axis_iter_mut(Axis(1)).enumerate() {
            let weights = filters.index_axis(Axis(0), k);
            let values = data.index_axis(Axis(1), k);
            general_mat_mul(1.0, &weights, &values, 0.0, &mut out);
        }

        for (mut dst, packed) in output.rows_mut().into_iter().zip(products.chunks(stride)) {
            let plane = dst.as_slice_mut().context("Invalid output layout")?;
            let packed = packed.as_chunks::<4>().0;
            for by in 0..rows {
                for bx in (0..cols).step_by(4) {
                    let i = by * cols + bx;
                    let block =
                        from_fn(|y| from_fn(|x| Pack(packed[((y * 6 + x) * blocks + i) / 4])));
                    let values = transform(block, restore);
                    for (dy, row) in values.iter().take(height - by * 4).enumerate() {
                        let start = (by * 4 + dy) * w + bx * 4;
                        let result: [f32; 16] = from_fn(|j| row[j % 4].0[j / 4]);
                        let dst = &mut plane[start..start + (w - bx * 4).min(16)];
                        match activation {
                            Activation::Linear => dst.copy_from_slice(&result[..dst.len()]),
                            Activation::Relu => {
                                for (v, r) in dst.iter_mut().zip(result) {
                                    *v = r.max(0.0);
                                }
                            }
                            Activation::Residual => {
                                for (v, r) in dst.iter_mut().zip(result) {
                                    *v += r;
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
