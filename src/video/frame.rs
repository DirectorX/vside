use super::dolby_vision::{DoviFidelity, reconstruct::OriginalCodes};
use super::{ColorMetadata, SourceFormat};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

mod diagnostic;
mod snapshot;
pub(crate) use snapshot::save_raster_snapshot;

/// Normally full-range float RGB in source transfer/primaries after matrix/range
/// conversion only; no implicit linearization or calibrated display light.
/// Explicit DV-core construction instead owns separate linear BT.2020 cd/m²
/// reconstruction plus immutable original integer planes/metadata. Typed origin
/// permits Auto/DV presentation but prevents unprocessed source export of that
/// viewing copy. Native EDR retains matching source/mode ownership.
/// Excursions, negative values and non-finite samples remain in this buffer.
/// Alpha is deliberately not invented as source data; the diagnostic view is opaque.
/// Preview overrides keep original declarations separately. Matrix/range-derived
/// RGB is a viewing representation and cannot be exported as unprocessed source.
#[derive(Debug)]
pub struct VideoFrame {
    width: u32,
    height: u32,
    rgb: Box<[[f32; 3]]>,
    pub source: SourceFormat,
    pub color: ColorMetadata,
    pub non_finite_samples: usize,
    /// Kept together: a reconstruction cannot exist without its fidelity.
    original_dovi: Option<(Arc<OriginalCodes>, DoviFidelity)>,
    original_color: Option<ColorMetadata>,
    overrides: super::ColorOverrides,
}

/// Narrow per-chunk counters let this full-frame scan vectorize.
fn count_non_finite(samples: &[f32]) -> usize {
    samples
        .chunks(4096)
        .map(|chunk| {
            chunk
                .iter()
                .map(|sample| u32::from(!sample.is_finite()))
                .sum::<u32>() as usize
        })
        .sum()
}
impl VideoFrame {
    /// Budget covers retained float RGB plus its separate 8-bit diagnostic view,
    /// not VapourSynth caches, GPUI uploads, or multiple in-flight sessions.
    pub fn pixel_count(width: u32, height: u32) -> Result<usize> {
        ensure!(width > 0 && height > 0, "Invalid video frame dimensions");
        let count = (width as usize)
            .checked_mul(height as usize)
            .context("Frame dimensions overflow")?;
        let bytes = count.checked_mul(16).context("Frame dimensions overflow")?;
        ensure!(
            bytes <= 512 * 1024 * 1024,
            "Frame exceeds 512 MiB float/diagnostic preview limit"
        );
        Ok(count)
    }

    pub fn new(
        width: u32,
        height: u32,
        rgb: Vec<[f32; 3]>,
        source: SourceFormat,
        color: ColorMetadata,
    ) -> Result<Self> {
        ensure!(
            rgb.len() == Self::pixel_count(width, height)?,
            "Invalid float RGB buffer length"
        );
        let non_finite_samples = count_non_finite(rgb.as_flattened());
        Ok(Self {
            width,
            height,
            rgb: rgb.into_boxed_slice(),
            source,
            color,
            non_finite_samples,
            original_dovi: None,
            original_color: None,
            overrides: super::ColorOverrides::default(),
        })
    }

    pub(crate) fn new_interpreted(
        width: u32,
        height: u32,
        rgb: Vec<[f32; 3]>,
        source: SourceFormat,
        color: ColorMetadata,
        original: ColorMetadata,
        overrides: super::ColorOverrides,
    ) -> Result<Self> {
        overrides.apply(&original)?;
        ensure!(
            overrides.is_default() || !original.has_dolby_vision_metadata(),
            "Color overrides cannot reinterpret Dolby Vision"
        );
        let mut frame = Self::new(width, height, rgb, source, color)?;
        if !overrides.is_default() {
            frame.original_color = Some(original);
        }
        frame.overrides = overrides;
        Ok(frame)
    }
    pub(crate) fn source_color(&self) -> &ColorMetadata {
        self.original_color.as_ref().unwrap_or(&self.color)
    }
    pub(crate) fn color_overrides(&self) -> super::ColorOverrides {
        self.overrides
    }
    pub(crate) fn source_export_available(&self) -> bool {
        // Constant-luminance/derived/ICtCp conversions can depend on transfer
        // or primaries too. Only fixed-coefficient YUV matrices are safe for
        // tag-only source export; unknown/dependent models stay conservative.
        let dependent_yuv = self.source.family == super::SourceFamily::Yuv
            && !matches!(
                self.source_color().matrix,
                super::ColorTag::Value(1 | 4 | 5 | 6 | 7 | 8 | 9)
            );
        !self.dovi_reconstructed()
            && !self.overrides.changes_samples()
            && (self.overrides.is_default() || !dependent_yuv)
    }

    pub(super) fn from_dovi(
        width: u32,
        height: u32,
        rgb: Vec<[f32; 3]>,
        color: ColorMetadata,
        original: Arc<OriginalCodes>,
        fidelity: DoviFidelity,
    ) -> Result<Self> {
        ensure!(
            rgb.len() == Self::pixel_count(width, height)?,
            "Invalid float RGB buffer length"
        );
        // Reconstruction fails on any non-finite pixel, so do not scan again.
        debug_assert_eq!(count_non_finite(rgb.as_flattened()), 0);
        Ok(Self {
            width,
            height,
            rgb: rgb.into_boxed_slice(),
            source: original.source.clone(),
            color,
            non_finite_samples: 0,
            original_dovi: Some((original, fidelity)),
            original_color: None,
            overrides: super::ColorOverrides::default(),
        })
    }
    pub(crate) fn dovi_reconstructed(&self) -> bool {
        self.original_dovi.is_some()
    }
    pub(crate) fn dovi_fidelity(&self) -> Option<DoviFidelity> {
        self.original_dovi.as_ref().map(|(_, fidelity)| *fidelity)
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    pub fn rgb(&self) -> &[[f32; 3]] {
        &self.rgb
    }

    /// Legacy presentation only: no EOTF, gamut transform, tone mapping or
    /// dithering. Clamp/quantize a disposable copy, never the retained floats.
    /// NaN maps to zero; infinities saturate. This is not an accurate HDR view.
    pub fn diagnostic_rgba8(&self) -> Result<Vec<u8>> {
        ensure!(
            !self.dovi_reconstructed(),
            "Original DV YUV/IPT codes have no unprocessed RGB diagnostic PNG; refusing mapped export"
        );
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(self.rgb.len() * 4)
            .context("Allocating diagnostic preview")?;
        rgba.resize(self.rgb.len() * 4, 0);
        diagnostic::pack(self.rgb(), &mut rgba);
        Ok(rgba)
    }

    pub fn describe(&self) -> String {
        if let Some((original, fidelity)) = &self.original_dovi {
            return format!(
                "Dolby Vision · {} · Output {}, frame {}\nRetained: original integer planes; viewing copy: float32 linear BT.2020 cd/m².\nSource metadata:\n{}",
                fidelity.summary(),
                original.output,
                original.number,
                original.color.describe_as(Some(*fidelity))
            );
        }
        let interpretation = if self.overrides.is_default() {
            String::new()
        } else {
            format!(
                "Preview overrides: {:?}\nOriginal metadata:\n{}\nEffective preview metadata:\n",
                self.overrides,
                self.source_color().describe()
            )
        };
        format!(
            "{interpretation}Retained: full-range float32 RGB, source transfer/primaries (no transfer/gamut conversion)\nSource: {:?}, {}-bit {:?}, chroma log2 {:?}\n{}\nNon-finite source RGB samples: {}\n",
            self.source.family,
            self.source.bits,
            self.source.sample,
            self.source.subsampling,
            self.color.describe(),
            self.non_finite_samples
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{ColorTag, SampleKind, SourceFamily};

    fn source(bits: u8) -> SourceFormat {
        SourceFormat {
            family: SourceFamily::Rgb,
            sample: SampleKind::Integer,
            bits,
            subsampling: (0, 0),
        }
    }

    #[test]
    fn integer_ramps_keep_precision_before_the_diagnostic_copy() {
        for bits in [10, 12, 16] {
            let count = 1_usize << bits;
            let rgb = (0..count)
                .map(|n| [n as f32 / (count - 1) as f32; 3])
                .collect();
            let frame =
                VideoFrame::new(count as u32, 1, rgb, source(bits), ColorMetadata::default())
                    .unwrap();
            assert_eq!(
                frame
                    .rgb()
                    .windows(2)
                    .filter(|pair| pair[0][0] != pair[1][0])
                    .count(),
                count - 1
            );
            let rgba = frame.diagnostic_rgba8().unwrap();
            let levels: std::collections::HashSet<_> = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[0])
                .collect();
            assert_eq!(levels.len(), 256);
            assert_eq!(frame.rgb()[1][0], 1. / (count - 1) as f32);
        }
    }

    #[test]
    fn float_excursions_and_nonfinite_values_are_preserved_not_sent_to_display() {
        let rgb = vec![
            [-0.25, 1.5, f32::NAN],
            [f32::INFINITY, f32::NEG_INFINITY, 0.5],
        ];
        let frame = VideoFrame::new(
            2,
            1,
            rgb,
            SourceFormat {
                sample: SampleKind::Float,
                ..source(32)
            },
            ColorMetadata {
                transfer: ColorTag::Value(18),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(frame.rgb()[0][0], -0.25);
        assert_eq!(frame.rgb()[0][1], 1.5);
        assert!(frame.rgb()[0][2].is_nan());
        assert_eq!(frame.non_finite_samples, 3);
        assert_eq!(
            frame.diagnostic_rgba8().unwrap(),
            [0, 255, 0, 255, 255, 0, 128, 255]
        );
        assert!(frame.describe().contains("HLG"));
    }

    #[test]
    fn dimensions_lengths_and_combined_frame_budget_are_checked() {
        assert!(VideoFrame::pixel_count(0, 2).is_err());
        assert!(VideoFrame::pixel_count(u32::MAX, u32::MAX).is_err());
        assert!(VideoFrame::pixel_count(7680, 4320).is_ok());
        assert!(VideoFrame::pixel_count(16384, 16384).is_err());
        assert!(VideoFrame::new(2, 2, vec![[0.; 3]], source(8), ColorMetadata::default()).is_err());
    }

    #[test]
    fn non_finite_count_covers_every_chunk_and_the_tail() {
        let mut samples = vec![f32::MAX; 4096 * 2 + 5];
        assert_eq!(count_non_finite(&samples), 0);
        for (i, value) in [
            (0, f32::NAN),
            (4095, f32::INFINITY),
            (4096, f32::NEG_INFINITY),
            (4096 * 2 + 4, -f32::NAN),
        ] {
            samples[i] = value;
        }
        assert_eq!(count_non_finite(&samples), 4);
        assert_eq!(count_non_finite(&vec![f32::NAN; 10_000]), 10_000);
        assert_eq!(count_non_finite(&[]), 0);
    }
}
