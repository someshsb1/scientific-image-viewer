//! High-performance SIMD-accelerated 16-bit to 8-bit dynamic windowing and LUT scaling.
//!
//! Scientific microscopy and neuroimaging data are commonly digitized at 12-bit to 16-bit resolution
//! with high dynamic range. Rendering to web clients requires normalizing to 8-bit [0..255]
//! based on user contrast thresholds [window_min, window_max].
//!
//! This module provides two complementary high-speed pathways:
//! 1. Cache-resident 64KB Lookup Table (LUT): Fits entirely within CPU L1/L2 cache.
//! 2. Explicit AVX2 SIMD vectorization: Processes 16 pixels per instruction using saturated arithmetic.

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Precomputed 64KB lookup table for 16-bit to 8-bit mapping.
/// Generating this table takes ~15 microseconds and eliminates all per-pixel floating-point division.
pub struct NormalizationLut {
    lut: Box<[u8; 65536]>,
}

impl NormalizationLut {
    pub fn new(min_val: f32, max_val: f32) -> Self {
        let mut lut = Box::new([0u8; 65536]);
        let diff = (max_val - min_val).max(1e-6);
        let scale = 255.0 / diff;

        for (val, out) in lut.iter_mut().enumerate() {
            let v = val as f32;
            if v <= min_val {
                *out = 0;
            } else if v >= max_val {
                *out = 255;
            } else {
                let scaled = ((v - min_val) * scale).round();
                *out = scaled.clamp(0.0, 255.0) as u8;
            }
        }

        Self { lut }
    }

    /// Apply the LUT across a 16-bit slice into an 8-bit output slice using 8x loop unrolling.
    #[inline]
    pub fn apply(&self, src: &[u16], dst: &mut [u8]) {
        assert_eq!(src.len(), dst.len(), "Source and destination lengths must match");

        let len = src.len();
        let chunks_8 = len / 8;
        let remainder = len % 8;

        let src_ptr = src.as_ptr();
        let dst_ptr = dst.as_mut_ptr();
        let lut_ptr = self.lut.as_ptr();

        // 8x unrolled loop for high instruction-level parallelism (ILP)
        unsafe {
            for i in 0..chunks_8 {
                let base = i * 8;
                *dst_ptr.add(base) = *lut_ptr.add(*src_ptr.add(base) as usize);
                *dst_ptr.add(base + 1) = *lut_ptr.add(*src_ptr.add(base + 1) as usize);
                *dst_ptr.add(base + 2) = *lut_ptr.add(*src_ptr.add(base + 2) as usize);
                *dst_ptr.add(base + 3) = *lut_ptr.add(*src_ptr.add(base + 3) as usize);
                *dst_ptr.add(base + 4) = *lut_ptr.add(*src_ptr.add(base + 4) as usize);
                *dst_ptr.add(base + 5) = *lut_ptr.add(*src_ptr.add(base + 5) as usize);
                *dst_ptr.add(base + 6) = *lut_ptr.add(*src_ptr.add(base + 6) as usize);
                *dst_ptr.add(base + 7) = *lut_ptr.add(*src_ptr.add(base + 7) as usize);
            }

            let rem_base = chunks_8 * 8;
            for i in 0..remainder {
                *dst_ptr.add(rem_base + i) = *lut_ptr.add(*src_ptr.add(rem_base + i) as usize);
            }
        }
    }
}

/// Dispatches pixel normalization to AVX2 SIMD if hardware support is detected at runtime,
/// otherwise falls back to the cache-resident LUT.
pub fn normalize_16bit_to_8bit(src: &[u16], dst: &mut [u8], min_val: f32, max_val: f32) {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && min_val >= 0.0 && max_val <= 65535.0 {
            unsafe {
                normalize_avx2(src, dst, min_val, max_val);
                return;
            }
        }
    }

    // Portable fallback: 64KB cache-resident LUT
    let lut = NormalizationLut::new(min_val, max_val);
    lut.apply(src, dst);
}

/// AVX2-accelerated 16-pixel vectorized normalization.
/// Uses saturated 16-bit subtraction and fixed-point multiplication.
#[target_feature(enable = "avx2")]
#[cfg(target_arch = "x86_64")]
unsafe fn normalize_avx2(src: &[u16], dst: &mut [u8], min_val: f32, max_val: f32) {
    let len = src.len();
    assert_eq!(len, dst.len());

    let u_min = min_val.clamp(0.0, 65535.0) as u16;
    let diff = (max_val - min_val).max(1.0);
    // Fixed-point scaling factor: scale * 2^16
    let scale_factor = ((255.0 / diff) * 65536.0).min(65535.0) as u32;

    let v_min = _mm256_set1_epi16(u_min as i16);
    let v_scale_low = _mm256_set1_epi32((scale_factor & 0xFFFF) as i32);

    let chunks = len / 16;
    let remainder = len % 16;

    let mut src_ptr = src.as_ptr();
    let mut dst_ptr = dst.as_mut_ptr();

    for _ in 0..chunks {
        // 1. Load 16 unsigned 16-bit pixels (256 bits total)
        let pixels = _mm256_loadu_si256(src_ptr as *const __m256i);

        // 2. Saturated subtraction: pixels < min_val become 0 in 1 cycle
        let sub = _mm256_subs_epu16(pixels, v_min);

        // 3. Unpack into two 8-element 32-bit registers to perform 32-bit arithmetic
        let low_16 = _mm256_unpacklo_epi16(sub, _mm256_setzero_si256());
        let high_16 = _mm256_unpackhi_epi16(sub, _mm256_setzero_si256());

        // Multiply by fixed-point factor and shift right 16 bits
        let scaled_low = _mm256_srli_epi32::<16>(_mm256_mullo_epi32(low_16, v_scale_low));
        let scaled_high = _mm256_srli_epi32::<16>(_mm256_mullo_epi32(high_16, v_scale_low));

        // Clamp to 255 using saturated pack down to 16-bit
        let packed_16 = _mm256_packus_epi32(scaled_low, scaled_high);

        // Permute to correct order across 128-bit lane boundary
        let permuted_16 = _mm256_permute4x64_epi64::<0xD8>(packed_16);

        // Pack down from 16-bit to unsigned 8-bit
        let packed_8 = _mm256_packus_epi16(permuted_16, _mm256_setzero_si256());
        let permuted_8 = _mm256_permute4x64_epi64::<0xD8>(packed_8);

        // Store 16 8-bit bytes to output buffer
        let out_128 = _mm256_castsi256_si128(permuted_8);
        _mm_storeu_si128(dst_ptr as *mut __m128i, out_128);

        src_ptr = src_ptr.add(16);
        dst_ptr = dst_ptr.add(16);
    }

    // Remainder handling
    if remainder > 0 {
        let lut = NormalizationLut::new(min_val, max_val);
        let rem_src = std::slice::from_raw_parts(src_ptr, remainder);
        let rem_dst = std::slice::from_raw_parts_mut(dst_ptr, remainder);
        lut.apply(rem_src, rem_dst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lut_clamping() {
        let lut = NormalizationLut::new(100.0, 200.0);
        let src = vec![50, 100, 150, 200, 300];
        let mut dst = vec![0u8; 5];
        lut.apply(&src, &mut dst);

        assert_eq!(dst[0], 0);   // < min
        assert_eq!(dst[1], 0);   // == min
        assert!(dst[2] > 120 && dst[2] < 135); // midpoint ~128
        assert_eq!(dst[3], 255); // == max
        assert_eq!(dst[4], 255); // > max
    }

    #[test]
    fn test_normalize_matches_lut() {
        let src: Vec<u16> = (0..512).map(|i| (i * 128) as u16).collect();
        let mut dst_lut = vec![0u8; 512];
        let mut dst_simd = vec![0u8; 512];

        let lut = NormalizationLut::new(1000.0, 40000.0);
        lut.apply(&src, &mut dst_lut);

        normalize_16bit_to_8bit(&src, &mut dst_simd, 1000.0, 40000.0);

        for i in 0..512 {
            let diff = (dst_lut[i] as i16 - dst_simd[i] as i16).abs();
            assert!(diff <= 1, "Discrepancy at index {}: lut={}, simd={}", i, dst_lut[i], dst_simd[i]);
        }
    }
}

