//! UI-independent core shared by the jterm family of terminal emulators.
//!
//! Everything here must stay free of GTK/relm4/egui/iced dependencies so any
//! frontend can link it. App-specific branding (notification app name, icon)
//! is injected once at startup via [`identity::init`] instead of hardcoding a
//! binary name in shared code.

pub mod agent;
pub mod agent_sessions;
pub mod agent_task;
pub mod agent_workspace;
pub mod ai;
pub mod artifact_uri;
pub mod atomic_file;
pub use jterm_engine::block_contract;
pub mod bottom_bar;
pub mod bounded_json;
pub mod char_width;
pub mod chat_mode;
pub mod child_env;
pub mod click_cursor;
pub mod codex_conversation;
#[cfg(unix)]
pub mod codex_ide;
#[cfg(unix)]
pub mod codex_preview;
pub mod command_correction;
pub mod command_history;
pub mod completed_history;
pub mod cross_block_matches;
pub mod cross_block_search;
pub mod desktop_sessions;
pub mod developer_workspace;
mod digest_hex;
pub mod execution_journal;
pub mod exit_status;
pub mod git_meta;
pub mod helper;
pub mod host;
pub mod identity;
#[cfg(all(feature = "image-viewer", target_os = "linux"))]
pub mod image_viewer;
pub mod immersive_command;
#[cfg(feature = "inline-media")]
pub use jterm_media as inline_media;
pub mod jsh_install;
pub mod jsh_remote;
pub mod keybindings;
pub use jterm_engine::kitty_graphics;
pub use jterm_engine::sixel;
pub mod kitty_keyboard;
pub mod link;
#[cfg(unix)]
pub mod notebook;
pub mod notebook_text;
pub mod notify;
pub mod organism;
pub use organism_contracts;
pub mod organism_attention;
pub mod organism_clock;
pub mod organism_companion;
pub mod organism_daily;
pub mod organism_live;
pub mod organism_memory;
pub mod organism_motion;
pub mod organism_watch;
pub mod output_compare;
pub mod output_notice;
pub mod pane_layout;
pub mod parser;
mod picker_query;
pub mod prepared_search;
pub mod preview_syntax;
pub mod process;
pub mod pty_input;
pub mod quick_select;
pub mod redact;
pub mod reference_conversation;
pub mod reference_icons;
pub mod reference_identity;
pub mod reference_organism;
pub mod reference_popup;
pub mod reference_shell;
pub mod review_input;
pub mod runtime_wake;
pub mod screen_replay;
pub mod snapshot_file;
#[cfg(target_os = "linux")]
pub mod ssh_image;
pub mod supervised;
pub mod terminal_find;
pub mod terminal_report;
pub mod theme;
pub mod title_bar;
pub mod transcript_canvas;
pub mod vendored_script;
pub mod vim9;
pub mod wheel;
pub mod workflows;

#[cfg(feature = "session-parity-tests")]
pub mod session_parity;

pub mod companion_host;
pub use jterm_remote_client;
#[cfg(unix)]
pub use jterm_runtime::native_pty_launch;
pub use jterm_runtime::output_batch;
pub use jterm_runtime::pty_instance_lock;
#[cfg(all(unix, feature = "terminal-session-actor"))]
pub use jterm_runtime::pty_io;
#[cfg(unix)]
pub use jterm_runtime::pty_reader;
#[cfg(all(unix, feature = "terminal-session-actor"))]
pub use jterm_runtime::session_actor;
