//! GTK4 terminal view adapter. The embedding application supplies a PTY owner.
#![forbid(unsafe_code)]

// These headless tests drive callbacks attached to GLib's process-wide
// default context. Only one test thread can own and iterate it at a time.
#[cfg(test)]
static DEFAULT_CONTEXT_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

mod attachment;
pub use jterm_protocol::terminal::Attachment;
pub use jterm_protocol::terminal::RENDITION_CONCEALED;
mod command;
mod dialog_lifetime;
pub use dialog_lifetime::guard_dialog_teardown;
mod document;
pub mod document_find;
mod find;
mod finished_output;
mod history_checkpoint;
mod history_search;
mod inline_images;
#[cfg(target_os = "linux")]
mod renderer;
#[cfg(target_os = "linux")]
pub use renderer::prefer_cairo_renderer;
mod keyboard;
#[cfg(target_os = "linux")]
mod observer;
mod pane;
#[cfg(target_os = "linux")]
mod prepared_pty;
mod pty_dispatch;
#[cfg(target_os = "linux")]
mod runtime_launch;
#[cfg(target_os = "linux")]
mod runtime_observer;
#[cfg(target_os = "linux")]
mod runtime_shell;
#[cfg(target_os = "linux")]
mod runtime_timing;
pub mod search_results;
mod selection;
mod selection_reveal;
pub use selection_reveal::reveal_selected_card;
mod terminal_find;
mod text_link;
mod transcript;
mod view;
mod viewport;
mod workspace_viewport;
#[cfg(target_os = "linux")]
mod workspace_wake;
pub use workspace_viewport::{WorkspaceViewport, WorkspaceViewportInput};

#[cfg(target_os = "linux")]
pub use workspace_wake::WorkspaceChangeWatch;

pub use command::{
    clear_finished_text_matches, finished_text_at, paint_finished_text_matches,
    select_finished_text_bytes, supports_finished_command, FinishedTextView,
};
pub use document::DocumentView;
pub use find::{FindFrame, FindMatch, FindRegion, FindSnapshot, FindWindow};
pub use finished_output::{scroll_finished_output, FinishedOutputView};
pub use history_checkpoint::HistoryCheckpoint;
pub use inline_images::{InlineImageRequest, KittyScreenRouting, PendingInlineImage};
pub use jterm_engine::authenticated_boundaries;
pub use jterm_engine::frame::CellFrame;
pub use jterm_engine::grid::Color;
pub use jterm_engine::history_reflow::HistoryAnchor;
pub use jterm_engine::terminal::TranscriptAnchor;
pub use jterm_runtime::exit_status::PtyExit;
#[cfg(target_os = "linux")]
pub use jterm_runtime::shell_identity::ShellIdentityChannel;
#[cfg(target_os = "linux")]
pub use jterm_runtime::startup_status;
pub use jterm_runtime::terminal::{Pty, TerminalHandle, TerminalOutput, TerminalProfile};
pub use pane::{
    CursorColors, EmbeddedTerminal, LinkActions, PaneEvent, PlainLinkFinder, RetainedTextSource,
    TerminalPane, Theme,
};
#[cfg(target_os = "linux")]
pub use prepared_pty::{PreparedPtySession, WriteError};
pub use pty_dispatch::{PtyDispatch, PtyEvent};
#[cfg(target_os = "linux")]
pub use runtime_shell::RuntimeShell;
pub use terminal_find::{TerminalFind, TerminalFindStatus};
pub use transcript::{TranscriptRowChrome, TranscriptView, TranscriptZone, TranscriptZoneOrigin};
pub use view::{default_ansi_palette, is_terminal_text_view, terminal_view_selection};

/// Capabilities advertised by the shared standalone shell profile.
pub const CHILD_ENV: [(&str, &str); 3] = [("TERM", "dumb"), ("VTE_VERSION", ""), ("COLORTERM", "")];

/// Terminfo and color support used by ordinary shared panes and Vim9.
pub const INTERACTIVE_CHILD_ENV: [(&str, &str); 3] = [
    ("TERM", "xterm-256color"),
    ("VTE_VERSION", ""),
    ("COLORTERM", "truecolor"),
];

#[cfg(target_os = "linux")]
pub use runtime_observer::{ObserverFrame, RuntimeObserver};
