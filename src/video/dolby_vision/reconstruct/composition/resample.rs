//! Original implementation of the separable filter mathematics in ETSI GS CCM
//! 001 V1.1.1 Annex B.3. Runs on quantized EL codes, before nonlinear NLQ.
//!
//! Annex B.3 is informative but the only published filter, with no variant per
//! chroma location. On a real top-left P7 FEL sample the enhancement luma sits at
//! +0.25 vertically and about 0 horizontally (docs/dolby-vision-enhancement.md),
//! which matches these taps and not a horizontally centered filter. That sample
//! has too little chroma residual to measure the chroma phase the same way.
use anyhow::{Result, ensure};

fn rounded_code(sum: i32, shift: u32) -> u16 {
    ((sum + (1 << (shift - 1))) >> shift).clamp(0, i32::from(u16::MAX)) as u16
}

fn edge(center: usize, offset: isize, extent: usize) -> usize {
    center.saturating_add_signed(offset).min(extent - 1)
}

pub(super) fn vertical_row(
    input: &[u16],
    width: usize,
    height: usize,
    y: usize,
    luma: bool,
    row: &mut Vec<u16>,
) {
    // Phase and replicated row indices are constant across an entire row.
    let n = y / 2;
    let at = |delta| {
        let start = edge(n, delta, height) * width;
        &input[start..start + width]
    };
    row.clear();
    if luma {
        let (start, weights) = if y.is_multiple_of(2) {
            (-2, [-3, 29, 111, -9])
        } else {
            (-1, [-9, 111, 29, -3])
        };
        let [a, b, c, d] = weights;
        row.extend(
            at(start)
                .iter()
                .zip(at(start + 1))
                .zip(at(start + 2))
                .zip(at(start + 3))
                .map(|(((&w, &x), &y), &z)| {
                    rounded_code(
                        a * i32::from(w) + b * i32::from(x) + c * i32::from(y) + d * i32::from(z),
                        7,
                    )
                }),
        );
    } else {
        let other = at(if y.is_multiple_of(2) { -1 } else { 1 });
        row.extend(at(0).iter().zip(other).map(|(&center, &adjacent)| {
            rounded_code(3 * i32::from(center) + i32::from(adjacent), 2)
        }));
    }
}

fn half_pixel([a, b, c, d, e, f, g, h]: [u16; 8]) -> u16 {
    let sum = |x, y| i32::from(x) + i32::from(y);
    rounded_code(
        22 * sum(a, h) + 94 * sum(b, g) - 524 * sum(c, f) + 2456 * sum(d, e),
        12,
    )
}

pub(super) fn horizontal(row: &[u16], x: usize) -> Result<u16> {
    let n = x / 2;
    let value = if x.is_multiple_of(2) {
        row[n]
    } else if n >= 3
        && let Some([a, b, c, d, e, f, g, h]) = row.get(n - 3..n + 5)
    {
        half_pixel([*a, *b, *c, *d, *e, *f, *g, *h])
    } else {
        half_pixel(std::array::from_fn(|i| {
            row[edge(n, i as isize - 3, row.len())]
        }))
    };
    // Annex B clips to 16-bit storage, but this NLQ path takes 10-bit inputs.
    // Fail on overshoot rather than invent where a 10-bit clamp should occur.
    ensure!(
        value <= 1023,
        "Annex B enhancement resampling exceeds the qualified 10-bit NLQ input range"
    );
    Ok(value)
}

#[cfg(test)]
mod tests;
