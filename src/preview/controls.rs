//! Shared toolbar/native-menu readiness. Actions retain normal Preview focus
//! dispatch and do not add a global automation path or implicit input clearance.
use super::*;
impl Preview {
    pub(super) fn automatic_dovi(&self) -> bool {
        self.display_mode == DisplayMode::Auto
            && self
                .precision
                .as_ref()
                .is_some_and(|frame| frame.dovi_reconstructed())
    }
    pub(super) fn sync_auto_native(&mut self, cx: &mut Context<Self>) {
        if self.display_mode == DisplayMode::Auto {
            // Request follows the accepted HDR source. The controller checks
            // display capability before activation and can react to screen moves.
            let requested = self.hdr_preference.unwrap_or_else(|| {
                // Experimental Linux output stays opt-in: Vulkan does not
                // report the display's live HDR mode or peak luminance.
                cfg!(target_os = "macos")
                    && self.presentation.is_some_and(Presentation::is_hdr_source)
            });
            if self.native.requested() != requested {
                self.native.toggle(cx);
            }
        }
    }
    pub(super) fn change_output(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loading || position >= self.outputs.len() {
            return;
        }
        self.stop();
        self.dovi_playback = false;
        self.output = position;
        self.seek(self.desired, window, cx);
    }
    pub(super) fn can_change_dovi_mode(&self) -> bool {
        !self.loading && !self.busy && self.owner_source.is_some()
    }
    pub(super) fn can_change_display_mode(&self) -> bool {
        !self.loading && !self.busy && self.precision.is_some() && !self.automatic_dovi()
    }
    pub(super) fn can_toggle_native_edr(&self) -> bool {
        cfg!(any(target_os = "macos", target_os = "linux"))
            && !self.loading
            && self.precision.is_some()
    }
    pub(super) fn toggle_native_edr(&mut self, cx: &mut Context<Self>) {
        if self.can_toggle_native_edr() {
            self.hdr_preference = Some(!self.native.requested());
            self.native.toggle(cx);
        }
    }
}
