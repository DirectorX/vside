use gpui_kit::{
    ElementId, SharedString, Styled,
    assets::IconName,
    component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    px,
};

/// Quiet, consistently sized titlebar/preview controls; never boxed form buttons.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .icon(Icon::new(icon).size(px(14.)))
        .ghost()
        // Sizable::with_size(26px) also scales glyphs to 75% (19.5px).
        // Keep Small's 14px glyph and change only the hit-box geometry.
        .small()
        .size(px(26.))
        .tooltip(tooltip)
}
