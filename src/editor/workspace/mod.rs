use crate::{
    app_menus::*,
    editor::{
        document::{self, Document, DocumentId},
        python::{PythonAnalyzer, SyntaxDiagnostic},
        recovery as session,
        signature::ScriptEditor,
    },
    preview::{InsertCropSnippet, Preview},
    services::vapoursynth::ScriptSnapshot,
};
use gpui_kit::base::{
    InteractiveElementExt,
    input::{Diagnostic, DiagnosticSeverity, RopeExt},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, Sizable, TitleBar,
        button::{Button, ButtonVariants},
        input::{EditorState, InputEvent, TabSize},
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    *,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    time::Duration,
};

mod closed_tabs;
mod closing;
mod comments;
mod drop_paths;
mod external;
mod indentation;
mod line_edits;
mod navigation;
mod opening;
mod preview;
mod recovery;
mod render;
mod saving;
mod snippets;
mod tab_menu;

#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;

fn default_directory(launch: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    if let Some(directory) = launch
        && directory.parent().is_some()
        && !directory
            .ancestors()
            .any(|path| path.extension().is_some_and(|extension| extension == "app"))
    {
        return directory;
    }
    home.filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn initial_directory() -> PathBuf {
    // Capture before any VSScript evaluation can temporarily change process CWD.
    static DIRECTORY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            default_directory(
                std::env::current_dir().ok(),
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(PathBuf::from),
            )
        })
        .clone()
}

const STARTER: &str = "import vapoursynth as vs\n\ncore = vs.core\nclip = core.std.BlankClip(width=1280, height=720, length=120)\nclip.set_output()\n";

struct Buffer {
    document: Document,
    initial_placeholder: bool,
    editor: Entity<EditorState>,
    script_editor: Entity<ScriptEditor>,
    cursor_status: Entity<navigation::CursorStatus>,
    wrap_override: Option<bool>,
    indentation: indentation::Indentation,
    diagnostics: Vec<SyntaxDiagnostic>,
    completion: std::rc::Rc<super::completion::VapourSynthCompletion>,
    analysis: Option<Task<()>>,
    preview: Option<(AnyWindowHandle, WeakEntity<Preview>)>,
    preview_subscriptions: Vec<Subscription>,
    external: Option<document::DiskState>,
    comparison: Option<AnyWindowHandle>,
    _subscription: Subscription,
}

#[derive(Clone, Copy)]
pub enum CloseGoal {
    Tab(DocumentId),
    Window,
    Quit,
}

struct CloseRequest {
    serial: u64,
    goal: CloseGoal,
    discarded: HashMap<DocumentId, String>,
    checked_disk: HashMap<DocumentId, u64>,
}

#[derive(Clone)]
struct DragTab {
    workspace: EntityId,
    id: DocumentId,
    name: String,
}

impl Render for DragTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .max_w(px(240.))
            .truncate()
            .text_sm()
            .rounded_md()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.name.clone())
    }
}

pub struct Workspace {
    placement: Option<crate::window::PlacementTracker>,
    #[cfg(target_os = "linux")]
    menu: Entity<gpui_kit::component::menu::AppMenuBar>,
    buffers: Vec<Buffer>,
    active: usize,
    tab_scroll: gpui_kit::ScrollHandle,
    tab_drop_gap: Option<usize>,
    picker: Option<navigation::ActivePicker>,
    next_id: u64,
    untitled: usize,
    analyzer: PythonAnalyzer,
    directory: PathBuf,
    saving: HashSet<DocumentId>,
    save_all: Option<VecDeque<DocumentId>>,
    save_paths: HashMap<DocumentId, PathBuf>,
    closing: Option<CloseRequest>,
    close_serial: u64,
    error: Option<String>,
    focus: FocusHandle,
    disk_scanning: bool,
    open_queue: VecDeque<opening::Request>,
    opening: bool,
    restoring: bool,
    reloading: HashSet<DocumentId>,
    _disk_poll: Option<Task<()>>,
    _disk_activation: Option<Subscription>,
    recovery_store: Option<std::sync::Arc<session::Store>>,
    recovery_last: Option<session::Snapshot>,
    recovery_busy: bool,
    recovery_finishing: bool,
    _recovery_poll: Option<Task<()>>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut workspace = Self {
            placement: None,
            #[cfg(target_os = "linux")]
            menu: linux_menu_bar(cx),
            buffers: Vec::new(),
            active: 0,
            tab_scroll: gpui_kit::ScrollHandle::new(),
            tab_drop_gap: None,
            picker: None,
            next_id: 1,
            untitled: 0,
            analyzer: PythonAnalyzer::new(),
            directory: initial_directory(),
            saving: HashSet::new(),
            save_all: None,
            save_paths: HashMap::new(),
            closing: None,
            close_serial: 0,
            error: None,
            focus: cx.focus_handle(),
            disk_scanning: false,
            open_queue: VecDeque::new(),
            opening: false,
            restoring: false,
            reloading: HashSet::new(),
            _disk_poll: None,
            _disk_activation: None,
            recovery_store: cx
                .try_global::<session::Recovery>()
                .map(|state| state.store.clone()),
            recovery_last: None,
            recovery_busy: false,
            recovery_finishing: false,
            _recovery_poll: None,
        };
        cx.observe_global_in::<crate::settings::Preferences>(window, |this, window, cx| {
            let prefs = crate::settings::Preferences::current(cx);
            for buffer in &this.buffers {
                buffer.editor.update(cx, |editor, cx| {
                    editor.set_soft_wrap(buffer.wrap_override.unwrap_or(prefs.wrap), window, cx);
                    editor.set_line_number(prefs.line_numbers, window, cx);
                    editor.set_indent_guides(prefs.indent_guides, window, cx);
                    editor.set_show_whitespaces(prefs.show_whitespace, window, cx);
                    editor.set_tab_size(buffer.indentation.tab_size(prefs), cx);
                });
            }
        })
        .detach();
        workspace.add_buffer(None, STARTER.into(), window, cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| {
                if !this.has_changes(cx)
                    && !this.opening
                    && !this.restoring
                    && this.saving.is_empty()
                    && this.reloading.is_empty()
                    && this.recovery_store.is_none()
                    && this
                        .buffers
                        .iter()
                        .all(|buffer| buffer.document.path.is_none())
                {
                    this.close_previews(cx);
                    return true;
                }
                this.request_close(CloseGoal::Window, window, cx);
                false
            })
            .unwrap_or(true)
        });
        workspace.restore_session(window, cx);
        workspace.start_disk_monitor(window, cx);
        workspace.start_recovery_monitor(window, cx);
        if let Some(issue) = cx.try_global::<session::StartupIssue>() {
            workspace.error = Some(issue.0.clone());
        }
        workspace
    }

    fn index(&self, id: DocumentId) -> Option<usize> {
        self.buffers
            .iter()
            .position(|buffer| buffer.document.id == id)
    }
    fn current_id(&self) -> DocumentId {
        self.buffers[self.active].document.id
    }
    fn source(&self, index: usize, cx: &App) -> String {
        self.buffers[index].editor.read(cx).value().to_string()
    }
    fn dirty(&self, index: usize, cx: &App) -> bool {
        self.buffers[index].document.dirty(&self.source(index, cx))
    }
    fn has_changes(&self, cx: &App) -> bool {
        (0..self.buffers.len()).any(|index| self.dirty(index, cx))
    }

    fn add_buffer(
        &mut self,
        path: Option<PathBuf>,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        if path.is_none() {
            self.untitled += 1;
        }
        let document = Document::new(id, self.untitled, path, source.clone());
        let prefs = crate::settings::Preferences::current(cx);
        let mut indentation = indentation::Indentation::default();
        if document.path.is_some() {
            indentation.detected = self.analyzer.indent_width(&source);
        }
        let provider = std::rc::Rc::new(super::completion::VapourSynthCompletion::default());
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .soft_wrap(prefs.wrap)
                .searchable(true)
                .language("python")
                .line_number(prefs.line_numbers)
                .indent_guides(prefs.indent_guides)
                .show_whitespaces(prefs.show_whitespace)
                .tab_size(indentation.tab_size(prefs))
                .default_value(source.clone());
            editor.lsp_mut().completion_provider = Some(provider.clone());
            editor.lsp_mut().hover_provider = Some(provider.clone());
            editor.lsp_mut().completion_menu.max_width = px(440.);
            editor
                .lsp_mut()
                .set_completion_highlighter(std::rc::Rc::new(super::completion::highlight_prefix));
            editor
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let Some(index) = this.index(id) else {
                    return;
                };
                this.buffers[index].initial_placeholder = false;
                this.buffers[index].diagnostics.clear();
                this.buffers[index]
                    .completion
                    .set_diagnostic_ranges(Vec::new());
                this.notify_preview_source(id, cx);
                let delay = cx.background_executor().timer(Duration::from_millis(250));
                this.buffers[index].analysis = Some(cx.spawn(async move |this, cx| {
                    delay.await;
                    _ = this.update(cx, |this, cx| {
                        if let Some(index) = this.index(id) {
                            let source = this.source(index, cx);
                            this.update_diagnostics(index, &source, cx);
                        }
                    });
                }));
                cx.notify();
            },
        );
        let script_editor =
            cx.new(|cx| ScriptEditor::with_completion(editor.clone(), provider.clone(), cx));
        let workspace = cx.weak_entity();
        let cursor_status = cx.new(|cx| navigation::CursorStatus::new(&editor, workspace, cx));
        self.buffers.push(Buffer {
            document,
            initial_placeholder: id == 1,
            editor,
            script_editor,
            cursor_status,
            wrap_override: None,
            indentation,
            diagnostics: Vec::new(),
            completion: provider,
            analysis: None,
            preview: None,
            preview_subscriptions: Vec::new(),
            external: None,
            comparison: None,
            _subscription: subscription,
        });
        let index = self.buffers.len() - 1;
        self.update_diagnostics(index, &source, cx);
        self.activate(index, window, cx);
    }

    fn update_diagnostics(&mut self, index: usize, source: &str, cx: &mut Context<Self>) {
        let buffer = &mut self.buffers[index];
        buffer.diagnostics = self.analyzer.diagnostics(source);
        let mut ranges: Vec<_> = buffer
            .diagnostics
            .iter()
            .filter_map(|issue| {
                issue
                    .visible_range(source)
                    .map(|range| (range, issue.message))
            })
            .collect();
        ranges.sort_by_key(|(range, _)| (range.start, range.end));
        buffer
            .completion
            .set_diagnostic_ranges(ranges.iter().map(|(range, _)| range.clone()).collect());
        buffer.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&text);
                set.extend(ranges.into_iter().map(|(range, message)| {
                    Diagnostic::new(
                        text.offset_to_position(range.start)..text.offset_to_position(range.end),
                        message,
                    )
                    .with_severity(DiagnosticSeverity::Error)
                    .with_source("Python syntax")
                }));
            }
            editor.clear_diagnostic_popover(cx);
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn remember_placement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.placement = crate::window::PlacementTracker::new(window);
        cx.observe_window_bounds(window, |this, window, cx| {
            let Some(placement) = this.placement.as_mut() else {
                return;
            };
            if placement.observe(window) {
                placement.pending = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    _ = this.update(cx, |this, _| {
                        if let Some(placement) = this.placement.as_mut() {
                            placement.flush();
                        }
                    });
                }));
            }
        })
        .detach();
        cx.on_release(|this, _| {
            if let Some(placement) = this.placement.as_mut() {
                placement.flush();
            }
        })
        .detach();
        cx.on_app_quit(|this, _| {
            if let Some(placement) = this.placement.as_mut() {
                placement.flush();
            }
            std::future::ready(())
        })
        .detach();
    }

    fn tab_gap_at(&self, x: Pixels) -> usize {
        let x = x - self.tab_scroll.offset().x;
        (0..self.buffers.len())
            .find(|&index| {
                self.tab_scroll
                    .bounds_for_item(index)
                    .is_some_and(|bounds| x < bounds.center().x)
            })
            .unwrap_or(self.buffers.len())
    }

    fn move_tab(&mut self, id: DocumentId, gap: usize, cx: &mut Context<Self>) {
        let Some(from) = self.index(id) else { return };
        let gap = gap.min(self.buffers.len());
        let to = if from < gap { gap - 1 } else { gap };
        if from == to {
            return;
        }
        let active = self.current_id();
        let buffer = self.buffers.remove(from);
        self.buffers.insert(to, buffer);
        // Keep the same document, editor focus and preview ownership.
        self.active = self
            .index(active)
            .expect("active tab still exists after moving it");
        cx.notify();
    }

    fn toggle_word_wrap(
        &mut self,
        _: &ToggleWordWrap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default = crate::settings::Preferences::current(cx).wrap;
        let buffer = &mut self.buffers[self.active];
        let wrap = !buffer.wrap_override.unwrap_or(default);
        buffer.wrap_override = (wrap != default).then_some(wrap);
        buffer
            .editor
            .update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
    }

    fn change_font_zoom(cx: &mut Context<Self>, delta: i8) {
        use crate::settings::{EditorZoom, MAX_EDITOR_FONT, MIN_EDITOR_FONT};
        let current = EditorZoom::font_size(cx);
        let next = current
            .saturating_add_signed(delta)
            .clamp(MIN_EDITOR_FONT, MAX_EDITOR_FONT);
        if next != current {
            cx.set_global(EditorZoom(Some(next)));
        }
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        self.tab_scroll.scroll_to_item(index);
        self.buffers[index]
            .editor
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.error = None;
        self.check_disk(window, cx);
        cx.notify();
    }

    pub fn toggle_comment(
        &mut self,
        _: &ToggleComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffers[self.active].editor.update(cx, |editor, cx| {
            let source = editor.value().to_string();
            let selection = editor.selected_range();
            let reversed = editor.is_selection_reversed();
            let scroll = editor.scroll_offset();
            let edit = comments::toggle(&source, selection.clone());
            let utf16 = source[..edit.range.start].encode_utf16().count()
                ..source[..edit.range.end].encode_utf16().count();
            // Explicit replacement retains the original selection in undo history.
            // Cursor moves before/after keep this command separate from typing.
            editor.set_selected_range_with_direction(selection, reversed, cx);
            editor.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            editor.set_selected_range_with_direction(edit.selection, reversed, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        cx.notify();
    }

    pub fn new_document(&mut self, _: &NewDocument, window: &mut Window, cx: &mut Context<Self>) {
        for buffer in &mut self.buffers {
            buffer.initial_placeholder = false;
        }
        self.add_buffer(None, String::new(), window, cx);
    }

    pub fn open_document(&mut self, _: &OpenDocument, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open scripts".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Ok(Some(paths))) => this.open_paths(paths, window, cx),
                    Ok(Err(error)) => this.error = Some(format!("Open failed: {error}")),
                    Err(error) => this.error = Some(format!("Open failed: {error}")),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn document_paths(&self) -> Vec<PathBuf> {
        self.buffers
            .iter()
            .filter_map(|buffer| buffer.document.path.clone())
            .collect()
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in paths {
            self.queue_open(path, None);
        }
        self.start_open(window, cx);
    }

    /// `path` is the resolved file; `alias` is the symlinked path it was opened
    /// through, if any (see `document::opened_alias`).
    pub(crate) fn open_loaded_script(
        &mut self,
        path: PathBuf,
        alias: Option<PathBuf>,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.buffers.iter().position(|buffer| {
            buffer.document.path.as_ref() == Some(&path)
                || self.save_paths.get(&buffer.document.id) == Some(&path)
        }) {
            self.activate(index, window, cx);
        } else {
            // Consume the starter only after a successful read and before any user work.
            if self.buffers.len() == 1
                && self.buffers[0].initial_placeholder
                && self.buffers[0].document.path.is_none()
                && self.buffers[0].preview.is_none()
                && !self.dirty(0, cx)
                && self.saving.is_empty()
                && self.closing.is_none()
            {
                self.buffers.clear();
                self.active = 0;
                self.untitled = 0;
            }
            self.add_buffer(Some(path.clone()), source, window, cx);
            self.buffers.last_mut().unwrap().document.alias = alias.clone();
        }
        self.error = None;
        crate::recent::record(alias.as_ref().unwrap_or(&path), cx);
        cx.notify();
    }

    pub fn next_document(&mut self, _: &NextDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.activate((self.active + 1) % self.buffers.len(), window, cx);
    }
    pub fn previous_document(
        &mut self,
        _: &PreviousDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate(
            (self.active + self.buffers.len() - 1) % self.buffers.len(),
            window,
            cx,
        );
    }

    fn insert_crop_snippet(
        &mut self,
        id: DocumentId,
        snippet: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        if self.closing.is_some() {
            self.error = Some("Finish the close prompt before inserting crop code".into());
            cx.notify();
            return;
        }
        self.activate(index, window, cx);
        window.activate_window();
        self.buffers[index].editor.update(cx, |editor, cx| {
            let source = editor.value().to_string();
            let selection = editor.selected_range();
            let reversed = editor.is_selection_reversed();
            let (offset, replacement) = snippets::after_line(&source, selection.end, snippet);
            let utf16 = source[..offset].encode_utf16().count();
            editor.set_selected_range_with_direction(selection, reversed, cx);
            editor.replace_text_in_range(Some(utf16..utf16), &replacement, window, cx);
            let mut placeholders = replacement
                .match_indices("***CLIP***")
                .map(|(n, text)| offset + n..offset + n + text.len());
            if let Some(first) = placeholders.next() {
                editor.set_selected_range(first, cx);
                for range in placeholders {
                    editor.add_selection(range, cx);
                }
            } else {
                let end = offset + replacement.len();
                editor.set_selected_range(end..end, cx);
            }
            editor.focus(window, cx);
        });
        cx.notify();
    }
}
