//! P5/P8, canonical P7 MEL and explicit paired P7 FEL composition.
//! This is source reconstruction, NOT Dolby display management.
//! Caller explicitly declares original, progressive YUV10 + matching RPU.
//! Input codes remain immutable; no generic YCbCr/RGB conversion precedes RPU.
use super::{
    DoviFidelity, Inspection,
    body::Dm,
    mapping::{Mapping, Piece},
};
use crate::video::{ColorMetadata, ColorTag, SampleKind, SourceFamily, SourceFormat, VideoFrame};
use anyhow::{Context, Result, bail, ensure};
use std::sync::Arc;
mod composition;
mod render;
#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(crate) struct OriginalCodes {
    width: u32,
    height: u32,
    planes: [Box<[u16]>; 3],
    pub source: SourceFormat,
    pub color: ColorMetadata,
    chroma_location: u8,
    pub output: i32,
    pub number: usize,
    enhancement: Option<Arc<OriginalCodes>>,
}
impl OriginalCodes {
    pub(crate) fn new(
        width: u32,
        height: u32,
        planes: [Vec<u16>; 3],
        source: SourceFormat,
        color: ColorMetadata,
        chroma_location: u8,
        binding: (i32, usize),
    ) -> Result<Self> {
        Self::check_size(width, height, &source)?;
        ensure!(
            chroma_location <= 5,
            "DV core requires a known chroma location"
        );
        let count = VideoFrame::pixel_count(width, height)?;
        let cw = width.div_ceil(1 << source.subsampling.0) as usize;
        let ch = height.div_ceil(1 << source.subsampling.1) as usize;
        ensure!(
            planes[0].len() == count && planes[1].len() == cw * ch && planes[2].len() == cw * ch,
            "Invalid original DV plane lengths"
        );
        // The limit is all ones, so the combined bits exceed it exactly when
        // some code does. Unlike an early exit, this vectorizes.
        ensure!(
            planes.iter().flatten().fold(0, |bits, v| bits | v) <= 1023,
            "DV core input contains non-10-bit codes"
        );
        Ok(Self {
            width,
            height,
            planes: planes.map(Vec::into_boxed_slice),
            source,
            color,
            chroma_location,
            output: binding.0,
            number: binding.1,
            enhancement: None,
        })
    }
    pub(crate) fn check_size(width: u32, height: u32, source: &SourceFormat) -> Result<usize> {
        ensure!(
            source.family == SourceFamily::Yuv
                && source.sample == SampleKind::Integer
                && source.bits == 10
                && source.subsampling.0 <= 1
                && source.subsampling.1 <= 1,
            "DV core requires original integer YUV10 (4:4:4, 4:2:2 or 4:2:0)"
        );
        ensure!(
            source.subsampling != (0, 1),
            "DV core does not support 4:4:0"
        );
        let count = VideoFrame::pixel_count(width, height)?;
        let cw = width.div_ceil(1 << source.subsampling.0) as usize;
        let ch = height.div_ceil(1 << source.subsampling.1) as usize;
        let bytes = count
            .checked_mul(18)
            .and_then(|n| cw.checked_mul(ch)?.checked_mul(4)?.checked_add(n))
            .context("DV frame dimensions overflow")?;
        ensure!(
            bytes <= 512 * 1024 * 1024,
            "Frame exceeds combined 512 MiB original/reconstructed/diagnostic limit"
        );
        Ok(count)
    }
    fn signal_row<'a>(&self, planes: &'a [Box<[u16]>; 3], y: usize) -> SignalRow<'a> {
        let (sw, sh) = self.source.subsampling;
        let width = self.width as usize;
        let cw = width.div_ceil(1 << sw);
        let ch = (self.height as usize).div_ceil(1 << sh);
        // Offsets in half-luma pixels. Interpolation phases are exact dyadics.
        let (ox, oy) =
            [(0, 1), (1, 1), (0, 0), (1, 0), (0, 2), (1, 2)][usize::from(self.chroma_location)];
        let (iy, dy) = if sh == 0 {
            (y, 0.)
        } else {
            chroma_coord(y, oy, ch)
        };
        let chroma = |p: usize, row: usize| &planes[p][row * cw..(row + 1) * cw];
        let next = (iy + 1).min(ch - 1);
        SignalRow {
            luma: &planes[0][y * width..(y + 1) * width],
            top: [chroma(1, iy), chroma(2, iy)],
            bottom: [chroma(1, next), chroma(2, next)],
            dy,
            half_width: sw != 0,
            ox,
        }
    }

    #[cfg(test)]
    fn code(&self, x: usize, y: usize) -> [f64; 3] {
        self.sample_planes(&self.planes, x, y)
    }
    #[cfg(test)]
    fn sample_planes(&self, planes: &[Box<[u16]>; 3], x: usize, y: usize) -> [f64; 3] {
        let (sw, sh) = self.source.subsampling;
        let cw = self.width.div_ceil(1 << sw) as usize;
        let ch = self.height.div_ceil(1 << sh) as usize;
        // Chroma locations 0..5: left, center, top-left, top, bottom-left,
        // bottom. Offsets measured in luma sample coordinates, progressive only.
        let (ox, oy) = match self.chroma_location {
            0 => (0., 0.5),
            1 => (0.5, 0.5),
            2 => (0., 0.),
            3 => (0.5, 0.),
            4 => (0., 1.),
            _ => (0.5, 1.),
        };
        let fx = ((x as f64 - if sw == 0 { 0. } else { ox }) / f64::from(1u32 << sw))
            .clamp(0., (cw - 1) as f64);
        let fy = ((y as f64 - if sh == 0 { 0. } else { oy }) / f64::from(1u32 << sh))
            .clamp(0., (ch - 1) as f64);
        let ix = fx.floor() as usize;
        let iy = fy.floor() as usize;
        let dx = fx - ix as f64;
        let dy = fy - iy as f64;
        let sample = |p: usize| {
            let a = |x, y| f64::from(planes[p][y * cw + x]);
            let top = a(ix, iy) * (1. - dx) + a((ix + 1).min(cw - 1), iy) * dx;
            let bottom = a(ix, (iy + 1).min(ch - 1)) * (1. - dx)
                + a((ix + 1).min(cw - 1), (iy + 1).min(ch - 1)) * dx;
            top * (1. - dy) + bottom * dy
        };
        [
            f64::from(planes[0][y * self.width as usize + x]),
            sample(1),
            sample(2),
        ]
    }
    pub(crate) fn reconstruct(self: Arc<Self>) -> Result<VideoFrame> {
        let inspection = self.color.dolby_vision_rpu();
        if let Some(reason) = inspection.core_rejection() {
            bail!("DV core requires a complete supported RPU on this exact frame: {reason}");
        }
        let Inspection::Header {
            header,
            body: Ok(body),
            ..
        } = inspection
        else {
            bail!("DV core requires a complete supported RPU on this exact frame");
        };
        let mapping = body
            .mapping
            .as_ref()
            .context("Previous DV mapping unresolved; no cross-frame reuse")?;
        ensure!(
            ((matches!(header.profile_hint, 5 | 8)
                && !header.residual_enabled
                && !mapping.canonical_mel)
                || (header.profile_hint == 7 && header.residual_enabled))
                && !header.chroma_filter
                && !header.spatial_filter
                && header.normalized == 1,
            "Unsupported DV core sequence/filter/normalization contract: profile hint P{}, residual={}, chroma-filter={}, spatial-filter={}, normalized={}",
            header.profile_hint,
            header.residual_enabled,
            header.chroma_filter,
            header.spatial_filter,
            header.normalized
        );
        let dm = body
            .dm
            .as_ref()
            .context("DV color metadata missing; no inherited matrix assumed")?;
        if let Some(issue) = dm.core_extension_issue() {
            bail!(
                "Unsupported DV extension or display-management version ({issue}); decoded facts do not grant reconstruction clearance"
            );
        }
        ensure!(
            dm.ids[0] == dm.ids[1]
                && dm.eotf == 65535
                && dm.eotf_parameters == [0; 3]
                && dm.signal_bits == 12
                && matches!(dm.color_space,0|2) // Matrix-defined YCbCr/IPT core signals.
                && dm.chroma == 0
                && dm.full_range == 1,
            "Unsupported DV core color/signal contract: IDs {:?}, EOTF {} params {:?}, bits {}, color {}, chroma {}, range {}",
            dm.ids,
            dm.eotf,
            dm.eotf_parameters,
            dm.signal_bits,
            dm.color_space,
            dm.chroma,
            dm.full_range
        );
        ensure!(
            self.enhancement.is_none() || header.profile_hint == 7,
            "Enhancement planes supplied for a non-P7 core"
        );
        if self.enhancement.is_some() && mapping.nlq.is_some() {
            ensure!(
                self.color.transfer == ColorTag::Value(16),
                "Paired FEL requires explicit PQ BL transfer; BT.1886/unknown conversion is unsupported"
            );
            ensure!(
                !header.full_range && dm.color_space == 0,
                "Paired FEL requires the supported YCbCr P7 signal contract"
            );
            composition::check_signal(&self, mapping)?;
        }
        let transform = Transform::new(dm)?;
        let count = Self::check_size(self.width, self.height, &self.source)?;
        let pixels = render::render(&self, mapping, &transform, count)?;
        let color = ColorMetadata {
            transfer: ColorTag::Value(8),
            primaries: ColorTag::Value(9),
            matrix: ColorTag::Value(0),
            range: ColorTag::Value(1),
            ..Default::default()
        };
        // `render` composes the residual exactly when planes are attached. Without
        // them the result is complete only if no residual could change it.
        let missing = self.enhancement.is_none()
            && mapping
                .nlq
                .is_some_and(|nlq| nlq.into_iter().any(|n| n.contributes()));
        let fidelity = if missing {
            DoviFidelity::MissingEnhancement
        } else {
            DoviFidelity::Complete
        };
        VideoFrame::from_dovi(self.width, self.height, pixels, color, self, fidelity)
    }
}
struct SignalRow<'a> {
    luma: &'a [u16],
    top: [&'a [u16]; 2],
    bottom: [&'a [u16]; 2],
    dy: f64,
    half_width: bool,
    ox: usize,
}

fn chroma_coord(luma: usize, offset: usize, extent: usize) -> (usize, f64) {
    let quarter = (2 * luma).saturating_sub(offset).min(4 * (extent - 1));
    (quarter / 4, (quarter % 4) as f64 * 0.25)
}

impl SignalRow<'_> {
    fn sample(&self, x: usize) -> [f64; 3] {
        let luma = f64::from(self.luma[x]);
        if !self.half_width && self.dy == 0. {
            return [luma, f64::from(self.top[0][x]), f64::from(self.top[1][x])];
        }
        let extent = self.top[0].len();
        let (ix, dx) = if self.half_width {
            chroma_coord(x, self.ox, extent)
        } else {
            (x, 0.)
        };
        let next = (ix + 1).min(extent - 1);
        let chroma = |p: usize| {
            let top = f64::from(self.top[p][ix]) * (1. - dx) + f64::from(self.top[p][next]) * dx;
            let bottom =
                f64::from(self.bottom[p][ix]) * (1. - dx) + f64::from(self.bottom[p][next]) * dx;
            top * (1. - self.dy) + bottom * self.dy
        };
        [luma, chroma(0), chroma(1)]
    }
}

fn reshape(mapping: &Mapping, input: [f64; 3]) -> [f64; 3] {
    // Clamp ALL original components before evaluating ANY channel. MMR reads
    // original clamped components, never already-reshaped output channels.
    let signal = std::array::from_fn::<_, 3, _>(|c| {
        input[c].clamp(
            f64::from(mapping.curves[c].pivots[0]) / 1024.,
            f64::from(*mapping.curves[c].pivots.last().unwrap()) / 1024.,
        )
    });
    let divisor = (1u64 << mapping.denominator) as f64;
    std::array::from_fn(|c| {
        let curve = &mapping.curves[c];
        let piece = curve.pivots[1..curve.pivots.len() - 1]
            .partition_point(|p| signal[c] >= f64::from(*p) / 1024.);
        let value = match &curve.pieces[piece] {
            Piece::Polynomial(k) => {
                (k[2] as f64 * signal[c] + k[1] as f64) * signal[c] + k[0] as f64
            }
            Piece::Mmr {
                constant,
                coefficients,
            } => {
                let [x, y, z] = signal;
                let basis = [x, y, z, x * y, x * z, y * z, x * y * z];
                let mut power = basis;
                let mut total = *constant as f64;
                for row in coefficients {
                    total += row
                        .iter()
                        .zip(power)
                        .map(|(k, s)| *k as f64 * s)
                        .sum::<f64>();
                    power = std::array::from_fn(|i| power[i] * basis[i]);
                }
                total
            }
        };
        (value / divisor).clamp(0., 1.)
    })
}
type Matrix = [[f64; 3]; 3];
// Written out: the iterator form is slow in builds without LTO.
#[inline]
fn apply(m: Matrix, [x, y, z]: [f64; 3]) -> [f64; 3] {
    let row = |r: [f64; 3]| r[0] * x + r[1] * y + r[2] * z;
    [row(m[0]), row(m[1]), row(m[2])]
}
fn inverse(m: Matrix) -> Result<Matrix> {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    let adj = [
        [e * i - f * h, c * h - b * i, b * f - c * e],
        [f * g - d * i, a * i - c * g, c * d - a * f],
        [d * h - e * g, b * g - a * h, a * e - b * d],
    ];
    let determinant = a * adj[0][0] + b * adj[1][0] + c * adj[2][0];
    ensure!(
        determinant.is_finite() && determinant.abs() > 1e-10,
        "Singular DV color matrix"
    );
    Ok(adj.map(|r| r.map(|v| v / determinant)))
}
struct Transform {
    nonlinear: Matrix,
    offset: [f64; 3],
    linear: Matrix,
}
impl Transform {
    fn new(dm: &Dm) -> Result<Self> {
        let nonlinear = std::array::from_fn(|r| {
            std::array::from_fn(|c| f64::from(dm.ycc_to_rgb[r * 3 + c]) / 8192.)
        });
        inverse(nonlinear)?;
        let rgb_to_lms = std::array::from_fn(|r| {
            std::array::from_fn(|c| f64::from(dm.rgb_to_lms[r * 3 + c]) / 16384.)
        });
        inverse(rgb_to_lms)?;
        // BT.2020-referred HPE LMS→RGB numerical reference, cross-checked
        // with libplacebo. Do NOT invert the quantized per-frame P8 matrix:
        // that would cancel metadata quantization and alter P5/P8 color math.
        let lms_to_rgb = [
            [3.06441879, -2.16597676, 0.10155818],
            [-0.65612108, 1.78554118, -0.12943749],
            [0.01736321, -0.04725154, 1.03004253],
        ];
        let linear = std::array::from_fn(|r| {
            std::array::from_fn(|c| (0..3).map(|k| lms_to_rgb[r][k] * rgb_to_lms[k][c]).sum())
        });
        Ok(Self {
            nonlinear,
            offset: dm.offsets.map(|v| f64::from(v) / 268435456.),
            linear,
        })
    }
    #[cfg(test)]
    fn pixel(&self, shaped: [f64; 3]) -> [f64; 3] {
        self.pixel_with_pq(shaped, crate::video::display::pq_eotf)
    }

    fn pixel_with_pq(&self, shaped: [f64; 3], pq: impl FnMut(f64) -> f64) -> [f64; 3] {
        let code = apply(
            self.nonlinear,
            std::array::from_fn(|c| shaped[c] - self.offset[c]),
        );
        apply(self.linear, code.map(pq))
    }
}
