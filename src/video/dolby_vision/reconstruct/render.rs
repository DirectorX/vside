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
    } else if let Some(tables) = &core.tables {
        tables.value(raw)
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
/// Exact `reshape` results for polynomial-only mappings, where each output
/// depends on its own input code. MMR mixes components and is not tabulated.
struct ReshapeTables([Box<[f64]>; 3]);
impl ReshapeTables {
    /// Interpolated 10-bit chroma is always an exact multiple of 1/16 code.
    const CHROMA_STEPS: usize = 16;

    fn new(mapping: &Mapping) -> Option<Self> {
        if mapping
            .curves
            .iter()
            .flat_map(|curve| &curve.pieces)
            .any(|piece| matches!(piece, Piece::Mmr { .. }))
        {
            return None;
        }
        Some(Self(std::array::from_fn(|c| {
            let steps = if c == 0 { 1 } else { Self::CHROMA_STEPS };
            (0..=1023 * steps)
                .map(|i| reshape(mapping, [i as f64 / steps as f64 / 1024.; 3])[c])
                .collect()
        })))
    }

    #[inline]
    fn value(&self, raw: [f64; 3]) -> [f64; 3] {
        let steps = Self::CHROMA_STEPS as f64;
        [
            self.0[0][raw[0] as usize],
            self.0[1][(raw[1] * steps) as usize],
            self.0[2][(raw[2] * steps) as usize],
        ]
    }
}
/// Per-frame inputs shared by every worker.
pub(super) struct Core<'a> {
    mapping: &'a Mapping,
    transform: &'a Transform,
    tables: Option<ReshapeTables>,
}
impl<'a> Core<'a> {
    #[cfg(test)]
    pub(super) fn analytic(mapping: &'a Mapping, transform: &'a Transform) -> Self {
        Self {
            mapping,
            transform,
            tables: None,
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
    // Tables cost about 34k curve evaluations; small frames would not recoup it.
    let core = Core {
        mapping,
        transform,
        tables: (composed.is_none() && count >= 256 * 1024)
            .then(|| ReshapeTables::new(mapping))
            .flatten(),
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
