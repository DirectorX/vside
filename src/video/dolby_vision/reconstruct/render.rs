//! Same analytic f64 pixel math, disjoint rows, shared CPU worker budget.
use super::*;
use crate::video::workers::budget;
use std::{collections::VecDeque, sync::Mutex};
// Small worker-local cache of exact analytic results, keyed by all f64 bits.
// Collisions only cause recomputation; nothing persists across frames.
struct PqCache([(u64, f64); 256]);
impl PqCache {
    fn new() -> Self {
        Self([(u64::MAX, 0.); 256])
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
        let entry = &mut self.0[index];
        if entry.0 != key {
            *entry = (key, crate::video::display::pq_eotf(code));
        }
        entry.1
    }
}

fn pixel(
    row: &SignalRow<'_>,
    mapping: &Mapping,
    transform: &Transform,
    x: usize,
    composed: bool,
    pq: &mut PqCache,
) -> Result<[f32; 3]> {
    let raw = row.sample(x);
    let signal = if composed {
        raw.map(|v| v / 4096.)
    } else {
        reshape(mapping, raw.map(|v| v / 1024.))
    };
    let rgb = transform.pixel_with_pq(signal, |code| pq.value(code));
    ensure!(
        rgb.iter()
            .all(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX)),
        "Non-finite DV reconstruction"
    );
    Ok(rgb.map(|v| v as f32))
}
struct Rows<'a> {
    first: usize,
    output: &'a mut [[f32; 3]],
}
fn work(
    queue: &Mutex<VecDeque<Rows<'_>>>,
    original: &OriginalCodes,
    mapping: &Mapping,
    transform: &Transform,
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
                *target = pixel(&row, mapping, transform, x, composed.is_some(), &mut pq)?;
            }
        }
    }
    Ok(())
}
pub(super) fn parallel(
    original: &OriginalCodes,
    mapping: &Mapping,
    transform: &Transform,
    output: &mut [[f32; 3]],
    workers: usize,
    composed: Option<&[Box<[u16]>; 3]>,
) -> Result<()> {
    let width = original.width as usize;
    let height = original.height as usize;
    // Usually 64-row tiles; at extreme aspect ratios cap queue at 64 jobs.
    let rows_per_job = height.div_ceil(64).max(64).min(height);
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
                .spawn_scoped(scope, || {
                    work(&queue, original, mapping, transform, composed)
                })
            {
                handles.push(handle);
            }
        }
        let mut failure = work(&queue, original, mapping, transform, composed).err();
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
    if permit.count == 1 {
        let mut pq = PqCache::new();
        for y in 0..original.height as usize {
            let row = original.signal_row(composed.unwrap_or(&original.planes), y);
            for x in 0..original.width as usize {
                pixels.push(pixel(
                    &row,
                    mapping,
                    transform,
                    x,
                    composed.is_some(),
                    &mut pq,
                )?);
            }
        }
    } else {
        pixels.resize(count, [0.; 3]);
        parallel(
            original,
            mapping,
            transform,
            &mut pixels,
            permit.count,
            composed,
        )?;
    }
    // Permit is released on return, before downstream frame/presentation work.
    Ok(pixels)
}
#[cfg(test)]
mod tests;
