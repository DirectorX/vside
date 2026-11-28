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
mod comments;
mod drop_paths;
mod external;
mod indentation;
mod line_edits;
mod navigation;
mod preview;
mod recovery;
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

    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in paths {
            let path = if path.is_absolute() {
                path
            } else {
                self.directory.join(path)
            };
            match std::fs::canonicalize(&path) {
                Ok(path) => {
                    if let Some(index) = self.buffers.iter().position(|buffer| {
                        buffer.document.path.as_ref() == Some(&path)
                            || self.save_paths.get(&buffer.document.id) == Some(&path)
                    }) {
                        self.activate(index, window, cx);
                        crate::recent::record(&path, cx);
                        continue;
                    }
                    match std::fs::read_to_string(&path) {
                        Ok(source) => self.open_loaded_script(path, source, window, cx),
                        Err(error) => self.error = Some(format!("{}: {error}", path.display())),
                    }
                }
                Err(error) => self.error = Some(format!("{}: {error}", path.display())),
            }
        }
        cx.notify();
    }

    pub(crate) fn open_loaded_script(
        &mut self,
        path: PathBuf,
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
        }
        self.error = None;
        crate::recent::record(&path, cx);
        cx.notify();
    }

    pub fn save_document(&mut self, _: &SaveDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.save(self.current_id(), false, window, cx);
    }
    pub fn save_as(&mut self, _: &SaveDocumentAs, window: &mut Window, cx: &mut Context<Self>) {
        self.save(self.current_id(), true, window, cx);
    }

    pub fn save_all_documents(
        &mut self,
        _: &SaveAllDocuments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.save_all.is_some()
            || self.closing.is_some()
            || !self.saving.is_empty()
            || !self.reloading.is_empty()
        {
            return;
        }
        let queue: VecDeque<_> = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(index, _)| self.dirty(*index, cx))
            .map(|(_, buffer)| buffer.document.id)
            .collect();
        if !queue.is_empty() {
            self.save_all = Some(queue);
            self.advance_save_all(window, cx);
        }
    }

    fn advance_save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(id) = self.save_all.as_mut().and_then(VecDeque::pop_front) {
            if self.index(id).is_some_and(|index| self.dirty(index, cx)) {
                if self.reloading.contains(&id) {
                    self.save_all = None;
                    self.error = Some("Save All stopped: a tab is reloading".into());
                    cx.notify();
                    return;
                }
                self.start_save(id, false, window, cx);
                return;
            }
        }
        self.save_all = None;
    }

    fn stop_save_flow(&mut self) -> bool {
        self.closing = None;
        self.save_all.take().is_some()
    }

    fn save(&mut self, id: DocumentId, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_all.is_none() {
            self.start_save(id, save_as, window, cx);
        }
    }

    fn start_save(
        &mut self,
        id: DocumentId,
        save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving.contains(&id) || self.reloading.contains(&id) {
            return;
        }
        let Some(index) = self.index(id) else {
            return;
        };
        if !save_as && let Some(path) = self.buffers[index].document.path.clone() {
            self.write(id, path, window, cx);
            return;
        }
        let document = &self.buffers[index].document;
        let directory = document
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .unwrap_or(&self.directory);
        let picker = cx.prompt_for_new_path(directory, Some(&document.name()));
        self.saving.insert(id);
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.saving.remove(&id);
                match result {
                    Ok(Ok(Some(path))) => this.write(id, path, window, cx),
                    Ok(Ok(None)) => {
                        this.stop_save_flow();
                    }
                    _ => {
                        this.error = Some("Save dialog failed".into());
                        this.stop_save_flow();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn write(
        &mut self,
        id: DocumentId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        let path = if path.is_absolute() {
            path
        } else {
            self.directory.join(path)
        };
        // Resolve the directory, never a newly swapped-in leaf symlink.
        let path = if self.buffers[index].document.path.as_ref() == Some(&path) {
            path
        } else {
            path.parent()
                .and_then(|parent| parent.canonicalize().ok())
                .zip(path.file_name())
                .map(|(parent, name)| parent.join(name))
                .unwrap_or(path)
        };
        if self.buffers.iter().any(|buffer| {
            buffer.document.id != id
                && (buffer.document.path.as_ref() == Some(&path)
                    || self.save_paths.get(&buffer.document.id) == Some(&path))
        }) {
            self.error = Some("That file is already open in another tab".into());
            self.stop_save_flow();
            cx.notify();
            return;
        }
        let source = self.source(index, cx);
        let own_path = self.buffers[index].document.path.as_ref() == Some(&path);
        let expected = if own_path {
            self.buffers[index]
                .document
                .disk
                .clone()
                .unwrap_or(document::DiskState::Missing)
        } else {
            document::DiskState::Missing
        };
        self.saving.insert(id);
        self.save_paths.insert(id, path.clone());
        self.checked_write(
            external::WriteRequest {
                id,
                path,
                source,
                expected,
                own_path,
            },
            window,
            cx,
        );
    }

    pub fn close_document(
        &mut self,
        _: &CloseDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::about::close_if_active() {
            return;
        }
        self.request_close(CloseGoal::Tab(self.current_id()), window, cx);
    }

    pub fn request_close(&mut self, goal: CloseGoal, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing.is_some() {
            return;
        }
        if self.save_all.is_some() || !self.saving.is_empty() || !self.reloading.is_empty() {
            self.error = Some("Wait for saving or reloading to finish before closing".into());
            cx.notify();
            return;
        }
        self.close_serial += 1;
        self.closing = Some(CloseRequest {
            serial: self.close_serial,
            goal,
            discarded: HashMap::new(),
            checked_disk: HashMap::new(),
        });
        self.advance_close(window, cx);
    }

    fn advance_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_finishing {
            return;
        }
        if !self.saving.is_empty() || !self.reloading.is_empty() {
            return;
        }
        if self.check_clean_before_close(window, cx) {
            return;
        }
        let Some(request) = &self.closing else {
            return;
        };
        let goal = request.goal;
        let serial = request.serial;
        let next = self
            .buffers
            .iter()
            .enumerate()
            .find(|(index, buffer)| {
                let relevant = match goal {
                    CloseGoal::Tab(id) => buffer.document.id == id,
                    _ => true,
                };
                let source = self.source(*index, cx);
                relevant
                    && buffer.document.dirty(&source)
                    && request.discarded.get(&buffer.document.id) != Some(&source)
            })
            .map(|(_, buffer)| buffer.document.id);
        if let Some(id) = next {
            let index = self.index(id).unwrap();
            let source = self.source(index, cx);
            let prompt = window.prompt(
                PromptLevel::Warning,
                &format!("Save changes to {}?", self.buffers[index].document.name()),
                Some("Unsaved changes will be lost if you discard them."),
                &["Save", "Cancel", "Discard"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let answer = prompt.await;
                _ = this.update_in(cx, |this, window, cx| {
                    if this
                        .closing
                        .as_ref()
                        .is_none_or(|request| request.serial != serial)
                    {
                        return;
                    }
                    match answer {
                        Ok(0) => this.save(id, false, window, cx),
                        Ok(2) => {
                            if let Some(request) = &mut this.closing {
                                request.discarded.insert(id, source);
                            }
                            this.advance_close(window, cx);
                        }
                        _ => this.closing = None,
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        if self.finish_recovery_before_close(goal, serial, window, cx) {
            return;
        }
        self.complete_close(goal, window, cx);
    }

    fn complete_close(&mut self, goal: CloseGoal, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(goal, CloseGoal::Tab(_)) || self.buffers.len() == 1 {
            self._recovery_poll = None;
        }
        self.closing = None;
        match goal {
            CloseGoal::Tab(id) => {
                if let Some(index) = self.index(id) {
                    self.remember_closed_tab(index, cx);
                    if let Some((handle, _)) = &self.buffers[index].preview {
                        _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    if let Some(handle) = self.buffers[index].comparison {
                        _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    self.buffers.remove(index);
                    if self.buffers.is_empty() {
                        window.remove_window();
                        return;
                    } else {
                        let active = if index < self.active {
                            self.active - 1
                        } else {
                            self.active.min(self.buffers.len() - 1)
                        };
                        self.activate(active, window, cx);
                    }
                }
            }
            CloseGoal::Window => {
                self.close_previews(cx);
                window.remove_window();
            }
            CloseGoal::Quit => cx.quit(),
        }
        cx.notify();
    }

    fn close_previews(&self, cx: &mut App) {
        for buffer in &self.buffers {
            if let Some(handle) = buffer.comparison {
                _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            if let Some((handle, _)) = &buffer.preview {
                _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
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

impl Workspace {
    fn title_bar_left(&self, cx: &App) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        {
            let _ = cx;
            div().flex_1().min_w_0().h_full().child(self.menu.clone())
        }
        #[cfg(not(target_os = "linux"))]
        div()
            .flex_1()
            .text_size(px(12.))
            .text_color(cx.theme().muted_foreground)
            .id("editor-window-title")
            .test_support()
            .child("vside")
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title_bar = TitleBar::new();
        #[cfg(target_os = "linux")]
        let title_bar = {
            let workspace = cx.weak_entity();
            title_bar.on_close_window(move |_, window, cx| {
                _ = workspace.update(cx, |workspace, cx| {
                    workspace.request_close(CloseGoal::Window, window, cx);
                });
            })
        };
        let title_bar = if cfg!(target_os = "macos") && window.is_fullscreen() {
            title_bar.pl_0()
        } else {
            title_bar
        };
        let title_bar = crate::window::inset_window_controls(title_bar, window, cx);
        let dirty = self.dirty(self.active, cx);
        let buffer = &self.buffers[self.active];
        let script_editor = buffer.script_editor.clone();
        let disk_banner = self.disk_banner(cx);
        let diagnostics = buffer.diagnostics.clone();
        let id = buffer.document.id;
        window.set_window_edited(dirty);
        window.set_document_path(buffer.document.path.as_deref());
        let tabs: Vec<_> = self
            .buffers
            .iter()
            .enumerate()
            .map(|(index, buffer)| {
                let id = buffer.document.id;
                let dirty = self.dirty(index, cx);
                let active = index == self.active;
                let tab_owner = cx.weak_entity();
                let name = buffer.document.name();
                let tab_tip = buffer
                    .document
                    .path
                    .as_ref()
                    .map_or_else(|| name.clone(), |path| path.display().to_string());
                let tab_tip = if dirty {
                    format!("{tab_tip} · Unsaved")
                } else {
                    tab_tip
                };
                div()
                    .id(("tab", id as usize))
                    .test_support()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .px_3()
                    .h(px(32.))
                    .min_w(px(140.))
                    .max_w(px(240.))
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .tooltip(move |window, cx| Tooltip::new(tab_tip.clone()).build(window, cx))
                    .relative()
                    .bg(if active {
                        cx.theme().background
                    } else {
                        cx.theme().title_bar
                    })
                    .text_color(if active {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .when(active, |label| label.font_weight(FontWeight::MEDIUM))
                            .truncate()
                            .child(name.clone()),
                    )
                    .when(dirty, |tab| {
                        tab.child(
                            div()
                                .size(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(cx.theme().foreground),
                        )
                    })
                    .child(
                        Button::new(("close-tab", id as usize))
                            .icon(Icon::new(assets::IconName::X).size(px(12.)))
                            .ghost()
                            .tooltip(if dirty {
                                "Unsaved · Close tab"
                            } else {
                                "Close tab"
                            })
                            .xsmall()
                            .size(px(20.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(CloseGoal::Tab(id), window, cx);
                            })),
                    )
                    .when(
                        cx.has_active_drag()
                            && (self.tab_drop_gap == Some(index)
                                || (index + 1 == self.buffers.len()
                                    && self.tab_drop_gap == Some(index + 1))),
                        |tab| {
                            let marker = div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(cx.theme().drag_border);
                            tab.child(if self.tab_drop_gap == Some(index) {
                                marker.left_0()
                            } else {
                                marker.right_0()
                            })
                        },
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.request_close(CloseGoal::Tab(id), window, cx);
                        }),
                    )
                    .on_drag(
                        DragTab {
                            workspace: cx.entity_id(),
                            id,
                            name,
                        },
                        |tab, _, _, cx| {
                            cx.stop_propagation();
                            cx.new(|_| tab.clone())
                        },
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(index) = this.index(id) {
                            this.activate(index, window, cx);
                        }
                    }))
                    .context_menu(move |menu, _, cx| tab_menu::build(menu, &tab_owner, id, cx))
            })
            .collect();
        let diagnostic_owner = cx.weak_entity();
        let syntax_status = Button::new("syntax-status")
            .ghost()
            .small()
            .h(px(20.))
            .icon(if diagnostics.is_empty() {
                assets::IconName::CircleCheck
            } else {
                assets::IconName::CircleAlert
            })
            .label(match diagnostics.len() {
                0 => "No syntax errors".into(),
                1 => "1 syntax error".into(),
                count => format!("{count} syntax errors"),
            })
            .accessibility_label("Python syntax diagnostics")
            .tooltip(if diagnostics.is_empty() {
                "No Python syntax errors"
            } else {
                "Show Python syntax errors"
            })
            .dropdown_menu(move |menu, _, cx| {
                let Some(owner) = diagnostic_owner.upgrade() else {
                    return menu;
                };
                let Some(index) = owner.read(cx).index(id) else {
                    return menu;
                };
                let source = std::sync::Arc::new(owner.read(cx).source(index, cx));
                let issues = PythonAnalyzer::new().diagnostics(&source);
                if issues.is_empty() {
                    return menu.item(PopupMenuItem::new("No Python syntax errors").disabled(true));
                }
                issues.into_iter().fold(menu, |menu, issue| {
                    let weak = diagnostic_owner.clone();
                    let source = source.clone();
                    menu.item(
                        PopupMenuItem::new(format!("Line {} · {}", issue.line, issue.message))
                            .on_click(move |_, window, cx| {
                                _ = weak.update(cx, |this, cx| {
                                    if this.current_id() != id
                                        || this.source(this.active, cx) != *source
                                    {
                                        return;
                                    }
                                    let offset = issue.offset;
                                    this.buffers[this.active].editor.update(cx, |editor, cx| {
                                        editor.set_selected_range(offset..offset, cx);
                                        editor.focus(window, cx);
                                    });
                                });
                            }),
                    )
                })
            });
        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .map(|view| crate::window::round_window_surface(view, window, cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::new_document))
            .on_action(cx.listener(Self::open_document))
            .on_action(cx.listener(Self::save_document))
            .on_action(cx.listener(|this, action: &SaveAllDocuments, window, cx| {
                cx.stop_propagation();
                this.save_all_documents(action, window, cx);
            }))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::close_document))
            .on_action(cx.listener(|this, action: &ReopenClosedTab, window, cx| {
                cx.stop_propagation();
                this.reopen_closed_tab(action, window, cx);
            }))
            .on_action(cx.listener(Self::switch_tab))
            .on_action(cx.listener(Self::next_document))
            .on_action(cx.listener(Self::previous_document))
            .on_action(cx.listener(Self::preview))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(|this, _: &DuplicateLines, window, cx| {
                this.edit_lines(line_edits::LineCommand::Duplicate, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLinesUp, window, cx| {
                this.edit_lines(line_edits::LineCommand::Up, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLinesDown, window, cx| {
                this.edit_lines(line_edits::LineCommand::Down, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteLines, window, cx| {
                this.edit_lines(line_edits::LineCommand::Delete, window, cx)
            }))
            .on_action(cx.listener(Self::go_to_line))
            .on_action(cx.listener(Self::go_to_symbol))
            .on_action(cx.listener(Self::toggle_word_wrap))
            .on_action(
                cx.listener(|_, _: &IncreaseEditorFont, _, cx| Self::change_font_zoom(cx, 1)),
            )
            .on_action(
                cx.listener(|_, _: &DecreaseEditorFont, _, cx| Self::change_font_zoom(cx, -1)),
            )
            .on_action(cx.listener(|_, _: &ResetEditorZoom, _, cx| {
                cx.set_global(crate::settings::EditorZoom::default())
            }))
            .child(
                title_bar.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .h_full()
                        .gap_1()
                        .pr_2()
                        .child(self.title_bar_left(cx))
                        .child(
                            crate::ui::icon_button(
                                "preview",
                                assets::IconName::Play,
                                if cfg!(target_os = "macos") {
                                    "Preview · ⌘R"
                                } else {
                                    "Preview · Ctrl+R"
                                },
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| this.preview(&PreviewDocument, window, cx),
                            )),
                        ),
                ),
            )
            .child(
                div()
                    .id("document-tabs")
                    .flex()
                    .h(px(32.))
                    .bg(cx.theme().title_bar)
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .id("document-tab-list")
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.tab_scroll)
                            .on_drag_move(cx.listener(
                                |this, event: &DragMoveEvent<DragTab>, _, cx| {
                                    let gap = (event.drag(cx).workspace == cx.entity_id()
                                        && event.bounds.contains(&event.event.position))
                                    .then(|| this.tab_gap_at(event.event.position.x));
                                    if this.tab_drop_gap != gap {
                                        this.tab_drop_gap = gap;
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_drop(cx.listener(|this, tab: &DragTab, window, cx| {
                                if tab.workspace == cx.entity_id() {
                                    this.tab_drop_gap = None;
                                    this.move_tab(
                                        tab.id,
                                        this.tab_gap_at(window.mouse_position().x),
                                        cx,
                                    );
                                    cx.notify();
                                }
                            }))
                            .children(tabs)
                            .child(div().id("new-tab-space").flex_1().h_full().on_double_click(
                                cx.listener(|this, _, window, cx| {
                                    this.new_document(&NewDocument, window, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .px_1()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .child(
                                crate::ui::icon_button(
                                    "new-tab",
                                    assets::IconName::Plus,
                                    if cfg!(target_os = "macos") {
                                        "New tab · ⌘N"
                                    } else {
                                        "New tab · Ctrl+N"
                                    },
                                )
                                .accessibility_label("New tab")
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.new_document(&NewDocument, window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .when_some(disk_banner, |view, banner| view.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .child(
                        div()
                            .id("editor-drop-target")
                            .size_full()
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                match drop_paths::quoted_paths(paths.paths()) {
                                    Ok(text) if !text.is_empty() => {
                                        let editor = this.buffers[this.active].editor.clone();
                                        drop_paths::insert_at_drop(
                                            editor,
                                            text,
                                            window.mouse_position(),
                                            window,
                                            cx,
                                        );
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        this.error = Some(error.into());
                                        cx.notify();
                                    }
                                }
                                cx.stop_propagation();
                            }))
                            .child(script_editor),
                    ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .text_sm()
                        .child(error)
                        .child(
                            Button::new("dismiss-error")
                                .icon(assets::IconName::X)
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("status-bar")
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(24.))
                    .px_3()
                    .gap_3()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_color(cx.theme().muted_foreground)
                    .text_size(px(11.))
                    .child(syntax_status)
                    .child(if dirty {
                        "Unsaved"
                    } else if buffer.document.path.is_some() {
                        "Saved"
                    } else {
                        "Untitled"
                    })
                    .child(div().flex_1())
                    .child(buffer.cursor_status.clone())
                    .child("Python")
                    .child(self.indentation_status(cx)),
            )
            .children(self.picker_overlay(window, cx))
    }
}
