//! Direct zoom selection. View scale and crop magnification remain distinct.
use super::*;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ZoomChoice {
    View(usize),
    Crop(u32),
}
impl Preview {
    pub(super) fn zoom_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let (current, choices): (_, Vec<(String, ZoomChoice)>) = if self.crop_enabled {
            let mut values = vec![1, 2, 4, 8];
            if !values.contains(&self.crop_zoom) {
                values.push(self.crop_zoom);
                values.sort_unstable();
            }
            (
                ZoomChoice::Crop(self.crop_zoom),
                values
                    .into_iter()
                    .map(|v| (format!("{v}×"), ZoomChoice::Crop(v)))
                    .collect(),
            )
        } else {
            (
                ZoomChoice::View(self.zoom),
                ["Fit", "50%", "100%", "200%"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| (label.to_owned(), ZoomChoice::View(i)))
                    .collect(),
            )
        };
        let label = choices
            .iter()
            .find(|(_, choice)| *choice == current)
            .map(|(label, _)| label.clone())
            .unwrap_or_default();
        let weak = cx.weak_entity();
        Button::new("zoom")
            .ghost()
            .small()
            .label(label)
            .icon(assets::IconName::ChevronDown)
            .accessibility_label("Zoom")
            .tooltip(if self.crop_enabled {
                "Crop magnification · custom values in crop panel"
            } else {
                "Zoom"
            })
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(menu, |menu, (label, choice)| {
                    let weak = weak.clone();
                    let choice = *choice;
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(choice == current)
                            .on_click(move |_, window, cx| {
                                _ = weak
                                    .update(cx, |this, cx| this.select_zoom(choice, window, cx));
                            }),
                    )
                })
            })
            .into_any_element()
    }

    pub(super) fn select_zoom(
        &mut self,
        choice: ZoomChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closed {
            return;
        }
        match choice {
            ZoomChoice::View(index) if !self.crop_enabled && index < 4 => self.zoom = index,
            ZoomChoice::Crop(value) if self.crop_enabled && (1..=99).contains(&value) => {
                self.crop_zoom = value;
                cx.set_global(crop::Defaults {
                    mode: self.crop_mode,
                    zoom: value,
                });
                self.sync_crop_controls(window, cx);
            }
            _ => return, // Ignore stale menu choices after a mode transition.
        }
        self.focus.focus(window, cx);
        cx.notify();
    }
}
