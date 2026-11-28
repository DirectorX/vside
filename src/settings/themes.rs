use gpui_kit::{
    App, SharedString,
    component::{Theme, ThemeConfig, ThemeMode, ThemeRegistry, ThemeSet},
};
use std::rc::Rc;

// The complete theme catalog shipped in GPUI Kit v0.10.0. See assets/themes/README.md.
macro_rules! packs {
    ($($name:literal),+ $(,)?) => { [$(include_str!(concat!("../../assets/themes/gpui-kit/", $name, ".json"))),+] };
}
const PACKS: [&str; 21] = packs!(
    "adventure",
    "alduin",
    "asciinema",
    "aurora",
    "ayu",
    "catppuccin",
    "everforest",
    "fahrenheit",
    "flexoki",
    "gruvbox",
    "harper",
    "hybrid",
    "jellybeans",
    "kibble",
    "macos-classic",
    "mellifluous",
    "molokai",
    "solarized",
    "spaceduck",
    "tokyonight",
    "twilight",
);

thread_local! {
    static CATALOG: Vec<Rc<ThemeConfig>> = {
        let mut themes = PACKS.iter().flat_map(|pack| {
            serde_json::from_str::<ThemeSet>(pack).expect("bundled GPUI Kit theme pack").themes
        }).map(Rc::new).collect::<Vec<_>>();
        themes.sort_by_cached_key(|theme| theme.name.to_lowercase());
        themes
    };
}

// Preferences are Copy; only stable theme names, never catalog indexes, are stored on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThemeChoice(Option<usize>);

impl ThemeChoice {
    pub(super) fn from_key(key: &str, mode: ThemeMode) -> Self {
        Self(CATALOG.with(|themes| {
            themes
                .iter()
                .position(|theme| theme.mode == mode && theme.name.as_ref() == key)
        }))
    }

    pub(super) fn key(self) -> SharedString {
        self.0.map_or_else(
            || "default".into(),
            |index| CATALOG.with(|themes| themes[index].name.clone()),
        )
    }

    pub(super) fn is_default(self) -> bool {
        self.0.is_none()
    }

    pub(super) fn options(mode: ThemeMode) -> Vec<(SharedString, SharedString)> {
        CATALOG.with(|themes| {
            std::iter::once(("default".into(), "Default".into()))
                .chain(
                    themes
                        .iter()
                        .filter(move |theme| theme.mode == mode)
                        .map(|theme| (theme.name.clone(), theme.name.clone())),
                )
                .collect()
        })
    }

    pub(super) fn apply(self, mode: ThemeMode, cx: &mut App) {
        if !cx.has_global::<Theme>() {
            Theme::change(mode, None, cx);
        }
        let registry = ThemeRegistry::global(cx);
        let default = if mode.is_dark() {
            registry.default_dark_theme()
        } else {
            registry.default_light_theme()
        };
        let config = self
            .0
            .and_then(|index| {
                CATALOG.with(|themes| {
                    themes
                        .get(index)
                        .filter(|theme| theme.mode == mode)
                        .cloned()
                })
            })
            .unwrap_or_else(|| default.clone());
        crate::window::install_theme(&config, cx);
    }
}
