//! Same results as the analytic f64 pixel math, disjoint rows, shared CPU
//! worker budget.
use super::*;
use crate::video::workers::budget;
use std::{collections::VecDeque, sync::Mutex};
mod pq_table;
use pq_table::PqTable;
// Small worker-local cache of exact analytic results, keyed by all f64 bits.
// Collisions only cause recomputation; nothing persists across frames.
struct PqCache {
    table: &'static PqTable,
    exact: [(u64, f64); 256],
}
impl PqCache {
    fn new() -> Self {
        Self {
            table: PqTable::shared(),
            exact: [(u64::MAX, 0.); 256],
        }
    }

    #[inline]
    fn value(&mut self, code: f64) -> f64 {
        // ST 2084 clamps excursions before evaluation. Exact endpoint
        // results need neither a cache slot nor a power evaluation.
        if code <= 0. {
            return 0.;
        }
        if code >= 1. {
            return 10_000.;
        }
        if code.is_nan() {
            return crate::video::display::pq_eotf(code);
        }
        let key = code.to_bits();
        let mixed = key ^ (key >> 32);
        let index = (mixed.wrapping_mul(0x9e3779b97f4a7c15) >> 56) as usize;
        let entry = &mut self.exact[index];
        if entry.0 != key {
            *entry = (key, crate::video::display::pq_eotf(code));
        }
        entry.1
    }
}

/// Table-based result, only when every channel rounds to the same f32 anywhere
/// within the error bound. Otherwise the caller runs the analytic path.
#[inline]
fn estimate(transform: &Transform, signal: [f64; 3], table: &PqTable) -> Option<[f32; 3]> {
    let code = apply(
        transform.nonlinear,
        std::array::from_fn(|c| signal[c] - transform.offset[c]),
    );
    let light = [
        table.estimate(code[0])?,
        table.estimate(code[1])?,
        table.estimate(code[2])?,
    ];
    let rgb = apply(transform.linear, light);
    let mut output = [0.; 3];
    for c in 0..3 {
        let error = pq_table::RELATIVE_ERROR
            * (0..3)
                .map(|k| transform.linear[c][k].abs() * light[k])
                .sum::<f64>();
        // f32 rounding is monotonic, so equal ends fix everything between.
        // Non-finite and out-of-range values go to the analytic path's check.
        let low = (rgb[c] - error) as f32;
        if low != (rgb[c] + error) as f32 || !low.is_finite() {
            return None;
        }
        output[c] = rgb[c] as f32;
    }
    Some(output)
}

fn pixel(
    row: &SignalRow<'_>,
    core: &Core<'_>,
    x: usize,
    composed: bool,
    pq: &mut PqCache,
) -> Result<[f32; 3]> {
    let raw = row.sample(x);
    let signal = if composed {
        raw.map(|v| v / 4096.)
    } else if let Some(reshaper) = &core.reshaper {
        reshaper.value(raw)
    } else {
        reshape(core.mapping, raw.map(|v| v / 1024.))
    };
    let transform = core.transform;
    if let Some(rgb) = estimate(transform, signal, pq.table) {
        return Ok(rgb);
    }
    let rgb = transform.pixel_with_pq(signal, |code| pq.value(code));
    ensure!(
        rgb.iter()
            .all(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX)),
        "Non-finite DV reconstruction"
    );
    Ok(rgb.map(|v| v as f32))
}
/// `reshape` prepared once per frame, with bit-identical results. Every sum and
/// product keeps the order used there.
struct Reshaper {
    bounds: [(f64, f64); 3],
    channels: [Channel; 3],
    /// Reciprocal of a power of two, so multiplying equals dividing exactly.
    scale: f64,
    /// Highest MMR order used by any channel.
    order: usize,
}
enum Channel {
    /// Polynomial output depends only on the channel's own input code.
    Table(Box<[f64]>),
    Pieces {
        pivots: Vec<f64>,
        pieces: Vec<PreparedPiece>,
    },
}
enum PreparedPiece {
    Polynomial([f64; 3]),
    Mmr { constant: f64, rows: Vec<[f64; 7]> },
}
impl Reshaper {
    /// Interpolated 10-bit chroma is always an exact multiple of 1/16 code.
    const CHROMA_STEPS: usize = 16;

    fn new(mapping: &Mapping) -> Self {
        let mut order = 0;
        let channels = std::array::from_fn(|c| {
            let curve = &mapping.curves[c];
            if curve
                .pieces
                .iter()
                .all(|piece| matches!(piece, Piece::Polynomial(_)))
            {
                return Channel::Table(Self::table(mapping, c));
            }
            Channel::Pieces {
                pivots: curve.pivots[1..curve.pivots.len() - 1]
                    .iter()
                    .map(|p| f64::from(*p) / 1024.)
                    .collect(),
                pieces: curve
                    .pieces
                    .iter()
                    .map(|piece| match piece {
                        Piece::Polynomial(k) => PreparedPiece::Polynomial(k.map(|k| k as f64)),
                        Piece::Mmr {
                            constant,
                            coefficients,
                        } => {
                            order = order.max(coefficients.len());
                            PreparedPiece::Mmr {
                                constant: *constant as f64,
                                rows: coefficients
                                    .iter()
                                    .map(|row| row.map(|k| k as f64))
                                    .collect(),
                            }
                        }
                    })
                    .collect(),
            }
        });
        Self {
            bounds: mapping.curves.each_ref().map(|curve| {
                (
                    f64::from(curve.pivots[0]) / 1024.,
                    f64::from(*curve.pivots.last().unwrap()) / 1024.,
                )
            }),
            channels,
            scale: 1. / (1u64 << mapping.denominator) as f64,
            order,
        }
    }

    fn table(mapping: &Mapping, channel: usize) -> Box<[f64]> {
        // Other channels do not affect a polynomial one; their value is unused.
        let steps = Self::steps(channel);
        (0..=1023 * steps)
            .map(|i| reshape(mapping, [i as f64 / steps as f64 / 1024.; 3])[channel])
            .collect()
    }

    fn steps(channel: usize) -> usize {
        if channel == 0 { 1 } else { Self::CHROMA_STEPS }
    }

    /// `raw` holds 10-bit codes as produced by `SignalRow::sample`.
    #[inline]
    fn value(&self, raw: [f64; 3]) -> [f64; 3] {
        let mut signal = [0.; 3];
        // All channels share the powers of the seven MMR terms.
        let mut powers = [[0.; 7]; 3];
        if self.order > 0 {
            signal =
                std::array::from_fn(|c| (raw[c] / 1024.).clamp(self.bounds[c].0, self.bounds[c].1));
            let [x, y, z] = signal;
            powers[0] = [x, y, z, x * y, x * z, y * z, x * y * z];
            for n in 1..self.order {
                powers[n] = std::array::from_fn(|i| powers[n - 1][i] * powers[0][i]);
            }
        }
        std::array::from_fn(|c| match &self.channels[c] {
            Channel::Table(table) => table[(raw[c] * Self::steps(c) as f64) as usize],
            Channel::Pieces { pivots, pieces } => {
                let v = signal[c];
                let value = match &pieces[pivots.partition_point(|p| v >= *p)] {
                    PreparedPiece::Polynomial(k) => (k[2] * v + k[1]) * v + k[0],
                    PreparedPiece::Mmr { constant, rows } => {
                        rows.iter().zip(&powers).fold(*constant, |total, (k, s)| {
                            total
                                + (k[0] * s[0]
                                    + k[1] * s[1]
                                    + k[2] * s[2]
                                    + k[3] * s[3]
                                    + k[4] * s[4]
                                    + k[5] * s[5]
                                    + k[6] * s[6])
                        })
                    }
                };
                (value * self.scale).clamp(0., 1.)
            }
        })
    }
}
/// Per-frame inputs shared by every worker.
pub(super) struct Core<'a> {
    mapping: &'a Mapping,
    transform: &'a Transform,
    reshaper: Option<Reshaper>,
}
impl<'a> Core<'a> {
    #[cfg(test)]
    pub(super) fn analytic(mapping: &'a Mapping, transform: &'a Transform) -> Self {
        Self {
            mapping,
            transform,
            reshaper: None,
        }
    }
}
struct Rows<'a> {
    first: usize,
    output: &'a mut [[f32; 3]],
}
fn work(
    queue: &Mutex<VecDeque<Rows<'_>>>,
    original: &OriginalCodes,
    core: &Core<'_>,
    composed: Option<&[Box<[u16]>; 3]>,
) -> Result<()> {
    let mut pq = PqCache::new();
    loop {
        let job = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        let Some(job) = job else {
            break;
        };
        for (row, output) in job
            .output
            .chunks_exact_mut(original.width as usize)
            .enumerate()
        {
            let row = original.signal_row(composed.unwrap_or(&original.planes), job.first + row);
            for (x, target) in output.iter_mut().enumerate() {
                *target = pixel(&row, core, x, composed.is_some(), &mut pq)?;
            }
        }
    }
    Ok(())
}
pub(super) fn parallel(
    original: &OriginalCodes,
    core: &Core<'_>,
    output: &mut [[f32; 3]],
    workers: usize,
    composed: Option<&[Box<[u16]>; 3]>,
) -> Result<()> {
    let width = original.width as usize;
    let height = original.height as usize;
    // Small tiles keep workers evenly loaded at any count; at extreme aspect
    // ratios cap the queue at 256 jobs.
    let rows_per_job = height.div_ceil(256).max(16).min(height);
    let queue = Mutex::new(
        output
            .chunks_mut(width * rows_per_job)
            .enumerate()
            .map(|(i, output)| Rows {
                first: i * rows_per_job,
                output,
            })
            .collect(),
    );
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..workers {
            // Resource pressure is not a process abort: caller drains jobs even
            // if the OS refuses some/all helpers.
            if let Ok(handle) = std::thread::Builder::new()
                .name("vside-dv".into())
                .spawn_scoped(scope, || work(&queue, original, core, composed))
            {
                handles.push(handle);
            }
        }
        let mut failure = work(&queue, original, core, composed).err();
        // Always join every helper before returning an error or releasing the
        // CPU permit/output borrows. No orphaned work or partial frame adoption.
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
                Err(_) => {
                    if failure.is_none() {
                        failure = Some(anyhow::anyhow!("DV reconstruction worker failed"));
                    }
                }
            }
        }
        if let Some(error) = failure {
            Err(error)
        } else {
            Ok(())
        }
    })
}
pub(super) fn render(
    original: &OriginalCodes,
    mapping: &Mapping,
    transform: &Transform,
    count: usize,
) -> Result<Vec<[f32; 3]>> {
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(count)
        .context("Allocating DV reconstruction")?;
    let budget = budget();
    let permit = budget.acquire(if count >= 256 * 1024 {
        budget.capacity
    } else {
        1
    });
    // Explicit pairing selects native prediction even for canonical zero
    // MEL. NLQ changes must not switch MMR sampling/rounding domains.
    let composed = if mapping.nlq.is_some() && original.enhancement.is_some() {
        Some(composition::planes_with_workers(
            original,
            mapping,
            permit.count,
        )?)
    } else {
        None
    };
    let composed = composed.as_ref();
    // Preparing costs up to 34k curve evaluations; small frames would not
    // recoup it.
    let core = Core {
        mapping,
        transform,
        reshaper: (composed.is_none() && count >= 256 * 1024).then(|| Reshaper::new(mapping)),
    };
    if permit.count == 1 {
        let mut pq = PqCache::new();
        for y in 0..original.height as usize {
            let row = original.signal_row(composed.unwrap_or(&original.planes), y);
            for x in 0..original.width as usize {
                pixels.push(pixel(&row, &core, x, composed.is_some(), &mut pq)?);
            }
        }
    } else {
        pixels.resize(count, [0.; 3]);
        parallel(original, &core, &mut pixels, permit.count, composed)?;
    }
    // Permit is released on return, before downstream frame/presentation work.
    Ok(pixels)
}
#[cfg(test)]
mod tests;
