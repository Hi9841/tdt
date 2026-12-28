//! The arithmetic of the model.
//!
//! Packed `u8 x i8` linear layers run through [`crate::kernel::gemm_packed_u8`] with
//! 64-byte aligned buffers and zero horizontal reductions. The remaining loops use
//! [`for_each_processor`] in a shape that preserves identical IEEE-754 rounding across
//! AVX-512, AVX2, NEON, and scalar (no `mul_add`, no `f32::exp`, fixed 8-lane sums).

use crate::file::Reader;
use crate::kernel::{
    for_each_processor, gemm_packed_u8, quantize_u8, Block64I8, Block64U8, K_PACK, N_PACK,
};

/// The columns that one step of [`multiply`] computes.
pub const PANEL: usize = 16;

/// How the file stores its matrices.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Int8,
    F32,
}

/// The embeddings: a table from which only single rows are read.
#[derive(Debug)]
pub enum Table {
    /// One scale for each row.
    Int8 {
        values: Vec<i8>,
        scales: Vec<f32>,
    },
    F32(Vec<f32>),
}

impl Table {
    /// Reads `rows` x `columns` weights.
    pub fn read(
        file: &mut Reader,
        rows: usize,
        columns: usize,
        kind: Kind,
    ) -> Result<Self, String> {
        let count = rows
            .checked_mul(columns)
            .ok_or("a size in the model file is too large")?;
        Ok(match kind {
            Kind::Int8 => {
                let bytes = file.bytes(count)?;
                Self::Int8 {
                    values: bytes.iter().map(|&b| i8::from_le_bytes([b])).collect(),
                    scales: file.floats(rows)?,
                }
            }
            Kind::F32 => Self::F32(file.floats(count)?),
        })
    }

    /// Writes one row to `out`, which has the length of a row.
    pub fn row(&self, row: usize, out: &mut [f32]) {
        let range = row * out.len()..(row + 1) * out.len();
        match self {
            Self::Int8 { values, scales } => {
                for (out, &value) in out.iter_mut().zip(&values[range]) {
                    *out = f32::from(value) * scales[row];
                }
            }
            Self::F32(values) => out.copy_from_slice(&values[range]),
        }
    }
}

/// Truly 64-byte aligned `u8` scratch buffer that retains high-water capacity without zeroing.
#[derive(Debug, Default)]
struct Align64U8(Vec<Block64U8>);

impl Align64U8 {
    fn ensure_bytes(&mut self, bytes: usize) -> &mut [u8] {
        let blocks = bytes.div_ceil(64);
        if self.0.len() < blocks {
            self.0.resize(blocks, Block64U8([128; 64]));
        }
        let ptr = self.0.as_mut_ptr().cast::<u8>();
        let _ = self.0.first().map(|b| b.0[0]);
        // SAFETY: `Block64U8` is `#[repr(align(64))]` wrapping `[u8; 64]`, contiguous in memory.
        unsafe { std::slice::from_raw_parts_mut(ptr, blocks * 64) }
    }

    fn as_slice(&self, bytes: usize) -> &[u8] {
        // SAFETY: caller ensured at least `bytes` were written via `ensure_bytes`.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast::<u8>(), bytes) }
    }
}

/// Truly 64-byte aligned `i8` packed weight buffer.
#[derive(Debug)]
struct Align64I8(Vec<Block64I8>);

impl Align64I8 {
    fn as_slice(&self) -> &[i8] {
        // SAFETY: `Block64I8` is `#[repr(align(64))]` wrapping `[i8; 64]`, contiguous in memory.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast::<i8>(), self.0.len() * 64) }
    }
}

/// Reusable scratch memory for [`Linear::apply`] and [`Linear::quantize`].
#[derive(Debug, Default)]
pub struct Work {
    v_u8: Align64U8,
    steps: Vec<f32>,
}

/// A quantized input matrix ready to be multiplied against any layer sharing `inputs`.
pub struct Quantized<'w> {
    work: &'w Work,
    m: usize,
    k_pad: usize,
    k_stride: usize,
}

/// A linear layer: `out = weights * in + bias`.
#[derive(Debug)]
pub struct Linear {
    inputs: usize,
    outputs: usize,
    weights: Weights,
    /// Padded to `outputs.next_multiple_of(N_PACK)` with zeros for vectorized epilogue loads.
    bias: Vec<f32>,
}

#[derive(Debug)]
enum Weights {
    /// Packed `[n_pad / 16][k_pad / 4][16][4]` in 64-byte aligned blocks.
    Int8 {
        packed: Align64I8,
        neg_w_sum128: Vec<i32>,
        scales: Vec<f32>,
        k_pad: usize,
    },
    /// In the order of [`pack`].
    F32(Vec<[f32; PANEL]>),
}

impl Linear {
    pub fn read(
        file: &mut Reader,
        inputs: usize,
        outputs: usize,
        kind: Kind,
    ) -> Result<Self, String> {
        let n_pad = outputs.next_multiple_of(N_PACK);
        let weights = match Table::read(file, outputs, inputs, kind)? {
            Table::Int8 { values, mut scales } => {
                let k_pad = inputs.next_multiple_of(K_PACK);
                let k_groups = k_pad / K_PACK;
                let n_panels = n_pad / N_PACK;
                let mut blocks = vec![Block64I8([0; 64]); n_panels * k_groups];
                let mut neg_w_sum128 = vec![0i32; n_pad];
                for (col, row) in values.chunks_exact(inputs).enumerate() {
                    let p = col / N_PACK;
                    let c = col % N_PACK;
                    let mut sum = 0i32;
                    for (k, &val) in row.iter().enumerate() {
                        sum += i32::from(val);
                        let kg = k / K_PACK;
                        let ki = k % K_PACK;
                        blocks[p * k_groups + kg].0[c * K_PACK + ki] = val;
                    }
                    neg_w_sum128[col] = -sum * 128;
                }
                scales.resize(n_pad, 0.0);
                Weights::Int8 {
                    packed: Align64I8(blocks),
                    neg_w_sum128,
                    scales,
                    k_pad,
                }
            }
            Table::F32(values) => {
                let mut panels = Vec::new();
                pack(inputs, outputs, &mut panels, |input, output| {
                    values[output * inputs + input]
                });
                Weights::F32(panels)
            }
        };
        let mut bias = file.floats(outputs)?;
        bias.resize(n_pad, 0.0);
        Ok(Self {
            inputs,
            outputs,
            weights,
            bias,
        })
    }

    /// Number of output columns.
    #[inline]
    pub fn outputs(&self) -> usize {
        self.outputs
    }

    /// Quantizes `x` into `work` so multiple layers with the same `inputs` (e.g. Q, K, V)
    /// share one quantization pass.
    pub fn quantize<'w>(&self, x: &[f32], work: &'w mut Work) -> Quantized<'w> {
        let k_pad = self.inputs.next_multiple_of(K_PACK);
        let k_stride = self.inputs.next_multiple_of(64);
        let m = x.len() / self.inputs;
        if work.steps.len() < m {
            work.steps.resize(m, 0.0);
        }
        let buf = work.v_u8.ensure_bytes(m * k_stride);
        for (i, row) in x.chunks_exact(self.inputs).enumerate() {
            work.steps[i] = quantize_u8(row, &mut buf[i * k_stride..i * k_stride + k_pad]);
        }
        Quantized {
            work,
            m,
            k_pad,
            k_stride,
        }
    }

    /// Applies this layer using previously quantized activations into a pre-sized slice `out`
    /// of length `q.m * self.outputs`.
    pub fn apply_quantized_into(&self, q: &Quantized<'_>, x: &[f32], out: &mut [f32]) {
        debug_assert_eq!(out.len(), q.m * self.outputs);
        match &self.weights {
            Weights::Int8 {
                packed,
                neg_w_sum128,
                scales,
                k_pad,
            } => {
                debug_assert_eq!(*k_pad, q.k_pad);
                gemm_packed_u8(
                    packed.as_slice(),
                    neg_w_sum128,
                    scales,
                    &self.bias,
                    q.work.v_u8.as_slice(q.m * q.k_stride),
                    &q.work.steps[..q.m],
                    q.m,
                    self.outputs,
                    *k_pad,
                    q.k_stride,
                    out,
                );
            }
            Weights::F32(panels) => {
                multiply(x, self.inputs, panels, self.outputs, out);
                for row in out.chunks_exact_mut(self.outputs) {
                    add(row, &self.bias[..self.outputs]);
                }
            }
        }
    }

    /// Writes the layer for each row of `x` into a pre-sized slice `out` (`m * outputs`).
    pub fn apply_into(&self, x: &[f32], out: &mut [f32], work: &mut Work) {
        let m = x.len() / self.inputs;
        debug_assert_eq!(out.len(), m * self.outputs);
        match &self.weights {
            Weights::Int8 {
                packed,
                neg_w_sum128,
                scales,
                k_pad,
            } => {
                let k_stride = self.inputs.next_multiple_of(64);
                if work.steps.len() < m {
                    work.steps.resize(m, 0.0);
                }
                let buf = work.v_u8.ensure_bytes(m * k_stride);
                for (i, row) in x.chunks_exact(self.inputs).enumerate() {
                    work.steps[i] = quantize_u8(row, &mut buf[i * k_stride..i * k_stride + *k_pad]);
                }
                gemm_packed_u8(
                    packed.as_slice(),
                    neg_w_sum128,
                    scales,
                    &self.bias,
                    work.v_u8.as_slice(m * k_stride),
                    &work.steps[..m],
                    m,
                    self.outputs,
                    *k_pad,
                    k_stride,
                    out,
                );
            }
            Weights::F32(panels) => {
                multiply(x, self.inputs, panels, self.outputs, out);
                for row in out.chunks_exact_mut(self.outputs) {
                    add(row, &self.bias[..self.outputs]);
                }
            }
        }
    }
}

/// Adds `y` to `x`.
pub fn add(x: &mut [f32], y: &[f32]) {
    for (x, y) in x.iter_mut().zip(y) {
        *x += y;
    }
}

/// Puts a matrix of `inner` x `columns` in the order that [`multiply`] reads: sixteen
/// columns at a time, the last ones filled with zeros.
pub fn pack(
    inner: usize,
    columns: usize,
    panels: &mut Vec<[f32; PANEL]>,
    at: impl Fn(usize, usize) -> f32,
) {
    let needed = columns.div_ceil(PANEL) * inner;
    if panels.len() < needed {
        panels.resize(needed, [0.0; PANEL]);
    }
    let slice = &mut panels[..needed];
    for (panel, first) in slice
        .chunks_exact_mut(inner)
        .zip((0..columns).step_by(PANEL))
    {
        for (row, out) in panel.iter_mut().enumerate() {
            for (column, out) in (first..columns).zip(out.iter_mut()) {
                *out = at(row, column);
            }
            for out in out.iter_mut().skip(columns - first) {
                *out = 0.0;
            }
        }
    }
}

for_each_processor! {
    /// The matrix product of `a`, with rows of `inner` values, and the packed `b`.
    pub fn multiply(
        a: &[f32],
        inner: usize,
        b: &[[f32; PANEL]],
        columns: usize,
        out: &mut [f32],
    ) {
        let whole = a.len() / inner / 4 * 4;
        let (a4, a1) = a.split_at(whole * inner);
        let (out4, out1) = out.split_at_mut(whole * columns);
        for (a, out) in a4
            .chunks_exact(4 * inner)
            .zip(out4.chunks_exact_mut(4 * columns))
        {
            multiply_rows::<4>(a, inner, b, columns, out);
        }
        for (a, out) in a1.chunks_exact(inner).zip(out1.chunks_exact_mut(columns)) {
            multiply_rows::<1>(a, inner, b, columns, out);
        }
    }
}

#[inline(always)]
fn multiply_rows<const ROWS: usize>(
    a: &[f32],
    inner: usize,
    b: &[[f32; PANEL]],
    columns: usize,
    out: &mut [f32],
) {
    let rows: [&[f32]; ROWS] = std::array::from_fn(|row| &a[row * inner..][..inner]);
    for (panel, first) in b.chunks_exact(inner).zip((0..columns).step_by(PANEL)) {
        let mut sums = [[Lanes([0.0; 8]); PANEL / 8]; ROWS];
        for (step, b) in panel.iter().enumerate() {
            for (sums, row) in sums.iter_mut().zip(&rows) {
                for (sum, b) in sums.iter_mut().zip(b.as_chunks().0) {
                    *sum = sum.add_product(row[step], b);
                }
            }
        }
        for (out, sums) in out.chunks_exact_mut(columns).zip(&sums) {
            for (out, Lanes(sums)) in out[first..].chunks_mut(8).zip(sums) {
                match out.first_chunk_mut() {
                    Some(out) => *out = *sums,
                    None => out.copy_from_slice(&sums[..out.len()]),
                }
            }
        }
    }
}

/// Eight sums that the compiler keeps in one register, or in two for NEON.
#[derive(Clone, Copy)]
struct Lanes([f32; 8]);

impl Lanes {
    #[inline(always)]
    fn add_product(mut self, a: f32, b: &[f32; 8]) -> Self {
        for (sum, b) in self.0.iter_mut().zip(b) {
            *sum += a * b;
        }
        self
    }
}

/// Layer normalization, with its weight and bias.
#[derive(Debug)]
pub struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
    epsilon: f32,
}

impl Norm {
    pub fn read(file: &mut Reader, size: usize, epsilon: f32) -> Result<Self, String> {
        Ok(Self {
            weight: file.floats(size)?,
            bias: file.floats(size)?,
            epsilon,
        })
    }

    /// Normalizes each row of `x`.
    pub fn apply(&self, x: &mut [f32]) {
        for row in x.chunks_exact_mut(self.weight.len()) {
            normalize(row, &self.weight, &self.bias, self.epsilon);
        }
    }
}

for_each_processor! {
    pub fn normalize(x: &mut [f32], weight: &[f32], bias: &[f32], epsilon: f32) {
        let size = x.len() as f32;
        let mean = sum(x, |x| x) / size;
        let variance = sum(x, |x| (x - mean) * (x - mean)) / size;
        let scale = 1.0 / (variance + epsilon).sqrt();
        for ((x, weight), bias) in x.iter_mut().zip(weight).zip(bias) {
            *x = (*x - mean) * scale * weight + bias;
        }
    }
}

for_each_processor! {
    /// Turns scores into probabilities.
    pub fn softmax(scores: &mut [f32]) {
        let most = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        for score in scores.iter_mut() {
            *score = exp(*score - most);
        }
        let scale = 1.0 / sum(scores, |x| x);
        for score in scores {
            *score *= scale;
        }
    }
}

for_each_processor! {
    /// GELU with the exact normal distribution, not the tanh one: erf by formula 7.1.26 of
    /// Abramowitz and Stegun, with an error below 1.5e-7.
    pub fn gelu(x: &mut [f32]) {
        for x in x {
            let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
            let t = 1.0 / (1.0 + 0.327_591_1 * z);
            let series = (((1.061_405_4 * t - 1.453_152_1) * t + 1.421_413_8) * t
                - 0.284_496_72)
                * t
                + 0.254_829_6;
            // The probability of a value above |x|.
            let above = 0.5 * series * t * exp(-z * z);
            *x *= if *x > 0.0 { 1.0 - above } else { above };
        }
    }
}

/// e^x for values from -87 to 88, to about the precision of f32.
#[inline(always)]
fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0);
    let n = nearest(x * std::f32::consts::LOG2_E);
    // ln 2 in two parts, so that n * the first part is exact.
    let r = x - n as f32 * 0.693_359_4 + n as f32 * 2.121_944_4e-4;
    let series = ((((r / 720.0 + 1.0 / 120.0) * r + 1.0 / 24.0) * r + 1.0 / 6.0) * r + 0.5) * r;
    let power = (series + 1.0) * r + 1.0;
    // Adds n to the exponent.
    f32::from_bits(power.to_bits().wrapping_add_signed(n << 23))
}

/// The nearest whole number, for values between -2^22 and 2^22.
#[inline(always)]
fn nearest(x: f32) -> i32 {
    /// 1.5 * 2^23: a sum with it has no bits after the point, and the whole number is in
    /// its low bits.
    const ROUND: f32 = 12_582_912.0;
    (x + ROUND).to_bits().wrapping_sub(ROUND.to_bits()) as i32
}

/// The sum of `map` of each value, in eight lanes.
#[inline(always)]
fn sum(values: &[f32], map: impl Fn(f32) -> f32) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (chunks, rest) = values.as_chunks::<8>();
    for chunk in chunks {
        for (lane, &value) in lanes.iter_mut().zip(chunk) {
            *lane += map(value);
        }
    }
    for (lane, &value) in lanes.iter_mut().zip(rest) {
        *lane += map(value);
    }
    lanes.iter().sum()
}
