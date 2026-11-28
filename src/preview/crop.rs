use super::*;

#[cfg(test)]
mod tests;
use gpui_kit::component::{
    Icon,
    button::ButtonGroup,
    group_box::{GroupBox, GroupBoxVariants},
    input::NumberInput,
    label::Label,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Relative,
    Absolute,
}
#[derive(Clone, Copy)]
pub(super) struct Defaults {
    pub mode: Mode,
    pub zoom: u32,
}
impl Default for Defaults {
    fn default() -> Self {
        Self {
            mode: Mode::Relative,
            zoom: 1,
        }
    }
}
impl Global for Defaults {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Left,
    Top,
    Width,
    Height,
    Right,
    Bottom,
}
impl Field {
    pub const ALL: [Self; 6] = [
        Self::Left,
        Self::Top,
        Self::Width,
        Self::Height,
        Self::Right,
        Self::Bottom,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Top => "Top",
            Self::Width => "Width",
            Self::Height => "Height",
            Self::Right => "Right",
            Self::Bottom => "Bottom",
        }
    }
    fn enabled(self, mode: Mode) -> bool {
        match self {
            Self::Width | Self::Height => mode == Mode::Absolute,
            Self::Right | Self::Bottom => mode == Mode::Relative,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub frame_width: u32,
    pub frame_height: u32,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}
impl Rect {
    pub fn full(width: u32, height: u32) -> Option<Self> {
        (width > 0 && height > 0).then_some(Self {
            frame_width: width,
            frame_height: height,
            left: 0,
            top: 0,
            width,
            height,
        })
    }
    pub fn right(self) -> u32 {
        self.frame_width - self.left - self.width
    }
    pub fn bottom(self) -> u32 {
        self.frame_height - self.top - self.height
    }
    fn value(self, field: Field) -> u32 {
        match field {
            Field::Left => self.left,
            Field::Top => self.top,
            Field::Width => self.width,
            Field::Height => self.height,
            Field::Right => self.right(),
            Field::Bottom => self.bottom(),
        }
    }
    fn maximum(self, field: Field) -> u32 {
        match field {
            Field::Left => self.frame_width - 1,
            Field::Top => self.frame_height - 1,
            Field::Width => self.frame_width - self.left,
            Field::Height => self.frame_height - self.top,
            Field::Right => self.frame_width - self.left - 1,
            Field::Bottom => self.frame_height - self.top - 1,
        }
    }
    pub fn edit(&mut self, field: Field, value: u32, mode: Mode) {
        if !field.enabled(mode) {
            return;
        }
        match field {
            Field::Left => {
                let right = self.right();
                self.left = value.min(self.frame_width - 1);
                let available = self.frame_width - self.left;
                self.width = if mode == Mode::Relative {
                    available - right.min(available - 1)
                } else {
                    self.width.min(available)
                };
            }
            Field::Top => {
                let bottom = self.bottom();
                self.top = value.min(self.frame_height - 1);
                let available = self.frame_height - self.top;
                self.height = if mode == Mode::Relative {
                    available - bottom.min(available - 1)
                } else {
                    self.height.min(available)
                };
            }
            Field::Width => self.width = value.clamp(1, self.frame_width - self.left),
            Field::Height => self.height = value.clamp(1, self.frame_height - self.top),
            Field::Right => {
                self.width =
                    self.frame_width - self.left - value.min(self.frame_width - self.left - 1)
            }
            Field::Bottom => {
                self.height =
                    self.frame_height - self.top - value.min(self.frame_height - self.top - 1)
            }
        }
    }
    pub fn aligned(self, (x, y): (u32, u32)) -> bool {
        x > 0
            && y > 0
            && self.left.is_multiple_of(x)
            && self.width.is_multiple_of(x)
            && self.top.is_multiple_of(y)
            && self.height.is_multiple_of(y)
    }
    pub fn snippet(self, mode: Mode) -> String {
        match mode {
            Mode::Relative => format!(
                "***CLIP*** = core.std.CropRel(***CLIP***, left={}, top={}, right={}, bottom={})",
                self.left,
                self.top,
                self.right(),
                self.bottom()
            ),
            Mode::Absolute => format!(
                "***CLIP*** = core.std.CropAbs(***CLIP***, left={}, top={}, width={}, height={})",
                self.left, self.top, self.width, self.height
            ),
        }
    }
}

pub(super) struct Controls {
    pub fields: [Entity<InputState>; 6],
    pub zoom: Entity<InputState>,
}
impl Preview {
    pub(super) fn crop_controls(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Controls, Vec<Subscription>, Defaults) {
        let defaults = cx.try_global::<Defaults>().copied().unwrap_or_default();
        let fields = std::array::from_fn(|_| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value("0")
                    .step(1.)
                    .min(0.)
                    .validate(|text, _| text.is_empty() || text.bytes().all(|c| c.is_ascii_digit()))
            })
        });
        let zoom = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(defaults.zoom.to_string())
                .step(1.)
                .min(1.)
                .max(99.)
                .validate(|text, _| text.is_empty() || text.bytes().all(|c| c.is_ascii_digit()))
        });
        let mut subscriptions = Vec::new();
        for (index, state) in fields.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(
                state,
                window,
                move |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if let Ok(value) = state.read(cx).value().parse::<u32>() {
                            if let Some(rect) = &mut this.crop {
                                rect.edit(Field::ALL[index], value, this.crop_mode);
                            }
                            this.sync_crop_controls(window, cx);
                            this.rebuild_image(window);
                        }
                        cx.notify();
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        this.sync_crop_controls(window, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &zoom,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Ok(value) = state.read(cx).value().parse::<u32>() {
                        this.crop_zoom = value.clamp(1, 99);
                        cx.set_global(Defaults {
                            mode: this.crop_mode,
                            zoom: this.crop_zoom,
                        });
                        this.sync_crop_controls(window, cx);
                    }
                    cx.notify();
                } else if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.sync_crop_controls(window, cx);
                    cx.notify();
                }
            },
        ));
        (Controls { fields, zoom }, subscriptions, defaults)
    }
    pub(super) fn sync_crop_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (index, state) in self.crop_controls.fields.iter().enumerate() {
            let field = Field::ALL[index];
            let value = self.crop.map(|rect| rect.value(field)).unwrap_or(0);
            let maximum = self.crop.map(|rect| rect.maximum(field));
            state.update(cx, |state, cx| {
                state.set_min(
                    Some(if matches!(field, Field::Width | Field::Height) {
                        1.
                    } else {
                        0.
                    }),
                    window,
                    cx,
                );
                state.set_max(maximum.map(f64::from), window, cx);
                if state.value().parse::<u32>().ok() != Some(value) {
                    state.set_value(value.to_string(), window, cx);
                }
            });
        }
        self.crop_controls.zoom.update(cx, |state, cx| {
            if state.value().parse::<u32>().ok() != Some(self.crop_zoom) {
                state.set_value(self.crop_zoom.to_string(), window, cx);
            }
        });
    }
    pub(super) fn preview_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.jump.read(cx).focus_handle(cx).is_focused(window)
            || self
                .crop_controls
                .zoom
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .crop_controls
                .fields
                .iter()
                .any(|field| field.read(cx).focus_handle(cx).is_focused(window))
    }
    pub(super) fn toggle_crop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pixels.is_none() {
            return;
        }
        self.crop_enabled = !self.crop_enabled;
        self.sync_crop_controls(window, cx);
        self.rebuild_image(window);
        self.focus.focus(window, cx);
        cx.notify();
    }
    fn crop_inputs_valid(&self, cx: &App) -> bool {
        self.crop.is_some_and(|rect| {
            Field::ALL.iter().enumerate().all(|(index, field)| {
                self.crop_controls.fields[index]
                    .read(cx)
                    .value()
                    .parse::<u32>()
                    .ok()
                    == Some(rect.value(*field))
            })
        }) && self.crop_controls.zoom.read(cx).value().parse::<u32>().ok() == Some(self.crop_zoom)
    }
    pub(super) fn crop_can_insert(&self, cx: &App) -> bool {
        self.crop_enabled
            && self.crop_target
            && !self.loading
            && !self.busy
            && !self.playing
            && !self.is_stale()
            && !self.refresh_failed
            && self.frame_matches_output()
            && self.shown == Some(self.desired)
            && self.crop_inputs_valid(cx)
            && self
                .crop
                .is_some_and(|rect| rect.aligned(self.crop_alignment))
    }
    pub(super) fn insert_crop(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.crop_can_insert(cx) {
            cx.emit(InsertCropSnippet(
                self.crop.unwrap().snippet(self.crop_mode),
            ));
        }
    }
    pub(super) fn crop_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.pixels.is_some() && !self.loading;
        let aligned = self
            .crop
            .is_some_and(|rect| rect.aligned(self.crop_alignment));
        let mode_button = |id, label, mode| {
            let selected = self.crop_mode == mode;
            Button::new(id)
                .label(label)
                .selected(selected)
                // Reserve the same icon space in both states so switching never shifts the labels.
                .icon(Icon::new(IconName::Check).opacity(if selected { 1. } else { 0. }))
        };
        let modes = ButtonGroup::new("crop-mode")
            .small()
            .secondary()
            .outline()
            .child(mode_button("crop-relative", "Margins", Mode::Relative))
            .child(mode_button(
                "crop-absolute",
                "Size & position",
                Mode::Absolute,
            ))
            .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                let mode = match selected.as_slice() {
                    [0] => Mode::Relative,
                    [1] => Mode::Absolute,
                    _ => return,
                };
                this.crop_mode = mode;
                cx.set_global(Defaults {
                    mode,
                    zoom: this.crop_zoom,
                });
                this.sync_crop_controls(window, cx);
                this.focus.focus(window, cx);
                cx.notify();
            }));
        let fields = Field::ALL
            .iter()
            .enumerate()
            .filter(|(_, field)| field.enabled(self.crop_mode))
            .map(|(index, field)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(field.label()).text_xs())
                    .child(
                        NumberInput::new(&self.crop_controls.fields[index])
                            .accessibility_label(format!("Crop {}", field.label().to_lowercase()))
                            .small()
                            .w_full()
                            .disabled(!ready),
                    )
            });
        let bounds = GroupBox::new()
            .id("crop-bounds")
            .normal()
            .gap_2()
            .title(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Label::new("Crop view")
                            .text_sm()
                            .font_semibold()
                            .text_color(cx.theme().foreground),
                    )
                    .child(modes)
                    .child(
                        Label::new("Preview only until inserted")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(div().flex().gap_2().children(fields));
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .child(Label::new("Preview zoom").text_xs().text_color(cx.theme().muted_foreground))
            .child(
                NumberInput::new(&self.crop_controls.zoom)
                    .accessibility_label("Crop zoom")
                    .small()
                    .flex_none()
                    .w(px(88.))
                    .disabled(!ready),
            )
            .child(Label::new("×").text_xs().text_color(cx.theme().muted_foreground))
            .child(div().flex_1().min_w_0().child(
                Label::new(if !aligned && ready {
                    format!("Align to {} × {}", self.crop_alignment.0, self.crop_alignment.1)
                } else {
                    self.crop.map(|r| format!("{} × {} px", r.width, r.height)).unwrap_or_default()
                }).text_xs().text_color(cx.theme().muted_foreground),
            ))
            .child(Button::new("crop-reset").ghost().small().flex_none().label("Reset")
                .accessibility_label("Reset crop").tooltip("Reset crop bounds").disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.crop = this.pixels.as_ref().and_then(|p| Rect::full(p.width(), p.height()));
                    this.sync_crop_controls(window, cx);
                    this.rebuild_image(window);
                    cx.notify();
                })))
            .child(Button::new("crop-insert").primary().small().flex_none().label("Insert crop code")
                .disabled(!self.crop_can_insert(cx))
                .tooltip(if self.playing { "Pause playback to insert crop code" } else {
                    "Insert after current editor line. Type clip variable to replace both placeholders."
                })
                .on_click(cx.listener(Self::insert_crop)));
        div()
            .id("crop-panel")
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(bounds)
            .child(footer)
            .into_any_element()
    }
}
