//! Main editor window preferences, independent of document/session recovery.
use super::minimum_size;
use anyhow::{Context as _, Result};
use gpui_kit::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    normal: Bounds<Pixels>,
    maximized: bool,
}

impl Placement {
    fn updated(self, bounds: WindowBounds, maximized: bool, keep_position: bool) -> Self {
        if matches!(bounds, WindowBounds::Fullscreen(_)) {
            return self;
        }
        let mut next = self;
        next.maximized = maximized || matches!(bounds, WindowBounds::Maximized(_));
        if !next.maximized
            && let WindowBounds::Windowed(bounds) = bounds
        {
            let min = minimum_size();
            if bounds.size.width < min.width || bounds.size.height < min.height {
                return self;
            }
            next.normal.size = bounds.size;
            if keep_position {
                next.normal.origin = bounds.origin;
            }
        }
        next
    }

    fn load(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(4097)
            .read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= 4096, "Window placement file is too large");
        let data: Value = serde_json::from_slice(&bytes)?;
        let number = |key: &str| -> Result<Pixels> {
            let n = data[key]
                .as_f64()
                .filter(|n| n.abs() <= 100_000.)
                .context("Invalid geometry")?;
            Ok(px(n as f32))
        };
        let size = size(number("width")?, number("height")?);
        anyhow::ensure!(
            size.width > px(0.) && size.height > px(0.),
            "Invalid window size"
        );
        Ok(Self {
            normal: Bounds::new(point(number("x")?, number("y")?), size),
            maximized: data["maximized"].as_bool().unwrap_or(false),
        })
    }

    fn save(self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .context("Missing window preferences directory")?;
        std::fs::create_dir_all(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let bounds = self.normal;
        serde_json::to_writer_pretty(
            &mut staged,
            &json!({
                "x": f32::from(bounds.origin.x), "y": f32::from(bounds.origin.y),
                "width": f32::from(bounds.size.width), "height": f32::from(bounds.size.height),
                "maximized": self.maximized,
            }),
        )?;
        staged.persist(path)?;
        Ok(())
    }
}

fn path() -> Result<PathBuf> {
    // Test windows must not read or overwrite the real desktop preferences.
    if cfg!(test) {
        anyhow::bail!("Window placement disabled in tests");
    }
    Ok(crate::settings::settings_path()?.with_file_name("window.json"))
}

fn position_supported() -> bool {
    #[cfg(target_os = "linux")]
    return !std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
        && !std::env::var_os("XDG_SESSION_TYPE").is_some_and(|value| value == "wayland");
    #[cfg(not(target_os = "linux"))]
    true
}

fn fit(normal: Bounds<Pixels>, display: Bounds<Pixels>, keep_position: bool) -> Bounds<Pixels> {
    let min = minimum_size();
    let size = size(
        normal
            .size
            .width
            .max(min.width)
            .min(display.size.width.max(min.width)),
        normal
            .size
            .height
            .max(min.height)
            .min(display.size.height.max(min.height)),
    );
    let centered = display.origin
        + point(
            (display.size.width - size.width) / 2.,
            (display.size.height - size.height) / 2.,
        );
    let origin = if keep_position {
        point(
            normal.origin.x.clamp(
                display.left(),
                (display.right() - size.width).max(display.left()),
            ),
            normal.origin.y.clamp(
                display.top(),
                (display.bottom() - size.height).max(display.top()),
            ),
        )
    } else {
        centered
    };
    Bounds::new(origin, size)
}

pub(super) fn restore(default: Bounds<Pixels>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let Some(saved) = path().ok().and_then(|path| Placement::load(&path).ok()) else {
        return (WindowBounds::Windowed(default), None);
    };
    let positioned = position_supported();
    let display = positioned
        .then(|| {
            cx.displays()
                .into_iter()
                .find(|display| display.bounds().contains(&saved.normal.center()))
        })
        .flatten();
    let use_position = display.is_some();
    let display = display.or_else(|| cx.primary_display());
    let normal = display.as_ref().map_or(default, |display| {
        fit(saved.normal, display.visible_bounds(), use_position)
    });
    let bounds = if saved.maximized {
        WindowBounds::Maximized(normal)
    } else {
        WindowBounds::Windowed(normal)
    };
    (bounds, display.map(|display| display.id()))
}

pub(crate) struct PlacementTracker {
    path: PathBuf,
    current: Placement,
    persisted: Option<Placement>,
    pub(crate) pending: Option<gpui_kit::Task<()>>,
}

impl PlacementTracker {
    pub(crate) fn new(window: &Window) -> Option<Self> {
        let path = path().ok()?;
        let persisted = Placement::load(&path).ok();
        let current = persisted.unwrap_or(Placement {
            normal: window.window_bounds().get_bounds(),
            maximized: false,
        });
        Some(Self {
            path,
            current,
            persisted,
            pending: None,
        })
    }

    pub(crate) fn observe(&mut self, window: &Window) -> bool {
        if window.is_fullscreen() {
            return false;
        }
        let next = self.current.updated(
            window.window_bounds(),
            window.is_maximized(),
            position_supported(),
        );
        let changed = self.current != next;
        self.current = next;
        changed
    }

    pub(crate) fn flush(&mut self) {
        if self.persisted == Some(self.current) {
            return;
        }
        match self.current.save(&self.path) {
            Ok(()) => self.persisted = Some(self.current),
            Err(err) => eprintln!("Could not save vside window placement: {err:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_is_clamped_to_visible_display_and_can_ignore_position() {
        let display = Bounds::new(point(px(100.), px(80.)), size(px(1000.), px(800.)));
        let offscreen = Bounds::new(point(px(900.), px(-200.)), size(px(700.), px(900.)));
        let fitted = fit(offscreen, display, true);
        assert_eq!(
            fitted,
            Bounds::new(point(px(400.), px(80.)), size(px(700.), px(800.)))
        );
        assert_eq!(
            fit(offscreen, display, false).origin,
            point(px(250.), px(80.))
        );
    }

    #[test]
    fn maximized_and_fullscreen_do_not_replace_normal_geometry() {
        let normal = Bounds::new(point(px(200.), px(100.)), size(px(850.), px(650.)));
        let full = Bounds::new(point(px(0.), px(0.)), size(px(1600.), px(1200.)));
        let initial = Placement {
            normal,
            maximized: false,
        };
        let maximized = initial.updated(WindowBounds::Windowed(full), true, true);
        assert!(maximized.maximized);
        assert_eq!(maximized.normal, normal);
        assert_eq!(
            maximized.updated(WindowBounds::Fullscreen(full), false, true),
            maximized
        );
        let wayland = maximized.updated(WindowBounds::Windowed(full), false, false);
        assert!(!wayland.maximized);
        assert_eq!(wayland.normal.origin, normal.origin);
        assert_eq!(wayland.normal.size, full.size);
    }

    #[test]
    fn window_preferences_keep_normal_bounds_and_maximized_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let placement = Placement {
            normal: Bounds::new(point(px(-400.), px(30.)), size(px(850.), px(650.))),
            maximized: true,
        };
        placement.save(&path).unwrap();
        assert_eq!(Placement::load(&path).unwrap(), placement);
        std::fs::write(&path, "{\"width\":-50}").unwrap();
        assert!(Placement::load(&path).is_err());
    }
}
