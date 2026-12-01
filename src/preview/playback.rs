//! Playback cadence/readiness. Auto DV uses normal Play; legacy forced-core
//! actions retain their scoped permission for internal compatibility.
//! Existing timer coalescing and joined CPU/native preparation bound work.
use super::*;
use std::time::Instant;
#[cfg(test)]
mod tests;
/// Clip-time frame selection only, not performance telemetry. Preserve the
/// rational clip rate (including 30000/1001), bounded like the existing timer.
pub(super) struct Clock {
    pub(super) started: Instant,
    first: usize,
    numerator: u64,
    denominator: u64,
}
impl Clock {
    pub(super) fn new(first: usize, info: &OutputInfo) -> Self {
        let (numerator, denominator) = if info.fps_den == 0 {
            (24, 1)
        } else if info.fps_num < info.fps_den {
            (1, 1)
        } else if u128::from(info.fps_num) > u128::from(info.fps_den) * 240 {
            (240, 1)
        } else {
            (info.fps_num, info.fps_den)
        };
        Self {
            started: Instant::now(),
            first,
            numerator,
            denominator,
        }
    }
    pub(super) fn target(&self, current: usize, last: usize) -> Option<usize> {
        self.target_after(current, last, self.started.elapsed())
    }
    pub(super) fn target_after(
        &self,
        current: usize,
        last: usize,
        elapsed: Duration,
    ) -> Option<usize> {
        let due = elapsed
            .as_nanos()
            .checked_mul(u128::from(self.numerator))
            .map(|n| n / (u128::from(self.denominator) * 1_000_000_000))
            .unwrap_or(u128::MAX);
        let target = self
            .first
            .saturating_add(usize::try_from(due).unwrap_or(usize::MAX))
            .min(last);
        (target > current).then_some(target)
    }
}
impl Preview {
    pub(super) fn seek_from_user(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.seek(number, window, cx);
        if self.playing && self.playback_catch_up {
            self.playback_clock = self.info().map(|info| Clock::new(self.desired, info));
        }
    }
    pub(super) fn can_toggle_catch_up(&self) -> bool {
        !self.loading && self.info().is_some()
    }
    pub(super) fn toggle_catch_up(&mut self, cx: &mut Context<Self>) {
        if !self.can_toggle_catch_up() {
            return;
        }
        self.stop();
        self.playback_catch_up = !self.playback_catch_up;
        cx.notify();
    }
    pub(super) fn can_toggle_dovi_playback(&self) -> bool {
        self.dovi_playback
            || (!self.loading
                && !self.busy
                && !self.refresh_failed
                && !self.is_stale()
                && self.error.is_none()
                && self.display_mode == DisplayMode::DoviCore
                && self.frame_matches_output()
                && self.shown == Some(self.desired)
                && self
                    .precision
                    .as_ref()
                    .is_some_and(|p| p.dovi_reconstructed()))
    }
    pub(super) fn toggle_dovi_playback(&mut self, cx: &mut Context<Self>) {
        if !self.can_toggle_dovi_playback() {
            return;
        }
        self.dovi_playback = !self.dovi_playback;
        if !self.dovi_playback {
            self.stop();
        }
        cx.notify();
    }
    pub(super) fn can_play(&self) -> bool {
        if self.playing {
            return true;
        } // Pause is always available.
        if self.loading || self.info().is_none() {
            return false;
        }
        let reconstructed = self
            .precision
            .as_ref()
            .is_some_and(|p| p.dovi_reconstructed());
        if self.display_mode == DisplayMode::DoviCore || reconstructed {
            return reconstructed
                && (self.automatic_dovi()
                    || (self.display_mode == DisplayMode::DoviCore && self.dovi_playback))
                && !self.busy
                && !self.refresh_failed
                && !self.is_stale()
                && self.error.is_none()
                && self.frame_matches_output()
                && self.shown == Some(self.desired);
        }
        true
    }
    pub(super) fn playback_policy(&self) -> native_hdr::Playback {
        if !self.playing {
            native_hdr::Playback::Paused
        } else if self.display_mode == DisplayMode::DoviCore && self.dovi_playback {
            native_hdr::Playback::ExperimentalDovi
        } else {
            native_hdr::Playback::Ordinary
        }
    }
}

impl Preview {
    pub(super) fn stop(&mut self) {
        self.playing = false;
        self.playback_due = false;
        self.playback_clock = None;
        self.playback = None;
    }

    pub(super) fn advance_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.playing {
            self.playback_due = false;
            return false;
        }
        if (self.display_mode == DisplayMode::DoviCore && !self.dovi_playback)
            || (self.display_mode != DisplayMode::DoviCore
                && !self.automatic_dovi()
                && self
                    .precision
                    .as_ref()
                    .is_some_and(|p| p.dovi_reconstructed()))
        {
            self.stop();
            return false;
        }
        if self.busy {
            // Coalesce elapsed ticks, then continue as soon as this frame
            // finishes instead of losing another complete timer interval.
            self.playback_due = true;
            return true;
        }
        self.playback_due = false;
        if self
            .info()
            .is_none_or(|info| self.desired + 1 >= info.frames)
        {
            self.playing = false;
            self.playback_clock = None;
            cx.notify();
            return false;
        }
        let next = if self.playback_catch_up {
            let Some(clock) = self.playback_clock.as_ref() else {
                self.stop();
                return false;
            };
            let last = self.info().unwrap().frames.saturating_sub(1);
            let Some(target) = clock.target(self.desired, last) else {
                return true;
            };
            target
        } else {
            self.desired + 1
        };
        self.seek(next, window, cx);
        true
    }

    pub(super) fn play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_play() {
            return;
        }
        if self.playing {
            self.stop();
            cx.notify();
            return;
        }
        let Some(info) = self.info().cloned() else {
            return;
        };
        let duration = Duration::from_secs_f64(1. / info.fps().clamp(1., 240.));
        if self.desired + 1 >= info.frames {
            self.seek(0, window, cx);
        }
        self.playback_clock = self
            .playback_catch_up
            .then(|| playback::Clock::new(self.desired, &info));
        self.playing = true;
        self.playback = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let delay = cx.background_executor().timer(duration);
                delay.await;
                let keep_playing = this
                    .update_in(cx, |this, window, cx| this.advance_playback(window, cx))
                    .unwrap_or(false);
                if !keep_playing {
                    break;
                }
            }
        }));
        cx.notify();
    }
}
