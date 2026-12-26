//! Bounded mapping/DM core and extension envelopes. Layout reference:
//! quietvoid dolby_vision 3.4.0 (MIT), notice in assets/licenses/dovi-tool.txt.
//! Known extension syntax/selected values are checked; unknown bodies remain
//! explicitly opaque. Decoding trim/area facts never applies display management.
use super::{Bits, Error, Header, mapping::Mapping};
mod extension;
pub(crate) use extension::Data as ExtensionData;
#[cfg(test)]
mod tests;
const MAX_BLOCKS: usize = 64;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Extension {
    pub version: u8,
    pub level: u8,
    pub bytes: u16,
    pub data: ExtensionData,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Dm {
    pub ids: [u8; 2],
    pub scene_refresh: bool,
    pub ycc_to_rgb: [i16; 9],
    pub offsets: [u32; 3],
    pub rgb_to_lms: [i16; 9],
    pub eotf: u16,
    pub eotf_parameters: [u32; 3],
    pub signal_bits: u8,
    pub color_space: u8,
    pub chroma: u8,
    pub full_range: u8,
    pub source_pq: [u16; 2],
    pub diagonal: u16,
    pub extensions: Vec<Extension>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Body {
    pub mapping: Option<Mapping>,
    pub dm: Option<Dm>,
}
impl Body {
    // Parent supplies integrity-checked, size-bounded RBSP, excluding CRC/end.
    pub(super) fn parse(bytes: &[u8], h: &Header) -> Result<Self, Error> {
        if h.residual_enabled && h.profile_hint != 7 {
            return Err(Error::UnsupportedResidual);
        }
        if h.previous_mapping_id.is_some_and(|id| id > 15) {
            return Err(Error::Unsupported);
        }
        let mut b = Bits {
            bytes,
            position: h.body_offset,
            end: bytes.len() * 8,
        };
        let mapping = if h.previous_mapping_id.is_none() {
            Some(Mapping::parse(&mut b, h)?)
        } else {
            None
        };
        let dm = if h.dm_present {
            Some(Dm::parse(&mut b)?)
        } else {
            None
        };
        if b.available() > 7 {
            return Err(Error::Unsupported);
        }
        b.padding()?;
        Ok(Self { mapping, dm })
    }
    pub fn describe(&self, applied: bool) -> String {
        let mapping = self
            .mapping
            .as_ref()
            .map(Mapping::describe)
            .unwrap_or_else(|| "Previous mapping unresolved; no unrelated-frame reuse.".into());
        let dm = self.dm.as_ref().map(Dm::describe).unwrap_or_else(|| {
            "No DM core in this RPU; no inherited color transform assumed.".into()
        });
        let status = if applied {
            "applied to this picture"
        } else {
            "UNAPPLIED"
        };
        format!(
            "Bounded RPU core decoded, {status}. {mapping}\n{dm}\nDynamic display mapping, trims and active-area crop NOT validated/applied. Known extension fields are encoded facts; unknown bodies remain opaque/unvalidated."
        )
    }
}
impl Dm {
    pub(crate) fn core_extension_issue(&self) -> Option<String> {
        self.extensions
            .iter()
            .find(|block| !block.data.core_compatible())
            .map(|block| {
                format!(
                    "CM{} L{}: {}",
                    block.version,
                    block.level,
                    block.data.describe()
                )
            })
    }
    fn parse(b: &mut Bits<'_>) -> Result<Self, Error> {
        let ids = [b.ue(15)? as u8, b.ue(15)? as u8];
        let scene_refresh = b.ue(1)? != 0;
        let mut ycc_to_rgb = [0; 9];
        for c in &mut ycc_to_rgb {
            *c = b.read(16)? as i16;
        }
        let mut offsets = [0; 3];
        for c in &mut offsets {
            *c = b.read(32)?;
        }
        let mut rgb_to_lms = [0; 9];
        for c in &mut rgb_to_lms {
            *c = b.read(16)? as i16;
        }
        let eotf = b.read(16)? as u16;
        let eotf_parameters = [b.read(16)?, b.read(16)?, b.read(32)?];
        let signal_bits = b.read(5)? as u8;
        if !(8..=16).contains(&signal_bits) {
            return Err(Error::InvalidValue);
        }
        let color_space = b.read(2)? as u8;
        let chroma = b.read(2)? as u8;
        let full_range = b.read(2)? as u8;
        let source_pq = [b.read(12)? as u16, b.read(12)? as u16];
        let diagonal = b.read(10)? as u16;
        if source_pq[0] > source_pq[1] || (eotf_parameters == [0; 3] && eotf != 65535) {
            return Err(Error::InvalidValue);
        }
        let mut extensions = Vec::with_capacity(MAX_BLOCKS);
        Self::extensions(b, 29, &mut extensions)?;
        // Upstream's 56-bit threshold includes CRC32+terminator (40 bits),
        // which our integrity-checked payload reader deliberately excludes.
        if b.available() >= 16 {
            Self::extensions(b, 40, &mut extensions)?;
        }
        Ok(Self {
            ids,
            scene_refresh,
            ycc_to_rgb,
            offsets,
            rgb_to_lms,
            eotf,
            eotf_parameters,
            signal_bits,
            color_space,
            chroma,
            full_range,
            source_pq,
            diagonal,
            extensions,
        })
    }
    fn extensions(b: &mut Bits<'_>, version: u8, out: &mut Vec<Extension>) -> Result<(), Error> {
        let count = b.ue(MAX_BLOCKS as u32)? as usize;
        if out.len() > MAX_BLOCKS || count > MAX_BLOCKS - out.len() {
            return Err(Error::TooLarge);
        }
        b.align_zero()?;
        for _ in 0..count {
            let bytes = b.ue(4096)? as u16;
            let level = b.read(8)? as u8;
            let mut block = b.section(usize::from(bytes) * 8)?;
            let data = extension::decode(version, level, bytes, &mut block)?;
            if let Some(identity) = data.identity() {
                let maximum = match level {
                    2 => 8,
                    8 => 5,
                    10 => 4,
                    _ => 1,
                };
                let same_level = out
                    .iter()
                    .filter(|x| x.version == version && x.level == level);
                if same_level.clone().count() >= maximum
                    || same_level
                        .clone()
                        .any(|x| x.data.identity() == Some(identity))
                {
                    return Err(Error::InvalidValue);
                }
            }
            out.push(Extension {
                version,
                level,
                bytes,
                data,
            });
        }
        if version == 40 && !out.iter().any(|x| x.version == 40 && x.level == 254) {
            return Err(Error::InvalidValue);
        }
        Ok(())
    }
    fn describe(&self) -> String {
        let blocks: Vec<_> = self
            .extensions
            .iter()
            .map(|b| {
                format!(
                    "CM{} L{} ({} bytes): {}",
                    b.version,
                    b.level,
                    b.bytes,
                    b.data.describe()
                )
            })
            .collect();
        format!(
            "DM core IDs {:?}, scene-refresh={}; YCC→RGB coefficients {:?}, offsets {:?}, RGB→LMS coefficients {:?}; signal EOTF {} params {:?}, bits {}, color {}, chroma {}, range {}; source PQ {:?}, diagonal {}. Decoded extension facts UNAPPLIED: {:?}.",
            self.ids,
            self.scene_refresh,
            self.ycc_to_rgb,
            self.offsets,
            self.rgb_to_lms,
            self.eotf,
            self.eotf_parameters,
            self.signal_bits,
            self.color_space,
            self.chroma,
            self.full_range,
            self.source_pq,
            self.diagonal,
            blocks
        )
    }
}
