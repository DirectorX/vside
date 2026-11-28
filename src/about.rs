#[cfg(target_os = "macos")]
mod platform {
    use gpui_kit::App;
    use objc2::{AnyThread, MainThreadMarker, runtime::AnyObject};
    use objc2_app_kit::{
        NSAboutPanelOptionApplicationIcon, NSAboutPanelOptionApplicationName,
        NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionVersion, NSApplication, NSImage,
    };
    use objc2_foundation::{NSData, NSDictionary, NSString};
    use std::cell::Cell;

    thread_local! {
        static ABOUT_WINDOW: Cell<Option<isize>> = const { Cell::new(None) };
    }

    pub fn show(_: &mut App) {
        let main = MainThreadMarker::new().expect("About panel must open on the app thread");
        let name = NSString::from_str("vside");
        let version = NSString::from_str(env!("CARGO_PKG_VERSION"));
        let empty = NSString::from_str("");
        let icon = NSImage::imageNamed(&NSString::from_str("AppIcon"))
            .or_else(|| {
                let data = NSData::with_bytes(include_bytes!("../assets/icon.png"));
                NSImage::initWithData(NSImage::alloc(), &data)
            })
            .expect("Embedded app icon must decode");
        // SAFETY: AppKit is called on the main thread. All dictionary keys are
        // AppKit option constants, paired with their documented NSString/NSImage types.
        unsafe {
            let options = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    NSAboutPanelOptionApplicationName,
                    NSAboutPanelOptionApplicationVersion,
                    NSAboutPanelOptionVersion,
                    NSAboutPanelOptionApplicationIcon,
                ],
                &[&*name as &AnyObject, &*version, &*empty, &*icon],
            );
            let application = NSApplication::sharedApplication(main);
            application.orderFrontStandardAboutPanelWithOptions(&options);
            ABOUT_WINDOW.set(application.keyWindow().map(|window| window.windowNumber()));
        }
    }

    /// File > Close while the native About panel has focus must not close a document.
    pub fn close_if_active() -> bool {
        let Some(main) = MainThreadMarker::new() else {
            return false;
        };
        let Some(window) = NSApplication::sharedApplication(main).keyWindow() else {
            return false;
        };
        if ABOUT_WINDOW.get() == Some(window.windowNumber()) {
            window.performClose(None);
            return true;
        }
        false
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use crate::app_menus::CloseDocument;
    use gpui_kit::{component::ActiveTheme, *};
    use std::sync::Arc;

    #[derive(Default)]
    struct AboutWindow(Option<AnyWindowHandle>);
    impl Global for AboutWindow {}

    struct About {
        focus: FocusHandle,
        icon: Arc<Image>,
    }

    pub fn show(cx: &mut App) {
        if let Some(handle) = cx.try_global::<AboutWindow>().and_then(|state| state.0)
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(360.), px(340.)),
                cx,
            ))),
            is_resizable: false,
            #[cfg(target_os = "linux")]
            is_minimizable: false,
            #[cfg(target_os = "linux")]
            kind: WindowKind::Dialog,
            ..crate::window::title_bar_options()
        };
        if let Ok((handle, _)) = open_window(options, cx, |window, cx| {
            crate::settings::observe_appearance(window, cx);
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                About {
                    focus,
                    icon: Arc::new(Image::from_bytes(
                        ImageFormat::Png,
                        include_bytes!("../assets/icon.png").to_vec(),
                    )),
                }
            })
        }) {
            cx.set_global(AboutWindow(Some(handle)));
        }
    }

    pub fn close_if_active() -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    fn about_title_bar(window: &Window, cx: &App) -> impl IntoElement {
        use gpui_kit::{base::TestSupportExt, prelude::FluentBuilder};
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let radii = gpui_kit::component::window_corner_radii(window, cx);
        div()
            .id("about-title-bar")
            .test_support()
            .h(px(34.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().title_bar_border)
            .bg(cx.theme().title_bar)
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .child(
                div()
                    .flex_1()
                    .child("About vside")
                    .when(client_decorated, |title| {
                        title
                            .h_full()
                            .flex()
                            .items_center()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move()
                            })
                    }),
            )
            .when(client_decorated, |bar| {
                bar.child(
                    crate::ui::icon_button("about-close", assets::IconName::X, "Close About vside")
                        .on_click(|_, window, cx| {
                            cx.stop_propagation();
                            window.remove_window();
                        }),
                )
            })
    }

    impl Render for About {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            #[cfg(target_os = "linux")]
            let title_bar = about_title_bar(window, cx).into_any_element();
            #[cfg(not(target_os = "linux"))]
            let title_bar = {
                let _ = window;
                gpui_kit::component::TitleBar::new()
                    .child("About vside")
                    .into_any_element()
            };
            let radii = gpui_kit::component::window_corner_radii(window, cx);
            div()
                .track_focus(&self.focus)
                .flex()
                .flex_col()
                .size_full()
                .bg(cx.theme().background)
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_bl(radii.bottom_left)
                .rounded_br(radii.bottom_right)
                .text_color(cx.theme().foreground)
                .on_action(cx.listener(|_, _: &CloseDocument, window, _| window.remove_window()))
                .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, _| {
                    if event.keystroke.key == "escape" {
                        window.remove_window();
                    }
                }))
                .child(title_bar)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(img(self.icon.clone()).size(px(96.)))
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("vside"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("Version {}", env!("CARGO_PKG_VERSION"))),
                        ),
                )
        }
    }
}

pub use platform::{close_if_active, show};
