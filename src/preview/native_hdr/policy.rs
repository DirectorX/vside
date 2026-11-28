//! Ownership/generation rules independent of AppKit or GPU resources.
pub(super) fn supports_mode(mode: crate::video::DisplayMode, playback: super::Playback) -> bool {
    use crate::video::DisplayMode;
    mode == DisplayMode::Auto
        || (mode == DisplayMode::DoviCore
            && matches!(
                playback,
                super::Playback::Paused | super::Playback::ExperimentalDovi
            ))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    pub epoch: u64,
    pub source: usize,
}
#[derive(Default)]
pub(super) struct Gate {
    source: Option<usize>,
    allowed: bool,
    epoch: u64,
    presented: Option<Ticket>,
    failed: Option<Ticket>,
}
impl Gate {
    pub(super) fn observe(&mut self, source: Option<usize>, allowed: bool) {
        if self.source != source || self.allowed != allowed {
            self.epoch = self.epoch.wrapping_add(1);
            self.presented = None;
            self.failed = None;
        }
        self.source = source;
        self.allowed = allowed;
    }
    pub(super) fn ticket(&self) -> Option<Ticket> {
        self.allowed.then_some(Ticket {
            epoch: self.epoch,
            source: self.source?,
        })
    }
    pub(super) fn accepts(&self, t: Ticket) -> bool {
        self.ticket() == Some(t) && self.failed != Some(t)
    }
    pub(super) fn present(&mut self, t: Ticket) -> bool {
        if !self.accepts(t) {
            return false;
        }
        self.presented = Some(t);
        true
    }
    pub(super) fn active(&self) -> bool {
        self.presented.is_some_and(|t| self.accepts(t))
    }
    /// Hide the visible result without invalidating prepared pixels. Layout
    /// can recover on the next paint without re-running HDR conversion.
    #[cfg(any(test, target_os = "linux"))]
    pub(super) fn unpresent(&mut self) -> bool {
        self.presented.take().is_some()
    }
    pub(super) fn fail(&mut self) {
        self.failed = self.ticket();
        self.presented = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_the_canvas_restores_fallback_without_discarding_preparation() {
        let mut gate = Gate::default();
        gate.observe(Some(1), true);
        let ticket = gate.ticket().unwrap();
        assert!(gate.present(ticket));
        assert!(gate.unpresent());
        assert!(!gate.unpresent());
        assert!(!gate.active());
        assert!(gate.accepts(ticket));
        assert!(gate.present(ticket));
    }
    #[test]
    fn dv_core_motion_requires_explicit_policy_and_never_diagnostic() {
        use super::super::Playback;
        use crate::video::DisplayMode;
        for playback in [
            Playback::Paused,
            Playback::Ordinary,
            Playback::ExperimentalDovi,
        ] {
            assert!(supports_mode(DisplayMode::Auto, playback));
            assert!(!supports_mode(DisplayMode::Diagnostic, playback));
            assert_eq!(
                supports_mode(DisplayMode::DoviCore, playback),
                playback != Playback::Ordinary
            );
        }
    }
    #[test]
    fn old_frames_pause_toggle_and_aba_results_never_activate_a_surface() {
        let mut g = Gate::default();
        g.observe(Some(10), true);
        let a = g.ticket().unwrap();
        g.observe(Some(20), true);
        let b = g.ticket().unwrap();
        assert!(!g.present(a));
        assert!(g.present(b));
        g.observe(Some(20), false);
        assert!(!g.active());
        assert!(!g.present(b));
        g.observe(Some(20), true);
        assert!(!g.present(b));
        let c = g.ticket().unwrap();
        assert!(g.present(c));
        g.observe(Some(10), true);
        assert!(!g.present(a));
        assert!(!g.active());
        let current = g.ticket().unwrap();
        assert!(g.present(current));
        g.fail();
        assert!(!g.active());
        assert!(!g.present(current));
        g.observe(Some(10), false);
        g.observe(Some(10), true);
        assert!(g.present(g.ticket().unwrap()));
    }
}
