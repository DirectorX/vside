//! Per-output color interpretation. All changes re-request the owned snapshot;
//! sample-affecting overrides never masquerade as source export.
use super::*;
use gpui_kit::component::{
    accordion::Accordion,
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
    tag::Tag,
};

#[derive(Clone, Copy)]
enum Field {
    Transfer,
    Primaries,
    Matrix,
    Range,
}
impl Field {
    fn id(self) -> &'static str {
        match self {
            Self::Transfer => "color-transfer",
            Self::Primaries => "color-primaries",
            Self::Matrix => "color-matrix",
            Self::Range => "color-range",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Transfer => "Transfer",
            Self::Primaries => "Primaries",
            Self::Matrix => "Matrix",
            Self::Range => "Range",
        }
    }
    fn options(self) -> &'static [(&'static str, Option<i64>)] {
        match self {
            Self::Transfer => &[
                ("Auto", None),
                ("BT.709", Some(1)),
                ("sRGB", Some(13)),
                ("Gamma 2.2", Some(4)),
                ("Gamma 2.8", Some(5)),
                ("PQ", Some(16)),
                ("HLG", Some(18)),
            ],
            Self::Primaries => &[
                ("Auto", None),
                ("BT.709", Some(1)),
                ("BT.2020", Some(9)),
                ("P3 D65", Some(12)),
            ],
            Self::Matrix => &[
                ("Auto", None),
                ("RGB", Some(0)),
                ("BT.709", Some(1)),
                ("BT.601", Some(6)),
                ("BT.2020 NC", Some(9)),
            ],
            Self::Range => &[("Auto", None), ("Full", Some(1)), ("Limited", Some(0))],
        }
    }
    fn get(self, o: ColorOverrides) -> Option<i64> {
        match self {
            Self::Transfer => o.transfer,
            Self::Primaries => o.primaries,
            Self::Matrix => o.matrix,
            Self::Range => o.range,
        }
    }
    fn set(self, o: &mut ColorOverrides, value: Option<i64>) {
        match self {
            Self::Transfer => o.transfer = value,
            Self::Primaries => o.primaries = value,
            Self::Matrix => o.matrix = value,
            Self::Range => o.range = value,
        }
    }
}
impl Preview {
    pub(super) fn current_color_overrides(&self) -> ColorOverrides {
        self.info()
            .and_then(|info| self.color_overrides.get(&info.index))
            .copied()
            .unwrap_or_default()
    }
    pub(super) fn can_edit_colors(&self) -> bool {
        self.session_current
            && self.session.is_some()
            && self.info().is_some()
            && self.session_source == self.owner_source
            && !self.loading
            && !self.busy
            && !self.playing
            && (self.refresh_failed
                || !self
                    .precision
                    .as_ref()
                    .is_some_and(|p| p.dovi_reconstructed() || p.color.has_dolby_vision_metadata()))
    }
    pub(super) fn set_color_overrides(
        &mut self,
        overrides: ColorOverrides,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_colors() || overrides == self.current_color_overrides() {
            return;
        }
        if let Err(error) = overrides.apply(&crate::video::ColorMetadata::default()) {
            self.error = Some(error.to_string());
            cx.notify();
            return;
        }
        let index = self.info().unwrap().index;
        if overrides.is_default() {
            self.color_overrides.remove(&index);
        } else {
            self.color_overrides.insert(index, overrides);
        }
        self.stop();
        self.native.cancel_pending_frames();
        self.generation = self.generation.wrapping_add(1);
        self.frame_task = None;
        self.busy = false;
        self.refresh_failed = false;
        self.error = None;
        self.request_frame(window, cx);
        cx.notify();
    }
    pub(super) fn color_override_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.current_color_overrides();
        let changed = !current.is_default();
        let editable = self.can_edit_colors();
        let controls =
            {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        [
                            Field::Transfer,
                            Field::Primaries,
                            Field::Range,
                            Field::Matrix,
                        ]
                        .map(|field| {
                            let weak = cx.weak_entity();
                            let selected = field.get(current);
                            let output = self.info().map(|info| info.index);
                            let generation = self.generation;
                            let format = if self.frame_matches_output() && !self.refresh_failed {
                                self.precision.as_ref().map(|p| p.source.clone())
                            } else {
                                None
                            };
                            let label = field
                                .options()
                                .iter()
                                .find(|(_, value)| *value == selected)
                                .map(|(name, _)| *name)
                                .unwrap_or("Auto");
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Label::new(field.label()).flex_1().text_sm())
                                .child(
                                    Button::new(field.id())
                                        .outline()
                                        .small()
                                        .w(px(118.))
                                        .label(label)
                                        .icon(assets::IconName::ChevronDown)
                                        .accessibility_label(format!("{} override", field.label()))
                                        .disabled(!editable)
                                        .dropdown_menu(move |menu, _, _| {
                                            field.options().iter().fold(
                                                menu,
                                                |menu, (label, value)| {
                                                    let weak = weak.clone();
                                                    let value = *value;
                                                    menu.item(
                                            PopupMenuItem::new(*label)
                                                .checked(value == selected)
                                                .disabled(match (field, value, format.as_ref()) {
                                                    (Field::Matrix, Some(matrix), Some(source)) => {
                                                        if source.family
                                                            == crate::video::SourceFamily::Yuv
                                                        {
                                                            matrix == 0
                                                        } else {
                                                            matrix != 0
                                                        }
                                                    }
                                                    (Field::Range, Some(0), Some(source)) => {
                                                        source.sample
                                                            == crate::video::SampleKind::Float
                                                    }
                                                    _ => false,
                                                })
                                                .on_click(move |_, window, cx| {
                                                    _ = weak.update(cx, |this, cx| {
                                                        if this.info().map(|info| info.index)
                                                            != output
                                                            || this.generation != generation
                                                        {
                                                            return;
                                                        }
                                                        let mut overrides =
                                                            this.current_color_overrides();
                                                        field.set(&mut overrides, value);
                                                        this.set_color_overrides(
                                                            overrides, window, cx,
                                                        );
                                                    });
                                                }),
                                        )
                                                },
                                            )
                                        }),
                                )
                        }),
                    )
                    .child(
                        Label::new(if self.playing {
                            "Pause playback to edit overrides."
                        } else if !editable
                            && self.precision.as_ref().is_some_and(|p| {
                                p.dovi_reconstructed() || p.color.has_dolby_vision_metadata()
                            })
                        {
                            "Overrides are unavailable for Dolby Vision."
                        } else {
                            "Preview only. Resets when the script changes."
                        })
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                    )
                    .when(changed, |body| {
                        body.child(
                            Button::new("reset-color")
                                .ghost()
                                .small()
                                .label("Reset to Auto")
                                .icon(assets::IconName::RotateCcw)
                                .disabled(!editable)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_color_overrides(ColorOverrides::default(), window, cx);
                                })),
                        )
                    })
            };
        let owner = cx.weak_entity();
        Accordion::new("display-color-interpretation")
            .small()
            .bordered(true)
            .item(|item| {
                item.title(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child("Color interpretation")
                        .when(changed, |row| {
                            row.child(Tag::secondary().small().child("Edited"))
                        }),
                )
                .open(self.show_color_overrides)
                .child(controls)
            })
            .on_toggle_click(move |open, _, cx| {
                _ = owner.update(cx, |this, cx| {
                    this.show_color_overrides = !open.is_empty();
                    cx.notify();
                });
            })
            .into_any_element()
    }
}
