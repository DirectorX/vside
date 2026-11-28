//! Disposable source-diagnostic encoding. Preserve all retained float samples.

#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
pub(super) fn pack(source: &[[f32; 3]], output: &mut [u8]) {
    for (&[r, g, b], pixel) in source.iter().zip(output.as_chunks_mut::<4>().0) {
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        *pixel = [byte(r), byte(g), byte(b), 255];
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
pub(super) fn pack(source: &[[f32; 3]], output: &mut [u8]) {
    use std::arch::aarch64::*;
    let (groups, tail) = source.as_chunks::<4>();
    let (dest, tail_dest) = output.as_chunks_mut::<16>();
    for (source, dest) in groups.iter().zip(dest) {
        // SAFETY: baseline AArch64 NEON; read exactly 12 contiguous f32 from
        // four RGB triplets and write exactly 16 bytes. No tail overreads.
        // IEEE NaNs propagate through clamp then convert to integer zero;
        // infinities clamp, matching Rust's saturating float-to-u8 cast.
        unsafe {
            let float32x4x3_t(r, g, b) = vld3q_f32(source.as_ptr().cast());
            let [r, g, b] = [r, g, b].map(|v| {
                vcvtaq_u32_f32(vmulq_n_f32(
                    vminq_f32(vmaxq_f32(v, vdupq_n_f32(0.)), vdupq_n_f32(1.)),
                    255.,
                ))
            });
            let rgba = vorrq_u32(
                vorrq_u32(r, vshlq_n_u32::<8>(g)),
                vorrq_u32(vshlq_n_u32::<16>(b), vdupq_n_u32(0xff000000)),
            );
            vst1q_u8(dest.as_mut_ptr(), vreinterpretq_u8_u32(rgba));
        }
    }
    for (&[r, g, b], pixel) in tail.iter().zip(tail_dest.as_chunks_mut::<4>().0) {
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        *pixel = [byte(r), byte(g), byte(b), 255];
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn vector_groups_and_tails_match_scalar_saturation_and_rounding() {
        let values = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.,
            -1.,
            0.,
            0.5 / 255.,
            127.5 / 255.,
            0.5,
            1.,
            1.5,
            f32::MAX,
        ];
        for count in 1..40 {
            let source: Vec<_> = (0..count)
                .map(|i| {
                    [
                        values[i % values.len()],
                        values[(i + 3) % values.len()],
                        values[(i + 7) % values.len()],
                    ]
                })
                .collect();
            let mut actual = vec![0; count * 4];
            super::pack(&source, &mut actual);
            let expected: Vec<_> = source
                .iter()
                .flat_map(|pixel| {
                    let [r, g, b] = pixel.map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
                    [r, g, b, 255]
                })
                .collect();
            assert_eq!(actual, expected);
        }
    }
}
