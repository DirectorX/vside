//! Native EDR intent. Relative display light, not calibrated physical nits.
use super::*;

pub(crate) const REFERENCE_WHITE: f64 = 203.;

/// Layout shared with the Metal and WGSL uniform buffers (six float4 slots).
#[repr(C, align(16))]
#[derive(Clone, Copy)]
#[cfg_attr(target_os = "linux", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub(crate) struct HdrUniforms {
    pub dimensions_transfer: [u32; 4],
    pub matrix: [[f32; 4]; 3],
    pub luma: [f32; 4],
    pub display: [f32; 4],
}

pub(crate) struct HdrTransform {
    transform: Transform,
    headroom: f64,
}
impl HdrTransform {
    pub(crate) const LUT_INTERVALS: usize = 16384;
    /// Disposable GPU curves, never source quantization. HLG OOTF uses
    /// sqrt(scene luminance) coordinates to resolve the near-black region.
    pub(crate) fn lookup_tables() -> [Vec<f32>; 3] {
        let n = Self::LUT_INTERVALS as f64;
        [
            (0..=Self::LUT_INTERVALS)
                .map(|i| pq_eotf(i as f64 / n) as f32)
                .collect(),
            (0..=Self::LUT_INTERVALS)
                .map(|i| hlg_scene(i as f64 / n) as f32)
                .collect(),
            (0..=Self::LUT_INTERVALS)
                .map(|i| {
                    let x = i as f64 / n;
                    (1000. * (x * x).powf(0.2)) as f32
                })
                .collect(),
        ]
    }
    /// Auto accepts DV only through the typed, owned reconstruction origin.
    pub(crate) fn new(frame: &VideoFrame, headroom: f64) -> Result<Self> {
        Self::build(frame, DisplayMode::Auto, headroom)
    }
    pub(crate) fn for_mode(frame: &VideoFrame, mode: DisplayMode, headroom: f64) -> Result<Self> {
        if mode == DisplayMode::Auto {
            return Self::new(frame, headroom);
        }
        Self::build(frame, mode, headroom)
    }
    fn build(frame: &VideoFrame, mode: DisplayMode, headroom: f64) -> Result<Self> {
        anyhow::ensure!(
            matches!(mode, DisplayMode::Auto | DisplayMode::DoviCore),
            "Native EDR requires Auto or explicit DV core mode"
        );
        anyhow::ensure!(
            headroom.is_finite() && (1. ..=64.).contains(&headroom),
            "Invalid EDR headroom (expected 1–64)"
        );
        let transform = plan(frame, mode, DisplayTarget::DisplayP3).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            matches!(
                transform.presentation.encoding,
                Encoding::Pq | Encoding::Hlg | Encoding::DoviCore(_)
            ),
            "Native HDR requires tagged PQ/HLG or explicitly reconstructed DV core"
        );
        Ok(Self {
            transform,
            headroom,
        })
    }
    pub(crate) fn uniforms(&self, width: u32, height: u32) -> HdrUniforms {
        HdrUniforms {
            dimensions_transfer: [
                width,
                height,
                self.transform.transfer as u32,
                Self::LUT_INTERVALS as u32,
            ],
            matrix: self
                .transform
                .matrix
                .map(|r| [r[0] as f32, r[1] as f32, r[2] as f32, 0.]),
            luma: [
                self.transform.luma[0] as f32,
                self.transform.luma[1] as f32,
                self.transform.luma[2] as f32,
                0.,
            ],
            display: [self.headroom as f32, REFERENCE_WHITE as f32, 0., 0.],
        }
    }
    /// Independent analytic f64 oracle for GPU comparisons. No source writes.
    pub(crate) fn pixel(&self, source: [f32; 3]) -> [f64; 3] {
        let mut rgb = source.map(|v| {
            match self.transform.transfer {
                8 => f64::from(v), // Owned DV reconstruction: absolute linear nits.
                16 => pq_eotf(f64::from(v)),
                _ => hlg_scene(f64::from(v)),
            }
        });
        if self.transform.transfer == 18 {
            let gain = 1000. * dot(self.transform.luma, rgb).max(0.).powf(0.2);
            rgb = rgb.map(|v| v * gain);
        }
        rgb = apply(self.transform.matrix, rgb).map(|v| v / REFERENCE_WHITE);
        let y = dot(P3[1], rgb).max(0.);
        let scale = if y > 0. {
            edr_shoulder(y, self.headroom) / y
        } else {
            0.
        };
        // Reuse the SDR gamut oracle in normalized headroom coordinates.
        gamut(rgb.map(|v| v * scale / self.headroom), P3[1]).map(|v| v * self.headroom)
    }
}

fn edr_shoulder(relative_light: f64, headroom: f64) -> f64 {
    let x = relative_light.max(0.);
    if x <= headroom * 0.5 {
        x
    } else {
        headroom - 0.25 * headroom * headroom / x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{SampleKind, SourceFamily, SourceFormat};
    pub(crate) fn frame(
        transfer: i64,
        primaries: i64,
        rgb: Vec<[f32; 3]>,
        width: u32,
    ) -> VideoFrame {
        VideoFrame::new(
            width,
            (rgb.len() / width as usize) as u32,
            rgb,
            SourceFormat {
                family: SourceFamily::Rgb,
                sample: SampleKind::Float,
                bits: 32,
                subsampling: (0, 0),
            },
            ColorMetadata {
                transfer: ColorTag::Value(transfer),
                primaries: ColorTag::Value(primaries),
                range: ColorTag::Value(1),
                ..Default::default()
            },
        )
        .unwrap()
    }
    #[test]
    fn edr_curve_matches_sdr_at_one_and_is_bounded_monotone_at_all_headrooms() {
        for h in [1., 1.2, 2., 4., 8., 16., 64.] {
            let mut previous = 0.;
            for n in 0..10000 {
                let x = n as f64 / 100.;
                let y = edr_shoulder(x, h);
                assert!(y >= previous && y <= h && y.is_finite());
                previous = y;
                if h == 1. {
                    assert!((y - shoulder(x * REFERENCE_WHITE)).abs() < 1e-12);
                }
            }
            let knee = h * 0.5;
            assert!((edr_shoulder(knee - 1e-6, h) - edr_shoulder(knee + 1e-6, h)).abs() < 2.1e-6);
        }
    }
    #[test]
    fn pq_and_hlg_keep_highlights_above_sdr_white_without_reinterpreting_code_values() {
        let pq = frame(16, 9, vec![[0.5; 3]], 1);
        let h = HdrTransform::new(&pq, 16.).unwrap();
        for (code, nits) in [
            (0.508078421517399, 100.),
            (0.5806888810416109, 203.),
            (0.751827096247041, 1000.),
        ] {
            for v in h.pixel([code as f32; 3]) {
                assert!((v - nits / 203.).abs() < 0.00002);
            }
        }
        let hlg = frame(18, 9, vec![[0.75; 3]], 1);
        for v in HdrTransform::new(&hlg, 8.).unwrap().pixel([0.75; 3]) {
            assert!((v - 203.152145937 / 203.).abs() < 1e-6);
        }
        for headroom in [f64::NAN, 0., 0.9, 65.] {
            assert!(HdrTransform::new(&pq, headroom).is_err());
        }
        assert!(HdrTransform::new(&frame(13, 1, vec![[0.5; 3]], 1), 4.).is_err());
        let mut dv = frame(16, 9, vec![[0.5; 3]], 1);
        dv.color.dolby_vision_present = true;
        assert!(HdrTransform::new(&dv, 4.).is_err());
        dv.color.dolby_vision_present = false;
        dv.color.matrix = ColorTag::Value(15);
        assert!(HdrTransform::new(&dv, 4.).is_err());
    }
    #[test]
    fn gpu_curve_tables_track_analytic_intent_without_quantizing_source() {
        let [pq, hlg, gain] = HdrTransform::lookup_tables();
        let n = HdrTransform::LUT_INTERVALS;
        for table in [&pq, &hlg, &gain] {
            assert_eq!(table.len(), n + 1);
            assert!(table.iter().all(|v| v.is_finite()));
            assert!(table.windows(2).all(|w| w[0] <= w[1]));
        }
        let lookup = |table: &[f32], v: f64| {
            let x = v.clamp(0., 1.) * n as f64;
            let i = (x as usize).min(n - 1);
            let t = x - i as f64;
            f64::from(table[i]) * (1. - t) + f64::from(table[i + 1]) * t
        };
        for i in 0..100001 {
            let x = i as f64 / 100000.;
            assert!((lookup(&pq, x) - pq_eotf(x)).abs() < 0.02);
            assert!((lookup(&hlg, x) - hlg_scene(x)).abs() < 2e-7);
            let y = x * x;
            let error = y * (lookup(&gain, x) - 1000. * y.powf(0.2)).abs() / REFERENCE_WHITE;
            assert!(error < 1e-5, "HLG near-black light error: {error}");
        }
        assert_eq!((pq[0], hlg[0], gain[0]), (0., 0., 0.));
    }
    #[test]
    fn shader_constants_have_explicit_layout_and_reference_scale() {
        assert_eq!(std::mem::size_of::<HdrUniforms>(), 96);
        assert_eq!(std::mem::align_of::<HdrUniforms>(), 16);
        assert_eq!(std::mem::offset_of!(HdrUniforms, matrix), 16);
        assert_eq!(std::mem::offset_of!(HdrUniforms, luma), 64);
        assert_eq!(std::mem::offset_of!(HdrUniforms, display), 80);
        let f = frame(16, 9, vec![[0.5; 3]], 1);
        let p = HdrTransform::new(&f, 4.).unwrap().uniforms(1, 1);
        assert_eq!(
            p.dimensions_transfer,
            [1, 1, 16, HdrTransform::LUT_INTERVALS as u32]
        );
        assert_eq!(p.display, [4., 203., 0., 0.]);
    }
}
