//! Bounded CPU acceleration. Exact f64 transfer functions remain the reference.
//! Lookup/intermediate f32 values are disposable presentation data only.
use super::*;
use crate::video::workers::budget;
use anyhow::Context as _;
use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod avx2;
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod neon;

const STEPS: usize = 16384;
struct Curve {
    values: Box<[f32; STEPS + 1]>,
}
impl Curve {
    fn new(exact: fn(f64) -> f64) -> Result<Self> {
        let mut values = Vec::new();
        values
            .try_reserve_exact(STEPS + 1)
            .context("Allocating transfer lookup table")?;
        values.extend((0..=STEPS).map(|i| exact(i as f64 / STEPS as f64) as f32));
        Ok(Self {
            values: values
                .into_boxed_slice()
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid transfer table length"))?,
        })
    }
    #[inline]
    fn value(&self, v: f32) -> f32 {
        if v >= 1. {
            return self.values[STEPS];
        }
        if v <= 0. {
            return self.values[0];
        }
        let position = v * STEPS as f32;
        let i = position as usize;
        self.values[i] + (self.values[i + 1] - self.values[i]) * (position - i as f32)
    }
}
fn cached(index: usize, exact: fn(f64) -> f64) -> Result<&'static Curve> {
    static TABLES: [OnceLock<Curve>; 8] = [const { OnceLock::new() }; 8];
    let cell = &TABLES[index];
    if let Some(curve) = cell.get() {
        return Ok(curve);
    }
    let _ = cell.set(Curve::new(exact)?);
    cell.get().context("Transfer table initialization failed")
}

pub(super) struct Pipeline<'a> {
    reference: &'a Transform,
    matrix: [[f32; 3]; 3],
    luma: [f32; 3],
    target_luma: [f32; 3],
    decode: &'static Curve,
    encode: &'static Curve,
    hlg_gain: Option<&'static Curve>,
    hdr: bool,
}
#[inline]
fn dot32(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
impl<'a> Pipeline<'a> {
    pub(super) fn new(reference: &'a Transform) -> Result<Self> {
        let decode = match reference.transfer {
            16 => cached(0, pq_eotf),
            18 => cached(1, hlg_scene),
            13 => cached(2, srgb_decode),
            4 => cached(3, |v| v.powf(2.2)),
            5 => cached(4, |v| v.powf(2.8)),
            _ => cached(5, |v| v.powf(2.4)),
        }?;
        Ok(Self {
            reference,
            matrix: reference.matrix.map(|row| row.map(|v| v as f32)),
            luma: reference.luma.map(|v| v as f32),
            target_luma: reference.presentation.target.luma().map(|v| v as f32),
            decode,
            encode: cached(6, srgb_encode)?,
            // sqrt-luminance domain resolves near-black OOTF behavior without
            // a singular uniform-luminance interpolation or per-pixel powf.
            hlg_gain: if reference.transfer == 18 {
                Some(cached(7, |root| 1000. * root.powf(0.4))?)
            } else {
                None
            },
            hdr: matches!(
                reference.presentation.encoding,
                Encoding::Pq | Encoding::Hlg | Encoding::DoviCore(_)
            ),
        })
    }
    #[inline]
    pub(super) fn pixel(&self, source: [f32; 3]) -> [f32; 3] {
        if self.reference.transfer == 8 {
            // Typed absolute-linear nits: keep matrix/shoulder/gamut in the
            // exact f64 domain. Only disposable SDR output encoding uses the
            // existing sRGB table; never PQ-decode or clamp input codes.
            return self
                .reference
                .finish(source.map(f64::from), |v| {
                    f64::from(self.encode.value(v as f32))
                })
                .map(|v| v as f32);
        }
        if !self.hdr && source.iter().any(|v| v.abs() > 1.) {
            // Preserve extended SDR signals and avoid f32 gamma overflow.
            return self.reference.pixel(source).map(|v| v as f32);
        }
        let mut rgb = source.map(|v| {
            if self.hdr {
                self.decode.value(v.clamp(0., 1.))
            } else {
                v.signum() * self.decode.value(v.abs())
            }
        });
        if let Some(gain) = self.hlg_gain {
            let gain = gain.value(dot32(self.luma, rgb).max(0.).sqrt());
            rgb = rgb.map(|v| v * gain);
        }
        rgb = self.matrix.map(|row| dot32(row, rgb));
        let luma = self.target_luma;
        if self.hdr {
            let y = dot32(luma, rgb).max(0.);
            let scale = if y <= 101.5 {
                1. / 203.
            } else {
                (1. - 50.75 / y) / y
            };
            rgb = rgb.map(|v| v * scale);
        }
        if self.reference.transfer == 16 {
            return self.encode_pq_sdr(rgb, luma);
        }
        let y = dot32(luma, rgb).clamp(0., 1.);
        let mut scale: f32 = 1.;
        for channel in rgb {
            let delta = channel - y;
            if delta > 0. {
                scale = scale.min((1. - y) / delta);
            } else if delta < 0. {
                scale = scale.min(-y / delta);
            }
        }
        rgb.map(|channel| self.encode.value((y + scale * (channel - y)).clamp(0., 1.)))
    }

    #[inline]
    fn encode_pq_sdr(&self, rgb: [f32; 3], luma: [f32; 3]) -> [f32; 3] {
        let low = rgb[0].min(rgb[1]).min(rgb[2]);
        let high = rgb[0].max(rgb[1]).max(rgb[2]);
        if low >= 0. && high <= 1. {
            return rgb.map(|channel| self.encode.value(channel));
        }
        // Compress along the same neutral axis as the reference. Only the
        // extreme channels can hit a boundary first; in-range channels cannot.
        let y = dot32(luma, rgb).clamp(0., 1.);
        let mut scale: f32 = 1.;
        if low < 0. {
            scale = scale.min(-y / (low - y));
        }
        if high > 1. {
            scale = scale.min((1. - y) / (high - y));
        }
        rgb.map(|channel| self.encode.value((y + scale * (channel - y)).clamp(0., 1.)))
    }
}

struct Rows<'a> {
    start: usize,
    source: &'a [[f32; 3]],
    output: &'a mut [u8],
}
fn quantized(encoded: [f32; 3], noise: f32) -> [u8; 4] {
    [
        (encoded[0] * 255. + noise).round() as u8,
        (encoded[1] * 255. + noise).round() as u8,
        (encoded[2] * 255. + noise).round() as u8,
        255,
    ]
}

fn draw_scalar_row(
    source: &[[f32; 3]],
    output: &mut [u8],
    noise: &[f32; 8],
    offset: usize,
    pipeline: &Pipeline<'_>,
) {
    for (x, (&source, pixel)) in source.iter().zip(output.as_chunks_mut::<4>().0).enumerate() {
        *pixel = quantized(pipeline.pixel(source), noise[(offset + x) & 7]);
    }
}

fn draw(rows: Rows<'_>, width: usize, pipeline: &Pipeline<'_>) {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if pipeline.reference.transfer == 16 && std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 was detected and the presentation plan rejects non-finite PQ.
        unsafe { avx2::draw(rows, width, pipeline) };
        return;
    }
    if pipeline.reference.transfer == 8 {
        draw_scalar_rows(rows, width, pipeline);
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    {
        neon::draw(rows, width, pipeline);
    }
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    {
        draw_scalar_rows(rows, width, pipeline);
    }
}

fn draw_scalar_rows(rows: Rows<'_>, width: usize, pipeline: &Pipeline<'_>) {
    let first_row = rows.start / width;
    for (y, (source_row, output_row)) in rows
        .source
        .chunks_exact(width)
        .zip(rows.output.chunks_exact_mut(width * 4))
        .enumerate()
    {
        let noise = BAYER[(first_row + y) & 7].map(|v| (f32::from(v) + 0.5) / 64. - 0.5);
        draw_scalar_row(source_row, output_row, &noise, 0, pipeline);
    }
}
fn work(queue: &Mutex<VecDeque<Rows<'_>>>, width: usize, pipeline: &Pipeline<'_>) {
    loop {
        let job = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        let Some(job) = job else {
            return;
        };
        draw(job, width, pipeline);
    }
}

pub(super) fn render(frame: &VideoFrame, transform: &Transform) -> Result<Vec<u8>> {
    let pipeline = Pipeline::new(transform)?;
    let width = frame.dimensions().0 as usize;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(frame.rgb().len() * 4)
        .context("Allocating SDR presentation")?;
    rgba.resize(frame.rgb().len() * 4, 0);
    let budget = budget();
    let permit = budget.acquire(if frame.rgb().len() >= 256 * 1024 {
        budget.capacity
    } else {
        1
    });
    if permit.count == 1 {
        draw(
            Rows {
                start: 0,
                source: frame.rgb(),
                output: &mut rgba,
            },
            width,
            &pipeline,
        );
        return Ok(rgba);
    }
    // Small tiles keep workers evenly loaded at any count.
    let pixels_per_job = width * 16;
    let jobs = rgba
        .chunks_mut(pixels_per_job * 4)
        .enumerate()
        .map(|(i, output)| {
            let start = i * pixels_per_job;
            Rows {
                start,
                source: &frame.rgb()[start..start + output.len() / 4],
                output,
            }
        })
        .collect();
    let queue = Mutex::new(jobs);
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::new();
        for _ in 1..permit.count {
            // If the OS refuses a helper thread, the caller still drains every
            // row. Do not turn resource pressure into a process abort.
            if let Ok(handle) = std::thread::Builder::new()
                .name("vside-color".into())
                .spawn_scoped(scope, || work(&queue, width, &pipeline))
            {
                handles.push(handle);
            }
        }
        work(&queue, width, &pipeline);
        let mut failed = false;
        for handle in handles {
            if handle.join().is_err() {
                failed = true;
            }
        }
        anyhow::ensure!(!failed, "Color worker failed");
        Ok(())
    })?;
    drop(queue);
    Ok(rgba)
}
