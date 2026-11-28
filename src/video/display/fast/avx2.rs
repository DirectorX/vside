//! Eight-pixel PQ to SDR kernel. Other transfers stay on their existing paths.
use super::*;
use std::arch::x86_64::*;

#[inline]
#[target_feature(enable = "avx2")]
fn lookup(curve: &Curve, value: __m256) -> __m256 {
    let position = _mm256_mul_ps(
        _mm256_min_ps(
            _mm256_max_ps(value, _mm256_setzero_ps()),
            _mm256_set1_ps(1.),
        ),
        _mm256_set1_ps(STEPS as f32),
    );
    let index = _mm256_min_epi32(
        _mm256_cvttps_epi32(position),
        _mm256_set1_epi32(STEPS as i32 - 1),
    );
    // SAFETY: indices are in 0..STEPS and the table has STEPS+1 samples.
    let (lo, hi) = unsafe {
        let ptr = curve.values.as_ptr();
        (
            _mm256_i32gather_ps::<4>(ptr, index),
            _mm256_i32gather_ps::<4>(ptr, _mm256_add_epi32(index, _mm256_set1_epi32(1))),
        )
    };
    _mm256_add_ps(
        lo,
        _mm256_mul_ps(
            _mm256_sub_ps(hi, lo),
            _mm256_sub_ps(position, _mm256_cvtepi32_ps(index)),
        ),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn dot(row: [f32; 3], [r, g, b]: [__m256; 3]) -> __m256 {
    _mm256_add_ps(
        _mm256_add_ps(
            _mm256_mul_ps(r, _mm256_set1_ps(row[0])),
            _mm256_mul_ps(g, _mm256_set1_ps(row[1])),
        ),
        _mm256_mul_ps(b, _mm256_set1_ps(row[2])),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn unpack(source: &[[f32; 3]; 8]) -> [__m256; 3] {
    let ptr = source.as_ptr().cast::<f32>();
    // SAFETY: three unaligned loads cover exactly 24 f32s.
    let (a, b, c) = unsafe {
        (
            _mm256_loadu_ps(ptr),
            _mm256_loadu_ps(ptr.add(8)),
            _mm256_loadu_ps(ptr.add(16)),
        )
    };
    // Select each channel from the three consecutive blocks. Indices wrap
    // modulo eight; each blend chooses the block containing that sample.
    let permute = |indices| {
        [
            _mm256_permutevar8x32_ps(a, indices),
            _mm256_permutevar8x32_ps(b, indices),
            _mm256_permutevar8x32_ps(c, indices),
        ]
    };
    let [ra, rb, rc] = permute(_mm256_setr_epi32(0, 3, 6, 1, 4, 7, 2, 5));
    let [ga, gb, gc] = permute(_mm256_setr_epi32(1, 4, 7, 2, 5, 0, 3, 6));
    let [ba, bb, bc] = permute(_mm256_setr_epi32(2, 5, 0, 3, 6, 1, 4, 7));
    [
        _mm256_blend_ps::<0xc0>(_mm256_blend_ps::<0x38>(ra, rb), rc),
        _mm256_blend_ps::<0xe0>(_mm256_blend_ps::<0x18>(ga, gb), gc),
        _mm256_blend_ps::<0xe0>(_mm256_blend_ps::<0x1c>(ba, bb), bc),
    ]
}

/// Caller must check AVX2 support and dispatch only for finite PQ frames.
#[target_feature(enable = "avx2")]
pub(super) fn draw(rows: Rows<'_>, width: usize, pipeline: &Pipeline<'_>) {
    let first_row = rows.start / width;
    for (y, (source, output)) in rows
        .source
        .chunks_exact(width)
        .zip(rows.output.chunks_exact_mut(width * 4))
        .enumerate()
    {
        let noise = BAYER[(first_row + y) & 7].map(|v| (f32::from(v) + 0.5) / 64. - 0.5);
        // SAFETY: the load reads exactly eight f32s.
        let dither = unsafe { _mm256_loadu_ps(noise.as_ptr()) };
        let (groups, tail) = source.as_chunks::<8>();
        let (dest, tail_dest) = output.as_chunks_mut::<32>();
        for (source, dest) in groups.iter().zip(dest) {
            draw_eight(source, dest, dither, pipeline);
        }
        // Each processed group spans a full horizontal dither period.
        draw_scalar_row(tail, tail_dest, &noise, 0, pipeline);
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn draw_eight(source: &[[f32; 3]; 8], dest: &mut [u8; 32], noise: __m256, pipeline: &Pipeline<'_>) {
    let [r, g, b] = unpack(source);
    let rgb = [
        lookup(pipeline.decode, r),
        lookup(pipeline.decode, g),
        lookup(pipeline.decode, b),
    ];
    let rgb = pipeline.matrix.map(|row| dot(row, rgb));
    let zero = _mm256_setzero_ps();
    let one = _mm256_set1_ps(1.);
    let y = _mm256_max_ps(zero, dot(pipeline.target_luma, rgb));
    let threshold = _mm256_set1_ps(101.5);
    let safe_y = _mm256_max_ps(y, threshold);
    let shoulder = _mm256_div_ps(
        _mm256_sub_ps(one, _mm256_div_ps(_mm256_set1_ps(50.75), safe_y)),
        safe_y,
    );
    let scale = _mm256_blendv_ps(
        shoulder,
        _mm256_set1_ps(1. / 203.),
        _mm256_cmp_ps::<_CMP_LE_OQ>(y, threshold),
    );
    let [r, g, b] = rgb.map(|v| _mm256_mul_ps(v, scale));
    let low = _mm256_min_ps(_mm256_min_ps(r, g), b);
    let high = _mm256_max_ps(_mm256_max_ps(r, g), b);
    let below = _mm256_cmp_ps::<_CMP_LT_OQ>(low, zero);
    let above = _mm256_cmp_ps::<_CMP_GT_OQ>(high, one);
    let out = _mm256_or_ps(below, above);
    let rgb = if _mm256_movemask_ps(out) == 0 {
        [r, g, b]
    } else {
        let y = _mm256_min_ps(
            one,
            _mm256_max_ps(zero, dot(pipeline.target_luma, [r, g, b])),
        );
        // Mask denominators before dividing: only the offending extremes
        // constrain the neutral-axis compression for each lane.
        let lower = _mm256_div_ps(
            _mm256_sub_ps(zero, y),
            _mm256_blendv_ps(one, _mm256_sub_ps(low, y), below),
        );
        let upper = _mm256_div_ps(
            _mm256_sub_ps(one, y),
            _mm256_blendv_ps(one, _mm256_sub_ps(high, y), above),
        );
        let scale = _mm256_min_ps(
            _mm256_blendv_ps(one, lower, below),
            _mm256_blendv_ps(one, upper, above),
        );
        [r, g, b].map(|v| {
            _mm256_blendv_ps(
                v,
                _mm256_add_ps(y, _mm256_mul_ps(scale, _mm256_sub_ps(v, y))),
                out,
            )
        })
    };
    let [r, g, b] = rgb.map(|v| {
        let code = _mm256_add_ps(
            _mm256_mul_ps(lookup(pipeline.encode, v), _mm256_set1_ps(255.)),
            noise,
        );
        // The dither is strictly within ±0.5, so after bias the truncated
        // code fits in a byte (including black and white endpoints).
        _mm256_cvttps_epi32(_mm256_add_ps(code, _mm256_set1_ps(0.5)))
    });
    let rgba = _mm256_or_si256(
        _mm256_or_si256(r, _mm256_slli_epi32::<8>(g)),
        _mm256_or_si256(
            _mm256_slli_epi32::<16>(b),
            _mm256_set1_epi32(0xff000000_u32 as i32),
        ),
    );
    // SAFETY: the unaligned store covers exactly 32 writable bytes.
    unsafe { _mm256_storeu_si256(dest.as_mut_ptr().cast(), rgba) };
}
