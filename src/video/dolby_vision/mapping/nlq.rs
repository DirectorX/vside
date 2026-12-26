//! Bounded 10-bit linear-deadzone inverse quantization, original Rust math.
//!
//! Mathematical requirements: public ETSI GS CCM 001 V1.1.1 §§5.3.4, 5.4.3.2.
//! Wire syntax and canonical MEL: MIT dolby_vision 3.4.0.
//! Residuals are in the 16-bit prediction domain, before the RGB transform.
use super::{Bits, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinearDeadzone {
    offset: u16,
    denominator: u8,
    // Exact unsigned fixed-point numerators: maximum, slope, threshold.
    coefficients: [u32; 3],
}

impl LinearDeadzone {
    fn new(offset: u16, denominator: u8, coefficients: [u32; 3]) -> Result<Self, Error> {
        if offset > 1023 || denominator > 23 {
            return Err(Error::UnsupportedResidual);
        }
        // Integer portions 0..1, fractions denominator bits. Check before shifts
        // or multiplication; never allocate or clamp from an encoded value.
        let bound = (2_u32 << denominator) - 1;
        if coefficients.iter().any(|value| *value > bound) {
            return Err(Error::UnsupportedResidual);
        }
        Ok(Self {
            offset,
            denominator,
            coefficients,
        })
    }

    pub(crate) fn canonical_mel(self) -> bool {
        self.offset == 0 && self.coefficients == [1 << self.denominator, 0, 0]
    }

    /// Whether some enhancement code would change the prediction. Evaluated for
    /// every 10-bit code; an unsupported result counts as a possible change.
    pub(crate) fn contributes(self) -> bool {
        (0..=1023).any(|sample| self.residual(sample) != Ok(0))
    }

    #[cfg(test)]
    pub(crate) fn encoding(self) -> (u16, u8, [u32; 3]) {
        (self.offset, self.denominator, self.coefficients)
    }

    pub(crate) fn supports_composition(self) -> bool {
        self.denominator >= 15
            && (self.coefficients[0] < (1 << self.denominator)
                || (self.coefficients[1] == 0 && self.coefficients[2] == 0))
    }

    pub(crate) fn residual(self, sample: u16) -> Result<i32, Error> {
        if sample > 1023 {
            return Err(Error::InvalidValue);
        }
        let delta = i64::from(sample) - i64::from(self.offset);
        let [maximum, slope, threshold] = self.coefficients.map(i64::from);
        // The standard's nonzero-EL contract requires >= EL depth + 5 bits.
        // Preserve existing zero-residual MEL acceptance for smaller exponents,
        // but do not invent nonzero residual semantics outside that domain.
        if self.denominator < 15 && (slope != 0 || threshold != 0) {
            return Err(Error::UnsupportedResidual);
        }
        if delta == 0 || (slope == 0 && threshold == 0) {
            return Ok(0);
        }
        // Independently express the half-code-bin distance as one nonnegative
        // rational numerator; apply sign only after the symmetric maximum cap.
        // Bounds above keep every intermediate below 2^51 in signed i64.
        let magnitude = ((2 * delta.abs() - 1) * slope + 2 * threshold).min(2 * maximum);
        let signed = if delta < 0 { -magnitude } else { magnitude };
        // Arithmetic shift rounds negatives down, NOT toward zero. Keep wide
        // output: do not mask to a guessed storage width or clip RGB here.
        i32::try_from((signed * 32768) >> self.denominator).map_err(|_| Error::InvalidValue)
    }
}

pub(super) fn read(b: &mut Bits<'_>, denominator: u8) -> Result<LinearDeadzone, Error> {
    if denominator > 23 {
        return Err(Error::UnsupportedResidual);
    }
    let offset = b.read(10)? as u16;
    let mut coefficients = [0; 3];
    for coefficient in &mut coefficients {
        let integer = b.ue(1)?;
        let fraction = b.read(usize::from(denominator))?;
        *coefficient = (integer << denominator) | fraction;
    }
    let nlq = LinearDeadzone::new(offset, denominator, coefficients)?;
    if nlq.canonical_mel() && (nlq.residual(0)? != 0 || nlq.residual(1023)? != 0) {
        return Err(Error::InvalidValue);
    }
    Ok(nlq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_mel_is_zero_for_every_code_and_existing_exponent() {
        for denominator in 0..=23 {
            let nlq = LinearDeadzone::new(0, denominator, [1 << denominator, 0, 0]).unwrap();
            assert!(nlq.canonical_mel());
            for sample in 0..=1023 {
                assert_eq!(nlq.residual(sample), Ok(0));
            }
        }
    }

    #[test]
    fn signed_half_bin_threshold_and_symmetric_cap_have_exact_code_units() {
        let unit = 1 << 23;
        let nlq = LinearDeadzone::new(512, 23, [unit, unit / 128, unit / 256]).unwrap();
        for (sample, expected) in [
            (512, 0),
            (513, 512),
            (511, -512),
            (514, 1024),
            (510, -1024),
            (0, -65536),
            (1023, 65536),
        ] {
            assert_eq!(nlq.residual(sample), Ok(expected));
        }
        // The result remains a wide prediction-domain intermediate, not a
        // signed-17-bit wrapping cast or an already rounded 12-bit sample.
        assert_eq!(nlq.residual(1023).unwrap(), 1 << 16);
    }

    #[test]
    fn negative_fractional_residual_rounds_down_instead_of_toward_zero() {
        let nlq = LinearDeadzone::new(512, 23, [1 << 23, 1, 0]).unwrap();
        assert_eq!(nlq.residual(513), Ok(0));
        assert_eq!(nlq.residual(511), Ok(-1));
        assert!(!nlq.canonical_mel());
    }

    #[test]
    fn integer_kernel_matches_independent_dyadic_math_and_is_monotone() {
        for denominator in 15..=23 {
            let unit = 1_u32 << denominator;
            let cases = [
                [unit, 0, 0],
                [unit / 2, unit / 64, 0],
                [unit - 1, 1, 0],
                [unit / 4, unit / 3, 1],
                [unit, unit - 1, unit / 8],
                [2 * unit - 1; 3],
                [0, 2 * unit - 1, 2 * unit - 1],
                [unit, 0, unit / 4],
            ];
            for offset in [0, 1, 511, 512, 1023] {
                for coefficients in cases {
                    let nlq = LinearDeadzone::new(offset, denominator, coefficients).unwrap();
                    let unchanged = nlq;
                    let [maximum, slope, threshold] =
                        coefficients.map(|v| f64::from(v) / f64::from(unit));
                    let mut previous = i32::MIN;
                    for sample in 0..=1023 {
                        let distance = f64::from(sample) - f64::from(offset);
                        // Separate binary64 derivation in normalized units.
                        // All inputs/products here are exactly dyadic, <=35
                        // significant bits, independently avoiding integer shifts.
                        let expected = if distance == 0. {
                            0
                        } else {
                            let magnitude =
                                ((distance.abs() - 0.5) * slope + threshold).min(maximum);
                            (distance.signum() * magnitude * 65536.).floor() as i32
                        };
                        let actual = nlq.residual(sample).unwrap();
                        assert_eq!(actual, expected, "{nlq:?}, sample={sample}");
                        assert!(actual >= previous);
                        previous = actual;
                    }
                    assert_eq!(nlq, unchanged);
                }
            }
        }
    }

    #[test]
    fn invalid_parameters_and_samples_reject_without_clamping() {
        assert_eq!(
            LinearDeadzone::new(1024, 23, [0; 3]),
            Err(Error::UnsupportedResidual)
        );
        assert_eq!(
            LinearDeadzone::new(0, 24, [0; 3]),
            Err(Error::UnsupportedResidual)
        );
        assert_eq!(
            LinearDeadzone::new(0, u8::MAX, [0; 3]),
            Err(Error::UnsupportedResidual)
        );
        for index in 0..3 {
            for bad in [2 << 23, u32::MAX] {
                let mut coefficients = [0; 3];
                coefficients[index] = bad;
                assert_eq!(
                    LinearDeadzone::new(0, 23, coefficients),
                    Err(Error::UnsupportedResidual)
                );
            }
        }
        let nlq = LinearDeadzone::new(0, 23, [1 << 23, 0, 0]).unwrap();
        assert_eq!(nlq.residual(1024), Err(Error::InvalidValue));
        assert_eq!(nlq.residual(u16::MAX), Err(Error::InvalidValue));
        let unsupported = LinearDeadzone::new(0, 14, [1, 1, 0]).unwrap();
        assert_eq!(unsupported.residual(0), Err(Error::UnsupportedResidual));
        assert_eq!(unsupported.residual(1), Err(Error::UnsupportedResidual));
    }

    #[test]
    fn numerically_zero_is_not_permission_to_accept_noncanonical_mel() {
        for coefficients in [[0, 0, 0], [1 << 23, 1, 0], [(1 << 23) - 1, 0, 0]] {
            let nlq = LinearDeadzone::new(0, 23, coefficients).unwrap();
            assert_eq!(nlq.residual(0), Ok(0));
            assert_eq!(nlq.residual(1), Ok(0));
            assert!(!nlq.canonical_mel());
        }
        let tiny = LinearDeadzone::new(0, 23, [1, 1, 0]).unwrap();
        for sample in 0..=1023 {
            assert_eq!(tiny.residual(sample), Ok(0));
        }
        assert!(!tiny.canonical_mel());
        assert!(
            !LinearDeadzone::new(1, 23, [1 << 23, 0, 0])
                .unwrap()
                .canonical_mel()
        );
    }
}
