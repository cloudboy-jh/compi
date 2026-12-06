//! Client-side daemon transport, terminal replicas, and interaction logic.

pub mod arrangement;
pub mod chat;
pub mod cli;
pub mod cli_window;
pub mod client_state;
pub mod color_math;
pub mod commands;
pub mod config;
pub mod connection;
#[cfg(windows)]
pub mod console;
pub mod content_path;
pub mod diff;
pub mod explorer;
pub mod font_catalog;
#[cfg(any(windows, target_os = "macos"))]
pub mod gui;
#[cfg(any(windows, target_os = "macos"))]
pub mod image_input;
pub mod input;
pub mod layout;
pub mod listed_models;
pub mod metadata;
pub mod monitor;
pub mod notes;
#[cfg(any(windows, target_os = "macos", test))]
mod notification_sounds;
pub mod onedrive;
pub mod probe;
pub mod program_status;
pub mod project_history;
pub mod release_notes;
mod replica;
pub mod selection;
pub mod shell_quote;
#[cfg(windows)]
pub mod taskbar;
pub mod theme;
pub mod theme_file;
mod theme_migration;
pub mod theme_store;
#[cfg(any(windows, target_os = "macos"))]
pub mod typography;
#[cfg(any(windows, target_os = "macos"))]
pub mod update_restore;
pub mod updates;
pub mod viewport;
#[cfg(any(windows, target_os = "macos"))]
pub mod window_host;

pub use compi_protocol::{DaemonClient, ServerEvent};
pub use replica::{MirrorApply, ScreenMirror};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T, E = Error> = std::result::Result<T, E>;
