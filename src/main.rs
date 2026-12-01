mod about;
mod app_menus;
mod editor;
mod preview;
mod recent;
mod services;
mod settings;
mod ui;
mod video;
mod window;

use app_menus::*;
use editor::{CloseGoal, Workspace};
use gpui_kit::*;
use std::{cell::RefCell, rc::Rc};

#[cfg(test)]
mod app_tests;

type DocumentHost = Rc<RefCell<Option<(AnyWindowHandle, WeakEntity<Workspace>)>>>;

fn existing_document_window(
    host: &DocumentHost,
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    let state = host.borrow();
    let (handle, weak) = state.as_ref()?;
    if !cx.windows().contains(handle) {
        return None;
    }
    weak.upgrade().map(|view| (*handle, view))
}

fn document_window(host: &DocumentHost, cx: &mut App) -> (AnyWindowHandle, Entity<Workspace>) {
    if let Some(existing) = existing_document_window(host, cx) {
        return existing;
    }
    let options = window::get_window_options(cx);
    let (handle, view) = open_window(options, cx, |window, cx| {
        settings::observe_appearance(window, cx);
        cx.activate(true);
        cx.new(|cx| {
            let mut workspace = Workspace::new(window, cx);
            workspace.remember_placement(window, cx);
            workspace
        })
    })
    .expect("Failed to open vside window");
    *host.borrow_mut() = Some((handle, view.downgrade()));
    (handle, view)
}

fn new_document_command(host: &DocumentHost, cx: &mut App) {
    let existing = existing_document_window(host, cx);
    let append = existing.is_some();
    let (handle, workspace) = existing.unwrap_or_else(|| document_window(host, cx));
    _ = handle.update(cx, |_, window, cx| {
        window.activate_window();
        // A fresh workspace already owns Untitled-1. Only append when reusing
        // an existing window; otherwise New would create two tabs.
        if append {
            workspace.update(cx, |this, cx| this.new_document(&NewDocument, window, cx));
        }
    });
}

fn open_document_command(host: &DocumentHost, cx: &mut App) {
    if let Some((handle, workspace)) = existing_document_window(host, cx) {
        _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |this, cx| this.open_document(&OpenDocument, window, cx));
        });
        return;
    }
    // With no document window, choose files first. Cancel must not create a
    // window or an untitled document; re-check the host after the picker.
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Open scripts".into()),
    });
    let host = host.clone();
    cx.spawn(async move |cx| match picker.await {
        Ok(Ok(Some(paths))) if !paths.is_empty() => cx.update(|cx| {
            let (handle, workspace) = document_window(&host, cx);
            _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                workspace.update(cx, |this, cx| this.open_paths(paths, window, cx));
            });
        }),
        Ok(Err(error)) => eprintln!("Open failed: {error}"),
        Err(error) => eprintln!("Open failed: {error}"),
        _ => {}
    })
    .detach();
}

fn open_recent_command(host: &DocumentHost, path: std::path::PathBuf, cx: &mut App) {
    if let Some((handle, workspace)) = existing_document_window(host, cx) {
        _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |this, cx| this.open_paths(vec![path], window, cx));
        });
        return;
    }
    // Same bounded, regular-file-only read as in-window opens, and never on
    // the UI thread: a recent entry may since have become a pipe or grown huge.
    let requested = path.clone();
    let loaded = cx
        .background_executor()
        .spawn(async move { editor::load_script(&requested) });
    let host = host.clone();
    cx.spawn(async move |cx| {
        let loaded = loaded.await;
        cx.update(|cx| match loaded {
            Ok((resolved, alias, source)) => {
                let (handle, workspace) = document_window(&host, cx);
                _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    workspace.update(cx, |this, cx| {
                        this.open_loaded_script(resolved, alias, source, window, cx)
                    });
                });
            }
            Err(error) => recent::show_open_error(&path, &error, cx),
        })
    })
    .detach();
}

fn register_quit_handler(host: &DocumentHost, cx: &mut App) {
    let host = host.clone();
    cx.on_action(move |_: &Quit, cx: &mut App| {
        let host = host.clone();
        // Global actions can run while their active window is already borrowed
        // for key/menu dispatch. Route after that update finishes.
        cx.defer(move |cx| {
            if let Some((handle, workspace)) = existing_document_window(&host, cx) {
                if let Err(error) = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    workspace.update(cx, |this, cx| {
                        this.request_close(CloseGoal::Quit, window, cx)
                    });
                }) {
                    // Never bypass document save safeguards on a dispatch error.
                    eprintln!("Could not dispatch quit: {error}");
                }
            } else {
                cx.quit();
            }
        });
    });
}

fn main() {
    let mode = std::env::args_os().nth(1);
    let report = match mode.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some(services::runtime::PROBE_ARG) => Some(services::runtime::probe()),
        Some("--check-vapoursynth") => {
            Some(services::runtime::Profile::load().and_then(|profile| profile.test()))
        }
        _ => None,
    };
    if let Some(report) = report {
        match report {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return;
    }
    // Resolve the runtime environment before constructing AppKit/GPUI or workers.
    if let Err(error) = services::runtime::prepare_launch() {
        eprintln!("VapourSynth runtime setup failed: {error}");
    }
    let application = application().with_assets(assets::AllAssets);
    let host = DocumentHost::default();
    let reopen = host.clone();
    application.on_reopen(move |cx| {
        let (handle, _) = document_window(&reopen, cx);
        _ = handle.update(cx, |_, window, _| window.activate_window());
    });
    let (open_files, files) = async_channel::unbounded();
    application.on_open_urls(move |urls| {
        let paths: Vec<_> = urls
            .into_iter()
            .filter_map(|url| url::Url::parse(&url).ok()?.to_file_path().ok())
            .collect();
        _ = open_files.try_send(paths);
    });
    application.run(move |cx| {
        init(cx);
        bind_keys(cx);
        recent::init(cx);
        refresh_app_menus(cx);
        cx.on_action(|_: &About, cx: &mut App| about::show(cx));
        settings::init(cx);
        cx.on_action(|_: &OpenSettings, cx: &mut App| cx.defer(settings::show));
        editor::init(cx);
        let (handle, workspace) = document_window(&host, cx);
        // File commands reach the document host even when a preview has focus.
        // A closed host is recreated for Dock/Finder and File > New/Open.
        macro_rules! forward {
            ($action:ty, $method:ident) => {{
                let host = host.clone();
                cx.on_action(move |action: &$action, cx: &mut App| {
                    let (handle, workspace) = document_window(&host, cx);
                    _ = handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        workspace.update(cx, |this, cx| this.$method(action, window, cx));
                    });
                });
            }};
        }
        let new_host = host.clone();
        cx.on_action(move |_: &NewDocument, cx: &mut App| new_document_command(&new_host, cx));
        let open_host = host.clone();
        cx.on_action(move |_: &OpenDocument, cx: &mut App| open_document_command(&open_host, cx));
        let recent_host = host.clone();
        cx.on_action(move |action: &OpenRecent, cx: &mut App| {
            let host = recent_host.clone();
            let path = action.0.clone();
            cx.defer(move |cx| open_recent_command(&host, path, cx));
        });
        cx.on_action(|_: &ClearRecent, cx: &mut App| recent::clear(cx));
        forward!(SaveDocument, save_document);
        forward!(SaveAllDocuments, save_all_documents);
        forward!(SaveDocumentAs, save_as);
        forward!(CloseDocument, close_document);
        let closed_tab_host = host.clone();
        cx.on_action(move |_: &ReopenClosedTab, cx: &mut App| {
            let host = closed_tab_host.clone();
            cx.defer(move |cx| {
                if !Workspace::can_reopen_tab(cx) {
                    return;
                }
                let (handle, workspace) = document_window(&host, cx);
                _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    workspace.update(cx, |this, cx| {
                        this.reopen_closed_tab(&ReopenClosedTab, window, cx)
                    });
                });
            });
        });
        forward!(NextDocument, next_document);
        forward!(PreviousDocument, previous_document);
        forward!(PreviewDocument, preview);
        register_quit_handler(&host, cx);
        let paths = std::env::args_os()
            .skip(1)
            .filter(|arg| !arg.to_string_lossy().starts_with('-'))
            .map(std::path::PathBuf::from)
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .collect();
        _ = handle.update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| this.open_paths(paths, window, cx))
        });
        cx.spawn(async move |cx| {
            while let Ok(paths) = files.recv().await {
                cx.update(|cx| {
                    let (handle, workspace) = document_window(&host, cx);
                    _ = handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        workspace.update(cx, |this, cx| this.open_paths(paths, window, cx));
                    });
                });
            }
        })
        .detach();
    });
}
