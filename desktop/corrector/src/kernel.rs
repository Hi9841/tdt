//! The code that depends on the processor.
//!
//! [`products`] is by hand for AVX2 and NEON, because most of the time goes there and the
//! compiler uses only a part of each register. All its versions give the same exact sums.
//! For the other loops [`for_each_processor`] lets the compiler make the vector code.

/// The neighbors that are together in [`Weights`] and [`Values`].
pub const BLOCK: usize = 16;

/// Sixteen neighbors from each of two rows of weights.
#[derive(Debug, Clone, Copy)]
#[repr(align(32))]
pub struct Weights(pub [[i8; BLOCK]; 2]);

/// Sixteen neighbors from each of four rows of values. The alignment keeps each of the four
/// inside one cache line, which makes them faster to load.
#[derive(Debug, Clone, Copy)]
#[repr(align(32))]
pub struct Values(pub [[i16; BLOCK]; 4]);

/// The products of two rows of weights with four rows of values.
pub type Sums = [[i32; 4]; 2];

/// Defines a function that runs with AVX2 when the processor has it. The body is compiled
/// once with and once without it. NEON is always on for aarch64.
macro_rules! for_each_processor {
    ($(#[$doc:meta])* pub fn $name:ident($($arg:ident: $type:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        pub fn $name($($arg: $type),*) {
            #[inline(always)]
            fn plain($($arg: $type),*) $body

            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $type),*) {
                    plain($($arg),*);
                }
                if $crate::kernel::has_avx2() {
                    // SAFETY: the function needs only AVX2, and this processor has it.
                    return unsafe { avx2($($arg),*) };
                }
            }
            plain($($arg),*);
        }
    };
}
pub(crate) use for_each_processor;

/// `CORRECTOR_PLAIN=1 cargo build` makes a program that uses only the plain versions, to
/// compare them with the others on one computer.
const PLAIN: bool = option_env!("CORRECTOR_PLAIN").is_some();

#[cfg(target_arch = "x86_64")]
pub fn has_avx2() -> bool {
    !PLAIN && is_x86_feature_detected!("avx2")
}

/// Computes the [`Sums`] of four rows of values with each two rows of weights, which have
/// the length of `values`. The caller makes sure that they stay in the range of i32.
pub fn products(weights: &[Weights], values: &[Values], sums: &mut [Sums]) {
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: the function needs only AVX2, and this processor has it.
        return unsafe { avx2::products(weights, values, sums) };
    }
    #[cfg(target_arch = "aarch64")]
    if !PLAIN {
        // SAFETY: NEON is a part of the aarch64 targets of Rust.
        return unsafe { neon::products(weights, values, sums) };
    }
    plain(weights, values, sums);
}

/// For a processor with no version of its own: correct, but slow.
fn plain(weights: &[Weights], values: &[Values], sums: &mut [Sums]) {
    for (weights, sums) in weights.chunks_exact(values.len()).zip(sums) {
        for (output, sums) in sums.iter_mut().enumerate() {
            for (row, sum) in sums.iter_mut().enumerate() {
                *sum = 0;
                for (weights, values) in weights.iter().zip(values) {
                    for (&weight, &value) in weights.0[output].iter().zip(&values.0[row]) {
                        *sum += i32::from(weight) * i32::from(value);
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        _mm256_add_epi32, _mm256_castsi256_si128, _mm256_cvtepi8_epi16, _mm256_extracti128_si256,
        _mm256_hadd_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_setzero_si256,
        _mm_add_epi32, _mm_loadu_si128, _mm_storeu_si128,
    };

    use super::{Sums, Values, Weights};

    #[target_feature(enable = "avx2")]
    pub fn products(weights: &[Weights], values: &[Values], sums: &mut [Sums]) {
        for (weights, sums) in weights.chunks_exact(values.len()).zip(sums) {
            let mut lanes = [[_mm256_setzero_si256(); 4]; 2];
            for (Weights([a, b]), Values(rows)) in weights.iter().zip(values) {
                let weights = [a, b].map(|weights| {
                    // SAFETY: `weights` has 16 bytes, and this load needs no alignment.
                    _mm256_cvtepi8_epi16(unsafe { _mm_loadu_si128(weights.as_ptr().cast()) })
                });
                for (row, values) in rows.iter().enumerate() {
                    // SAFETY: `values` has 32 bytes, and this load needs no alignment.
                    let values = unsafe { _mm256_loadu_si256(values.as_ptr().cast()) };
                    for (lanes, weights) in lanes.iter_mut().zip(weights) {
                        // Each lane adds the products of two neighbors.
                        let products = _mm256_madd_epi16(weights, values);
                        lanes[row] = _mm256_add_epi32(lanes[row], products);
                    }
                }
            }
            for (sums, [a, b, c, d]) in sums.iter_mut().zip(lanes) {
                // Adds the eight lanes of each sum.
                let lanes = _mm256_hadd_epi32(_mm256_hadd_epi32(a, b), _mm256_hadd_epi32(c, d));
                let high = _mm256_extracti128_si256::<1>(lanes);
                let four = _mm_add_epi32(_mm256_castsi256_si128(lanes), high);
                // SAFETY: `sums` has 16 bytes, and this store needs no alignment.
                unsafe { _mm_storeu_si128(sums.as_mut_ptr().cast(), four) };
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::{
        vaddvq_s32, vdupq_n_s32, vget_low_s16, vget_low_s8, vld1q_s16, vld1q_s8, vmlal_high_s16,
        vmlal_s16, vmovl_high_s8, vmovl_s8,
    };

    use super::{Sums, Values, Weights};

    #[target_feature(enable = "neon")]
    pub fn products(weights: &[Weights], values: &[Values], sums: &mut [Sums]) {
        for (weights, sums) in weights.chunks_exact(values.len()).zip(sums) {
            // Two registers for each sum, so that a product seldom waits for another one.
            let mut lanes = [[[vdupq_n_s32(0); 2]; 4]; 2];
            for (Weights([a, b]), Values(rows)) in weights.iter().zip(values) {
                let weights = [a, b].map(|weights| {
                    // SAFETY: `weights` has 16 bytes.
                    let weights = unsafe { vld1q_s8(weights.as_ptr()) };
                    [vmovl_s8(vget_low_s8(weights)), vmovl_high_s8(weights)]
                });
                for (row, values) in rows.iter().enumerate() {
                    let (low, high) = values.split_at(8);
                    // SAFETY: `low` and `high` have 8 values each.
                    let values = unsafe { [vld1q_s16(low.as_ptr()), vld1q_s16(high.as_ptr())] };
                    for (lanes, weights) in lanes.iter_mut().zip(weights) {
                        for ((lanes, weights), values) in
                            lanes[row].iter_mut().zip(weights).zip(values)
                        {
                            *lanes = vmlal_s16(*lanes, vget_low_s16(weights), vget_low_s16(values));
                            *lanes = vmlal_high_s16(*lanes, weights, values);
                        }
                    }
                }
            }
            *sums = lanes.map(|rows| rows.map(|[a, b]| vaddvq_s32(a) + vaddvq_s32(b)));
        }
    }
}
