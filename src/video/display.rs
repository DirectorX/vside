//! Deterministic SDR presentation, separate from retained source RGB.
//! Target is Display P3 or sRGB (D65, sRGB transfer), not native HDR/EDR.
use super::{ColorMetadata, ColorTag, DoviFidelity, SignalRange, VideoFrame};
use anyhow::Result;

mod fast;

// Native EDR uses the same strict source metadata policy.
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(crate) mod hdr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayMode {
    #[default]
    Auto,
    Diagnostic,
    /// Explicit user declaration: original progressive YUV10 and matching RPU.
    DoviCore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayTarget {
    DisplayP3,
    Srgb,
    Unverified,
}
impl DisplayTarget {
    pub fn platform() -> Self {
        if cfg!(target_os = "macos") {
            Self::DisplayP3
        } else if cfg!(any(target_os = "linux", target_os = "windows")) {
            // GPUI's ordinary SDR surfaces use sRGB, without an opt-in P3 window.
            Self::Srgb
        } else {
            Self::Unverified
        }
    }
    const fn name(self) -> &'static str {
        match self {
            Self::DisplayP3 => "Display P3",
            Self::Srgb => "sRGB",
            Self::Unverified => "unverified",
        }
    }
    pub(crate) const fn primaries(self) -> i64 {
        match self {
            Self::DisplayP3 => 12,
            Self::Srgb => 1,
            Self::Unverified => unreachable!(),
        }
    }
    fn luma(self) -> [f64; 3] {
        match self {
            Self::DisplayP3 => P3[1],
            Self::Srgb => REC709[1],
            Self::Unverified => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Diagnostic,
    Sdr,
    Pq,
    Hlg,
    DoviCore(DoviFidelity),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub mode: DisplayMode,
    encoding: Encoding,
    target: DisplayTarget,
    reason: Option<&'static str>,
}
impl Presentation {
    pub fn diagnostic(mode: DisplayMode, reason: &'static str) -> Self {
        Self {
            mode,
            encoding: Encoding::Diagnostic,
            target: DisplayTarget::Unverified,
            reason: Some(reason),
        }
    }
    pub(crate) fn is_diagnostic(self) -> bool {
        self.encoding == Encoding::Diagnostic
    }
    pub(crate) fn is_hdr_source(self) -> bool {
        matches!(
            self.encoding,
            Encoding::Pq | Encoding::Hlg | Encoding::DoviCore(_)
        )
    }
    pub fn badge(self, color: &ColorMetadata) -> &'static str {
        match self.encoding {
            Encoding::DoviCore(fidelity) => fidelity.badge(false),
            Encoding::Diagnostic => color.display_badge(),
            Encoding::Sdr if self.target == DisplayTarget::DisplayP3 => "SDR · Display P3",
            Encoding::Sdr => "SDR · sRGB",
            Encoding::Pq => "PQ → SDR",
            Encoding::Hlg => "HLG → SDR",
        }
    }
    pub fn describe(self, color: &ColorMetadata) -> String {
        let target = self.target.name();
        match self.encoding {
            Encoding::DoviCore(fidelity) => {
                let mut text =
                    format!("Dolby Vision core reconstruction · SDR {target} presentation");
                if let Some(warning) = fidelity.warning() {
                    text.push('\n');
                    text.push_str(warning);
                }
                text
            }
            Encoding::Diagnostic => {
                format!("{}\n{}", color.display_notice(), self.reason.unwrap_or(""))
            }
            Encoding::Sdr => format!(
                "SDR transform → {target} / sRGB transfer, 8-bit ordered dither. Video SDR tags use BT.1886 (ideal black, gamma 2.4)."
            ),
            Encoding::Pq => format!(
                "PQ → SDR {target} / sRGB transfer, 8-bit ordered dither. Absolute PQ luminance; 203-nit reference, analytic luminance shoulder, neutral-axis gamut compression. Not native HDR."
            ),
            Encoding::Hlg => format!(
                "HLG → SDR {target} / sRGB transfer, 8-bit ordered dither. BT.2100 inverse OETF + luminance OOTF; assumed 1000-nit display, gamma 1.2. 203-nit reference, analytic shoulder. Not native HDR."
            ),
        }
    }
}

pub struct PresentedFrame {
    pub rgba: Vec<u8>,
    pub presentation: Presentation,
}

type Matrix = [[f64; 3]; 3];
const REC709: Matrix = [
    [0.4123907992659595, 0.357584339383878, 0.1804807884018343],
    [0.2126390058715104, 0.715168678767756, 0.0721923153607337],
    [0.0193308187155918, 0.119194779794626, 0.9505321522496607],
];
const REC2020: Matrix = [
    [0.6369580483012914, 0.1446169035862083, 0.1688809751641721],
    [0.2627002120112671, 0.6779980715188708, 0.059301716469862],
    [0., 0.0280726930490874, 1.060985057710791],
];
const P3: Matrix = [
    [0.4865709486482162, 0.2656676931690931, 0.1982172852343625],
    [0.2289745640697488, 0.6917385218365064, 0.079286914093745],
    [0., 0.0451133818589026, 1.043944368900976],
];
const XYZ_TO_P3: Matrix = [
    [2.493496911941425, -0.931383617919124, -0.402710784450717],
    [-0.829488969561575, 1.762664060318346, 0.023624685841944],
    [0.035845830243785, -0.076172389268042, 0.956884524007687],
];
const XYZ_TO_SRGB: Matrix = [
    [3.2409699419045226, -1.537383177570094, -0.4986107602930034],
    [-0.9692436362808796, 1.8759675015077202, 0.0415550574071756],
    [0.0556300796969937, -0.2039769588889765, 1.0569715142428786],
];
const BAYER: [[u8; 8]; 8] = [
    [0, 48, 12, 60, 3, 51, 15, 63],
    [32, 16, 44, 28, 35, 19, 47, 31],
    [8, 56, 4, 52, 11, 59, 7, 55],
    [40, 24, 36, 20, 43, 27, 39, 23],
    [2, 50, 14, 62, 1, 49, 13, 61],
    [34, 18, 46, 30, 33, 17, 45, 29],
    [10, 58, 6, 54, 9, 57, 5, 53],
    [42, 26, 38, 22, 41, 25, 37, 21],
];

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn apply(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| dot(row, v))
}
fn conversion(source: Matrix, target: DisplayTarget) -> Matrix {
    let inverse = match target {
        DisplayTarget::DisplayP3 => XYZ_TO_P3,
        DisplayTarget::Srgb => XYZ_TO_SRGB,
        DisplayTarget::Unverified => unreachable!(),
    };
    inverse.map(|row| {
        std::array::from_fn(|column| {
            dot(
                row,
                [source[0][column], source[1][column], source[2][column]],
            )
        })
    })
}

/// ST 2084 EOTF, normalized code → cd/m², including the defined black floor.
pub(super) fn pq_eotf(code: f64) -> f64 {
    let p = code.clamp(0., 1.).powf(1. / (2523. / 32.));
    let numerator = (p - 3424. / 4096.).max(0.);
    10000. * (numerator / (2413. / 128. - 2392. / 128. * p)).powf(1. / (2610. / 16384.))
}
/// BT.2100 inverse HLG OETF, code → relative scene light.
fn hlg_scene(code: f64) -> f64 {
    const A: f64 = 0.17883277;
    const B: f64 = 0.28466892;
    const C: f64 = 0.55991073;
    let code = code.clamp(0., 1.);
    if code <= 0.5 {
        code * code / 3.
    } else {
        (((code - C) / A).exp() + B) / 12.
    }
}
fn srgb_decode(v: f64) -> f64 {
    if v.abs() <= 0.04045 {
        v / 12.92
    } else {
        v.signum() * ((v.abs() + 0.055) / 1.055).powf(2.4)
    }
}
fn srgb_encode(v: f64) -> f64 {
    let v = v.clamp(0., 1.);
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}
/// Reference-white-relative analytic shoulder. Identity through 0.5;
/// C1-continuous at the knee; maps reference white to 0.75 and infinity to 1.
/// This is a documented rendering intent, not BT.2390 or Dolby processing.
fn shoulder(nits: f64) -> f64 {
    let x = nits.max(0.) / 203.;
    if x <= 0.5 { x } else { 1. - 0.25 / x }
}
/// Compress toward a same-luminance neutral until all target channels fit.
/// Avoid independent channel clipping; not a perceptually uniform gamut mapper.
fn gamut(rgb: [f64; 3], luma: [f64; 3]) -> [f64; 3] {
    let y = dot(luma, rgb).clamp(0., 1.);
    let mut scale: f64 = 1.;
    for channel in rgb {
        let delta = channel - y;
        if delta > 0. {
            scale = scale.min((1. - y) / delta);
        } else if delta < 0. {
            scale = scale.min(-y / delta);
        }
    }
    rgb.map(|channel| (y + scale * (channel - y)).clamp(0., 1.))
}

struct Transform {
    presentation: Presentation,
    matrix: Matrix,
    luma: [f64; 3],
    transfer: i64,
}
fn plan(
    frame: &VideoFrame,
    mode: DisplayMode,
    target: DisplayTarget,
) -> std::result::Result<Transform, &'static str> {
    let color = &frame.color;
    if mode == DisplayMode::DoviCore || (mode == DisplayMode::Auto && frame.dovi_reconstructed()) {
        let Some(fidelity) = frame
            .dovi_fidelity()
            .filter(|_| target != DisplayTarget::Unverified && frame.non_finite_samples == 0)
        else {
            return Err(
                "DV core requires owned original-code reconstruction and a known output color space",
            );
        };
        return Ok(Transform {
            presentation: Presentation {
                mode,
                encoding: Encoding::DoviCore(fidelity),
                target,
                reason: None,
            },
            matrix: conversion(REC2020, target),
            luma: REC2020[1],
            transfer: 8,
        });
    }
    if frame.dovi_reconstructed() {
        return Err(
            "DV reconstruction cannot be reinterpreted as ordinary source RGB; reload original input",
        );
    }
    if mode == DisplayMode::Diagnostic {
        return Err("Diagnostic mode requested; no display transform");
    }
    if target == DisplayTarget::Unverified {
        return Err("No verified presentation color space on this platform");
    }
    if color.has_dolby_vision_metadata() {
        return Err("Dolby Vision metadata is not applied; no automatic base-layer assumption");
    }
    if frame.non_finite_samples != 0 {
        return Err("Non-finite samples; diagnostic sanitization only");
    }
    if color.matrix_assumed_709 {
        return Err("Source YUV matrix is assumed; supply explicit source metadata");
    }
    if color.range_kind() == SignalRange::Unknown || color.range_kind() == SignalRange::Conflict {
        return Err("Source range is unknown/conflicting; supply explicit source metadata");
    }
    let source = match color.primaries {
        ColorTag::Value(1) => REC709,
        ColorTag::Value(9) => REC2020,
        ColorTag::Value(12) => P3,
        _ => return Err("Source primaries are missing or unsupported"),
    };
    let (transfer, encoding) = match color.transfer {
        ColorTag::Value(16) => (16, Encoding::Pq),
        ColorTag::Value(18) => (18, Encoding::Hlg),
        ColorTag::Value(v @ (1 | 4 | 5 | 6 | 13 | 14 | 15)) => (v, Encoding::Sdr),
        ColorTag::Value(8) => return Err("Linear source luminance scale is unspecified"),
        _ => return Err("Source transfer is missing or unsupported"),
    };
    Ok(Transform {
        presentation: Presentation {
            mode,
            encoding,
            target,
            reason: None,
        },
        matrix: conversion(source, target),
        luma: source[1],
        transfer,
    })
}
impl Transform {
    fn pixel(&self, source: [f32; 3]) -> [f64; 3] {
        let rgb = source.map(|v| {
            let v = f64::from(v);
            match self.transfer {
                8 => v, // Typed DV reconstruction is already absolute linear cd/m².
                16 => pq_eotf(v),
                18 => hlg_scene(v),
                13 => srgb_decode(v),
                4 => v.signum() * v.abs().powf(2.2),
                5 => v.signum() * v.abs().powf(2.8),
                _ => v.signum() * v.abs().powf(2.4),
            }
        });
        self.finish(rgb, srgb_encode)
    }

    #[inline]
    fn finish(&self, mut rgb: [f64; 3], encode: impl Fn(f64) -> f64) -> [f64; 3] {
        if self.transfer == 18 {
            // BT.2100 reference display OOTF: gamma=1.2, peak=1000 cd/m².
            let gain = 1000. * dot(self.luma, rgb).max(0.).powf(0.2);
            rgb = rgb.map(|v| v * gain);
        }
        rgb = apply(self.matrix, rgb);
        if matches!(
            self.presentation.encoding,
            Encoding::Pq | Encoding::Hlg | Encoding::DoviCore(_)
        ) {
            let y = dot(self.presentation.target.luma(), rgb).max(0.);
            let scale = if y > 0. { shoulder(y) / y } else { 0. };
            rgb = rgb.map(|v| v * scale);
        }
        gamut(rgb, self.presentation.target.luma()).map(encode)
    }
}

pub fn present(
    frame: &VideoFrame,
    mode: DisplayMode,
    target: DisplayTarget,
) -> Result<PresentedFrame> {
    let transform = match plan(frame, mode, target) {
        Ok(transform) => transform,
        Err(reason) => {
            if mode == DisplayMode::DoviCore {
                anyhow::bail!("{reason}");
            }
            return Ok(PresentedFrame {
                rgba: frame.diagnostic_rgba8()?,
                presentation: Presentation::diagnostic(mode, reason),
            });
        }
    };
    let rgba = fast::render(frame, &transform)?;
    Ok(PresentedFrame {
        rgba,
        presentation: transform.presentation,
    })
}
/// Encode the current rendering intent, not original media samples. `None`
/// means the visible image is diagnostic and must remain untagged.
pub(crate) fn snapshot_frame(
    frame: &VideoFrame,
    mode: DisplayMode,
    native_headroom: Option<f64>,
) -> Result<Option<VideoFrame>> {
    use super::{SampleKind, SourceFamily, SourceFormat};
    let _permit = super::workers::budget().acquire(1);
    let mut rgb = Vec::new();
    let (transfer, target);
    if let Some(headroom) = native_headroom {
        #[cfg(any(test, target_os = "macos", target_os = "linux"))]
        {
            let transform = hdr::HdrTransform::for_mode(frame, mode, headroom)?;
            rgb.try_reserve_exact(frame.rgb().len())?;
            for &pixel in frame.rgb() {
                let mut encoded = [0.; 3];
                for (target, linear) in encoded.iter_mut().zip(transform.pixel(pixel)) {
                    // Same 203-nit reference as the native linear-P3 canvas.
                    // PQ is absolute; do not encode relative light as PQ codes.
                    let nits = linear * hdr::REFERENCE_WHITE;
                    anyhow::ensure!(
                        nits.is_finite() && (0. ..=10000.).contains(&nits),
                        "Rendered HDR exceeds PNG PQ luminance range"
                    );
                    let p = (nits / 10000.).powf(2610. / 16384.);
                    *target = ((3424. / 4096. + 2413. / 128. * p) / (1. + 2392. / 128. * p))
                        .powf(2523. / 32.) as f32;
                }
                rgb.push(encoded);
            }
            transfer = 16;
            target = DisplayTarget::DisplayP3;
        }
        #[cfg(not(any(test, target_os = "macos", target_os = "linux")))]
        anyhow::bail!("Native HDR snapshot unavailable on this platform (headroom {headroom})");
    } else {
        target = DisplayTarget::platform();
        let Ok(transform) = plan(frame, mode, target) else {
            return Ok(None);
        };
        rgb.try_reserve_exact(frame.rgb().len())?;
        rgb.extend(
            frame
                .rgb()
                .iter()
                .map(|&pixel| transform.pixel(pixel).map(|v| v as f32)),
        );
        transfer = 13;
    }
    let (width, height) = frame.dimensions();
    Ok(Some(VideoFrame::new(
        width,
        height,
        rgb,
        SourceFormat {
            family: SourceFamily::Rgb,
            sample: SampleKind::Integer,
            bits: 16,
            subsampling: (0, 0),
        },
        ColorMetadata {
            transfer: ColorTag::Value(transfer),
            primaries: ColorTag::Value(target.primaries()),
            matrix: ColorTag::Value(0),
            range: ColorTag::Value(1),
            ..Default::default()
        },
    )?))
}

#[cfg(test)]
mod tests;
