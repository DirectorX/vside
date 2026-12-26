use crate::{app_menus::CloseDocument, services::runtime::Profile};

mod themes;
mod vapoursynth;

use anyhow::{Context as _, Result};
use gpui_kit::{
    component::{
        ActiveTheme, Selectable, Sizable, Theme, ThemeMode, TitleBar,
        button::{Button, ButtonVariants},
        group_box::GroupBoxVariant,
        setting::{
            NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage,
            Settings as SettingsPane,
        },
    },
    prelude::FluentBuilder,
    *,
};
use std::path::{Path, PathBuf};
use themes::ThemeChoice;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub font_size: u8,
    pub(crate) appearance: Appearance,
    pub(crate) light_theme: ThemeChoice,
    pub(crate) dark_theme: ThemeChoice,
    pub wrap: bool,
    pub line_numbers: bool,
    pub indent_guides: bool,
    pub show_whitespace: bool,
    pub indent_width: usize,
    pub catch_up: bool,
    pub auto_hdr: bool,
    /// Show labeled approximate Dolby Vision instead of an error.
    pub approximate_dovi: bool,
}
impl Global for Preferences {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn from_key(key: &str) -> Self {
        match key {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn forced(self) -> Option<WindowAppearance> {
        match self {
            Self::System => None,
            Self::Light => Some(WindowAppearance::Light),
            Self::Dark => Some(WindowAppearance::Dark),
        }
    }
}

pub(crate) fn custom_editor_foreground(cx: &App) -> Option<Hsla> {
    if Preferences::current(cx)
        .theme_for(cx.theme().mode)
        .is_default()
    {
        None
    } else {
        cx.theme().highlight_theme.style.editor_foreground
    }
}

pub(crate) fn observe_appearance(window: &mut Window, cx: &mut App) {
    sync_appearance(window, cx);
    window.observe_window_appearance(sync_appearance).detach();
}

fn sync_appearance(window: &mut Window, cx: &mut App) {
    let mode = ThemeMode::from(
        Preferences::current(cx)
            .appearance
            .forced()
            .unwrap_or_else(|| window.appearance()),
    );
    Preferences::current(cx).theme_for(mode).apply(mode, cx);
}

pub(crate) const MIN_EDITOR_FONT: u8 = 9;
pub(crate) const MAX_EDITOR_FONT: u8 = 32;
pub(crate) const DEFAULT_EDITOR_FONT: u8 = 13;

#[derive(Default)]
pub(crate) struct EditorZoom(pub Option<u8>);
impl Global for EditorZoom {}

impl EditorZoom {
    pub(crate) fn font_size(cx: &App) -> u8 {
        cx.try_global::<Self>()
            .and_then(|zoom| zoom.0)
            .unwrap_or_else(|| Preferences::current(cx).font_size)
    }
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_EDITOR_FONT,
            appearance: Appearance::System,
            light_theme: ThemeChoice::default(),
            dark_theme: ThemeChoice::default(),
            wrap: true,
            line_numbers: true,
            indent_guides: true,
            show_whitespace: false,
            indent_width: 4,
            catch_up: false,
            auto_hdr: true,
            approximate_dovi: true,
        }
    }
}
impl Preferences {
    fn theme_for(self, mode: ThemeMode) -> ThemeChoice {
        if mode.is_dark() {
            self.dark_theme
        } else {
            self.light_theme
        }
    }

    pub(crate) fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    fn load(path: &Path) -> Result<Self> {
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.into()),
        };
        let data: serde_json::Value = serde_json::from_slice(&data)?;
        anyhow::ensure!(data.is_object(), "Expected a settings object");
        let defaults = Self::default();
        Ok(Self {
            appearance: Appearance::from_key(data["appearance"].as_str().unwrap_or_default()),
            light_theme: ThemeChoice::from_key(
                data["light_theme"].as_str().unwrap_or_default(),
                ThemeMode::Light,
            ),
            dark_theme: ThemeChoice::from_key(
                data["dark_theme"].as_str().unwrap_or_default(),
                ThemeMode::Dark,
            ),
            font_size: data["font_size"]
                .as_u64()
                .map_or(defaults.font_size, |size| {
                    size.clamp(MIN_EDITOR_FONT.into(), MAX_EDITOR_FONT.into()) as u8
                }),
            wrap: data["wrap"].as_bool().unwrap_or(defaults.wrap),
            line_numbers: data["line_numbers"]
                .as_bool()
                .unwrap_or(defaults.line_numbers),
            indent_guides: data["indent_guides"]
                .as_bool()
                .unwrap_or(defaults.indent_guides),
            indent_width: match data["indent_width"].as_u64() {
                Some(2) => 2,
                _ => 4,
            },
            show_whitespace: data["show_whitespace"]
                .as_bool()
                .unwrap_or(defaults.show_whitespace),
            catch_up: data["catch_up"].as_bool().unwrap_or(defaults.catch_up),
            auto_hdr: data["auto_hdr"].as_bool().unwrap_or(defaults.auto_hdr),
            approximate_dovi: data["approximate_dovi"]
                .as_bool()
                .unwrap_or(defaults.approximate_dovi),
        })
    }

    fn save(self, path: &Path) -> Result<()> {
        let parent = path.parent().context("Missing settings directory")?;
        std::fs::create_dir_all(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(
            &mut staged,
            &serde_json::json!({
                "font_size": self.font_size,
                "appearance": self.appearance.key(),
                "light_theme": self.light_theme.key().to_string(),
                "dark_theme": self.dark_theme.key().to_string(),
                "line_numbers": self.line_numbers,
                "indent_guides": self.indent_guides,
                "show_whitespace": self.show_whitespace,
                "wrap": self.wrap, "indent_width": self.indent_width,
                "catch_up": self.catch_up, "auto_hdr": self.auto_hdr,
                "approximate_dovi": self.approximate_dovi,
            }),
        )?;
        staged.as_file().sync_all()?;
        staged.persist(path)?;
        Ok(())
    }
}

pub(crate) fn settings_path() -> Result<PathBuf> {
    if !cfg!(target_os = "macos")
        && let Some(path) =
            std::env::var_os("XDG_CONFIG_HOME").filter(|p| Path::new(p).is_absolute())
    {
        return Ok(PathBuf::from(path).join("vside/settings.json"));
    }
    let home = std::env::home_dir().context("Home directory unavailable")?;
    Ok(home.join(if cfg!(target_os = "macos") {
        "Library/Application Support/vside/settings.json"
    } else {
        ".config/vside/settings.json"
    }))
}

pub(crate) fn init(cx: &mut App) {
    match settings_path().and_then(|path| Preferences::load(&path)) {
        Ok(settings) => cx.set_global(settings),
        Err(err) => {
            eprintln!("Could not load vside settings: {err:#}");
            cx.set_global(Preferences::default());
        }
    }
    cx.set_window_appearance(Preferences::current(cx).appearance.forced());
}

struct SettingsWindow(AnyWindowHandle);
impl Global for SettingsWindow {}

struct Settings {
    focus: FocusHandle,
    window: AnyWindowHandle,
    error: Option<String>,
    path: Result<PathBuf>,
    runtime: Profile,
    saved_runtime: Profile,
    runtime_report: Option<String>,
    runtime_path_error: Option<(vapoursynth::PathKind, String)>,
    testing_runtime: bool,
    runtime_advanced: bool,
    runtime_test_passed: Option<bool>,
    runtime_restart_needed: bool,
}

pub(crate) fn show(cx: &mut App) {
    if let Some(handle) = cx.try_global::<SettingsWindow>().map(|state| state.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(920.), px(640.)),
            cx,
        ))),
        window_min_size: Some(size(px(680.), px(440.))),
        ..crate::window::title_bar_options()
    };
    match open_window(options, cx, |window, cx| {
        window.set_window_title("Settings");
        observe_appearance(window, cx);
        cx.new(|cx| Settings::new(window, cx))
    }) {
        Ok((handle, _)) => cx.set_global(SettingsWindow(handle)),
        Err(err) => eprintln!("Could not open settings: {err:#}"),
    }
}

impl Settings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (runtime, runtime_report) = match Profile::load() {
            Ok(profile) => (profile, None),
            Err(error) => (
                Profile::default(),
                Some(format!("Could not read VapourSynth settings: {error:#}")),
            ),
        };
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| !this.confirm_runtime_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            focus,
            window: window.window_handle(),
            error: None,
            path: settings_path(),
            saved_runtime: runtime.clone(),
            runtime,
            runtime_report,
            runtime_path_error: None,
            testing_runtime: false,
            runtime_advanced: false,
            runtime_test_passed: None,
            runtime_restart_needed: false,
        }
    }

    fn change(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Preferences)) {
        let previous = Preferences::current(cx);
        let mut settings = previous;
        update(&mut settings);
        self.error = match self
            .path
            .as_ref()
            .map_err(|err| anyhow::anyhow!("{err:#}"))
            .and_then(|path| settings.save(path))
        {
            Ok(()) => {
                cx.set_global(settings);
                if previous.appearance != settings.appearance {
                    let handle = self.window;
                    cx.defer(move |cx| {
                        let forced = Preferences::current(cx).appearance.forced();
                        cx.set_window_appearance(forced);
                        _ = handle.update(cx, |_, window, cx| sync_appearance(window, cx));
                    });
                }
                if previous.appearance == settings.appearance {
                    let mode = Theme::global(cx).mode;
                    if previous.theme_for(mode) != settings.theme_for(mode) {
                        settings.theme_for(mode).apply(mode, cx);
                    }
                }
                if previous.font_size != settings.font_size {
                    cx.set_global(EditorZoom::default());
                }
                None
            }
            Err(err) => Some(format!("Could not save settings: {err:#}")),
        };
        cx.notify();
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let toggle = |get: fn(Preferences) -> bool, set: fn(&mut Preferences, bool)| {
            let view = view.clone();
            SettingField::switch(
                move |cx| get(Preferences::current(cx)),
                move |value, cx| {
                    view.update(cx, |this, cx| this.change(cx, |prefs| set(prefs, value)));
                },
            )
        };
        let indent_view = view.clone();
        let indent = SettingField::render(move |_, _, cx| {
            let view = indent_view.clone();
            let current = Preferences::current(cx).indent_width;
            div().flex().gap_1().children([2_usize, 4].map(|width| {
                let view = view.clone();
                Button::new(("settings-indent", width))
                    .ghost()
                    .small()
                    .label(format!("{width} spaces"))
                    .selected(width == current)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.change(cx, |prefs| prefs.indent_width = width);
                        })
                    })
            }))
        });
        let font_view = view.clone();
        let font_size = SettingField::number_input(
            NumberFieldOptions {
                min: f64::from(MIN_EDITOR_FONT),
                max: f64::from(MAX_EDITOR_FONT),
                step: 1.,
            },
            |cx| f64::from(Preferences::current(cx).font_size),
            move |size, cx| {
                if !size.is_finite() {
                    return;
                }
                font_view.update(cx, |this, cx| {
                    let size = size
                        .round()
                        .clamp(f64::from(MIN_EDITOR_FONT), f64::from(MAX_EDITOR_FONT))
                        as u8;
                    if size != Preferences::current(cx).font_size {
                        this.change(cx, |prefs| prefs.font_size = size);
                    }
                })
            },
        );
        let editor = SettingPage::new("Editor")
            .icon(assets::IconName::Code)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title("Editing")
                    .item(SettingItem::new("Font size", font_size).description(
                        "Saved size for script text, in pixels. Keyboard zoom is temporary.",
                    ))
                    .item(
                        SettingItem::new("Word wrap", toggle(|p| p.wrap, |p, v| p.wrap = v))
                            .description("Default for script tabs. Toggle wrapping for the current tab from Edit."),
                    )
                    .item(
                        SettingItem::new(
                            "Line numbers",
                            toggle(|p| p.line_numbers, |p, v| p.line_numbers = v),
                        )
                        .description("Show line numbers in the gutter."),
                    )
                    .item(
                        SettingItem::new(
                            "Indent guides",
                            toggle(|p| p.indent_guides, |p, v| p.indent_guides = v),
                        )
                        .description("Show vertical guides for indentation."),
                    )
                    .item(SettingItem::new("Show whitespace", toggle(|p| p.show_whitespace, |p, v| p.show_whitespace = v))
                        .description("Show visible marks for spaces and tabs."))
                    .item(
                        SettingItem::new("Indent width", indent)
                            .description("Default for new scripts and files without a detectable indentation style."),
                    ),
            );
        let appearance_view = view.clone();
        let theme_field = |mode| {
            let view = view.clone();
            SettingField::scrollable_dropdown(
                ThemeChoice::options(mode),
                move |cx| Preferences::current(cx).theme_for(mode).key(),
                move |name, cx| {
                    view.update(cx, |this, cx| {
                        this.change(cx, |prefs| {
                            let choice = ThemeChoice::from_key(name.as_ref(), mode);
                            if mode.is_dark() {
                                prefs.dark_theme = choice;
                            } else {
                                prefs.light_theme = choice;
                            }
                        })
                    })
                },
            )
        };
        let appearance = SettingPage::new("Appearance")
            .icon(assets::IconName::Palette)
            .resettable(false)
            .group(
                SettingGroup::new().title("Theme").item(
                    SettingItem::new(
                        "Color mode",
                        SettingField::dropdown(
                            [("system", "System"), ("light", "Light"), ("dark", "Dark")]
                                .map(|(key, label)| (key.into(), label.into()))
                                .into(),
                            |cx| Preferences::current(cx).appearance.key().into(),
                            move |mode, cx| {
                                appearance_view.update(cx, |this, cx| {
                                    this.change(cx, |prefs| {
                                        prefs.appearance = Appearance::from_key(mode.as_ref())
                                    });
                                })
                            },
                        ),
                    )
                    .description("System follows your desktop’s light or dark setting."),
                ),
            )
            .group(SettingGroup::new().title("Color themes")
                .description("Applies to the entire app. System mode switches between these choices automatically.")
                .item(SettingItem::new("Light theme", theme_field(ThemeMode::Light)))
                .item(SettingItem::new("Dark theme", theme_field(ThemeMode::Dark))));
        let playback = SettingGroup::new().title("Playback").item(
            SettingItem::new(
                "Catch-up playback",
                toggle(|p| p.catch_up, |p, v| p.catch_up = v),
            )
            .description("Skip late frames to stay closer to source timing."),
        );
        let preview = SettingPage::new("Preview")
            .icon(assets::IconName::Monitor)
            .resettable(false)
            .description("Defaults for new preview windows. Open previews keep their own settings.")
            .group(playback);
        let preview = if cfg!(target_os = "macos") {
            preview.group(
                SettingGroup::new().title("Display").item(
                    SettingItem::new(
                        "Automatic HDR",
                        toggle(|p| p.auto_hdr, |p, v| p.auto_hdr = v),
                    )
                    .description("Use native HDR when supported by the source and display."),
                ),
            )
        } else {
            preview
        };
        let preview = preview.group(
            SettingGroup::new().title("Dolby Vision").item(
                SettingItem::new(
                    "Allow approximate picture",
                    toggle(|p| p.approximate_dovi, |p, v| p.approximate_dovi = v),
                )
                .description("When a frame's enhancement layer is missing, show the base layer labeled \"DV · approximate\". Turn off to show an error instead. Applies when a preview is loaded or refreshed."),
            ),
        );
        let runtime = self.runtime_page(cx);
        let sidebar_radius = gpui_kit::component::window_corner_radii(window, cx).bottom_left;
        let pane = SettingsPane::new("vside-settings")
            .with_group_variant(GroupBoxVariant::Fill)
            .sidebar_width(px(210.))
            .when(sidebar_radius > px(0.), |pane| {
                pane.sidebar_style(&StyleRefinement::default().rounded_bl(sidebar_radius))
            })
            .page(editor)
            .page(appearance)
            .page(preview)
            .page(runtime);
        let title_bar = crate::window::inset_window_controls(TitleBar::new(), window, cx)
            .when(cfg!(target_os = "macos") && window.is_fullscreen(), |bar| {
                bar.pl_0()
            })
            .on_close_window(cx.listener(|this, _, window, cx| {
                if !this.confirm_runtime_close(window, cx) {
                    window.remove_window();
                }
            }))
            .child(div().text_sm().child("Settings"));
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .map(|view| crate::window::round_window_surface(view, window, cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &CloseDocument, window, cx| {
                cx.stop_propagation();
                if !this.confirm_runtime_close(window, cx) {
                    window.remove_window();
                }
            }))
            .child(title_bar)
            .child(div().flex_1().min_h_0().child(pane))
            .when_some(self.error.clone(), |root, error| {
                root.child(
                    div()
                        .absolute()
                        .bottom_4()
                        .left(px(226.))
                        .right_4()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().danger)
                        .bg(cx.theme().background)
                        .text_color(cx.theme().danger)
                        .p_3()
                        .child(error),
                )
            })
    }
}

#[cfg(test)]
mod tests;
