use super::{Preferences, Settings, SettingsWindow, show};
use gpui_kit::{
    AppContext, TestAppContext,
    component::{TitleBar, WindowExt},
    open_window,
};

#[gpui_kit::test]
fn runtime_result_opens_in_the_settings_dialog_layer(cx: &mut TestAppContext) {
    let handle = cx.update(|cx| {
        gpui_kit::init(cx);
        let (handle, _) = open_window(TitleBar::window_options(), cx, |window, cx| {
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap();
        handle
    });
    handle
        .update(cx, |_, window, cx| {
            assert!(!window.has_active_dialog(cx));
            super::vapoursynth::show_setup_report(
                Ok("Test frame rendered.\nPython 3.15.2\nPlugins: std, resize".into()),
                window,
                cx,
            );
            assert!(window.has_active_dialog(cx));
            assert_eq!(cx.windows().len(), 1);
        })
        .unwrap();
}

#[gpui_kit::test]
fn runtime_paths_validate_before_edit_and_dirty_settings_prompt_on_close(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (handle, view) = cx.update(|cx| {
        gpui_kit::init(cx);
        open_window(TitleBar::window_options(), cx, |window, cx| {
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap()
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |settings, cx| {
                use super::vapoursynth::PathKind;
                let initial = settings.runtime.clone();
                assert!(!settings.confirm_runtime_close(window, cx));
                assert!(
                    settings
                        .apply_runtime_paths(PathKind::Environment, vec![folder.path().into()])
                        .is_err()
                );
                assert_eq!(settings.runtime, initial);
                assert_eq!(settings.saved_runtime, initial);
                settings
                    .apply_runtime_paths(PathKind::Plugins, vec![folder.path().into()])
                    .unwrap();
                assert_ne!(settings.runtime, initial);
                assert!(settings.confirm_runtime_close(window, cx));
                assert!(window.has_active_dialog(cx));
                assert_eq!(settings.saved_runtime, initial);
            });
        })
        .unwrap();
}

#[gpui_kit::test]
fn appearance_persists_and_new_windows_respect_override(cx: &mut TestAppContext) {
    use super::{Appearance, observe_appearance};
    use gpui_kit::component::{Theme, ThemeMode};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let (_, view) = cx.update(|cx| {
        gpui_kit::init(cx);
        open_window(TitleBar::window_options(), cx, |window, cx| {
            observe_appearance(window, cx);
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap()
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.path = Ok(path.clone());
            view.change(cx, |prefs| prefs.appearance = Appearance::Dark);
        })
    });
    cx.run_until_parked();
    assert_eq!(
        Preferences::load(&path).unwrap().appearance,
        Appearance::Dark
    );
    cx.update(|cx| {
        assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
        open_window(TitleBar::window_options(), cx, |window, cx| {
            observe_appearance(window, cx);
            assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap();
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.change(cx, |prefs| prefs.appearance = Appearance::System)
        })
    });
    cx.run_until_parked();
    assert_eq!(
        Preferences::load(&path).unwrap().appearance,
        Appearance::System
    );
    cx.update(|cx| {
        assert_eq!(
            Theme::global(cx).mode,
            ThemeMode::from(cx.window_appearance())
        )
    });
}

#[gpui_kit::test]
fn independent_light_and_dark_themes_color_the_app_and_reset_to_default(cx: &mut TestAppContext) {
    use super::{Appearance, ThemeChoice, observe_appearance};
    use gpui_kit::component::{Theme, ThemeMode};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let (_, view) = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Preferences {
            appearance: Appearance::Dark,
            ..Preferences::default()
        });
        open_window(TitleBar::window_options(), cx, |window, cx| {
            observe_appearance(window, cx);
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap()
    });
    let normal_radius = gpui_kit::px(if cfg!(target_os = "macos") { 0. } else { 10. });
    let default_dark = cx.update(|cx| {
        assert_eq!(Theme::global(cx).window_radius, normal_radius);
        Theme::global(cx).background
    });
    let latte = ThemeChoice::from_key("Catppuccin Latte", ThemeMode::Light);
    let mocha = ThemeChoice::from_key("Catppuccin Mocha", ThemeMode::Dark);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.path = Ok(path.clone());
            view.change(cx, |prefs| prefs.light_theme = latte);
        })
    });
    cx.update(|cx| assert_eq!(Theme::global(cx).background, default_dark));
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.change(cx, |prefs| prefs.dark_theme = mocha)
        })
    });
    cx.update(|cx| {
        let theme = Theme::global(cx);
        assert_eq!(theme.highlight_theme.name, "Catppuccin Mocha");
        assert_eq!(theme.background, gpui_kit::rgb(0x181825).into());
        assert_ne!(theme.background, default_dark);
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.change(cx, |prefs| prefs.appearance = Appearance::Light)
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let theme = Theme::global(cx);
        assert_eq!(theme.highlight_theme.name, "Catppuccin Latte");
        assert_eq!(theme.window_radius, normal_radius);
        assert_eq!(theme.background, gpui_kit::rgb(0xe5e9ef).into());
    });
    let prefs = Preferences::load(&path).unwrap();
    assert_eq!((prefs.light_theme, prefs.dark_theme), (latte, mocha));
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.change(cx, |prefs| prefs.appearance = Appearance::System)
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let mode = ThemeMode::from(cx.window_appearance());
        assert_eq!(Theme::global(cx).mode, mode);
        assert_eq!(
            Theme::global(cx).highlight_theme.name,
            if mode.is_dark() {
                "Catppuccin Mocha"
            } else {
                "Catppuccin Latte"
            }
        );
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.change(cx, |prefs| {
                prefs.appearance = Appearance::Dark;
                prefs.dark_theme = ThemeChoice::default();
            })
        })
    });
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(Theme::global(cx).background, default_dark));
    assert_eq!(Preferences::load(&path).unwrap().light_theme, latte);
}

#[test]
fn catalog_lists_every_theme_in_its_own_mode_plus_default() {
    use super::ThemeChoice;
    use gpui_kit::component::ThemeMode::{Dark, Light};
    let light = ThemeChoice::options(Light);
    let dark = ThemeChoice::options(Dark);
    assert_eq!(light.len() + dark.len(), 38);
    assert_eq!(light[0].1.as_ref(), "Default");
    assert_eq!(dark[0].1.as_ref(), "Default");
    for name in [
        "Catppuccin Frappe",
        "Catppuccin Macchiato",
        "Catppuccin Mocha",
    ] {
        assert!(!ThemeChoice::from_key(name, Dark).is_default());
        assert!(ThemeChoice::from_key(name, Light).is_default());
    }
    assert!(!ThemeChoice::from_key("Catppuccin Latte", Light).is_default());
    assert!(ThemeChoice::from_key("Catppuccin Latte", Dark).is_default());
}

#[test]
fn preferences_persist_and_missing_keys_keep_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nested/settings.json");
    assert_eq!(Preferences::load(&path).unwrap(), Preferences::default());
    let prefs = Preferences {
        appearance: super::Appearance::Dark,
        light_theme: super::ThemeChoice::default(),
        dark_theme: super::ThemeChoice::from_key(
            "Catppuccin Mocha",
            gpui_kit::component::ThemeMode::Dark,
        ),
        font_size: 17,
        wrap: false,
        line_numbers: false,
        indent_guides: false,
        show_whitespace: true,
        indent_width: 2,
        catch_up: true,
        auto_hdr: false,
        approximate_dovi: false,
    };
    prefs.save(&path).unwrap();
    assert_eq!(Preferences::load(&path).unwrap(), prefs);
    std::fs::write(&path, r#"{"indent_width":999,"catch_up":true}"#).unwrap();
    assert_eq!(
        Preferences::load(&path).unwrap(),
        Preferences {
            catch_up: true,
            ..Preferences::default()
        }
    );
    std::fs::write(&path, b"[]").unwrap();
    assert!(Preferences::load(&path).is_err());
}

#[gpui_kit::test]
fn settings_reuses_window_and_writes_controls(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let handle = cx.update(|cx| {
        gpui_kit::init(cx);
        let (handle, view) = open_window(TitleBar::window_options(), cx, |window, cx| {
            cx.new(|cx| Settings::new(window, cx))
        })
        .unwrap();
        view.update(cx, |view, _| view.path = Ok(path.clone()));
        cx.set_global(SettingsWindow(handle));
        show(cx);
        assert_eq!(cx.windows().len(), 1);
        handle
    });
    handle
        .update(cx, |_, window, cx| {
            window.click("increment", cx);
            window.click(("settings-indent", 2_usize), cx);
            assert_eq!(Preferences::current(cx).indent_width, 2);
            assert_eq!(Preferences::load(&path).unwrap().indent_width, 2);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(Preferences::load(&path).unwrap().font_size, 14);
}
