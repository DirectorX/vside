//! Original Rust, prediction-domain composition from public ETSI GS CCM 001
//! V1.1.1 §§5.4.2.3.2/5.4.3.3 mathematical requirements; no pseudocode port.
//! Narrow progressive YUV420P10 contract: same-grid or explicit Annex B half-grid
//! enhancement, polynomial/chroma MMR prediction, bounded NLQ and 12-bit output.
use super::super::mapping::Curve;
use super::*;
use crate::video::MetadataValue;
mod mmr;
mod resample;

/// Left-center (0) and top-left (2). ETSI defines one MMR luma alignment and one
/// enhancement filter without chroma-location variants, so both share them; the
/// location still selects the later chroma upsampling to RGB.
fn supported_location(location: u8) -> bool {
    matches!(location, 0 | 2)
}

impl OriginalCodes {
    pub(crate) fn check_paired_size(width: u32, height: u32, source: &SourceFormat) -> Result<()> {
        Self::check_size(width, height, source)?;
        ensure!(
            source.subsampling == (1, 1) && width.is_multiple_of(2) && height.is_multiple_of(2),
            "Paired FEL requires even-sized YUV420P10"
        );
        // RGB+diagnostic+BL (19 bytes/pixel), EL (3), composed YUV12 (3).
        let bytes = VideoFrame::pixel_count(width, height)?
            .checked_mul(25)
            .context("Paired FEL dimensions overflow")?;
        ensure!(
            bytes <= 512 * 1024 * 1024,
            "Paired FEL exceeds combined 512 MiB frame limit"
        );
        Ok(())
    }

    pub(crate) fn check_enhancement_grid(
        base: (u32, u32),
        extra: (u32, u32),
        location: u8,
        half_grid: bool,
    ) -> Result<()> {
        if half_grid {
            ensure!(
                base.0.is_multiple_of(4)
                    && base.1.is_multiple_of(4)
                    && extra == (base.0 / 2, base.1 / 2),
                "Version-2 enhancement requires exactly half the base width and height"
            );
            ensure!(
                supported_location(location),
                "Version-2 enhancement requires chroma location 0 (left-center) or 2 (top-left)"
            );
        } else {
            ensure!(
                base == extra,
                "Version-1 enhancement must already match the base grid"
            );
        }
        Ok(())
    }

    pub(crate) fn with_enhancement(mut self, enhancement: Arc<Self>) -> Result<Self> {
        Self::check_paired_size(self.width, self.height, &self.source)?;
        ensure!(
            self.enhancement.is_none() && enhancement.enhancement.is_none(),
            "Nested or duplicate enhancement inputs are unsupported"
        );
        let base = (self.width, self.height);
        let extra = (enhancement.width, enhancement.height);
        Self::check_enhancement_grid(base, extra, self.chroma_location, base != extra)?;
        ensure!(
            self.source == enhancement.source
                && self.chroma_location == enhancement.chroma_location,
            "Enhancement format/chroma phase must match the base layer exactly"
        );
        ensure!(
            self.output == enhancement.output && self.number == enhancement.number,
            "Enhancement output/frame binding does not match the base layer"
        );
        let base = self
            .rpu_payload()
            .context("Base layer requires complete exact-frame RPU")?;
        let extra = enhancement
            .rpu_payload()
            .context("Enhancement requires matching complete RPU")?;
        ensure!(
            base == extra,
            "Enhancement RPU bytes do not match the base layer"
        );
        self.enhancement = Some(enhancement);
        Ok(self)
    }

    fn rpu_payload(&self) -> Option<&[u8]> {
        let Inspection::Header {
            property,
            body: Ok(_),
            ..
        } = self.color.dolby_vision_rpu()
        else {
            return None;
        };
        match self.color.ancillary.get(&property)? {
            MetadataValue::Data(bytes) => Some(bytes),
            _ => None,
        }
    }
}

pub(super) fn check_mapping(mapping: &Mapping) -> Result<()> {
    ensure!(
        (15..=23).contains(&mapping.denominator),
        "Unsupported FEL coefficient exponent"
    );
    let nlq = mapping.nlq.context("FEL NLQ metadata missing")?;
    ensure!(
        nlq.into_iter().all(|v| v.supports_composition()),
        "FEL maximum/exponent outside qualified signed-residual domain"
    );
    for (component, curve) in mapping.curves.iter().enumerate() {
        ensure!(
            (2..=9).contains(&curve.pivots.len())
                && curve.pieces.len() + 1 == curve.pivots.len()
                && curve.pivots.iter().all(|p| *p <= 1023)
                && curve.pivots.windows(2).all(|p| p[0] < p[1]),
            "Invalid FEL prediction pivots"
        );
        for piece in &curve.pieces {
            if let Piece::Mmr { coefficients, .. } = piece {
                ensure!(
                    component != 0 && (1..=3).contains(&coefficients.len()),
                    "Paired FEL requires polynomial luma and chroma MMR order 1–3"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn check_signal(original: &OriginalCodes, mapping: &Mapping) -> Result<()> {
    check_mapping(mapping)?;
    let has_mmr = mapping
        .curves
        .iter()
        .flat_map(|c| &c.pieces)
        .any(|piece| matches!(piece, Piece::Mmr { .. }));
    ensure!(
        !has_mmr || supported_location(original.chroma_location),
        "Paired FEL MMR requires chroma location 0 (left-center) or 2 (top-left)"
    );
    Ok(())
}

fn prediction_code(numerator: i128, denominator: u8) -> u16 {
    ((numerator.max(0) >> (u32::from(denominator) + 4)).min(65535)) as u16
}

fn prediction(curve: &Curve, denominator: u8, sample: u16) -> u16 {
    let sample = sample.clamp(curve.pivots[0], *curve.pivots.last().unwrap());
    let index = curve.pivots[1..curve.pivots.len() - 1].partition_point(|p| sample >= *p);
    let Piece::Polynomial(k) = curve.pieces[index] else {
        unreachable!("checked polynomial mapping")
    };
    let s = i128::from(sample);
    // Common-denominator integer polynomial; one final floor into prediction
    // codes. i128 safely contains even i64 coefficients times 10-bit squares.
    let numerator =
        i128::from(k[0]) * 1048576 + i128::from(k[1]) * s * 1024 + i128::from(k[2]) * s * s;
    prediction_code(numerator, denominator)
}

#[derive(Clone, Copy)]
enum Prediction {
    Polynomial(u16),
    Mmr(u8),
}

fn predictions(curve: &Curve, denominator: u8) -> [Prediction; 1024] {
    std::array::from_fn(|code| {
        let piece = curve.pivots[1..curve.pivots.len() - 1]
            .partition_point(|pivot| usize::from(*pivot) <= code);
        match &curve.pieces[piece] {
            Piece::Polynomial(_) => {
                Prediction::Polynomial(prediction(curve, denominator, code as u16))
            }
            Piece::Mmr { .. } => Prediction::Mmr(piece as u8),
        }
    })
}

fn check_residual(residual: i32) -> Result<i32> {
    ensure!(
        (-65536..=65535).contains(&residual),
        "FEL residual exceeds qualified signed 17-bit range"
    );
    Ok(residual)
}

fn combine(prediction: u16, residual: i32) -> u16 {
    // Caller qualified the residual range when building the table. Nearest
    // output code, ties toward positive infinity, then signal clipping.
    ((i32::from(prediction) + residual + 8) >> 4).clamp(0, 4095) as u16
}

#[cfg(test)]
fn planes(original: &OriginalCodes, mapping: &Mapping) -> Result<[Box<[u16]>; 3]> {
    planes_with_workers(original, mapping, 1)
}

// Caller already holds the shared CPU permit; helpers are joined per plane.
pub(super) fn planes_with_workers(
    original: &OriginalCodes,
    mapping: &Mapping,
    workers: usize,
) -> Result<[Box<[u16]>; 3]> {
    check_signal(original, mapping)?;
    OriginalCodes::check_paired_size(original.width, original.height, &original.source)?;
    let enhancement = original
        .enhancement
        .as_ref()
        .context("Matching enhancement planes missing")?;
    let nlq = mapping.nlq.context("FEL NLQ metadata missing")?;
    let half_grid = enhancement.width != original.width;
    let workers = workers.clamp(1, 4);
    let mut result = std::array::from_fn(|_| Vec::new());
    for (p, plane) in result.iter_mut().enumerate() {
        plane
            .try_reserve_exact(original.planes[p].len())
            .context("Allocating composed FEL codes")?;
        // A bounded per-plane cache: 1024 possible BL/EL codes, no reuse
        // across frames. MMR still evaluates the original aligned BL signal.
        let curve = &mapping.curves[p];
        let predicted = predictions(curve, mapping.denominator);
        let mmr: [Option<mmr::Predictor<'_>>; 8] =
            std::array::from_fn(|i| match curve.pieces.get(i) {
                Some(Piece::Mmr {
                    constant,
                    coefficients,
                }) => Some(mmr::Predictor::new(*constant, coefficients)),
                _ => None,
            });
        let bounds = mapping
            .curves
            .each_ref()
            .map(|c| (c.pivots[0], *c.pivots.last().unwrap()));
        let mut residuals = [0; 1024];
        for (code, residual) in residuals.iter_mut().enumerate() {
            *residual = check_residual(
                nlq[p]
                    .residual(code as u16)
                    .map_err(|error| anyhow::anyhow!("Invalid enhancement sample: {error:?}"))?,
            )?;
        }
        let width = original.width as usize >> usize::from(p != 0);
        let height = original.height as usize >> usize::from(p != 0);
        let run = |first: usize, output: &mut [u16]| -> Result<()> {
            // A half-grid EL saves 2.25 bytes per BL pixel. At most four
            // scratch rows of `width` bytes each fit even at BL height 4.
            let mut vertical = Vec::new();
            if half_grid {
                vertical
                    .try_reserve_exact(width / 2)
                    .context("Allocating enhancement resampling row")?;
            }
            for (offset, targets) in output.chunks_exact_mut(width).enumerate() {
                let y = first + offset;
                let row = &original.planes[p][y * width..(y + 1) * width];
                if half_grid {
                    resample::vertical_row(
                        &enhancement.planes[p],
                        width / 2,
                        height / 2,
                        y,
                        p == 0,
                        &mut vertical,
                    );
                }
                for (x, (&base, target)) in row.iter().zip(targets).enumerate() {
                    let index = y * width + x;
                    let extra = if half_grid {
                        resample::horizontal(&vertical, x)?
                    } else {
                        enhancement.planes[p][index]
                    };
                    let predicted = match predicted[usize::from(base)] {
                        Prediction::Polynomial(value) => value,
                        Prediction::Mmr(piece) => {
                            // Clamp original components after luma alignment, not before.
                            let signal = [
                                mmr::aligned_luma(original, x, y),
                                original.planes[1][index],
                                original.planes[2][index],
                            ];
                            let clamped =
                                std::array::from_fn(|i| signal[i].clamp(bounds[i].0, bounds[i].1));
                            mmr[usize::from(piece)]
                                .as_ref()
                                .expect("cached MMR piece")
                                .evaluate(mapping.denominator, clamped)
                        }
                    };
                    *target = combine(predicted, residuals[usize::from(extra)]);
                }
            }
            Ok(())
        };
        plane.resize(original.planes[p].len(), 0);
        run_rows(plane, width, workers, run)?;
    }
    Ok(result.map(Vec::into_boxed_slice))
}

fn run_rows(
    plane: &mut [u16],
    width: usize,
    workers: usize,
    run: impl Fn(usize, &mut [u16]) -> Result<()> + Sync,
) -> Result<()> {
    let height = plane.len() / width;
    let workers = workers.min(height);
    if workers == 1 {
        return run(0, plane);
    }
    let rows = height.div_ceil(workers);
    let jobs = std::sync::Mutex::new(plane.chunks_mut(rows * width).enumerate());
    let work = || -> Result<()> {
        loop {
            let job = jobs.lock().unwrap_or_else(|e| e.into_inner()).next();
            match job {
                Some((i, output)) => run(i * rows, output)?,
                None => return Ok(()),
            }
        }
    };
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..workers {
            if let Ok(handle) = std::thread::Builder::new()
                .name("vside-fel".into())
                .spawn_scoped(scope, work)
            {
                handles.push(handle);
            }
        }
        // Caller also drains work if thread creation failed. Join before any
        // error leaves this scope so no partial plane can reach RGB rendering.
        let mut result = work();
        for handle in handles {
            let joined = handle
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("FEL composition worker failed")));
            result = result.and(joined);
        }
        result
    })
}

#[cfg(test)]
mod tests;
