//! Four-pixel ARM64 presentation kernel. No source buffer is modified.
use super::*;
use std::arch::aarch64::*;

#[inline]
unsafe fn lookup(curve: &Curve, value: float32x4_t) -> float32x4_t {
    // SAFETY: all temporaries contain four lanes; table indices are clamped to
    // STEPS-1, including value=1, so both adjacent samples exist.
    unsafe {
        let zero = vdupq_n_f32(0.);
        let position = vmulq_n_f32(
            vminq_f32(vmaxq_f32(value, zero), vdupq_n_f32(1.)),
            STEPS as f32,
        );
        let mut indices = [0u32; 4];
        vst1q_u32(indices.as_mut_ptr(), vcvtq_u32_f32(position));
        let indices = indices.map(|i| (i as usize).min(STEPS - 1));
        let lo = indices.map(|i| curve.values[i]);
        let hi = indices.map(|i| curve.values[i + 1]);
        let base = indices.map(|i| i as f32);
        let lo = vld1q_f32(lo.as_ptr());
        vaddq_f32(
            lo,
            vmulq_f32(
                vsubq_f32(vld1q_f32(hi.as_ptr()), lo),
                vsubq_f32(position, vld1q_f32(base.as_ptr())),
            ),
        )
    }
}
#[inline]
unsafe fn dot(row: [f32; 3], rgb: [float32x4_t; 3]) -> float32x4_t {
    unsafe {
        vaddq_f32(
            vaddq_f32(vmulq_n_f32(rgb[0], row[0]), vmulq_n_f32(rgb[1], row[1])),
            vmulq_n_f32(rgb[2], row[2]),
        )
    }
}

pub(super) fn draw(rows: Rows<'_>, width: usize, pipeline: &Pipeline<'_>) {
    let first_row = rows.start / width;
    for (y, (source, output)) in rows
        .source
        .chunks_exact(width)
        .zip(rows.output.chunks_exact_mut(width * 4))
        .enumerate()
    {
        let noise = BAYER[(first_row + y) & 7].map(|v| (f32::from(v) + 0.5) / 64. - 0.5);
        let (groups, tail) = source.as_chunks::<4>();
        let (dest, tail_dest) = output.as_chunks_mut::<16>();
        for (i, (source, dest)) in groups.iter().zip(dest).enumerate() {
            // SAFETY: AArch64 has baseline NEON. Each source group is exactly
            // four contiguous RGB triplets (12 f32); destination is 16 bytes.
            // Dither offset is 0 or 4 within an eight-element array. No load
            // or store crosses a slice boundary, including odd-width rows.
            unsafe {
                draw_four(source, dest, &noise, (i * 4) & 7, pipeline);
            }
        }
        draw_scalar_row(tail, tail_dest, &noise, groups.len() * 4, pipeline);
    }
}
unsafe fn draw_four(
    source: &[[f32; 3]; 4],
    dest: &mut [u8; 16],
    noise: &[f32; 8],
    offset: usize,
    pipeline: &Pipeline<'_>,
) {
    unsafe {
        let float32x4x3_t(r, g, b) = vld3q_f32(source.as_ptr().cast());
        let mut rgb = [r, g, b];
        if !pipeline.hdr
            && vmaxvq_f32(vmaxq_f32(
                vmaxq_f32(vabsq_f32(r), vabsq_f32(g)),
                vabsq_f32(b),
            )) > 1.
        {
            draw_scalar_row(source, dest, noise, offset, pipeline);
            return;
        }
        let zero = vdupq_n_f32(0.);
        let one = vdupq_n_f32(1.);
        rgb = rgb.map(|v| {
            if pipeline.hdr {
                lookup(pipeline.decode, vmaxq_f32(v, zero))
            } else {
                let decoded = lookup(pipeline.decode, vabsq_f32(v));
                vreinterpretq_f32_u32(veorq_u32(
                    vreinterpretq_u32_f32(decoded),
                    vandq_u32(vreinterpretq_u32_f32(v), vdupq_n_u32(0x80000000)),
                ))
            }
        });
        if let Some(gain) = pipeline.hlg_gain {
            let gain = lookup(gain, vsqrtq_f32(vmaxq_f32(dot(pipeline.luma, rgb), zero)));
            rgb = rgb.map(|v| vmulq_f32(v, gain));
        }
        rgb = pipeline.matrix.map(|row| dot(row, rgb));
        let luma = pipeline.target_luma;
        if pipeline.hdr {
            let y = vmaxq_f32(dot(luma, rgb), zero);
            let safe_y = vmaxq_f32(y, vdupq_n_f32(1e-20));
            let shoulder = vdivq_f32(
                vsubq_f32(one, vdivq_f32(vdupq_n_f32(50.75), safe_y)),
                safe_y,
            );
            let scale = vbslq_f32(
                vcleq_f32(y, vdupq_n_f32(101.5)),
                vdupq_n_f32(1. / 203.),
                shoulder,
            );
            rgb = rgb.map(|v| vmulq_f32(v, scale));
        }
        let y = vminq_f32(vmaxq_f32(dot(luma, rgb), zero), one);
        let mut scale = one;
        for channel in rgb {
            let delta = vsubq_f32(channel, y);
            let room = vbslq_f32(vcltq_f32(delta, zero), y, vsubq_f32(one, y));
            // delta=0 contributes +inf or NaN; numeric min leaves scale alone,
            // matching the reference's explicit skip for a neutral channel.
            scale = vminnmq_f32(scale, vdivq_f32(room, vabsq_f32(delta)));
        }
        rgb = rgb.map(|v| {
            lookup(
                pipeline.encode,
                vaddq_f32(y, vmulq_f32(scale, vsubq_f32(v, y))),
            )
        });
        let noise = vld1q_f32(noise.as_ptr().add(offset));
        let [r, g, b] = rgb.map(|v| vcvtaq_u32_f32(vaddq_f32(vmulq_n_f32(v, 255.), noise)));
        let rgba = vorrq_u32(
            vorrq_u32(r, vshlq_n_u32::<8>(g)),
            vorrq_u32(vshlq_n_u32::<16>(b), vdupq_n_u32(0xff000000)),
        );
        vst1q_u8(dest.as_mut_ptr(), vreinterpretq_u8_u32(rgba));
    }
}
