//! Bounded extension syntax/selected value validation, NOT display management.
//! Layout reference: MIT dolby_vision 3.4.0; assets/licenses/dovi-tool.txt.
//! Keep encoded values exact. CM2.9 scalar encoding facts do not establish
//! a pixel domain, operation order, display mapper or CM4 trim semantics.
use super::super::{Bits, Error};
mod cm29;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trim {
    pub slope: u16,
    pub offset: u16,
    pub power: u16,
    pub chroma_weight: u16,
    pub saturation_gain: u16,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trim8 {
    pub target: u8,
    pub trim: Trim,
    pub ms_weight: u16,
    pub mid_contrast: Option<u16>,
    pub clip: Option<u16>,
    pub saturation: Option<[u8; 6]>,
    pub hue: Option<[u8; 6]>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Data {
    L1([u16; 3]),
    L2 {
        target_max_pq: u16,
        trim: Trim,
        ms_weight: i16,
    },
    L3([u16; 3]),
    L4([u16; 2]),
    L5 {
        left: u16,
        right: u16,
        top: u16,
        bottom: u16,
    },
    L6 {
        max_luminance: u16,
        min_luminance: u16,
        max_cll: u16,
        max_fall: u16,
    },
    L8(Trim8),
    // Raw 16-bit xy codes; signedness/physical coordinate interpretation is
    // intentionally not inferred from these fields.
    L9 {
        primary_index: u8,
        xy_codes: Option<[u16; 8]>,
    },
    L10 {
        target: u8,
        max_pq: u16,
        min_pq: u16,
        primary_index: u8,
        xy_codes: Option<[u16; 8]>,
    },
    // Packed flag byte retained verbatim: upstream readers disagree about bit
    // orientation of whitepoint/reference flags. Do not guess their semantics.
    L11 {
        content_type: u8,
        packed_flags: u8,
        reserved: [u8; 2],
    },
    L254 {
        mode: u8,
        version_index: u8,
    },
    L255 {
        run_mode: u8,
        run_version: u8,
        debug: [u8; 4],
    },
    Opaque,
}
impl Data {
    pub(super) fn core_compatible(&self) -> bool {
        match self {
            Self::Opaque => false,
            Self::L254 {
                mode,
                version_index,
            } => *mode == 0 && *version_index == 2,
            _ => true,
        }
    }
    pub(super) fn identity(&self) -> Option<u16> {
        match self {
            Self::L2 { target_max_pq, .. } => Some(*target_max_pq),
            Self::L8(t) => Some(u16::from(t.target)),
            Self::L10 { target, .. } => Some(u16::from(*target)),
            Self::Opaque => None,
            _ => Some(0),
        }
    }
    pub(super) fn describe(&self) -> String {
        match self {
            Self::L1(v) => format!("L1 PQ min/max/avg {v:?}"),
            Self::L2 {
                target_max_pq,
                trim,
                ms_weight,
            } => {
                let coefficients = cm29::decode(trim)
                    .map(|values| values.describe())
                    .unwrap_or_else(|_| "Invalid CM2.9 control words (UNAPPLIED)".into());
                format!(
                    "L2 target PQ {target_max_pq}, raw trims {trim:?}, signed ms_weight {ms_weight}; {coefficients}"
                )
            }
            Self::L3(v) => format!("L3 raw PQ offsets {v:?}"),
            Self::L4(v) => format!("L4 raw anchor PQ/power {v:?}"),
            Self::L5 {
                left,
                right,
                top,
                bottom,
            } => format!(
                "L5 active-area offsets left={left} right={right} top={top} bottom={bottom} (UNAPPLIED; no automatic crop)"
            ),
            Self::L6 {
                max_luminance,
                min_luminance,
                max_cll,
                max_fall,
            } => format!(
                "L6 encoded max/min luminance={max_luminance}/{min_luminance}, MaxCLL/MaxFALL={max_cll}/{max_fall}"
            ),
            Self::L8(t) => format!("L8 raw target/trims {t:?}"),
            Self::L9 {
                primary_index,
                xy_codes,
            } => format!(
                "L9 mastering-display primary index {primary_index}, raw xy codes {xy_codes:?} (UNAPPLIED; not encoded signal primaries)"
            ),
            Self::L10 {
                target,
                max_pq,
                min_pq,
                primary_index,
                xy_codes,
            } => format!(
                "L10 target-display declaration {target}, max/min PQ {max_pq}/{min_pq}, primary index {primary_index}, raw xy codes {xy_codes:?} (UNAPPLIED; not measured panel capabilities)"
            ),
            Self::L11 {
                content_type,
                packed_flags,
                reserved,
            } => format!(
                "L11 content type {content_type}, uninterpreted packed flags {packed_flags:#04x}, reserved {reserved:?}"
            ),
            Self::L254 {
                mode,
                version_index,
            } => format!("L254 declared mode/version {mode}/{version_index}"),
            Self::L255 {
                run_mode,
                run_version,
                debug,
            } => format!("L255 run mode/version {run_mode}/{run_version}, debug bytes {debug:?}"),
            Self::Opaque => "Unknown extension body OPAQUE/unvalidated".into(),
        }
    }
}
fn values<const N: usize>(b: &mut Bits<'_>, bits: usize) -> Result<[u16; N], Error> {
    let mut v = [0; N];
    for x in &mut v {
        *x = b.read(bits)? as u16;
    }
    Ok(v)
}
fn trim(b: &mut Bits<'_>) -> Result<Trim, Error> {
    let [slope, offset, power, chroma_weight, saturation_gain] = values(b, 12)?;
    Ok(Trim {
        slope,
        offset,
        power,
        chroma_weight,
        saturation_gain,
    })
}
fn primaries(b: &mut Bits<'_>, index: u8, custom: bool) -> Result<Option<[u16; 8]>, Error> {
    if (index == 255) != custom {
        return Err(Error::InvalidValue);
    }
    if !custom {
        return Ok(None);
    }
    let codes = values(b, 16)?;
    if codes.contains(&0) {
        return Err(Error::InvalidValue);
    }
    Ok(Some(codes))
}
pub(super) fn decode(version: u8, level: u8, bytes: u16, b: &mut Bits<'_>) -> Result<Data, Error> {
    let group = match level {
        1 | 2 | 4 | 5 | 6 | 255 => 29,
        3 | 8 | 9 | 10 | 11 | 254 => 40,
        _ => return Ok(Data::Opaque),
    };
    if version != group {
        return Err(Error::InvalidValue);
    }
    let valid_length = match level {
        1 | 3 => bytes == 5,
        2 => bytes == 11,
        4 => bytes == 3,
        5 => bytes == 7,
        6 => bytes == 8,
        8 => matches!(bytes, 10 | 12 | 13 | 19 | 25),
        9 => matches!(bytes, 1 | 17),
        10 => matches!(bytes, 5 | 21),
        11 => bytes == 4,
        254 => bytes == 2,
        255 => bytes == 6,
        _ => false,
    };
    if !valid_length {
        return Err(Error::InvalidValue);
    }
    let data = match level {
        1 => Data::L1(values(b, 12)?),
        2 => {
            let target_max_pq = b.read(12)? as u16;
            let trim = trim(b)?;
            let raw = b.read(13)? as i32;
            let ms_weight = if raw >= 4096 { raw - 8192 } else { raw };
            if ms_weight < -1 {
                return Err(Error::InvalidValue);
            }
            Data::L2 {
                target_max_pq,
                trim,
                ms_weight: ms_weight as i16,
            }
        }
        3 => Data::L3(values(b, 12)?),
        4 => Data::L4(values(b, 12)?),
        5 => {
            let [left, right, top, bottom] = values(b, 13)?;
            Data::L5 {
                left,
                right,
                top,
                bottom,
            }
        }
        6 => {
            let v = values(b, 16)?;
            if v.iter().any(|v| *v > 10000) {
                return Err(Error::InvalidValue);
            }
            let [max_luminance, min_luminance, max_cll, max_fall] = v;
            Data::L6 {
                max_luminance,
                min_luminance,
                max_cll,
                max_fall,
            }
        }
        8 => {
            let target = b.read(8)? as u8;
            let trim = trim(b)?;
            let ms_weight = b.read(12)? as u16;
            let mid_contrast = if bytes > 10 {
                Some(b.read(12)? as u16)
            } else {
                None
            };
            let clip = if bytes > 12 {
                Some(b.read(12)? as u16)
            } else {
                None
            };
            let saturation = if bytes > 13 {
                Some(values::<6>(b, 8)?.map(|v| v as u8))
            } else {
                None
            };
            let hue = if bytes > 19 {
                Some(values::<6>(b, 8)?.map(|v| v as u8))
            } else {
                None
            };
            Data::L8(Trim8 {
                target,
                trim,
                ms_weight,
                mid_contrast,
                clip,
                saturation,
                hue,
            })
        }
        9 => {
            let primary_index = b.read(8)? as u8;
            Data::L9 {
                primary_index,
                xy_codes: primaries(b, primary_index, bytes == 17)?,
            }
        }
        10 => {
            let target = b.read(8)? as u8;
            if matches!(target, 1 | 16 | 18 | 21 | 27 | 28 | 37 | 38 | 42 | 48 | 49) {
                return Err(Error::InvalidValue);
            }
            let max_pq = b.read(12)? as u16;
            let min_pq = b.read(12)? as u16;
            let primary_index = b.read(8)? as u8;
            let xy_codes = primaries(b, primary_index, bytes == 21)?;
            Data::L10 {
                target,
                max_pq,
                min_pq,
                primary_index,
                xy_codes,
            }
        }
        11 => {
            let [content_type, packed_flags, r2, r3] = values::<4>(b, 8)?.map(|v| v as u8);
            if content_type > 15 || r3 != 0 {
                return Err(Error::InvalidValue);
            }
            Data::L11 {
                content_type,
                packed_flags,
                reserved: [r2, r3],
            }
        }
        254 => {
            let [mode, version_index] = values::<2>(b, 8)?.map(|v| v as u8);
            Data::L254 {
                mode,
                version_index,
            }
        }
        255 => {
            let [run_mode, run_version, d0, d1, d2, d3] = values::<6>(b, 8)?.map(|v| v as u8);
            Data::L255 {
                run_mode,
                run_version,
                debug: [d0, d1, d2, d3],
            }
        }
        _ => return Err(Error::Unsupported),
    };
    b.padding()?;
    Ok(data)
}
