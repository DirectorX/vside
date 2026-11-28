//! Bounded fixed-point reshaping syntax. Layout reference: MIT dolby_vision
//! 3.4.0 (quietvoid); notice in assets/licenses/dovi-tool.txt.
use super::{Bits, Error, Header};
pub(crate) mod nlq;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    Polynomial([i64; 3]),
    Mmr {
        constant: i64,
        coefficients: Vec<[i64; 7]>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Curve {
    pub pivots: Vec<u16>,
    pub pieces: Vec<Piece>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub id: u8,
    pub denominator: u8,
    pub curves: [Curve; 3],
    pub canonical_mel: bool,
    pub nlq: Option<[nlq::LinearDeadzone; 3]>,
}
fn coefficient(b: &mut Bits<'_>, denominator: u8) -> Result<i64, Error> {
    let integer = i64::from(b.signed()?);
    let fraction = i64::from(b.read(usize::from(denominator))?);
    Ok(integer * (1_i64 << denominator) + fraction)
}
impl Mapping {
    pub(super) fn parse(b: &mut Bits<'_>, h: &Header) -> Result<Self, Error> {
        let denominator = h.coefficient_bits.ok_or(Error::Unsupported)?;
        let id = b.ue(15)? as u8;
        b.ue(0)?; // Supported mapping color space.
        b.ue(0)?; // Supported mapping chroma format.
        let mut curves = std::array::from_fn(|_| Curve {
            pivots: Vec::with_capacity(9),
            pieces: Vec::with_capacity(8),
        });
        for curve in &mut curves {
            let count = b.ue(7)? + 2;
            let mut pivot = 0u32;
            for i in 0..count {
                let delta = b.read(usize::from(h.bl_bits))?;
                if i > 0 && delta == 0 {
                    return Err(Error::InvalidValue);
                }
                pivot = pivot.checked_add(delta).ok_or(Error::InvalidValue)?;
                if pivot > 1023 {
                    return Err(Error::InvalidValue);
                }
                curve.pivots.push(pivot as u16);
            }
        }
        // Only the known linear-deadzone method and prediction span are parsed.
        // Parsed residual metadata alone never authorizes BL-only rendering.
        if h.residual_enabled
            && (h.profile_hint != 7 || b.read(3)? != 0 || b.read(10)? != 0 || b.read(10)? != 1023)
        {
            return Err(Error::UnsupportedResidual);
        }
        // Only one spatial partition supported; never allocate from tile counts.
        b.ue(0)?;
        b.ue(0)?;
        for curve in &mut curves {
            for _ in 1..curve.pivots.len() {
                let piece = match b.ue(1)? {
                    0 => {
                        let order = b.ue(1)? + 1;
                        if order == 1 && b.flag()? {
                            return Err(Error::UnsupportedInterpolation);
                        }
                        let mut coefficients = [0; 3];
                        for c in coefficients.iter_mut().take(order as usize + 1) {
                            *c = coefficient(b, denominator)?;
                        }
                        Piece::Polynomial(coefficients)
                    }
                    1 => {
                        let order = b.read(2)? + 1;
                        if order > 3 {
                            return Err(Error::Unsupported);
                        }
                        let constant = coefficient(b, denominator)?;
                        let mut coefficients = Vec::with_capacity(3);
                        for _ in 0..order {
                            let mut row = [0; 7];
                            for c in &mut row {
                                *c = coefficient(b, denominator)?;
                            }
                            coefficients.push(row);
                        }
                        Piece::Mmr {
                            constant,
                            coefficients,
                        }
                    }
                    _ => return Err(Error::Unsupported),
                };
                curve.pieces.push(piece);
            }
        }
        let nlq = if h.residual_enabled {
            Some([
                nlq::read(b, denominator)?,
                nlq::read(b, denominator)?,
                nlq::read(b, denominator)?,
            ])
        } else {
            None
        };
        let canonical_mel = nlq.is_some_and(|values| values.into_iter().all(|v| v.canonical_mel()));
        Ok(Self {
            id,
            denominator,
            curves,
            canonical_mel,
            nlq,
        })
    }
    pub fn describe(&self) -> String {
        let mut poly = 0;
        let mut mmr = 0;
        let mut max = 0u64;
        for curve in &self.curves {
            for piece in &curve.pieces {
                match piece {
                    Piece::Polynomial(c) => {
                        poly += 1;
                        for v in c {
                            max = max.max(v.unsigned_abs());
                        }
                    }
                    Piece::Mmr {
                        constant,
                        coefficients,
                    } => {
                        mmr += 1;
                        max = max.max(constant.unsigned_abs());
                        for v in coefficients.iter().flatten() {
                            max = max.max(v.unsigned_abs());
                        }
                    }
                }
            }
        }
        let pivots = self.curves.each_ref().map(|c| c.pivots.as_slice());
        format!(
            "Mapping ID {}: {} polynomial / {} MMR pieces; cumulative 10-bit pivots {:?}; exact coefficient denominator 2^{}, maximum |numerator| {}; canonical zero-residual MEL={}. Noncanonical residuals require qualified matching enhancement planes; inspection alone grants no clearance.",
            self.id, poly, mmr, pivots, self.denominator, max, self.canonical_mel
        )
    }
}
