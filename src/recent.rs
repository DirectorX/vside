use anyhow::{Context, Result};
use gpui_kit::{
    App, AppContext, BorrowAppContext, Bounds, Context as ViewContext, Global, IntoElement,
    ParentElement, PromptLevel, Render, Styled, Window, WindowBounds, WindowOptions, div,
    open_window, px, size,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: usize = 10;
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Default)]
struct Recent {
    paths: Vec<PathBuf>,
    storage: Option<PathBuf>,
}
impl Global for Recent {}

impl Recent {
    fn load(path: &Path) -> Result<Vec<PathBuf>> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Recent files list is too large"
        );
        let mut paths = Vec::new();
        for path in serde_json::from_slice::<Vec<PathBuf>>(&bytes)? {
            if path.is_absolute() && !paths.contains(&path) {
                paths.push(path);
                if paths.len() == LIMIT {
                    break;
                }
            }
        }
        Ok(paths)
    }

    fn save(&self) -> Result<()> {
        let Some(path) = &self.storage else {
            return Ok(());
        };
        let data = serde_json::to_vec(&self.paths)?;
        anyhow::ensure!(
            data.len() as u64 <= MAX_BYTES,
            "Recent files list is too large"
        );
        let parent = path.parent().context("Missing recent files directory")?;
        std::fs::create_dir_all(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut staged, &data)?;
        staged.as_file().sync_all()?;
        staged.persist(path)?;
        Ok(())
    }

    fn record(&mut self, path: &Path) -> bool {
        if !path.is_absolute()
            || path.to_str().is_none()
            || self.paths.first().is_some_and(|p| p == path)
        {
            return false;
        }
        self.paths.retain(|p| p != path);
        self.paths.insert(0, path.to_path_buf());
        self.paths.truncate(LIMIT);
        true
    }
}

pub(crate) fn init(cx: &mut App) {
    let storage = crate::settings::settings_path()
        .ok()
        .map(|path| path.with_file_name("recent.json"));
    let paths = storage
        .as_deref()
        .map(Recent::load)
        .transpose()
        .unwrap_or_else(|error| {
            eprintln!("Could not load recent files: {error:#}");
            None
        })
        .unwrap_or_default();
    cx.set_global(Recent { paths, storage });
}

pub(crate) fn paths(cx: &App) -> &[PathBuf] {
    cx.try_global::<Recent>()
        .map_or(&[], |recent| recent.paths.as_slice())
}

pub(crate) fn record(path: &Path, cx: &mut App) {
    update(cx, |recent| recent.record(path));
}

pub(crate) fn clear(cx: &mut App) {
    update(cx, |recent| {
        let changed = !recent.paths.is_empty();
        recent.paths.clear();
        changed
    });
}

fn update(cx: &mut App, change: impl FnOnce(&mut Recent) -> bool) {
    if !cx.has_global::<Recent>() {
        return;
    }
    let changed = cx.update_global::<Recent, _>(|recent, _| {
        if !change(recent) {
            return false;
        }
        if let Err(error) = recent.save() {
            eprintln!("Could not save recent files: {error:#}");
        }
        true
    });
    if changed {
        cx.defer(crate::app_menus::refresh_app_menus);
    }
}

pub(crate) fn show_open_error(path: &Path, error: &anyhow::Error, cx: &mut App) {
    let detail = format!("{}\n{error:#}", path.display());
    let handle = cx.active_window().or_else(|| cx.windows().first().copied());
    if let Some(handle) = handle
        && handle
            .update(cx, |_, window, cx| {
                drop(window.prompt(
                    PromptLevel::Warning,
                    "Could not open recent script",
                    Some(&detail),
                    &["OK"],
                    cx,
                ));
            })
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(440.), px(160.)),
            cx,
        ))),
        ..WindowOptions::default()
    };
    _ = open_window(options, cx, |window, cx| {
        window.set_window_title("Could not open recent script");
        cx.new(|_| OpenError(detail))
    });
}

struct OpenError(String);
impl Render for OpenError {
    fn render(&mut self, _: &mut Window, cx: &mut ViewContext<Self>) -> impl IntoElement {
        use gpui_kit::component::{ActiveTheme, button::Button};
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.0.clone())
            .child(
                Button::new("recent-error-close")
                    .label("OK")
                    .on_click(|_, window, _| window.remove_window()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_deduplicates_caps_and_persists_clear() {
        let temp = tempfile::tempdir().unwrap();
        let storage = temp.path().join("state/recent.json");
        assert!(Recent::load(&storage).unwrap().is_empty());
        let mut history = Recent {
            paths: Vec::new(),
            storage: Some(storage.clone()),
        };
        for i in 0..12 {
            assert!(history.record(&temp.path().join(format!("{i}.vpy"))));
        }
        let promoted = temp.path().join("9.vpy");
        assert!(history.record(&promoted));
        assert!(!history.record(&promoted));
        assert_eq!(history.paths.len(), LIMIT);
        assert_eq!(history.paths[0], promoted);
        assert_eq!(history.paths.iter().filter(|&p| p == &promoted).count(), 1);
        history.save().unwrap();
        assert_eq!(Recent::load(&storage).unwrap(), history.paths);
        history.paths.clear();
        history.save().unwrap();
        assert!(Recent::load(&storage).unwrap().is_empty());
    }
}
