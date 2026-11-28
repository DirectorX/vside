use gpui_kit::component::{Theme, ThemeConfig, TitleBar};
use gpui_kit::{App, Bounds, Pixels, Styled, Window, WindowOptions, px, size};

/// Native macOS chrome supplies its own shape. Elsewhere GPUI Kit applies
/// this radius only when the platform grants client-side decorations.
const CLIENT_CORNER_RADIUS: Option<Pixels> = if cfg!(target_os = "macos") {
    None
} else {
    Some(px(10.))
};

pub(crate) fn install_theme(config: &std::rc::Rc<ThemeConfig>, cx: &mut App) {
    let current = Theme::global(cx);
    let installed = if config.mode.is_dark() {
        &current.dark_theme
    } else {
        &current.light_theme
    };
    if current.mode == config.mode
        && std::rc::Rc::ptr_eq(installed, config)
        && CLIENT_CORNER_RADIUS.is_none_or(|radius| current.window_radius == radius)
    {
        return;
    }
    Theme::update(cx, |theme| {
        // Some presets disable shadows. Don't leak that setting into the next theme.
        theme.shadow = Theme::default().shadow;
        theme.apply_config(config);
        if let Some(radius) = CLIENT_CORNER_RADIUS {
            theme.window_radius = radius;
        }
    });
}

pub(crate) fn caption_inset(window: &Window, cx: &App) -> Pixels {
    if CLIENT_CORNER_RADIUS.is_none() {
        return px(0.);
    }
    let radii = gpui_kit::component::window_corner_radii(window, cx);
    if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
        radii.top_left
    } else {
        radii.top_right
    }
}

pub(crate) fn inset_window_controls(bar: TitleBar, window: &Window, cx: &App) -> TitleBar {
    let inset = caption_inset(window, cx);
    // The toolkit's caption buttons paint rectangular hover and press fills.
    // Keep those fills away from the curved edge; the hit targets stay full size.
    if inset <= px(0.) {
        return bar;
    }
    if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
        bar.pl(inset)
    } else {
        bar.pr(inset)
    }
}

pub(crate) fn round_window_surface<E: Styled>(element: E, window: &Window, cx: &App) -> E {
    if CLIENT_CORNER_RADIUS.is_none() {
        return element;
    }
    let radii = gpui_kit::component::window_corner_radii(window, cx);
    element
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_bl(radii.bottom_left)
        .rounded_br(radii.bottom_right)
}

pub(crate) fn round_window_bottom<E: Styled>(element: E, window: &Window, cx: &App) -> E {
    if CLIENT_CORNER_RADIUS.is_none() {
        return element;
    }
    let radii = gpui_kit::component::window_corner_radii(window, cx);
    element
        .rounded_bl(radii.bottom_left)
        .rounded_br(radii.bottom_right)
}

mod placement;
pub(crate) use placement::PlacementTracker;

fn minimum_size() -> gpui_kit::Size<Pixels> {
    size(px(600.), px(350.))
}

pub(crate) fn title_bar_options() -> WindowOptions {
    let options = TitleBar::window_options();
    #[cfg(target_os = "linux")]
    let options = WindowOptions {
        window_decorations: Some(gpui_kit::WindowDecorations::Client),
        ..options
    };
    options
}

pub fn get_window_options(cx: &mut App) -> WindowOptions {
    let mut window_size = size(px(1600.0), px(1200.0));
    if let Some(display) = cx.primary_display() {
        let display_size = display.bounds().size;
        window_size.width = window_size.width.min(display_size.width * 0.85);
        window_size.height = window_size.height.min(display_size.height * 0.85);
    }
    let default = Bounds::centered(None, window_size, cx);
    let (bounds, display_id) = placement::restore(default, cx);
    WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        window_min_size: Some(minimum_size()),
        ..title_bar_options()
    }
}
