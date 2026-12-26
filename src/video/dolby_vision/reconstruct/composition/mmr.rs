//! Original Rust integer construction from public ETSI GS CCM 001 V1.1.1
//! §5.4.2.3.3 mathematical requirements. No copyleft implementation port or
//! copied standard pseudocode. Native chroma prediction, not float RGB MMR.
use super::*;

const GRID: i64 = 1 << 20;

/// The standard's single luma alignment; it does not depend on chroma location.
pub(super) fn aligned_luma(original: &OriginalCodes, x: usize, y: usize) -> u16 {
    let width = original.width as usize;
    let center = 2 * x;
    let columns = [
        center.saturating_sub(1),
        center,
        (center + 1).min(width - 1),
    ];
    let rows = [2 * y, 2 * y + 1].map(|row| {
        let [left, middle, right] =
            columns.map(|column| u32::from(original.planes[0][row * width + column]));
        (left + 2 * middle + right + 2) / 4
    });
    // Keep the two horizontal roundings before vertical rounding. A single
    // collapsed six-tap sum has different code-boundary behavior.
    (rows[0] + rows[1]).div_ceil(2) as u16
}

pub(super) struct Predictor<'a> {
    constant: i64,
    coefficients: &'a [[i64; 7]],
    narrow: bool,
}

impl<'a> Predictor<'a> {
    pub(super) fn new(constant: i64, coefficients: &'a [[i64; 7]]) -> Self {
        // Every basis magnitude is at most GRID, including the constant's.
        // Bound every partial sum, not merely the final result after cancellation.
        let magnitude: u128 = std::iter::once(&constant)
            .chain(coefficients.iter().flatten())
            .map(|value| u128::from(value.unsigned_abs()))
            .sum();
        Self {
            constant,
            coefficients,
            narrow: magnitude <= (i64::MAX / GRID) as u128,
        }
    }

    pub(super) fn evaluate(&self, denominator: u8, signal: [u16; 3]) -> u16 {
        let total = if self.narrow {
            let mut total = self.constant * GRID;
            terms(self.coefficients, signal, |coefficient, basis| {
                total += coefficient * basis
            });
            i128::from(total)
        } else {
            let mut total = i128::from(self.constant) * i128::from(GRID);
            terms(self.coefficients, signal, |coefficient, basis| {
                total += i128::from(coefficient) * i128::from(basis);
            });
            total
        };
        prediction_code(total, denominator)
    }
}

#[inline]
fn terms(coefficients: &[[i64; 7]], signal: [u16; 3], mut accumulate: impl FnMut(i64, i64)) {
    let [a, b, c] = signal.map(i64::from);
    let first = [
        a * 1024,
        b * 1024,
        c * 1024,
        a * b,
        a * c,
        b * c,
        a * b * c / 1024,
    ];
    let mut power = first;
    for (degree, row) in coefficients.iter().enumerate() {
        for (&coefficient, basis) in row.iter().zip(power) {
            accumulate(coefficient, basis);
        }
        if degree + 1 < coefficients.len() {
            // Q20 truncation occurs at each degree, including the initial
            // three-channel product. Computing exact monomial powers and
            // rounding only once would not implement this integer contract.
            power = std::array::from_fn(|i| power[i] * first[i] / GRID);
        }
    }
}

#[cfg(test)]
mod tests;
