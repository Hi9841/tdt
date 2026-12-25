//! The arithmetic of the model, for one thread.
//!
//! This is plain Rust in a shape that the compiler turns into vector code: loops over
//! arrays of a fixed size, and sums in eight lanes. [`for_each_processor`] compiles the
//! long loops for AVX2 too, and with them the `inline(always)` functions that they use.
//!
//! The results have the same bits on each processor: the products with int8 weights are
//! exact integer sums, and the rest uses only operations that IEEE 754 rounds in one way.
//! So there is no `mul_add`, no `f32::exp`, and no sum with an order that depends on the
//! width of a register.

use crate::file::Reader;
use crate::kernel::{self, for_each_processor, products, Sums, Values, BLOCK};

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

/// The memory of [`Linear::apply`], kept from one layer to the next: new memory of this
/// size costs more time than the arithmetic of a short text.
#[derive(Debug, Default)]
pub struct Work {
    values: Vec<Values>,
    steps: Vec<[f32; 4]>,
    sums: Vec<Sums>,
}

/// A linear layer: `out = weights * in + bias`.
#[derive(Debug)]
pub struct Linear {
    inputs: usize,
    outputs: usize,
    weights: Weights,
    /// Has zeros at the end when the number of outputs is odd, and `scales` too.
    bias: Vec<f32>,
}

#[derive(Debug)]
enum Weights {
    /// Two rows at a time, filled with zeros to whole blocks, and one scale for each row.
    Int8 {
        pairs: Vec<kernel::Weights>,
        scales: Vec<f32>,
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
        let even = outputs.next_multiple_of(2);
        let weights = match Table::read(file, outputs, inputs, kind)? {
            Table::Int8 { values, mut scales } => {
                let blocks = inputs.div_ceil(BLOCK);
                let mut pairs = vec![kernel::Weights([[0; BLOCK]; 2]); even / 2 * blocks];
                for (output, row) in values.chunks_exact(inputs).enumerate() {
                    for (pair, values) in pairs[output / 2 * blocks..]
                        .iter_mut()
                        .zip(row.chunks(BLOCK))
                    {
                        pair.0[output % 2][..values.len()].copy_from_slice(values);
                    }
                }
                scales.resize(even, 0.0);
                Weights::Int8 { pairs, scales }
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
        bias.resize(even, 0.0);
        Ok(Self {
            inputs,
            outputs,
            weights,
            bias,
        })
    }

    /// Writes the layer for each row of `x` to `out`, which gets the right length.
    pub fn apply(&self, x: &[f32], out: &mut Vec<f32>, work: &mut Work) {
        out.resize(x.len() / self.inputs * self.outputs, 0.0);
        match &self.weights {
            Weights::Int8 { pairs, scales } => self.apply_int8(pairs, scales, x, out, work),
            Weights::F32(panels) => {
                multiply(x, self.inputs, panels, self.outputs, out);
                for row in out.chunks_exact_mut(self.outputs) {
                    add(row, &self.bias[..self.outputs]);
                }
            }
        }
    }

    /// Takes each row of `x` as i16 with one scale. Those have so many steps that only the
    /// rounding of the weights to int8 can be seen in the result.
    fn apply_int8(
        &self,
        weights: &[kernel::Weights],
        scales: &[f32],
        x: &[f32],
        out: &mut [f32],
        work: &mut Work,
    ) {
        /// The bytes of weights that stay in the first cache while all rows of `x` pass.
        const CACHED: usize = 16 << 10;
        let blocks = self.inputs.div_ceil(BLOCK);
        let pairs = self.bias.len() / 2;
        let groups = (x.len() / self.inputs).div_ceil(4);
        let Work {
            values,
            steps,
            sums,
        } = work;
        let zeros = Values([[0; BLOCK]; 4]);
        values.resize(groups * blocks, zeros);
        // The last group can have rows that `x` does not fill. Old values there could be too
        // large for the sums of this layer.
        values[(groups - 1) * blocks..].fill(zeros);
        steps.resize(groups, [0.0; 4]);
        sums.resize(groups * pairs, [[0; 4]; 2]);

        // The largest i16 with which no sum of products can leave the range of i32.
        let limit = (i32::MAX as usize / (128 * self.inputs)).min(32767) as f32;
        for (i, x) in x.chunks_exact(self.inputs).enumerate() {
            let step = &mut steps[i / 4][i % 4];
            to_i16(x, limit, i % 4, &mut values[i / 4 * blocks..], step);
        }
        let part = (CACHED / (2 * BLOCK * blocks)).max(1);
        for (first, weights) in (0..).step_by(part).zip(weights.chunks(part * blocks)) {
            for (values, sums) in values
                .chunks_exact(blocks)
                .zip(sums.chunks_exact_mut(pairs))
            {
                products(weights, values, &mut sums[first..]);
            }
        }
        for (i, out) in out.chunks_exact_mut(self.outputs).enumerate() {
            let sums = &sums[i / 4 * pairs..][..pairs];
            to_f32(sums, i % 4, steps[i / 4][i % 4], scales, &self.bias, out);
        }
    }
}

for_each_processor! {
    /// Writes `x` to one of the four rows of `values`, with `limit` for the largest value.
    /// `step` is what one unit is worth.
    pub fn to_i16(x: &[f32], limit: f32, row: usize, values: &mut [Values], step: &mut f32) {
        *step = largest(x).max(f32::MIN_POSITIVE) / limit;
        let scale = 1.0 / *step;
        for (values, x) in values.iter_mut().zip(x.chunks(BLOCK)) {
            for (value, &x) in values.0[row].iter_mut().zip(x) {
                *value = nearest(x * scale) as i16;
            }
        }
    }
}

for_each_processor! {
    /// Makes the results of one of the four rows from the sums.
    pub fn to_f32(
        sums: &[Sums],
        row: usize,
        step: f32,
        scales: &[f32],
        bias: &[f32],
        out: &mut [f32],
    ) {
        let sums = sums.as_flattened();
        for (((out, sums), scale), bias) in out.iter_mut().zip(sums).zip(scales).zip(bias) {
            *out = sums[row] as f32 * (step * scale) + bias;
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
    panels.resize(columns.div_ceil(PANEL) * inner, [0.0; PANEL]);
    for (panel, first) in panels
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

/// The nearest whole number, for values between -2^22 and 2^22. This is much faster than
/// `as`, which also has to look for values that do not fit.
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

/// The largest absolute value.
#[inline(always)]
fn largest(values: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (chunks, rest) = values.as_chunks::<8>();
    for chunk in chunks {
        for (lane, value) in lanes.iter_mut().zip(chunk) {
            *lane = lane.max(value.abs());
        }
    }
    rest.iter()
        .chain(&lanes)
        .fold(0.0, |most, value| most.max(value.abs()))
}
