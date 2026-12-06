//! Exclusively owned, durable window presentation and pure workspace navigation.
//!
//! Only pass authoritative snapshots to `reconcile`. A disconnected window keeps
//! its last snapshot and state; connection generations are deliberately not keys.
use crate::{
    Result,
    config::{
        DEFAULT_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH, MAX_TERMINAL_OPACITY, MIN_SIDEBAR_WIDTH,
        MIN_TERMINAL_OPACITY,
    },
    monitor::ColumnLayout,
    project_history::ProjectHistory,
    theme::{AppearanceMode, BackgroundEffect, ThemeId},
};
use compi_protocol::{
    ContentEnvironment, LayoutNode, PaneId, Project, ServerId, SessionId, TabId, TerminalIdentity,
    WorkspaceSession, WorkspaceSnapshot, WorkspaceTab,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const CLIENT_STATE_VERSION: u32 = 5;
const MAX_STATE_BYTES: u64 = 1024 * 1024;
const MAX_REFERENCES: usize = 16_384;
const MAX_ID_BYTES: usize = 256;
const MAX_SAVED_HISTORY_ROWS: usize = 1_048_576;
/// Bounds a window's floating panes; each still holds one live attachment.
pub const MAX_FLOATING: usize = 16;
/// Bounds of the folder tree's width beside a file, in logical pixels. A pane also
/// keeps the file most of its width, whatever the width set.
pub const MIN_FILES_TREE_WIDTH: f32 = 140.0;
pub const MAX_FILES_TREE_WIDTH: f32 = 1600.0;
const MIN_FLOAT_FRACTION: f32 = 0.05;

/// A conservative anchor, not terminal contents. The GUI must compare the exact
/// identity, dimensions, and full-row fingerprint before applying these values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedViewport {
    pub identity: TerminalIdentity,
    pub cols: u16,
    pub rows: u16,
    pub scroll_offset: usize,
    /// Inclusive selection endpoints, each stored as `[row, column]`.
    pub selection: Option<[[usize; 2]; 2]>,
    pub fingerprint: [u8; 32],
    /// Missing legacy sequence cannot prove that history was not evicted offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

impl SavedViewport {
    fn valid(&self, surface_id: &str) -> bool {
        valid_id(surface_id)
            && self.identity.surface_id.as_str() == surface_id
            && valid_id(self.identity.server_id.as_str())
            && valid_id(self.identity.server_generation.as_str())
            && valid_id(self.identity.process_lifetime_id.as_str())
            && (1..=i16::MAX as u16).contains(&self.cols)
            && (1..=i16::MAX as u16).contains(&self.rows)
            && self.scroll_offset <= MAX_SAVED_HISTORY_ROWS
            && self.selection.is_none_or(|points| {
                points.iter().all(|[row, col]| {
                    *row < MAX_SAVED_HISTORY_ROWS + usize::from(self.rows)
                        && *col < usize::from(self.cols)
                })
            })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowAppearanceOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_theme: Option<ThemeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_theme_override: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparent_background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_effect: Option<BackgroundEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<AppearanceMode>,
}

impl WindowAppearanceOverrides {
    fn valid(&self) -> bool {
        self.terminal_opacity.is_none_or(|opacity| {
            opacity.is_finite() && (MIN_TERMINAL_OPACITY..=MAX_TERMINAL_OPACITY).contains(&opacity)
        })
    }

    fn is_default(value: &Self) -> bool {
        value == &Self::default()
    }
}

/// Fractions of the window's terminal area, so placement survives window resizes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FloatRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl FloatRect {
    pub const DEFAULT: Self = Self {
        x: 0.5,
        y: 0.08,
        width: 0.46,
        height: 0.62,
    };

    /// Offset successive floats so a new one never hides an existing frame exactly.
    pub fn cascade(index: usize) -> Self {
        let step = 0.03 * (index % 8) as f32;
        Self {
            x: Self::DEFAULT.x - step,
            y: Self::DEFAULT.y + step,
            ..Self::DEFAULT
        }
    }

    fn sanitized(self) -> Self {
        if ![self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
        {
            return Self::DEFAULT;
        }
        let width = self.width.clamp(MIN_FLOAT_FRACTION, 1.0);
        let height = self.height.clamp(MIN_FLOAT_FRACTION, 1.0);
        Self {
            x: self.x.clamp(0.0, 1.0 - width),
            y: self.y.clamp(0.0, 1.0 - height),
            width,
            height,
        }
    }
}

/// A window-local floating presentation of a pane that stays in its server tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FloatingPane {
    pub pane_id: PaneId,
    pub rect: FloatRect,
}

/// The most files a window remembers as last read (or viewed) rather than edited.
pub const MAX_READ_FILES: usize = 256;

/// A Markdown file last shown in Read mode, or an SVG in View mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFile {
    pub environment: ContentEnvironment,
    pub path: String,
}

/// The most addresses a window remembers for a blank Browser pane's Recent list.
pub const MAX_RECENT_ADDRESSES: usize = 5;
/// Palette commands remembered as run last, for the palette's Recent group.
pub const MAX_RECENT_COMMANDS: usize = 5;

/// The most files a window remembers opening per project, for Find file in project.
pub const MAX_PROJECT_FILES: usize = 20;
/// The most projects a window remembers files of.
pub const MAX_FILE_PROJECTS: usize = 32;

/// Files opened in a project's editor, most recent first: absolute paths in the
/// project's environment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjectFiles {
    pub project: Project,
    pub paths: Vec<String>,
}

/// A folded project in the window's sidebar; `None` is Loose tabs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FoldedProject {
    pub project: Option<Project>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientState {
    pub version: u32,
    pub geometry: Option<WindowGeometry>,
    pub sidebar_width: f32,
    /// Unused: the font size is global (`[font] size`). Kept because older clients
    /// require the field and quarantine state without it.
    pub font_zoom: f32,
    #[serde(default, skip_serializing_if = "WindowAppearanceOverrides::is_default")]
    pub appearance: WindowAppearanceOverrides,
    #[serde(default)]
    pub show_fps: bool,
    pub selected_session: Option<SessionId>,
    pub selected_tabs: HashMap<String, TabId>,
    pub focused_panes: HashMap<String, PaneId>,
    pub hidden_tabs: HashSet<TabId>,
    #[serde(default)]
    pub viewports: HashMap<String, SavedViewport>,
    #[serde(default)]
    pub project_history: ProjectHistory,
    /// Window-local floating panes, back to front. Additive and defaulted, so
    /// older clients ignore it; the server's split tree never changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<FloatingPane>,
    /// Whether the front floating pane owns the keyboard instead of the tiles.
    #[serde(default)]
    pub floating_focused: bool,
    /// How Monitor's Processes table arranges its columns in this window. Additive;
    /// loading keeps only known columns and widths in range.
    #[serde(default, skip_serializing_if = "ColumnLayout::is_default")]
    pub monitor_columns: ColumnLayout,
    /// The folder tree's width beside a file in every Files pane of this window, as
    /// last dragged; `None` is the default. Additive; loading drops one out of range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_tree_width: Option<f32>,
    /// Markdown files whose last mode was Read, and SVGs whose last was View, oldest
    /// first; others open in Edit. Additive; at most `MAX_READ_FILES`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_files: Vec<ReadFile>,
    /// Addresses Browser panes last settled on, most recent first, one per site (scheme,
    /// host and port; a `file:` URL is its own). Additive; at most `MAX_RECENT_ADDRESSES`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_addresses: Vec<String>,
    /// Projects' files opened last, the project used most recently first. Additive; at
    /// most `MAX_FILE_PROJECTS` projects of `MAX_PROJECT_FILES` files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_files: Vec<RecentProjectFiles>,
    /// Tabs pinned to the top of their workspace in the sidebar, in the order pinned.
    /// Additive; tabs that close are dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_tabs: Vec<TabId>,
    /// Project headers folded in the window's sidebar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_projects: Vec<FoldedProject>,
    /// Project group headings folded in the window's sidebar, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_groups: Vec<String>,
    /// The project of the tab selected last, where new tabs start while none is
    /// selected. Additive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_project: Option<Project>,
    /// Palette commands run last, by command id, most recent first. Additive; at most
    /// `MAX_RECENT_COMMANDS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_commands: Vec<String>,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            version: CLIENT_STATE_VERSION,
            geometry: None,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            font_zoom: 1.0,
            appearance: WindowAppearanceOverrides::default(),
            show_fps: false,
            selected_session: None,
            selected_tabs: HashMap::new(),
            focused_panes: HashMap::new(),
            hidden_tabs: HashSet::new(),
            viewports: HashMap::new(),
            project_history: ProjectHistory::default(),
            floating: Vec::new(),
            floating_focused: false,
            monitor_columns: ColumnLayout::default(),
            files_tree_width: None,
            read_files: Vec::new(),
            recent_addresses: Vec::new(),
            project_files: Vec::new(),
            pinned_tabs: Vec::new(),
            folded_projects: Vec::new(),
            folded_groups: Vec::new(),
            last_project: None,
            recent_commands: Vec::new(),
        }
    }
}

impl ClientState {
    /// Whether `path` in `environment` last showed in Read (or View) mode.
    pub fn reads_file(&self, environment: &ContentEnvironment, path: &str) -> bool {
        self.read_files
            .iter()
            .any(|file| file.environment == *environment && file.path == path)
    }

    /// Remembers `path`'s mode: Read files are kept, most recent last, dropping the
    /// oldest past `MAX_READ_FILES`; Edit, the default, is forgotten.
    pub fn set_reads_file(&mut self, environment: &ContentEnvironment, path: &str, read: bool) {
        self.read_files
            .retain(|file| !(file.environment == *environment && file.path == path));
        if read {
            self.read_files.push(ReadFile {
                environment: environment.clone(),
                path: path.to_owned(),
            });
            let excess = self.read_files.len().saturating_sub(MAX_READ_FILES);
            self.read_files.drain(..excess);
        }
    }

    /// Remembers `url` as the most recent address, replacing the one before it from the
    /// same site and dropping the oldest past `MAX_RECENT_ADDRESSES`.
    pub fn remember_address(&mut self, url: &str) {
        let site = address_site(url);
        self.recent_addresses
            .retain(|recent| !address_site(recent).eq_ignore_ascii_case(site));
        self.recent_addresses.insert(0, url.to_owned());
        self.recent_addresses.truncate(MAX_RECENT_ADDRESSES);
    }

    /// Remembers `path` as the file opened last in `project`, dropping the oldest past
    /// `MAX_PROJECT_FILES`, and the project as the one used last, dropping the oldest
    /// past `MAX_FILE_PROJECTS`.
    pub fn remember_project_file(&mut self, project: &Project, path: &str) {
        let mut files = match self
            .project_files
            .iter()
            .position(|files| files.project == *project)
        {
            Some(index) => self.project_files.remove(index),
            None => RecentProjectFiles {
                project: project.clone(),
                paths: Vec::new(),
            },
        };
        files.paths.retain(|known| known != path);
        files.paths.insert(0, path.to_owned());
        files.paths.truncate(MAX_PROJECT_FILES);
        self.project_files.insert(0, files);
        self.project_files.truncate(MAX_FILE_PROJECTS);
    }

    /// The files opened last in `project`, most recent first.
    pub fn recent_project_files(&self, project: &Project) -> &[String] {
        self.project_files
            .iter()
            .find(|files| files.project == *project)
            .map_or(&[], |files| &files.paths)
    }

    /// Remembers command `id` as the palette command run last, dropping the oldest past
    /// `MAX_RECENT_COMMANDS`.
    pub fn remember_command(&mut self, id: &str) {
        self.recent_commands.retain(|known| known != id);
        self.recent_commands.insert(0, id.to_owned());
        self.recent_commands.truncate(MAX_RECENT_COMMANDS);
    }

    /// Pins tab `id` after the tabs pinned before it, or unpins it.
    pub fn set_pinned(&mut self, id: &TabId, pinned: bool) {
        self.pinned_tabs.retain(|known| known != id);
        if pinned {
            self.pinned_tabs.push(id.clone());
        }
    }

    /// Whether the project header is folded in the sidebar.
    pub fn project_folded(&self, project: Option<&Project>) -> bool {
        self.folded_projects
            .iter()
            .any(|fold| fold.project.as_ref() == project)
    }

    /// Changes the fold for a project or Loose tabs.
    pub fn toggle_project_folded(&mut self, project: Option<&Project>) {
        if self.project_folded(project) {
            self.folded_projects
                .retain(|fold| fold.project.as_ref() != project);
        } else {
            self.folded_projects.push(FoldedProject {
                project: project.cloned(),
            });
        }
    }

    /// Whether the sidebar group `name` is folded.
    pub fn group_folded(&self, name: &str) -> bool {
        self.folded_groups.iter().any(|fold| fold == name)
    }

    /// Changes the fold for the sidebar group `name`.
    pub fn toggle_group_folded(&mut self, name: &str) {
        if self.group_folded(name) {
            self.folded_groups.retain(|fold| fold != name);
        } else {
            self.folded_groups.push(name.to_owned());
        }
    }

    pub fn selected_session<'a>(
        &self,
        workspace: &'a WorkspaceSnapshot,
    ) -> Option<&'a WorkspaceSession> {
        self.selected_session
            .as_ref()
            .and_then(|id| workspace.sessions.iter().find(|session| &session.id == id))
            .or_else(|| workspace.sessions.first())
    }

    pub fn visible_tabs<'a>(
        &'a self,
        session: &'a WorkspaceSession,
    ) -> impl Iterator<Item = &'a WorkspaceTab> {
        session
            .tabs
            .iter()
            .filter(|tab| !self.hidden_tabs.contains(&tab.id))
    }

    /// The visible tabs the tab strip shows: those outside folded groups.
    pub fn shown_tabs<'a>(
        &'a self,
        session: &'a WorkspaceSession,
    ) -> impl Iterator<Item = &'a WorkspaceTab> {
        self.visible_tabs(session)
            .filter(|tab| !folded(session, tab))
    }

    pub fn selected_tab<'a>(&self, workspace: &'a WorkspaceSnapshot) -> Option<&'a WorkspaceTab> {
        let session = self.selected_session(workspace)?;
        self.tab_in_session(session)
    }

    fn tab_in_session<'a>(&self, session: &'a WorkspaceSession) -> Option<&'a WorkspaceTab> {
        self.selected_tabs
            .get(session.id.as_str())
            .and_then(|id| {
                session
                    .tabs
                    .iter()
                    .find(|tab| &tab.id == id && !self.hidden_tabs.contains(id))
            })
            .or_else(|| {
                session
                    .tabs
                    .iter()
                    .find(|tab| !self.hidden_tabs.contains(&tab.id))
            })
    }

    /// The keyboard owner: the front floating pane when it has focus, otherwise
    /// the selected tab's tiled focus.
    pub fn focused_pane<'a>(&self, workspace: &'a WorkspaceSnapshot) -> Option<&'a PaneId> {
        self.focused_float(workspace)
            .or_else(|| self.tiled_focus(workspace))
    }

    /// Focus among the selected tab's tiled panes; floating panes are excluded.
    pub fn tiled_focus<'a>(&self, workspace: &'a WorkspaceSnapshot) -> Option<&'a PaneId> {
        let tab = self.selected_tab(workspace)?;
        self.focused_panes
            .get(tab.id.as_str())
            .and_then(|id| find_pane(&tab.layout, id))
            .filter(|id| !self.is_floating(id))
            .or_else(|| first_tiled_pane(&tab.layout, &|id| self.is_floating(id)))
    }

    pub fn focused_float<'a>(&self, workspace: &'a WorkspaceSnapshot) -> Option<&'a PaneId> {
        if !self.floating_focused {
            return None;
        }
        locate_pane(workspace, &self.floating.last()?.pane_id).map(|(_, pane)| pane)
    }

    pub fn is_floating(&self, id: &PaneId) -> bool {
        self.floating.iter().any(|float| &float.pane_id == id)
    }

    /// Present an existing pane above this window and give it the keyboard.
    /// The pane stays in its server tab; no surface is created or restarted.
    pub fn float_pane(&mut self, workspace: &WorkspaceSnapshot, id: &PaneId) -> bool {
        if locate_pane(workspace, id).is_none() {
            return false;
        }
        if !self.is_floating(id) {
            if self.floating.len() >= MAX_FLOATING {
                return false;
            }
            self.floating.push(FloatingPane {
                pane_id: id.clone(),
                rect: FloatRect::cascade(self.floating.len()),
            });
        }
        self.raise_float(id)
    }

    fn raise_float(&mut self, id: &PaneId) -> bool {
        let Some(index) = self.floating.iter().position(|float| &float.pane_id == id) else {
            return false;
        };
        let float = self.floating.remove(index);
        self.floating.push(float);
        self.floating_focused = true;
        true
    }

    /// Return a floating pane to its tile wherever the server tree now places it.
    /// When it owned the keyboard and its tab is selected, its tile keeps focus.
    pub fn dock_pane(&mut self, workspace: &WorkspaceSnapshot, id: &PaneId) -> bool {
        let Some(index) = self.floating.iter().position(|float| &float.pane_id == id) else {
            return false;
        };
        let had_keyboard = self.floating_focused && index + 1 == self.floating.len();
        self.floating.remove(index);
        if had_keyboard {
            self.floating_focused = false;
            if let Some(tab) = self.selected_tab(workspace)
                && find_pane(&tab.layout, id).is_some()
            {
                self.focused_panes.insert(tab.id.to_string(), id.clone());
            }
        }
        if self.floating.is_empty() {
            self.floating_focused = false;
        }
        true
    }

    pub fn set_float_rect(&mut self, id: &PaneId, rect: FloatRect) -> bool {
        let Some(float) = self.floating.iter_mut().find(|float| &float.pane_id == id) else {
            return false;
        };
        float.rect = rect.sanitized();
        true
    }

    /// Return the keyboard to the selected tab's tiles without docking anything.
    pub fn focus_tiles(&mut self) {
        self.floating_focused = false;
    }

    /// Prune only in response to an authoritative snapshot, never a disconnect.
    /// `previous` supplies the removed object's former position for fallback.
    pub fn reconcile(
        &mut self,
        previous: Option<&WorkspaceSnapshot>,
        authoritative: &WorkspaceSnapshot,
    ) {
        let previous = previous.filter(|old| old.server_id == authoritative.server_id);
        let session_ids: HashSet<_> = authoritative
            .sessions
            .iter()
            .map(|session| session.id.as_str())
            .collect();
        let tabs: HashMap<_, _> = authoritative
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .map(|tab| (tab.id.as_str(), tab))
            .collect();
        self.hidden_tabs.retain(|id| tabs.contains_key(id.as_str()));
        self.pinned_tabs.retain(|id| tabs.contains_key(id.as_str()));
        self.selected_tabs
            .retain(|id, _| session_ids.contains(id.as_str()));
        self.focused_panes
            .retain(|id, _| tabs.contains_key(id.as_str()));
        let surfaces: HashSet<_> = authoritative
            .surfaces
            .iter()
            .map(|surface| surface.id.as_str())
            .collect();
        self.viewports
            .retain(|id, _| surfaces.contains(id.as_str()));
        // A float follows its pane to any tab; it ends with the pane or when its
        // tab is hidden in this window, which releases the attachment.
        let mut floated = HashSet::new();
        let hidden_tabs = &self.hidden_tabs;
        retain_floats(&mut self.floating, &mut self.floating_focused, |float| {
            floated.insert(float.pane_id.clone())
                && locate_pane(authoritative, &float.pane_id)
                    .is_some_and(|(tab, _)| !hidden_tabs.contains(&tab.id))
        });

        if self
            .selected_session
            .as_ref()
            .is_none_or(|id| !session_ids.contains(id.as_str()))
        {
            self.selected_session = self
                .selected_session
                .as_ref()
                .and_then(|id| {
                    let old = previous?;
                    let index = old.sessions.iter().position(|session| &session.id == id)?;
                    old.sessions[index + 1..]
                        .iter()
                        .chain(old.sessions[..index].iter().rev())
                        .find(|session| session_ids.contains(session.id.as_str()))
                        .map(|session| session.id.clone())
                })
                .or_else(|| {
                    authoritative
                        .sessions
                        .first()
                        .map(|session| session.id.clone())
                });
        }

        for session in &authoritative.sessions {
            let selected = self.selected_tabs.get(session.id.as_str());
            let valid = selected.is_some_and(|id| {
                session
                    .tabs
                    .iter()
                    .any(|tab| &tab.id == id && !self.hidden_tabs.contains(id))
            });
            let old_session =
                previous.and_then(|old| old.sessions.iter().find(|old| old.id == session.id));
            if !valid {
                let replacement = selected
                    .and_then(|id| self.neighbor_tab(session, old_session, id))
                    .or_else(|| {
                        session
                            .tabs
                            .iter()
                            .find(|tab| !self.hidden_tabs.contains(&tab.id))
                    });
                if let Some(tab) = replacement {
                    self.selected_tabs
                        .insert(session.id.to_string(), tab.id.clone());
                } else {
                    self.selected_tabs.remove(session.id.as_str());
                }
            }
            // A selected tab folding away gives way to the nearest shown tab; one
            // selected while folded (unfolding is on its way) keeps its place.
            let replacement = self
                .selected_tabs
                .get(session.id.as_str())
                .and_then(|id| {
                    let index = session.tabs.iter().position(|tab| &tab.id == id)?;
                    let tab = &session.tabs[index];
                    let was_folded = old_session.is_some_and(|old| {
                        old.tabs
                            .iter()
                            .find(|old_tab| old_tab.id == tab.id)
                            .is_some_and(|old_tab| folded(old, old_tab))
                    });
                    (folded(session, tab) && (!valid || !was_folded)).then_some(index)
                })
                .and_then(|index| {
                    nearest_shown(&session.tabs, index, |tab| {
                        !self.hidden_tabs.contains(&tab.id) && !folded(session, tab)
                    })
                });
            if let Some(tab) = replacement {
                self.selected_tabs
                    .insert(session.id.to_string(), tab.id.clone());
            }
            for tab in &session.tabs {
                if self
                    .focused_panes
                    .get(tab.id.as_str())
                    .is_none_or(|id| find_pane(&tab.layout, id).is_none())
                {
                    self.focused_panes
                        .insert(tab.id.to_string(), first_pane(&tab.layout).clone());
                }
            }
        }
    }

    fn neighbor_tab<'a>(
        &self,
        session: &'a WorkspaceSession,
        previous: Option<&WorkspaceSession>,
        id: &TabId,
    ) -> Option<&'a WorkspaceTab> {
        let order = if session.tabs.iter().any(|tab| &tab.id == id) {
            session
        } else {
            previous?
        };
        let index = order.tabs.iter().position(|tab| &tab.id == id)?;
        let candidates = || {
            order.tabs[index + 1..]
                .iter()
                .chain(order.tabs[..index].iter().rev())
                .filter_map(|candidate| {
                    session
                        .tabs
                        .iter()
                        .find(|tab| tab.id == candidate.id && !self.hidden_tabs.contains(&tab.id))
                })
        };
        // Prefer a tab the strip shows over one in a folded group.
        candidates()
            .find(|tab| !folded(session, tab))
            .or_else(|| candidates().next())
    }

    pub fn select_session(&mut self, workspace: &WorkspaceSnapshot, id: &SessionId) -> bool {
        let Some(session) = workspace.sessions.iter().find(|session| &session.id == id) else {
            return false;
        };
        self.selected_session = Some(id.clone());
        if let Some(tab) = self.tab_in_session(session) {
            let tab_id = tab.id.clone();
            self.selected_tabs.insert(id.to_string(), tab_id.clone());
            self.restore_focus(tab);
        }
        true
    }

    /// Select visible work only. Restoring hidden work is an explicit action.
    pub fn select_tab(&mut self, workspace: &WorkspaceSnapshot, id: &TabId) -> bool {
        if self.hidden_tabs.contains(id) {
            return false;
        }
        let Some((session, tab)) = locate_tab(workspace, id) else {
            return false;
        };
        self.selected_session = Some(session.id.clone());
        self.selected_tabs
            .insert(session.id.to_string(), id.clone());
        self.restore_focus(tab);
        true
    }

    fn restore_focus(&mut self, tab: &WorkspaceTab) {
        if self
            .focused_panes
            .get(tab.id.as_str())
            .is_none_or(|id| find_pane(&tab.layout, id).is_none())
        {
            self.focused_panes
                .insert(tab.id.to_string(), first_pane(&tab.layout).clone());
        }
    }

    /// Floating panes take the keyboard and come to the front; tiled panes must
    /// belong to the selected tab and return the keyboard to the tiles.
    pub fn focus_pane(&mut self, workspace: &WorkspaceSnapshot, id: &PaneId) -> bool {
        if self.is_floating(id) {
            return locate_pane(workspace, id).is_some() && self.raise_float(id);
        }
        let Some(tab) = self.selected_tab(workspace) else {
            return false;
        };
        if find_pane(&tab.layout, id).is_none() {
            return false;
        }
        self.focused_panes.insert(tab.id.to_string(), id.clone());
        self.floating_focused = false;
        true
    }

    pub fn hide_tab(&mut self, workspace: &WorkspaceSnapshot, id: &TabId) -> bool {
        let Some((session, hidden)) = locate_tab(workspace, id) else {
            return false;
        };
        let was_selected = self
            .tab_in_session(session)
            .is_some_and(|tab| &tab.id == id);
        self.hidden_tabs.insert(id.clone());
        retain_floats(&mut self.floating, &mut self.floating_focused, |float| {
            find_pane(&hidden.layout, &float.pane_id).is_none()
        });
        if was_selected {
            if let Some(next) = self.neighbor_tab(session, None, id) {
                self.selected_tabs
                    .insert(session.id.to_string(), next.id.clone());
                self.restore_focus(next);
            } else {
                self.selected_tabs.remove(session.id.as_str());
            }
        }
        true
    }

    pub fn restore_tab(&mut self, workspace: &WorkspaceSnapshot, id: &TabId) -> bool {
        if locate_tab(workspace, id).is_none() {
            return false;
        }
        self.hidden_tabs.remove(id);
        self.select_tab(workspace, id)
    }

    pub fn reset(&mut self, defaults: &ClientState) {
        *self = defaults.clone();
        self.version = CLIENT_STATE_VERSION;
        self.viewports.clear();
    }

    /// Initialize only a newly allocated tear-off destination, before attachment.
    /// Pass the source's durable state, not its CLI overrides or theme preview.
    /// Existing destinations use `restore_tab` instead and keep their presentation.
    /// The destination shows exactly `ids`, selecting the one the source selected.
    pub fn initialize_transfer(
        &mut self,
        workspace: &WorkspaceSnapshot,
        ids: &[TabId],
        source: &ClientState,
    ) -> bool {
        let tabs: Vec<_> = ids
            .iter()
            .filter_map(|id| locate_tab(workspace, id).map(|(_, tab)| tab))
            .collect();
        if tabs.is_empty() || tabs.len() != ids.len() {
            return false;
        }
        self.geometry = None;
        self.appearance = source.appearance.clone();
        self.font_zoom = source.font_zoom;
        self.sidebar_width = source.sidebar_width;
        self.show_fps = source.show_fps;
        self.monitor_columns = source.monitor_columns.clone();
        self.files_tree_width = source.files_tree_width;
        self.read_files = source.read_files.clone();
        self.recent_addresses = source.recent_addresses.clone();
        self.project_files = source.project_files.clone();
        self.pinned_tabs = source
            .pinned_tabs
            .iter()
            .filter(|id| ids.contains(id))
            .cloned()
            .collect();
        self.selected_session = None;
        self.selected_tabs.clear();
        self.focused_panes.clear();
        self.viewports.clear();
        self.floating.clear();
        self.floating_focused = false;
        for tab in &tabs {
            copy_viewports(&tab.layout, &source.viewports, &mut self.viewports);
            if let Some(pane) = source.focused_panes.get(tab.id.as_str()) {
                self.focused_panes.insert(tab.id.to_string(), pane.clone());
            }
        }
        self.hidden_tabs = workspace
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .filter(|tab| !ids.contains(&tab.id))
            .map(|tab| tab.id.clone())
            .collect();
        let selected = ids
            .iter()
            .find(|id| {
                source
                    .selected_tabs
                    .values()
                    .any(|selected| selected == *id)
            })
            .unwrap_or(&ids[0]);
        self.select_tab(workspace, selected)
    }

    /// Bound file-derived presentation without consulting or creating server work.
    /// Returns whether recoverable values were sanitized; structural excess is an error.
    fn sanitize(&mut self, defaults: &ClientState) -> Result<bool> {
        let mut changed = false;
        match self.version {
            CLIENT_STATE_VERSION => {}
            // Before v4, a window theme applied to both axes. In v4, omitted
            // axes inherited independently; keep that behavior until Follow theme.
            1..=4 => {
                if self.version <= 3 && self.appearance.terminal_theme.is_none() {
                    self.appearance.terminal_theme = self.appearance.theme.clone();
                }
                if self.appearance.terminal_theme_override.is_none()
                    && (self.appearance.theme.is_some() || self.appearance.terminal_theme.is_some())
                {
                    self.appearance.terminal_theme_override = Some(true);
                }
                if self.appearance.transparent_background.is_none() {
                    self.appearance.transparent_background = match self.appearance.background_effect
                    {
                        Some(BackgroundEffect::Opaque) => Some(false),
                        Some(_) => Some(true),
                        None => None,
                    };
                }
                if self.appearance.background_effect == Some(BackgroundEffect::Opaque) {
                    self.appearance.background_effect = Some(BackgroundEffect::Clear);
                }
                self.version = CLIENT_STATE_VERSION;
                changed = true;
            }
            version => return Err(format!("unsupported client-state version {version}").into()),
        }
        if self.selected_tabs.len() > MAX_REFERENCES
            || self.focused_panes.len() > MAX_REFERENCES
            || self.hidden_tabs.len() > MAX_REFERENCES
            || self.pinned_tabs.len() > MAX_REFERENCES
            || self.viewports.len() > MAX_REFERENCES
        {
            return Err("client state exceeds its navigation reference limit".into());
        }
        if !self.appearance.valid() {
            self.appearance.terminal_opacity = None;
            changed = true;
        }
        changed |= sanitize_number(
            &mut self.sidebar_width,
            defaults.sidebar_width,
            MIN_SIDEBAR_WIDTH,
            MAX_SIDEBAR_WIDTH,
            DEFAULT_SIDEBAR_WIDTH,
        );
        changed |= sanitize_number(&mut self.font_zoom, defaults.font_zoom, 0.5, 3.0, 1.0);
        if !self.files_tree_width.is_none_or(valid_files_tree_width) {
            self.files_tree_width = None;
            changed = true;
        }
        if let Some(geometry) = &mut self.geometry {
            if [geometry.x, geometry.y, geometry.width, geometry.height]
                .iter()
                .any(|value| !value.is_finite())
            {
                self.geometry = None;
                changed = true;
            } else {
                changed |= sanitize_number(&mut geometry.x, 0.0, -65_536.0, 65_536.0, 0.0);
                changed |= sanitize_number(&mut geometry.y, 0.0, -65_536.0, 65_536.0, 0.0);
                changed |= sanitize_number(&mut geometry.width, 1100.0, 320.0, 32_768.0, 1100.0);
                changed |= sanitize_number(&mut geometry.height, 760.0, 200.0, 32_768.0, 760.0);
            }
        }
        if self
            .selected_session
            .as_ref()
            .is_some_and(|id| !valid_id(id.as_str()))
        {
            self.selected_session = None;
            changed = true;
        }
        let before = self.selected_tabs.len()
            + self.focused_panes.len()
            + self.hidden_tabs.len()
            + self.pinned_tabs.len()
            + self.viewports.len()
            + self.folded_projects.len()
            + self.folded_groups.len();
        self.selected_tabs
            .retain(|key, id| valid_id(key) && valid_id(id.as_str()));
        self.focused_panes
            .retain(|key, id| valid_id(key) && valid_id(id.as_str()));
        self.hidden_tabs.retain(|id| valid_id(id.as_str()));
        let mut pinned = HashSet::new();
        self.pinned_tabs
            .retain(|id| valid_id(id.as_str()) && pinned.insert(id.clone()));
        self.viewports.retain(|id, viewport| viewport.valid(id));
        let mut folded = HashSet::new();
        self.folded_projects
            .retain(|fold| folded.insert(fold.clone()));
        self.folded_projects.truncate(MAX_REFERENCES);
        let mut groups = HashSet::new();
        self.folded_groups
            .retain(|name| !name.is_empty() && groups.insert(name.clone()));
        self.folded_groups.truncate(MAX_REFERENCES);
        changed |= before
            != self.selected_tabs.len()
                + self.focused_panes.len()
                + self.hidden_tabs.len()
                + self.pinned_tabs.len()
                + self.viewports.len()
                + self.folded_projects.len()
                + self.folded_groups.len();
        changed |= self.project_history.sanitize();
        let project_files = self.project_files.len();
        self.project_files.truncate(MAX_FILE_PROJECTS);
        for files in &mut self.project_files {
            changed |= files.paths.len() > MAX_PROJECT_FILES;
            files.paths.truncate(MAX_PROJECT_FILES);
        }
        changed |= project_files != self.project_files.len();
        let floating = self.floating.clone();
        let mut floated = HashSet::new();
        self.floating.retain(|float| {
            valid_id(float.pane_id.as_str()) && floated.insert(float.pane_id.clone())
        });
        let excess = self.floating.len().saturating_sub(MAX_FLOATING);
        self.floating.drain(..excess);
        for float in &mut self.floating {
            float.rect = float.rect.sanitized();
        }
        if self.floating.is_empty() {
            self.floating_focused = false;
        }
        changed |= floating != self.floating;
        Ok(changed)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control)
}

fn valid_files_tree_width(width: f32) -> bool {
    (MIN_FILES_TREE_WIDTH..=MAX_FILES_TREE_WIDTH).contains(&width)
}

fn sanitize_number(value: &mut f32, configured: f32, min: f32, max: f32, fallback: f32) -> bool {
    let old = *value;
    *value = if value.is_finite() {
        value.clamp(min, max)
    } else if configured.is_finite() {
        configured.clamp(min, max)
    } else {
        fallback
    };
    old != *value
}

fn locate_tab<'a>(
    workspace: &'a WorkspaceSnapshot,
    id: &TabId,
) -> Option<(&'a WorkspaceSession, &'a WorkspaceTab)> {
    workspace.sessions.iter().find_map(|session| {
        session
            .tabs
            .iter()
            .find(|tab| &tab.id == id)
            .map(|tab| (session, tab))
    })
}

/// Whether `tab` is in a folded group of `session`.
pub fn folded(session: &WorkspaceSession, tab: &WorkspaceTab) -> bool {
    tab.group
        .as_ref()
        .and_then(|group| session.group(group))
        .is_some_and(|group| group.folded)
}

/// The nearest of `tabs` around `index` that is `shown`: the first to the right,
/// else the first to the left.
fn nearest_shown<T>(tabs: &[T], index: usize, shown: impl Fn(&T) -> bool) -> Option<&T> {
    tabs.get(index + 1..)?
        .iter()
        .chain(tabs[..index].iter().rev())
        .find(|tab| shown(tab))
}

fn copy_viewports(
    layout: &LayoutNode,
    source: &HashMap<String, SavedViewport>,
    destination: &mut HashMap<String, SavedViewport>,
) {
    match layout {
        LayoutNode::Pane { surface_id, .. } => {
            if let Some(viewport) = source.get(surface_id.as_str()) {
                destination.insert(surface_id.to_string(), viewport.clone());
            }
        }
        LayoutNode::Content { .. } => {}
        LayoutNode::Split { first, second, .. } => {
            copy_viewports(first, source, destination);
            copy_viewports(second, source, destination);
        }
    }
}

fn first_pane(layout: &LayoutNode) -> &PaneId {
    match layout {
        LayoutNode::Pane { pane_id, .. } | LayoutNode::Content { pane_id, .. } => pane_id,
        LayoutNode::Split { first, .. } => first_pane(first),
    }
}

fn find_pane<'a>(layout: &'a LayoutNode, id: &PaneId) -> Option<&'a PaneId> {
    match layout {
        LayoutNode::Pane { pane_id, .. } | LayoutNode::Content { pane_id, .. } => {
            (pane_id == id).then_some(pane_id)
        }
        LayoutNode::Split { first, second, .. } => {
            find_pane(first, id).or_else(|| find_pane(second, id))
        }
    }
}

fn first_tiled_pane<'a>(
    layout: &'a LayoutNode,
    floating: &impl Fn(&PaneId) -> bool,
) -> Option<&'a PaneId> {
    match layout {
        LayoutNode::Pane { pane_id, .. } | LayoutNode::Content { pane_id, .. } => {
            (!floating(pane_id)).then_some(pane_id)
        }
        LayoutNode::Split { first, second, .. } => {
            first_tiled_pane(first, floating).or_else(|| first_tiled_pane(second, floating))
        }
    }
}

fn locate_pane<'a>(
    workspace: &'a WorkspaceSnapshot,
    id: &PaneId,
) -> Option<(&'a WorkspaceTab, &'a PaneId)> {
    workspace
        .sessions
        .iter()
        .flat_map(|session| &session.tabs)
        .find_map(|tab| find_pane(&tab.layout, id).map(|pane| (tab, pane)))
}

/// An address's site: its scheme, host and port (`http://localhost:5173`), or a `file:`
/// URL, or anything without a scheme, whole.
pub fn address_site(url: &str) -> &str {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url;
    };
    if scheme.eq_ignore_ascii_case("file") {
        return url;
    }
    let authority = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    &url[..scheme.len() + 3 + authority]
}

/// The keyboard leaves the floats when the focused front float is dropped.
fn retain_floats(
    floating: &mut Vec<FloatingPane>,
    floating_focused: &mut bool,
    keep: impl FnMut(&FloatingPane) -> bool,
) {
    let front = floating.last().map(|float| float.pane_id.clone());
    floating.retain(keep);
    if floating.last().map(|float| &float.pane_id) != front.as_ref() {
        *floating_focused = false;
    }
}

/// The separate lock inode remains held even while the JSON is atomically replaced.
/// Never clone this owner or open the state file as an unlocked writer.
pub struct StateSlot {
    pub state: ClientState,
    pub diagnostics: Vec<String>,
    id: String,
    path: PathBuf,
    _lock: File,
    persisted: Option<ClientState>,
    last_save_failed: bool,
}

/// The directory of `instance` under a per-user state root, so instances (the default
/// one, `cargo dev`'s, each SSH target) never share client files.
pub fn instance_directory(instance: Option<&str>) -> String {
    #[cfg(unix)]
    let instance = Some(instance.unwrap_or("default"));
    instance
        .map(|name| format!("instance-{name}"))
        .unwrap_or_else(|| "primary-instance".to_owned())
}

impl StateSlot {
    pub fn claim(
        instance: Option<&str>,
        server_id: &ServerId,
        defaults: &ClientState,
    ) -> Result<Self> {
        Self::claim_in(&Self::root(instance, server_id)?, defaults)
    }

    fn root(instance: Option<&str>, server_id: &ServerId) -> Result<PathBuf> {
        // Match the transport's instance validation and distinguish Windows' unnamed instance.
        if let Some(instance) = instance
            && (instance.is_empty()
                || instance.len() > 32
                || !instance
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
        {
            return Err("instance names must be 1-32 ASCII letters, digits, '-' or '_'".into());
        }
        if !valid_id(server_id.as_str()) {
            return Err("invalid stable server identity for client state".into());
        }
        let root = compi_protocol::paths::data_dir()?
            .join("client-state-v1")
            .join(instance_directory(instance));
        // Hex encoding is lossless and separator-free, including on case-insensitive filesystems.
        // Chunk long identities so no path component exceeds native filename limits.
        let mut root = root;
        for chunk in server_id.as_str().as_bytes().chunks(48) {
            let mut name = String::from("server-");
            use std::fmt::Write as _;
            for byte in chunk {
                write!(&mut name, "{byte:02x}")?;
            }
            root.push(name);
        }
        Ok(root)
    }

    fn claim_in(root: &Path, defaults: &ClientState) -> Result<Self> {
        fs::create_dir_all(root)?;
        let registry = open_lock(&root.join("registry.lock"))?;
        match registry.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Another window is allocating its state; retry opening the window.",
                )
                .into());
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let mut ordinals = vec![0];
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Some(ordinal) = name
                .strip_prefix("aux-")
                .and_then(|name| name.strip_suffix(".lock"))
                .and_then(|name| name.parse::<u64>().ok())
                && ordinal > 0
                && name == format!("aux-{ordinal:020}.lock")
            {
                ordinals.push(ordinal);
            }
        }
        ordinals.sort_unstable();
        ordinals.dedup();
        let next = ordinals
            .last()
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("client slot ordinal exhausted")?;
        for ordinal in ordinals.into_iter().chain(std::iter::once(next)) {
            let id = if ordinal == 0 {
                "primary".to_owned()
            } else {
                format!("aux-{ordinal:020}")
            };
            let lock = open_lock(&root.join(format!("{id}.lock")))?;
            match lock.try_lock() {
                Ok(()) => {
                    let mut slot = Self {
                        state: defaults.clone(),
                        diagnostics: Vec::new(),
                        path: root.join(format!("{id}.json")),
                        id,
                        _lock: lock,
                        persisted: None,
                        last_save_failed: false,
                    };
                    slot.state.version = CLIENT_STATE_VERSION;
                    slot.state.sanitize(defaults)?;
                    slot.load(defaults)?;
                    // Retain ownership and a usable live view on save failure, with an explicit diagnostic.
                    if slot.persisted.is_none() {
                        let _ = slot.save();
                    }
                    return Ok(slot);
                }
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Err("could not claim an exclusive client state slot".into())
    }

    /// Update recovery claims the previous slot, never a first-free replacement.
    /// A future schema or missing state is an error, not permission to reset it.
    pub fn claim_exact(
        instance: Option<&str>,
        server_id: &ServerId,
        defaults: &ClientState,
        id: &str,
    ) -> Result<Self> {
        let root = Self::root(instance, server_id)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match Self::claim_exact_in(&root, defaults, id) {
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }

    fn claim_exact_in(root: &Path, defaults: &ClientState, id: &str) -> Result<Self> {
        if !valid_slot_id(id) {
            return Err("invalid exact client state slot".into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join(format!("{id}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "The previous window still owns this state slot; retry update recovery.",
                )
                .into());
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let path = root.join(format!("{id}.json"));
        let file = File::open(&path)?;
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err("client state exceeds one MiB".into());
        }
        let mut state: ClientState = serde_json::from_slice(&bytes)?;
        // Strict restore does not quarantine or rewrite incompatible durable data.
        let changed = state.sanitize(defaults)?;
        Ok(Self {
            persisted: (!changed).then(|| state.clone()),
            state,
            diagnostics: Vec::new(),
            id: id.to_owned(),
            path,
            _lock: lock,
            last_save_failed: false,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_unsaved(&self) -> bool {
        self.last_save_failed || self.persisted.as_ref() != Some(&self.state)
    }

    fn load(&mut self, defaults: &ClientState) -> Result<()> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
        let parsed = (|| -> Result<ClientState> {
            if bytes.len() as u64 > MAX_STATE_BYTES {
                return Err("client state exceeds one MiB".into());
            }
            let state: ClientState = serde_json::from_slice(&bytes)?;
            Ok(state)
        })();
        let parsed = parsed.and_then(|mut state| {
            let changed = state.sanitize(defaults)?;
            Ok((state, changed))
        });
        match parsed {
            Ok((state, changed)) => {
                if changed {
                    self.diagnostics.push(
                        "Corrected invalid client-state presentation or navigation values."
                            .to_owned(),
                    );
                }
                if !changed {
                    self.persisted = Some(state.clone());
                }
                self.state = state;
            }
            Err(error) => {
                let quarantine = quarantine(&self.path)?;
                self.diagnostics.push(format!("Recovered malformed client state: {error}. Preserved it at {}; configured defaults restored.", quarantine.display()));
            }
        }
        Ok(())
    }

    /// Errors never roll back live presentation or alter server mutation results.
    /// Keep invocation-only overrides and unaccepted previews outside `state`.
    pub fn save(&mut self) -> Result<()> {
        let result = self.save_inner();
        match result {
            Ok(()) => {
                self.persisted = Some(self.state.clone());
                self.last_save_failed = false;
                Ok(())
            }
            Err(error) => {
                self.last_save_failed = true;
                let message = format!("Window state is unsaved: {error}");
                if self.diagnostics.last() != Some(&message) {
                    if self.diagnostics.len() >= 32 {
                        self.diagnostics.remove(0);
                    }
                    self.diagnostics.push(message);
                }
                Err(error)
            }
        }
    }

    fn save_inner(&self) -> Result<()> {
        let state = &self.state;
        let geometry_valid = state.geometry.as_ref().is_none_or(|geometry| {
            (-65_536.0..=65_536.0).contains(&geometry.x)
                && (-65_536.0..=65_536.0).contains(&geometry.y)
                && (320.0..=32_768.0).contains(&geometry.width)
                && (200.0..=32_768.0).contains(&geometry.height)
        });
        if state.version != CLIENT_STATE_VERSION
            || !geometry_valid
            || !(MIN_SIDEBAR_WIDTH..=MAX_SIDEBAR_WIDTH).contains(&state.sidebar_width)
            || !state.files_tree_width.is_none_or(valid_files_tree_width)
            || !(0.5..=3.0).contains(&state.font_zoom)
            || !state.appearance.valid()
            || state.focused_panes.len() > MAX_REFERENCES
            || state.hidden_tabs.len() > MAX_REFERENCES
            || state.pinned_tabs.len() > MAX_REFERENCES
            || state.viewports.len() > MAX_REFERENCES
            || state.folded_projects.len() > MAX_REFERENCES
            || state.floating.len() > MAX_FLOATING
            || state.floating.iter().any(|float| {
                !valid_id(float.pane_id.as_str()) || float.rect.sanitized() != float.rect
            })
            || state
                .selected_session
                .as_ref()
                .is_some_and(|id| !valid_id(id.as_str()))
            || state
                .selected_tabs
                .iter()
                .any(|(key, id)| !valid_id(key) || !valid_id(id.as_str()))
            || state
                .focused_panes
                .iter()
                .any(|(key, id)| !valid_id(key) || !valid_id(id.as_str()))
            || state.hidden_tabs.iter().any(|id| !valid_id(id.as_str()))
            || state.pinned_tabs.iter().any(|id| !valid_id(id.as_str()))
            || state
                .viewports
                .iter()
                .any(|(id, viewport)| !viewport.valid(id))
        {
            return Err("client state contains invalid presentation or navigation values".into());
        }
        let bytes = serde_json::to_vec_pretty(&self.state)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err("client state exceeds one MiB".into());
        }
        let temporary = self.path.with_extension("json.tmp");
        // An exclusively held slot permits deterministic recovery of its stale temporary file.
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| -> Result<()> {
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            replace_file(&temporary, &self.path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

pub fn valid_slot_id(id: &str) -> bool {
    id == "primary"
        || id.strip_prefix("aux-").is_some_and(|digits| {
            digits.len() == 20
                && digits.bytes().all(|byte| byte.is_ascii_digit())
                && digits.parse::<u64>().is_ok_and(|ordinal| ordinal > 0)
        })
}

fn open_lock(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

fn quarantine(path: &Path) -> Result<PathBuf> {
    for ordinal in 0..10_000 {
        let destination = path.with_extension(format!("corrupt-{ordinal}.json"));
        if !destination.try_exists()? {
            fs::rename(path, &destination)?;
            #[cfg(unix)]
            if let Some(parent) = path.parent() {
                File::open(parent)?.sync_all()?;
            }
            return Ok(destination);
        }
    }
    Err("could not allocate a quarantine file for malformed client state".into())
}

#[cfg(unix)]
pub(crate) fn replace_file(temporary: &Path, destination: &Path) -> Result<()> {
    fs::rename(temporary, destination)?;
    if let Some(parent) = destination.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn replace_file(temporary: &Path, destination: &Path) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::{ServerGeneration, SurfaceId};
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
    };

    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            Self(std::env::temp_dir().join(format!(
                    "compi-client-state-{}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                )))
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn workspace() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            server_id: ServerId::from("server"),
            server_generation: ServerGeneration::from("generation"),
            revision: 1,
            initialized: true,
            surfaces: Vec::new(),
            recovery_message: None,
            sessions: ["one", "two", "three"]
                .into_iter()
                .map(|session| WorkspaceSession {
                    id: SessionId::from(session),
                    label: session.to_owned(),
                    tabs: ["a", "b", "c"]
                        .into_iter()
                        .map(|tab| {
                            let id = format!("{session}-{tab}");
                            WorkspaceTab {
                                id: TabId::from(id.clone()),
                                label: id.clone(),
                                layout: LayoutNode::terminal(
                                    PaneId::from(format!("{id}-pane")),
                                    SurfaceId::from(format!("{id}-surface")),
                                ),
                                previous_layout: None,
                                merge: None,
                                group: None,
                                project: None,
                            }
                        })
                        .collect(),
                    groups: Vec::new(),
                })
                .collect(),
        }
    }

    /// Puts `tabs` of session one in group `g`, folded or not.
    fn group_tabs(workspace: &mut WorkspaceSnapshot, tabs: &[&str], folded: bool) {
        let session = &mut workspace.sessions[0];
        session.groups = vec![compi_protocol::TabGroup {
            id: compi_protocol::TabGroupId::from("g"),
            name: "Group".into(),
            color: compi_protocol::TabGroupColor::Blue,
            folded,
        }];
        for tab in &mut session.tabs {
            tab.group = tabs
                .contains(&tab.id.as_str())
                .then(|| compi_protocol::TabGroupId::from("g"));
        }
    }

    #[test]
    fn a_selected_tab_folding_away_selects_the_nearest_shown_tab_right_then_left() {
        let selected = |state: &ClientState, workspace: &WorkspaceSnapshot| {
            state.selected_tab(workspace).unwrap().id.to_string()
        };
        let fold = |tabs: &[&str], select: &str| {
            let mut previous = workspace();
            group_tabs(&mut previous, tabs, false);
            let mut state = ClientState::default();
            state.reconcile(None, &previous);
            assert!(state.select_tab(&previous, &TabId::from(select)));
            let mut folded = previous.clone();
            folded.sessions[0].groups[0].folded = true;
            state.reconcile(Some(&previous), &folded);
            selected(&state, &folded)
        };
        assert_eq!(fold(&["one-b"], "one-b"), "one-c");
        assert_eq!(fold(&["one-b", "one-c"], "one-c"), "one-a");
        // Nothing left to show: the selection stays.
        assert_eq!(fold(&["one-a", "one-b", "one-c"], "one-b"), "one-b");
        // A hidden tab is not shown either.
        let mut previous = workspace();
        group_tabs(&mut previous, &["one-a"], false);
        let mut state = ClientState::default();
        state.reconcile(None, &previous);
        assert!(state.hide_tab(&previous, &TabId::from("one-b")));
        assert!(state.select_tab(&previous, &TabId::from("one-a")));
        let mut folded = previous.clone();
        folded.sessions[0].groups[0].folded = true;
        state.reconcile(Some(&previous), &folded);
        assert_eq!(selected(&state, &folded), "one-c");
    }

    #[test]
    fn a_tab_selected_inside_a_folded_group_keeps_its_selection_while_it_unfolds() {
        let mut workspace = workspace();
        group_tabs(&mut workspace, &["one-b"], true);
        let mut state = ClientState::default();
        state.reconcile(None, &workspace);
        assert!(state.select_tab(&workspace, &TabId::from("one-b")));
        // A snapshot from elsewhere arrives before the unfolding one.
        let previous = workspace.clone();
        workspace.revision += 1;
        state.reconcile(Some(&previous), &workspace);
        assert_eq!(state.selected_tab(&workspace).unwrap().id.as_str(), "one-b");
        assert_eq!(
            state
                .shown_tabs(&workspace.sessions[0])
                .map(|tab| tab.id.as_str())
                .collect::<Vec<_>>(),
            ["one-a", "one-c"]
        );
    }

    #[test]
    fn legacy_materialized_theme_migrates_to_inherited_global_appearance() {
        let mut state: ClientState = serde_json::from_value(serde_json::json!({
            "version": 1,
            "geometry": null,
            "sidebar_width": 280.0,
            "font_zoom": 1.0,
            "theme": "warm-carbon",
            "selected_session": null,
            "selected_tabs": {},
            "focused_panes": {},
            "hidden_tabs": [],
            "viewports": {}
        }))
        .unwrap();
        assert!(state.sanitize(&ClientState::default()).unwrap());
        assert_eq!(state.version, CLIENT_STATE_VERSION);
        assert_eq!(state.appearance, WindowAppearanceOverrides::default());

        state.appearance.terminal_opacity = Some(f32::NAN);
        assert!(state.sanitize(&ClientState::default()).unwrap());
        assert_eq!(state.appearance.terminal_opacity, None);
    }

    #[test]
    fn legacy_overrides_migrate_both_axes_without_changing_navigation_or_geometry() {
        let mut original = ClientState {
            geometry: Some(WindowGeometry {
                x: 45.0,
                y: 60.0,
                width: 1100.0,
                height: 760.0,
                maximized: false,
            }),
            selected_session: Some(SessionId::from("one")),
            ..ClientState::default()
        };
        original
            .selected_tabs
            .insert("one".to_owned(), TabId::from("one-b"));
        original.appearance.theme = Some(ThemeId::parse("user-uninstalled").unwrap());
        original.appearance.terminal_opacity = Some(0.55);
        original.appearance.background_effect = Some(BackgroundEffect::Clear);
        for version in [2, 3] {
            let mut stored = serde_json::to_value(&original).unwrap();
            stored["version"] = serde_json::json!(version);
            stored["appearance"]
                .as_object_mut()
                .unwrap()
                .remove("terminal_theme");
            let mut migrated: ClientState = serde_json::from_value(stored).unwrap();
            assert!(migrated.sanitize(&ClientState::default()).unwrap());
            assert_eq!(migrated.version, CLIENT_STATE_VERSION);
            assert_eq!(migrated.appearance.theme, original.appearance.theme);
            assert_eq!(
                migrated.appearance.terminal_theme,
                original.appearance.theme
            );
            assert_eq!(migrated.appearance.terminal_opacity, Some(0.55));
            assert_eq!(
                migrated.appearance.background_effect,
                Some(BackgroundEffect::Clear)
            );
            assert_eq!(migrated.geometry, original.geometry);
            assert_eq!(migrated.selected_session, original.selected_session);
            assert_eq!(migrated.selected_tabs, original.selected_tabs);

            let mut inherited = serde_json::to_value(&original).unwrap();
            inherited["version"] = serde_json::json!(version);
            inherited["appearance"]
                .as_object_mut()
                .unwrap()
                .remove("theme");
            let mut inherited: ClientState = serde_json::from_value(inherited).unwrap();
            inherited.sanitize(&ClientState::default()).unwrap();
            assert_eq!(inherited.appearance.theme, None);
            assert_eq!(inherited.appearance.terminal_theme, None);
        }
    }

    #[test]
    fn version_four_migration_preserves_independent_inheritance_and_opaque_material() {
        for (application, terminal) in [
            (Some("nord"), None),
            (None, Some("dracula")),
            (Some("nord"), Some("dracula")),
            (None, None),
        ] {
            let original = ClientState {
                version: 4,
                appearance: WindowAppearanceOverrides {
                    theme: application.and_then(ThemeId::parse),
                    terminal_theme: terminal.and_then(ThemeId::parse),
                    terminal_opacity: Some(0.43),
                    background_effect: Some(BackgroundEffect::Opaque),
                    ..WindowAppearanceOverrides::default()
                },
                ..ClientState::default()
            };
            let mut migrated: ClientState =
                serde_json::from_value(serde_json::to_value(&original).unwrap()).unwrap();
            migrated.sanitize(&ClientState::default()).unwrap();
            assert_eq!(migrated.appearance.theme, original.appearance.theme);
            assert_eq!(
                migrated.appearance.terminal_theme,
                original.appearance.terminal_theme
            );
            assert_eq!(
                migrated.appearance.terminal_theme_override,
                (application.is_some() || terminal.is_some()).then_some(true),
            );
            assert_eq!(migrated.appearance.transparent_background, Some(false));
            assert_eq!(
                migrated.appearance.background_effect,
                Some(BackgroundEffect::Clear)
            );
            assert_eq!(migrated.appearance.terminal_opacity, Some(0.43));
            let mut restarted: ClientState =
                serde_json::from_value(serde_json::to_value(&migrated).unwrap()).unwrap();
            assert!(!restarted.sanitize(&ClientState::default()).unwrap());
            assert_eq!(restarted, migrated);
        }
    }

    #[test]
    fn independent_overrides_and_uninstalled_ids_survive_state_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        slot.state.selected_session = Some(SessionId::from("two"));
        slot.state
            .selected_tabs
            .insert("two".to_owned(), TabId::from("two-c"));
        slot.state.font_zoom = 1.25;
        let path = slot.path.clone();
        let combinations = [
            (Some("user-uninstalled"), None),
            (None, Some("user-uninstalled")),
            (Some("warm-carbon"), Some("nord")),
        ];
        for (application, terminal) in combinations {
            slot.state.appearance.theme = application.and_then(ThemeId::parse);
            slot.state.appearance.terminal_theme = terminal.and_then(ThemeId::parse);
            let expected = slot.state.clone();
            slot.save().unwrap();
            drop(slot);
            slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
            assert_eq!(slot.path, path);
            assert_eq!(slot.state, expected);
            assert!(slot.diagnostics.is_empty());
        }

        let mut stored = serde_json::to_value(&slot.state).unwrap();
        stored["appearance"]["terminal_theme"] = serde_json::Value::Null;
        let mut explicit_inheritance: ClientState = serde_json::from_value(stored).unwrap();
        assert!(
            !explicit_inheritance
                .sanitize(&ClientState::default())
                .unwrap()
        );
        assert_eq!(explicit_inheritance.appearance.terminal_theme, None);
        assert_eq!(
            explicit_inheritance.appearance.theme.as_ref().unwrap().id(),
            "warm-carbon"
        );
    }

    #[test]
    fn legacy_state_without_project_history_loads_and_history_survives_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let path = slot.path.clone();
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("project_history");
        drop(slot);
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert!(slot.state.project_history.search("").is_empty());
        assert!(slot.state.project_history.record("/mnt/c/code/compi"));
        assert!(slot.state.project_history.record("/home/user/project"));
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(
            slot.state.project_history.search("code"),
            ["/mnt/c/code/compi"]
        );
        assert_eq!(
            slot.state.project_history.search(""),
            ["/home/user/project", "/mnt/c/code/compi"]
        );
    }

    #[test]
    fn registry_contention_is_retryable_without_an_unlocked_writer() {
        let directory = Directory::new();
        fs::create_dir_all(&directory.0).unwrap();
        let registry = open_lock(&directory.0.join("registry.lock")).unwrap();
        registry.lock().unwrap();
        let result = StateSlot::claim_in(&directory.0, &ClientState::default());
        let error = result
            .err()
            .expect("a held registry must prevent allocation");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(!directory.0.join("primary.json").exists());
        drop(registry);
        assert_eq!(
            StateSlot::claim_in(&directory.0, &ClientState::default())
                .unwrap()
                .id(),
            "primary"
        );
    }

    #[test]
    fn concurrent_claims_are_exclusive_and_reuse_oldest_free_slot() {
        let directory = Directory::new();
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let root = directory.0.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match StateSlot::claim_in(&root, &ClientState::default()) {
                            Ok(slot) => break slot,
                            Err(error)
                                if error.downcast_ref::<std::io::Error>().is_some_and(
                                    |error| error.kind() == std::io::ErrorKind::WouldBlock,
                                ) =>
                            {
                                assert!(
                                    std::time::Instant::now() < deadline,
                                    "registry allocation never completed"
                                );
                                std::thread::yield_now();
                            }
                            Err(error) => panic!("slot allocation failed: {error}"),
                        }
                    }
                })
            })
            .collect();
        let mut slots: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        let ids: HashSet<_> = slots.iter().map(|slot| slot.id().to_owned()).collect();
        assert_eq!(ids.len(), 8);
        assert!(ids.contains("primary"));
        let index = slots
            .iter()
            .position(|slot| slot.id() == "aux-00000000000000000002")
            .unwrap();
        let mut released = slots.swap_remove(index);
        released.state.font_zoom = 1.25;
        released.save().unwrap();
        drop(released);
        let reclaimed = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(reclaimed.id(), "aux-00000000000000000002");
        assert_eq!(reclaimed.state.font_zoom, 1.25);
        drop(reclaimed);
        let primary = slots
            .iter()
            .position(|slot| slot.id() == "primary")
            .unwrap();
        drop(slots.swap_remove(primary));
        assert_eq!(
            StateSlot::claim_in(&directory.0, &ClientState::default())
                .unwrap()
                .id(),
            "primary"
        );
    }

    #[test]
    fn malformed_state_is_preserved_and_failed_save_keeps_live_state() {
        let directory = Directory::new();
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let path = slot.path.clone();
        drop(slot);
        fs::write(&path, b"{broken").unwrap();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(
            fs::read(path.with_extension("corrupt-0.json")).unwrap(),
            b"{broken"
        );
        let saved = fs::read(&path).unwrap();
        fs::create_dir(path.with_extension("json.tmp")).unwrap();
        slot.state.font_zoom = 1.5;
        assert!(slot.save().is_err());
        assert!(slot.is_unsaved());
        assert_eq!(slot.state.font_zoom, 1.5);
        assert_eq!(fs::read(&path).unwrap(), saved);
        fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        slot.save().unwrap();
        assert!(!slot.is_unsaved());
    }

    #[test]
    fn viewport_anchors_follow_surface_membership_not_connection_generation() {
        let mut workspace = workspace();
        let viewport = SavedViewport {
            identity: TerminalIdentity {
                server_id: workspace.server_id.clone(),
                server_generation: workspace.server_generation.clone(),
                surface_id: SurfaceId::from("one-a-surface"),
                process_lifetime_id: compi_protocol::ProcessLifetimeId::from("lifetime"),
            },
            cols: 80,
            rows: 24,
            scroll_offset: 10,
            selection: Some([[1, 2], [3, 4]]),
            fingerprint: [42; 32],
            sequence: Some(7),
        };
        workspace.surfaces.push(compi_protocol::SurfaceInfo {
            id: viewport.identity.surface_id.clone(),
            process_lifetime_id: viewport.identity.process_lifetime_id.clone(),
            status: compi_protocol::SurfaceStatus::Running,
            attached: false,
            cols: 80,
            rows: 24,
            created_at_ms: 0,
            exit_code: None,
            error: None,
            launch: compi_protocol::LaunchRequest {
                working_directory: None,
                profile: None,
            },
            working_directory: None,
            distribution: None,
        });
        let mut source = ClientState::default();
        source
            .viewports
            .insert("one-a-surface".to_owned(), viewport.clone());
        let mut unrelated = viewport.clone();
        unrelated.identity.surface_id = SurfaceId::from("two-a-surface");
        source
            .viewports
            .insert("two-a-surface".to_owned(), unrelated);
        let mut destination = ClientState::default();
        destination.initialize_transfer(&workspace, &[TabId::from("one-a")], &source);
        assert!(destination.viewports.contains_key("one-a-surface"));
        assert!(!destination.viewports.contains_key("two-a-surface"));
        let previous = workspace.clone();
        workspace.server_generation = ServerGeneration::from("next-connection-generation");
        destination.reconcile(Some(&previous), &workspace);
        assert_eq!(destination.viewports.get("one-a-surface"), Some(&viewport));
        let previous = workspace.clone();
        workspace.surfaces.clear();
        workspace.sessions[0].tabs.remove(0);
        destination.reconcile(Some(&previous), &workspace);
        assert!(!destination.viewports.contains_key("one-a-surface"));
        source.reset(&ClientState::default());
        assert!(source.viewports.is_empty());
    }

    #[test]
    fn navigation_falls_forward_then_backward_and_preserves_other_sessions() {
        let mut workspace = workspace();
        let mut state = ClientState::default();
        state.reconcile(None, &workspace);
        state.select_tab(&workspace, &TabId::from("one-b"));
        state.select_tab(&workspace, &TabId::from("two-b"));
        state.select_session(&workspace, &SessionId::from("one"));
        assert_eq!(state.selected_tab(&workspace).unwrap().id.as_str(), "one-b");
        state.hide_tab(&workspace, &TabId::from("one-b"));
        assert_eq!(state.selected_tab(&workspace).unwrap().id.as_str(), "one-c");
        let previous = workspace.clone();
        workspace.sessions[0].tabs.pop();
        workspace.server_generation = ServerGeneration::from("restarted");
        state.reconcile(Some(&previous), &workspace);
        assert_eq!(state.selected_tab(&workspace).unwrap().id.as_str(), "one-a");
        assert!(state.hidden_tabs.contains(&TabId::from("one-b")));
        state.select_session(&workspace, &SessionId::from("two"));
        assert_eq!(state.selected_tab(&workspace).unwrap().id.as_str(), "two-b");
        let previous = workspace.clone();
        workspace.sessions.remove(1);
        state.reconcile(Some(&previous), &workspace);
        assert_eq!(
            state.selected_session(&workspace).unwrap().id.as_str(),
            "three"
        );
        assert!(!state.selected_tabs.contains_key("two"));
    }

    #[test]
    fn all_hidden_is_empty_and_transfer_is_local_and_keeps_valid_focus() {
        let mut workspace = workspace();
        workspace.sessions[0].tabs[0].layout = LayoutNode::Split {
            axis: compi_protocol::SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(workspace.sessions[0].tabs[0].layout.clone()),
            second: Box::new(LayoutNode::terminal(
                PaneId::from("second-pane"),
                SurfaceId::from("second-surface"),
            )),
        };
        let mut source = ClientState::default();
        source.select_tab(&workspace, &TabId::from("one-a"));
        assert!(source.focus_pane(&workspace, &PaneId::from("second-pane")));
        let mut destination = ClientState::default();
        assert!(destination.initialize_transfer(&workspace, &[TabId::from("one-a")], &source));
        assert_eq!(
            destination.focused_pane(&workspace).unwrap().as_str(),
            "second-pane"
        );
        assert!(source.hidden_tabs.is_empty());
        destination.hide_tab(&workspace, &TabId::from("one-a"));
        assert!(destination.selected_tab(&workspace).is_none());
        assert!(destination.restore_tab(&workspace, &TabId::from("one-a")));
        let previous = workspace.clone();
        workspace.sessions[0].tabs[0].layout = LayoutNode::terminal(
            PaneId::from("replacement"),
            SurfaceId::from("replacement-surface"),
        );
        destination.reconcile(Some(&previous), &workspace);
        assert_eq!(
            destination.focused_pane(&workspace).unwrap().as_str(),
            "replacement"
        );
        assert!(destination.hidden_tabs.contains(&TabId::from("two-a")));
    }

    #[test]
    fn floating_owns_keyboard_across_tabs_follows_moves_and_ends_with_pane_or_hide() {
        let mut workspace = workspace();
        workspace.sessions[0].tabs[0].layout = LayoutNode::Split {
            axis: compi_protocol::SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(LayoutNode::terminal(
                PaneId::from("one-a-pane"),
                SurfaceId::from("one-a-pane-surface"),
            )),
            second: Box::new(LayoutNode::terminal(
                PaneId::from("agent"),
                SurfaceId::from("agent-surface"),
            )),
        };
        let agent = PaneId::from("agent");
        let mut state = ClientState::default();
        state.reconcile(None, &workspace);
        assert!(state.focus_pane(&workspace, &agent));
        assert!(state.float_pane(&workspace, &agent));
        assert_eq!(state.focused_pane(&workspace), Some(&agent));
        // The source tab's tiles exclude the float.
        assert_eq!(
            state.tiled_focus(&workspace).unwrap().as_str(),
            "one-a-pane"
        );
        // Working elsewhere keeps the float and its keyboard ownership.
        assert!(state.select_tab(&workspace, &TabId::from("two-b")));
        assert_eq!(state.focused_pane(&workspace), Some(&agent));
        assert!(state.focus_pane(&workspace, &PaneId::from("two-b-pane")));
        assert_eq!(
            state.focused_pane(&workspace).unwrap().as_str(),
            "two-b-pane"
        );
        assert!(state.focus_pane(&workspace, &agent));
        assert_eq!(state.focused_pane(&workspace), Some(&agent));

        // Another client moves the pane to a new tab: the float follows it.
        let previous = workspace.clone();
        workspace.sessions[0].tabs[0].layout = LayoutNode::terminal(
            PaneId::from("one-a-pane"),
            SurfaceId::from("one-a-pane-surface"),
        );
        workspace.sessions[0].tabs.push(WorkspaceTab {
            id: TabId::from("moved"),
            label: "moved".into(),
            layout: LayoutNode::terminal(agent.clone(), SurfaceId::from("agent-surface")),
            previous_layout: None,
            merge: None,
            group: None,
            project: None,
        });
        state.reconcile(Some(&previous), &workspace);
        assert_eq!(state.focused_pane(&workspace), Some(&agent));

        // Docking returns the keyboard to the tiles of the selected tab.
        assert!(state.dock_pane(&workspace, &agent));
        assert!(state.floating.is_empty());
        assert_eq!(
            state.focused_pane(&workspace).unwrap().as_str(),
            "two-b-pane"
        );

        // Hiding the pane's tab ends its float; so does removing the pane.
        assert!(state.float_pane(&workspace, &agent));
        state.hide_tab(&workspace, &TabId::from("moved"));
        assert!(state.floating.is_empty() && !state.floating_focused);
        assert!(state.restore_tab(&workspace, &TabId::from("moved")));
        assert!(state.float_pane(&workspace, &agent));
        let previous = workspace.clone();
        workspace.sessions[0].tabs.pop();
        state.reconcile(Some(&previous), &workspace);
        assert!(state.floating.is_empty());
        // The removed tab's neighbor is selected and its tile owns the keyboard.
        assert_eq!(
            state.focused_pane(&workspace).unwrap().as_str(),
            "one-c-pane"
        );
    }

    #[test]
    fn floating_state_is_additive_and_sanitized() {
        let legacy: ClientState = serde_json::from_value(
            serde_json::to_value(ClientState::default())
                .map(|mut value| {
                    value.as_object_mut().unwrap().remove("floating_focused");
                    value
                })
                .unwrap(),
        )
        .unwrap();
        assert!(legacy.floating.is_empty() && !legacy.floating_focused);
        let mut state = ClientState {
            floating: (0..MAX_FLOATING + 2)
                .map(|index| FloatingPane {
                    pane_id: PaneId::from(format!("pane-{index}")),
                    rect: FloatRect {
                        x: 0.9,
                        y: f32::NAN,
                        width: 2.0,
                        height: 0.5,
                    },
                })
                .chain(std::iter::once(FloatingPane {
                    pane_id: PaneId::from("pane-0"),
                    rect: FloatRect::DEFAULT,
                }))
                .collect(),
            floating_focused: true,
            ..ClientState::default()
        };
        assert!(state.sanitize(&ClientState::default()).unwrap());
        assert_eq!(state.floating.len(), MAX_FLOATING);
        // The front-most floats survive truncation; duplicates keep their first entry.
        assert_eq!(
            state.floating.last().unwrap().pane_id.as_str(),
            format!("pane-{}", MAX_FLOATING + 1)
        );
        assert!(
            state
                .floating
                .iter()
                .all(|float| float.rect == FloatRect::DEFAULT)
        );
        assert!(!state.sanitize(&ClientState::default()).unwrap());
    }

    #[test]
    fn monitor_columns_are_additive_survive_restart_and_follow_a_torn_off_tab() {
        use crate::monitor::Column;
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&slot.path).unwrap()).unwrap();
        assert!(stored.get("monitor_columns").is_none());
        slot.state.monitor_columns.set_hidden(Column::User, true);
        slot.state
            .monitor_columns
            .move_before(Column::Pid, Some(Column::Cpu));
        slot.state.monitor_columns.set_width(Column::Memory, 120.0);
        let expected = slot.state.clone();
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state, expected);
        assert!(slot.diagnostics.is_empty());
        let workspace = workspace();
        let tab = workspace.sessions[0].tabs[0].id.clone();
        let mut torn = ClientState::default();
        assert!(torn.initialize_transfer(&workspace, std::slice::from_ref(&tab), &slot.state));
        assert_eq!(torn.monitor_columns, expected.monitor_columns);
    }

    #[test]
    fn files_tree_width_is_additive_bounded_and_follows_a_torn_off_tab() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&slot.path).unwrap()).unwrap();
        assert!(stored.get("files_tree_width").is_none());
        slot.state.files_tree_width = Some(320.0);
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state.files_tree_width, Some(320.0));
        let workspace = workspace();
        let tab = workspace.sessions[0].tabs[0].id.clone();
        let mut torn = ClientState::default();
        assert!(torn.initialize_transfer(&workspace, std::slice::from_ref(&tab), &slot.state));
        assert_eq!(torn.files_tree_width, Some(320.0));
        for width in [MIN_FILES_TREE_WIDTH - 1.0, f32::NAN, f32::INFINITY] {
            let mut state = ClientState {
                files_tree_width: Some(width),
                ..ClientState::default()
            };
            assert!(state.sanitize(&ClientState::default()).unwrap());
            assert_eq!(state.files_tree_width, None);
        }
    }

    #[test]
    fn read_files_are_remembered_per_file_bounded_and_survive_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let wsl = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        let host = ContentEnvironment::Host;
        slot.state.set_reads_file(&wsl, "/notes/a.md", true);
        assert!(slot.state.reads_file(&wsl, "/notes/a.md"));
        // The same path elsewhere is another file.
        assert!(!slot.state.reads_file(&host, "/notes/a.md"));
        slot.state.set_reads_file(&wsl, "/notes/a.md", false);
        assert!(!slot.state.reads_file(&wsl, "/notes/a.md"));
        for index in 0..=MAX_READ_FILES {
            slot.state
                .set_reads_file(&host, &format!("/n/{index}.md"), true);
        }
        // Reading the oldest again makes it the newest, so the next one is dropped.
        slot.state.set_reads_file(&host, "/n/1.md", true);
        slot.state.set_reads_file(&host, "/n/extra.md", true);
        assert_eq!(slot.state.read_files.len(), MAX_READ_FILES);
        assert!(!slot.state.reads_file(&host, "/n/0.md"));
        assert!(!slot.state.reads_file(&host, "/n/2.md"));
        assert!(slot.state.reads_file(&host, "/n/1.md"));
        assert!(slot.state.reads_file(&host, "/n/extra.md"));
        let expected = slot.state.clone();
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state, expected);
    }

    #[test]
    fn project_files_keep_the_latest_per_project_and_survive_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let project = |root: &str| Project {
            environment: ContentEnvironment::Host,
            root: root.into(),
        };
        let (compi, other) = (project("/work/compi"), project("/work/other"));
        slot.state.remember_project_file(&compi, "/work/compi/a.rs");
        slot.state.remember_project_file(&other, "/work/other/x.rs");
        slot.state.remember_project_file(&compi, "/work/compi/b.rs");
        // Opening a file again moves it to the front.
        slot.state.remember_project_file(&compi, "/work/compi/a.rs");
        assert_eq!(
            slot.state.recent_project_files(&compi),
            ["/work/compi/a.rs", "/work/compi/b.rs"]
        );
        assert_eq!(
            slot.state.recent_project_files(&other),
            ["/work/other/x.rs"]
        );
        assert!(
            slot.state
                .recent_project_files(&project("/work/none"))
                .is_empty()
        );
        for index in 0..=MAX_PROJECT_FILES {
            slot.state
                .remember_project_file(&compi, &format!("/work/compi/{index}.rs"));
        }
        assert_eq!(
            slot.state.recent_project_files(&compi).len(),
            MAX_PROJECT_FILES
        );
        for index in 0..=MAX_FILE_PROJECTS {
            slot.state
                .remember_project_file(&project(&format!("/p/{index}")), "/p/f.rs");
        }
        assert_eq!(slot.state.project_files.len(), MAX_FILE_PROJECTS);
        let expected = slot.state.clone();
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state, expected);
    }

    #[test]
    fn recent_addresses_keep_one_page_per_site_newest_first_and_survive_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        slot.state.remember_address("http://localhost:5173/");
        slot.state.remember_address("https://example.com/docs?q=1");
        // Another page of a site replaces its last one and moves to the front.
        slot.state.remember_address("http://LOCALHOST:5173/about");
        // Another port is another site; a file is its own.
        slot.state.remember_address("http://localhost:3000");
        slot.state.remember_address("file:///home/a/index.html");
        slot.state.remember_address("file:///home/a/other.html");
        assert_eq!(
            slot.state.recent_addresses,
            [
                "file:///home/a/other.html",
                "file:///home/a/index.html",
                "http://localhost:3000",
                "http://LOCALHOST:5173/about",
                "https://example.com/docs?q=1",
            ]
        );
        slot.state.remember_address("https://example.org");
        assert_eq!(slot.state.recent_addresses.len(), MAX_RECENT_ADDRESSES);
        assert_eq!(slot.state.recent_addresses[0], "https://example.org");
        assert!(
            !slot
                .state
                .recent_addresses
                .iter()
                .any(|url| url.starts_with("https://example.com"))
        );
        let expected = slot.state.clone();
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state, expected);
    }

    #[test]
    fn recent_commands_keep_the_last_run_first_and_survive_restart() {
        let directory = Directory::new();
        let mut slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        for id in ["new_tab", "quit", "git_push", "new_tab"] {
            slot.state.remember_command(id);
        }
        assert_eq!(slot.state.recent_commands, ["new_tab", "git_push", "quit"]);
        for index in 0..MAX_RECENT_COMMANDS {
            slot.state.remember_command(&format!("command_{index}"));
        }
        assert_eq!(slot.state.recent_commands.len(), MAX_RECENT_COMMANDS);
        assert!(!slot.state.recent_commands.iter().any(|id| id == "new_tab"));
        let expected = slot.state.clone();
        slot.save().unwrap();
        drop(slot);
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        assert_eq!(slot.state, expected);
    }

    #[test]
    fn exact_restore_cannot_steal_locked_slots_or_fall_back() {
        let directory = Directory::new();
        let primary = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let mut auxiliary = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        auxiliary.state.font_zoom = 1.75;
        auxiliary.save().unwrap();
        let id = auxiliary.id().to_owned();
        let occupied = StateSlot::claim_exact_in(&directory.0, &ClientState::default(), &id);
        assert!(
            occupied
                .err()
                .unwrap()
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
        );
        drop(auxiliary);
        let restored =
            StateSlot::claim_exact_in(&directory.0, &ClientState::default(), &id).unwrap();
        assert_eq!(restored.id(), id);
        assert_eq!(restored.state.font_zoom, 1.75);
        assert!(
            StateSlot::claim_exact_in(&directory.0, &ClientState::default(), primary.id()).is_err()
        );
        assert!(
            StateSlot::claim_exact_in(&directory.0, &ClientState::default(), "../primary").is_err()
        );
        assert!(
            StateSlot::claim_exact_in(
                &directory.0,
                &ClientState::default(),
                "aux-00000000000000000099"
            )
            .is_err()
        );
    }

    #[test]
    fn exact_restore_preserves_future_schema_for_rollback() {
        let directory = Directory::new();
        let slot = StateSlot::claim_in(&directory.0, &ClientState::default()).unwrap();
        let path = slot.path.clone();
        drop(slot);
        let state = ClientState {
            version: CLIENT_STATE_VERSION + 1,
            ..ClientState::default()
        };
        let original = serde_json::to_vec(&state).unwrap();
        fs::write(&path, &original).unwrap();
        assert!(
            StateSlot::claim_exact_in(&directory.0, &ClientState::default(), "primary").is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!path.with_extension("corrupt-0.json").exists());
    }
}
