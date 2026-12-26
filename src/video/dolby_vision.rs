//! Bounded HEVC RPU inspection, NOT a Dolby Vision pixel renderer.
//! Mapping/DM core decoding grants no processing clearance; extensions may be
//! opaque. CRC is integrity, not provenance.
//! Header layout cross-checked with quietvoid/dovi_tool's MIT-licensed
//! dolby_vision 3.4.0 RpuDataHeader. No allocation follows encoded counts.
use super::MetadataValue;
use std::collections::BTreeMap;

mod body;
#[cfg(test)]
mod core_tests;
#[cfg(test)]
pub(crate) mod fixtures;
mod mapping;
pub(crate) mod reconstruct;
#[cfg(test)]
mod tests;
use body::Body;

const MAX_RPU_BYTES: usize = 64 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    Escaped,
    Unescaped,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub profile_hint: u8,
    pub bl_bits: u8,
    pub vdr_bits: u8,
    pub full_range: bool,
    pub residual_enabled: bool,
    pub previous_mapping_id: Option<u32>,
    pub dm_present: bool,
    pub framing: Framing,
    coefficient_bits: Option<u8>,
    body_offset: usize,
    chroma_filter: bool,
    spatial_filter: bool,
    normalized: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    TooLarge,
    Truncated,
    Framing,
    Crc,
    Unsupported,
    UnsupportedDepth { bl_bits: u8, el_code: u32 },
    NeedsSequence,
    InvalidValue,
    UnsupportedResidual,
    UnsupportedInterpolation,
}
impl Error {
    fn explanation(self) -> &'static str {
        match self {
            Self::TooLarge => "RPU payload or encoded count exceeds a supported parser bound",
            Self::Truncated => "RPU ends before a declared header or body field completes",
            Self::Framing => "Invalid or unsupported HEVC RPU framing, escape bytes or trailer",
            Self::Crc => "RPU CRC-32/MPEG-2 mismatch; integrity check failed",
            Self::Unsupported => {
                "Unsupported RPU header or mapping/DM encoding; no replacement assumed"
            }
            Self::UnsupportedDepth { .. } => {
                "Only 10-bit BL/EL with no extended mapping declaration is supported"
            }
            Self::NeedsSequence => {
                "RPU sequence metadata missing; no cross-frame sequence inheritance"
            }
            Self::InvalidValue => {
                "Invalid field, block length/count, duplicate target or nonzero padding"
            }
            Self::UnsupportedResidual => {
                "Unsupported enhancement-layer residual encoding/range for this reconstruction contract"
            }
            Self::UnsupportedInterpolation => {
                "RPU interpolation is unsupported; no replacement curve assumed"
            }
        }
    }
}
/// What a successful reconstruction actually applied. Decided once, where the
/// pixels are made, and carried with them; every label is derived from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DoviFidelity {
    /// Everything this frame's RPU asks of the composer was applied. This says
    /// nothing about display trims, calibration or Dolby certification.
    Complete,
    /// The RPU declares an enhancement-layer residual that was not supplied.
    MissingEnhancement,
}
impl DoviFidelity {
    pub(crate) const fn badge(self, native_hdr: bool) -> &'static str {
        match (self, native_hdr) {
            (Self::Complete, true) => "DV · HDR",
            (Self::Complete, false) => "DV · SDR",
            (Self::MissingEnhancement, true) => "DV · approximate · HDR",
            (Self::MissingEnhancement, false) => "DV · approximate · SDR",
        }
    }
    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::Complete => "Reconstructed",
            Self::MissingEnhancement => "Approximate · enhancement layer missing",
        }
    }
    /// Longer explanation, only when something was left out.
    pub(crate) const fn warning(self) -> Option<&'static str> {
        match self {
            Self::Complete => None,
            Self::MissingEnhancement => Some(
                "Approximate: this frame needs an enhancement layer that was not supplied. Dolby Vision mapping was applied to the base layer only; fine detail and color can differ from the full picture.",
            ),
        }
    }
    /// Embedded in saved previews so the image stays identifiable.
    pub(crate) const fn snapshot_note(self) -> &'static str {
        match self {
            Self::Complete => "vside preview; Dolby Vision reconstructed",
            Self::MissingEnhancement => {
                "vside preview; Dolby Vision APPROXIMATE: enhancement layer missing, base layer only"
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Inspection {
    NotObserved,
    IndicatorOnly,
    Unavailable,
    Invalid(Error),
    Conflicting,
    Header {
        property: String,
        header: Header,
        body: Result<Box<Body>, Error>,
    },
}
impl Inspection {
    // Bounded rejection text only: never include editable property names, binary
    // payloads or potentially lengthy successfully decoded coefficient tables.
    pub(crate) fn core_rejection(&self) -> Option<String> {
        match self {
            Self::NotObserved => {
                Some("No recognized RPU byte payload on this frame; no metadata inherited".into())
            }
            Self::IndicatorOnly => {
                Some("DV indicator present but no recognized RPU byte payload on this frame".into())
            }
            Self::Unavailable => Some(
                "RPU bytes unavailable, wrong-typed or capture-limited; no metadata inherited"
                    .into(),
            ),
            Self::Conflicting => {
                Some("Multiple RPU properties disagree; no metadata selected".into())
            }
            Self::Invalid(error) => Some(format!(
                "RPU integrity/header rejected ({error:?}): {}",
                error.explanation()
            )),
            Self::Header {
                body: Err(error), ..
            } => Some(format!(
                "RPU header/CRC parsed but mapping/DM body rejected ({error:?}): {}",
                error.explanation()
            )),
            Self::Header { body: Ok(_), .. } => None,
        }
    }
    /// `applied` states whether the owning frame's pixels used these facts.
    pub fn describe(&self, applied: bool) -> String {
        match self {
            Self::NotObserved => {
                "No RPU payload observed; this does not exclude Dolby Vision.".into()
            }
            Self::IndicatorOnly => {
                "DV indicator only; no recognized RPU byte property available.".into()
            }
            Self::Unavailable => {
                "RPU payload unavailable, wrong-typed or capture-limited; DV remains unapplied."
                    .into()
            }
            Self::Invalid(error) => {
                format!(
                    "RPU header inspection rejected ({error:?}: {}); DV remains unapplied.",
                    error.explanation()
                )
            }
            Self::Conflicting => "Multiple RPU properties disagree; no RPU facts selected.".into(),
            Self::Header {
                property,
                header: h,
                body,
            } => format!(
                "Frame property {property:?} (script-editable): HEVC RPU header-only hint P{}; BL {}-bit, VDR {}-bit, full-range={}, residual-enabled={}, previous-mapping={:?}, DM-present={}. CRC checked; no processing clearance. Container profile, CCID and BL/EL presence remain unknown.\n{}",
                h.profile_hint,
                h.bl_bits,
                h.vdr_bits,
                h.full_range,
                h.residual_enabled,
                h.previous_mapping_id,
                h.dm_present,
                match body {
                    Ok(body) => body.describe(applied),
                    Err(error) => format!(
                        "Mapping/DM body NOT validated/applied ({error:?}: {}).",
                        error.explanation()
                    ),
                }
            ),
        }
    }
}
fn rpu_key(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(key.as_str(), "dolbyvisionrpu" | "dovirpu")
}
pub(crate) fn inspect(properties: &BTreeMap<String, MetadataValue>, indicator: bool) -> Inspection {
    let mut selected: Option<(&str, &[u8])> = None;
    for (key, value) in properties.iter().filter(|(k, _)| rpu_key(k)) {
        let MetadataValue::Data(data) = value else {
            return Inspection::Unavailable;
        };
        if let Some((_, previous)) = selected
            && previous != data
        {
            return Inspection::Conflicting;
        }
        if selected.is_none() {
            selected = Some((key, data));
        }
    }
    match selected {
        Some((property, data)) => match with_payload(data, |bytes, framing| {
            let header = header(bytes, framing)?;
            let body = Body::parse(bytes, &header).map(Box::new);
            Ok((header, body))
        }) {
            Ok((header, body)) => Inspection::Header {
                property: property.into(),
                header,
                body,
            },
            Err(e) => Inspection::Invalid(e),
        },
        None if indicator => Inspection::IndicatorOnly,
        None => Inspection::NotObserved,
    }
}
fn crc(data: &[u8]) -> u32 {
    // CRC-32/MPEG-2: no reflection/final xor. Avoid tables/dependencies and any
    // allocation based on encoded counts. Maximum work is bounded by input.
    let mut c = 0xffff_ffffu32;
    for &byte in data {
        c ^= u32::from(byte) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 {
                (c << 1) ^ 0x04c1_1db7
            } else {
                c << 1
            };
        }
    }
    c
}
fn payload(data: &[u8]) -> Result<&[u8], Error> {
    let end = data.iter().rposition(|v| *v != 0).ok_or(Error::Truncated)? + 1;
    let bytes = &data[..end];
    if bytes.len() < 7 || bytes[0] != 0x19 || bytes[end - 1] != 0x80 {
        return Err(Error::Framing);
    }
    let split = end - 5;
    let expected = u32::from_be_bytes(
        bytes[split..split + 4]
            .try_into()
            .map_err(|_| Error::Truncated)?,
    );
    if crc(&bytes[1..split]) != expected {
        return Err(Error::Crc);
    }
    Ok(&bytes[1..split])
}
fn unescape(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        if zeros >= 2 && byte == 3 {
            if data.get(i + 1).is_none_or(|v| *v > 3) {
                return Err(Error::Framing);
            }
            zeros = 0;
            i += 1;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        i += 1;
    }
    Ok(out)
}
struct Bits<'a> {
    bytes: &'a [u8],
    position: usize,
    end: usize,
}
impl<'a> Bits<'a> {
    fn available(&self) -> usize {
        self.end.saturating_sub(self.position)
    }
    fn section(&mut self, count: usize) -> Result<Bits<'a>, Error> {
        if count > self.available() {
            return Err(Error::Truncated);
        }
        let start = self.position;
        self.position += count;
        Ok(Bits {
            bytes: self.bytes,
            position: start,
            end: self.position,
        })
    }
    fn align_zero(&mut self) -> Result<(), Error> {
        while !self.position.is_multiple_of(8) {
            if self.flag()? {
                return Err(Error::InvalidValue);
            }
        }
        Ok(())
    }
    fn padding(&mut self) -> Result<(), Error> {
        while self.available() > 0 {
            if self.flag()? {
                return Err(Error::InvalidValue);
            }
        }
        Ok(())
    }
    fn signed(&mut self) -> Result<i32, Error> {
        // Explicit supported coefficient bound, before any numerical conversion.
        let code = self.ue(2 * (1 << 20))?;
        Ok(if code.is_multiple_of(2) {
            -((code / 2) as i32)
        } else {
            code.div_ceil(2) as i32
        })
    }
    fn read(&mut self, count: usize) -> Result<u32, Error> {
        if count > 32 || count > self.available() {
            return Err(Error::Truncated);
        }
        let mut n = 0;
        for _ in 0..count {
            n = (n << 1)
                | u32::from((self.bytes[self.position / 8] >> (7 - self.position % 8)) & 1);
            self.position += 1;
        }
        Ok(n)
    }
    fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.read(1)? != 0)
    }
    fn ue(&mut self, max: u32) -> Result<u32, Error> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return Err(Error::Unsupported);
            }
        }
        let base = (1u32 << zeros) - 1;
        let extra = self.read(zeros)?;
        let value = base.checked_add(extra).ok_or(Error::Unsupported)?;
        if value > max {
            Err(Error::Unsupported)
        } else {
            Ok(value)
        }
    }
}
fn header(bytes: &[u8], framing: Framing) -> Result<Header, Error> {
    let mut b = Bits {
        bytes,
        position: 0,
        end: bytes.len() * 8,
    };
    if b.read(6)? != 2 || b.read(11)? != 18 {
        return Err(Error::Unsupported);
    }
    let profile = b.read(4)?;
    let level = b.read(4)?;
    if level != 0 {
        return Err(Error::Unsupported);
    }
    if !b.flag()? {
        return Err(Error::NeedsSequence);
    }
    let chroma_filter = b.flag()?;
    let coefficient = b.read(2)?;
    let coefficient_bits = match coefficient {
        0 => Some(b.ue(23)? as u8),
        1 => None, // Header can be inspected; float-coefficient bodies unsupported.
        _ => return Err(Error::Unsupported),
    };
    let normalized = b.read(2)? as u8;
    let full_range = b.flag()?;
    let bl = b.ue(8)?;
    let el = b.ue(65535)?;
    let vdr = b.ue(6)?;
    let spatial_filter = b.flag()?;
    if b.read(3)? != 0 {
        return Err(Error::Unsupported);
    }
    let el_spatial = b.flag()?;
    let residual_enabled = !b.flag()?;
    let dm_present = b.flag()?;
    let previous_mapping_id = if b.flag()? {
        Some(b.ue(u32::MAX)?)
    } else {
        None
    };
    if bl != 2 || el != 2 {
        return Err(Error::UnsupportedDepth {
            bl_bits: (bl + 8) as u8,
            el_code: el,
        });
    }
    let profile_hint = match profile {
        0 if full_range => 5,
        1 if el_spatial && residual_enabled && vdr == 4 => 7,
        1 if !el_spatial || !residual_enabled => 8,
        _ => return Err(Error::Unsupported),
    };
    Ok(Header {
        profile_hint,
        bl_bits: 10,
        vdr_bits: (vdr + 8) as u8,
        full_range,
        residual_enabled,
        previous_mapping_id,
        dm_present,
        framing,
        coefficient_bits,
        body_offset: b.position,
        chroma_filter,
        spatial_filter,
        normalized,
    })
}
#[cfg(test)]
fn parse(data: &[u8]) -> Result<Header, Error> {
    with_payload(data, header)
}
fn with_payload<T>(
    data: &[u8],
    decode: impl FnOnce(&[u8], Framing) -> Result<T, Error>,
) -> Result<T, Error> {
    if data.len() > MAX_RPU_BYTES {
        return Err(Error::TooLarge);
    }
    if data.len() < 25 {
        return Err(Error::Truncated);
    }
    // Known HEVC raw-RPU / UNSPEC62 framing only. AV1/T.35 is not guessed.
    let data = if data.starts_with(&[0, 0, 0, 1]) {
        &data[4..]
    } else if data.starts_with(&[0, 0, 1]) {
        &data[3..]
    } else {
        data
    };
    let data = if data.starts_with(&[0x7c, 1]) {
        &data[2..]
    } else {
        data
    };
    if data.first() != Some(&0x19) {
        return Err(Error::Framing);
    }
    let raw = payload(data);
    let escaped = unescape(data);
    match escaped {
        Ok(unescaped) if unescaped != data => {
            let decoded = payload(&unescaped);
            match (raw, decoded) {
                (Ok(_), Ok(_)) => Err(Error::Framing), // Ambiguous integrity-valid representations.
                (_, Ok(body)) => decode(body, Framing::Escaped),
                (Ok(body), _) => decode(body, Framing::Unescaped),
                _ => Err(Error::Crc),
            }
        }
        _ => decode(raw?, Framing::Unescaped),
    }
}
