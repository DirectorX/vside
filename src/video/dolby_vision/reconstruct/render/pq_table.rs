//! Piecewise-quintic ST 2084 EOTF estimate. It never decides a pixel by itself:
//! the caller keeps an estimate only when `RELATIVE_ERROR` cannot change the
//! rounded f32 result, and otherwise evaluates the analytic curve.
use crate::video::display::pq_eotf;
use std::sync::OnceLock;

/// Segments are log-spaced: equal-width within each octave of the code value.
/// The whole table is 24 KiB, so it stays in the L1 data cache.
const SEGMENT_BITS: u32 = 6;
const TERMS: usize = 6;
const OCTAVES: u64 = 8;
const SHIFT: u32 = 52 - SEGMENT_BITS;
const SEGMENTS: usize = (OCTAVES as usize) << SEGMENT_BITS;
/// Below this code the caller must use the analytic curve.
const LOWEST: f64 = 1. / (1u64 << OCTAVES) as f64;
/// Allowed relative error. Tests require the measured error to stay at least
/// four times smaller.
pub(super) const RELATIVE_ERROR: f64 = 1e-10;

pub(super) struct PqTable(Box<[[f64; TERMS]]>);
impl PqTable {
    pub(super) fn shared() -> &'static Self {
        static TABLE: OnceLock<PqTable> = OnceLock::new();
        TABLE.get_or_init(Self::new)
    }

    fn new() -> Self {
        // Chebyshev nodes on [0, 1] minimize the worst interpolation error.
        let nodes: [f64; TERMS] = std::array::from_fn(|i| {
            0.5 - 0.5 * ((2 * i + 1) as f64 * std::f64::consts::PI / (2 * TERMS) as f64).cos()
        });
        let first = LOWEST.to_bits() >> SHIFT;
        Self(
            (0..SEGMENTS as u64)
                .map(|segment| {
                    let start = f64::from_bits((first + segment) << SHIFT);
                    let end = f64::from_bits((first + segment + 1) << SHIFT);
                    interpolate(nodes, nodes.map(|t| pq_eotf(start + t * (end - start))))
                })
                .collect(),
        )
    }

    /// `None` outside the tabulated range, including NaN.
    #[inline]
    pub(super) fn estimate(&self, code: f64) -> Option<f64> {
        if code <= 0. {
            return Some(0.);
        }
        if code >= 1. {
            return Some(10_000.);
        }
        if code.is_nan() || code < LOWEST {
            return None;
        }
        let bits = code.to_bits();
        let segment = (bits >> SHIFT) - (LOWEST.to_bits() >> SHIFT);
        let t = (bits & ((1 << SHIFT) - 1)) as f64 * (1. / (1u64 << SHIFT) as f64);
        let [a, b, c, d, e, f] = *self.0.get(segment as usize)?;
        Some(((((f * t + e) * t + d) * t + c) * t + b) * t + a)
    }
}

/// Monomial coefficients of the polynomial through all points (Newton form).
fn interpolate(x: [f64; TERMS], mut y: [f64; TERMS]) -> [f64; TERMS] {
    for order in 1..TERMS {
        for i in (order..TERMS).rev() {
            y[i] = (y[i] - y[i - 1]) / (x[i] - x[i - order]);
        }
    }
    let mut result = [0.; TERMS];
    result[0] = y[TERMS - 1];
    for i in (0..TERMS - 1).rev() {
        for k in (1..TERMS).rev() {
            result[k] = result[k - 1] - x[i] * result[k];
        }
        result[0] = y[i] - x[i] * result[0];
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_stays_well_inside_the_error_bound() {
        let table = PqTable::shared();
        let mut worst = 0f64;
        // Irregular offsets cover many positions within every segment.
        for i in 0..2_000_000u32 {
            let code = LOWEST + (1. - LOWEST) * (f64::from(i) + 0.37) / 2_000_000.;
            let exact = pq_eotf(code);
            worst = worst.max((table.estimate(code).unwrap() - exact).abs() / exact);
        }
        for segment in 0..SEGMENTS as u64 {
            let first = (LOWEST.to_bits() >> SHIFT) + segment;
            for step in 0..32u64 {
                for bits in [
                    (first << SHIFT) + (step << (SHIFT - 5)),
                    ((first + 1) << SHIFT) - 1,
                ] {
                    let code = f64::from_bits(bits);
                    let exact = pq_eotf(code);
                    worst = worst.max((table.estimate(code).unwrap() - exact).abs() / exact);
                }
            }
        }
        assert!(
            worst * 4. <= RELATIVE_ERROR,
            "worst relative error {worst:e}"
        );
    }

    #[test]
    fn range_edges_are_exact_or_left_to_the_analytic_curve() {
        let table = PqTable::shared();
        assert_eq!(table.estimate(-1.), Some(0.));
        assert_eq!(table.estimate(0.), Some(0.));
        assert_eq!(table.estimate(1.), Some(10_000.));
        assert_eq!(table.estimate(2.), Some(10_000.));
        assert_eq!(table.estimate(f64::NAN), None);
        assert_eq!(table.estimate(LOWEST.next_down()), None);
        assert!(table.estimate(LOWEST).is_some());
        assert!(table.estimate(1f64.next_down()).is_some());
    }
}
