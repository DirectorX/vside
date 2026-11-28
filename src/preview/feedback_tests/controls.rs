use super::*;
use crate::app_menus::{
    ToggleDoviCore, ToggleDoviPlayback, ToggleNativeEdr, TogglePlaybackCatchUp,
    TogglePreviewDisplayMode, TogglePreviewPlayback,
};
use gpui_kit::{App, Context, FocusHandle, IntoElement, Render, Window, div};
fn focus(preview: &Entity<Preview>, window: &mut Window, cx: &mut App) -> FocusHandle {
    let focus = preview.read(cx).focus.clone();
    focus.focus(window, cx);
    window.render_frame(cx);
    focus
}
#[gpui_kit::test]
fn native_menu_availability_matches_toolbar_guards(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            focus(&preview, window, cx);
            assert!(window.is_action_available(&ToggleDoviCore, cx));
            assert!(window.is_action_available(&TogglePreviewDisplayMode, cx));
            assert_eq!(
                window.is_action_available(&ToggleNativeEdr, cx),
                cfg!(any(target_os = "macos", target_os = "linux"))
            );
            preview.update(cx, |this, cx| {
                this.loading = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(!window.is_action_available(&ToggleDoviCore, cx));
            assert!(!window.is_action_available(&TogglePreviewDisplayMode, cx));
            assert!(!window.is_action_available(&ToggleNativeEdr, cx));
            assert!(!window.is_action_available(&TogglePlaybackCatchUp, cx));
            preview.update(cx, |this, cx| {
                let generation = this.generation;
                this.change_dovi_mode(window, cx);
                this.toggle_native_edr(cx);
                this.toggle_catch_up(cx);
                assert!(!this.playback_catch_up);
                assert_eq!(this.generation, generation);
                assert!(!this.native.requested());
                this.loading = false;
                this.busy = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(!window.is_action_available(&ToggleDoviCore, cx));
            assert!(!window.is_action_available(&TogglePreviewDisplayMode, cx));
            assert_eq!(
                window.is_action_available(&ToggleNativeEdr, cx),
                cfg!(any(target_os = "macos", target_os = "linux")),
                "Existing toolbar permits EDR off/on during frame preparation"
            );
            preview.update(cx, |this, cx| {
                this.busy = false;
                this.precision = None;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                window.is_action_available(&ToggleDoviCore, cx),
                "DV entry must remain possible after an Auto failure with no frame"
            );
            assert!(!window.is_action_available(&TogglePreviewDisplayMode, cx));
            assert!(!window.is_action_available(&ToggleNativeEdr, cx));
            preview.update(cx, |this, cx| {
                this.owner_source = None;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(!window.is_action_available(&ToggleDoviCore, cx));
        })
        .unwrap();
}
#[gpui_kit::test]
fn dv_menu_refreshes_owned_unsaved_snapshot_and_preserves_separate_edr_request(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            let original = preview.read(cx).precision.clone().unwrap();
            let owner =
                snapshot("raise Exception('must not execute cancelled native-menu fixture')");
            preview.update(cx, |this, cx| this.source_changed((*owner).clone(), cx));
            let focus = focus(&preview, window, cx);
            #[cfg(target_os = "macos")]
            {
                focus.dispatch_action(&ToggleNativeEdr, window, cx);
                assert!(preview.read(cx).native.requested());
                focus.dispatch_action(&ToggleNativeEdr, window, cx);
                assert!(!preview.read(cx).native.requested());
                focus.dispatch_action(&ToggleNativeEdr, window, cx);
            }
            focus.dispatch_action(&ToggleDoviCore, window, cx);
            preview.update(cx, |this, cx| {
                assert_eq!(this.display_mode, DisplayMode::DoviCore);
                assert!(this.loading);
                assert_eq!(this.owner_source.as_ref(), Some(&owner));
                assert_eq!(this.session_source.as_ref(), Some(&snapshot("old")));
                assert!(!this.native.requested());
                assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
                assert_eq!(this.presentation.unwrap().mode, DisplayMode::Auto);
                // No real VSScript/plugin launch: cancel before lazy test task polls.
                this.reject_refresh("Cancelled native-menu fixture".into(), cx);
            });
            window.render_frame(cx);
            #[cfg(target_os = "macos")]
            {
                focus.dispatch_action(&ToggleNativeEdr, window, cx);
                assert!(preview.read(cx).native.requested());
            }
            focus.dispatch_action(&TogglePreviewDisplayMode, window, cx);
            preview.update(cx, |this, cx| {
                assert_eq!(this.display_mode, DisplayMode::Auto);
                assert!(this.loading);
                assert!(!this.native.requested());
                assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
                this.reject_refresh("Cancelled native-menu exit".into(), cx);
            });
        })
        .unwrap();
}
#[gpui_kit::test]
fn display_menu_reuses_owned_precision_without_source_request(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let original = handle
        .update(cx, |_, window, cx| {
            let focus = focus(&preview, window, cx);
            let source = preview.read(cx).precision.clone().unwrap();
            focus.dispatch_action(&TogglePreviewDisplayMode, window, cx);
            source
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert_eq!(this.display_mode, DisplayMode::Diagnostic);
        assert_eq!(this.presentation.unwrap().mode, DisplayMode::Diagnostic);
        assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
        assert!(
            this.error.is_none(),
            "Disconnected session would fail a source request"
        );
    });
}
struct NoPreview;
impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
#[gpui_kit::test]
fn preview_menu_actions_are_unavailable_without_preview_host(cx: &mut TestAppContext) {
    let (handle, _) = cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| NoPreview)).unwrap()
    });
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            for action in [
                &ToggleDoviCore as &dyn gpui_kit::Action,
                &TogglePreviewDisplayMode,
                &ToggleNativeEdr,
                &ToggleDoviPlayback,
                &TogglePreviewPlayback,
                &TogglePlaybackCatchUp,
            ] {
                assert!(!window.is_action_available(action, cx));
            }
        })
        .unwrap();
}
