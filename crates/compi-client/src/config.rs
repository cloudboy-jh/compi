//! Writable TOML schema version 1. Tables: `font`, `appearance`, `layout`,
//! `layout_presets.<name>`, `keybindings`, `shell`, `environment`, `profiles.<name>`,
//! `limits`, `clipboard`, `updates`, `metadata`.
//! `default_profile` selects a named profile over the base shell/environment.
//! Missing settings retain defaults; invalid independent settings are diagnosed.
//! GUI writes preserve comments and unrelated keys through an atomic replacement.

#[cfg(unix)]
use std::fs::File;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

use compi_protocol::chat::{AgentSide, ChatApproval, ChatHarness, ChatPicks};
use compi_protocol::{LaunchContext, MAX_GRAPHICS_BYTES, SplitAxis, WindowsShell};
use serde::{Deserialize, Serialize};

use crate::{
    arrangement::{MAX_NAMED_PRESETS, Shape, valid_preset_name},
    font_catalog::{TerminalFontPreset, UiFontPreset},
    theme::{
        AppearanceMode, BackgroundEffect, FocusIndicator, MotionPreference, SpinnerStyle, ThemeId,
        WorkspaceDensity,
    },
};

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 300.0;
pub const MIN_SIDEBAR_WIDTH: f32 = 200.0;
pub const MAX_SIDEBAR_WIDTH: f32 = 600.0;
pub const DEFAULT_TERMINAL_OPACITY: f32 = 1.0;
pub const MIN_TERMINAL_OPACITY: f32 = 0.1;
pub const MAX_TERMINAL_OPACITY: f32 = 1.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AppearanceSettings {
    pub theme: ThemeId,
    pub terminal_theme: ThemeId,
    pub terminal_theme_override: bool,
    pub transparent_background: bool,
    pub terminal_opacity: f32,
    pub background_effect: BackgroundEffect,
    /// Which half of a theme family shows; `None` until picked, when it follows the
    /// theme's own side (see [`AppearanceSettings::effective_mode`]).
    pub mode: Option<AppearanceMode>,
}

impl<'de> Deserialize<'de> for AppearanceSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct StoredAppearance {
            theme: ThemeId,
            terminal_theme: Option<ThemeId>,
            terminal_theme_override: Option<bool>,
            transparent_background: Option<bool>,
            terminal_opacity: f32,
            background_effect: BackgroundEffect,
            #[serde(default)]
            mode: Option<AppearanceMode>,
        }
        let stored = StoredAppearance::deserialize(deserializer)?;
        let terminal_theme = stored
            .terminal_theme
            .unwrap_or_else(|| stored.theme.clone());
        Ok(Self {
            terminal_theme_override: stored
                .terminal_theme_override
                .unwrap_or(terminal_theme != stored.theme),
            transparent_background: stored
                .transparent_background
                .unwrap_or(stored.background_effect != BackgroundEffect::Opaque),
            terminal_theme,
            theme: stored.theme,
            terminal_opacity: stored.terminal_opacity,
            background_effect: if stored.background_effect == BackgroundEffect::Opaque {
                BackgroundEffect::Clear
            } else {
                stored.background_effect
            },
            mode: stored.mode,
        })
    }
}

impl AppearanceSettings {
    /// The stored terminal ID is a remembered override, not the followed palette.
    pub fn effective_terminal_theme(&self) -> &ThemeId {
        if self.terminal_theme_override {
            &self.terminal_theme
        } else {
            &self.theme
        }
    }

    /// The mode in effect: the one picked, else the side the theme is on (dark when
    /// `theme_dark`), so a configuration from before modes keeps its colors.
    pub fn effective_mode(&self, theme_dark: bool) -> AppearanceMode {
        self.mode.unwrap_or(if theme_dark {
            AppearanceMode::Dark
        } else {
            AppearanceMode::Light
        })
    }
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemeId::default(),
            terminal_theme: ThemeId::default(),
            terminal_theme_override: false,
            transparent_background: true,
            terminal_opacity: DEFAULT_TERMINAL_OPACITY,
            background_effect: BackgroundEffect::default(),
            mode: None,
        }
    }
}

/// The variant last used on each side of a theme family, `[appearance.variants]`: which
/// one a change of mode brings back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeVariants {
    pub dark: Option<ThemeId>,
    pub light: Option<ThemeId>,
}

impl ThemeVariants {
    /// The variant on the dark side when `dark`, else on the light side.
    pub fn side(&self, dark: bool) -> Option<&ThemeId> {
        if dark {
            self.dark.as_ref()
        } else {
            self.light.as_ref()
        }
    }

    fn side_mut(&mut self, dark: bool) -> &mut Option<ThemeId> {
        if dark {
            &mut self.dark
        } else {
            &mut self.light
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueSource {
    #[default]
    Default,
    Configuration,
    CommandLine,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConfigProvenance {
    pub font_family: ValueSource,
    pub font_size: ValueSource,
    pub line_height: ValueSource,
    pub theme: ValueSource,
    pub terminal_opacity: ValueSource,
    pub background_effect: ValueSource,
    pub sidebar_width: ValueSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardPolicy {
    /// Permit bounded, write-only OSC 52 requests from the attached terminal.
    #[default]
    Allow,
    /// Ignore terminal-originated OSC 52 writes; explicit copy/paste still works.
    Deny,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FontSettings {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
    pub fallbacks: Vec<String>,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            family: if cfg!(windows) {
                "Cascadia Mono"
            } else if cfg!(target_os = "macos") {
                "Menlo"
            } else {
                "monospace"
            }
            .to_owned(),
            size: 14.0,
            line_height: 1.35,
            fallbacks: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FontOverrides {
    pub family: Option<String>,
    pub size: Option<f32>,
    pub line_height: Option<f32>,
}

/// The terminal font sizes `[font] size` accepts, in logical pixels.
pub const MIN_FONT_SIZE: f32 = 6.0;
pub const MAX_FONT_SIZE: f32 = 72.0;

/// Chat text size, `[chat] text_size`, in logical pixels: the size of message text. The
/// rest of a chat (headers, cards, the composer, its spacing) scales with it.
pub const DEFAULT_CHAT_TEXT_SIZE: f32 = 14.0;
pub const MIN_CHAT_TEXT_SIZE: f32 = 10.0;
pub const MAX_CHAT_TEXT_SIZE: f32 = 32.0;

fn default_chat_text_size() -> f32 {
    DEFAULT_CHAT_TEXT_SIZE
}

/// Sidebar size, `[sidebar] text_size`, and interface size, `[interface] text_size`, in
/// logical pixels: the body text of the sidebar, and of Settings, Files' header and tabs
/// and dialogs. Their icons, rows and spacing scale with it.
pub const DEFAULT_UI_TEXT_SIZE: f32 = 14.0;
pub const MIN_UI_TEXT_SIZE: f32 = 11.0;
pub const MAX_UI_TEXT_SIZE: f32 = 20.0;

/// The sidebar's and the interface's text sizes; see [`DEFAULT_UI_TEXT_SIZE`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UiTextSizes {
    pub sidebar: f32,
    pub interface: f32,
}

impl Default for UiTextSizes {
    fn default() -> Self {
        Self {
            sidebar: DEFAULT_UI_TEXT_SIZE,
            interface: DEFAULT_UI_TEXT_SIZE,
        }
    }
}

impl UiTextSizes {
    pub fn get(&self, area: UiTextArea) -> f32 {
        match area {
            UiTextArea::Sidebar => self.sidebar,
            UiTextArea::Interface => self.interface,
        }
    }

    fn get_mut(&mut self, area: UiTextArea) -> &mut f32 {
        match area {
            UiTextArea::Sidebar => &mut self.sidebar,
            UiTextArea::Interface => &mut self.interface,
        }
    }
}

/// Which of [`UiTextSizes`] a setting changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTextArea {
    Sidebar,
    Interface,
}

impl UiTextArea {
    /// Its configuration table.
    const fn table(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Interface => "interface",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Sidebar => "Sidebar size",
            Self::Interface => "Interface size",
        }
    }
}

fn default_true() -> bool {
    true
}

/// File text size, `[files] text_size`, in logical pixels: the monospace text of editors,
/// diffs, large text and folder trees. Unset, it follows the terminal font size.
pub const MIN_FILE_TEXT_SIZE: f32 = 8.0;
pub const MAX_FILE_TEXT_SIZE: f32 = 32.0;

/// Chat approvals, `[chat] approval`: how a chat's harness asks before it runs tools,
/// in Settings' order. Harness keeps the harness's own setting.
pub const CHAT_APPROVALS: [ChatApproval; 4] = [
    ChatApproval::Harness,
    ChatApproval::AlwaysAsk,
    ChatApproval::Write,
    ChatApproval::Yolo,
];

/// `approval`'s name in the configuration file: its protocol (serde) name.
pub const fn chat_approval_id(approval: ChatApproval) -> &'static str {
    match approval {
        ChatApproval::Harness => "harness",
        ChatApproval::AlwaysAsk => "always_ask",
        ChatApproval::Write => "write",
        ChatApproval::Yolo => "yolo",
    }
}

fn parse_chat_approval(value: &str) -> Option<ChatApproval> {
    CHAT_APPROVALS
        .into_iter()
        .find(|approval| chat_approval_id(*approval) == value)
}

/// What Enter does with a chat's draft while a turn runs, `[chat] enter_while_working`;
/// Ctrl/Cmd+Enter does the other. With no turn running, Enter sends either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatEnter {
    /// Into the running turn.
    #[default]
    Steer,
    /// Queued for after the running turn.
    Queue,
}

impl ChatEnter {
    pub const ALL: [Self; 2] = [Self::Steer, Self::Queue];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Steer => "Steer",
            Self::Queue => "Queue",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|enter| enter.id() == value)
    }
}

/// Where the palette's New chat and `compi chat` open a chat started from a terminal,
/// `[chat] open`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatOpen {
    /// As the terminal's view, over its shell.
    #[default]
    InPlace,
    /// In a new pane split beside the terminal.
    Beside,
}

impl ChatOpen {
    pub const ALL: [Self; 2] = [Self::InPlace, Self::Beside];

    pub const fn id(self) -> &'static str {
        match self {
            Self::InPlace => "in_place",
            Self::Beside => "beside",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::InPlace => "In place of the shell",
            Self::Beside => "Beside it",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|open| open.id() == value)
    }
}

/// Whether a new thread in a Git repository starts in the main checkout or a linked
/// worktree, `[chat] worktree` (and `[projects."<key>"] worktree`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatWorktreeMode {
    /// Work directly in the repository's current checkout.
    #[default]
    Local,
    /// Create a linked Git worktree under `~/.compi/worktrees` on first send.
    Worktree,
}

impl ChatWorktreeMode {
    pub const ALL: [Self; 2] = [Self::Local, Self::Worktree];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Worktree => "worktree",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Worktree => "Worktree",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == value)
    }
}

/// What a new tab (the tab strip's +, Ctrl+T) opens with, `[chat] new_tab`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewTab {
    /// A new thread draft.
    Chat,
    /// A shell.
    #[default]
    Terminal,
}

impl NewTab {
    pub const ALL: [Self; 2] = [Self::Chat, Self::Terminal];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Terminal => "terminal",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat first",
            Self::Terminal => "Terminal first",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|new_tab| new_tab.id() == value)
    }
}

/// What you set for one project in Settings → Projects, `[projects."<key>"]`; every
/// field unset keeps the project's own (its folder's name, its favicon or letter, the
/// default agent and that agent's model).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Explicitly added projects stay saved even with no overrides.
    pub saved: bool,
    /// The name it goes by instead of its folder's.
    pub name: Option<String>,
    pub icon: Option<ProjectIcon>,
    /// Pinned projects come first in the sidebar's project headers and the palette.
    /// Home starts pinned until something is set for it.
    pub pinned: bool,
    /// Archived projects leave the palette's Projects and Settings → Projects' main
    /// list (they sit under Archived there); their threads and settings stay.
    pub archived: bool,
    /// Its place among the projects in the sidebar and Settings → Projects, set by
    /// dragging its heading; projects without one follow the others of their group.
    pub order: Option<u32>,
    /// The sidebar group it is listed under, gathered with the projects of the same
    /// name under one heading; `None` leaves it in the ungrouped list.
    pub group: Option<String>,
    /// The agent new threads in the project start with.
    pub agent: Option<ChatHarness>,
    /// The model new threads in the project start on (the agent's own model id).
    pub model: Option<String>,
    /// Whether new threads in a Git project default to Local or Worktree.
    pub worktree: Option<ChatWorktreeMode>,
}

/// A project's chosen icon. `color` is an index into the theme's terminal palette
/// (0–15), as the automatic letter tiles use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectIcon {
    /// A Lucide icon by its name (`rocket`, `square-terminal`).
    Lucide {
        name: String,
        color: u8,
    },
    Emoji {
        emoji: String,
    },
    /// One or two letters or digits.
    Monogram {
        text: String,
        color: u8,
    },
    /// An image file (PNG, SVG or ICO) Compi copied into its data folder.
    File {
        path: String,
    },
}

/// The key `project` is kept under in `[projects]`: `host:<root>` or
/// `wsl:<distribution>:<root>`.
pub fn project_key(project: &compi_protocol::Project) -> String {
    match &project.environment {
        compi_protocol::ContentEnvironment::Host => format!("host:{}", project.root),
        compi_protocol::ContentEnvironment::Wsl { distribution } => {
            format!("wsl:{distribution}:{}", project.root)
        }
    }
}

/// The project `key` names (`project_key`), for a project listed only by its settings.
pub fn project_from_key(key: &str) -> Option<compi_protocol::Project> {
    use compi_protocol::{ContentEnvironment, Project};
    if let Some(root) = key.strip_prefix("host:") {
        return Some(Project {
            environment: ContentEnvironment::Host,
            root: root.to_owned(),
        });
    }
    let (distribution, root) = key.strip_prefix("wsl:")?.split_once(':')?;
    Some(Project {
        environment: ContentEnvironment::Wsl {
            distribution: distribution.to_owned(),
        },
        root: root.to_owned(),
    })
}

/// Where `project`'s folder is on disk, the same whichever environment names it, so a tab
/// finds the project saved for its folder under another name: a WSL drive mount
/// (`/mnt/c/x`) is the Windows folder it names (`C:\x`), and a Windows path into a WSL
/// distribution (`\\wsl.localhost\Ubuntu\x`) is that WSL folder. Windows folders compare
/// without case.
pub fn project_folder_key(project: &compi_protocol::Project) -> String {
    folder_key(&project.environment, &project.root)
}

pub(crate) fn folder_key(environment: &compi_protocol::ContentEnvironment, root: &str) -> String {
    use compi_protocol::ContentEnvironment;
    fn trimmed(path: &str, separator: char) -> &str {
        let trimmed = path.trim_end_matches(separator);
        if trimmed.is_empty() { path } else { trimmed }
    }
    let windows = |path: &str| trimmed(&path.replace('/', "\\"), '\\').to_lowercase();
    let linux = |distribution: &str, path: &str| {
        format!("wsl:{}:{}", distribution.to_lowercase(), trimmed(path, '/'))
    };
    match environment {
        ContentEnvironment::Host => {
            if let Some((wsl, path)) = crate::content_path::wsl_share(root) {
                return folder_key(&wsl, &path);
            }
            let bytes = root.as_bytes();
            let windows_path = root.starts_with("\\\\")
                || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':');
            if windows_path {
                windows(root)
            } else {
                trimmed(root, '/').to_owned()
            }
        }
        ContentEnvironment::Wsl { distribution } => {
            let drive = root.strip_prefix("/mnt/").and_then(|rest| {
                let (mount, tail) = rest.split_once('/').unwrap_or((rest, ""));
                (mount.len() == 1 && mount.as_bytes()[0].is_ascii_alphabetic())
                    .then(|| format!("{mount}:\\{tail}"))
            });
            match drive {
                Some(path) => windows(&path),
                None => linux(distribution, root),
            }
        }
    }
}

/// Whether `folder` (a folder as a project) is `project`'s folder or inside it, however
/// either is named (`project_folder_key`).
pub fn folder_in_project(
    project: &compi_protocol::Project,
    folder: &compi_protocol::Project,
) -> bool {
    let (root, inner) = (project_folder_key(project), project_folder_key(folder));
    contains_folder_key(&root, &inner)
}

fn contains_folder_key(root: &str, folder: &str) -> bool {
    folder.strip_prefix(root).is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(['/', '\\']) || root.ends_with(['/', '\\'])
    })
}

/// Recent models a harness's model picker lists.
pub const MAX_RECENT_CHAT_MODELS: usize = 5;

/// What Compi remembers of one chat harness, `[chat.<program>]` (`[chat.omp]`): the
/// model and thinking level its new sessions start on (`model`, `thinking`), the
/// favorite models (`favorites`), the models picked last, newest first (`recent`), and,
/// on Windows, which of its programs new chats use (`side`: `linux` or `windows`;
/// Linux when unset). Values are the harness's own (`anthropic/claude-opus-5-5`);
/// Compi never writes the harness's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatModels {
    #[serde(default)]
    pub picks: ChatPicks,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub recents: Vec<String>,
    #[serde(default)]
    pub side: Option<AgentSide>,
}

impl ChatModels {
    /// After picking model `value`: new sessions start on it and it leads the recent.
    pub fn picked_model(&mut self, value: &str) {
        self.picks.model = Some(value.to_owned());
        self.recents.retain(|recent| recent != value);
        self.recents.insert(0, value.to_owned());
        self.recents.truncate(MAX_RECENT_CHAT_MODELS);
    }

    /// Adds model `value` to the favorites, or takes it out.
    pub fn toggle_favorite(&mut self, value: &str) {
        match self.favorites.iter().position(|kept| kept == value) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(value.to_owned()),
        }
    }
}

/// When the workspace tab bar is visible, `[workspace] tab_bar_visibility`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabBarVisibility {
    #[default]
    Always,
    OnHover,
    SidebarOnly,
}

impl TabBarVisibility {
    pub const ALL: [Self; 3] = [Self::Always, Self::OnHover, Self::SidebarOnly];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::OnHover => "on_hover",
            Self::SidebarOnly => "sidebar_only",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Always => "Always",
            Self::OnHover => "On hover",
            Self::SidebarOnly => "Sidebar only",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|visibility| visibility.id() == value)
    }
}

/// What a terminal does when a local server it printed an address for answers,
/// `[workspace] dev_server`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevServer {
    /// A card in the terminal offers the page.
    #[default]
    Offer,
    /// The page shows in place of the shell, once for each start of the server.
    Open,
    /// No card and no page.
    Nothing,
}

impl DevServer {
    pub const ALL: [Self; 3] = [Self::Offer, Self::Open, Self::Nothing];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Offer => "offer",
            Self::Open => "open",
            Self::Nothing => "nothing",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Offer => "Offer to open",
            Self::Open => "Open automatically",
            Self::Nothing => "Do nothing",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == value)
    }
}

fn default_chat_agents_bar() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Checks on launch and while running: 6 h after a successful check, 1 h after a
    /// failed one.
    pub check_for_updates: bool,
    /// Downloads and verifies an available update after a check; never installs it.
    pub download_updates_automatically: bool,
    /// The last successful check.
    pub last_check_unix: Option<u64>,
    /// The last failed check, when it came after the last successful one.
    pub last_check_failed_unix: Option<u64>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            download_updates_automatically: false,
            last_check_unix: None,
            last_check_failed_unix: None,
        }
    }
}

/// Pre-0.1.6 `automatic_checks` value; replaced by `check_for_updates`.
const LEGACY_UPDATE_CHECKS: &str = "automatic_checks";

fn legacy_update_checks(value: &toml::Value) -> Option<bool> {
    match value.as_str()? {
        "never" => Some(false),
        "on_launch" | "on-launch" | "daily" => Some(true),
        _ => None,
    }
}

/// Fields appended to automatic tab captions. Manual labels always win.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetadataSettings {
    pub directory: bool,
    pub process: bool,
    pub git: bool,
    pub dimensions: bool,
}

impl Default for MetadataSettings {
    fn default() -> Self {
        Self {
            directory: true,
            process: false,
            git: false,
            dimensions: false,
        }
    }
}

/// Where program status (OSC 7501) is shown. Status is still followed when hidden.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgramStatusSettings {
    /// The glyph on tab chips.
    pub tabs: bool,
    /// The dot on tiled panes and the glyph in floating title strips.
    pub panes: bool,
    /// The dot on sidebar cards and the state at the start of the palette's status line.
    pub sidebar: bool,
}

impl Default for ProgramStatusSettings {
    fn default() -> Self {
        Self {
            tabs: true,
            panes: true,
            sidebar: true,
        }
    }
}

/// Where notifications appear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationDelivery {
    /// In Compi while it is the active app, from the system while it is not.
    #[default]
    Automatic,
    InApp,
    Os,
    /// In Compi and from the system for the same event.
    Both,
}

impl NotificationDelivery {
    pub const ALL: [Self; 4] = [Self::Automatic, Self::InApp, Self::Os, Self::Both];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::InApp => "in_app",
            Self::Os => "os",
            Self::Both => "both",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::InApp => "In-app only",
            Self::Os => "System only",
            Self::Both => "Both",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|delivery| delivery.id() == value)
    }
}

/// A notification's cue: a bundled or imported Compi sound, or an OS sound.
/// A system sound from another platform plays that platform's default instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSound {
    #[default]
    Off,
    Default,
    Compi,
    AttentionUrgent,
    FinishedConfirm,
    FinishedSimple,
    FinishedCelebration,
    Imported(u64),
    // Windows.
    Message,
    Mail,
    Reminder,
    TextMessage,
    // macOS.
    Basso,
    Blow,
    Bottle,
    Frog,
    Funk,
    Glass,
    Hero,
    Morse,
    Ping,
    Pop,
    Purr,
    Sosumi,
    Submarine,
    Tink,
}

impl NotificationSound {
    const SHARED: [Self; 3] = [Self::Off, Self::Default, Self::Compi];
    const ATTENTION: [Self; 1] = [Self::AttentionUrgent];
    const FINISHED: [Self; 3] = [
        Self::FinishedConfirm,
        Self::FinishedSimple,
        Self::FinishedCelebration,
    ];
    const WINDOWS: [Self; 4] = [Self::Message, Self::Mail, Self::Reminder, Self::TextMessage];
    const MACOS: [Self; 14] = [
        Self::Basso,
        Self::Blow,
        Self::Bottle,
        Self::Frog,
        Self::Funk,
        Self::Glass,
        Self::Hero,
        Self::Morse,
        Self::Ping,
        Self::Pop,
        Self::Purr,
        Self::Sosumi,
        Self::Submarine,
        Self::Tink,
    ];

    /// The finite catalog of sounds known without reading the local library.
    fn all() -> impl Iterator<Item = Self> {
        Self::SHARED
            .into_iter()
            .chain(Self::ATTENTION)
            .chain(Self::FINISHED)
            .chain(Self::WINDOWS)
            .chain(Self::MACOS)
    }

    fn system_choices() -> &'static [Self] {
        let own: &[Self] = if cfg!(target_os = "macos") {
            &Self::MACOS
        } else {
            &Self::WINDOWS
        };
        own
    }

    /// Shared and event-specific sounds, followed by this system's own sounds.
    pub fn choices(finished: bool) -> impl Iterator<Item = Self> {
        let cues: &[Self] = if finished {
            &Self::FINISHED
        } else {
            &Self::ATTENTION
        };
        Self::SHARED
            .into_iter()
            .chain(cues.iter().copied())
            .chain(Self::system_choices().iter().copied())
    }

    /// Uses the same native quiet policy as the original Compi cues.
    pub fn is_compi(self) -> bool {
        matches!(self, Self::Compi | Self::Imported(_))
            || Self::ATTENTION.contains(&self)
            || Self::FINISHED.contains(&self)
    }

    /// The sound this system plays for `self`: another system's sound plays the default.
    pub fn on_this_system(self) -> Self {
        if self == Self::Off
            || self == Self::Default
            || self.is_compi()
            || Self::system_choices().contains(&self)
        {
            self
        } else {
            Self::Default
        }
    }

    pub fn id(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::Off => "off",
            Self::Default => "default",
            Self::Compi => "compi",
            Self::AttentionUrgent => "attention_urgent",
            Self::FinishedConfirm => "finished_confirm",
            Self::FinishedSimple => "finished_simple",
            Self::FinishedCelebration => "finished_celebration",
            Self::Imported(id) => return Cow::Owned(format!("imported:{id:016x}")),
            Self::Message => "message",
            Self::Mail => "mail",
            Self::Reminder => "reminder",
            Self::TextMessage => "text_message",
            Self::Basso => "basso",
            Self::Blow => "blow",
            Self::Bottle => "bottle",
            Self::Frog => "frog",
            Self::Funk => "funk",
            Self::Glass => "glass",
            Self::Hero => "hero",
            Self::Morse => "morse",
            Self::Ping => "ping",
            Self::Pop => "pop",
            Self::Purr => "purr",
            Self::Sosumi => "sosumi",
            Self::Submarine => "submarine",
            Self::Tink => "tink",
        })
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Default => "Default",
            Self::Compi => "Compi",
            Self::AttentionUrgent => "Urgent chime",
            Self::FinishedConfirm => "Confirm",
            Self::FinishedSimple => "Soft chime",
            Self::FinishedCelebration => "Celebration",
            Self::Imported(_) => "Unavailable imported sound",
            Self::Message => "Message",
            Self::Mail => "Mail",
            Self::Reminder => "Reminder",
            Self::TextMessage => "Text message",
            Self::Basso => "Basso",
            Self::Blow => "Blow",
            Self::Bottle => "Bottle",
            Self::Frog => "Frog",
            Self::Funk => "Funk",
            Self::Glass => "Glass",
            Self::Hero => "Hero",
            Self::Morse => "Morse",
            Self::Ping => "Ping",
            Self::Pop => "Pop",
            Self::Purr => "Purr",
            Self::Sosumi => "Sosumi",
            Self::Submarine => "Submarine",
            Self::Tink => "Tink",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        if let Some(id) = value.strip_prefix("imported:") {
            return (id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| u64::from_str_radix(id, 16).ok().map(Self::Imported))
                .flatten();
        }
        Self::all().find(|sound| sound.id() == value)
    }
}

/// Longest `notifications.focused_pane_after` accepted, in seconds.
pub const MAX_FOCUSED_PANE_AFTER: u32 = 3600;

/// When and how a terminal's program status (OSC 7501) notifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    pub delivery: NotificationDelivery,
    /// A program blocked on the user: a permission, a question or a sign-in.
    pub attention: bool,
    /// A program reporting its work done.
    pub finished: bool,
    pub attention_sound: NotificationSound,
    pub finished_sound: NotificationSound,
    /// Seconds without a key press, click or scroll in the active Compi window after
    /// which its focused pane notifies too; 0: the focused pane never does.
    pub focused_pane_after: u32,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            delivery: NotificationDelivery::Automatic,
            attention: true,
            finished: false,
            attention_sound: NotificationSound::Off,
            finished_sound: NotificationSound::Off,
            focused_pane_after: 30,
        }
    }
}

static CONFIG_WRITES: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoadedConfig {
    pub font: FontSettings,
    /// Pre-CLI defaults used for durable presentation and tear-off inheritance.
    pub configured_font: FontSettings,
    pub appearance: AppearanceSettings,
    pub configured_appearance: AppearanceSettings,
    #[serde(default)]
    pub theme_favorites: Vec<ThemeId>,
    /// Each theme family's last used variant per side, by family name; see
    /// [`ThemeVariants`].
    #[serde(default)]
    pub theme_variants: BTreeMap<String, ThemeVariants>,
    #[serde(default)]
    pub ui_font: UiFontPreset,
    #[serde(default)]
    pub density: WorkspaceDensity,
    pub sidebar_width: f32,
    pub configured_sidebar_width: f32,
    pub keybindings: HashMap<String, String>,
    /// A bad explicit launch selection remains an error, not a default shell.
    pub launch: Result<LaunchContext, String>,
    pub clipboard_policy: ClipboardPolicy,
    #[serde(default)]
    pub updates: UpdateSettings,
    #[serde(default)]
    pub metadata: MetadataSettings,
    #[serde(default)]
    pub program_status: ProgramStatusSettings,
    #[serde(default)]
    pub notifications: NotificationSettings,
    /// Ask before closing a tab or pane ends its processes. Off: one click closes.
    #[serde(default)]
    pub confirm_close: bool,
    /// How the focused pane is marked when several are visible.
    #[serde(default)]
    pub focus_indicator: FocusIndicator,
    /// How working indicators spin; see [`SpinnerStyle`].
    #[serde(default)]
    pub spinner: SpinnerStyle,
    /// Interface motion; see [`MotionPreference`].
    #[serde(default)]
    pub motion: MotionPreference,
    /// When the workspace tab bar is visible.
    #[serde(default)]
    pub tab_bar_visibility: TabBarVisibility,
    /// Whether projects naming a group are gathered under its heading in the sidebar.
    #[serde(default = "default_true")]
    pub group_projects: bool,
    /// Message text size of every chat; see [`DEFAULT_CHAT_TEXT_SIZE`].
    #[serde(default = "default_chat_text_size")]
    pub chat_text_size: f32,
    /// Monospace text size of every file pane, or `None` to follow the terminal font size;
    /// see [`MIN_FILE_TEXT_SIZE`].
    #[serde(default)]
    pub file_text_size: Option<f32>,
    /// The sidebar's and the rest of the interface's text sizes.
    #[serde(default)]
    pub ui_text_sizes: UiTextSizes,
    /// How chats' harnesses ask before running tools; see [`CHAT_APPROVALS`].
    #[serde(default)]
    pub chat_approval: ChatApproval,
    /// What Enter does while a chat's turn runs; see [`ChatEnter`].
    #[serde(default)]
    pub chat_enter: ChatEnter,
    /// Where a new chat opens; see [`ChatOpen`].
    #[serde(default)]
    pub chat_open: ChatOpen,
    /// Whether new threads in Git repositories default to Local or Worktree; see [`ChatWorktreeMode`].
    #[serde(default)]
    pub chat_worktree: ChatWorktreeMode,
    /// What a new tab opens with, `[chat] new_tab`; unset until chosen on first launch.
    #[serde(default)]
    pub new_tab: Option<NewTab>,
    /// The agent every new thread starts with, `[chat] agent`.
    #[serde(default)]
    pub chat_agent: ChatHarness,
    /// What you set for each project in Settings → Projects, by `project_key`,
    /// `[projects."<key>"]`.
    #[serde(default)]
    pub projects: HashMap<String, ProjectSettings>,
    /// The chat status line counts and lists running sub-agents, `[chat] agents_bar`.
    #[serde(default = "default_chat_agents_bar")]
    pub chat_agents_bar: bool,
    /// Each chat harness's remembered models; see [`ChatModels`].
    #[serde(default)]
    pub chat_models: HashMap<ChatHarness, ChatModels>,
    /// What a terminal does when a dev server starts in it; see [`DevServer`].
    #[serde(default)]
    pub dev_server: DevServer,
    pub provenance: ConfigProvenance,
    pub diagnostics: Vec<String>,
    /// Named pane arrangements, shape only, keyed by preset name.
    #[serde(default)]
    pub layout_presets: BTreeMap<String, Shape>,
    /// Selected file, or empty when the native configuration directory is unavailable.
    pub path: PathBuf,
}

impl Default for LoadedConfig {
    fn default() -> Self {
        Self {
            font: FontSettings::default(),
            configured_font: FontSettings::default(),
            appearance: AppearanceSettings::default(),
            configured_appearance: AppearanceSettings::default(),
            theme_favorites: Vec::new(),
            theme_variants: BTreeMap::new(),
            ui_font: UiFontPreset::default(),
            density: WorkspaceDensity::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            configured_sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            keybindings: HashMap::new(),
            launch: Ok(LaunchContext::default()),
            clipboard_policy: ClipboardPolicy::default(),
            updates: UpdateSettings::default(),
            metadata: MetadataSettings::default(),
            program_status: ProgramStatusSettings::default(),
            notifications: NotificationSettings::default(),
            confirm_close: false,
            focus_indicator: FocusIndicator::default(),
            spinner: SpinnerStyle::default(),
            motion: MotionPreference::default(),
            tab_bar_visibility: TabBarVisibility::default(),
            group_projects: true,
            chat_text_size: DEFAULT_CHAT_TEXT_SIZE,
            file_text_size: None,
            ui_text_sizes: UiTextSizes::default(),
            chat_approval: ChatApproval::Harness,
            chat_enter: ChatEnter::Steer,
            chat_open: ChatOpen::InPlace,
            chat_worktree: ChatWorktreeMode::Local,
            new_tab: None,
            chat_agent: ChatHarness::default(),
            projects: HashMap::new(),
            chat_agents_bar: true,
            chat_models: HashMap::new(),
            dev_server: DevServer::Offer,
            provenance: ConfigProvenance::default(),
            layout_presets: BTreeMap::new(),
            diagnostics: Vec::new(),
            path: PathBuf::new(),
        }
    }
}

impl LoadedConfig {
    pub fn save_metadata_settings(&mut self, metadata: MetadataSettings) -> Result<(), String> {
        update_table(&self.path, "metadata", |table| {
            set_table_value(table, "directory", metadata.directory.into());
            set_table_value(table, "process", metadata.process.into());
            set_table_value(table, "git", metadata.git.into());
            set_table_value(table, "dimensions", metadata.dimensions.into());
        })?;
        self.metadata = metadata;
        Ok(())
    }

    pub fn save_program_status_settings(
        &mut self,
        settings: ProgramStatusSettings,
    ) -> Result<(), String> {
        update_table(&self.path, "program_status", |table| {
            set_table_value(table, "tabs", settings.tabs.into());
            set_table_value(table, "panes", settings.panes.into());
            set_table_value(table, "sidebar", settings.sidebar.into());
        })?;
        self.program_status = settings;
        Ok(())
    }

    pub fn save_notification_settings(
        &mut self,
        settings: NotificationSettings,
    ) -> Result<(), String> {
        update_table(&self.path, "notifications", |table| {
            set_table_value(table, "delivery", settings.delivery.id().into());
            set_table_value(table, "attention", settings.attention.into());
            set_table_value(table, "finished", settings.finished.into());
            table.remove("sound");
            set_table_value(
                table,
                "attention_sound",
                settings.attention_sound.id().as_ref().into(),
            );
            set_table_value(
                table,
                "finished_sound",
                settings.finished_sound.id().as_ref().into(),
            );
            set_table_value(
                table,
                "focused_pane_after",
                i64::from(settings.focused_pane_after).into(),
            );
        })?;
        self.notifications = settings;
        Ok(())
    }

    pub fn save_confirm_close(&mut self, confirm: bool) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| {
            set_table_value(table, "confirm_close", confirm.into());
        })?;
        self.confirm_close = confirm;
        Ok(())
    }

    /// Saves the shell new tabs and splits start on Windows. Running shells keep theirs.
    pub fn save_windows_shell(&mut self, shell: WindowsShell) -> Result<(), String> {
        save_windows_shell(&self.path, shell)?;
        if let Ok(launch) = &mut self.launch {
            launch.profile.windows_shell = shell;
        }
        Ok(())
    }

    /// Saves the folder new tabs start in when they open from no other pane; `None` is
    /// the shell's home. WSL launches translate a Windows folder themselves.
    pub fn save_working_directory(&mut self, folder: Option<String>) -> Result<(), String> {
        update_table(&self.path, "shell", |table| match &folder {
            Some(folder) => set_table_value(table, "working_directory", folder.as_str().into()),
            None => {
                table.remove("working_directory");
            }
        })?;
        if let Ok(launch) = &mut self.launch {
            launch.profile.working_directory = folder;
        }
        Ok(())
    }

    /// Whether new shells route clearly foreign commands on Enter.
    pub fn other_shell_commands(&self) -> bool {
        self.launch.as_ref().is_ok_and(|launch| {
            launch
                .env
                .get("COMPI_OTHER_SHELL_COMMANDS")
                .is_none_or(|value| value != "0")
        })
    }

    pub fn save_other_shell_commands(&mut self, enabled: bool) -> Result<(), String> {
        update_table(&self.path, "shell", |table| {
            set_table_value(table, "other_shell_commands", enabled.into());
        })?;
        if let Ok(launch) = &mut self.launch {
            launch.env.insert(
                "COMPI_OTHER_SHELL_COMMANDS".into(),
                if enabled { "1" } else { "0" }.into(),
            );
        }
        Ok(())
    }

    pub fn save_focus_indicator(&mut self, indicator: FocusIndicator) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| {
            set_table_value(table, "focus_indicator", indicator.id().into());
        })?;
        self.focus_indicator = indicator;
        Ok(())
    }

    /// Persist the spinner style; Spokes, the default, removes it.
    pub fn save_spinner(&mut self, style: SpinnerStyle) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| match style {
            SpinnerStyle::Spokes => {
                table.remove("spinner");
            }
            style => set_table_value(table, "spinner", style.id().into()),
        })?;
        self.spinner = style;
        Ok(())
    }

    /// Persist interface motion; Smooth, the default, removes it.
    pub fn save_motion(&mut self, motion: MotionPreference) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| match motion {
            MotionPreference::Smooth => {
                table.remove("motion");
            }
            motion => set_table_value(table, "motion", motion.id().into()),
        })?;
        self.motion = motion;
        Ok(())
    }

    /// Changes `[keybindings]`: each command ID gets a binding (`""` unbinds it) or,
    /// with `None`, loses its entry and takes the platform default again.
    pub fn save_keybindings(&mut self, changes: &[(&str, Option<String>)]) -> Result<(), String> {
        update_table(&self.path, "keybindings", |table| {
            for (id, binding) in changes {
                match binding {
                    Some(binding) => set_table_value(table, id, binding.as_str().into()),
                    None => {
                        table.remove(id);
                    }
                }
            }
        })?;
        for (id, binding) in changes {
            match binding {
                Some(binding) => self.keybindings.insert((*id).to_owned(), binding.clone()),
                None => self.keybindings.remove(*id),
            };
        }
        Ok(())
    }

    pub fn save_update_settings(&mut self, updates: UpdateSettings) -> Result<(), String> {
        update_table(&self.path, "updates", |table| {
            // The new key takes over the legacy line and its comments.
            if let Some((legacy_key, legacy)) = table.remove_entry(LEGACY_UPDATE_CHECKS)
                && !table.contains_key("check_for_updates")
            {
                let mut key = toml_edit::Key::new("check_for_updates");
                *key.leaf_decor_mut() = legacy_key.leaf_decor().clone();
                let mut value = toml_edit::Value::from(updates.check_for_updates);
                if let Some(previous) = legacy.as_value() {
                    *value.decor_mut() = previous.decor().clone();
                }
                table.insert_formatted(&key, toml_edit::Item::Value(value));
            }
            set_table_value(table, "check_for_updates", updates.check_for_updates.into());
            set_table_value(
                table,
                "download_updates_automatically",
                updates.download_updates_automatically.into(),
            );
            for (key, timestamp) in [
                ("last_check_unix", updates.last_check_unix),
                ("last_check_failed_unix", updates.last_check_failed_unix),
            ] {
                match timestamp {
                    Some(timestamp) => {
                        set_table_value(table, key, (timestamp.min(i64::MAX as u64) as i64).into())
                    }
                    None => {
                        table.remove(key);
                    }
                }
            }
        })?;
        self.updates = updates;
        Ok(())
    }

    /// Invocation overrides never replace the configured defaults used to seed
    /// a new slot or reset existing client state.
    pub fn apply_presentation_overrides(
        &mut self,
        theme: Option<&str>,
        sidebar_width: Option<f32>,
    ) {
        if let Some(value) = theme {
            if let Some(theme) = ThemeId::parse(value) {
                self.appearance.terminal_theme = theme.clone();
                self.appearance.theme = theme;
                self.appearance.terminal_theme_override = false;
                self.provenance.theme = ValueSource::CommandLine;
            } else {
                invalid(self, "--theme", "a valid theme ID", "CLI");
            }
        }
        if let Some(width) = sidebar_width {
            if valid_sidebar_width(f64::from(width)) {
                self.sidebar_width = width;
                self.provenance.sidebar_width = ValueSource::CommandLine;
            } else {
                invalid(
                    self,
                    "--sidebar-width",
                    "a finite number from 200 through 600",
                    "CLI",
                );
            }
        }
    }

    /// Persist user-facing global appearance without rewriting comments,
    /// launch configuration, or unknown future keys.
    pub fn save_global_appearance(&mut self, appearance: AppearanceSettings) -> Result<(), String> {
        save_appearance(&self.path, &appearance)?;
        self.provenance.terminal_opacity = ValueSource::Configuration;
        self.provenance.background_effect = ValueSource::Configuration;
        if self.provenance.theme != ValueSource::CommandLine {
            self.appearance.theme = appearance.theme.clone();
            self.appearance.terminal_theme = appearance.terminal_theme.clone();
            self.appearance.terminal_theme_override = appearance.terminal_theme_override;
            self.appearance.mode = appearance.mode;
            self.provenance.theme = ValueSource::Configuration;
        }
        self.appearance.terminal_opacity = appearance.terminal_opacity;
        self.appearance.transparent_background = appearance.transparent_background;
        self.appearance.background_effect = appearance.background_effect;
        self.configured_appearance = appearance;
        Ok(())
    }

    /// Persist global favorites in display order without changing appearance.
    pub fn save_theme_favorites(&mut self, favorites: &[ThemeId]) -> Result<(), String> {
        let mut unique = Vec::with_capacity(favorites.len());
        for theme in favorites {
            if !unique.contains(theme) {
                unique.push(theme.clone());
            }
        }
        update_appearance(&self.path, |table| {
            let favorites = unique
                .iter()
                .map(|theme| theme.id())
                .collect::<toml_edit::Array>();
            set_table_value(table, "favorites", toml_edit::Value::Array(favorites));
        })?;
        self.theme_favorites = unique;
        Ok(())
    }

    /// Persist `theme` as the variant `family` last used on its side (`dark`), so a
    /// change of mode brings it back. Nothing is written when it is already that.
    pub fn save_theme_variant(
        &mut self,
        family: &str,
        dark: bool,
        theme: &ThemeId,
    ) -> Result<(), String> {
        let mut variants = self.theme_variants.get(family).cloned().unwrap_or_default();
        if variants.side(dark) == Some(theme) {
            return Ok(());
        }
        *variants.side_mut(dark) = Some(theme.clone());
        update_appearance(&self.path, |table| {
            let item = table
                .entry("variants")
                .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
            if !item.is_table() {
                *item = toml_edit::Item::Table(toml_edit::Table::new());
            }
            let Some(families) = item.as_table_mut() else {
                return;
            };
            let mut entry = toml_edit::InlineTable::new();
            for (side, theme) in [("dark", &variants.dark), ("light", &variants.light)] {
                if let Some(theme) = theme {
                    entry.insert(side, theme.id().into());
                }
            }
            set_table_value(families, family, toml_edit::Value::InlineTable(entry));
        })?;
        self.theme_variants.insert(family.to_owned(), variants);
        Ok(())
    }

    /// Persist the global application-chrome font without changing terminal typography.
    pub fn save_ui_font(&mut self, ui_font: UiFontPreset) -> Result<(), String> {
        update_appearance(&self.path, |table| {
            set_table_value(table, "ui_font", ui_font.id().into());
        })?;
        self.ui_font = ui_font;
        Ok(())
    }

    /// Persist the global pane density; it applies to every window and theme.
    pub fn save_density(&mut self, density: WorkspaceDensity) -> Result<(), String> {
        update_appearance(&self.path, |table| {
            set_table_value(table, "density", density.id().into());
        })?;
        self.density = density;
        Ok(())
    }

    /// Persist a bundled terminal font without changing its size, line height, or fallbacks.
    pub fn save_terminal_font(&mut self, terminal_font: TerminalFontPreset) -> Result<(), String> {
        let family = terminal_font.family();
        update_table(&self.path, "font", |table| {
            set_table_value(table, "family", family.into());
        })?;
        self.configured_font.family = family.to_owned();
        if self.provenance.font_family != ValueSource::CommandLine {
            self.font.family = family.to_owned();
            self.provenance.font_family = ValueSource::Configuration;
        }
        Ok(())
    }

    /// Persist the terminal font size, or remove it (`None`) to use the default. Unlike the
    /// family, a saved size also replaces this window's `--font-size`: the user just chose it.
    pub fn save_font_size(&mut self, size: Option<f32>) -> Result<(), String> {
        if size.is_some_and(|size| {
            !valid_number(f64::from(size), MIN_FONT_SIZE.into(), MAX_FONT_SIZE.into())
        }) {
            return Err(format!(
                "Font size must be from {MIN_FONT_SIZE} through {MAX_FONT_SIZE}"
            ));
        }
        update_table(&self.path, "font", |table| match size {
            Some(size) if size.fract() == 0.0 => {
                set_table_value(table, "size", i64::from(size as i32).into());
            }
            Some(size) => set_table_value(table, "size", f64::from(size).into()),
            None => {
                table.remove("size");
            }
        })?;
        let applied = size.unwrap_or(FontSettings::default().size);
        self.configured_font.size = applied;
        self.font.size = applied;
        self.provenance.font_size = if size.is_some() {
            ValueSource::Configuration
        } else {
            ValueSource::Default
        };
        Ok(())
    }

    /// Persist the chat text size, or remove it (`None`) to use the default.
    pub fn save_chat_text_size(&mut self, size: Option<f32>) -> Result<(), String> {
        if size.is_some_and(|size| {
            !valid_number(
                f64::from(size),
                MIN_CHAT_TEXT_SIZE.into(),
                MAX_CHAT_TEXT_SIZE.into(),
            )
        }) {
            return Err(format!(
                "Chat text size must be from {MIN_CHAT_TEXT_SIZE} through {MAX_CHAT_TEXT_SIZE}"
            ));
        }
        update_table(&self.path, "chat", |table| match size {
            Some(size) if size.fract() == 0.0 => {
                set_table_value(table, "text_size", i64::from(size as i32).into());
            }
            Some(size) => set_table_value(table, "text_size", f64::from(size).into()),
            None => {
                table.remove("text_size");
            }
        })?;
        self.chat_text_size = size.unwrap_or(DEFAULT_CHAT_TEXT_SIZE);
        Ok(())
    }

    /// Persist the file text size, or remove it (`None`) to follow the terminal font size.
    pub fn save_file_text_size(&mut self, size: Option<f32>) -> Result<(), String> {
        if size.is_some_and(|size| {
            !valid_number(
                f64::from(size),
                MIN_FILE_TEXT_SIZE.into(),
                MAX_FILE_TEXT_SIZE.into(),
            )
        }) {
            return Err(format!(
                "File text size must be from {MIN_FILE_TEXT_SIZE} through {MAX_FILE_TEXT_SIZE}"
            ));
        }
        update_table(&self.path, "files", |table| match size {
            Some(size) if size.fract() == 0.0 => {
                set_table_value(table, "text_size", i64::from(size as i32).into());
            }
            Some(size) => set_table_value(table, "text_size", f64::from(size).into()),
            None => {
                table.remove("text_size");
            }
        })?;
        self.file_text_size = size;
        Ok(())
    }

    /// Persist the text size of `area`, or remove it (`None`) to use the default.
    pub fn save_ui_text_size(&mut self, area: UiTextArea, size: Option<f32>) -> Result<(), String> {
        if size.is_some_and(|size| {
            !valid_number(
                f64::from(size),
                MIN_UI_TEXT_SIZE.into(),
                MAX_UI_TEXT_SIZE.into(),
            )
        }) {
            return Err(format!(
                "{} must be from {MIN_UI_TEXT_SIZE} through {MAX_UI_TEXT_SIZE}",
                area.label()
            ));
        }
        update_table(&self.path, area.table(), |table| match size {
            Some(size) if size.fract() == 0.0 => {
                set_table_value(table, "text_size", i64::from(size as i32).into());
            }
            Some(size) => set_table_value(table, "text_size", f64::from(size).into()),
            None => {
                table.remove("text_size");
            }
        })?;
        *self.ui_text_sizes.get_mut(area) = size.unwrap_or(DEFAULT_UI_TEXT_SIZE);
        Ok(())
    }

    /// Persist the chat approval; Harness, the default, removes it.
    pub fn save_chat_approval(&mut self, approval: ChatApproval) -> Result<(), String> {
        update_table(&self.path, "chat", |table| match approval {
            ChatApproval::Harness => {
                table.remove("approval");
            }
            approval => set_table_value(table, "approval", chat_approval_id(approval).into()),
        })?;
        self.chat_approval = approval;
        Ok(())
    }

    /// Persist what Enter does while a chat's turn runs; Steer, the default, removes it.
    pub fn save_chat_enter(&mut self, enter: ChatEnter) -> Result<(), String> {
        update_table(&self.path, "chat", |table| match enter {
            ChatEnter::Steer => {
                table.remove("enter_while_working");
            }
            enter => set_table_value(table, "enter_while_working", enter.id().into()),
        })?;
        self.chat_enter = enter;
        Ok(())
    }

    /// Persist what a new tab opens with. Always written: an unset value is what makes
    /// Compi ask on first launch.
    pub fn save_new_tab(&mut self, new_tab: NewTab) -> Result<(), String> {
        update_table(&self.path, "chat", |table| {
            set_table_value(table, "new_tab", new_tab.id().into());
        })?;
        self.new_tab = Some(new_tab);
        Ok(())
    }

    /// Persist where a new chat opens; In place, the default, removes it.
    pub fn save_chat_open(&mut self, open: ChatOpen) -> Result<(), String> {
        update_table(&self.path, "chat", |table| match open {
            ChatOpen::InPlace => {
                table.remove("open");
            }
            open => set_table_value(table, "open", open.id().into()),
        })?;
        self.chat_open = open;
        Ok(())
    }

    /// Persist default checkout mode for new threads in Git repositories; Local removes it.
    pub fn save_chat_worktree(&mut self, mode: ChatWorktreeMode) -> Result<(), String> {
        update_table(&self.path, "chat", |table| match mode {
            ChatWorktreeMode::Local => {
                table.remove("worktree");
            }
            mode => set_table_value(table, "worktree", mode.id().into()),
        })?;
        self.chat_worktree = mode;
        Ok(())
    }

    /// Persist the agent new threads start with; the default agent removes it.
    pub fn save_chat_agent(&mut self, agent: ChatHarness) -> Result<(), String> {
        update_table(&self.path, "chat", |table| {
            if agent == ChatHarness::default() {
                table.remove("agent");
            } else {
                set_table_value(table, "agent", agent.program().into());
            }
        })?;
        self.chat_agent = agent;
        Ok(())
    }

    /// Persist whether the status line counts running sub-agents; on, the default,
    /// removes it.
    pub fn save_chat_agents_bar(&mut self, shown: bool) -> Result<(), String> {
        update_table(&self.path, "chat", |table| {
            if shown {
                table.remove("agents_bar");
            } else {
                set_table_value(table, "agents_bar", false.into());
            }
        })?;
        self.chat_agents_bar = shown;
        Ok(())
    }

    /// Persist what Compi remembers of `harness`'s models; nothing removes its table.
    pub fn save_chat_models(
        &mut self,
        harness: ChatHarness,
        models: ChatModels,
    ) -> Result<(), String> {
        update_table(&self.path, "chat", |table| {
            if models == ChatModels::default() {
                table.remove(harness.program());
                return;
            }
            let item = table
                .entry(harness.program())
                .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
            if !item.is_table() {
                *item = toml_edit::Item::Table(toml_edit::Table::new());
            }
            let Some(models_table) = item.as_table_mut() else {
                return;
            };
            let text = |key: &str, value: &Option<String>, table: &mut toml_edit::Table| match value
            {
                Some(value) => set_table_value(table, key, value.as_str().into()),
                None => {
                    table.remove(key);
                }
            };
            let list = |key: &str, values: &[String], table: &mut toml_edit::Table| {
                if values.is_empty() {
                    table.remove(key);
                } else {
                    let array = values
                        .iter()
                        .map(String::as_str)
                        .collect::<toml_edit::Array>();
                    set_table_value(table, key, toml_edit::Value::Array(array));
                }
            };
            text("model", &models.picks.model, models_table);
            text("thinking", &models.picks.thought_level, models_table);
            list("favorites", &models.favorites, models_table);
            list("recent", &models.recents, models_table);
            match models.side {
                Some(side) => set_table_value(models_table, "side", side_name(side).into()),
                None => {
                    models_table.remove("side");
                }
            }
        })?;
        if models == ChatModels::default() {
            self.chat_models.remove(&harness);
        } else {
            self.chat_models.insert(harness, models);
        }
        Ok(())
    }

    /// The program a new chat with `harness` prefers: on Windows the side
    /// `[chat.<program>] side` names, else its Linux one (in WSL, where a Windows folder
    /// can run it too); `None` elsewhere, where there is one.
    pub fn chat_prefer(&self, harness: ChatHarness) -> Option<AgentSide> {
        cfg!(windows).then(|| {
            self.chat_models
                .get(&harness)
                .and_then(|models| models.side)
                .unwrap_or(AgentSide::Linux)
        })
    }

    /// The agent a new thread in `project` starts with: the project's
    /// (`[projects."<key>"] agent`), else `[chat] agent`.
    pub fn new_thread_agent(&self, project: Option<&compi_protocol::Project>) -> ChatHarness {
        project
            .and_then(|project| self.projects.get(&self.project_settings_key(project)))
            .and_then(|settings| settings.agent)
            .unwrap_or(self.chat_agent)
    }

    /// The starting checkout before the draft chooses Local or Worktree.
    pub fn new_thread_worktree(
        &self,
        project: Option<&compi_protocol::Project>,
    ) -> ChatWorktreeMode {
        project
            .and_then(|project| self.projects.get(&self.project_settings_key(project)))
            .and_then(|settings| settings.worktree)
            .unwrap_or(self.chat_worktree)
    }

    /// A new session remembers the harness's picks, with the project's model for its agent.
    pub fn new_session_picks(
        &self,
        harness: ChatHarness,
        project: Option<&compi_protocol::Project>,
    ) -> ChatPicks {
        let mut picks = self
            .chat_models
            .get(&harness)
            .map(|models| models.picks.clone())
            .unwrap_or_default();
        if let Some(settings) =
            project.and_then(|project| self.projects.get(&self.project_settings_key(project)))
            && settings.agent.unwrap_or(self.chat_agent) == harness
            && let Some(model) = &settings.model
        {
            picks.model = Some(model.clone());
        }
        picks
    }

    /// The key `[projects]` keeps `project` under: its own (`project_key`), unless a
    /// project is kept for the same folder under another name (`project_folder_key`).
    pub fn project_settings_key(&self, project: &compi_protocol::Project) -> String {
        let key = project_key(project);
        if self.projects.contains_key(&key) {
            return key;
        }
        let folder = project_folder_key(project);
        self.projects
            .keys()
            .filter(|saved| {
                project_from_key(saved).is_some_and(|saved| project_folder_key(&saved) == folder)
            })
            .min()
            .cloned()
            .unwrap_or(key)
    }

    /// The project `[projects]` keeps for `project`'s folder, by whichever name.
    pub fn kept_project(
        &self,
        project: &compi_protocol::Project,
    ) -> Option<compi_protocol::Project> {
        let key = self.project_settings_key(project);
        self.projects
            .contains_key(&key)
            .then(|| project_from_key(&key))
            .flatten()
    }

    /// The project whose defaults a chat uses. A split or terminal view can start a
    /// draft in a different project without changing the enclosing tab's project.
    /// Compare folder identities, but keep the original execution path on the chat.
    pub fn chat_project(
        &self,
        environment: &compi_protocol::ContentEnvironment,
        folder: &str,
        tab: Option<&compi_protocol::Project>,
    ) -> compi_protocol::Project {
        let folder = folder_key(environment, folder);
        let closest = self
            .projects
            .iter()
            .filter_map(|(key, settings)| {
                if settings.archived {
                    return None;
                }
                let project = project_from_key(key)?;
                let root = project_folder_key(&project);
                // When both names of a mounted checkout have settings, prefer
                // the draft's own environment over an arbitrary key ordering.
                let rank = (root.len(), project.environment == *environment);
                contains_folder_key(&root, &folder).then_some((rank, key, project))
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)));
        if let Some((_, _, project)) = closest {
            return project;
        }
        let home = self.home_project();
        if folder != project_folder_key(&home)
            && let Some(tab) = tab
        {
            // The daemon can identify a tab's project through a filesystem alias the
            // lexical folder comparison above cannot resolve (notably WSL symlinks).
            let key = self.project_settings_key(tab);
            if self
                .projects
                .get(&key)
                .is_some_and(|settings| !settings.archived)
                && let Some(project) = project_from_key(&key)
            {
                return project;
            }
        }
        home
    }

    /// The Home project: the Start folder (`[shell] working_directory`), else this
    /// machine's home folder. Every tab outside a saved project is in it, and it is
    /// always listed.
    pub fn home_project(&self) -> compi_protocol::Project {
        let root = self
            .launch
            .as_ref()
            .ok()
            .and_then(|launch| launch.profile.working_directory.clone())
            .or_else(|| {
                std::env::home_dir().and_then(|home| home.into_os_string().into_string().ok())
            })
            .unwrap_or_else(|| "~".to_owned());
        compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Host,
            root,
        }
    }

    /// Whether `project` is Home's folder, by whichever name.
    pub fn is_home_project(&self, project: &compi_protocol::Project) -> bool {
        project_folder_key(project) == project_folder_key(&self.home_project())
    }

    /// The projects Review lists: every saved project not archived, and Home; pinned
    /// first, then in their dragged order, then by key.
    pub fn review_projects(&self) -> Vec<compi_protocol::Project> {
        let home = self.home_project();
        let home_folder = project_folder_key(&home);
        let mut entries: Vec<_> = self
            .projects
            .iter()
            .filter_map(|(key, settings)| {
                let project = project_from_key(key)?;
                let is_home = project_folder_key(&project) == home_folder;
                (is_home || !settings.archived).then_some((
                    !settings.pinned,
                    settings.order.unwrap_or(u32::MAX),
                    key.as_str(),
                    is_home,
                    project,
                ))
            })
            .collect();
        if !entries.iter().any(|entry| entry.3) {
            entries.push((false, u32::MAX, "", true, home));
        }
        entries.sort_unstable_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        entries.into_iter().map(|entry| entry.4).collect()
    }

    /// What `project` has before anything is set for it: nothing, but Home is pinned.
    fn new_project_settings(&self, project: &compi_protocol::Project) -> ProjectSettings {
        ProjectSettings {
            pinned: self.is_home_project(project),
            ..ProjectSettings::default()
        }
    }

    /// What is set for `project`, else what it has before anything is set.
    pub fn project_settings_or_new(&self, project: &compi_protocol::Project) -> ProjectSettings {
        self.projects
            .get(&self.project_settings_key(project))
            .cloned()
            .unwrap_or_else(|| self.new_project_settings(project))
    }

    /// Whether `project` is pinned; Home is until something is set for it.
    pub fn project_pinned(&self, project: &compi_protocol::Project) -> bool {
        self.projects
            .get(&self.project_settings_key(project))
            .map_or_else(|| self.is_home_project(project), |settings| settings.pinned)
    }

    /// Persist what you set for the project under `key` (`project_key`) in Settings →
    /// Projects; nothing set removes its table.
    pub fn save_project_settings(
        &mut self,
        key: &str,
        settings: ProjectSettings,
    ) -> Result<(), String> {
        update_table(&self.path, "projects", |projects| {
            projects.set_implicit(true);
            write_project_table(projects, key, &settings);
        })?;
        if settings == ProjectSettings::default() {
            self.projects.remove(key);
        } else {
            self.projects.insert(key.to_owned(), settings);
        }
        Ok(())
    }

    /// Persist the projects' order: each of `keys` (`project_settings_key`) is numbered
    /// by its place. A project with nothing set yet keeps what it has before (Home
    /// stays pinned).
    pub fn save_project_order(&mut self, keys: &[String]) -> Result<(), String> {
        let ordered: Vec<(&String, ProjectSettings)> = keys
            .iter()
            .zip(0..)
            .map(|(key, place)| {
                let mut settings = self.projects.get(key).cloned().unwrap_or_else(|| {
                    project_from_key(key)
                        .map(|project| self.new_project_settings(&project))
                        .unwrap_or_default()
                });
                settings.order = Some(place);
                (key, settings)
            })
            .collect();
        update_table(&self.path, "projects", |projects| {
            projects.set_implicit(true);
            for (key, settings) in &ordered {
                write_project_table(projects, key, settings);
            }
        })?;
        self.projects.extend(
            ordered
                .into_iter()
                .map(|(key, settings)| (key.clone(), settings)),
        );
        Ok(())
    }

    /// Persist tab bar visibility; the default leaves no key behind.
    pub fn save_tab_bar_visibility(&mut self, visibility: TabBarVisibility) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| match visibility {
            TabBarVisibility::Always => {
                table.remove("tab_bar_visibility");
            }
            visibility => set_table_value(table, "tab_bar_visibility", visibility.id().into()),
        })?;
        self.tab_bar_visibility = visibility;
        Ok(())
    }

    /// Persist whether projects naming a group are gathered in the sidebar; on, the
    /// default, removes the key.
    pub fn save_group_projects(&mut self, grouped: bool) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| {
            if grouped {
                table.remove("group_projects");
            } else {
                set_table_value(table, "group_projects", false.into());
            }
        })?;
        self.group_projects = grouped;
        Ok(())
    }

    /// Persist what a terminal does when a dev server starts; Offer, the default,
    /// removes it.
    pub fn save_dev_server(&mut self, action: DevServer) -> Result<(), String> {
        update_table(&self.path, "workspace", |table| match action {
            DevServer::Offer => {
                table.remove("dev_server");
            }
            action => set_table_value(table, "dev_server", action.id().into()),
        })?;
        self.dev_server = action;
        Ok(())
    }

    /// Save or replace a named arrangement without touching other settings.
    pub fn save_layout_preset(&mut self, name: &str, shape: &Shape) -> Result<(), String> {
        if !valid_preset_name(name) {
            return Err(format!(
                "Preset names must be 1–{} characters without leading/trailing spaces or control characters",
                crate::arrangement::MAX_PRESET_NAME_CHARS
            ));
        }
        shape.validate().map_err(str::to_owned)?;
        if !self.layout_presets.contains_key(name) && self.layout_presets.len() >= MAX_NAMED_PRESETS
        {
            return Err(format!(
                "At most {MAX_NAMED_PRESETS} layout presets are supported; delete one first"
            ));
        }
        let shape = rounded_shape(shape);
        let toml_edit::Value::InlineTable(root) = shape_to_toml(&shape) else {
            unreachable!("a validated preset has a root split");
        };
        update_table(&self.path, "layout_presets", |table| {
            table.set_implicit(true);
            table.insert(name, toml_edit::Item::Table(root.into_table()));
        })?;
        self.layout_presets.insert(name.to_owned(), shape);
        Ok(())
    }

    pub fn remove_layout_preset(&mut self, name: &str) -> Result<(), String> {
        if !self.layout_presets.contains_key(name) {
            return Err(format!("Layout preset {name:?} does not exist"));
        }
        update_table(&self.path, "layout_presets", |table| {
            table.remove(name);
        })?;
        self.layout_presets.remove(name);
        Ok(())
    }

    /// Check a same-user forwarded configuration before it reaches native UI or
    /// launch code. A stored launch error is a valid, inspectable configuration;
    /// callers must separately require `launch.as_ref()` when creating work.
    pub fn validate_launch(&self) -> Result<(), String> {
        for font in [&self.font, &self.configured_font] {
            if !valid_family(&font.family)
                || !valid_number(f64::from(font.size), 6.0, 72.0)
                || !valid_number(f64::from(font.line_height), 1.0, 3.0)
                || font.fallbacks.iter().any(|family| !valid_family(family))
            {
                return Err("Forwarded configuration has invalid font settings".to_owned());
            }
        }
        if !valid_sidebar_width(f64::from(self.sidebar_width))
            || !valid_sidebar_width(f64::from(self.configured_sidebar_width))
            || !valid_terminal_opacity(f64::from(self.appearance.terminal_opacity))
            || !valid_terminal_opacity(f64::from(self.configured_appearance.terminal_opacity))
        {
            return Err("Forwarded configuration has invalid presentation values".to_owned());
        }
        for (id, shortcut) in &self.keybindings {
            if crate::commands::by_id(id).is_none() {
                return Err(format!(
                    "Forwarded configuration names unknown command {id:?}"
                ));
            }
            crate::commands::validate_shortcut(shortcut)
                .map_err(|error| format!("Invalid shortcut for {id}: {error}"))?;
        }
        if self.layout_presets.len() > MAX_NAMED_PRESETS
            || self
                .layout_presets
                .iter()
                .any(|(name, shape)| !valid_preset_name(name) || shape.validate().is_err())
        {
            return Err("Forwarded configuration has invalid layout presets".to_owned());
        }
        if let Ok(launch) = &self.launch {
            if launch.scrollback_lines > 100_000 || launch.graphics_bytes > MAX_GRAPHICS_BYTES {
                return Err("Forwarded configuration exceeds terminal resource limits".to_owned());
            }
            for value in [
                &launch.profile.executable,
                &launch.profile.working_directory,
                &launch.profile.distribution,
            ]
            .into_iter()
            .flatten()
            {
                if value.trim().is_empty() || value.chars().any(char::is_control) {
                    return Err(
                        "Forwarded launch has an invalid executable, directory, or distribution"
                            .to_owned(),
                    );
                }
            }
            if launch.profile.args.iter().any(|arg| arg.contains('\0'))
                || launch.env.iter().any(|(key, value)| {
                    key.is_empty() || key.contains(['=', '\0']) || value.contains('\0')
                })
            {
                return Err("Forwarded launch contains invalid arguments or environment".to_owned());
            }
        }
        Ok(())
    }
}

fn valid_sidebar_width(width: f64) -> bool {
    valid_number(
        width,
        f64::from(MIN_SIDEBAR_WIDTH),
        f64::from(MAX_SIDEBAR_WIDTH),
    )
}

fn valid_terminal_opacity(opacity: f64) -> bool {
    valid_number(
        opacity,
        f64::from(MIN_TERMINAL_OPACITY),
        f64::from(MAX_TERMINAL_OPACITY),
    )
}

fn table<'a>(
    document: &'a toml::Table,
    key: &str,
    loaded: &mut LoadedConfig,
) -> Option<&'a toml::Table> {
    let value = document.get(key)?;
    match value.as_table() {
        Some(table) => Some(table),
        None => {
            invalid(loaded, key, "a table", "configuration");
            None
        }
    }
}

fn apply_presentation(document: &toml::Table, loaded: &mut LoadedConfig) {
    if let Some(appearance) = table(document, "appearance", loaded) {
        if let Some(value) = appearance.get("theme") {
            if let Some(theme) = value.as_str().and_then(ThemeId::parse) {
                loaded.appearance.terminal_theme = theme.clone();
                loaded.appearance.theme = theme;
                loaded.provenance.theme = ValueSource::Configuration;
            } else {
                invalid(
                    loaded,
                    "appearance.theme",
                    "a valid theme ID",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("terminal_theme") {
            if let Some(theme) = value.as_str().and_then(ThemeId::parse) {
                loaded.appearance.terminal_theme = theme;
            } else {
                invalid(
                    loaded,
                    "appearance.terminal_theme",
                    "a valid theme ID",
                    "configuration",
                );
            }
        }
        loaded.appearance.terminal_theme_override =
            loaded.appearance.terminal_theme != loaded.appearance.theme;
        if let Some(value) = appearance.get("terminal_theme_override") {
            if let Some(enabled) = value.as_bool() {
                loaded.appearance.terminal_theme_override = enabled;
            } else {
                invalid(
                    loaded,
                    "appearance.terminal_theme_override",
                    "a boolean",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("favorites") {
            if let Some(favorites) = value.as_array() {
                for (index, value) in favorites.iter().enumerate() {
                    if let Some(theme) = value.as_str().and_then(ThemeId::parse) {
                        if !loaded.theme_favorites.contains(&theme) {
                            loaded.theme_favorites.push(theme);
                        }
                    } else {
                        invalid(
                            loaded,
                            &format!("appearance.favorites[{index}]"),
                            "a valid theme ID",
                            "configuration",
                        );
                    }
                }
            } else {
                invalid(
                    loaded,
                    "appearance.favorites",
                    "an array of valid theme IDs",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("mode") {
            if let Some(mode) = value.as_str().and_then(AppearanceMode::parse) {
                loaded.appearance.mode = Some(mode);
            } else {
                invalid(
                    loaded,
                    "appearance.mode",
                    "system, light or dark",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("variants") {
            if let Some(families) = value.as_table() {
                for (family, sides) in families {
                    let mut variants = ThemeVariants::default();
                    let parsed = sides.as_table().is_some_and(|sides| {
                        sides.iter().all(|(side, theme)| {
                            let slot = match side.as_str() {
                                "dark" => &mut variants.dark,
                                "light" => &mut variants.light,
                                _ => return false,
                            };
                            *slot = theme.as_str().and_then(ThemeId::parse);
                            slot.is_some()
                        })
                    });
                    if parsed {
                        loaded.theme_variants.insert(family.clone(), variants);
                    } else {
                        invalid(
                            loaded,
                            &format!("appearance.variants.{family}"),
                            "a table of dark and light theme IDs",
                            "configuration",
                        );
                    }
                }
            } else {
                invalid(
                    loaded,
                    "appearance.variants",
                    "a table of theme families",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("terminal_opacity") {
            if let Some(opacity) = number(value).filter(|value| valid_terminal_opacity(*value)) {
                loaded.appearance.terminal_opacity = opacity as f32;
                loaded.provenance.terminal_opacity = ValueSource::Configuration;
            } else {
                invalid(
                    loaded,
                    "appearance.terminal_opacity",
                    "a finite number from 0.1 through 1.0",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("background_effect") {
            if let Some(effect) = value.as_str().and_then(BackgroundEffect::parse) {
                loaded.appearance.background_effect = effect;
                loaded.provenance.background_effect = ValueSource::Configuration;
            } else {
                invalid(
                    loaded,
                    "appearance.background_effect",
                    "opaque, clear or blurred",
                    "configuration",
                );
            }
        }
        loaded.appearance.transparent_background =
            loaded.appearance.background_effect != BackgroundEffect::Opaque;
        if loaded.appearance.background_effect == BackgroundEffect::Opaque {
            loaded.appearance.background_effect = BackgroundEffect::Clear;
        }
        if let Some(value) = appearance.get("transparent_background") {
            if let Some(enabled) = value.as_bool() {
                loaded.appearance.transparent_background = enabled;
            } else {
                invalid(
                    loaded,
                    "appearance.transparent_background",
                    "a boolean",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("ui_font") {
            if let Some(ui_font) = value.as_str().and_then(UiFontPreset::parse) {
                loaded.ui_font = ui_font;
            } else {
                invalid(
                    loaded,
                    "appearance.ui_font",
                    "a bundled UI font ID",
                    "configuration",
                );
            }
        }
        if let Some(value) = appearance.get("density") {
            if let Some(density) = value.as_str().and_then(WorkspaceDensity::parse) {
                loaded.density = density;
            } else {
                invalid(
                    loaded,
                    "appearance.density",
                    "\"comfy\" or \"compact\"",
                    "configuration",
                );
            }
        }
    }
    if let Some(layout) = table(document, "layout", loaded) {
        if let Some(value) = layout.get("sidebar_width") {
            if let Some(width) = number(value).filter(|width| valid_sidebar_width(*width)) {
                loaded.sidebar_width = width as f32;
                loaded.provenance.sidebar_width = ValueSource::Configuration;
            } else {
                invalid(
                    loaded,
                    "layout.sidebar_width",
                    "a finite number from 200 through 600",
                    "configuration",
                );
            }
        }
        // Visibility is never a seed: every window, including tear-offs, starts closed.
        if layout.contains_key("sidebar_visible") {
            loaded.diagnostics.push("layout.sidebar_visible is not supported: every window starts with its workspace sidebar closed".to_owned());
        }
    }
    if let Some(bindings) = table(document, "keybindings", loaded) {
        for (id, value) in bindings {
            let field = format!("keybindings.{id}");
            if crate::commands::by_id(id).is_none() {
                invalid(
                    loaded,
                    &field,
                    "a registered command identifier",
                    "configuration",
                );
                continue;
            }
            match value.as_str() {
                Some(shortcut) => match crate::commands::validate_shortcut(shortcut) {
                    Ok(()) => {
                        loaded.keybindings.insert(id.clone(), shortcut.to_owned());
                    }
                    Err(expected) => invalid(loaded, &field, expected, "configuration"),
                },
                None => invalid(
                    loaded,
                    &field,
                    "a shortcut string (empty to unbind)",
                    "configuration",
                ),
            }
        }
    }
    if let Some(clipboard) = table(document, "clipboard", loaded)
        && let Some(value) = clipboard.get("policy")
    {
        match value.as_str() {
            Some("allow") => loaded.clipboard_policy = ClipboardPolicy::Allow,
            Some("deny") => loaded.clipboard_policy = ClipboardPolicy::Deny,
            _ => invalid(
                loaded,
                "clipboard.policy",
                "allow or deny (terminal OSC 52 writes only)",
                "configuration",
            ),
        }
    }
}

fn apply_layout_presets(document: &toml::Table, loaded: &mut LoadedConfig) {
    let Some(presets) = table(document, "layout_presets", loaded) else {
        return;
    };
    for (name, value) in presets {
        let field = format!("layout_presets.{name}");
        if loaded.layout_presets.len() >= MAX_NAMED_PRESETS {
            loaded.diagnostics.push(format!(
                "Ignoring {field} in configuration ({}): at most {MAX_NAMED_PRESETS} layout presets are supported",
                loaded.path.display()
            ));
            continue;
        }
        match shape_from_toml(value)
            .filter(|shape| valid_preset_name(name) && shape.validate().is_ok())
        {
            Some(shape) => {
                loaded.layout_presets.insert(name.clone(), shape);
            }
            None => invalid(
                loaded,
                &field,
                "a 1–64 character name and a split table with split = \"right\" or \"down\", a ratio strictly between 0 and 1, and first/second set to \"pane\" or a nested split, holding 2–16 panes",
                "configuration",
            ),
        }
    }
}

fn shape_from_toml(value: &toml::Value) -> Option<Shape> {
    if value.as_str() == Some("pane") {
        return Some(Shape::Slot);
    }
    let table = value.as_table()?;
    if table
        .keys()
        .any(|key| !matches!(key.as_str(), "split" | "ratio" | "first" | "second"))
    {
        return None;
    }
    let axis = match table.get("split")?.as_str()? {
        "right" => SplitAxis::Horizontal,
        "down" => SplitAxis::Vertical,
        _ => return None,
    };
    Some(Shape::Split {
        axis,
        ratio: number(table.get("ratio")?)? as f32,
        first: Box::new(shape_from_toml(table.get("first")?)?),
        second: Box::new(shape_from_toml(table.get("second")?)?),
    })
}

fn shape_to_toml(shape: &Shape) -> toml_edit::Value {
    match shape {
        Shape::Slot => "pane".into(),
        Shape::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let mut table = toml_edit::InlineTable::new();
            let split = match axis {
                SplitAxis::Horizontal => "right",
                SplitAxis::Vertical => "down",
            };
            table.insert("split", split.into());
            table.insert("ratio", rounded_ratio(*ratio).into());
            table.insert("first", shape_to_toml(first));
            table.insert("second", shape_to_toml(second));
            toml_edit::Value::InlineTable(table)
        }
    }
}

/// Four decimals keep hand-edited files readable; the ratio stays inside (0, 1).
fn rounded_ratio(ratio: f32) -> f64 {
    ((f64::from(ratio) * 10_000.0).round() / 10_000.0).clamp(0.0001, 0.9999)
}

fn rounded_shape(shape: &Shape) -> Shape {
    match shape {
        Shape::Slot => Shape::Slot,
        Shape::Split {
            axis,
            ratio,
            first,
            second,
        } => Shape::Split {
            axis: *axis,
            ratio: rounded_ratio(*ratio) as f32,
            first: Box::new(rounded_shape(first)),
            second: Box::new(rounded_shape(second)),
        },
    }
}

fn apply_launch(document: &toml::Table, loaded: &mut LoadedConfig) {
    let mut launch = LaunchContext::default();
    let mut errors = Vec::new();
    let mut shell = toml::Table::new();
    if let Some(value) = document.get("shell") {
        match value.as_table() {
            Some(values) => shell.extend(values.clone()),
            None => errors.push("shell must be a table".to_owned()),
        }
    }
    let mut environment = toml::Table::new();
    if let Some(value) = document.get("environment") {
        match value.as_table() {
            Some(values) => environment.extend(values.clone()),
            None => invalid(
                loaded,
                "environment",
                "a table of environment strings",
                "configuration",
            ),
        }
    }
    if let Some(value) = document.get("default_profile") {
        match value.as_str().filter(|name| valid_family(name)) {
            Some(name) => {
                match document
                    .get("profiles")
                    .and_then(toml::Value::as_table)
                    .and_then(|profiles| profiles.get(name))
                    .and_then(toml::Value::as_table)
                {
                    Some(profile) => {
                        for (key, value) in profile {
                            if key == "environment" {
                                match value.as_table() {
                                    Some(values) => environment.extend(values.clone()),
                                    None => invalid(
                                        loaded,
                                        &format!("profiles.{name}.environment"),
                                        "a table of environment strings",
                                        "configuration",
                                    ),
                                }
                            } else {
                                shell.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    None => errors.push(format!(
                        "default_profile {name:?} does not name a profile table"
                    )),
                }
            }
            None => errors.push("default_profile must be a nonempty profile name".to_owned()),
        }
    }
    for (key, target) in [
        ("executable", &mut launch.profile.executable),
        ("working_directory", &mut launch.profile.working_directory),
        ("distribution", &mut launch.profile.distribution),
    ] {
        if let Some(value) = shell.get(key) {
            if let Some(text) = value
                .as_str()
                .filter(|text| !text.trim().is_empty() && !text.chars().any(char::is_control))
            {
                // Do not split/expand shell strings or test WSL paths on Windows.
                // Host executable and cwd existence is validated by the daemon.
                *target = Some(text.to_owned());
            } else {
                errors.push(format!(
                    "shell.{key} must be nonempty text without control characters"
                ));
            }
        }
    }
    if let Some(value) = shell.get("args") {
        match value.as_array() {
            Some(values) => {
                for (index, value) in values.iter().enumerate() {
                    match value.as_str().filter(|value| !value.contains('\0')) {
                        Some(value) => launch.profile.args.push(value.to_owned()),
                        None => {
                            errors.push(format!("shell.args[{index}] must be a string without NUL"))
                        }
                    }
                }
            }
            None => errors.push("shell.args must be an array of literal arguments".to_owned()),
        }
    }
    if let Some(value) = shell.get("login") {
        match value.as_bool() {
            Some(login) => launch.profile.login = Some(login),
            None => errors.push("shell.login must be true or false".to_owned()),
        }
    }
    // Absent only where `settle_windows_shell` could not write it: a fresh install's choice.
    launch.profile.windows_shell = WindowsShell::Automatic;
    if let Some(value) = shell.get("windows") {
        match value.as_str().and_then(WindowsShell::from_id) {
            Some(windows_shell) => launch.profile.windows_shell = windows_shell,
            None => errors
                .push(r#"shell.windows must be "automatic", "powershell" or "wsl""#.to_owned()),
        }
    }
    for (key, value) in environment {
        if key.is_empty() || key.contains(['=', '\0']) {
            invalid(
                loaded,
                &format!("environment.{key}"),
                "a nonempty name without = or NUL",
                "configuration",
            );
            continue;
        }
        match value.as_str().filter(|value| !value.contains('\0')) {
            Some(value) => {
                launch.env.insert(key, value.to_owned());
            }
            None => invalid(
                loaded,
                &format!("environment.{key}"),
                "a string without NUL",
                "configuration",
            ),
        }
    }
    let other = match shell.get("other_shell_commands") {
        None => true,
        Some(value) => match value.as_bool() {
            Some(enabled) => enabled,
            None => {
                errors.push("shell.other_shell_commands must be true or false".into());
                true
            }
        },
    };
    launch.env.insert(
        "COMPI_OTHER_SHELL_COMMANDS".into(),
        if other { "1" } else { "0" }.into(),
    );
    if let Some(limits) = table(document, "limits", loaded) {
        for (key, max, target) in [
            ("scrollback_lines", 100_000, &mut launch.scrollback_lines),
            (
                "graphics_bytes",
                MAX_GRAPHICS_BYTES as i64,
                &mut launch.graphics_bytes,
            ),
        ] {
            if let Some(value) = limits.get(key) {
                match value.as_integer().filter(|value| (0..=max).contains(value)) {
                    Some(value) => *target = value as usize,
                    None => invalid(
                        loaded,
                        &format!("limits.{key}"),
                        &format!("an integer from 0 through {max}"),
                        "configuration",
                    ),
                }
            }
        }
    }
    if errors.is_empty() {
        loaded.launch = Ok(launch);
    } else {
        let message = format!(
            "Cannot launch configured shell ({}): {}. Fix the configuration before creating work; no fallback executable was selected.",
            loaded.path.display(),
            errors.join("; ")
        );
        loaded.diagnostics.push(message.clone());
        loaded.launch = Err(message);
    }
}

/// Whether the configuration names the Windows shell, in `[shell]` or the default profile.
fn names_windows_shell(document: &toml::Table) -> bool {
    let in_table = |table: Option<&toml::Value>| {
        table
            .and_then(toml::Value::as_table)
            .is_some_and(|table| table.contains_key("windows"))
    };
    in_table(document.get("shell"))
        || document
            .get("default_profile")
            .and_then(toml::Value::as_str)
            .is_some_and(|name| {
                in_table(
                    document
                        .get("profiles")
                        .and_then(toml::Value::as_table)
                        .and_then(|profiles| profiles.get(name)),
                )
            })
}

/// Run by the app and the CLI before they load the configuration. The first time a version
/// with the Windows shell setting runs, writes the shell new tabs start: WSL for someone
/// who used Compi before, when every shell was WSL; else automatic.
pub fn settle_windows_shell(explicit: Option<&Path>) {
    if !cfg!(windows) {
        return;
    }
    let selected =
        explicit.is_some() || std::env::var_os("COMPI_CONFIG_FILE").is_some_and(|v| !v.is_empty());
    let Ok(path) = config_path(explicit, std::env::consts::OS, |key| std::env::var_os(key)) else {
        return;
    };
    // A selected file that is missing is reported where it is loaded, not created here.
    if selected && !path.exists() {
        return;
    }
    if let Ok(data) = compi_protocol::paths::data_dir() {
        settle_windows_shell_in(&path, crate::release_notes::prior_window_state(&data));
    }
}

fn settle_windows_shell_in(path: &Path, used_before: bool) {
    let named = match fs::read_to_string(path) {
        Ok(source) => match source.parse::<toml::Table>() {
            Ok(document) => names_windows_shell(&document),
            // Its error is reported where the file is loaded.
            Err(_) => return,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return,
    };
    if !named {
        let shell = if used_before {
            WindowsShell::Wsl
        } else {
            WindowsShell::Automatic
        };
        let _ = save_windows_shell(path, shell);
    }
}

fn save_windows_shell(path: &Path, shell: WindowsShell) -> Result<(), String> {
    update_table(path, "shell", |table| {
        set_table_value(table, "windows", shell.id().into());
    })
}

/// Explicit path > COMPI_CONFIG_FILE > native path; CLI font values > file > defaults.
/// A missing native default file is normal. A missing explicitly selected file is diagnosed.
pub fn load(path: Option<&Path>, overrides: FontOverrides) -> LoadedConfig {
    let environment_path = std::env::var_os("COMPI_CONFIG_FILE").filter(|value| !value.is_empty());
    let explicitly_selected = path.is_some() || environment_path.is_some();
    let selected = config_path(path, std::env::consts::OS, |key| {
        if key == "COMPI_CONFIG_FILE" {
            environment_path.clone()
        } else {
            std::env::var_os(key)
        }
    });
    let mut loaded = LoadedConfig::default();
    match selected {
        Ok(path) => {
            loaded.path = path;
            match std::fs::read_to_string(&loaded.path) {
                Ok(source) => apply_source(&source, &mut loaded),
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound && !explicitly_selected => {}
                Err(error) => {
                    let message = format!(
                        "Cannot read configuration {}: {error}; using presentation defaults and blocking new launches until configuration is repaired",
                        loaded.path.display()
                    );
                    loaded.launch = Err(message.clone());
                    loaded.diagnostics.push(message);
                }
            }
        }
        Err(error) => loaded.diagnostics.push(error),
    }
    loaded.configured_font = loaded.font.clone();
    loaded.configured_appearance = loaded.appearance.clone();
    loaded.configured_sidebar_width = loaded.sidebar_width;
    apply_overrides(overrides, &mut loaded);
    loaded
}

fn save_appearance(path: &Path, appearance: &AppearanceSettings) -> Result<(), String> {
    if !valid_terminal_opacity(f64::from(appearance.terminal_opacity)) {
        return Err("Terminal opacity must be between 0.1 and 1.0".to_owned());
    }
    update_appearance(path, |table| {
        set_table_value(table, "theme", appearance.theme.id().into());
        set_table_value(
            table,
            "terminal_theme",
            appearance.terminal_theme.id().into(),
        );
        set_table_value(
            table,
            "terminal_theme_override",
            appearance.terminal_theme_override.into(),
        );
        set_table_value(
            table,
            "transparent_background",
            appearance.transparent_background.into(),
        );
        let opacity = (f64::from(appearance.terminal_opacity) * 1_000_000.0).round() / 1_000_000.0;
        set_table_value(table, "terminal_opacity", opacity.into());
        set_table_value(
            table,
            "background_effect",
            appearance.background_effect.id().into(),
        );
        // Not written until picked: a missing mode follows the theme's side.
        if let Some(mode) = appearance.mode {
            set_table_value(table, "mode", mode.id().into());
        }
    })
}

fn set_table_value(table: &mut toml_edit::Table, key: &str, mut value: toml_edit::Value) {
    if let Some(previous) = table.get(key).and_then(toml_edit::Item::as_value) {
        *value.decor_mut() = previous.decor().clone();
    }
    table[key] = toml_edit::Item::Value(value);
}

/// Writes `settings` as `[projects]`'s table `key`; nothing set removes it.
fn write_project_table(projects: &mut toml_edit::Table, key: &str, settings: &ProjectSettings) {
    if *settings == ProjectSettings::default() {
        projects.remove(key);
        return;
    }
    let item = projects
        .entry(key)
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
    if !item.is_table() {
        *item = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let Some(table) = item.as_table_mut() else {
        return;
    };
    let mut set = |field: &str, value: Option<toml_edit::Value>| match value {
        Some(value) => set_table_value(table, field, value),
        None => {
            table.remove(field);
        }
    };
    set("saved", settings.saved.then(|| true.into()));
    set("name", settings.name.as_deref().map(Into::into));
    set("icon", settings.icon.as_ref().map(project_icon_to_toml));
    set("pinned", settings.pinned.then(|| true.into()));
    set("archived", settings.archived.then(|| true.into()));
    set("order", settings.order.map(|order| i64::from(order).into()));
    set("group", settings.group.as_deref().map(Into::into));
    set("agent", settings.agent.map(|agent| agent.program().into()));
    set("model", settings.model.as_deref().map(Into::into));
    set("worktree", settings.worktree.map(|mode| mode.id().into()));
}

fn update_appearance(
    path: &Path,
    update: impl FnOnce(&mut toml_edit::Table),
) -> Result<(), String> {
    update_table(path, "appearance", update)
}

fn update_table(
    path: &Path,
    table_name: &str,
    update: impl FnOnce(&mut toml_edit::Table),
) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("No configuration path could be resolved; see Diagnostics".to_owned());
    }
    let _serialized = CONFIG_WRITES
        .lock()
        .map_err(|_| "Configuration write lock is unavailable".to_owned())?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Cannot create {}: {error}", parent.display()))?;
    }
    let lock_path = path.with_extension("toml.lock");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| format!("Cannot lock {}: {error}", path.display()))?;
    lock_file
        .lock()
        .map_err(|error| format!("Cannot lock {}: {error}", path.display()))?;
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "version = 1\n".to_owned(),
        Err(error) => return Err(format!("Cannot read {}: {error}", path.display())),
    };
    let mut document = source.parse::<toml_edit::DocumentMut>().map_err(|error| {
        format!(
            "Cannot update malformed TOML in {}: {error}",
            path.display()
        )
    })?;
    if document
        .get("version")
        .and_then(toml_edit::Item::as_integer)
        != Some(1)
    {
        return Err(format!(
            "Cannot update {}: expected version = 1",
            path.display()
        ));
    }
    match document.get(table_name) {
        Some(item) if !item.is_table() => {
            return Err(format!(
                "Cannot update {}: {table_name} must be a table",
                path.display()
            ));
        }
        None => {
            document[table_name] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        Some(_) => {}
    }
    let table = document[table_name]
        .as_table_mut()
        .expect("configuration table was created or validated");
    update(table);

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Cannot create {}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("toml.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(document.to_string().as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace_config_file(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|error| format!("Cannot save {}: {error}", path.display()))
}

#[cfg(unix)]
fn replace_config_file(temporary: &Path, destination: &Path) -> std::io::Result<()> {
    fs::rename(temporary, destination)?;
    if let Some(parent) = destination.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(windows)]
fn replace_config_file(temporary: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        },
        core::PCWSTR,
    };
    let temporary: Vec<u16> = temporary
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(temporary.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )?;
    }
    Ok(())
}

// Environment lookup is injected so all native path rules can be exercised on any host.
fn config_path(
    explicit: Option<&Path>,
    platform: &str,
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path.to_owned());
    }
    let value = |key| {
        env(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = value("COMPI_CONFIG_FILE") {
        return Ok(path);
    }
    let directory = match platform {
        "windows" => value("LOCALAPPDATA").map(|path| path.join("Compi")),
        "macos" => value("HOME").map(|path| path.join("Library/Application Support/Compi")),
        _ => value("XDG_CONFIG_HOME")
            .or_else(|| value("HOME").map(|path| path.join(".config")))
            .map(|path| path.join("compi")),
    };
    directory.map(|path| path.join("config.toml")).ok_or_else(|| {
        "Cannot locate the native configuration directory; set COMPI_CONFIG_FILE or --config; using defaults".to_owned()
    })
}

fn apply_source(source: &str, loaded: &mut LoadedConfig) {
    let document = match source.parse::<toml::Table>() {
        Ok(document) => document,
        Err(error) => {
            let message = format!(
                "Invalid TOML in {}: {error}; using presentation defaults and blocking new launches until configuration is repaired",
                loaded.path.display()
            );
            loaded.launch = Err(message.clone());
            loaded.diagnostics.push(message);
            return;
        }
    };
    if document.get("version").and_then(toml::Value::as_integer) != Some(1) {
        let message = format!(
            "Unsupported or missing configuration version in {}; expected version = 1; using presentation defaults and blocking new launches until configuration is repaired",
            loaded.path.display()
        );
        loaded.launch = Err(message.clone());
        loaded.diagnostics.push(message);
        return;
    }
    apply_presentation(&document, loaded);
    apply_layout_presets(&document, loaded);
    apply_launch(&document, loaded);
    apply_projects(&document, loaded);
    if let Some(metadata) = table(&document, "metadata", loaded) {
        for key in ["directory", "process", "git", "dimensions"] {
            if let Some(value) = metadata.get(key) {
                if let Some(enabled) = value.as_bool() {
                    match key {
                        "directory" => loaded.metadata.directory = enabled,
                        "process" => loaded.metadata.process = enabled,
                        "git" => loaded.metadata.git = enabled,
                        _ => loaded.metadata.dimensions = enabled,
                    }
                } else {
                    invalid(
                        loaded,
                        &format!("metadata.{key}"),
                        "true or false",
                        "configuration",
                    );
                }
            }
        }
    }
    if let Some(program_status) = table(&document, "program_status", loaded) {
        for key in ["tabs", "panes", "sidebar"] {
            let Some(value) = program_status.get(key) else {
                continue;
            };
            match value.as_bool() {
                Some(enabled) => match key {
                    "tabs" => loaded.program_status.tabs = enabled,
                    "panes" => loaded.program_status.panes = enabled,
                    _ => loaded.program_status.sidebar = enabled,
                },
                None => invalid(
                    loaded,
                    &format!("program_status.{key}"),
                    "true or false",
                    "configuration",
                ),
            }
        }
    }
    if let Some(files) = table(&document, "files", loaded)
        && let Some(value) = files.get("text_size")
    {
        match number(value).filter(|value| {
            valid_number(*value, MIN_FILE_TEXT_SIZE.into(), MAX_FILE_TEXT_SIZE.into())
        }) {
            Some(size) => loaded.file_text_size = Some(size as f32),
            None => invalid(
                loaded,
                "files.text_size",
                "a finite number from 8 through 32",
                "configuration",
            ),
        }
    }
    for area in [UiTextArea::Sidebar, UiTextArea::Interface] {
        if let Some(section) = table(&document, area.table(), loaded)
            && let Some(value) = section.get("text_size")
        {
            match number(value).filter(|value| {
                valid_number(*value, MIN_UI_TEXT_SIZE.into(), MAX_UI_TEXT_SIZE.into())
            }) {
                Some(size) => *loaded.ui_text_sizes.get_mut(area) = size as f32,
                None => invalid(
                    loaded,
                    &format!("{}.text_size", area.table()),
                    "a finite number from 11 through 20",
                    "configuration",
                ),
            }
        }
    }
    if let Some(chat) = table(&document, "chat", loaded) {
        if let Some(value) = chat.get("text_size") {
            match number(value).filter(|value| {
                valid_number(*value, MIN_CHAT_TEXT_SIZE.into(), MAX_CHAT_TEXT_SIZE.into())
            }) {
                Some(size) => loaded.chat_text_size = size as f32,
                None => invalid(
                    loaded,
                    "chat.text_size",
                    "a finite number from 10 through 32",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("approval") {
            match value.as_str().and_then(parse_chat_approval) {
                Some(approval) => loaded.chat_approval = approval,
                None => invalid(
                    loaded,
                    "chat.approval",
                    "\"harness\", \"always_ask\", \"write\" or \"yolo\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("enter_while_working") {
            match value.as_str().and_then(ChatEnter::parse) {
                Some(enter) => loaded.chat_enter = enter,
                None => invalid(
                    loaded,
                    "chat.enter_while_working",
                    "\"steer\" or \"queue\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("open") {
            match value.as_str().and_then(ChatOpen::parse) {
                Some(open) => loaded.chat_open = open,
                None => invalid(
                    loaded,
                    "chat.open",
                    "\"in_place\" or \"beside\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("worktree") {
            match value.as_str().and_then(ChatWorktreeMode::parse) {
                Some(mode) => loaded.chat_worktree = mode,
                None => invalid(
                    loaded,
                    "chat.worktree",
                    "\"local\" or \"worktree\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("new_tab") {
            match value.as_str().and_then(NewTab::parse) {
                Some(new_tab) => loaded.new_tab = Some(new_tab),
                None => invalid(
                    loaded,
                    "chat.new_tab",
                    "\"chat\" or \"terminal\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("agent") {
            match value.as_str().and_then(ChatHarness::parse) {
                Some(agent) => loaded.chat_agent = agent,
                None => invalid(
                    loaded,
                    "chat.agent",
                    &crate::chat::agent_list(|agent| format!("\"{}\"", agent.program)),
                    "configuration",
                ),
            }
        }
        if let Some(value) = chat.get("agents_bar") {
            match value.as_bool() {
                Some(shown) => loaded.chat_agents_bar = shown,
                None => invalid(loaded, "chat.agents_bar", "true or false", "configuration"),
            }
        }
        for harness in ChatHarness::ALL {
            if let Some(item) = chat.get(harness.program()) {
                let key = format!("chat.{}", harness.program());
                match item.as_table() {
                    Some(table) => {
                        let models = load_chat_models(table, &key, loaded);
                        loaded.chat_models.insert(harness, models);
                    }
                    None => invalid(loaded, &key, "a table", "configuration"),
                }
            }
        }
    }
    if let Some(notifications) = table(&document, "notifications", loaded) {
        if let Some(value) = notifications.get("delivery") {
            match value.as_str().and_then(NotificationDelivery::parse) {
                Some(delivery) => loaded.notifications.delivery = delivery,
                None => invalid(
                    loaded,
                    "notifications.delivery",
                    "\"automatic\", \"in_app\", \"os\" or \"both\"",
                    "configuration",
                ),
            }
        }
        for key in ["attention", "finished"] {
            let Some(value) = notifications.get(key) else {
                continue;
            };
            match value.as_bool() {
                Some(enabled) if key == "attention" => loaded.notifications.attention = enabled,
                Some(enabled) => loaded.notifications.finished = enabled,
                None => invalid(
                    loaded,
                    &format!("notifications.{key}"),
                    "true or false",
                    "configuration",
                ),
            }
        }
        let mut read_sound = |key: &str| {
            let value = notifications.get(key)?;
            let sound = value.as_str().and_then(NotificationSound::parse);
            if sound.is_none() {
                invalid(
                    loaded,
                    &format!("notifications.{key}"),
                    "a Compi or system sound ID, or an imported sound ID",
                    "configuration",
                );
            }
            sound
        };
        let legacy = read_sound("sound");
        let attention = read_sound("attention_sound").or(legacy);
        let finished = read_sound("finished_sound").or(legacy);
        if let Some(sound) = attention {
            loaded.notifications.attention_sound = sound;
        }
        if let Some(sound) = finished {
            loaded.notifications.finished_sound = sound;
        }
        if let Some(value) = notifications.get("focused_pane_after") {
            match value
                .as_integer()
                .and_then(|seconds| u32::try_from(seconds).ok())
                .filter(|seconds| *seconds <= MAX_FOCUSED_PANE_AFTER)
            {
                Some(seconds) => loaded.notifications.focused_pane_after = seconds,
                None => invalid(
                    loaded,
                    "notifications.focused_pane_after",
                    "a whole number of seconds from 0 to 3600",
                    "configuration",
                ),
            }
        }
    }
    if let Some(workspace) = table(&document, "workspace", loaded) {
        if let Some(value) = workspace.get("confirm_close") {
            match value.as_bool() {
                Some(confirm) => loaded.confirm_close = confirm,
                None => invalid(
                    loaded,
                    "workspace.confirm_close",
                    "true or false",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("focus_indicator") {
            match value.as_str().and_then(FocusIndicator::parse) {
                Some(indicator) => loaded.focus_indicator = indicator,
                None => invalid(
                    loaded,
                    "workspace.focus_indicator",
                    "\"marker\", \"outline\", \"dim\" or \"none\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("spinner") {
            match value.as_str().and_then(SpinnerStyle::parse) {
                Some(style) => loaded.spinner = style,
                None => invalid(
                    loaded,
                    "workspace.spinner",
                    "\"spokes\", \"arc\", \"grid\" or \"braille\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("motion") {
            match value.as_str().and_then(MotionPreference::parse) {
                Some(motion) => loaded.motion = motion,
                None => invalid(
                    loaded,
                    "workspace.motion",
                    "\"smooth\", \"subtle\" or \"off\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("tab_bar_visibility") {
            match value.as_str().and_then(TabBarVisibility::parse) {
                Some(visibility) => loaded.tab_bar_visibility = visibility,
                None => invalid(
                    loaded,
                    "workspace.tab_bar_visibility",
                    "\"always\", \"on_hover\" or \"sidebar_only\"",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("group_projects") {
            match value.as_bool() {
                Some(grouped) => loaded.group_projects = grouped,
                None => invalid(
                    loaded,
                    "workspace.group_projects",
                    "true or false",
                    "configuration",
                ),
            }
        }
        if let Some(value) = workspace.get("dev_server") {
            match value.as_str().and_then(DevServer::parse) {
                Some(action) => loaded.dev_server = action,
                None => invalid(
                    loaded,
                    "workspace.dev_server",
                    "\"offer\", \"open\" or \"nothing\"",
                    "configuration",
                ),
            }
        }
    }
    if let Some(updates) = table(&document, "updates", loaded) {
        if let Some(value) = updates.get("check_for_updates") {
            match value.as_bool() {
                Some(enabled) => loaded.updates.check_for_updates = enabled,
                None => invalid(
                    loaded,
                    "updates.check_for_updates",
                    "true or false",
                    "configuration",
                ),
            }
        } else if let Some(value) = updates.get(LEGACY_UPDATE_CHECKS) {
            match legacy_update_checks(value) {
                Some(enabled) => loaded.updates.check_for_updates = enabled,
                None => invalid(
                    loaded,
                    "updates.automatic_checks",
                    "never, on_launch, or daily",
                    "configuration",
                ),
            }
        }
        if let Some(value) = updates.get("download_updates_automatically") {
            match value.as_bool() {
                Some(enabled) => loaded.updates.download_updates_automatically = enabled,
                None => invalid(
                    loaded,
                    "updates.download_updates_automatically",
                    "true or false",
                    "configuration",
                ),
            }
        }
        let mut timestamp = |key: &str| {
            let value = updates.get(key)?;
            let parsed = value.as_integer().filter(|value| *value >= 0);
            if parsed.is_none() {
                invalid(
                    loaded,
                    &format!("updates.{key}"),
                    "a nonnegative Unix timestamp",
                    "configuration",
                );
            }
            parsed.map(|value| value as u64)
        };
        let last_check = timestamp("last_check_unix");
        let last_failed = timestamp("last_check_failed_unix");
        if last_check.is_some() {
            loaded.updates.last_check_unix = last_check;
        }
        if last_failed.is_some() {
            loaded.updates.last_check_failed_unix = last_failed;
        }
    }
    let Some(font) = document.get("font") else {
        return;
    };
    let Some(font) = font.as_table() else {
        invalid(loaded, "font", "a table", "configuration");
        return;
    };
    if let Some(value) = font.get("family") {
        if let Some(family) = value.as_str().filter(|family| valid_family(family)) {
            loaded.font.family = family.trim().to_owned();
            loaded.provenance.font_family = ValueSource::Configuration;
        } else {
            invalid(
                loaded,
                "font.family",
                "nonempty text of at most 256 characters without control characters",
                "configuration",
            );
        }
    }
    if let Some(value) = font.get("size") {
        if let Some(size) = number(value).filter(|value| valid_number(*value, 6.0, 72.0)) {
            loaded.font.size = size as f32;
            loaded.provenance.font_size = ValueSource::Configuration;
        } else {
            invalid(
                loaded,
                "font.size",
                "a finite number from 6 through 72",
                "configuration",
            );
        }
    }
    if let Some(value) = font.get("line_height") {
        if let Some(height) = number(value).filter(|value| valid_number(*value, 1.0, 3.0)) {
            loaded.font.line_height = height as f32;
            loaded.provenance.line_height = ValueSource::Configuration;
        } else {
            invalid(
                loaded,
                "font.line_height",
                "a finite multiplier from 1 through 3",
                "configuration",
            );
        }
    }
    if let Some(value) = font.get("fallbacks") {
        if let Some(fallbacks) = value.as_array() {
            for (index, fallback) in fallbacks.iter().enumerate() {
                if let Some(family) = fallback.as_str().filter(|family| valid_family(family)) {
                    loaded.font.fallbacks.push(family.trim().to_owned());
                } else {
                    invalid(
                        loaded,
                        &format!("font.fallbacks[{index}]"),
                        "a nonempty font family without control characters, at most 256 characters",
                        "configuration",
                    );
                }
            }
        } else {
            invalid(
                loaded,
                "font.fallbacks",
                "an array of font family names",
                "configuration",
            );
        }
    }
}

fn apply_overrides(overrides: FontOverrides, loaded: &mut LoadedConfig) {
    if let Some(family) = overrides.family {
        if valid_family(&family) {
            loaded.font.family = family.trim().to_owned();
            loaded.provenance.font_family = ValueSource::CommandLine;
        } else {
            invalid(
                loaded,
                "--font-family",
                "nonempty text of at most 256 characters without control characters",
                "CLI",
            );
        }
    }
    if let Some(size) = overrides.size {
        if valid_number(f64::from(size), 6.0, 72.0) {
            loaded.font.size = size;
            loaded.provenance.font_size = ValueSource::CommandLine;
        } else {
            invalid(
                loaded,
                "--font-size",
                "a finite number from 6 through 72",
                "CLI",
            );
        }
    }
    if let Some(height) = overrides.line_height {
        if valid_number(f64::from(height), 1.0, 3.0) {
            loaded.font.line_height = height;
            loaded.provenance.line_height = ValueSource::CommandLine;
        } else {
            invalid(
                loaded,
                "--line-height",
                "a finite multiplier from 1 through 3",
                "CLI",
            );
        }
    }
}

fn number(value: &toml::Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|value| value as f64))
}

fn valid_number(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}

fn valid_family(family: &str) -> bool {
    !family.trim().is_empty()
        && family.chars().count() <= 256
        && !family.chars().any(char::is_control)
}

/// One harness's `[chat.<program>]` table, `key` naming it in diagnostics.
fn load_chat_models(table: &toml::Table, key: &str, loaded: &mut LoadedConfig) -> ChatModels {
    let mut models = ChatModels::default();
    for (field, pick) in [
        ("model", &mut models.picks.model),
        ("thinking", &mut models.picks.thought_level),
    ] {
        if let Some(value) = table.get(field) {
            match value.as_str().filter(|value| !value.is_empty()) {
                Some(value) => *pick = Some(value.to_owned()),
                None => invalid(loaded, &format!("{key}.{field}"), "a name", "configuration"),
            }
        }
    }
    for (field, values) in [
        ("favorites", &mut models.favorites),
        ("recent", &mut models.recents),
    ] {
        let Some(value) = table.get(field) else {
            continue;
        };
        let Some(array) = value.as_array() else {
            invalid(
                loaded,
                &format!("{key}.{field}"),
                "a list of names",
                "configuration",
            );
            continue;
        };
        for (index, value) in array.iter().enumerate() {
            match value.as_str().filter(|value| !value.is_empty()) {
                Some(value) if !values.iter().any(|kept| kept == value) => {
                    values.push(value.to_owned());
                }
                Some(_) => {}
                None => invalid(
                    loaded,
                    &format!("{key}.{field}[{index}]"),
                    "a name",
                    "configuration",
                ),
            }
        }
    }
    if let Some(value) = table.get("side") {
        match value.as_str() {
            Some("linux") => models.side = Some(AgentSide::Linux),
            Some("windows") => models.side = Some(AgentSide::Windows),
            _ => invalid(
                loaded,
                &format!("{key}.side"),
                "linux or windows",
                "configuration",
            ),
        }
    }
    models.recents.truncate(MAX_RECENT_CHAT_MODELS);
    models
}

/// `side` as `[chat.<program>] side` writes it.
fn side_name(side: AgentSide) -> &'static str {
    match side {
        AgentSide::Linux => "linux",
        AgentSide::Windows => "windows",
    }
}

fn project_icon_to_toml(icon: &ProjectIcon) -> toml_edit::Value {
    let mut table = toml_edit::InlineTable::new();
    let mut put = |key: &str, value: toml_edit::Value| {
        table.insert(key, value);
    };
    match icon {
        ProjectIcon::Lucide { name, color } => {
            put("kind", "lucide".into());
            put("name", name.as_str().into());
            put("color", i64::from(*color).into());
        }
        ProjectIcon::Emoji { emoji } => {
            put("kind", "emoji".into());
            put("emoji", emoji.as_str().into());
        }
        ProjectIcon::Monogram { text, color } => {
            put("kind", "monogram".into());
            put("text", text.as_str().into());
            put("color", i64::from(*color).into());
        }
        ProjectIcon::File { path } => {
            put("kind", "file".into());
            put("path", path.as_str().into());
        }
    }
    toml_edit::Value::InlineTable(table)
}

/// Whether a project icon read from the configuration can be drawn: a palette colour
/// (0–15), and a monogram of one or two letters or digits.
fn valid_project_icon(icon: &ProjectIcon) -> bool {
    match icon {
        ProjectIcon::Lucide { name, color } => !name.is_empty() && *color < 16,
        ProjectIcon::Emoji { emoji } => !emoji.is_empty(),
        ProjectIcon::Monogram { text, color } => {
            (1..=2).contains(&text.chars().count())
                && text.chars().all(char::is_alphanumeric)
                && *color < 16
        }
        ProjectIcon::File { path } => !path.is_empty(),
    }
}

fn apply_projects(document: &toml::Table, loaded: &mut LoadedConfig) {
    let Some(projects) = table(document, "projects", loaded) else {
        return;
    };
    for (key, value) in projects {
        let field = format!("projects.\"{key}\"");
        let Some(table) = value.as_table() else {
            invalid(loaded, &field, "a table", "configuration");
            continue;
        };
        let mut settings = ProjectSettings::default();
        for (name, slot) in [
            ("name", &mut settings.name),
            ("model", &mut settings.model),
            ("group", &mut settings.group),
        ] {
            if let Some(value) = table.get(name) {
                match value
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    Some(value) => *slot = Some(value.to_owned()),
                    None => invalid(
                        loaded,
                        &format!("{field}.{name}"),
                        "a name",
                        "configuration",
                    ),
                }
            }
        }
        if let Some(value) = table.get("icon") {
            match value
                .clone()
                .try_into::<ProjectIcon>()
                .ok()
                .filter(valid_project_icon)
            {
                Some(icon) => settings.icon = Some(icon),
                None => invalid(
                    loaded,
                    &format!("{field}.icon"),
                    "a lucide, emoji, monogram or file icon",
                    "configuration",
                ),
            }
        }
        for (name, slot) in [
            ("saved", &mut settings.saved),
            ("pinned", &mut settings.pinned),
            ("archived", &mut settings.archived),
        ] {
            if let Some(value) = table.get(name) {
                match value.as_bool() {
                    Some(flag) => *slot = flag,
                    None => invalid(
                        loaded,
                        &format!("{field}.{name}"),
                        "true or false",
                        "configuration",
                    ),
                }
            }
        }
        if let Some(value) = table.get("order") {
            match value
                .as_integer()
                .and_then(|order| u32::try_from(order).ok())
            {
                Some(order) => settings.order = Some(order),
                None => invalid(
                    loaded,
                    &format!("{field}.order"),
                    "a place, 0 or more",
                    "configuration",
                ),
            }
        }
        if let Some(value) = table.get("agent") {
            match value.as_str().and_then(ChatHarness::parse) {
                Some(agent) => settings.agent = Some(agent),
                None => invalid(
                    loaded,
                    &format!("{field}.agent"),
                    &crate::chat::agent_list(|agent| format!("\"{}\"", agent.program)),
                    "configuration",
                ),
            }
        }
        if let Some(value) = table.get("worktree") {
            match value.as_str().and_then(ChatWorktreeMode::parse) {
                Some(mode) => settings.worktree = Some(mode),
                None => invalid(
                    loaded,
                    &format!("{field}.worktree"),
                    "\"local\" or \"worktree\"",
                    "configuration",
                ),
            }
        }
        if settings != ProjectSettings::default() {
            loaded.projects.insert(key.clone(), settings);
        }
    }
}

fn invalid(loaded: &mut LoadedConfig, field: &str, expected: &str, origin: &str) {
    loaded.diagnostics.push(format!(
        "Invalid {field} in {origin} ({}): expected {expected}; ignoring this setting",
        loaded.path.display()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str, overrides: FontOverrides) -> LoadedConfig {
        let mut loaded = LoadedConfig {
            path: PathBuf::from("example.toml"),
            ..LoadedConfig::default()
        };
        apply_source(source, &mut loaded);
        loaded.configured_font = loaded.font.clone();
        loaded.configured_appearance = loaded.appearance.clone();
        loaded.configured_sidebar_width = loaded.sidebar_width;
        apply_overrides(overrides, &mut loaded);
        loaded
    }

    #[test]
    fn legacy_and_independent_theme_ids_preserve_missing_library_entries() {
        let legacy = parse(
            "version = 1\n[appearance]\ntheme = 'user-uninstalled'\nfavorites = ['nord', 'user-uninstalled']\nterminal_opacity = 0.65\nbackground_effect = 'clear'",
            FontOverrides::default(),
        );
        assert_eq!(legacy.appearance.theme.id(), "user-uninstalled");
        assert_eq!(legacy.appearance.terminal_theme.id(), "user-uninstalled");
        assert_eq!(legacy.appearance.terminal_opacity, 0.65);
        assert_eq!(legacy.appearance.background_effect, BackgroundEffect::Clear);
        assert_eq!(legacy.theme_favorites[1].id(), "user-uninstalled");
        assert!(legacy.diagnostics.is_empty());

        let independent = parse(
            "version = 1\n[appearance]\ntheme = 'user-uninstalled'\nterminal_theme = 'nord'",
            FontOverrides::default(),
        );
        assert_eq!(independent.appearance.theme.id(), "user-uninstalled");
        assert_eq!(independent.appearance.terminal_theme.id(), "nord");

        let legacy_json = serde_json::json!({
            "theme": "user-uninstalled",
            "terminal_opacity": 0.65,
            "background_effect": "clear"
        });
        let migrated: AppearanceSettings = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(migrated.theme, migrated.terminal_theme);
        let serialized = serde_json::to_value(&independent.appearance).unwrap();
        assert_eq!(serialized["terminal_theme"], "nord");
        let restored: AppearanceSettings = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored, independent.appearance);
    }

    #[test]
    fn legacy_material_and_split_palettes_migrate_without_losing_preferences() {
        for (effect, transparent, remembered) in [
            ("opaque", false, BackgroundEffect::Clear),
            ("clear", true, BackgroundEffect::Clear),
            ("blurred", true, BackgroundEffect::Blurred),
        ] {
            let source = format!(
                "version = 1\n[appearance]\ntheme = 'nord'\nterminal_theme = 'dracula'\nterminal_opacity = 0.43\nbackground_effect = '{effect}'"
            );
            let loaded = parse(&source, FontOverrides::default());
            assert!(loaded.appearance.terminal_theme_override);
            assert_eq!(loaded.appearance.effective_terminal_theme().id(), "dracula");
            assert_eq!(loaded.appearance.transparent_background, transparent);
            assert_eq!(loaded.appearance.terminal_opacity, 0.43);
            assert_eq!(loaded.appearance.background_effect, remembered);
            let migrated: AppearanceSettings = serde_json::from_value(serde_json::json!({
                "theme": "nord",
                "terminal_theme": "dracula",
                "terminal_opacity": 0.43,
                "background_effect": effect,
            }))
            .unwrap();
            assert_eq!(migrated, loaded.appearance);
        }
    }

    #[test]
    fn explicit_follow_and_transparency_flags_preserve_remembered_choices() {
        let loaded = parse(
            "version = 1\n[appearance]\ntheme = 'nord'\nterminal_theme = 'dracula'\nterminal_theme_override = false\ntransparent_background = false\nterminal_opacity = 0.43\nbackground_effect = 'blurred'",
            FontOverrides::default(),
        );
        let mut appearance = loaded.appearance;
        assert_eq!(appearance.effective_terminal_theme().id(), "nord");
        appearance.theme = ThemeId::parse("warm-carbon").unwrap();
        assert_eq!(appearance.effective_terminal_theme().id(), "warm-carbon");
        let restored: AppearanceSettings =
            serde_json::from_value(serde_json::to_value(&appearance).unwrap()).unwrap();
        assert_eq!(restored, appearance);
        appearance.terminal_theme_override = true;
        appearance.transparent_background = true;
        assert_eq!(appearance.effective_terminal_theme().id(), "dracula");
        assert_eq!(appearance.terminal_opacity, 0.43);
        assert_eq!(appearance.background_effect, BackgroundEffect::Blurred);
    }

    #[test]
    fn failed_appearance_and_favorites_save_leave_memory_unchanged() {
        let mut loaded = parse(
            "version = 1\n[appearance]\ntheme = 'warm-carbon'\nterminal_theme = 'nord'\nfavorites = ['nord']",
            FontOverrides::default(),
        );
        loaded.path = PathBuf::new();
        loaded.apply_presentation_overrides(Some("user-cli"), None);
        let before = serde_json::to_value(&loaded).unwrap();
        let appearance = AppearanceSettings {
            theme: ThemeId::parse("user-new").unwrap(),
            terminal_theme: ThemeId::parse("catppuccin-latte").unwrap(),
            terminal_theme_override: true,
            transparent_background: false,
            terminal_opacity: 0.5,
            background_effect: BackgroundEffect::Opaque,
            mode: None,
        };
        assert!(loaded.save_global_appearance(appearance).is_err());
        assert_eq!(serde_json::to_value(&loaded).unwrap(), before);
        assert!(
            loaded
                .save_theme_favorites(&[ThemeId::parse("user-new").unwrap()])
                .is_err()
        );
        assert_eq!(serde_json::to_value(&loaded).unwrap(), before);
    }

    #[test]
    fn invalid_executable_blocks_launch_without_discarding_presentation() {
        let loaded = parse(
            "version = 1\n[shell]\nexecutable = ''\n[appearance]\ntheme = 'warm-carbon'\n[font]\nsize = 18",
            FontOverrides::default(),
        );
        assert!(loaded.launch.is_err());
        assert_eq!(loaded.appearance.theme.id(), "warm-carbon");
        assert_eq!(loaded.font.size, 18.0);
        assert!(loaded.validate_launch().is_ok());
        let missing_profile = parse(
            "version = 1\ndefault_profile = 'missing'",
            FontOverrides::default(),
        );
        assert!(missing_profile.launch.is_err());
    }

    #[test]
    fn selected_profile_overrides_base_and_preserves_independent_limits() {
        let loaded = parse(
            "version = 1\ndefault_profile = 'dev'\n[shell]\nexecutable = 'base'\nlogin = true\n[environment]\nKEEP = 'kept'\nREPLACE = 'base'\n[profiles.dev]\nexecutable = 'dev-shell'\nargs = ['literal argument', '$HOME']\nworking_directory = '/work space'\n[profiles.dev.environment]\nREPLACE = 'profile'\nINVALID = 7\n[limits]\nscrollback_lines = 0\ngraphics_bytes = -1\n[clipboard]\npolicy = 'deny'",
            FontOverrides::default(),
        );
        let launch = loaded.launch.unwrap();
        assert_eq!(launch.profile.executable.as_deref(), Some("dev-shell"));
        assert_eq!(launch.profile.login, Some(true));
        assert_eq!(launch.profile.args, ["literal argument", "$HOME"]);
        assert_eq!(
            launch.profile.working_directory.as_deref(),
            Some("/work space")
        );
        assert_eq!(launch.env["KEEP"], "kept");
        assert_eq!(launch.env["REPLACE"], "profile");
        assert!(!launch.env.contains_key("INVALID"));
        assert_eq!(launch.scrollback_lines, 0);
        assert_eq!(
            launch.graphics_bytes,
            LaunchContext::default().graphics_bytes
        );
        assert_eq!(loaded.clipboard_policy, ClipboardPolicy::Deny);
    }

    #[test]
    fn invocation_overrides_leave_reset_and_inheritance_defaults_unchanged() {
        let mut loaded = parse(
            "version = 1\n[appearance]\ntheme = 'warm-carbon'\n[layout]\nsidebar_width = 320\n[font]\nsize = 16",
            FontOverrides {
                size: Some(24.0),
                ..Default::default()
            },
        );
        loaded.apply_presentation_overrides(Some("dark-glass"), Some(400.0));
        assert_eq!(loaded.appearance.theme.id(), "dark-glass");
        assert_eq!(loaded.appearance.terminal_theme.id(), "dark-glass");
        assert_eq!(loaded.configured_appearance.theme.id(), "warm-carbon");
        assert_eq!(
            loaded.configured_appearance.terminal_theme.id(),
            "warm-carbon"
        );
        assert_eq!(loaded.sidebar_width, 400.0);
        assert_eq!(loaded.configured_sidebar_width, 320.0);
        assert_eq!(loaded.font.size, 24.0);
        assert_eq!(loaded.configured_font.size, 16.0);
        assert_eq!(loaded.provenance.font_size, ValueSource::CommandLine);
        loaded.apply_presentation_overrides(Some("Invalid!"), Some(f32::NAN));
        assert_eq!(loaded.appearance.theme.id(), "dark-glass");
        assert_eq!(loaded.sidebar_width, 400.0);
    }

    #[test]
    fn valid_overrides_win_and_invalid_fields_do_not_discard_siblings() {
        let loaded = parse(
            "version = 1\n[font]\nfamily = 'File Font'\nsize = 'large'\nline_height = 1.6\nfallbacks = ['Symbols', 7, 'Emoji']\n[future]\nenabled = true",
            FontOverrides {
                family: Some("CLI Font".into()),
                size: Some(18.0),
                line_height: Some(f32::NAN),
            },
        );
        assert_eq!(loaded.font.family, "CLI Font");
        assert_eq!(loaded.font.size, 18.0);
        assert_eq!(loaded.font.line_height, 1.6);
        assert_eq!(loaded.font.fallbacks, ["Symbols", "Emoji"]);
        assert_eq!(loaded.diagnostics.len(), 3);
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("font.size"))
        );
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("font.fallbacks[1]"))
        );
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("--line-height"))
        );
    }

    #[test]
    fn nonfinite_and_out_of_range_values_recover_independently() {
        let loaded = parse(
            "version = 1\n[font]\nfamily = ''\nsize = inf\nline_height = 0.5\nfallbacks = ['Retained']",
            FontOverrides::default(),
        );
        let defaults = FontSettings::default();
        assert_eq!(loaded.font.family, defaults.family);
        assert_eq!(loaded.font.size, defaults.size);
        assert_eq!(loaded.font.line_height, defaults.line_height);
        assert_eq!(loaded.font.fallbacks, ["Retained"]);
        assert_eq!(loaded.diagnostics.len(), 3);
    }

    #[test]
    fn unsupported_version_and_malformed_document_reject_file_but_allow_cli() {
        for source in [
            "version = 2\n[font]\nfamily = 'Must Not Apply'\nsize = 30",
            "[font]\nfamily = 'Must Not Apply'\nsize = 30",
            "version = '1'\n[font]\nsize = 30",
            "version = 1\n[font]\nsize = 30\nfamily = [",
        ] {
            let loaded = parse(
                source,
                FontOverrides {
                    family: Some("CLI Font".into()),
                    ..Default::default()
                },
            );
            assert_eq!(loaded.font.family, "CLI Font");
            assert_eq!(loaded.font.size, FontSettings::default().size);
            assert_eq!(loaded.diagnostics.len(), 1);
            assert!(loaded.diagnostics[0].contains("example.toml"));
        }
    }

    #[test]
    fn global_appearance_save_is_atomic_preserves_toml_and_respects_cli_precedence() {
        let root = std::env::temp_dir().join(format!(
            "compi-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "# retained comment\nversion = 1\n[appearance]\ntheme = 'warm-carbon' # theme comment\nfavorites = ['nord'] # favorites comment\n[future]\nanswer = 42\n",
        )
        .unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        loaded.apply_presentation_overrides(Some("dark-glass"), None);
        loaded
            .save_global_appearance(AppearanceSettings {
                theme: crate::theme::ThemeId::from(crate::theme::ThemePreset::WarmCarbon),
                terminal_theme: ThemeId::parse("user-saved-palette").unwrap(),
                terminal_theme_override: true,
                transparent_background: false,
                terminal_opacity: 0.72,
                background_effect: BackgroundEffect::Clear,
                mode: None,
            })
            .unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# retained comment"));
        assert!(saved.contains("# theme comment"));
        assert!(saved.contains("# favorites comment"));
        let document = saved.parse::<toml::Table>().unwrap();
        // A mode never picked is never written.
        assert!(
            !document["appearance"]
                .as_table()
                .unwrap()
                .contains_key("mode")
        );
        assert_eq!(document["future"]["answer"].as_integer(), Some(42));
        assert_eq!(loaded.appearance.theme.id(), "dark-glass");
        assert_eq!(loaded.appearance.terminal_theme.id(), "dark-glass");
        assert!(!loaded.appearance.terminal_theme_override);
        assert!(!loaded.appearance.transparent_background);
        assert_eq!(loaded.configured_appearance.theme.id(), "warm-carbon");
        assert_eq!(
            loaded.configured_appearance.terminal_theme.id(),
            "user-saved-palette"
        );
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.theme_favorites, [ThemeId::parse("nord").unwrap()]);
        assert_eq!(
            reloaded.appearance.terminal_theme.id(),
            "user-saved-palette"
        );
        assert!(reloaded.appearance.terminal_theme_override);
        assert!(!reloaded.appearance.transparent_background);
        assert_eq!(reloaded.appearance.terminal_opacity, 0.72);
        assert_eq!(
            reloaded.appearance.background_effect,
            BackgroundEffect::Clear
        );
        loaded
            .save_theme_favorites(&[
                crate::theme::ThemeId::from(crate::theme::ThemePreset::CatppuccinLatte),
                crate::theme::ThemeId::from(crate::theme::ThemePreset::Nord),
                crate::theme::ThemeId::from(crate::theme::ThemePreset::CatppuccinLatte),
            ])
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            reloaded.theme_favorites,
            [
                ThemeId::parse("catppuccin-latte").unwrap(),
                ThemeId::parse("nord").unwrap()
            ]
        );
        assert_eq!(reloaded.theme_favorites, loaded.theme_favorites);
        assert_eq!(reloaded.appearance.theme.id(), "warm-carbon");
        assert_eq!(
            reloaded.appearance.terminal_theme.id(),
            "user-saved-palette"
        );
        assert_eq!(reloaded.appearance.terminal_opacity, 0.72);
        assert_eq!(
            reloaded.appearance.background_effect,
            BackgroundEffect::Clear
        );
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# favorites comment"));
        assert_eq!(
            saved.parse::<toml::Table>().unwrap()["future"]["answer"].as_integer(),
            Some(42)
        );
        loaded.save_theme_favorites(&[]).unwrap();
        assert!(
            load(Some(&path), FontOverrides::default())
                .theme_favorites
                .is_empty()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_appearance_mode_follows_the_theme_until_picked_and_variants_round_trip() {
        // No key: the mode follows the theme's own side.
        let loaded = parse(
            "version = 1\n[appearance]\ntheme = 'catppuccin-latte'",
            FontOverrides::default(),
        );
        assert_eq!(loaded.appearance.mode, None);
        assert_eq!(
            loaded.appearance.effective_mode(false),
            AppearanceMode::Light
        );
        assert_eq!(loaded.appearance.effective_mode(true), AppearanceMode::Dark);
        // A picked mode wins over the theme's side; a bad one is reported and ignored.
        let loaded = parse(
            "version = 1\n[appearance]\nmode = 'system'\n[appearance.variants]\nCatppuccin = { dark = 'catppuccin-frappe', light = 'catppuccin-latte' }\n'Rosé Pine' = { dark = 'rose-pine-moon' }\nBad = { dark = 7 }",
            FontOverrides::default(),
        );
        assert_eq!(loaded.appearance.mode, Some(AppearanceMode::System));
        assert_eq!(
            loaded.appearance.effective_mode(false),
            AppearanceMode::System
        );
        let catppuccin = &loaded.theme_variants["Catppuccin"];
        assert_eq!(catppuccin.side(true).unwrap().id(), "catppuccin-frappe");
        assert_eq!(catppuccin.side(false).unwrap().id(), "catppuccin-latte");
        assert_eq!(loaded.theme_variants["Rosé Pine"].side(false), None);
        assert!(!loaded.theme_variants.contains_key("Bad"));
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.variants.Bad"))
        );
        let invalid = parse(
            "version = 1\n[appearance]\nmode = 'dusk'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.appearance.mode, None);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.mode"))
        );

        let root = std::env::temp_dir().join(format!(
            "compi-mode-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n[appearance]\ntheme = 'catppuccin-mocha'\n",
        )
        .unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        let mut appearance = loaded.configured_appearance.clone();
        appearance.mode = Some(AppearanceMode::Dark);
        loaded.save_global_appearance(appearance).unwrap();
        let mocha = ThemeId::parse("catppuccin-mocha").unwrap();
        let latte = ThemeId::parse("catppuccin-latte").unwrap();
        loaded
            .save_theme_variant("Catppuccin", true, &mocha)
            .unwrap();
        loaded
            .save_theme_variant("Catppuccin", false, &latte)
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.appearance.mode, Some(AppearanceMode::Dark));
        assert_eq!(reloaded.theme_variants, loaded.theme_variants);
        assert_eq!(
            reloaded.theme_variants["Catppuccin"],
            ThemeVariants {
                dark: Some(mocha),
                light: Some(latte),
            }
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn font_selections_round_trip_independently() {
        let root = std::env::temp_dir().join(format!(
            "compi-font-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n[appearance]\nui_font = 'inter'\n[font]\nfamily = 'Terminal Face'\nsize = 15.5\n# retain me\n",
        )
        .unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.ui_font, UiFontPreset::Inter);
        assert_eq!(loaded.font.family, "Terminal Face");
        loaded
            .save_ui_font(UiFontPreset::AtkinsonHyperlegibleNext)
            .unwrap();
        loaded
            .save_terminal_font(TerminalFontPreset::JetBrainsMono)
            .unwrap();

        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.ui_font, UiFontPreset::AtkinsonHyperlegibleNext);
        assert_eq!(
            reloaded.font.family,
            TerminalFontPreset::JetBrainsMono.family()
        );
        assert_eq!(reloaded.font.size, 15.5);
        assert!(fs::read_to_string(&path).unwrap().contains("# retain me"));

        let mut reloaded = reloaded;
        reloaded.save_ui_font(UiFontPreset::JetBrainsMono).unwrap();
        let jetbrains = load(Some(&path), FontOverrides::default());
        assert_eq!(jetbrains.ui_font, UiFontPreset::JetBrainsMono);
        assert_eq!(
            jetbrains.font.family,
            TerminalFontPreset::JetBrainsMono.family()
        );

        let invalid = parse(
            "version = 1\n[appearance]\nui_font = 'unknown'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.ui_font, UiFontPreset::Inter);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.ui_font"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn font_size_saves_over_a_command_line_size_and_resets_to_the_default() {
        let root = std::env::temp_dir().join(format!(
            "compi-font-size-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n[font]\nfamily = 'Terminal Face'\n# retain me\n",
        )
        .unwrap();
        let overrides = FontOverrides {
            size: Some(24.0),
            ..Default::default()
        };

        let mut loaded = load(Some(&path), overrides);
        loaded.save_font_size(Some(17.0)).unwrap();
        assert_eq!(loaded.font.size, 17.0);
        assert_eq!(loaded.provenance.font_size, ValueSource::Configuration);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("size = 17\n"), "{text}");
        assert!(text.contains("# retain me"));
        assert_eq!(load(Some(&path), FontOverrides::default()).font.size, 17.0);

        assert!(loaded.save_font_size(Some(MAX_FONT_SIZE + 1.0)).is_err());
        assert_eq!(load(Some(&path), FontOverrides::default()).font.size, 17.0);

        loaded.save_font_size(None).unwrap();
        let default = FontSettings::default().size;
        assert_eq!(loaded.font.size, default);
        assert_eq!(loaded.provenance.font_size, ValueSource::Default);
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.font.size, default);
        assert_eq!(reloaded.font.family, "Terminal Face");
        assert!(!fs::read_to_string(&path).unwrap().contains("size"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn density_defaults_to_comfy_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-density-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n[appearance]\nui_font = 'inter'\n# retain me\n",
        )
        .unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.density, WorkspaceDensity::Comfy);
        loaded.save_density(WorkspaceDensity::Compact).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.density, WorkspaceDensity::Compact);
        assert_eq!(reloaded.ui_font, UiFontPreset::Inter);
        assert!(fs::read_to_string(&path).unwrap().contains("# retain me"));

        let invalid = parse(
            "version = 1\n[appearance]\ndensity = 'roomy'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.density, WorkspaceDensity::Comfy);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.density"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn starting_folder_saves_and_clears_back_to_home() {
        let root = std::env::temp_dir().join(format!(
            "compi-starting-folder-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n# retain me\n[shell]\nlogin = true\n").unwrap();
        let folder = |path: &Path| {
            load(Some(path), FontOverrides::default())
                .launch
                .unwrap()
                .profile
                .working_directory
        };

        let mut loaded = load(Some(&path), FontOverrides::default());
        loaded
            .save_working_directory(Some(r"C:\Users\me\My Projects".into()))
            .unwrap();
        assert_eq!(folder(&path).as_deref(), Some(r"C:\Users\me\My Projects"));
        loaded.save_working_directory(None).unwrap();
        assert_eq!(folder(&path), None);
        let source = fs::read_to_string(&path).unwrap();
        assert!(!source.contains("working_directory"));
        assert!(source.contains("# retain me") && source.contains("login = true"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn windows_shell_is_settled_once_for_earlier_users_and_fresh_installs() {
        let root = std::env::temp_dir().join(format!(
            "compi-windows-shell-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let shell = |path: &Path| {
            load(Some(path), FontOverrides::default())
                .launch
                .unwrap()
                .profile
                .windows_shell
        };

        // Someone who used Compi before, when every shell was WSL, keeps WSL.
        let earlier = root.join("earlier.toml");
        fs::write(
            &earlier,
            "version = 1\n# retain me\n[shell]\nlogin = true\n",
        )
        .unwrap();
        settle_windows_shell_in(&earlier, true);
        assert_eq!(shell(&earlier), WindowsShell::Wsl);
        assert!(
            fs::read_to_string(&earlier)
                .unwrap()
                .contains("# retain me")
        );

        // A fresh install, with no configuration file yet, picks automatically.
        let fresh = root.join("fresh.toml");
        settle_windows_shell_in(&fresh, false);
        assert_eq!(shell(&fresh), WindowsShell::Automatic);

        // Once named, it stays, even after the fresh install has saved windows.
        settle_windows_shell_in(&fresh, true);
        assert_eq!(shell(&fresh), WindowsShell::Automatic);
        let mut loaded = load(Some(&fresh), FontOverrides::default());
        loaded.save_windows_shell(WindowsShell::PowerShell).unwrap();
        settle_windows_shell_in(&fresh, false);
        assert_eq!(shell(&fresh), WindowsShell::PowerShell);

        // Named in the selected profile counts too.
        let profile = root.join("profile.toml");
        let source = "version = 1\ndefault_profile = 'dev'\n[profiles.dev]\nwindows = 'wsl'\n";
        fs::write(&profile, source).unwrap();
        settle_windows_shell_in(&profile, false);
        assert_eq!(fs::read_to_string(&profile).unwrap(), source);
        assert_eq!(shell(&profile), WindowsShell::Wsl);

        let invalid = parse(
            "version = 1\n[shell]\nwindows = 'cmd'",
            FontOverrides::default(),
        );
        assert!(invalid.launch.unwrap_err().contains("shell.windows"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn confirm_close_defaults_off_round_trips_and_rejects_non_booleans() {
        let root = std::env::temp_dir().join(format!(
            "compi-confirm-close-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n# retain me\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert!(!loaded.confirm_close);
        loaded.save_confirm_close(true).unwrap();
        assert!(load(Some(&path), FontOverrides::default()).confirm_close);
        assert!(fs::read_to_string(&path).unwrap().contains("# retain me"));

        let invalid = parse(
            "version = 1\n[workspace]\nconfirm_close = 'yes'",
            FontOverrides::default(),
        );
        assert!(!invalid.confirm_close);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.confirm_close"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn program_status_displays_default_on_round_trip_and_reject_non_booleans() {
        let root = std::env::temp_dir().join(format!(
            "compi-program-status-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n# retain me\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.program_status, ProgramStatusSettings::default());
        let hidden = ProgramStatusSettings {
            tabs: false,
            panes: true,
            sidebar: false,
        };
        loaded.save_program_status_settings(hidden.clone()).unwrap();
        assert_eq!(
            load(Some(&path), FontOverrides::default()).program_status,
            hidden
        );
        assert!(fs::read_to_string(&path).unwrap().contains("# retain me"));

        let invalid = parse(
            "version = 1\n[program_status]\ntabs = 'no'\npanes = false",
            FontOverrides::default(),
        );
        assert!(invalid.program_status.tabs);
        assert!(!invalid.program_status.panes);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("program_status.tabs"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn notifications_default_to_attention_only_round_trip_and_reject_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-notifications-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n# retain me\n").unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        let defaults = loaded.notifications;
        assert_eq!(defaults.delivery, NotificationDelivery::Automatic);
        assert!(defaults.attention && !defaults.finished);
        assert_eq!(defaults.attention_sound, NotificationSound::Off);
        assert_eq!(defaults.finished_sound, NotificationSound::Off);
        assert_eq!(defaults.focused_pane_after, 30);
        fs::write(
            &path,
            "version = 1\n# retain me\n[notifications]\nsound = 'compi'\nfinished_sound = 'off'\ncustom = 'keep'\n",
        )
        .unwrap();
        loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            loaded.notifications.attention_sound,
            NotificationSound::Compi
        );
        assert_eq!(loaded.notifications.finished_sound, NotificationSound::Off);
        let changed = NotificationSettings {
            delivery: NotificationDelivery::Both,
            attention: false,
            finished: true,
            attention_sound: NotificationSound::Reminder,
            finished_sound: NotificationSound::Compi,
            focused_pane_after: 0,
        };
        for changed in [
            changed,
            NotificationSettings {
                attention_sound: NotificationSound::Imported(0xfeed_face_dead_beef),
                finished_sound: NotificationSound::FinishedCelebration,
                ..changed
            },
            NotificationSettings {
                finished_sound: NotificationSound::Off,
                ..changed
            },
        ] {
            loaded.save_notification_settings(changed).unwrap();
            assert_eq!(
                load(Some(&path), FontOverrides::default()).notifications,
                changed
            );
        }
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("# retain me"));
        let written = written.parse::<toml_edit::DocumentMut>().unwrap();
        let notifications = written["notifications"].as_table().unwrap();
        assert!(!notifications.contains_key("sound"));
        assert_eq!(notifications["custom"].as_str(), Some("keep"));

        let invalid = parse(
            "version = 1\n[notifications]\ndelivery = 'loud'\nfinished = 'yes'\nsound = 'bell'\nattention_sound = false\nfinished_sound = 'bell'\nattention = false\nfocused_pane_after = 3601",
            FontOverrides::default(),
        );
        assert_eq!(
            invalid.notifications.delivery,
            NotificationDelivery::Automatic
        );
        assert!(!invalid.notifications.finished && !invalid.notifications.attention);
        assert_eq!(
            invalid.notifications.attention_sound,
            NotificationSound::Off
        );
        assert_eq!(invalid.notifications.finished_sound, NotificationSound::Off);
        assert_eq!(invalid.notifications.focused_pane_after, 30);
        for key in [
            "delivery",
            "finished",
            "sound",
            "attention_sound",
            "finished_sound",
            "focused_pane_after",
        ] {
            assert!(
                invalid
                    .diagnostics
                    .iter()
                    .any(|message| message.contains(&format!("notifications.{key}"))),
                "{key}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_notification_sound_fills_only_unspecified_event_sounds() {
        let read = |extra| {
            parse(
                &format!("version = 1\n[notifications]\nsound = 'compi'\n{extra}"),
                FontOverrides::default(),
            )
            .notifications
        };
        let legacy = read("");
        assert_eq!(legacy.attention_sound, NotificationSound::Compi);
        assert_eq!(legacy.finished_sound, NotificationSound::Compi);
        let attention_override = read("attention_sound = 'off'");
        assert_eq!(attention_override.attention_sound, NotificationSound::Off);
        assert_eq!(attention_override.finished_sound, NotificationSound::Compi);
        let both_override = read("attention_sound = 'default'\nfinished_sound = 'off'");
        assert_eq!(both_override.attention_sound, NotificationSound::Default);
        assert_eq!(both_override.finished_sound, NotificationSound::Off);
        let invalid_override = read("finished_sound = 'unknown'");
        assert_eq!(invalid_override.finished_sound, NotificationSound::Compi);
    }

    #[test]
    fn another_systems_sound_is_kept_and_plays_the_default() {
        let read = |sound: &str| {
            parse(
                &format!("version = 1\n[notifications]\nattention_sound = '{sound}'"),
                FontOverrides::default(),
            )
            .notifications
            .attention_sound
        };
        // A configuration shared between systems keeps either system's sound.
        assert_eq!(read("mail"), NotificationSound::Mail);
        assert_eq!(read("glass"), NotificationSound::Glass);
        assert_eq!(read("compi").on_this_system(), NotificationSound::Compi);
        let (own, other) = if cfg!(target_os = "macos") {
            (NotificationSound::Glass, NotificationSound::Mail)
        } else {
            (NotificationSound::Mail, NotificationSound::Glass)
        };
        assert_eq!(own.on_this_system(), own);
        assert_eq!(other.on_this_system(), NotificationSound::Default);
        assert_eq!(
            NotificationSound::Off.on_this_system(),
            NotificationSound::Off
        );
        assert!(!NotificationSound::choices(false).any(|sound| sound == other));
    }

    #[test]
    fn custom_alert_sounds_round_trip_without_changing_event_choices() {
        assert!(
            NotificationSound::choices(false)
                .any(|sound| sound == NotificationSound::AttentionUrgent)
        );
        assert!(
            !NotificationSound::choices(true)
                .any(|sound| sound == NotificationSound::AttentionUrgent)
        );
        assert!(
            NotificationSound::choices(true)
                .any(|sound| sound == NotificationSound::FinishedCelebration)
        );
        for sound in [
            NotificationSound::AttentionUrgent,
            NotificationSound::FinishedConfirm,
            NotificationSound::FinishedSimple,
            NotificationSound::FinishedCelebration,
            NotificationSound::Imported(0xabcd),
        ] {
            assert_eq!(NotificationSound::parse(&sound.id()), Some(sound));
            assert_eq!(sound.on_this_system(), sound);
        }
        assert_eq!(NotificationSound::parse("imported:../ding.wav"), None);
    }

    #[test]
    fn spinner_defaults_to_spokes_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-spinner-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.spinner, SpinnerStyle::Spokes);
        loaded.save_spinner(SpinnerStyle::Braille).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.spinner, SpinnerStyle::Braille);
        assert!(reloaded.confirm_close);
        // Spokes, the default, leaves no key behind.
        loaded.save_spinner(SpinnerStyle::Spokes).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("spinner"));

        let invalid = parse(
            "version = 1\n[workspace]\nspinner = 'dots'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.spinner, SpinnerStyle::Spokes);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.spinner"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn motion_defaults_to_smooth_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-motion-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.motion, MotionPreference::Smooth);
        loaded.save_motion(MotionPreference::Off).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.motion, MotionPreference::Off);
        assert!(reloaded.confirm_close);
        loaded.save_motion(MotionPreference::Subtle).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("motion = \"subtle\"")
        );
        let subtle = load(Some(&path), FontOverrides::default());
        assert_eq!(subtle.motion, MotionPreference::Subtle);
        loaded.save_motion(MotionPreference::Smooth).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("motion"));

        // The earlier name for the short timings still reads.
        let legacy = parse(
            "version = 1\n[workspace]\nmotion = 'snappy'",
            FontOverrides::default(),
        );
        assert_eq!(legacy.motion, MotionPreference::Subtle);
        assert!(legacy.diagnostics.is_empty());

        let invalid = parse(
            "version = 1\n[workspace]\nmotion = 'natural'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.motion, MotionPreference::Smooth);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.motion"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn focus_indicator_defaults_to_marker_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-focus-indicator-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.focus_indicator, FocusIndicator::Marker);
        loaded.save_focus_indicator(FocusIndicator::Dim).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.focus_indicator, FocusIndicator::Dim);
        assert!(reloaded.confirm_close);

        let invalid = parse(
            "version = 1\n[workspace]\nfocus_indicator = 'glow'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.focus_indicator, FocusIndicator::Marker);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.focus_indicator"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn group_projects_defaults_on_round_trips_and_rejects_non_booleans() {
        let root = std::env::temp_dir().join(format!(
            "compi-group-projects-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        assert!(loaded.group_projects);
        loaded.save_group_projects(false).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert!(!reloaded.group_projects);
        assert!(reloaded.confirm_close);
        loaded.save_group_projects(true).unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("group_projects")
        );
        fs::write(
            &path,
            "version = 1\n[workspace]\ngroup_projects = \"yes\"\n",
        )
        .unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        assert!(invalid.group_projects);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.group_projects"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tab_bar_visibility_round_trips_and_rejects_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-tab-bar-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.tab_bar_visibility, TabBarVisibility::Always);
        for visibility in [TabBarVisibility::OnHover, TabBarVisibility::SidebarOnly] {
            loaded.save_tab_bar_visibility(visibility).unwrap();
            let reloaded = load(Some(&path), FontOverrides::default());
            assert_eq!(reloaded.tab_bar_visibility, visibility);
            assert!(reloaded.confirm_close);
        }
        loaded
            .save_tab_bar_visibility(TabBarVisibility::Always)
            .unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("tab_bar_visibility")
        );
        assert_eq!(
            load(Some(&path), FontOverrides::default()).tab_bar_visibility,
            TabBarVisibility::Always
        );
        let invalid = parse(
            "version = 1\n[workspace]\ntab_bar_visibility = 'hidden'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.tab_bar_visibility, TabBarVisibility::Always);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.tab_bar_visibility"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dev_server_defaults_to_offer_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-dev-server-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[workspace]\nconfirm_close = true\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.dev_server, DevServer::Offer);
        for action in [DevServer::Open, DevServer::Nothing] {
            loaded.save_dev_server(action).unwrap();
            let reloaded = load(Some(&path), FontOverrides::default());
            assert_eq!(reloaded.dev_server, action);
            assert!(reloaded.confirm_close);
        }
        // The default leaves no key behind.
        loaded.save_dev_server(DevServer::Offer).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("dev_server"));
        assert_eq!(
            load(Some(&path), FontOverrides::default()).dev_server,
            DevServer::Offer
        );

        let invalid = parse(
            "version = 1\n[workspace]\ndev_server = 'ask'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.dev_server, DevServer::Offer);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("workspace.dev_server"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chat_models_round_trip_under_their_harness_and_keep_other_chat_settings() {
        let root = std::env::temp_dir().join(format!(
            "compi-chat-models-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[chat]\ntext_size = 16\n").unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        assert!(loaded.chat_models.is_empty());
        let mut models = ChatModels::default();
        models.picked_model("anthropic/claude-opus-5-5");
        models.picks.thought_level = Some("high".into());
        models.toggle_favorite("openai-codex/gpt-5.5");
        loaded
            .save_chat_models(ChatHarness::Omp, models.clone())
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.chat_models.get(&ChatHarness::Omp), Some(&models));
        assert_eq!(reloaded.chat_text_size, 16.0);
        assert!(
            reloaded.diagnostics.is_empty(),
            "{:?}",
            reloaded.diagnostics
        );

        fs::write(
            &path,
            "version = 1\n[chat.omp]\nmodel = ''\nrecent = ['a', 3, 'a', 'b']\n",
        )
        .unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        let kept = invalid.chat_models.get(&ChatHarness::Omp).unwrap();
        assert_eq!(kept.picks.model, None);
        assert_eq!(kept.recents, ["a", "b"]);
        assert_eq!(invalid.diagnostics.len(), 2);

        loaded
            .save_chat_models(ChatHarness::Omp, ChatModels::default())
            .unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("[chat.omp]"));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_tab_finds_the_project_kept_for_its_folder_under_another_name() {
        let saved = compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Host,
            root: r"C:\Users\me\Proj\compi".into(),
        };
        let mut loaded = LoadedConfig::default();
        loaded.projects.insert(
            project_key(&saved),
            ProjectSettings {
                saved: true,
                agent: Some(ChatHarness::Codex),
                model: Some("project-model".into()),
                worktree: Some(ChatWorktreeMode::Worktree),
                ..ProjectSettings::default()
            },
        );
        let wsl = |root: &str| compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: root.into(),
        };
        let tab = wsl("/mnt/c/Users/me/Proj/compi");
        assert_eq!(loaded.kept_project(&tab), Some(saved.clone()));
        assert_eq!(loaded.project_settings_key(&tab), project_key(&saved));
        assert_eq!(loaded.new_thread_agent(Some(&tab)), ChatHarness::Codex);
        assert_eq!(
            loaded.new_thread_worktree(Some(&tab)),
            ChatWorktreeMode::Worktree
        );
        assert_eq!(
            loaded
                .new_session_picks(ChatHarness::Codex, Some(&tab))
                .model
                .as_deref(),
            Some("project-model")
        );
        assert_eq!(
            loaded.new_session_picks(ChatHarness::Omp, Some(&tab)).model,
            None
        );
        let elsewhere = wsl("/home/me/compi");
        assert_eq!(loaded.kept_project(&elsewhere), None);
        assert_eq!(
            loaded.project_settings_key(&elsewhere),
            project_key(&elsewhere)
        );
    }

    #[test]
    fn draft_defaults_follow_the_picked_project_not_the_enclosing_tab() {
        use compi_protocol::{ContentEnvironment, Project};
        let mut loaded = LoadedConfig::default();
        let parent = Project {
            environment: ContentEnvironment::Host,
            root: r"C:\src".into(),
        };
        let project = Project {
            environment: ContentEnvironment::Host,
            root: r"C:\src\app".into(),
        };
        let elsewhere = Project {
            environment: ContentEnvironment::Host,
            root: r"D:\other".into(),
        };
        for (saved, mode) in [
            (&parent, ChatWorktreeMode::Local),
            (&project, ChatWorktreeMode::Worktree),
            (&elsewhere, ChatWorktreeMode::Local),
        ] {
            loaded.projects.insert(
                project_key(saved),
                ProjectSettings {
                    saved: true,
                    worktree: Some(mode),
                    ..Default::default()
                },
            );
        }
        // A terminal in the other project holds a draft in a WSL subfolder of app.
        let environment = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        let picked = loaded.chat_project(&environment, "/mnt/c/src/APP/crates", Some(&elsewhere));
        assert_eq!(picked, project);
        assert_eq!(
            loaded.new_thread_worktree(Some(&picked)),
            ChatWorktreeMode::Worktree
        );
        let sibling = loaded.chat_project(&environment, "/mnt/c/src/application", None);
        assert_eq!(sibling, parent);
        assert_eq!(
            loaded.new_thread_worktree(Some(&sibling)),
            ChatWorktreeMode::Local
        );
    }

    #[test]
    fn draft_checkout_respects_local_overrides_and_wsl_aliases_of_a_mounted_repo() {
        use compi_protocol::ContentEnvironment;
        let mut config = parse(
            r#"
version = 1
[chat]
worktree = "worktree"
[projects.'host:C:\src\app']
worktree = "local"
"#,
            FontOverrides::default(),
        );
        let wsl = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        let checkout = |config: &LoadedConfig, environment: &ContentEnvironment, folder: &str| {
            let project = config.chat_project(environment, folder, None);
            config.new_thread_worktree(Some(&project))
        };
        assert_eq!(
            checkout(&config, &wsl, "/mnt/c/src/another"),
            ChatWorktreeMode::Worktree
        );
        for folder in [r"\\wsl$\Ubuntu\mnt\c\src\app\lib", "C:/SRC/app"] {
            assert_eq!(
                checkout(&config, &ContentEnvironment::Host, folder),
                ChatWorktreeMode::Local
            );
        }
        assert_eq!(
            checkout(&config, &wsl, "/mnt/c/src/app/lib"),
            ChatWorktreeMode::Local
        );
        // An explicit WSL project can follow the global setting independently.
        config.projects.insert(
            "wsl:Ubuntu:/mnt/c/src/app".into(),
            ProjectSettings {
                saved: true,
                ..Default::default()
            },
        );
        assert_eq!(
            checkout(&config, &wsl, "/mnt/c/src/app/lib"),
            ChatWorktreeMode::Worktree
        );
        assert_eq!(
            checkout(&config, &ContentEnvironment::Host, r"C:\src\app\lib"),
            ChatWorktreeMode::Local
        );
    }

    #[test]
    fn a_folder_is_in_a_project_by_any_of_their_names() {
        let host = |root: &str| compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Host,
            root: root.into(),
        };
        let wsl = |root: &str| compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: root.into(),
        };
        let compi = host(r"C:\Users\me\Proj\compi");
        assert!(folder_in_project(&compi, &compi));
        assert!(folder_in_project(
            &compi,
            &wsl("/mnt/c/Users/me/Proj/compi/crates")
        ));
        assert!(folder_in_project(
            &compi,
            &host(r"c:\users\me\proj\compi\docs")
        ));
        // A sibling sharing the name's start is not inside.
        assert!(!folder_in_project(
            &compi,
            &host(r"C:\Users\me\Proj\compi-old")
        ));
        assert!(!folder_in_project(&compi, &wsl("/home/me/proj/compi")));
        assert!(folder_in_project(&wsl("/home/me"), &wsl("/home/me/site")));
        assert!(folder_in_project(&host(r"D:\"), &host(r"D:\work")));
    }

    #[test]
    fn project_settings_round_trip_under_their_key_and_unset_removes_the_table() {
        let root = std::env::temp_dir().join(format!(
            "compi-project-settings-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[chat]\nagent = 'claude'\n").unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        assert!(loaded.projects.is_empty());
        let project = compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: "/home/me/compi".into(),
        };
        let key = project_key(&project);
        assert_eq!(key, "wsl:Ubuntu:/home/me/compi");
        let windows = compi_protocol::Project {
            environment: compi_protocol::ContentEnvironment::Host,
            root: r"C:\Users\me\site".into(),
        };
        let settings = ProjectSettings {
            saved: false,
            name: Some("Compi".into()),
            icon: Some(ProjectIcon::Lucide {
                name: "rocket".into(),
                color: 4,
            }),
            pinned: true,
            archived: true,
            order: Some(3),
            group: Some("Work".into()),
            agent: Some(ChatHarness::Omp),
            model: Some("anthropic/claude-opus-5-5".into()),
            worktree: Some(ChatWorktreeMode::Worktree),
        };
        loaded
            .save_project_settings(&key, settings.clone())
            .unwrap();
        let monogram = ProjectSettings {
            icon: Some(ProjectIcon::Monogram {
                text: "S1".into(),
                color: 15,
            }),
            ..ProjectSettings::default()
        };
        loaded
            .save_project_settings(&project_key(&windows), monogram.clone())
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.projects.get(&key), Some(&settings));
        assert_eq!(
            reloaded.projects.get(r"host:C:\Users\me\site"),
            Some(&monogram)
        );
        assert_eq!(reloaded.chat_agent, ChatHarness::Claude);
        // New threads start with the project's agent, else `[chat] agent`.
        assert_eq!(reloaded.new_thread_agent(Some(&project)), ChatHarness::Omp);
        assert_eq!(
            reloaded.new_thread_agent(Some(&windows)),
            ChatHarness::Claude
        );
        assert_eq!(reloaded.new_thread_agent(None), ChatHarness::Claude);
        assert!(
            reloaded.diagnostics.is_empty(),
            "{:?}",
            reloaded.diagnostics
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("[projects.\"wsl:Ubuntu:/home/me/compi\"]"),
            "{text}"
        );
        assert!(!text.contains("[projects]\n"), "{text}");

        // Clearing a field removes only that key; clearing everything removes the table.
        loaded
            .save_project_settings(
                &key,
                ProjectSettings {
                    name: None,
                    ..settings.clone()
                },
            )
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("name = \"Compi\""), "{text}");
        assert!(text.contains("pinned = true"), "{text}");
        assert!(text.contains("archived = true"), "{text}");
        let saved_only = ProjectSettings {
            saved: true,
            ..ProjectSettings::default()
        };
        loaded
            .save_project_settings(&key, saved_only.clone())
            .unwrap();
        assert_eq!(
            load(Some(&path), FontOverrides::default())
                .projects
                .get(&key),
            Some(&saved_only),
            "an added project with no overrides survives reload"
        );
        loaded
            .save_project_settings(&key, ProjectSettings::default())
            .unwrap();
        loaded
            .save_project_settings(&project_key(&windows), ProjectSettings::default())
            .unwrap();
        assert!(loaded.projects.is_empty());
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("projects"), "{text}");

        fs::write(
            &path,
            "version = 1\n[projects.'host:/a']\nname = ''\npinned = 'yes'\nagent = 'nonesuch'\n\
             archived = 1\norder = -1\n\
             icon = { kind = 'monogram', text = 'ABC', color = 3 }\nmodel = 'm'\n\
             [projects.'host:/b']\nicon = { kind = 'lucide', name = 'rocket', color = 16 }\n\
             [projects.'host:/c']\nicon = { kind = 'sticker' }\n",
        )
        .unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        assert_eq!(
            invalid.projects.get("host:/a"),
            Some(&ProjectSettings {
                model: Some("m".into()),
                ..ProjectSettings::default()
            })
        );
        assert!(!invalid.projects.contains_key("host:/b"));
        assert!(!invalid.projects.contains_key("host:/c"));
        assert_eq!(invalid.diagnostics.len(), 8, "{:?}", invalid.diagnostics);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn chat_approval_defaults_to_harness_round_trips_and_rejects_unknown_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-chat-approval-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[chat]\n# retain me\ntext_size = 16\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.chat_approval, ChatApproval::Harness);
        loaded.save_chat_approval(ChatApproval::AlwaysAsk).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.chat_approval, ChatApproval::AlwaysAsk);
        assert_eq!(reloaded.chat_text_size, 16.0);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("approval = \"always_ask\"") && text.contains("# retain me"));
        loaded.save_chat_approval(ChatApproval::Harness).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("approval"));
        assert_eq!(
            load(Some(&path), FontOverrides::default()).chat_approval,
            ChatApproval::Harness
        );
        // The file uses the protocol's names.
        for approval in CHAT_APPROVALS {
            assert_eq!(
                serde_json::to_value(approval).unwrap(),
                chat_approval_id(approval)
            );
        }

        let invalid = parse(
            "version = 1\n[chat]\napproval = 'never'",
            FontOverrides::default(),
        );
        assert_eq!(invalid.chat_approval, ChatApproval::Harness);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("chat.approval"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_text_size_follows_the_terminal_round_trips_and_rejects_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-file-text-size-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[files]\n# retain me\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.file_text_size, None);
        loaded.save_file_text_size(Some(17.0)).unwrap();
        assert_eq!(loaded.file_text_size, Some(17.0));
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.file_text_size, Some(17.0));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("text_size = 17") && text.contains("# retain me"));
        assert!(
            loaded
                .save_file_text_size(Some(MAX_FILE_TEXT_SIZE + 1.0))
                .is_err()
        );
        loaded.save_file_text_size(None).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("text_size"));
        assert_eq!(
            load(Some(&path), FontOverrides::default()).file_text_size,
            None
        );

        let invalid = parse(
            "version = 1\n[files]\ntext_size = 4",
            FontOverrides::default(),
        );
        assert_eq!(invalid.file_text_size, None);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("files.text_size"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sidebar_and_interface_sizes_save_apart_and_reject_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-ui-text-size-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[sidebar]\n# retain me\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.ui_text_sizes, UiTextSizes::default());
        loaded
            .save_ui_text_size(UiTextArea::Sidebar, Some(18.0))
            .unwrap();
        loaded
            .save_ui_text_size(UiTextArea::Interface, Some(12.5))
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            reloaded.ui_text_sizes,
            UiTextSizes {
                sidebar: 18.0,
                interface: 12.5
            }
        );
        assert!(fs::read_to_string(&path).unwrap().contains("# retain me"));
        assert!(
            loaded
                .save_ui_text_size(UiTextArea::Sidebar, Some(MAX_UI_TEXT_SIZE + 1.0))
                .is_err()
        );
        loaded.save_ui_text_size(UiTextArea::Sidebar, None).unwrap();
        let reset = load(Some(&path), FontOverrides::default()).ui_text_sizes;
        assert_eq!(
            (reset.sidebar, reset.interface),
            (DEFAULT_UI_TEXT_SIZE, 12.5)
        );

        let invalid = parse(
            "version = 1\n[interface]\ntext_size = 40",
            FontOverrides::default(),
        );
        assert_eq!(invalid.ui_text_sizes, UiTextSizes::default());
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("interface.text_size"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_tab_stays_unset_until_saved_so_first_launch_asks() {
        let root = std::env::temp_dir().join(format!(
            "compi-new-tab-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.new_tab, None);
        // Terminal first is the default, yet saving it still records the answer.
        loaded.save_new_tab(NewTab::Terminal).unwrap();
        assert_eq!(
            load(Some(&path), FontOverrides::default()).new_tab,
            Some(NewTab::Terminal)
        );
        loaded.save_new_tab(NewTab::Chat).unwrap();
        assert_eq!(
            load(Some(&path), FontOverrides::default()).new_tab,
            Some(NewTab::Chat)
        );

        fs::write(&path, "version = 1\n[chat]\nnew_tab = \"sideways\"\n").unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        assert_eq!(invalid.new_tab, None);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("chat.new_tab"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chat_agent_defaults_to_omp_round_trips_and_rejects_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-chat-agent-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.chat_agent, ChatHarness::Omp);
        loaded.save_chat_agent(ChatHarness::Claude).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("agent = \"claude\"")
        );
        assert_eq!(
            load(Some(&path), FontOverrides::default()).chat_agent,
            ChatHarness::Claude
        );
        // OMP, the default, leaves no key behind.
        loaded.save_chat_agent(ChatHarness::Omp).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("agent ="));
        assert_eq!(
            load(Some(&path), FontOverrides::default()).chat_agent,
            ChatHarness::Omp
        );

        fs::write(&path, "version = 1\n[chat]\nagent = \"codex\"\n").unwrap();
        assert_eq!(
            load(Some(&path), FontOverrides::default()).chat_agent,
            ChatHarness::Codex
        );

        fs::write(&path, "version = 1\n[chat]\nagent = \"nonesuch\"\n").unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        assert_eq!(invalid.chat_agent, ChatHarness::Omp);
        assert!(invalid.diagnostics.iter().any(|message| {
            message.contains("chat.agent")
                && message.contains("\"omp\", \"claude\", \"codex\", \"opencode\" or \"pi\"")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chat_worktree_defaults_to_local_round_trips_and_rejects_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-chat-worktree-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[chat]\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(loaded.chat_worktree, ChatWorktreeMode::Local);
        loaded
            .save_chat_worktree(ChatWorktreeMode::Worktree)
            .unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(reloaded.chat_worktree, ChatWorktreeMode::Worktree);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("worktree = \"worktree\"")
        );

        // Local, the default, removes the key.
        loaded.save_chat_worktree(ChatWorktreeMode::Local).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("worktree ="));
        assert_eq!(
            load(Some(&path), FontOverrides::default()).chat_worktree,
            ChatWorktreeMode::Local
        );

        fs::write(&path, "version = 1\n[chat]\nworktree = \"bogus\"\n").unwrap();
        let invalid = load(Some(&path), FontOverrides::default());
        assert_eq!(invalid.chat_worktree, ChatWorktreeMode::Local);
        assert!(
            invalid
                .diagnostics
                .iter()
                .any(|message| message.contains("chat.worktree"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chat_enter_open_and_agents_bar_default_round_trip_and_reject_invalid_values() {
        let root = std::env::temp_dir().join(format!(
            "compi-chat-behaviour-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n[chat]\n# retain me\ntext_size = 16\n").unwrap();

        let mut loaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            (loaded.chat_enter, loaded.chat_open, loaded.chat_agents_bar),
            (ChatEnter::Steer, ChatOpen::InPlace, true)
        );
        loaded.save_chat_enter(ChatEnter::Queue).unwrap();
        loaded.save_chat_open(ChatOpen::Beside).unwrap();
        loaded.save_chat_agents_bar(false).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            (
                reloaded.chat_enter,
                reloaded.chat_open,
                reloaded.chat_agents_bar
            ),
            (ChatEnter::Queue, ChatOpen::Beside, false)
        );
        assert_eq!(reloaded.chat_text_size, 16.0);
        let text = fs::read_to_string(&path).unwrap();
        for line in [
            "enter_while_working = \"queue\"",
            "open = \"beside\"",
            "agents_bar = false",
            "# retain me",
        ] {
            assert!(text.contains(line), "{line}");
        }
        // Back to the defaults, the keys go.
        loaded.save_chat_enter(ChatEnter::Steer).unwrap();
        loaded.save_chat_open(ChatOpen::InPlace).unwrap();
        loaded.save_chat_agents_bar(true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for key in ["enter_while_working", "open", "agents_bar"] {
            assert!(!text.contains(key), "{key}");
        }
        let reloaded = load(Some(&path), FontOverrides::default());
        assert_eq!(
            (
                reloaded.chat_enter,
                reloaded.chat_open,
                reloaded.chat_agents_bar
            ),
            (ChatEnter::Steer, ChatOpen::InPlace, true)
        );
        // The file uses the serde names.
        for enter in ChatEnter::ALL {
            assert_eq!(serde_json::to_value(enter).unwrap(), enter.id());
        }
        for open in ChatOpen::ALL {
            assert_eq!(serde_json::to_value(open).unwrap(), open.id());
        }

        let invalid = parse(
            "version = 1\n[chat]\nenter_while_working = 'send'\nopen = 'tab'\nagents_bar = 'yes'",
            FontOverrides::default(),
        );
        assert_eq!(
            (
                invalid.chat_enter,
                invalid.chat_open,
                invalid.chat_agents_bar
            ),
            (ChatEnter::Steer, ChatOpen::InPlace, true)
        );
        for key in ["chat.enter_while_working", "chat.open", "chat.agents_bar"] {
            assert!(
                invalid
                    .diagnostics
                    .iter()
                    .any(|message| message.contains(key)),
                "{key}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn layout_presets_parse_round_trip_and_diagnose_invalid_entries() {
        let loaded = parse(
            "version = 1\n[layout_presets.dev]\nsplit = 'right'\nratio = 0.6\nfirst = 'pane'\nsecond = { split = 'down', ratio = 0.5, first = 'pane', second = 'pane' }\n[layout_presets.lone]\nsplit = 'right'\nratio = 0.5\nfirst = 'pane'\nsecond = 'pane'\nextra = 1\n[layout_presets.wide]\nsplit = 'down'\nratio = 1\nfirst = 'pane'\nsecond = 'pane'",
            FontOverrides::default(),
        );
        assert_eq!(loaded.layout_presets.len(), 1);
        assert_eq!(loaded.layout_presets["dev"].slots(), 3);
        for field in ["layout_presets.lone", "layout_presets.wide"] {
            assert!(
                loaded
                    .diagnostics
                    .iter()
                    .any(|message| message.contains(field)),
                "{field} should be diagnosed"
            );
        }

        let root = std::env::temp_dir().join(format!(
            "compi-preset-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n# keep me\n[layout]\nsidebar_width = 300\n",
        )
        .unwrap();
        let mut config = load(Some(&path), FontOverrides::default());
        let shape = Shape::Split {
            axis: SplitAxis::Horizontal,
            ratio: 2.0 / 3.0,
            first: Box::new(Shape::Slot),
            second: Box::new(loaded.layout_presets["dev"].clone()),
        };
        config.save_layout_preset("My layout", &shape).unwrap();
        let reloaded = load(Some(&path), FontOverrides::default());
        assert!(
            reloaded.diagnostics.is_empty(),
            "{:?}",
            reloaded.diagnostics
        );
        assert_eq!(reloaded.sidebar_width, 300.0);
        assert_eq!(reloaded.layout_presets, config.layout_presets);
        assert_eq!(reloaded.layout_presets["My layout"].slots(), 4);
        assert!(fs::read_to_string(&path).unwrap().contains("# keep me"));

        assert!(config.save_layout_preset(" padded", &shape).is_err());
        assert!(config.save_layout_preset("single", &Shape::Slot).is_err());
        config.remove_layout_preset("My layout").unwrap();
        assert!(
            load(Some(&path), FontOverrides::default())
                .layout_presets
                .is_empty()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn favorites_keep_valid_entries_in_order_when_siblings_are_invalid() {
        let loaded = parse(
            "version = 1\n[appearance]\nfavorites = ['nord', 'Invalid!', 'catppuccin-latte', 7, 'nord']",
            FontOverrides::default(),
        );
        assert_eq!(
            loaded.theme_favorites,
            [
                ThemeId::parse("nord").unwrap(),
                ThemeId::parse("catppuccin-latte").unwrap()
            ]
        );
        assert_eq!(loaded.diagnostics.len(), 2);
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.favorites[1]"))
        );
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|message| message.contains("appearance.favorites[3]"))
        );
    }

    #[test]
    fn explicit_path_and_environment_override_native_paths() {
        let env = |key: &str| match key {
            "COMPI_CONFIG_FILE" => Some(OsString::from("env.toml")),
            "HOME" | "LOCALAPPDATA" | "XDG_CONFIG_HOME" => Some(OsString::from("native")),
            _ => None,
        };
        for platform in ["macos", "windows", "linux"] {
            assert_eq!(
                config_path(Some(Path::new("explicit.toml")), platform, env).unwrap(),
                PathBuf::from("explicit.toml")
            );
            assert_eq!(
                config_path(None, platform, env).unwrap(),
                PathBuf::from("env.toml")
            );
        }
        let xdg = |key: &str| match key {
            "HOME" => Some(OsString::from("home")),
            "XDG_CONFIG_HOME" => Some(OsString::from("xdg")),
            _ => None,
        };
        assert_eq!(
            config_path(None, "linux", xdg).unwrap(),
            PathBuf::from("xdg/compi/config.toml")
        );
    }

    #[test]
    fn concurrent_update_and_appearance_writes_preserve_both_changes() {
        let root = std::env::temp_dir().join(format!(
            "compi-update-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(&path, "version = 1\n# keep me\n[future]\nanswer = 42\n").unwrap();
        let mut updates = load(Some(&path), FontOverrides::default());
        let mut appearance = updates.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let first = barrier.clone();
            scope.spawn(move || {
                first.wait();
                updates
                    .save_update_settings(UpdateSettings {
                        check_for_updates: false,
                        download_updates_automatically: true,
                        last_check_unix: Some(1234),
                        last_check_failed_unix: Some(5678),
                    })
                    .unwrap();
            });
            scope.spawn(move || {
                barrier.wait();
                appearance.save_ui_font(UiFontPreset::Inter).unwrap();
            });
        });
        let loaded = load(Some(&path), FontOverrides::default());
        assert!(!loaded.updates.check_for_updates);
        assert!(loaded.updates.download_updates_automatically);
        assert_eq!(loaded.updates.last_check_unix, Some(1234));
        assert_eq!(loaded.updates.last_check_failed_unix, Some(5678));
        assert_eq!(loaded.ui_font, UiFontPreset::Inter);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# keep me"));
        assert_eq!(
            saved.parse::<toml::Table>().unwrap()["future"]["answer"].as_integer(),
            Some(42)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_settings_migrate_legacy_checks_and_default_when_missing() {
        let defaults = parse("version = 1\n", FontOverrides::default());
        assert_eq!(defaults.updates, UpdateSettings::default());
        assert!(defaults.updates.check_for_updates);
        assert!(!defaults.updates.download_updates_automatically);
        for (legacy, expected) in [("never", false), ("on_launch", true), ("daily", true)] {
            let loaded = parse(
                &format!("version = 1\n[updates]\nautomatic_checks = '{legacy}'\n"),
                FontOverrides::default(),
            );
            assert_eq!(loaded.updates.check_for_updates, expected, "{legacy}");
            assert!(!loaded.updates.download_updates_automatically);
            assert!(loaded.diagnostics.is_empty(), "{legacy}");
        }
        // The new key wins over a stale legacy key.
        let both = parse(
            "version = 1\n[updates]\nautomatic_checks = 'never'\ncheck_for_updates = true\n",
            FontOverrides::default(),
        );
        assert!(both.updates.check_for_updates);
    }

    #[test]
    fn saving_update_settings_replaces_legacy_key_and_keeps_its_comment() {
        let root = std::env::temp_dir().join(format!(
            "compi-update-migrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "version = 1\n[updates]\n# how often\nautomatic_checks = \"never\"\n",
        )
        .unwrap();
        let mut loaded = load(Some(&path), FontOverrides::default());
        assert!(!loaded.updates.check_for_updates);
        loaded.save_update_settings(loaded.updates.clone()).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("automatic_checks"), "{saved}");
        assert!(
            saved.contains("# how often\ncheck_for_updates = false"),
            "{saved}"
        );
        let reloaded = load(Some(&path), FontOverrides::default());
        assert!(!reloaded.updates.check_for_updates);
        assert!(!reloaded.updates.download_updates_automatically);
        fs::remove_dir_all(root).unwrap();
    }
}
