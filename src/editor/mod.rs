//! Script editing, document lifecycle, comparison, and session recovery.
mod comparison;
mod completion;
mod document;
mod python;
mod recovery;
mod signature;
mod workspace;

pub(crate) use document::opened_alias;
pub use workspace::{CloseGoal, Workspace};

pub fn init(cx: &mut gpui_kit::App) {
    completion::init(cx);
    match recovery::directory().and_then(recovery::Store::open) {
        Ok((store, pending)) => {
            if let Some(warning) = &store.startup_warning {
                cx.set_global(recovery::StartupIssue(warning.clone()));
            }
            cx.set_global(recovery::Recovery { store, pending });
        }
        Err(error) => {
            eprintln!("Session recovery unavailable: {error}");
            cx.set_global(recovery::StartupIssue(format!(
                "Session recovery unavailable: {error}"
            )));
        }
    }
}
