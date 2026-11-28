//! Display capability is not the same as currently available highlight headroom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayHeadroom {
    pub current: f64,
    pub potential: f64,
    pub reference: Option<f64>,
}
impl DisplayHeadroom {
    #[cfg(any(test, target_os = "macos", target_os = "linux"))]
    pub fn new(current: f64, potential: f64, reference: f64) -> Option<Self> {
        if [current, potential]
            .iter()
            .any(|v| !v.is_finite() || *v < 1.)
            || current > potential + 1e-6
        {
            return None;
        }
        Some(Self {
            current,
            potential,
            // macOS legitimately reports zero outside reference display modes.
            reference: (reference.is_finite() && reference >= 1.).then_some(reference),
        })
    }
    #[cfg(any(test, not(target_os = "linux")))]
    pub fn describe(self) -> String {
        let reference = self
            .reference
            .map(|v| format!("{v:.2}×"))
            .unwrap_or_else(|| "unavailable".into());
        format!(
            "Display EDR: current {:.2}×, potential {:.2}×, reference {}. {} Current preview remains SDR; native HDR is not active.",
            self.current,
            self.potential,
            reference,
            if self.potential > 1. {
                "HDR-capable display."
            } else {
                "No extended display headroom reported."
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capability_is_not_current_brightness_and_invalid_snapshots_are_rejected() {
        let h = DisplayHeadroom::new(1., 8., 4.).unwrap();
        assert!(h.describe().contains("HDR-capable"));
        assert!(h.describe().contains("native HDR is not active"));
        let uncalibrated = DisplayHeadroom::new(1., 16., 0.).unwrap();
        assert_eq!(uncalibrated.reference, None);
        assert!(uncalibrated.describe().contains("HDR-capable"));
        assert!(uncalibrated.describe().contains("reference unavailable"));
        for h in [
            (0., 8., 4.),
            (2., 1., 1.),
            (f64::NAN, 8., 4.),
            (1., f64::INFINITY, 4.),
        ] {
            assert!(DisplayHeadroom::new(h.0, h.1, h.2).is_none());
        }
    }
}
