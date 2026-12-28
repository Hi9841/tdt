//! The code that depends on the processor.
//!
//! [`gemm_packed_u8`] computes `out = weights * x_q + bias` with per-row scales and a
//! vectorized epilogue, using weights packed in `[N/16][K/4][16][4]` layout so:
//! - On x86_64 AVX-512VNNI, one `_mm512_dpbusd_epi32` accumulates 16 output channels at once
//!   from a 4-byte activation broadcast, with ZERO horizontal reductions and 16-wide SIMD stores.
//! - On x86_64 AVX2, `_mm256_maddubs_epi16(abs(w), sign(q, w))` + `_mm256_madd_epi16(1)`
//!   accumulates 8 output channels at once with ZERO horizontal reductions and ZERO saturation
//!   (all 65,280 pairs of `w in [-128, 127]` and `q in [-127, 127]` have pair sum <= 32,512).
//! - On aarch64 NEON and scalar, the exact same integer sums and IEEE-754 floating-point
//!   order are preserved bit-for-bit.

use std::sync::OnceLock;

/// Number of output channels packed into one weight panel (`16` = 1 ZMM = 2 YMM).
pub const N_PACK: usize = 16;

/// Number of `K` elements packed into each inner 4-byte VNNI group.
pub const K_PACK: usize = 4;

/// 64-byte aligned block for SIMD-friendly `u8` / `i8` storage.
#[derive(Debug, Clone, Copy)]
#[repr(align(64))]
pub struct Block64U8(pub [u8; 64]);

/// 64-byte aligned block for SIMD-friendly `i8` storage.
#[derive(Debug, Clone, Copy)]
#[repr(align(64))]
pub struct Block64I8(pub [i8; 64]);

/// Defines a function that runs with AVX-512F+BW or AVX2 when the processor has it.
macro_rules! for_each_processor {
    ($(#[$doc:meta])* pub fn $name:ident($($arg:ident: $type:ty),* $(,)?) $(-> $ret:ty)? $body:block) => {
        $(#[$doc])*
        pub fn $name($($arg: $type),*) $(-> $ret)? {
            #[inline(always)]
            fn plain($($arg: $type),*) $(-> $ret)? $body

            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx512f,avx512bw")]
                fn avx512($($arg: $type),*) $(-> $ret)? {
                    plain($($arg),*)
                }
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $type),*) $(-> $ret)? {
                    plain($($arg),*)
                }
                match $crate::kernel::isa() {
                    $crate::kernel::Isa::Avx512Vnni => {
                        // SAFETY: AVX-512F+BW verified by `isa()`.
                        return unsafe { avx512($($arg),*) };
                    }
                    $crate::kernel::Isa::AvxVnni | $crate::kernel::Isa::Avx2 => {
                        // SAFETY: AVX2 verified by `isa()`.
                        return unsafe { avx2($($arg),*) };
                    }
                    $crate::kernel::Isa::Plain => {}
                }
            }
            plain($($arg),*)
        }
    };
}
pub(crate) use for_each_processor;

/// Compile-time override (`CORRECTOR_PLAIN=1 cargo build`) for scalar verification.
const PLAIN: bool = option_env!("CORRECTOR_PLAIN").is_some();

/// Active x86_64 instruction set (respects `CORRECTOR_ISA=avxvnni|avx2|plain` for parity tests).
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Isa {
    Avx512Vnni,
    AvxVnni,
    Avx2,
    Plain,
}

#[cfg(target_arch = "x86_64")]
pub fn isa() -> Isa {
    static ISA: OnceLock<Isa> = OnceLock::new();
    *ISA.get_or_init(|| {
        if PLAIN {
            return Isa::Plain;
        }
        if let Ok(req) = std::env::var("CORRECTOR_ISA") {
            match req.as_str() {
                "plain" => return Isa::Plain,
                "avx2" if is_x86_feature_detected!("avx2") => return Isa::Avx2,
                "avxvnni"
                    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("avxvnni") =>
                {
                    return Isa::AvxVnni;
                }
                _ => {}
            }
        }
        if is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512vnni")
        {
            Isa::Avx512Vnni
        } else if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("avxvnni") {
            Isa::AvxVnni
        } else if is_x86_feature_detected!("avx2") {
            Isa::Avx2
        } else {
            Isa::Plain
        }
    })
}

/// Computes `out[row * outputs + col] = (weights[col] · (v_u8[row] - 128)) * (steps[row] * scales[col]) + bias[col]`
/// for contiguous complete rows `0..m`.
///
/// `packed` has layout `[n_pad / 16][k_pad / 4][16][4]` (`n_pad = outputs.next_multiple_of(16)`,
/// `k_pad = inputs.next_multiple_of(4)`). `neg_w_sum128` has length `n_pad` with `-128 * w_sum[col]`.
/// `scales` and `bias` have length `n_pad`. `v_u8` has `m` rows of stride `k_stride` (a multiple
/// of 4, `>= k_pad`).
#[allow(clippy::too_many_arguments)]
pub fn gemm_packed_u8(
    packed: &[i8],
    neg_w_sum128: &[i32],
    scales: &[f32],
    bias: &[f32],
    v_u8: &[u8],
    steps: &[f32],
    m: usize,
    outputs: usize,
    k_pad: usize,
    k_stride: usize,
    out: &mut [f32],
) {
    #[cfg(target_arch = "x86_64")]
    match isa() {
        Isa::Avx512Vnni => {
            // SAFETY: AVX-512F+BW+VNNI verified by `isa()`.
            return unsafe {
                avx512vnni::gemm_packed_u8(
                    packed,
                    neg_w_sum128,
                    scales,
                    bias,
                    v_u8,
                    steps,
                    m,
                    outputs,
                    k_pad,
                    k_stride,
                    out,
                )
            };
        }
        Isa::AvxVnni => {
            // SAFETY: AVX2+AVX-VNNI verified by `isa()`.
            return unsafe {
                avxvnni::gemm_packed_u8(
                    packed,
                    neg_w_sum128,
                    scales,
                    bias,
                    v_u8,
                    steps,
                    m,
                    outputs,
                    k_pad,
                    k_stride,
                    out,
                )
            };
        }
        Isa::Avx2 => {
            // SAFETY: AVX2 verified by `isa()`.
            return unsafe {
                avx2::gemm_packed_u8(
                    packed, scales, bias, v_u8, steps, m, outputs, k_pad, k_stride, out,
                )
            };
        }
        Isa::Plain => {}
    }
    #[cfg(target_arch = "aarch64")]
    if !PLAIN {
        // SAFETY: NEON is part of aarch64 targets in Rust.
        return unsafe {
            neon::gemm_packed_u8(
                packed,
                neg_w_sum128,
                scales,
                bias,
                v_u8,
                steps,
                m,
                outputs,
                k_pad,
                k_stride,
                out,
            )
        };
    }
    plain_packed_u8(
        packed,
        neg_w_sum128,
        scales,
        bias,
        v_u8,
        steps,
        m,
        outputs,
        k_pad,
        k_stride,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn plain_packed_u8(
    packed: &[i8],
    neg_w_sum128: &[i32],
    scales: &[f32],
    bias: &[f32],
    v_u8: &[u8],
    steps: &[f32],
    m: usize,
    outputs: usize,
    k_pad: usize,
    k_stride: usize,
    out: &mut [f32],
) {
    let k_groups = k_pad / K_PACK;
    let n_panels = outputs.div_ceil(N_PACK);
    for p in 0..n_panels {
        let col_base = p * N_PACK;
        let valid = (outputs - col_base).min(N_PACK);
        let panel = &packed[p * k_groups * 64..][..k_groups * 64];
        for row in 0..m {
            let mut acc = [0i32; N_PACK];
            acc.copy_from_slice(&neg_w_sum128[col_base..col_base + N_PACK]);
            let v_row = &v_u8[row * k_stride..];
            for kg in 0..k_groups {
                let v0 = i32::from(v_row[kg * 4]);
                let v1 = i32::from(v_row[kg * 4 + 1]);
                let v2 = i32::from(v_row[kg * 4 + 2]);
                let v3 = i32::from(v_row[kg * 4 + 3]);
                let w_blk = &panel[kg * 64..kg * 64 + 64];
                for c in 0..valid {
                    let w = &w_blk[c * 4..c * 4 + 4];
                    acc[c] += i32::from(w[0]) * v0
                        + i32::from(w[1]) * v1
                        + i32::from(w[2]) * v2
                        + i32::from(w[3]) * v3;
                }
            }
            let st = steps[row];
            let dst = &mut out[row * outputs + col_base..][..valid];
            for c in 0..valid {
                dst[c] = acc[c] as f32 * (st * scales[col_base + c]) + bias[col_base + c];
            }
        }
    }
}

/// Quantizes one `f32` row to dynamic `i8` in `[-127, 127]` shifted by `+128` (`u8`),
/// padding up to `v_u8.len()` with `128` (zero). Returns the step size.
pub fn quantize_u8(x: &[f32], v_u8: &mut [u8]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    match isa() {
        Isa::Avx512Vnni => {
            // SAFETY: AVX-512F+BW verified by `isa()`.
            return unsafe { quantize_u8_avx512(x, v_u8) };
        }
        Isa::AvxVnni | Isa::Avx2 => {
            // SAFETY: AVX2 verified by `isa()`.
            return unsafe { quantize_u8_avx2(x, v_u8) };
        }
        Isa::Plain => {}
    }
    quantize_u8_plain(x, v_u8)
}

#[inline(always)]
fn quantize_u8_plain(x: &[f32], v_u8: &mut [u8]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (chunks, rest) = x.as_chunks::<8>();
    for chunk in chunks {
        for (lane, val) in lanes.iter_mut().zip(chunk) {
            *lane = lane.max(val.abs());
        }
    }
    let max = rest
        .iter()
        .chain(&lanes)
        .fold(0.0f32, |m, v| m.max(v.abs()));
    let step = max.max(f32::MIN_POSITIVE) / 127.0;
    let scale = 1.0 / step;
    const ROUND: f32 = 12_582_912.0;
    for (dst, &val) in v_u8.iter_mut().zip(x) {
        let q = (val * scale + ROUND)
            .to_bits()
            .wrapping_sub(ROUND.to_bits()) as i32;
        *dst = (q.clamp(-127, 127) + 128) as u8;
    }
    v_u8[x.len()..].fill(128);
    step
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn quantize_u8_avx512(x: &[f32], v_u8: &mut [u8]) -> f32 {
    use std::arch::x86_64::{
        _mm512_add_epi32, _mm512_add_ps, _mm512_andnot_ps, _mm512_castps_si512,
        _mm512_cvtepi32_epi8, _mm512_loadu_ps, _mm512_max_epi32, _mm512_max_ps, _mm512_min_epi32,
        _mm512_mul_ps, _mm512_reduce_max_ps, _mm512_set1_epi32, _mm512_set1_ps, _mm512_sub_epi32,
        _mm_storeu_si128,
    };
    let n = x.len();
    let sign_mask = _mm512_set1_ps(-0.0);
    let mut vmax = _mm512_set1_ps(0.0);
    let mut i = 0;
    while i + 16 <= n {
        let v = _mm512_loadu_ps(x.as_ptr().add(i));
        vmax = _mm512_max_ps(vmax, _mm512_andnot_ps(sign_mask, v));
        i += 16;
    }
    let mut max = _mm512_reduce_max_ps(vmax);
    while i < n {
        max = max.max(x[i].abs());
        i += 1;
    }
    let step = max.max(f32::MIN_POSITIVE) / 127.0;
    let scale = 1.0 / step;
    const ROUND: f32 = 12_582_912.0;
    let v_scale = _mm512_set1_ps(scale);
    let v_round = _mm512_set1_ps(ROUND);
    let v_round_bits = _mm512_set1_epi32(ROUND.to_bits() as i32);
    let v_lo = _mm512_set1_epi32(-127);
    let v_hi = _mm512_set1_epi32(127);
    let v_128 = _mm512_set1_epi32(128);
    let mut j = 0;
    while j + 16 <= n {
        let v = _mm512_loadu_ps(x.as_ptr().add(j));
        let added = _mm512_add_ps(_mm512_mul_ps(v, v_scale), v_round);
        let q = _mm512_sub_epi32(_mm512_castps_si512(added), v_round_bits);
        let clamped = _mm512_add_epi32(_mm512_min_epi32(_mm512_max_epi32(q, v_lo), v_hi), v_128);
        _mm_storeu_si128(
            v_u8.as_mut_ptr().add(j).cast(),
            _mm512_cvtepi32_epi8(clamped),
        );
        j += 16;
    }
    while j < n {
        let q = (x[j] * scale + ROUND)
            .to_bits()
            .wrapping_sub(ROUND.to_bits()) as i32;
        v_u8[j] = (q.clamp(-127, 127) + 128) as u8;
        j += 1;
    }
    v_u8[n..].fill(128);
    step
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn quantize_u8_avx2(x: &[f32], v_u8: &mut [u8]) -> f32 {
    quantize_u8_plain(x, v_u8)
}

#[cfg(target_arch = "x86_64")]
mod avx512vnni {
    use std::arch::x86_64::{
        __m512, __m512i, _mm512_add_ps, _mm512_cvtepi32_ps, _mm512_dpbusd_epi32, _mm512_loadu_ps,
        _mm512_loadu_si512, _mm512_mul_ps, _mm512_set1_epi32, _mm512_set1_ps, _mm512_storeu_ps,
    };

    use super::{K_PACK, N_PACK};

    /// Packed `[N/16][K/4][16][4]` AVX-512VNNI GEMM with 8x32 and 4x32 register tiles,
    /// zero horizontal reductions, and 16-wide IEEE-754 bit-exact vectorized epilogue.
    #[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn gemm_packed_u8(
        packed: &[i8],
        neg_w_sum128: &[i32],
        scales: &[f32],
        bias: &[f32],
        v_u8: &[u8],
        steps: &[f32],
        m: usize,
        outputs: usize,
        k_pad: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let k_groups = k_pad / K_PACK;
        let panel_bytes = k_groups * 64;
        let n_panels = outputs.div_ceil(N_PACK);

        // Process 2 panels (32 output columns) at a time while both fit cleanly in full outputs.
        let mut p = 0;
        while p + 1 < n_panels && (p + 2) * N_PACK <= outputs {
            let col0 = p * N_PACK;
            let col1 = col0 + N_PACK;
            let wp0 = packed.as_ptr().add(p * panel_bytes);
            let wp1 = wp0.add(panel_bytes);
            let init0 = _mm512_loadu_si512(neg_w_sum128.as_ptr().add(col0).cast());
            let init1 = _mm512_loadu_si512(neg_w_sum128.as_ptr().add(col1).cast());
            let sc0 = _mm512_loadu_ps(scales.as_ptr().add(col0));
            let sc1 = _mm512_loadu_ps(scales.as_ptr().add(col1));
            let b0 = _mm512_loadu_ps(bias.as_ptr().add(col0));
            let b1 = _mm512_loadu_ps(bias.as_ptr().add(col1));

            let mut row = 0;
            while row + 8 <= m {
                tile_8x32(
                    wp0, wp1, init0, init1, sc0, sc1, b0, b1, v_u8, steps, row, col0, outputs,
                    k_groups, k_stride, out,
                );
                row += 8;
            }
            while row + 4 <= m {
                tile_4x32(
                    wp0, wp1, init0, init1, sc0, sc1, b0, b1, v_u8, steps, row, col0, outputs,
                    k_groups, k_stride, out,
                );
                row += 4;
            }
            while row < m {
                let mut a0 = init0;
                let mut a1 = init1;
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let v4 = (vp.add(kg * 4).cast::<i32>()).read_unaligned();
                    let vv = _mm512_set1_epi32(v4);
                    let w0 = _mm512_loadu_si512(wp0.add(kg * 64).cast());
                    let w1 = _mm512_loadu_si512(wp1.add(kg * 64).cast());
                    a0 = _mm512_dpbusd_epi32(a0, vv, w0);
                    a1 = _mm512_dpbusd_epi32(a1, vv, w1);
                }
                let st = _mm512_set1_ps(steps[row]);
                let dst = out.as_mut_ptr().add(row * outputs + col0);
                _mm512_storeu_ps(
                    dst,
                    _mm512_add_ps(
                        _mm512_mul_ps(_mm512_cvtepi32_ps(a0), _mm512_mul_ps(st, sc0)),
                        b0,
                    ),
                );
                _mm512_storeu_ps(
                    dst.add(16),
                    _mm512_add_ps(
                        _mm512_mul_ps(_mm512_cvtepi32_ps(a1), _mm512_mul_ps(st, sc1)),
                        b1,
                    ),
                );
                row += 1;
            }
            p += 2;
        }

        // Remaining single panel (full 16 cols or tail < 16, e.g. classifier with 4 outputs).
        while p < n_panels {
            let col0 = p * N_PACK;
            let valid = (outputs - col0).min(N_PACK);
            let wp0 = packed.as_ptr().add(p * panel_bytes);
            let init0 = _mm512_loadu_si512(neg_w_sum128.as_ptr().add(col0).cast());
            let sc0 = _mm512_loadu_ps(scales.as_ptr().add(col0));
            let b0 = _mm512_loadu_ps(bias.as_ptr().add(col0));
            let mut row = 0;
            while row + 4 <= m {
                let mut a = [init0; 4];
                let vps = [
                    v_u8.as_ptr().add(row * k_stride),
                    v_u8.as_ptr().add((row + 1) * k_stride),
                    v_u8.as_ptr().add((row + 2) * k_stride),
                    v_u8.as_ptr().add((row + 3) * k_stride),
                ];
                for kg in 0..k_groups {
                    let w0 = _mm512_loadu_si512(wp0.add(kg * 64).cast());
                    for r in 0..4 {
                        let v4 = (vps[r].add(kg * 4).cast::<i32>()).read_unaligned();
                        a[r] = _mm512_dpbusd_epi32(a[r], _mm512_set1_epi32(v4), w0);
                    }
                }
                for r in 0..4 {
                    let st = _mm512_set1_ps(steps[row + r]);
                    let res = _mm512_add_ps(
                        _mm512_mul_ps(_mm512_cvtepi32_ps(a[r]), _mm512_mul_ps(st, sc0)),
                        b0,
                    );
                    store_partial(out.as_mut_ptr().add((row + r) * outputs + col0), res, valid);
                }
                row += 4;
            }
            while row < m {
                let mut a0 = init0;
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let w0 = _mm512_loadu_si512(wp0.add(kg * 64).cast());
                    let v4 = (vp.add(kg * 4).cast::<i32>()).read_unaligned();
                    a0 = _mm512_dpbusd_epi32(a0, _mm512_set1_epi32(v4), w0);
                }
                let st = _mm512_set1_ps(steps[row]);
                let res = _mm512_add_ps(
                    _mm512_mul_ps(_mm512_cvtepi32_ps(a0), _mm512_mul_ps(st, sc0)),
                    b0,
                );
                store_partial(out.as_mut_ptr().add(row * outputs + col0), res, valid);
                row += 1;
            }
            p += 1;
        }
    }

    #[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
    #[inline]
    #[allow(clippy::too_many_arguments)]
    unsafe fn tile_8x32(
        wp0: *const i8,
        wp1: *const i8,
        init0: __m512i,
        init1: __m512i,
        sc0: __m512,
        sc1: __m512,
        b0: __m512,
        b1: __m512,
        v_u8: &[u8],
        steps: &[f32],
        row: usize,
        col0: usize,
        outputs: usize,
        k_groups: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let mut a0 = [init0; 8];
        let mut a1 = [init1; 8];
        let vp = v_u8.as_ptr().add(row * k_stride);
        for kg in 0..k_groups {
            let w0 = _mm512_loadu_si512(wp0.add(kg * 64).cast());
            let w1 = _mm512_loadu_si512(wp1.add(kg * 64).cast());
            let kb = kg * 4;
            for r in 0..8 {
                let v4 = (vp.add(r * k_stride + kb).cast::<i32>()).read_unaligned();
                let vv = _mm512_set1_epi32(v4);
                a0[r] = _mm512_dpbusd_epi32(a0[r], vv, w0);
                a1[r] = _mm512_dpbusd_epi32(a1[r], vv, w1);
            }
        }
        for r in 0..8 {
            let st = _mm512_set1_ps(steps[row + r]);
            let dst = out.as_mut_ptr().add((row + r) * outputs + col0);
            _mm512_storeu_ps(
                dst,
                _mm512_add_ps(
                    _mm512_mul_ps(_mm512_cvtepi32_ps(a0[r]), _mm512_mul_ps(st, sc0)),
                    b0,
                ),
            );
            _mm512_storeu_ps(
                dst.add(16),
                _mm512_add_ps(
                    _mm512_mul_ps(_mm512_cvtepi32_ps(a1[r]), _mm512_mul_ps(st, sc1)),
                    b1,
                ),
            );
        }
    }

    #[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
    #[inline]
    #[allow(clippy::too_many_arguments)]
    unsafe fn tile_4x32(
        wp0: *const i8,
        wp1: *const i8,
        init0: __m512i,
        init1: __m512i,
        sc0: __m512,
        sc1: __m512,
        b0: __m512,
        b1: __m512,
        v_u8: &[u8],
        steps: &[f32],
        row: usize,
        col0: usize,
        outputs: usize,
        k_groups: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let mut a0 = [init0; 4];
        let mut a1 = [init1; 4];
        let vp = v_u8.as_ptr().add(row * k_stride);
        for kg in 0..k_groups {
            let w0 = _mm512_loadu_si512(wp0.add(kg * 64).cast());
            let w1 = _mm512_loadu_si512(wp1.add(kg * 64).cast());
            let kb = kg * 4;
            for r in 0..4 {
                let v4 = (vp.add(r * k_stride + kb).cast::<i32>()).read_unaligned();
                let vv = _mm512_set1_epi32(v4);
                a0[r] = _mm512_dpbusd_epi32(a0[r], vv, w0);
                a1[r] = _mm512_dpbusd_epi32(a1[r], vv, w1);
            }
        }
        for r in 0..4 {
            let st = _mm512_set1_ps(steps[row + r]);
            let dst = out.as_mut_ptr().add((row + r) * outputs + col0);
            _mm512_storeu_ps(
                dst,
                _mm512_add_ps(
                    _mm512_mul_ps(_mm512_cvtepi32_ps(a0[r]), _mm512_mul_ps(st, sc0)),
                    b0,
                ),
            );
            _mm512_storeu_ps(
                dst.add(16),
                _mm512_add_ps(
                    _mm512_mul_ps(_mm512_cvtepi32_ps(a1[r]), _mm512_mul_ps(st, sc1)),
                    b1,
                ),
            );
        }
    }

    #[target_feature(enable = "avx512f")]
    #[inline]
    unsafe fn store_partial(dst: *mut f32, v: __m512, valid: usize) {
        if valid == N_PACK {
            _mm512_storeu_ps(dst, v);
        } else {
            let mut tmp = [0.0f32; N_PACK];
            _mm512_storeu_ps(tmp.as_mut_ptr(), v);
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, valid);
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m256, _mm256_abs_epi8, _mm256_add_epi32, _mm256_add_ps, _mm256_cvtepi32_ps,
        _mm256_loadu_ps, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16,
        _mm256_mul_ps, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_ps, _mm256_setzero_si256,
        _mm256_sign_epi8, _mm256_storeu_ps,
    };

    use super::{K_PACK, N_PACK};

    /// Packed `[N/16][K/4][16][4]` AVX2 GEMM using exact `_mm256_maddubs_epi16(abs(w), sign(q, w))`
    /// plus `_mm256_madd_epi16(1)` (8 output channels per YMM, zero horizontal reductions, zero
    /// saturation because every pair sum is bounded by `2 * 128 * 127 = 32,512 <= 32,767`).
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn gemm_packed_u8(
        packed: &[i8],
        scales: &[f32],
        bias: &[f32],
        v_u8: &[u8],
        steps: &[f32],
        m: usize,
        outputs: usize,
        k_pad: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let k_groups = k_pad / K_PACK;
        let panel_bytes = k_groups * 64;
        let n_panels = outputs.div_ceil(N_PACK);
        let ones = _mm256_set1_epi16(1);
        const SIGN_FLIP: u32 = 0x8080_8080;

        for p in 0..n_panels {
            let col0 = p * N_PACK;
            let valid = (outputs - col0).min(N_PACK);
            let wp = packed.as_ptr().add(p * panel_bytes);
            let sc0 = _mm256_loadu_ps(scales.as_ptr().add(col0));
            let sc1 = _mm256_loadu_ps(scales.as_ptr().add(col0 + 8));
            let b0 = _mm256_loadu_ps(bias.as_ptr().add(col0));
            let b1 = _mm256_loadu_ps(bias.as_ptr().add(col0 + 8));

            let mut row = 0;
            while row + 4 <= m {
                let mut a0 = [_mm256_setzero_si256(); 4];
                let mut a1 = [_mm256_setzero_si256(); 4];
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let w0 = _mm256_loadu_si256(wp.add(kg * 64).cast());
                    let w1 = _mm256_loadu_si256(wp.add(kg * 64 + 32).cast());
                    let aw0 = _mm256_abs_epi8(w0);
                    let aw1 = _mm256_abs_epi8(w1);
                    let kb = kg * 4;
                    for r in 0..4 {
                        let q4 =
                            (vp.add(r * k_stride + kb).cast::<u32>()).read_unaligned() ^ SIGN_FLIP;
                        let qv = _mm256_set1_epi32(q4 as i32);
                        let p0 = _mm256_maddubs_epi16(aw0, _mm256_sign_epi8(qv, w0));
                        let p1 = _mm256_maddubs_epi16(aw1, _mm256_sign_epi8(qv, w1));
                        a0[r] = _mm256_add_epi32(a0[r], _mm256_madd_epi16(p0, ones));
                        a1[r] = _mm256_add_epi32(a1[r], _mm256_madd_epi16(p1, ones));
                    }
                }
                for r in 0..4 {
                    let st = _mm256_set1_ps(steps[row + r]);
                    let r0 = _mm256_add_ps(
                        _mm256_mul_ps(_mm256_cvtepi32_ps(a0[r]), _mm256_mul_ps(st, sc0)),
                        b0,
                    );
                    let r1 = _mm256_add_ps(
                        _mm256_mul_ps(_mm256_cvtepi32_ps(a1[r]), _mm256_mul_ps(st, sc1)),
                        b1,
                    );
                    let dst = out.as_mut_ptr().add((row + r) * outputs + col0);
                    store_pair(dst, r0, r1, valid);
                }
                row += 4;
            }
            while row < m {
                let mut a0 = _mm256_setzero_si256();
                let mut a1 = _mm256_setzero_si256();
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let w0 = _mm256_loadu_si256(wp.add(kg * 64).cast());
                    let w1 = _mm256_loadu_si256(wp.add(kg * 64 + 32).cast());
                    let q4 = (vp.add(kg * 4).cast::<u32>()).read_unaligned() ^ SIGN_FLIP;
                    let qv = _mm256_set1_epi32(q4 as i32);
                    let p0 = _mm256_maddubs_epi16(_mm256_abs_epi8(w0), _mm256_sign_epi8(qv, w0));
                    let p1 = _mm256_maddubs_epi16(_mm256_abs_epi8(w1), _mm256_sign_epi8(qv, w1));
                    a0 = _mm256_add_epi32(a0, _mm256_madd_epi16(p0, ones));
                    a1 = _mm256_add_epi32(a1, _mm256_madd_epi16(p1, ones));
                }
                let st = _mm256_set1_ps(steps[row]);
                let r0 = _mm256_add_ps(
                    _mm256_mul_ps(_mm256_cvtepi32_ps(a0), _mm256_mul_ps(st, sc0)),
                    b0,
                );
                let r1 = _mm256_add_ps(
                    _mm256_mul_ps(_mm256_cvtepi32_ps(a1), _mm256_mul_ps(st, sc1)),
                    b1,
                );
                let dst = out.as_mut_ptr().add(row * outputs + col0);
                store_pair(dst, r0, r1, valid);
                row += 1;
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_pair(dst: *mut f32, r0: __m256, r1: __m256, valid: usize) {
        if valid == N_PACK {
            _mm256_storeu_ps(dst, r0);
            _mm256_storeu_ps(dst.add(8), r1);
        } else {
            let mut tmp = [0.0f32; N_PACK];
            _mm256_storeu_ps(tmp.as_mut_ptr(), r0);
            _mm256_storeu_ps(tmp.as_mut_ptr().add(8), r1);
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, valid);
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avxvnni {
    use std::arch::x86_64::{
        __m256, _mm256_add_ps, _mm256_cvtepi32_ps, _mm256_dpbusd_epi32, _mm256_loadu_ps,
        _mm256_loadu_si256, _mm256_mul_ps, _mm256_set1_epi32, _mm256_set1_ps, _mm256_storeu_ps,
    };

    use super::{K_PACK, N_PACK};

    /// Packed `[N/16][K/4][16][4]` AVX-VNNI GEMM for CPUs with 256-bit `vpdpbusd`
    /// without AVX-512 (e.g. Intel 12th–14th gen / Core Ultra laptops).
    #[target_feature(enable = "avx2,avxvnni")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn gemm_packed_u8(
        packed: &[i8],
        neg_w_sum128: &[i32],
        scales: &[f32],
        bias: &[f32],
        v_u8: &[u8],
        steps: &[f32],
        m: usize,
        outputs: usize,
        k_pad: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let k_groups = k_pad / K_PACK;
        let panel_bytes = k_groups * 64;
        let n_panels = outputs.div_ceil(N_PACK);

        for p in 0..n_panels {
            let col0 = p * N_PACK;
            let valid = (outputs - col0).min(N_PACK);
            let wp = packed.as_ptr().add(p * panel_bytes);
            let init0 = _mm256_loadu_si256(neg_w_sum128.as_ptr().add(col0).cast());
            let init1 = _mm256_loadu_si256(neg_w_sum128.as_ptr().add(col0 + 8).cast());
            let sc0 = _mm256_loadu_ps(scales.as_ptr().add(col0));
            let sc1 = _mm256_loadu_ps(scales.as_ptr().add(col0 + 8));
            let b0 = _mm256_loadu_ps(bias.as_ptr().add(col0));
            let b1 = _mm256_loadu_ps(bias.as_ptr().add(col0 + 8));

            let mut row = 0;
            while row + 4 <= m {
                let mut a0 = [init0; 4];
                let mut a1 = [init1; 4];
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let w0 = _mm256_loadu_si256(wp.add(kg * 64).cast());
                    let w1 = _mm256_loadu_si256(wp.add(kg * 64 + 32).cast());
                    let kb = kg * 4;
                    for r in 0..4 {
                        let v4 = (vp.add(r * k_stride + kb).cast::<i32>()).read_unaligned();
                        let vv = _mm256_set1_epi32(v4);
                        a0[r] = _mm256_dpbusd_epi32(a0[r], vv, w0);
                        a1[r] = _mm256_dpbusd_epi32(a1[r], vv, w1);
                    }
                }
                for r in 0..4 {
                    let st = _mm256_set1_ps(steps[row + r]);
                    let r0 = _mm256_add_ps(
                        _mm256_mul_ps(_mm256_cvtepi32_ps(a0[r]), _mm256_mul_ps(st, sc0)),
                        b0,
                    );
                    let r1 = _mm256_add_ps(
                        _mm256_mul_ps(_mm256_cvtepi32_ps(a1[r]), _mm256_mul_ps(st, sc1)),
                        b1,
                    );
                    let dst = out.as_mut_ptr().add((row + r) * outputs + col0);
                    store_pair(dst, r0, r1, valid);
                }
                row += 4;
            }
            while row < m {
                let mut a0 = init0;
                let mut a1 = init1;
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let w0 = _mm256_loadu_si256(wp.add(kg * 64).cast());
                    let w1 = _mm256_loadu_si256(wp.add(kg * 64 + 32).cast());
                    let v4 = (vp.add(kg * 4).cast::<i32>()).read_unaligned();
                    let vv = _mm256_set1_epi32(v4);
                    a0 = _mm256_dpbusd_epi32(a0, vv, w0);
                    a1 = _mm256_dpbusd_epi32(a1, vv, w1);
                }
                let st = _mm256_set1_ps(steps[row]);
                let r0 = _mm256_add_ps(
                    _mm256_mul_ps(_mm256_cvtepi32_ps(a0), _mm256_mul_ps(st, sc0)),
                    b0,
                );
                let r1 = _mm256_add_ps(
                    _mm256_mul_ps(_mm256_cvtepi32_ps(a1), _mm256_mul_ps(st, sc1)),
                    b1,
                );
                let dst = out.as_mut_ptr().add(row * outputs + col0);
                store_pair(dst, r0, r1, valid);
                row += 1;
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn store_pair(dst: *mut f32, r0: __m256, r1: __m256, valid: usize) {
        if valid == N_PACK {
            _mm256_storeu_ps(dst, r0);
            _mm256_storeu_ps(dst.add(8), r1);
        } else {
            let mut tmp = [0.0f32; N_PACK];
            _mm256_storeu_ps(tmp.as_mut_ptr(), r0);
            _mm256_storeu_ps(tmp.as_mut_ptr().add(8), r1);
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, valid);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::{
        vaddq_f32, vaddq_s32, vcvtq_f32_s32, vdupq_n_f32, vdupq_n_s32, vdupq_n_u32, vget_high_s16,
        vget_high_s8, vget_high_u8, vget_low_s16, vget_low_s8, vget_low_u8, vld1q_f32, vld1q_s32,
        vld1q_s8, vmlal_s16, vmovl_s8, vmovl_u8, vmulq_f32, vpaddq_s32, vreinterpretq_s16_u16,
        vreinterpretq_u8_u32, vst1q_f32,
    };

    use super::{K_PACK, N_PACK};

    /// Packed `[N/16][K/4][16][4]` NEON GEMM for aarch64 (macOS Apple Silicon / ARM Linux).
    #[target_feature(enable = "neon")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn gemm_packed_u8(
        packed: &[i8],
        neg_w_sum128: &[i32],
        scales: &[f32],
        bias: &[f32],
        v_u8: &[u8],
        steps: &[f32],
        m: usize,
        outputs: usize,
        k_pad: usize,
        k_stride: usize,
        out: &mut [f32],
    ) {
        let k_groups = k_pad / K_PACK;
        let panel_bytes = k_groups * 64;
        let n_panels = outputs.div_ceil(N_PACK);

        for p in 0..n_panels {
            let col0 = p * N_PACK;
            let valid = (outputs - col0).min(N_PACK);
            let wp = packed.as_ptr().add(p * panel_bytes);
            let inits = [
                vld1q_s32(neg_w_sum128.as_ptr().add(col0)),
                vld1q_s32(neg_w_sum128.as_ptr().add(col0 + 4)),
                vld1q_s32(neg_w_sum128.as_ptr().add(col0 + 8)),
                vld1q_s32(neg_w_sum128.as_ptr().add(col0 + 12)),
            ];
            let scs = [
                vld1q_f32(scales.as_ptr().add(col0)),
                vld1q_f32(scales.as_ptr().add(col0 + 4)),
                vld1q_f32(scales.as_ptr().add(col0 + 8)),
                vld1q_f32(scales.as_ptr().add(col0 + 12)),
            ];
            let bs = [
                vld1q_f32(bias.as_ptr().add(col0)),
                vld1q_f32(bias.as_ptr().add(col0 + 4)),
                vld1q_f32(bias.as_ptr().add(col0 + 8)),
                vld1q_f32(bias.as_ptr().add(col0 + 12)),
            ];
            for row in 0..m {
                let mut acc = inits;
                let vp = v_u8.as_ptr().add(row * k_stride);
                for kg in 0..k_groups {
                    let v4 = (vp.add(kg * 4).cast::<u32>()).read_unaligned();
                    let vv = vreinterpretq_u8_u32(vdupq_n_u32(v4));
                    let vl = vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(vv)));
                    let vh = vreinterpretq_s16_u16(vmovl_u8(vget_high_u8(vv)));
                    let v_lo0 = vget_low_s16(vl);
                    let v_hi0 = vget_high_s16(vl);
                    let v_lo1 = vget_low_s16(vh);
                    let v_hi1 = vget_high_s16(vh);
                    for g in 0..4 {
                        let w8 = vld1q_s8(wp.add(kg * 64 + g * 16));
                        let wl = vmovl_s8(vget_low_s8(w8));
                        let wh = vmovl_s8(vget_high_s8(w8));
                        // 4 channels x 4 K elements: pairwise sum 4 products per channel.
                        let p0 = vmlal_s16(vdupq_n_s32(0), vget_low_s16(wl), v_lo0);
                        let p1 = vmlal_s16(vdupq_n_s32(0), vget_high_s16(wl), v_hi0);
                        let p2 = vmlal_s16(vdupq_n_s32(0), vget_low_s16(wh), v_lo1);
                        let p3 = vmlal_s16(vdupq_n_s32(0), vget_high_s16(wh), v_hi1);
                        let sum01 = vpaddq_s32(p0, p1);
                        let sum23 = vpaddq_s32(p2, p3);
                        acc[g] = vaddq_s32(acc[g], vpaddq_s32(sum01, sum23));
                    }
                }
                let st = vdupq_n_f32(steps[row]);
                let mut tmp = [0.0f32; N_PACK];
                for g in 0..4 {
                    let res = vaddq_f32(
                        vmulq_f32(vcvtq_f32_s32(acc[g]), vmulq_f32(st, scs[g])),
                        bs[g],
                    );
                    vst1q_f32(tmp.as_mut_ptr().add(g * 4), res);
                }
                std::ptr::copy_nonoverlapping(
                    tmp.as_ptr(),
                    out.as_mut_ptr().add(row * outputs + col0),
                    valid,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_weights(raw: &[i8], outputs: usize, inputs: usize) -> (Vec<i8>, Vec<i32>) {
        let n_pad = outputs.next_multiple_of(N_PACK);
        let k_pad = inputs.next_multiple_of(K_PACK);
        let k_groups = k_pad / K_PACK;
        let mut packed = vec![0i8; (n_pad / N_PACK) * k_groups * 64];
        let mut neg_w_sum128 = vec![0i32; n_pad];
        for col in 0..outputs {
            let p = col / N_PACK;
            let c = col % N_PACK;
            let mut sum = 0i32;
            for k in 0..inputs {
                let v = raw[col * inputs + k];
                sum += i32::from(v);
                packed[p * k_groups * 64 + (k / K_PACK) * 64 + c * K_PACK + (k % K_PACK)] = v;
            }
            neg_w_sum128[col] = -sum * 128;
        }
        (packed, neg_w_sum128)
    }

    #[test]
    fn packed_gemm_matches_plain_bit_for_bit() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as u32
        };
        for &(m, inputs, outputs) in &[
            (1usize, 4usize, 4usize),
            (3, 16, 15),
            (5, 64, 17),
            (7, 128, 33),
            (9, 256, 64),
            (17, 256, 256),
            (9, 1024, 256),
        ] {
            let k_pad = inputs.next_multiple_of(K_PACK);
            let k_stride = inputs.next_multiple_of(64);
            let n_pad = outputs.next_multiple_of(N_PACK);
            // Include extreme -128/+127 weights and -127/+127 activations to stress saturation.
            let raw: Vec<i8> = (0..outputs * inputs)
                .map(|i| match i % 13 {
                    0 => -128,
                    1 => 127,
                    2 => 0,
                    _ => (next() & 0xff) as i8,
                })
                .collect();
            let (packed, neg_w_sum128) = pack_weights(&raw, outputs, inputs);
            let mut v_u8 = vec![128u8; m * k_stride];
            for r in 0..m {
                for k in 0..inputs {
                    let q: i32 = match (r + k) % 11 {
                        0 => -127,
                        1 => 127,
                        2 => 0,
                        _ => (next() % 255) as i32 - 127,
                    };
                    v_u8[r * k_stride + k] = (q + 128) as u8;
                }
            }
            let steps: Vec<f32> = (0..m).map(|r| 0.01 * (r as f32 + 1.0)).collect();
            let mut scales = vec![0.0f32; n_pad];
            let mut bias = vec![0.0f32; n_pad];
            for c in 0..outputs {
                scales[c] = 0.005 * ((c % 17) as f32 + 1.0);
                bias[c] = -0.5 + 0.03 * (c as f32);
            }

            let mut expected = vec![0.0f32; m * outputs];
            plain_packed_u8(
                &packed,
                &neg_w_sum128,
                &scales,
                &bias,
                &v_u8,
                &steps,
                m,
                outputs,
                k_pad,
                k_stride,
                &mut expected,
            );

            let mut got = vec![0.0f32; m * outputs];
            gemm_packed_u8(
                &packed,
                &neg_w_sum128,
                &scales,
                &bias,
                &v_u8,
                &steps,
                m,
                outputs,
                k_pad,
                k_stride,
                &mut got,
            );
            assert_eq!(
                got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "mismatch for shape ({m}, {inputs}, {outputs})"
            );

            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                let mut got_avx2 = vec![0.0f32; m * outputs];
                // SAFETY: checked `avx2` feature above.
                unsafe {
                    avx2::gemm_packed_u8(
                        &packed,
                        &scales,
                        &bias,
                        &v_u8,
                        &steps,
                        m,
                        outputs,
                        k_pad,
                        k_stride,
                        &mut got_avx2,
                    );
                }
                assert_eq!(
                    got_avx2.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "avx2 mismatch for shape ({m}, {inputs}, {outputs})"
                );
            }
        }
    }

    #[test]
    fn quantize_u8_matches_plain_bit_for_bit() {
        for len in [4usize, 15, 16, 17, 64, 256, 1024] {
            let x: Vec<f32> = (0..len).map(|i| ((i as f32) - 50.0) * 0.137).collect();
            let pad = len.next_multiple_of(4);
            let mut a = vec![0u8; pad];
            let mut b = vec![0u8; pad];
            let sa = quantize_u8_plain(&x, &mut a);
            let sb = quantize_u8(&x, &mut b);
            assert_eq!(sa.to_bits(), sb.to_bits());
            assert_eq!(a, b);
        }
    }
}
