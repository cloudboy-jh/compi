use super::*;
use crate::theme::FocusIndicator;
use gpui::{
    Anchor, AnyElement, AnyWindowHandle, ClickEvent, Div, Stateful, WindowBackgroundAppearance,
    WindowHandle,
};
use sha2::{Digest, Sha256};
pub(super) mod add_project;
pub(in crate::gui) mod arrangements;
pub(in crate::gui) mod branches;
pub(in crate::gui) mod browser;
pub(super) mod catalog;
mod changes;
pub(in crate::gui) mod chat;
pub(in crate::gui) mod content;
pub(in crate::gui) mod dialogs;
mod diff_view;
mod files;
mod focus;
mod git_gutter;
pub(super) mod media;
pub(in crate::gui) mod menus;
pub(in crate::gui) mod metadata;
pub(in crate::gui) mod monitor;
pub(in crate::gui) mod motion;
pub(in crate::gui) mod notifications;
pub(in crate::gui) mod palette;
pub(in crate::gui) mod pane_drag;
pub(in crate::gui) mod performance;
pub(in crate::gui) mod pick;
pub(in crate::gui) mod presentation;
pub(in crate::gui) mod program_status;
pub(in crate::gui) mod project_icon_picker;
pub(in crate::gui) mod project_settings;
pub(in crate::gui) mod prompt;
pub(in crate::gui) mod regions;
pub(in crate::gui) mod rem_scope;
pub(in crate::gui) mod remote;
pub(in crate::gui) mod review;
pub(in crate::gui) mod settings;
mod settings_preview;
pub(in crate::gui) mod sidebar;
pub(in crate::gui) mod tab_groups;
pub(super) mod tree;
mod tree_ui;
pub(in crate::gui) mod unsaved;
mod update_card;
pub(in crate::gui) mod views;
mod whats_new;
static PREPARED_HANDOFF: LazyLock<Mutex<Option<std::path::PathBuf>>> =
    LazyLock::new(|| Mutex::new(None));

pub(super) fn prepare_update_handoff(
    path: &std::path::Path,
    rollback_path: &std::path::Path,
    version: &str,
    cx: &mut App,
) -> crate::Result<()> {
    if PREPARED_HANDOFF
        .lock()
        .map_err(|_| "Update handoff lock unavailable")?
        .as_deref()
        .is_some_and(|prepared| prepared != path)
    {
        return Err("Another update attempt already owns this GUI host".into());
    }
    let mut windows = Vec::new();
    let mut connection_guards = Vec::new();
    let result = (|| -> crate::Result<()> {
        for handle in cx.windows() {
            if let Some(typed) = handle.downcast::<CompiApp>() {
                let saved = typed.update(cx, |this, window, _| -> crate::Result<_> {
                    if this.mutation_pending || this.daemon_restarting {
                        return Err("Wait for the current workspace change or daemon restart before installing".into());
                    }
                    this.remember_geometry(window);
                    this.flush_state();
                    if let Some(error) = this.state_save_error.lock().ok().and_then(|error| error.clone()) {
                        return Err(error.into());
                    }
                    let workspace = this.workspace.as_ref().ok_or("Cannot restore a window without an authoritative workspace")?;
                    this.update_quiesced.store(true, Ordering::Release);
                    let mut config = this.config.clone();
                    if !config.path.is_absolute() {
                        if config.path.as_os_str().is_empty() { return Err("Cannot retain an unavailable configuration path".into()); }
                        config.path = std::env::current_dir()?.join(&config.path);
                    }
                    Ok((crate::update_restore::RestoreWindow {
                        slot_id: this.slot_id.clone(), server_id: workspace.server_id.clone(),
                        target: this.target.clone(), config,
                    }, this.update_connection_guard.clone()))
                })??;
                windows.push(saved.0);
                connection_guards.push(saved.1);
            }
        }
        if windows.is_empty() {
            return Err("No Compi windows can be handed off".into());
        }
        let path = path.to_owned();
        let rollback_path = rollback_path.to_owned();
        let version = version.to_owned();
        *PREPARED_HANDOFF
            .lock()
            .map_err(|_| "Update handoff lock unavailable")? = Some(path.clone());
        thread::spawn(move || {
            let result = (|| -> crate::Result<()> {
                // Wait off-thread for any control-only reconnect already in flight.
                let _drained = connection_guards
                    .iter()
                    .map(|guard| {
                        guard
                            .lock()
                            .map_err(|_| "Update connection barrier unavailable")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let selected = PREPARED_HANDOFF
                    .lock()
                    .map_err(|_| "Update handoff lock unavailable")?;
                if selected.as_deref() != Some(path.as_path()) {
                    return Ok(());
                }
                for window in &mut windows {
                    window.config.updates = crate::config::load(
                        Some(&window.config.path),
                        crate::config::FontOverrides::default(),
                    )
                    .updates;
                }
                crate::update_restore::Handoff::create(
                    &rollback_path,
                    env!("CARGO_PKG_VERSION"),
                    windows.clone(),
                )?;
                crate::update_restore::Handoff::create(&path, &version, windows)
            })();
            if let Err(error) = result {
                eprintln!("Cannot save update handoff: {error}");
            }
        });
        Ok(())
    })();
    if result.is_err() {
        for handle in cx.windows() {
            if let Some(typed) = handle.downcast::<CompiApp>() {
                let _ = typed.update(cx, |this, _, _| {
                    this.update_quiesced.store(false, Ordering::Release)
                });
            }
        }
    }
    result
}

pub(super) fn release_for_update(path: &std::path::Path, cx: &mut App) -> crate::Result<()> {
    if PREPARED_HANDOFF
        .lock()
        .map_err(|_| "Update handoff lock unavailable")?
        .as_deref()
        != Some(path)
    {
        return Err("Update release does not match the prepared handoff".into());
    }
    // Close the windows, as closing the last one by hand does; the app quits when none is
    // left. Quitting with them still open here left the process stuck in its exit on
    // Windows, past the update helper's 60 s wait, so the update rolled back.
    for handle in cx.windows() {
        if let Some(typed) = handle.downcast::<CompiApp>() {
            typed.update(cx, |this, window, _| {
                this.update_quiesced.store(true, Ordering::Release);
                for view in &mut this.surface_views {
                    view.stop.store(true, Ordering::Release);
                    if let Some(transport) = view.transport.take() {
                        transport.close();
                    }
                }
                this.flush_state();
                window.remove_window();
            })?;
        }
    }
    Ok(())
}

pub(super) fn abort_update(path: &std::path::Path, cx: &mut App) -> crate::Result<()> {
    let mut prepared = PREPARED_HANDOFF
        .lock()
        .map_err(|_| "Update handoff lock unavailable")?;
    if prepared.as_deref() == Some(path) {
        *prepared = None;
        for handle in cx.windows() {
            if let Some(typed) = handle.downcast::<CompiApp>() {
                typed.update(cx, |this, _, cx| {
                    this.update_quiesced.store(false, Ordering::Release);
                    this.sync_visible_views();
                    cx.notify();
                })?;
            }
        }
    }
    Ok(())
}

/// A file or folder the system asked Compi to open (Explorer's Open with, Finder's
/// Open With): shown in the active local window, else the first one, which comes to
/// the front. A file opens in a Files tab of its own, a folder as a terminal tab there.
pub(super) fn open_from_system(path: String, cx: &mut App) -> crate::Result<()> {
    let local = |handle: &gpui::AnyWindowHandle, cx: &App| {
        handle
            .downcast::<CompiApp>()
            .filter(|typed| typed.read(cx).is_ok_and(|app| !app.target.is_remote()))
    };
    let target = cx
        .active_window()
        .and_then(|handle| local(&handle, cx))
        .or_else(|| cx.windows().iter().find_map(|handle| local(handle, cx)))
        .ok_or("No Compi window on this computer to open it in")?;
    target.update(cx, |this, window, cx| {
        this.pending_open = Some(path);
        this.open_pending();
        window.activate_window();
        cx.notify();
    })?;
    Ok(())
}

#[derive(Clone)]
pub(super) struct TransferSeed {
    /// The tabs the new window shows.
    tab_ids: Vec<TabId>,
    source_state: ClientState,
    display_appearance: AppearanceSettings,
    display_sidebar_width: f32,
    activate: bool,
}

fn inherited_appearance(
    config: &LoadedConfig,
    overrides: &WindowAppearanceOverrides,
) -> AppearanceSettings {
    let cli = config.provenance.theme == crate::config::ValueSource::CommandLine;
    AppearanceSettings {
        theme: if cli {
            config.appearance.theme.clone()
        } else {
            overrides
                .theme
                .clone()
                .unwrap_or_else(|| config.configured_appearance.theme.clone())
        },
        terminal_theme: if cli {
            config.appearance.terminal_theme.clone()
        } else {
            overrides
                .terminal_theme
                .clone()
                .unwrap_or_else(|| config.configured_appearance.terminal_theme.clone())
        },
        terminal_theme_override: !cli
            && overrides
                .terminal_theme_override
                .unwrap_or(config.configured_appearance.terminal_theme_override),
        transparent_background: overrides
            .transparent_background
            .unwrap_or(config.configured_appearance.transparent_background),
        terminal_opacity: overrides
            .terminal_opacity
            .unwrap_or(config.configured_appearance.terminal_opacity),
        background_effect: overrides
            .background_effect
            .unwrap_or(config.configured_appearance.background_effect),
        mode: if cli {
            config.appearance.mode
        } else {
            overrides.mode.or(config.configured_appearance.mode)
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppearanceField {
    TerminalOverride,
    Transparency,
    Effect,
}

fn commit_override<T: Clone + PartialEq>(
    slot: &mut Option<T>,
    previous: &T,
    next: &T,
    global: bool,
    forced: bool,
) {
    if forced || previous != next {
        *slot = if global { None } else { Some(next.clone()) };
    }
}

fn commit_appearance_overrides(
    overrides: &mut WindowAppearanceOverrides,
    previous: &AppearanceSettings,
    next: &AppearanceSettings,
    global: bool,
    colors_locked: bool,
    field: Option<AppearanceField>,
) {
    if !colors_locked {
        commit_override(
            &mut overrides.theme,
            &previous.theme,
            &next.theme,
            global,
            false,
        );
        commit_override(
            &mut overrides.terminal_theme,
            &previous.terminal_theme,
            &next.terminal_theme,
            global,
            false,
        );
        commit_override(
            &mut overrides.terminal_theme_override,
            &previous.terminal_theme_override,
            &next.terminal_theme_override,
            global,
            field == Some(AppearanceField::TerminalOverride),
        );
        // A mode picked here; the global defaults' pick clears this window's.
        if previous.mode != next.mode {
            overrides.mode = if global { None } else { next.mode };
        }
    }
    commit_override(
        &mut overrides.terminal_opacity,
        &previous.terminal_opacity,
        &next.terminal_opacity,
        global,
        false,
    );
    commit_override(
        &mut overrides.transparent_background,
        &previous.transparent_background,
        &next.transparent_background,
        global,
        field == Some(AppearanceField::Transparency),
    );
    commit_override(
        &mut overrides.background_effect,
        &previous.background_effect,
        &next.background_effect,
        global,
        field == Some(AppearanceField::Effect),
    );
}

fn material_opacity(transparent: bool, opacity: f32, native_available: bool) -> f32 {
    if transparent && native_available {
        opacity
    } else {
        1.0
    }
}

#[derive(Clone)]
pub(super) enum TextPurpose {
    CreateWorkspace,
    RenameWorkspace(SessionId),
    RenameTab(TabId),
    /// A chat's thread, by chat ID: its name shows wherever the thread does.
    RenameThread(String),
    SaveArrangement(TabId),
    /// A new group holding the tab; the name may be empty.
    NewTabGroup(TabId),
    /// A new group holding every picked tab; the name may be empty.
    NewTabGroupFor(Vec<TabId>),
    RenameTabGroup(compi_protocol::TabGroupId),
    /// The sidebar group's new name; empty leaves its projects ungrouped.
    RenameProjectGroup(String),
    /// A new sidebar group holding the project.
    NewProjectGroup(compi_protocol::Project),
}

impl TextPurpose {
    /// Group names may be empty: the group shows only its colour.
    pub(super) fn allows_empty(&self) -> bool {
        matches!(
            self,
            Self::NewTabGroup(_)
                | Self::NewTabGroupFor(_)
                | Self::RenameTabGroup(_)
                | Self::RenameProjectGroup(_)
        )
    }
}

#[derive(Clone)]
pub(super) enum Overlay {
    Palette,
    ImageInspector,
    Text {
        purpose: TextPurpose,
        title: &'static str,
    },
    Confirm {
        operation: WorkspaceMutation,
        title: String,
        /// The confirm button's label, naming what it does.
        action: &'static str,
        revision: u64,
    },
    /// Discard the work-tree changes of files in the repository `repo` that `pane_id`
    /// lists: `paths` go back to their index version, `untracked` are deleted. Cancel
    /// starts focused.
    ConfirmDiscard {
        pane_id: PaneId,
        repo: String,
        paths: Vec<String>,
        untracked: Vec<String>,
    },
    Workspaces,
    ConfirmDaemonRestart {
        details: String,
        revision: u64,
        consent: compi_protocol::LifecycleConsent,
    },
    /// Quit (or, `force`, Force quit) Monitor's process `(pid, start_time)` of `source`,
    /// named `name`; `in_terminal` when it runs in a Compi terminal. Cancel starts
    /// focused.
    ConfirmQuitProcess {
        source: compi_protocol::system_metrics::MonitorSource,
        pid: u32,
        start_time: u64,
        name: String,
        force: bool,
        in_terminal: bool,
    },
    Tabs {
        hidden_only: bool,
    },
    Windows,
    /// Add tab to group…: a new group or one to join.
    TabGroups {
        tab_id: TabId,
    },
    Diagnostics,
    /// First launch: what a new tab opens with, Chat first or Terminal first. Asked
    /// once; closing it keeps Terminal first.
    ChooseNewTab,
    /// Save / Don't save / Cancel before `then` drops these dirty editors; `saving`
    /// while Save waits for every save.
    Unsaved {
        files: Vec<unsaved::PromptFile>,
        then: unsaved::AfterUnsaved,
        saving: Option<std::rc::Rc<unsaved::SaveBatch>>,
    },
    /// Backed-up edits of files no pane has open.
    Recover {
        backups: Vec<unsaved::BackupEntry>,
    },
    AddProject,
    /// Choose project icon, from Settings → Projects.
    ProjectIcon(Box<project_icon_picker::IconPicker>),
    /// Remove `project` from Compi: forget what is set for it and its recent entry, and
    /// delete `threads` (its threads, as listed when asked). Cancel starts focused.
    ConfirmRemoveProject {
        project: compi_protocol::Project,
        threads: Vec<String>,
    },
    /// Force-remove a thread's Git worktree (and branch) after a dirty/unmerged check.
    ConfirmRemoveWorktree {
        chat: compi_protocol::chat::ChatContent,
        close: Option<WorkspaceMutation>,
        reason: String,
    },
}

/// The popup open on a control, at most one: a select's list, a menu or a popover
/// (see `controls`). The shell prompt's confirm popover keeps its own state, with its
/// plan, in `prompt::PromptSettingsState`. Menus at the pointer are kept apart, in
/// `context_menu` and `tab_menu` (see `menus`); opening one closes the popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Popup {
    /// Settings → Appearance → Fonts → Interface font.
    UiFont,
    /// Settings → Appearance → Fonts → Terminal font.
    TerminalFont,
    /// Settings → Notifications → Show notifications.
    NotificationDelivery,
    /// Settings → Notifications → Focused pane.
    NotificationFocusedPane,
    /// Settings → Notifications: the sound picker for one event.
    NotificationSound {
        finished: bool,
    },
    /// Settings → Agents → Approvals.
    ChatApproval,
    ChatEnter,
    ChatOpen,
    ChatWorktree,
    ChatAgent,
    /// Settings → General → New tabs.
    NewTab,
    /// Settings → General → Shell (Windows).
    Shell,
    TabBarVisibility,
    DevServer,
    Density,
    FocusIndicator,
    Spinner,
    AgentSide(compi_protocol::chat::ChatHarness),
    ProjectAgent,
    ProjectWorktree,
    ProjectEnvironment,
    /// The theme list's More menu.
    CatalogMenu,
    /// The Appearance controls under the sidebar's Appearance button.
    QuickAppearance,
}

pub(super) const MODAL_SCRIM_OPACITY: f32 = 0.72;

pub(super) fn overlay_viewport_size(window: &Window) -> (f32, f32) {
    let viewport = window.viewport_size();
    (f32::from(viewport.width), f32::from(viewport.height))
}

fn display_index_for_bounds(
    window_bounds: Bounds<Pixels>,
    displays: impl IntoIterator<Item = Bounds<Pixels>>,
) -> Option<usize> {
    let center = window_bounds.center();
    displays
        .into_iter()
        .position(|display_bounds| display_bounds.contains(&center))
}

#[cfg(windows)]
fn restore_native_window_geometry(
    window: &mut Window,
    geometry: &WindowGeometry,
    display_index: usize,
) {
    use windows::{
        Win32::{
            Foundation::{LPARAM, RECT},
            Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
            UI::{
                HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
                WindowsAndMessaging::{
                    GetWindowRect, SW_MAXIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOSIZE,
                    SWP_NOZORDER, SetWindowPos, ShowWindow,
                },
            },
        },
        core::BOOL,
    };

    unsafe extern "system" fn collect_monitor(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        monitors: LPARAM,
    ) -> BOOL {
        let monitors = unsafe { &mut *(monitors.0 as *mut Vec<HMONITOR>) };
        monitors.push(monitor);
        true.into()
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let mut monitors = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }
    let Some(&monitor) = monitors.get(display_index) else {
        return;
    };
    let (mut dpi_x, mut dpi_y) = (0, 0);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err()
        || dpi_x == 0
    {
        return;
    }
    let scale = dpi_x as f32 / 96.0;
    let x = (geometry.x * scale).round() as i32;
    let y = (geometry.y * scale).round() as i32;
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    window.resize(size(px(geometry.width), px(geometry.height)));
    let mut outer = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut outer) }.is_ok() {
        let current = window.window_bounds().get_bounds();
        let border_x = (f32::from(current.origin.x) * scale).round() as i32 - outer.left;
        let border_y = (f32::from(current.origin.y) * scale).round() as i32 - outer.top;
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                x - border_x,
                y - border_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    if geometry.maximized {
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }
}

/// A workspace change made from the workspace as the daemon has it when it is sent.
pub(super) type Step = Box<dyn FnOnce(&WorkspaceSnapshot) -> Option<WorkspaceMutation> + Send>;

pub(super) struct DividerDrag {
    revision: u64,
    index: usize,
    tree: LayoutNode,
    /// The pane sizes content is laid out at while the divider moves, and when they
    /// were taken: text re-measures and shells reflow at most every `DIVIDER_SETTLE`.
    settled: (Instant, HashMap<PaneId, (f32, f32)>),
}

/// How often a moving divider lets pane content re-measure and shells reflow.
const DIVIDER_SETTLE: Duration = Duration::from_millis(100);

/// Each tiled pane's size in `layout`.
fn settled_sizes(layout: &WorkspaceLayout) -> HashMap<PaneId, (f32, f32)> {
    layout
        .panes
        .iter()
        .map(|pane| (pane.pane_id.clone(), (pane.rect.width, pane.rect.height)))
        .collect()
}

/// Height of a floating pane's title strip, above its terminal body.
const FLOAT_TITLE_HEIGHT: f32 = HEIGHT_ROW;
const FLOAT_RESIZE_HANDLE: f32 = 6.0;
/// Transparent drag zone around a one-device-pixel seam (split or sidebar).
const SEAM_GRAB: f32 = 8.0;
/// Comfy density: the gutter around and between tiled panes, and the corner radius
/// of every terminal surface. Compact keeps edge-to-edge panes and hairline seams.
const PANE_GUTTER: f32 = 6.0;
const PANE_RADIUS: f32 = RADIUS_CARD;
/// A float held over a dock target is see-through, so the zone under it shows.
const FLOAT_DOCKING_OPACITY: f32 = 0.55;
/// Islands' shadow at rest, and the deeper one of a pane or float being dragged:
/// y offset and blur in pixels, then the black's alpha. Shadows are the one place
/// chrome draws black.
const SHADOW_REST: [f32; 3] = [1.0, 2.0, 0.06];
const SHADOW_LIFTED: [f32; 3] = [4.0, 12.0, 0.12];
// Text starts `TERMINAL_PADDING` inside every edge, so rounding never reaches a cell.
const _: () = assert!(PANE_RADIUS <= TERMINAL_PADDING);

/// The one shadow of an island or float: short at rest, deeper while it is `lifted`
/// (being dragged).
fn island_shadow(lifted: bool) -> Vec<gpui::BoxShadow> {
    let [offset, blur, alpha] = if lifted { SHADOW_LIFTED } else { SHADOW_REST };
    vec![
        gpui::BoxShadow::new(px(0.0), px(offset), gpui::hsla(0.0, 0.0, 0.0, alpha))
            .blur_radius(px(blur)),
    ]
}

/// A floating pane's frame (title strip included) and terminal body, in
/// terminal-area coordinates. Floats are outside the scrolled split canvas.
pub(super) struct FloatLayout {
    frame: layout::Rect,
    pane: layout::PaneLayout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FloatDragMode {
    Move,
    Right,
    Bottom,
    Corner,
}

pub(super) struct FloatDrag {
    pane_id: PaneId,
    mode: FloatDragMode,
    origin: Point<Pixels>,
    start: layout::Rect,
    /// Placement before the drag; Escape restores it.
    before: FloatRect,
    /// While moving: the tiled pane under the pointer a release would dock into.
    dock: Option<pane_drag::PaneTarget>,
}

pub(super) fn open_compi_window(
    target: ConnectionTarget,
    initial_working_directory: Option<String>,
    config: LoadedConfig,
    transferred_seed: Option<TransferSeed>,
    cx: &mut App,
) -> crate::Result<WindowHandle<CompiApp>> {
    open_window_mode(
        target,
        initial_working_directory,
        config,
        transferred_seed,
        None,
        cx,
    )
}

pub(super) fn open_restore_window(
    saved: crate::update_restore::RestoreWindow,
    session: Arc<crate::update_restore::RestoreSession>,
    cx: &mut App,
) -> crate::Result<WindowHandle<CompiApp>> {
    open_window_mode(
        saved.target.clone(),
        None,
        saved.config.clone(),
        None,
        Some((saved, session)),
        cx,
    )
}

fn open_window_mode(
    target: ConnectionTarget,
    initial_working_directory: Option<String>,
    config: LoadedConfig,
    transferred_seed: Option<TransferSeed>,
    restored: Option<(
        crate::update_restore::RestoreWindow,
        Arc<crate::update_restore::RestoreSession>,
    )>,
    cx: &mut App,
) -> crate::Result<WindowHandle<CompiApp>> {
    let started_at = Instant::now();
    let mut client = target.connect()?;
    let mut snapshot = client.workspace()?;
    let target_sessions = if restored.is_some() {
        0
    } else {
        perf::target_session_count()
    };
    while snapshot.surfaces.len() < target_sessions {
        client.create_surface(DEFAULT_COLS, DEFAULT_ROWS, None)?;
        snapshot = client.workspace()?;
    }
    let defaults = ClientState {
        sidebar_width: config.configured_sidebar_width,
        ..ClientState::default()
    };
    let state_instance = target.state_instance();
    let mut slot = if let Some((saved, _)) = &restored {
        StateSlot::claim_exact(
            state_instance.as_deref(),
            &saved.server_id,
            &defaults,
            &saved.slot_id,
        )?
    } else {
        StateSlot::claim(state_instance.as_deref(), &snapshot.server_id, &defaults)?
    };
    slot.state.reconcile(None, &snapshot);
    if let Some(seed) = &transferred_seed
        && !slot
            .state
            .initialize_transfer(&snapshot, &seed.tab_ids, &seed.source_state)
    {
        return Err("The transferred terminal tab no longer exists".into());
    }
    let restored_geometry = slot.state.geometry.clone();
    let displays = cx.displays();
    let restored_display_index = restored_geometry.as_ref().and_then(|geometry| {
        let bounds = Bounds::new(
            point(px(geometry.x), px(geometry.y)),
            size(px(geometry.width), px(geometry.height)),
        );
        display_index_for_bounds(bounds, displays.iter().map(|display| display.bounds()))
    });
    let display_id =
        restored_display_index.and_then(|index| displays.get(index).map(|display| display.id()));
    let bounds = restored_geometry
        .as_ref()
        .map(|geometry| {
            let bounds = Bounds::new(
                point(px(geometry.x), px(geometry.y)),
                size(px(geometry.width), px(geometry.height)),
            );
            if geometry.maximized {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }
        })
        .unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(None, size(px(960.0), px(640.0)), cx))
        });
    let activate = transferred_seed.as_ref().is_none_or(|seed| seed.activate);
    #[cfg(windows)]
    let taskbar = crate::taskbar::WindowIdentity::new(&target);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            display_id,
            window_min_size: Some(size(px(420.0), px(280.0))),
            window_background: if native_material_available() {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            },
            titlebar: Some(TitlebarOptions {
                title: Some("Compi".into()),
                appears_transparent: true,
                #[cfg(target_os = "macos")]
                traffic_light_position: Some(point(px(12.0), px(13.0))),
                #[cfg(windows)]
                traffic_light_position: None,
            }),
            // Let tabs and group labels take the press before AppKit can move the
            // window. Empty titlebar space starts a native move after the drag threshold.
            app_owns_titlebar_drag: true,
            focus: activate,
            ..Default::default()
        },
        move |window, cx| {
            #[cfg(windows)]
            taskbar.apply(&*window);
            cx.new(|cx| {
                CompiApp::new(
                    started_at,
                    target,
                    initial_working_directory,
                    config,
                    defaults,
                    slot,
                    snapshot,
                    transferred_seed,
                    restored.map(|(_, session)| session),
                    window,
                    cx,
                )
            })
        },
    )?;
    #[cfg(windows)]
    if let (Some(geometry), Some(display_index)) =
        (restored_geometry.as_ref(), restored_display_index)
    {
        window.update(cx, |_, window, _| {
            restore_native_window_geometry(window, geometry, display_index);
        })?;
    }
    if activate {
        window.update(cx, |view, window, cx| {
            window.focus(&view.focus_handle, cx);
            cx.activate(true);
        })?;
    }
    if perf::enabled() {
        let first_frame_started_at = started_at;
        window.update(cx, |_, window, _| {
            window.on_next_frame(move |_, _| {
                log_startup_metric("first_window_frame_ms", first_frame_started_at.elapsed());
            });
        })?;
    }
    Ok(window)
}

impl Drop for CompiApp {
    fn drop(&mut self) {
        self.flush_state();
        for view in &self.surface_views {
            view.stop.store(true, Ordering::Release);
            if let Some(transport) = &view.transport {
                transport.close();
            }
            if let Ok(mut routes) = EVENT_ROUTES.lock() {
                routes.remove(&view.id);
            }
        }
        // Application exit must not outrun the last durable state write.
        while self.state_writes.lock().is_ok_and(|pending| pending.1) {
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl CompiApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        started_at: Instant,
        target: ConnectionTarget,
        initial_working_directory: Option<String>,
        config: LoadedConfig,
        defaults: ClientState,
        slot: StateSlot,
        snapshot: WorkspaceSnapshot,
        transferred_seed: Option<TransferSeed>,
        restore_session: Option<Arc<crate::update_restore::RestoreSession>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = async_channel::bounded(128);
        let state = slot.state.clone();
        let (theme_library, library_diagnostics) = ThemeLibrary::load();
        let inherited = inherited_appearance(&config, &state.appearance);
        let initial_appearance = transferred_seed
            .as_ref()
            .map(|seed| seed.display_appearance.clone())
            .unwrap_or(inherited);
        let theme = theme_library
            .resolve(&initial_appearance.theme)
            .unwrap_or_else(|| theme_library.fallback());
        let terminal_theme = theme_library
            .resolve(initial_appearance.effective_terminal_theme())
            .unwrap_or_else(|| theme_library.fallback());
        let ui_font = crate::font_catalog::resolve_ui_font(config.ui_font, window.text_system());
        let terminal_opacity = initial_appearance.terminal_opacity;
        let background_effect = initial_appearance.background_effect;
        let sidebar_width = transferred_seed
            .as_ref()
            .map(|seed| seed.display_sidebar_width)
            .unwrap_or_else(|| {
                if config.provenance.sidebar_width == crate::config::ValueSource::CommandLine {
                    config.sidebar_width
                } else {
                    state.sidebar_width
                }
            });
        let slot_id = slot.id().to_owned();
        let slot_diagnostics = slot.diagnostics.clone();
        let typography = Arc::new(TerminalTypography::resolve(&config.font, window));
        let mut appearance_diagnostics = config.diagnostics.clone();
        appearance_diagnostics.extend(library_diagnostics);
        for id in [
            &initial_appearance.theme,
            initial_appearance.effective_terminal_theme(),
        ] {
            if theme_library.resolve(id).is_none() {
                appearance_diagnostics.push(format!("Theme '{}' is unavailable; using Compi Neutral without changing the saved selection.", id.id()));
            }
        }
        let global_warning = diagnostic_warning(&appearance_diagnostics, &typography.diagnostics);
        let performance_enabled = Arc::new(AtomicBool::new(state.show_fps));
        let updates = crate::updates::shared(&config, &target);
        let attach_only = restore_session.is_some();
        let content = content::ContentUi::new(
            unsaved::Backups::for_instance(target.state_instance().as_deref()),
            (
                snapshot.server_id.clone(),
                snapshot.server_generation.clone(),
            ),
        );
        let update_quiesced = Arc::new(AtomicBool::new(false));
        let update_connection_guard = Arc::new(Mutex::new(()));
        let program_status = program_status::ProgramStatusUi::start(
            target.clone(),
            UiEventSender(tx.clone()),
            update_quiesced.clone(),
            update_connection_guard.clone(),
        );
        let notifications = notifications::NotificationsUi::new(
            Window::window_handle(window).window_id(),
            window.is_window_active(),
            &target,
            &config.path,
            cx,
        );
        let sidebar = sidebar::SidebarUi::new(window, cx);
        let regions = regions::Regions::new(sidebar.search_input(), window, cx);
        let mut this = Self {
            started_at,
            target,
            updates,
            update_quiesced,
            update_connection_guard,
            restore_session,
            restore_ready: false,
            initial_working_directory,
            pending_open: None,
            first_snapshot_logged: false,
            ready_probe_marker: (!attach_only && perf::ready_probe_enabled())
                .then(|| format!("COMPI_READY_{}", std::process::id())),
            ready_probe_sent_at: None,
            ready_probe_render_pending: false,
            ready_probe_logged: false,
            pending_present_latency_ids: Vec::new(),
            window_title: "Compi".into(),
            focus_handle: cx.focus_handle(),
            content,
            ime_text: String::new(),
            ime_marked_range: None,
            ime_selected_range: 0..0,
            surface_views: Vec::new(),
            surface_names: HashMap::new(),
            metadata: metadata::MetadataUi::default(),
            program_status,
            notifications,
            focused_view: None,
            file_tree: None,
            tree_scroll: ScrollHandle::new(),
            views: Default::default(),
            branch_write: None,
            remote: Default::default(),
            tab_scroll_handle: ScrollHandle::new(),
            workspace_scroll: ScrollHandle::new(),
            sidebar,
            regions,
            sidebar_open: false,
            whats_new_expanded: false,
            settings_update_notes_expanded: false,
            update_dot: false,
            update_card: None,
            updates_page_open: false,
            sidebar_width,
            sidebar_drag: false,
            workspace_scroll_drag: None,
            tab_drag_origin: None,
            dragging_tab: None,
            dragging_group: None,
            tab_pick: Default::default(),
            drag_position: None,
            tab_strip: Default::default(),
            tab_bar_hovered: false,
            titlebar_drag: false,
            workspace: Some(snapshot),
            state_slot: Some(Arc::new(Mutex::new(slot))),
            slot_id,
            state_writes: Arc::new(Mutex::new((None, false))),
            state_save_error: Arc::new(Mutex::new(None)),
            state,
            defaults,
            glass: terminal_opacity < 1.0,
            theme,
            terminal_theme,
            terminal_theme_override: initial_appearance.terminal_theme_override,
            transparent_background: initial_appearance.transparent_background,
            theme_library,
            ui_font,
            theme_catalog: None,
            pending_appearance_reload: None,
            pending_image_inputs: HashSet::new(),
            image_previews: VecDeque::new(),
            image_inspector: None,
            image_notice: None,
            rendered_images: HashMap::new(),
            rendered_image_ids: HashSet::new(),
            terminal_opacity,
            opacity_drag_origin: None,
            background_effect,
            settings_scope: SettingsScope::Global,
            system_dark: matches!(
                window.appearance(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            ),
            daemon_restarting: false,
            overlay: None,
            overlay_index: 0,
            overlay_scroll: ScrollHandle::new(),
            overlay_focus: 0,
            overlay_generation: 0,
            overlay_closing_since: None,
            palette: palette::PaletteState::default(),
            add_project: None,
            project_icons: Default::default(),
            settings: settings::SettingsUi::default(),
            monitor: monitor::MonitorUi::default(),
            review: review::ReviewUi::default(),
            browser: browser::BrowserUi::default(),
            chat: chat::ChatUi::new(),
            popup: None,
            context_menu: None,
            tab_menu: None,
            prompt_settings: prompt::PromptSettingsState::default(),
            performance_enabled: performance_enabled.clone(),
            performance: performance::PerformanceMonitor::default(),
            performance_notice: None,
            overlay_structure: None,
            pane_zoom: PaneZoomState::default(),
            layout: None,
            divider_drag: None,
            closing_focus: None,
            closing_panes: Vec::new(),
            preview_layout: None,
            last_resize: Instant::now() - Duration::from_secs(1),
            loading_surfaces: false,
            zoom_layout: None,
            float_layouts: Vec::new(),
            float_area: layout::Size::default(),
            float_drag: None,
            pane_drag: None,
            motion: Default::default(),
            mutation_pending: false,
            lost_restart: None,
            global_error: None,
            connection_error: None,
            font_settings: config.font.clone(),
            typography,
            typography_scale: window.scale_factor(),
            config_diagnostics: appearance_diagnostics,
            global_warning,
            config,
            event_tx: UiEventSender(tx),
            subscriptions: Vec::new(),
            terminal_cols: DEFAULT_COLS,
            terminal_rows: DEFAULT_ROWS,
            transferred_seed,
        };
        if let Some(workspace) = &this.workspace {
            this.global_error = workspace.recovery_message.clone();
        }
        if !slot_diagnostics.is_empty() {
            this.global_warning = Some(slot_diagnostics.join("\n"));
        }
        this.apply_window_background(window);
        this.rebuild_layout(window, true);
        if this.transferred_seed.is_none() {
            this.sync_visible_views();
        }
        this.subscriptions.push(cx.on_release(|this, cx| {
            this.flush_state();
            this.write_backups(true, cx);
        }));
        this.subscriptions.push(cx.on_app_quit(|this, cx| {
            this.flush_state();
            this.write_backups(true, cx);
            unsaved::sync();
            async {}
        }));
        let closing_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            closing_view
                .update(cx, |this, cx| this.window_should_close(window, cx))
                .unwrap_or(true)
        });
        this.subscriptions
            .push(cx.observe_window_bounds(window, |this, window, cx| {
                this.remember_geometry(window);
                this.rebuild_layout(window, false);
                this.save_state();
                cx.notify();
            }));
        this.subscriptions
            .push(cx.observe_window_appearance(window, |this, window, cx| {
                this.follow_system_appearance(window, cx);
            }));
        // System mode follows the system's appearance from the start.
        cx.defer_in(window, |this, window, cx| {
            this.follow_system_appearance(window, cx)
        });
        this.subscriptions
            .push(cx.observe_window_activation(window, |this, window, cx| {
                this.notifications.window_active = window.is_window_active();
                this.report_focus(window.is_window_active() && this.overlay.is_none());
                cx.notify();
            }));
        let editor_keys = cx.entity().downgrade();
        let key_window = Window::window_handle(window).window_id();
        this.subscriptions
            .push(cx.intercept_keystrokes(move |event, window, cx| {
                if Window::window_handle(window).window_id() == key_window
                    && let Some(app) = editor_keys.upgrade()
                {
                    app.update(cx, |this, cx| {
                        if this.add_project.is_some() {
                            if this.add_project_key(&event.keystroke, window, cx) {
                                cx.stop_propagation();
                            }
                        } else {
                            this.intercept_editor_key(&event.keystroke, window, cx);
                        }
                    });
                }
            }));
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if weak
                    .update(cx, |this, cx| {
                        this.poll_metadata(cx);
                        this.poll_browser_home(cx);
                        this.poll_dev_servers(cx);
                        this.list_sidebar_threads(cx);
                        this.rename_linked_projects(cx);
                        this.expire_toasts(cx);
                        let now = Instant::now();
                        let mut scroll_expired = false;
                        for view in &mut this.surface_views {
                            if view
                                .pending_scroll
                                .as_ref()
                                .is_some_and(|pending| pending.expired(now))
                            {
                                view.pending_scroll = None;
                                view.scroll_offset = 0;
                                view.new_lines = 0;
                                scroll_expired = true;
                            }
                        }
                        if scroll_expired {
                            cx.notify();
                        }
                        if this.restore_session.is_some() && !this.restore_ready {
                            this.acknowledge_update_restore();
                            cx.notify();
                        } else {
                            this.poll_updates(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        this.watch_content_files(window, cx);
        /// Handles `first`, then the events waiting behind it for up to
        /// [`UI_EVENT_BUDGET`], so input is never starved; whether there were any. Text
        /// streaming into a chat redraws once its view parsed it, not before.
        fn take_events(
            this: &mut CompiApp,
            first: Option<UiEvent>,
            events: &async_channel::Receiver<UiEvent>,
            cx: &mut Context<CompiApp>,
        ) -> bool {
            let started = Instant::now();
            let mut next = first.or_else(|| events.try_recv().ok());
            let took = next.is_some();
            let mut redraw = false;
            while let Some(event) = next {
                redraw |= !matches!(&event, UiEvent::Chat(update) if update.streams_text());
                this.handle_event(event, cx);
                next = (started.elapsed() < UI_EVENT_BUDGET)
                    .then(|| events.try_recv().ok())
                    .flatten();
            }
            if redraw {
                cx.notify();
            }
            took
        }
        // An event after a quiet spell is handled at once. While more keep coming, each
        // frame takes what arrived since the last just before it draws, so a stream shows
        // once per frame. A window that draws no frames (hidden) takes them after
        // `UI_EVENT_FRAME_WAIT` instead.
        cx.spawn_in(window, async move |weak, cx| {
            // What the frame took, sent by the frame.
            let (frame_tx, frame_rx) = async_channel::bounded::<bool>(1);
            let mut frame_due = false;
            while let Ok(first) = rx.recv().await {
                if weak
                    .update(cx, |this, cx| take_events(this, Some(first), &rx, cx))
                    .is_err()
                {
                    return;
                }
                loop {
                    if !frame_due {
                        let (weak, rx, frame_tx) = (weak.clone(), rx.clone(), frame_tx.clone());
                        let scheduled = cx.update(|window, _| {
                            window.on_next_frame(move |_, cx| {
                                let took = weak
                                    .update(cx, |this, cx| take_events(this, None, &rx, cx))
                                    .unwrap_or(false);
                                let _ = frame_tx.try_send(took);
                            });
                        });
                        if scheduled.is_err() {
                            return;
                        }
                        frame_due = true;
                    }
                    let waited = gpui::FutureExt::with_timeout(
                        frame_rx.recv(),
                        UI_EVENT_FRAME_WAIT,
                        cx.background_executor(),
                    )
                    .await;
                    let took = match waited {
                        Ok(Ok(took)) => {
                            frame_due = false;
                            took
                        }
                        Ok(Err(_)) => return,
                        // No frame came: the frame asked for stays due and takes later
                        // events once it comes.
                        Err(_) => {
                            match weak.update(cx, |this, cx| take_events(this, None, &rx, cx)) {
                                Ok(took) => took,
                                Err(_) => return,
                            }
                        }
                    };
                    if !took {
                        break;
                    }
                }
            }
        })
        .detach();
        if perf::enabled() {
            let metrics_view = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(6)).await;
                    if metrics_view
                        .update(cx, |this, _| {
                            let sessions = this
                                .workspace
                                .as_ref()
                                .map_or(0, |workspace| workspace.surfaces.len());
                            perf::log_resource_sample("client", "terminal", sessions);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        // A control-only subscription keeps hidden work and empty windows authoritative.
        let sender = this.event_tx.clone();
        let target = this.target.clone();
        let appearance_path = this.config.path.clone();
        let performance_enabled = this.performance_enabled.clone();
        let mut polling_theme_library = this.theme_library.clone();
        let alive = cx.entity().downgrade();
        let quiesced = this.update_quiesced.clone();
        let connection_guard = this.update_connection_guard.clone();
        cx.spawn(async move |_, cx| {
            let mut appearance_stamp = fs::metadata(&appearance_path)
                .ok()
                .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
            let mut library_ticks = 0_u8;
            // One control connection serves every tick; a fresh one each time restarted a
            // stopped local daemon and spawned a new ssh twice a second.
            let mut client: Option<DaemonClient> = None;
            let mut poll = ControlPoll::default();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if alive.upgrade().is_none() {
                    break;
                }
                if quiesced.load(Ordering::Acquire) {
                    client = None;
                    poll.forget_workspace();
                    continue;
                }
                let sender = sender.clone();
                let target = target.clone();
                let appearance_path = appearance_path.clone();
                let previous_stamp = appearance_stamp;
                library_ticks = (library_ticks + 1) % 12;
                let reload_library = library_ticks == 0;
                let collect_performance = performance_enabled.load(Ordering::Acquire);
                let quiesced = quiesced.clone();
                let connection_guard = connection_guard.clone();
                let mut held = client.take();
                let mut tick_poll = std::mem::take(&mut poll);
                (appearance_stamp, polling_theme_library, client, poll) = cx
                    .background_executor()
                    .spawn(async move {
                        let _guard = connection_guard
                            .lock()
                            .expect("Update connection barrier poisoned");
                        if quiesced.load(Ordering::Acquire) {
                            tick_poll.forget_workspace();
                            return (previous_stamp, polling_theme_library, None, tick_poll);
                        }
                        // A held connection that fails (the daemon restarted) is replaced
                        // at once; with none, reconnecting waits out the backoff.
                        let mut workspace = held.as_mut().map(|client| client.workspace());
                        if matches!(workspace, Some(Err(_))) {
                            held = None;
                            workspace = None;
                        }
                        let connected = match (held, workspace) {
                            (Some(client), Some(Ok(workspace))) => Some(Ok((client, workspace))),
                            _ if !tick_poll.may_connect() => None,
                            _ => Some(target.connect().and_then(|mut client| {
                                let workspace = client.workspace()?;
                                Ok((client, workspace))
                            })),
                        };
                        let mut held = None;
                        match connected {
                            None => {}
                            Some(Ok((mut client, workspace))) => {
                                tick_poll.connected();
                                if tick_poll.workspace_changed(&workspace) {
                                    sender.send(UiEvent::SurfacesLoaded(Ok(workspace)));
                                }
                                if collect_performance {
                                    let sample = client.runtime_metrics().map(|daemon| {
                                        performance::PerformanceSample {
                                            sampled_at: Instant::now(),
                                            render: render_performance_snapshot(),
                                            client: perf::process_metrics(),
                                            daemon,
                                        }
                                    });
                                    sender.send(UiEvent::PerformanceSample(
                                        sample.map_err(|error| error.to_string()),
                                    ));
                                }
                                held = Some(client);
                            }
                            Some(Err(error)) => {
                                tick_poll.failed();
                                let error = error.to_string();
                                sender.send(UiEvent::SurfacesLoaded(Err(error.clone())));
                                if collect_performance {
                                    sender.send(UiEvent::PerformanceSample(Err(error)));
                                }
                            }
                        }
                        let stamp = fs::metadata(&appearance_path)
                            .ok()
                            .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
                        if reload_library || (stamp.is_some() && stamp != previous_stamp) {
                            let diagnostics = polling_theme_library.reload();
                            sender.send(UiEvent::ThemeLibraryReloaded {
                                library: polling_theme_library.clone(),
                                diagnostics,
                            });
                        }
                        if stamp.is_some() && stamp != previous_stamp {
                            let loaded = crate::config::load(
                                Some(&appearance_path),
                                crate::config::FontOverrides::default(),
                            );
                            sender.send(UiEvent::AppearanceReloaded {
                                appearance: loaded.configured_appearance,
                                favorites: loaded.theme_favorites,
                                ui_font: loaded.ui_font,
                                density: loaded.density,
                                terminal_font: loaded.configured_font,
                                chat_text_size: loaded.chat_text_size,
                                file_text_size: loaded.file_text_size,
                                ui_text_sizes: loaded.ui_text_sizes,
                                diagnostics: loaded.diagnostics,
                            });
                        }
                        (stamp, polling_theme_library, held, tick_poll)
                    })
                    .await;
            }
        })
        .detach();
        if this.restore_session.is_none()
            && !this
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.initialized)
        {
            // The very first tab opens where you asked, else in the project used last.
            let working_directory = this.initial_working_directory.take().or_else(|| {
                this.state
                    .last_project
                    .as_ref()
                    .filter(|project| {
                        project.environment == compi_protocol::ContentEnvironment::Host
                    })
                    .map(|project| project.root.clone())
            });
            this.mutate(
                WorkspaceMutation::Initialize {
                    cols: this.terminal_cols,
                    rows: this.terminal_rows,
                    working_directory,
                },
                true,
            );
        } else if this.restore_session.is_none()
            && let Some(cwd) = this.initial_working_directory.take()
        {
            this.create_terminal(Some(cwd));
        }
        // First launch (or the first since New tabs came): ask what a new tab opens with.
        if this.restore_session.is_none() && this.config.new_tab.is_none() {
            this.open_overlay(Overlay::ChooseNewTab, "");
        }
        this
    }
    fn acknowledge_update_restore(&mut self) {
        if self.restore_ready {
            return;
        }
        let Some(session) = &self.restore_session else {
            return;
        };
        let Some(workspace) = &self.workspace else {
            return;
        };
        let mut selected = Vec::new();
        if let Some(tab) = self.selected_tab() {
            collect_leaves(&tab.layout, &mut selected);
        }
        let attached = selected.iter().filter_map(|(_, id)| id.as_ref()).all(|id| {
            workspace.surface(id).is_some_and(|surface| {
                !matches!(
                    surface.status,
                    SurfaceStatus::Starting | SurfaceStatus::Running
                ) || self.surface_views.iter().any(|view| {
                    &view.surface_id == id
                        && view.lifetime == surface.process_lifetime_id
                        && view.transport.is_some()
                        && view.mirror.snapshot().is_some()
                        && matches!(view.state, ConnectionState::Attached)
                })
            })
        });
        if !attached {
            return;
        }
        let result = session.mark_ready(&self.slot_id).and_then(|all_ready| {
            if all_ready {
                let (path, token) = crate::updates::readiness_receipt()
                    .ok_or("Update restore has no private readiness receipt")?;
                session.publish_readiness(&path, &token)?;
            }
            Ok(())
        });
        match result {
            Ok(()) => self.restore_ready = true,
            Err(error) => {
                self.global_error =
                    Some(format!("Could not acknowledge the update restore: {error}"))
            }
        }
    }

    fn colors(&self) -> &ThemeColors {
        self.theme.colors()
    }

    pub(super) fn resolve_theme(&self, id: &ThemeId) -> Arc<ThemeDefinition> {
        self.theme_library
            .resolve(id)
            .unwrap_or_else(|| self.theme_library.fallback())
    }

    fn effective_background_opacity(&self) -> f32 {
        material_opacity(
            self.transparent_background,
            self.terminal_opacity,
            native_material_available(),
        )
    }

    fn apply_window_background(&mut self, window: &mut Window) {
        let translucent = self.effective_background_opacity() < 1.0;
        let appearance = if !translucent {
            WindowBackgroundAppearance::Opaque
        } else {
            match self.background_effect {
                BackgroundEffect::Clear => WindowBackgroundAppearance::Transparent,
                BackgroundEffect::Blurred => WindowBackgroundAppearance::Blurred,
                BackgroundEffect::Opaque => WindowBackgroundAppearance::Opaque,
            }
        };
        self.glass = translucent;
        window.set_background_appearance(appearance);
    }

    fn preview_terminal_opacity(&mut self, opacity: f32, window: &mut Window) {
        let was_translucent = self.effective_background_opacity() < 1.0;
        self.opacity_drag_origin
            .get_or_insert(self.terminal_opacity);
        self.terminal_opacity = opacity.clamp(
            crate::config::MIN_TERMINAL_OPACITY,
            crate::config::MAX_TERMINAL_OPACITY,
        );
        if was_translucent != (self.effective_background_opacity() < 1.0) {
            self.apply_window_background(window);
        }
    }

    /// The window's accepted appearance: its overrides over the global defaults. A theme
    /// preview changes only the drawn theme, never these.
    pub(super) fn accepted_appearance(&self) -> AppearanceSettings {
        let mut appearance = inherited_appearance(&self.config, &self.state.appearance);
        if let Some(opacity) = self.opacity_drag_origin {
            appearance.terminal_opacity = opacity;
        }
        appearance
    }

    fn scoped_appearance(&self) -> AppearanceSettings {
        match self.settings_scope {
            SettingsScope::Global => self.config.configured_appearance.clone(),
            SettingsScope::Window => self.accepted_appearance(),
        }
    }

    fn apply_scoped_appearance(
        &mut self,
        appearance: AppearanceSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_scoped_appearance_field(appearance, None, window, cx);
    }

    fn apply_scoped_appearance_field(
        &mut self,
        mut appearance: AppearanceSettings,
        field: Option<AppearanceField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.scoped_appearance();
        let colors_locked = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        if colors_locked {
            appearance.theme = previous.theme.clone();
            appearance.terminal_theme = previous.terminal_theme.clone();
            appearance.terminal_theme_override = previous.terminal_theme_override;
        }
        let global = self.settings_scope == SettingsScope::Global;
        if global && let Err(error) = self.config.save_global_appearance(appearance.clone()) {
            self.global_error = Some(error);
            return;
        }
        commit_appearance_overrides(
            &mut self.state.appearance,
            &previous,
            &appearance,
            global,
            colors_locked,
            field,
        );
        let effective = inherited_appearance(&self.config, &self.state.appearance);
        self.set_theme(self.resolve_theme(&effective.theme));
        self.set_terminal_theme(self.resolve_theme(effective.effective_terminal_theme()));
        self.terminal_opacity = effective.terminal_opacity;
        self.background_effect = effective.background_effect;
        self.terminal_theme_override = effective.terminal_theme_override;
        self.transparent_background = effective.transparent_background;
        self.apply_window_background(window);
        self.save_state();
        if self.settings_scope == SettingsScope::Global {
            self.broadcast_global_appearance(window, cx);
        }
    }

    fn reset_window_appearance(&mut self, window: &mut Window) {
        self.state.appearance = WindowAppearanceOverrides::default();
        let effective = inherited_appearance(&self.config, &self.state.appearance);
        self.set_theme(self.resolve_theme(&effective.theme));
        self.set_terminal_theme(self.resolve_theme(effective.effective_terminal_theme()));
        self.terminal_opacity = self.config.configured_appearance.terminal_opacity;
        self.background_effect = self.config.configured_appearance.background_effect;
        self.terminal_theme_override = effective.terminal_theme_override;
        self.transparent_background = effective.transparent_background;
        self.apply_window_background(window);
        self.save_state();
    }

    pub(super) fn set_transparent_background(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut appearance = self.scoped_appearance();
        appearance.transparent_background = enabled;
        self.apply_scoped_appearance_field(
            appearance,
            Some(AppearanceField::Transparency),
            window,
            cx,
        );
    }

    pub(super) fn set_blur_background(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut appearance = self.scoped_appearance();
        appearance.background_effect = if enabled {
            BackgroundEffect::Blurred
        } else {
            BackgroundEffect::Clear
        };
        self.apply_scoped_appearance_field(appearance, Some(AppearanceField::Effect), window, cx);
    }

    pub(super) fn follow_theme_terminal_colors(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.provenance.theme == crate::config::ValueSource::CommandLine {
            return;
        }
        let mut appearance = self.scoped_appearance();
        appearance.terminal_theme_override = false;
        self.apply_scoped_appearance_field(
            appearance,
            Some(AppearanceField::TerminalOverride),
            window,
            cx,
        );
    }

    fn selected_tab(&self) -> Option<&WorkspaceTab> {
        self.state.selected_tab(self.workspace.as_ref()?)
    }
    fn zoomed_pane(&self) -> Option<&PaneId> {
        let tab = self.selected_tab()?;
        self.pane_zoom.pane(&tab.id)
    }

    fn pane_zoomed(&self) -> bool {
        self.zoomed_pane().is_some()
    }

    fn visible_layout(&self) -> Option<&WorkspaceLayout> {
        self.zoom_layout.as_ref().or(self.layout.as_ref())
    }

    /// Shells lost when the daemon restarted (for example after an update) start afresh
    /// once their pane is on screen, so no tab is left blank. Ended or failed shells are
    /// left alone; the user restarts those explicitly.
    fn restart_visible_lost_shell(&mut self) {
        if self.mutation_pending || self.connection_error.is_some() {
            return;
        }
        let (Some(workspace), Some(layout)) = (&self.workspace, self.visible_layout()) else {
            return;
        };
        let metrics = self.metrics();
        let lost = layout
            .panes
            .iter()
            .chain(self.float_layouts.iter().map(|float| &float.pane))
            .find_map(|pane| {
                let surface = workspace.surface(pane.surface_id.as_ref()?)?;
                (surface.status == SurfaceStatus::Lost).then(|| {
                    (
                        surface.id.clone(),
                        surface.process_lifetime_id.clone(),
                        pane.grid_size(metrics),
                    )
                })
            });
        let Some((surface_id, lifetime, (cols, rows))) = lost else {
            return;
        };
        if self.lost_restart.as_ref().is_some_and(|(previous, at)| {
            *previous == lifetime && at.elapsed() < Duration::from_secs(2)
        }) {
            return;
        }
        self.lost_restart = Some((lifetime.clone(), Instant::now()));
        self.mutate(
            WorkspaceMutation::RestartSurface {
                surface_id,
                expected_lifetime: lifetime,
                cols,
                rows,
            },
            false,
        );
    }

    fn reconcile_pane_zoom(&mut self, workspace: &WorkspaceSnapshot) {
        self.pane_zoom.retain_valid(|tab_id, pane_id| {
            workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| &tab.id == tab_id)
                .is_some_and(|tab| layout_contains_pane(&tab.layout, pane_id))
        });
    }

    fn remember_geometry(&mut self, window: &Window) {
        let bounds = window.window_bounds().get_bounds();
        self.state.geometry = Some(WindowGeometry {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
            maximized: window.is_maximized(),
        });
    }

    pub(super) fn save_state(&mut self) {
        self.capture_viewports();
        let Some(slot) = self.state_slot.clone() else {
            return;
        };
        let queue = self.state_writes.clone();
        if let Ok(mut pending) = queue.lock() {
            pending.0 = Some(self.state.clone());
            if pending.1 {
                return;
            }
            pending.1 = true;
        } else {
            self.global_error = Some("Window state write queue is unavailable".into());
            return;
        }
        let sender = self.event_tx.clone();
        let error_slot = self.state_save_error.clone();
        thread::spawn(move || {
            // Coalesce resize/navigation bursts; the exclusively owned slot remains
            // alive until its final queued state reaches the atomic file writer.
            thread::sleep(Duration::from_millis(160));
            loop {
                let state = match queue.lock() {
                    Ok(mut pending) => match pending.0.take() {
                        Some(state) => state,
                        None => {
                            pending.1 = false;
                            return;
                        }
                    },
                    Err(_) => return,
                };
                let result = slot
                    .lock()
                    .map_err(|_| "Window state lock unavailable".to_owned())
                    .and_then(|mut slot| {
                        slot.state = state;
                        slot.save().map_err(|error| error.to_string())
                    });
                if let Ok(mut latest) = error_slot.lock() {
                    *latest = result.err();
                }
                let _ = sender.0.try_send(UiEvent::StateSaveFinished);
            }
        });
    }

    pub(super) fn flush_state(&mut self) {
        self.capture_viewports();
        while self.state_writes.lock().is_ok_and(|pending| pending.1) {
            thread::sleep(Duration::from_millis(2));
        }
        let Some(slot) = &self.state_slot else {
            return;
        };
        let result = slot
            .lock()
            .map_err(|_| "Window state lock unavailable".to_owned())
            .and_then(|mut slot| {
                if slot.state != self.state || slot.is_unsaved() {
                    slot.state = self.state.clone();
                    slot.save().map_err(|error| error.to_string())?;
                }
                Ok(())
            });
        if let Ok(mut error) = self.state_save_error.lock() {
            *error = result.err();
        }
    }

    fn refresh_surfaces(&mut self, _: bool) {
        if self.update_quiesced.load(Ordering::Acquire) {
            return;
        }
        if self.loading_surfaces {
            return;
        }
        self.loading_surfaces = true;
        let sender = self.event_tx.clone();
        let target = self.target.clone();
        let quiesced = self.update_quiesced.clone();
        let connection_guard = self.update_connection_guard.clone();
        thread::spawn(move || {
            let connection = {
                let _guard = connection_guard
                    .lock()
                    .expect("Update connection barrier poisoned");
                if quiesced.load(Ordering::Acquire) {
                    return;
                }
                target.connect()
            };
            let result = connection
                .and_then(|mut client| client.workspace())
                .map_err(|error| error.to_string());
            sender.send(UiEvent::SurfacesLoaded(result));
        });
    }

    fn begin_daemon_restart(&mut self, consent: compi_protocol::LifecycleConsent) {
        if self.update_quiesced.load(Ordering::Acquire) {
            return;
        }
        if self.daemon_restarting {
            return;
        }
        self.daemon_restarting = true;
        self.loading_surfaces = true;
        self.global_error = None;
        let sender = self.event_tx.clone();
        let target = self.target.clone();
        thread::spawn(move || {
            let result = target
                .restart_daemon(&consent)
                .and_then(|mut client| client.workspace())
                .map_err(|error| error.to_string());
            sender.send(UiEvent::DaemonRestarted(result));
        });
    }

    fn mutate(&mut self, operation: WorkspaceMutation, select_created: bool) {
        self.mutate_in(operation, select_created, None);
    }

    /// `mutate`, starting any new shell in the WSL distribution `distribution` when given.
    /// The mutation's id once it is sent; `None` when it was not.
    fn mutate_in(
        &mut self,
        operation: WorkspaceMutation,
        select_created: bool,
        distribution: Option<String>,
    ) -> Option<MutationId> {
        self.mutate_with_launch(operation, select_created, |launch| {
            if distribution.is_some() {
                launch.profile.distribution = distribution;
            }
        })
    }

    fn mutate_with_launch(
        &mut self,
        operation: WorkspaceMutation,
        select_created: bool,
        configure: impl FnOnce(&mut compi_protocol::LaunchContext),
    ) -> Option<MutationId> {
        if self.update_quiesced.load(Ordering::Acquire) {
            return None;
        }
        if self.mutation_pending {
            self.global_error = Some("A workspace change is still pending".into());
            return None;
        }
        let workspace = self.workspace.as_ref()?;
        let launch = if operation.launches() {
            match &self.config.launch {
                Ok(launch) => {
                    let mut launch = launch.clone();
                    configure(&mut launch);
                    Some(launch)
                }
                Err(error) => {
                    self.global_error = Some(error.clone());
                    return None;
                }
            }
        } else {
            None
        };
        let layout_guard = match &operation {
            WorkspaceMutation::SetSplitRatio { tab_id, .. } => workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| &tab.id == tab_id)
                .map(|tab| (tab.id.clone(), tab.layout.clone())),
            _ => None,
        };
        let relayout = matches!(
            &operation,
            WorkspaceMutation::SplitPane { .. }
                | WorkspaceMutation::RemovePane { .. }
                | WorkspaceMutation::DetachPane { .. }
        );
        let leaving = match &operation {
            WorkspaceMutation::RemovePane { pane_id }
            | WorkspaceMutation::DetachPane { pane_id } => Some(pane_id.clone()),
            _ => None,
        };
        self.closing_panes = unsaved::removed_panes(workspace, &operation);
        if !self.closing_panes.is_empty() {
            for view in &mut self.surface_views {
                view.closing = self.closing_panes.contains(&view.pane_id);
            }
        }
        let mutation = MutationRequest {
            server_id: workspace.server_id.clone(),
            expected_generation: workspace.server_generation.clone(),
            expected_revision: self
                .divider_drag
                .as_ref()
                .map_or(workspace.revision, |drag| drag.revision),
            mutation_id: next_mutation_id(),
            operation,
            launch: launch.map(Box::new),
        };
        let mutation_id = mutation.mutation_id.clone();
        let sessions = workspace.sessions.clone();
        self.mutation_pending = true;
        if relayout {
            // Panes glide to the layout the reply brings; a new pane grows from its split.
            self.arm_landing();
        }
        if let Some(pane) = leaving {
            // A pane leaving the shown tab goes at once: its neighbours take its room
            // while the reply is on its way (the surface may end first, leaving the pane
            // blank), and the reply's own tree replaces this preview.
            let tree = self
                .selected_tab()
                .filter(|tab| leaf_node(&tab.layout, &pane).is_some())
                .map(|tab| tab.layout.clone());
            self.preview_layout = tree
                .as_ref()
                .and_then(|tree| layout::without_panes(tree, &|id| *id == pane));
            // The keyboard goes with the room to the pane taking it, so nothing typed
            // before the reply reaches the closing pane; a refusal brings it back.
            if self.preview_layout.is_some()
                && self.focused_pane() == Some(&pane)
                && let Some(heir) = tree.as_ref().and_then(|tree| heir_pane(tree, &pane))
            {
                self.focus_pane(heir);
                self.closing_focus = Some(pane);
            }
        }
        let sender = self.event_tx.clone();
        let target = self.target.clone();
        thread::spawn(move || {
            let result = (|| -> crate::Result<_> {
                let mut client = target.connect()?;
                let receipt = if let Some((tab_id, tree)) = layout_guard {
                    Self::commit_divider(&mut client, mutation, &tab_id, &tree)?
                } else {
                    client.submit_mutation_rebasing(mutation, &sessions)?
                };
                Ok((client.workspace()?, receipt))
            })()
            .map_err(mutation_failure);
            sender.send(UiEvent::MutationFinished {
                result,
                select_created,
            });
        });
        Some(mutation_id)
    }

    fn commit_divider(
        client: &mut DaemonClient,
        mut mutation: MutationRequest,
        tab_id: &TabId,
        captured_tree: &LayoutNode,
    ) -> crate::Result<compi_protocol::MutationReceipt> {
        for attempt in 0..8 {
            let current = client.workspace()?;
            let same_tree = current
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| &tab.id == tab_id)
                .is_some_and(|tab| &tab.layout == captured_tree);
            if current.server_id != mutation.server_id
                || current.server_generation != mutation.expected_generation
                || !same_tree
            {
                return Err("The split tree changed; divider drag cancelled".into());
            }
            // Preview PTY resizes advance metadata revisions without changing the tree.
            // Only an explicit rejection can be retried; a lost reply remains uncertain.
            mutation.expected_revision = current.revision;
            match client.submit_mutation(mutation.clone()) {
                Ok(receipt) => return Ok(receipt),
                Err(error)
                    if error
                        .downcast_ref::<compi_protocol::DaemonError>()
                        .is_some_and(|error| {
                            error.code == compi_protocol::ErrorCode::RevisionConflict
                        })
                        && attempt < 7 =>
                {
                    mutation.mutation_id = next_mutation_id();
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
        Err("Workspace kept changing while committing the divider".into())
    }

    /// The project new tabs and threads start in: the selected tab's, else the one used
    /// last, else Home.
    pub(super) fn new_tab_project(&self) -> compi_protocol::Project {
        let project = self
            .selected_tab()
            .map(|tab| tab.project.as_ref())
            .unwrap_or(self.state.last_project.as_ref());
        self.section_project(project)
    }

    /// The focused pane's folder in its own execution environment.
    fn focused_tab_folder(&self) -> Option<compi_protocol::Project> {
        let (environment, root) = match self.focused_pane_content() {
            Some(compi_protocol::PaneContent::Chat(chat)) => {
                (chat.environment.clone(), chat.folder.clone())
            }
            _ => self.chat_scope().ok()?,
        };
        Some(compi_protocol::Project { environment, root })
    }

    /// A terminal tab in the selected project, keeping the focused folder when it
    /// belongs there, including folders reached through a WSL link.
    fn create_terminal_tab(&mut self, cx: &mut Context<Self>) {
        self.create_project_tab(None, cx);
    }

    /// A thread draft in the selected project, keeping the focused folder and its
    /// execution environment when it belongs there.
    pub(super) fn create_thread_tab(
        &mut self,
        harness: compi_protocol::chat::ChatHarness,
        cx: &mut Context<Self>,
    ) {
        self.create_project_tab(Some(harness), cx);
    }

    fn create_project_tab(
        &mut self,
        harness: Option<compi_protocol::chat::ChatHarness>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.state.selected_session.clone() else {
            self.create_terminal(None);
            return;
        };
        let project = self.new_tab_project();
        if let Some(compi_protocol::PaneContent::Chat(chat)) = self.focused_pane_content()
            && chat.worktree.is_some()
        {
            // A new terminal from a worktree thread opens inside that worktree; a new
            // thread tab starts fresh in the parent project so parallel worktrees stay
            // independent.
            let place = if harness.is_none() {
                compi_protocol::Project {
                    environment: chat.environment.clone(),
                    root: chat.folder.clone(),
                }
            } else {
                project
            };
            self.new_project_tab(session, place, harness);
            return;
        }
        let Some(folder) = self.focused_tab_folder() else {
            self.new_project_tab(session, project, harness);
            return;
        };
        if self.is_home_project(&project) || crate::config::folder_in_project(&project, &folder) {
            self.new_project_tab(session, folder, harness);
            return;
        }
        // Project identity may name a WSL link by its Windows target. Resolve it off
        // the UI thread, but keep the original folder/environment for execution.
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let asked = folder.clone();
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    target
                        .connect()
                        .and_then(|mut client| {
                            client.resolve_project_folder(asked.environment, asked.root)
                        })
                        .ok()
                })
                .await;
            let place = resolved_tab_folder(project, folder, resolved.as_ref());
            this.update(cx, |this, cx| {
                this.new_project_tab(session, place, harness);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn new_project_tab(
        &mut self,
        session: SessionId,
        place: compi_protocol::Project,
        harness: Option<compi_protocol::chat::ChatHarness>,
    ) {
        let Some(harness) = harness else {
            self.new_project_terminal(session, &place);
            return;
        };
        self.mutate(
            WorkspaceMutation::CreateContentTab {
                session_id: session,
                label: String::new(),
                content: compi_protocol::PaneContent::Chat(crate::chat::new_chat(
                    harness,
                    place.environment,
                    place.root,
                    self.config.chat_prefer(harness),
                )),
            },
            true,
        );
    }

    fn create_terminal(&mut self, working_directory: Option<String>) {
        let Some(session_id) = self.state.selected_session.clone() else {
            self.open_overlay(
                Overlay::Text {
                    purpose: TextPurpose::CreateWorkspace,
                    title: "New workspace",
                },
                "",
            );
            return;
        };
        self.mutate(
            WorkspaceMutation::CreateTab {
                session_id,
                label: String::new(),
                cols: self.terminal_cols,
                rows: self.terminal_rows,
                working_directory,
            },
            true,
        );
    }

    /// Sends `steps` one after another off the UI thread, each made from the workspace
    /// as the daemon has it then; a step with nothing left to change is skipped.
    pub(super) fn submit_steps(&mut self, steps: Vec<Step>) {
        if steps.is_empty() || self.update_quiesced.load(Ordering::Acquire) {
            return;
        }
        if self.mutation_pending {
            self.global_error = Some("A workspace change is still pending".into());
            return;
        }
        self.mutation_pending = true;
        let sender = self.event_tx.clone();
        let target = self.target.clone();
        thread::spawn(move || {
            let result = (|| -> crate::Result<_> {
                let mut client = target.connect()?;
                let mut receipt = None;
                for step in steps {
                    let workspace = client.workspace()?;
                    let Some(operation) = step(&workspace) else {
                        continue;
                    };
                    receipt = Some(client.submit_mutation_rebasing(
                        MutationRequest {
                            server_id: workspace.server_id.clone(),
                            expected_generation: workspace.server_generation.clone(),
                            expected_revision: workspace.revision,
                            mutation_id: next_mutation_id(),
                            operation,
                            launch: None,
                        },
                        &workspace.sessions,
                    )?);
                }
                let receipt = receipt.ok_or("the workspace changed before the change was sent")?;
                Ok((client.workspace()?, receipt))
            })()
            .map_err(mutation_failure);
            sender.send(UiEvent::MutationFinished {
                result,
                select_created: false,
            });
        });
    }

    /// Opens `pending_open` once the workspace is there and no change is in flight: a
    /// folder as a terminal tab in it, a file in a Files tab of its own, rooted at its
    /// folder. A path on a WSL share opens in that distribution.
    fn open_pending(&mut self) {
        if self.mutation_pending
            || !self
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.initialized)
        {
            return;
        }
        let Some(path) = self.pending_open.take() else {
            return;
        };
        let Some(session_id) = self
            .state
            .selected_session
            .clone()
            .or_else(|| Some(self.workspace.as_ref()?.sessions.first()?.id.clone()))
        else {
            self.global_error = Some(format!("Open a workspace first to show {path}"));
            return;
        };
        let (environment, place) = super::open_with::system_content(&path);
        // Windows cannot follow a WSL symlink to a folder (it is neither file nor folder
        // through the share); a shell in that distribution can.
        if !std::path::Path::new(&path).is_file() {
            // A folder on a WSL share opens a shell in that distribution, at its Linux path.
            let (working_directory, distribution) = match environment {
                compi_protocol::ContentEnvironment::Wsl { distribution } => {
                    (place, Some(distribution))
                }
                compi_protocol::ContentEnvironment::Host => (path, None),
            };
            self.mutate_in(
                WorkspaceMutation::CreateTab {
                    session_id,
                    label: String::new(),
                    cols: self.terminal_cols,
                    rows: self.terminal_rows,
                    working_directory: Some(working_directory),
                },
                true,
                distribution,
            );
            return;
        }
        let root = std::path::Path::new(&place).parent().map_or_else(
            || place.clone(),
            |folder| folder.to_string_lossy().into_owned(),
        );
        let tab = compi_protocol::ContentTab::edit(place);
        self.mutate(
            WorkspaceMutation::CreateContentTab {
                session_id,
                label: String::new(),
                content: compi_protocol::PaneContent::Files(compi_protocol::FolderContent {
                    environment,
                    root,
                    tabs: vec![tab.clone()],
                    active: Some(tab),
                }),
            },
            true,
        );
    }

    fn accept_workspace(&mut self, workspace: WorkspaceSnapshot) {
        self.loading_surfaces = false;
        if self.workspace.as_ref().is_some_and(|old| {
            old.server_id == workspace.server_id
                && old.server_generation == workspace.server_generation
                && old.revision > workspace.revision
        }) {
            return;
        }
        let generation_changed = self
            .workspace
            .as_ref()
            .is_some_and(|old| old.server_generation != workspace.server_generation);
        if generation_changed {
            self.pane_zoom.clear_all();
            self.surface_names.clear();
        } else {
            self.surface_names.retain(|id, (lifetime, _, _)| {
                workspace
                    .surface(id)
                    .is_some_and(|surface| surface.process_lifetime_id == *lifetime)
            });
        }
        self.reconcile_pane_zoom(&workspace);
        let changed = self.workspace.as_ref().is_none_or(|old| {
            old.server_generation != workspace.server_generation
                || old.revision != workspace.revision
        });
        if changed {
            if generation_changed {
                for view in &mut self.surface_views {
                    view.stop.store(true, Ordering::Release);
                    if let Some(transport) = view.transport.take() {
                        transport.close();
                    }
                    view.discard_replica();
                }
            }
            let selected_id = self.selected_tab().map(|tab| tab.id.clone());
            if let Some(drag) = &mut self.divider_drag {
                let same_tree = selected_id
                    .as_ref()
                    .and_then(|id| {
                        workspace
                            .sessions
                            .iter()
                            .flat_map(|session| &session.tabs)
                            .find(|tab| &tab.id == id)
                    })
                    .is_some_and(|tab| tab.layout == drag.tree);
                if same_tree {
                    drag.revision = workspace.revision;
                } else {
                    self.divider_drag = None;
                    self.preview_layout = None;
                    self.global_error = Some(
                        "The layout changed in another window; the divider preview was cancelled"
                            .into(),
                    );
                }
            }
            let shell_focus = self.shell_focus();
            self.state.reconcile(self.workspace.as_ref(), &workspace);
            self.sidebar.workspace_changed();
            self.regions.workspace += 1;
            self.workspace = Some(workspace);
            self.sync_visible_views();
            self.views_settled(shell_focus);
            self.prune_content();
            self.refresh_unsaved_prompt();
            self.save_state();
        } else {
            // The same revision can still carry other surface details.
            if self.workspace.as_ref() != Some(&workspace) {
                self.regions.workspace += 1;
            }
            self.workspace = Some(workspace);
        }
        self.reap_retired_views();
    }

    fn handle_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        if let Some(id) = event.surface_worker() {
            if self
                .surface_views
                .iter()
                .any(|view| view.id == id && view.stop.load(Ordering::Acquire))
            {
                if let UiEvent::TabConnected { transport, .. } = event {
                    transport.close();
                }
                return;
            }
            if !self.surface_views.iter().any(|view| view.id == id) {
                let route = EVENT_ROUTES
                    .lock()
                    .ok()
                    .and_then(|routes| routes.get(&id).cloned());
                if let Some(route) = route
                    && !route.same_channel(&self.event_tx.0)
                {
                    let _ = route.try_send(event);
                }
                return;
            }
        }
        match event {
            UiEvent::LifecycleLoaded(result) => match result {
                Ok(status) => {
                    let details = format!(
                        "Restarting daemon {} (protocol {}) ends {} live surfaces and affects {} attached clients in instance {}.\n\n{}\n\nTerminals are not resumed automatically.",
                        status.product_version,
                        status.protocol_version,
                        status.live_surfaces.len(),
                        status.connected_clients.len(),
                        status.instance.as_deref().unwrap_or("default"),
                        status
                            .live_surfaces
                            .iter()
                            .map(|surface| format!(
                                "{} · lifetime {}",
                                surface.surface_id, surface.process_lifetime_id
                            ))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                    self.open_overlay(
                        Overlay::ConfirmDaemonRestart {
                            details,
                            revision: status.workspace_revision,
                            consent: status.consent(),
                        },
                        "",
                    );
                }
                Err(error) => {
                    self.global_error =
                        Some(format!("Could not safely restart the daemon: {error}"))
                }
            },
            UiEvent::SurfacesLoaded(_) if self.update_quiesced.load(Ordering::Acquire) => {}
            UiEvent::StateSaveFinished => {}
            UiEvent::ThemeLibraryReloaded {
                library,
                diagnostics,
            } => {
                self.adopt_theme_library(library, diagnostics);
            }
            UiEvent::AppearanceReloaded {
                appearance,
                favorites,
                ui_font,
                density,
                terminal_font,
                chat_text_size,
                file_text_size,
                ui_text_sizes,
                diagnostics,
            } => {
                self.pending_appearance_reload = Some((
                    appearance,
                    favorites,
                    ui_font,
                    density,
                    terminal_font,
                    chat_text_size,
                    file_text_size,
                    ui_text_sizes,
                ));
                self.config_diagnostics = diagnostics;
                self.global_warning =
                    diagnostic_warning(&self.config_diagnostics, &self.typography.diagnostics);
            }
            UiEvent::PerformanceSample(Ok(sample)) => self.performance.observe(sample),
            UiEvent::PerformanceSample(Err(error)) => self.performance.record_error(error),
            UiEvent::ImagePrepared {
                request,
                origin,
                result,
            } => self.accept_prepared_image(request, origin, result),
            UiEvent::ImageInspectorLoaded { request, result } => {
                self.accept_inspector_image(request, result)
            }
            UiEvent::ImageClipboardReady(result) => match result {
                Ok(image) => {
                    cx.write_to_clipboard(gpui::ClipboardEntry::Image(image).into());
                    self.image_notice = Some("Image copied".into());
                }
                Err(error) => self.image_notice = Some(error),
            },
            UiEvent::ImageOperationFinished(result) => {
                self.image_notice = Some(match result {
                    Ok(message) => message,
                    Err(error) => error,
                })
            }
            UiEvent::PaletteFilesSearched { request, result } => {
                self.palette_files_searched(request, result);
            }
            UiEvent::ProjectIconFound { project, icon } => {
                self.project_icons.found(project, icon, cx);
                self.regions.touch_sidebar();
            }
            UiEvent::PaletteProjectFilesSearched { request, result } => {
                self.palette_project_files_searched(request, result);
            }
            UiEvent::ContentListed {
                pane_id,
                root,
                parent,
                result,
            } => self.content_listed(&pane_id, &root, &parent, result),
            UiEvent::ContentFileRead {
                pane_id,
                path,
                result,
                backup,
            } => self.content_file_read(pane_id, path, result, backup, cx),
            UiEvent::ContentImageLoaded {
                pane_id,
                path,
                request,
                result,
            } => self.content_image_loaded(&pane_id, &path, request, result),
            UiEvent::LargeTextPart {
                pane_id,
                path,
                request,
                result,
            } => self.large_text_part(&pane_id, &path, request, result),
            UiEvent::ContentFileChecked {
                pane_id,
                path,
                known,
                result,
            } => self.content_file_checked(&pane_id, &path, &known, result),
            UiEvent::ContentFileSaved {
                pane_id,
                path,
                target,
                result,
            } => self.content_file_saved(pane_id, path, target, result, cx),
            UiEvent::Notes(event) => self.note_event(event, cx),
            UiEvent::UnsavedSaved(batch) => self.unsaved_saved(batch, cx),
            UiEvent::UnsavedBackupsListed(backups) => self.offer_backups(backups),
            UiEvent::PromptResponded {
                job,
                request,
                result,
            } => self.prompt_responded(job, request, result),
            UiEvent::ProgramStatusWatched { surfaces, chats } => {
                self.program_status.replace_all(surfaces, chats);
                self.regions.status += 1;
            }
            UiEvent::ProgramStatusChanged(status) => {
                self.notice_program_status(&status, cx);
                if self.program_status.status(&status.surface_id) != Some(&status) {
                    self.regions.status += 1;
                }
                self.program_status.update(status);
            }
            UiEvent::ChatProgramStatusChanged(status) => {
                self.notice_chat_program_status(&status, cx);
                if self.program_status.chat_records(&status.chat_id) != status.records.as_slice() {
                    self.regions.status += 1;
                }
                self.program_status.update_chat(status);
            }
            UiEvent::Monitor(event) => self.monitor_event(event),
            UiEvent::Chat(update) => self.chat_event(update, cx),
            UiEvent::SurfacesLoaded(Ok(workspace)) => {
                self.connection_error = None;
                self.accept_workspace(workspace);
            }
            UiEvent::DaemonRestarted(result) => {
                self.daemon_restarting = false;
                self.loading_surfaces = false;
                match result {
                    Ok(workspace) => {
                        self.global_error = None;
                        self.connection_error = None;
                        self.accept_workspace(workspace);
                        self.updates.refresh_review();
                    }
                    Err(error) => {
                        self.connection_error = Some(format!(
                            "Could not restart the daemon: {error}. Use Reconnect to retry."
                        ));
                    }
                }
            }
            UiEvent::SurfacesLoaded(Err(error)) => {
                self.loading_surfaces = false;
                self.connection_error =
                    Some(format!("Disconnected: {error}. Use Reconnect to retry."));
            }
            UiEvent::MutationFinished {
                result,
                select_created,
            } => {
                self.mutation_pending = false;
                self.preview_layout = None;
                self.divider_drag = None;
                let closing_focus = self.closing_focus.take();
                if !self.closing_panes.is_empty() {
                    self.closing_panes.clear();
                    for view in &mut self.surface_views {
                        view.closing = false;
                    }
                }
                match result {
                    Ok((workspace, receipt)) => {
                        self.global_error = None;
                        self.view_mutation_finished(Some(&receipt), cx);
                        self.accept_workspace(workspace);
                        self.remote_split_finished(Some(&receipt));
                        if select_created {
                            if let Some(tab) = receipt.affected_tabs.first() {
                                self.select_terminal(tab.clone(), true);
                            } else if let Some(session) = receipt.affected_sessions.first() {
                                if let Some(workspace) = &self.workspace {
                                    self.state.select_session(workspace, session);
                                }
                                self.sync_visible_views();
                                self.save_state();
                            }
                            if let Some(pane) = receipt.affected_panes.last() {
                                self.focus_pane(pane.clone());
                            }
                        }
                        self.sidebar_mutation_finished(Some(&receipt), cx);
                        self.draft_mutation_finished(Some(&receipt), cx);
                        self.worktree_close_finished(Some(&receipt.mutation_id), cx);
                    }
                    Err(error) => {
                        self.global_error = Some(error);
                        self.view_mutation_finished(None, cx);
                        self.refresh_surfaces(false);
                        self.remote_split_finished(None);
                        self.sidebar_mutation_finished(None, cx);
                        self.draft_mutation_finished(None, cx);
                        self.worktree_close_finished(None, cx);
                        // The pane stays: the keyboard returns to it with the old layout.
                        if let Some(pane) = closing_focus {
                            self.focus_pane(pane);
                        }
                    }
                }
                self.open_pending();
            }
            UiEvent::TabConnected { tab_id, transport } => {
                let status = self
                    .surface_views
                    .iter()
                    .find(|view| view.id == tab_id)
                    .and_then(|view| self.workspace.as_ref()?.surface(&view.surface_id))
                    .map(|surface| (surface.status, surface.exit_code));
                let ready_probe = self
                    .ready_probe_marker
                    .clone()
                    .filter(|_| self.ready_probe_sent_at.is_none());
                if ready_probe.is_some() {
                    self.ready_probe_sent_at = Some(Instant::now());
                }
                let remote_input = self.take_remote_input(tab_id);
                if let Some(view) = self.surface_view_mut(tab_id) {
                    if view.stop.load(Ordering::Acquire) {
                        transport.close();
                        return;
                    }
                    view.transport = Some(transport);
                    view.state = match status {
                        Some((SurfaceStatus::Exited, code)) => {
                            ConnectionState::Exited(code.unwrap_or(0))
                        }
                        Some((SurfaceStatus::Failed, _)) => ConnectionState::Failed,
                        _ if matches!(view.state, ConnectionState::Exited(_)) => view.state,
                        _ => ConnectionState::Attached,
                    };
                    view.error = None;
                    view.send(ClientMessage::Resize {
                        cols: view.cols,
                        rows: view.rows,
                    });
                    if let Some(marker) = ready_probe {
                        view.send(ClientMessage::Input {
                            data: format!("printf '%s\\n' '{marker}'\n").into_bytes(),
                            latency_id: None,
                            alternate_scroll: false,
                        });
                    }
                    if let Some(data) = remote_input {
                        view.send(ClientMessage::Input {
                            data,
                            latency_id: None,
                            alternate_scroll: false,
                        });
                    }
                }
            }
            UiEvent::TabScreen { tab_id, message } => {
                let clipboard = match &message {
                    ScreenMessage::Delta { delta } => delta.clipboard_writes.last().cloned(),
                    _ => None,
                };
                let shell_action = match &message {
                    ScreenMessage::Delta { delta } => delta.shell_action,
                    _ => None,
                };
                let images_changed = match &message {
                    ScreenMessage::Snapshot { .. } => true,
                    ScreenMessage::Delta { delta } => {
                        delta.images.is_some() || delta.placements.is_some()
                    }
                };
                let latency = match &message {
                    ScreenMessage::Delta { delta } => delta.latency_ids.clone(),
                    _ => Vec::new(),
                };
                let status = self
                    .surface_views
                    .iter()
                    .find(|view| view.id == tab_id)
                    .and_then(|view| self.workspace.as_ref()?.surface(&view.surface_id))
                    .map(|surface| (surface.status, surface.exit_code));
                let restore = self
                    .surface_views
                    .iter()
                    .find(|view| view.id == tab_id)
                    .filter(|view| {
                        view.mirror.snapshot().is_none()
                            && matches!(&message, ScreenMessage::Snapshot { .. })
                    })
                    .and_then(|view| {
                        let workspace = self.workspace.as_ref()?;
                        let identity = compi_protocol::TerminalIdentity {
                            server_id: workspace.server_id.clone(),
                            server_generation: workspace.server_generation.clone(),
                            surface_id: view.surface_id.clone(),
                            process_lifetime_id: view.lifetime.clone(),
                        };
                        Some((view.surface_id.clone(), identity))
                    })
                    .and_then(|(id, identity)| {
                        self.state
                            .viewports
                            .remove(id.as_str())
                            .map(|saved| (saved, identity))
                    });
                let ready_probe_marker = self.ready_probe_marker.clone();
                let mut ready_probe_observed = false;
                let mut observed_directory = None;
                if let Some(view) = self.surface_view_mut(tab_id) {
                    let incoming_directory = match &message {
                        ScreenMessage::Snapshot { snapshot } => {
                            snapshot.current_directory.as_deref()
                        }
                        ScreenMessage::Delta { delta } => delta.current_directory.as_deref(),
                    };
                    let directory_changed = incoming_directory.is_some()
                        && view
                            .mirror
                            .snapshot()
                            .and_then(|old| old.current_directory.as_deref())
                            != incoming_directory;
                    if let ScreenMessage::Delta { delta } = &message
                        && let Some(old) = view.mirror.snapshot()
                    {
                        if delta.sequence != old.sequence.saturating_add(1) {
                            view.send(ClientMessage::RequestSnapshot);
                            return;
                        }
                        let changed_geometry = old.cols != delta.cols || old.rows != delta.rows;
                        if changed_geometry {
                            view.selection = None;
                            view.selecting = false;
                            // A pending reprint is still found by its words at the new size.
                            view.resized_at = Some(Instant::now());
                        }
                        // A resize and the reprint it prompts move rows, not output.
                        let resized = view
                            .resized_at
                            .is_some_and(|at| at.elapsed() < crate::viewport::RESIZE_REPRINT_GRACE);
                        if let Some(ScrollbackChange::Append { evicted, rows }) = &delta.scrollback
                        {
                            let (offset, selection) = crate::viewport::follow_append(
                                old.scrollback.len(),
                                *evicted as usize,
                                rows.len(),
                                view.scroll_offset,
                                view.selection,
                            );
                            if selection.is_none() {
                                view.selecting = false;
                            }
                            view.selection = selection;
                            // A pending reprint is found by its text once applied.
                            if view.pending_scroll.is_none() && view.scroll_offset > 0 {
                                if !resized {
                                    view.new_lines = view.new_lines.saturating_add(rows.len());
                                }
                                view.scroll_offset = offset;
                            }
                        } else if view.pending_scroll.is_none()
                            && let Some(ScrollbackChange::Replace { rows }) = &delta.scrollback
                        {
                            let history = rows.as_slice();
                            if !crate::viewport::extends(&old.scrollback, history) {
                                // Absolute selection coordinates are uncertain after a rewrite.
                                view.selection = None;
                                view.selecting = false;
                            }
                            let offset = crate::viewport::anchored_scroll_offset(
                                (&old.scrollback, usize::from(old.cols)),
                                (history, usize::from(delta.cols)),
                                view.scroll_offset,
                            );
                            match offset {
                                Some(offset) => {
                                    if !resized {
                                        view.new_lines = view.new_lines.saturating_add(
                                            offset.saturating_sub(view.scroll_offset),
                                        );
                                    }
                                    view.scroll_offset = offset;
                                }
                                None => {
                                    if history.len() < old.scrollback.len() {
                                        let grace = if resized {
                                            crate::viewport::RESIZE_REPRINT_GRACE
                                        } else {
                                            crate::viewport::REPRINT_GRACE
                                        };
                                        view.pending_scroll = crate::viewport::PendingScroll::new(
                                            &view.mirror,
                                            view.scroll_offset,
                                            Instant::now(),
                                            grace,
                                        );
                                    }
                                    view.scroll_offset = 0;
                                    if view.pending_scroll.is_none() {
                                        view.new_lines = 0;
                                    }
                                }
                            }
                        }
                    }
                    if let ScreenMessage::Snapshot { snapshot } = &message {
                        view.viewport_fingerprint = None;
                        let valid = view.mirror.snapshot().is_some_and(|old| {
                            old.cols == snapshot.cols
                                && old.rows == snapshot.rows
                                && old.scrollback == snapshot.scrollback
                                && old.cells == snapshot.cells
                        });
                        let resized_offset = view.mirror.snapshot().and_then(|old| {
                            (old.cols != snapshot.cols || old.rows != snapshot.rows)
                                .then(|| {
                                    crate::viewport::anchored_scroll_offset(
                                        (&old.scrollback, usize::from(old.cols)),
                                        (&snapshot.scrollback, usize::from(snapshot.cols)),
                                        view.scroll_offset,
                                    )
                                })
                                .flatten()
                        });
                        if !valid {
                            view.selection = None;
                            view.scroll_offset = resized_offset.unwrap_or(0);
                            if resized_offset.is_none() {
                                view.new_lines = 0;
                            }
                            view.pending_scroll = None;
                            view.selecting = false;
                        }
                    }
                    if matches!(view.mirror.apply(message), MirrorApply::Gap { .. }) {
                        view.send(ClientMessage::RequestSnapshot);
                        return;
                    }
                    if let Some(pending) = &view.pending_scroll {
                        if let Some((offset, added)) = view.mirror.snapshot().and_then(|snapshot| {
                            pending.recover(&snapshot.scrollback, usize::from(snapshot.cols))
                        }) {
                            view.scroll_offset = offset;
                            // Rows a resize's reprint added below are not new output.
                            let resized = view.resized_at.is_some_and(|at| {
                                at.elapsed() < crate::viewport::RESIZE_REPRINT_GRACE
                            });
                            if !resized {
                                view.new_lines = view.new_lines.saturating_add(added);
                            }
                            view.pending_scroll = None;
                        } else if pending.expired(Instant::now()) {
                            view.pending_scroll = None;
                            view.scroll_offset = 0;
                            view.new_lines = 0;
                        }
                    }
                    if let Some((saved, identity)) = restore {
                        view.restore_viewport(saved, &identity);
                    }
                    if view
                        .mirror
                        .snapshot()
                        .is_some_and(|snapshot| snapshot.modes.alternate_screen)
                    {
                        view.scroll_offset = 0;
                        view.new_lines = 0;
                        view.pending_scroll = None;
                        view.selection = None;
                        view.selecting = false;
                    }
                    view.scroll_offset = view.scroll_offset.min(view.max_scroll_offset());
                    view.state = match status {
                        Some((SurfaceStatus::Exited, code)) => {
                            ConnectionState::Exited(code.unwrap_or(0))
                        }
                        Some((SurfaceStatus::Failed, _)) => ConnectionState::Failed,
                        _ if matches!(view.state, ConnectionState::Exited(_)) => view.state,
                        _ => ConnectionState::Attached,
                    };
                    if let Some(started_at) = view.diagnostic_started_at
                        && !view.diagnostic_screen_logged
                        && view.mirror.snapshot().is_some_and(|snapshot| {
                            snapshot.cells.iter().any(|row| {
                                row.cells.iter().any(|cell| !cell.text.trim().is_empty())
                            })
                        })
                    {
                        view.diagnostic_screen_logged = true;
                        perf::log_surface_startup_stage(
                            &view.surface_id,
                            &view.lifetime,
                            "client_first_nonempty_screen",
                            started_at.elapsed(),
                        );
                    }
                    view.images_dirty |= images_changed;
                    ready_probe_observed = ready_probe_marker.as_deref().is_some_and(|marker| {
                        snapshot_contains_marker(view.mirror.snapshot(), marker)
                    });
                    if directory_changed {
                        observed_directory = view
                            .mirror
                            .snapshot()
                            .and_then(|snapshot| snapshot.current_directory.clone());
                    }
                }
                if let Some(view) = self.surface_views.iter().find(|view| view.id == tab_id) {
                    cache_surface_name(&mut self.surface_names, view);
                }
                if let Some(path) = observed_directory.as_deref() {
                    self.note_onedrive_folder(path, cx);
                }
                if let Some(path) = observed_directory
                    && self.state.project_history.record(&path)
                {
                    self.save_state();
                }
                if let Some(action) = shell_action
                    && let Some(pane_id) = self
                        .surface_views
                        .iter()
                        .find(|view| view.id == tab_id)
                        .map(|view| view.pane_id.clone())
                {
                    if self.overlay.is_some() {
                        self.reply_to_shell(&pane_id, None);
                        self.global_error =
                            Some("Close the active dialog before browsing directories".into());
                    } else {
                        self.focus_pane(pane_id.clone());
                        match action {
                            compi_protocol::ShellAction::BrowseFiles => {
                                self.browse_from_shell(pane_id)
                            }
                            compi_protocol::ShellAction::JumpProject => {
                                self.open_shell_project_jump()
                            }
                        }
                    }
                }
                self.ready_probe_render_pending |= ready_probe_observed;
                if self.focused_view == Some(tab_id)
                    && matches!(
                        self.config.clipboard_policy,
                        crate::config::ClipboardPolicy::Allow
                    )
                    && let Some(text) = clipboard
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                self.pending_present_latency_ids.extend(latency);
                if !self.first_snapshot_logged {
                    self.first_snapshot_logged = true;
                    log_startup_metric("first_terminal_frame_ms", self.started_at.elapsed());
                }
            }
            UiEvent::KittyImageDecoded {
                tab_id,
                image_id,
                generation,
                result,
            } => {
                if let Some(view) = self.surface_view_mut(tab_id)
                    && view.image_pending.get(&image_id) == Some(&generation)
                {
                    view.image_pending.remove(&image_id);
                    view.images_dirty = true;
                    match result {
                        Ok(image) => {
                            let bytes = decoded_image_bytes(&image);
                            if view
                                .image_cache_bytes
                                .checked_add(bytes)
                                .is_none_or(|total| total > SURFACE_IMAGE_CACHE_LIMIT)
                            {
                                view.image_capacity_rejected.insert(image_id);
                                view.image_error = Some("Visible images exceed this pane's 64 MiB decoded cache. Original image data is retained.".into());
                            } else {
                                view.image_cache_bytes += bytes;
                                view.image_cache.insert(image_id, (generation, image));
                                if view.image_rejected.is_empty() {
                                    view.image_error = None;
                                }
                            }
                        }
                        Err(error) => {
                            view.image_rejected.insert(image_id, generation);
                            view.image_error = Some(format!("Image {image_id}: {error}"));
                        }
                    }
                }
            }
            UiEvent::TabControl { tab_id, message } => match message {
                ServerMessage::SurfaceExited { exit_code, .. } => {
                    if let Some(view) = self.surface_view_mut(tab_id) {
                        view.state = ConnectionState::Exited(exit_code);
                        // Exit releases the live controller. Reattach once for the
                        // authoritative final grid and read-only resize/history operations.
                        view.stop.store(true, Ordering::Release);
                        if let Some(transport) = view.transport.take() {
                            transport.close();
                        }
                        view.final_attachment_attempted = false;
                    }
                    self.refresh_surfaces(false);
                }
                ServerMessage::Error { code, message, .. } => {
                    if let Some(view) = self.surface_view_mut(tab_id) {
                        view.runtime_unavailable |= view.stop.load(Ordering::Acquire)
                            && matches!(
                                code,
                                compi_protocol::ErrorCode::SurfaceUnavailable
                                    | compi_protocol::ErrorCode::SurfaceNotFound
                            );
                        view.error = Some(PaneError {
                            code: Some(code),
                            message,
                        });
                        if !matches!(view.state, ConnectionState::Exited(_)) {
                            view.state = ConnectionState::Failed;
                        }
                    }
                    self.refresh_surfaces(false);
                }
                _ => {}
            },
            UiEvent::TabDisconnected { tab_id, error } => {
                if let Some(view) = self.surface_view_mut(tab_id) {
                    view.transport = None;
                    view.error = Some(error);
                    if !matches!(view.state, ConnectionState::Exited(_)) {
                        view.state = if view
                            .error
                            .as_ref()
                            .is_some_and(|error| error.code.is_some())
                        {
                            ConnectionState::Failed
                        } else {
                            ConnectionState::Disconnected
                        };
                    }
                }
            }
        }
    }

    fn sync_visible_views(&mut self) {
        if self.update_quiesced.load(Ordering::Acquire) {
            return;
        }
        self.capture_viewports();
        let mut leaves = Vec::new();
        if let Some(tab) = self.selected_tab() {
            collect_leaves(&tab.layout, &mut leaves);
        }
        // Only terminals attach; content panes have no surface to observe.
        let mut leaves: Vec<(PaneId, SurfaceId)> = leaves
            .into_iter()
            .filter_map(|(pane, surface)| Some((pane, surface?)))
            .collect();
        // Floating panes stay attached while another tab or workspace is selected.
        for float in self.floating_leaves() {
            if let LayoutNode::Pane {
                pane_id,
                surface_id,
                ..
            } = float
                && !leaves.iter().any(|(pane, _)| pane == &pane_id)
            {
                leaves.push((pane_id, surface_id));
            }
        }
        let wanted: HashSet<_> = leaves.iter().map(|(_, surface)| surface.clone()).collect();
        let Some(workspace) = &self.workspace else {
            return;
        };
        for view in &mut self.surface_views {
            if !wanted.contains(&view.surface_id) {
                if workspace.surface(&view.surface_id).is_some() {
                    cache_surface_name(&mut self.surface_names, view);
                }
                view.stop.store(true, Ordering::Release);
                if let Some(transport) = view.transport.take() {
                    transport.close();
                }
                if let Ok(mut routes) = EVENT_ROUTES.lock() {
                    routes.remove(&view.id);
                }
                if workspace.surface(&view.surface_id).is_some_and(|surface| {
                    matches!(
                        surface.status,
                        SurfaceStatus::Starting | SurfaceStatus::Running
                    )
                }) {
                    view.discard_replica();
                }
            }
        }
        let metrics = self.metrics();
        self.surface_views.retain(|view| {
            workspace.surface(&view.surface_id).is_some_and(|surface| {
                wanted.contains(&view.surface_id)
                    || !view.closed.load(Ordering::Acquire)
                    || matches!(
                        surface.status,
                        SurfaceStatus::Ending
                            | SurfaceStatus::Exited
                            | SurfaceStatus::Failed
                            | SurfaceStatus::Lost
                    )
            })
        });
        for (pane_id, surface_id) in leaves {
            let Some(surface) = workspace.surface(&surface_id) else {
                continue;
            };
            let dimensions = self
                .float_layouts
                .iter()
                .find(|float| float.pane.pane_id == pane_id)
                .map(|float| &float.pane)
                .or_else(|| {
                    self.layout
                        .as_ref()
                        .and_then(|layout| layout.pane(&pane_id))
                })
                .map(|pane| pane.grid_size(metrics))
                .unwrap_or((self.terminal_cols, self.terminal_rows));
            let existing = self
                .surface_views
                .iter()
                .position(|view| view.surface_id == surface_id);
            let index = if let Some(index) = existing {
                index
            } else {
                self.surface_views.push(SurfaceView {
                    id: NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
                    pane_id: pane_id.clone(),
                    surface_id: surface_id.clone(),
                    lifetime: surface.process_lifetime_id.clone(),
                    stop: Arc::new(AtomicBool::new(true)),
                    closed: Arc::new(AtomicBool::new(true)),
                    mirror: ScreenMirror::default(),
                    state: ConnectionState::Connecting,
                    closing: self.closing_panes.contains(&pane_id),
                    error: None,
                    final_attachment_attempted: false,
                    runtime_unavailable: false,
                    diagnostic_started_at: None,
                    diagnostic_screen_logged: false,
                    diagnostic_frame_logged: false,
                    transport: None,
                    scroll_offset: 0,
                    new_lines: 0,
                    pending_scroll: None,
                    resized_at: None,
                    wheel: input::WheelAccumulator::default(),
                    history_glide: HistoryGlide::default(),
                    selection: None,
                    selecting: false,
                    mouse_reporting_down: false,
                    image_cache: HashMap::new(),
                    image_pending: HashMap::new(),
                    image_rejected: HashMap::new(),
                    image_sources: HashMap::new(),
                    visible_images: HashSet::new(),
                    image_capacity_rejected: HashSet::new(),
                    image_viewport: None,
                    images_dirty: true,
                    image_retry: false,
                    image_cache_bytes: 0,
                    image_error: None,
                    row_render_cache: Arc::new(Mutex::new(RowRenderCache::default())),
                    viewport_fingerprint: None,
                    cols: dimensions.0,
                    rows: dimensions.1,
                });
                self.surface_views.len() - 1
            };
            let view = &mut self.surface_views[index];
            if view.lifetime != surface.process_lifetime_id {
                view.stop.store(true, Ordering::Release);
                if let Some(transport) = view.transport.take() {
                    transport.close();
                }
                view.discard_replica();
                view.lifetime = surface.process_lifetime_id.clone();
                view.state = ConnectionState::Connecting;
                view.final_attachment_attempted = false;
                view.runtime_unavailable = false;
                view.error = None;
            }
            if view.runtime_unavailable {
                continue;
            }
            if matches!(surface.status, SurfaceStatus::Lost | SurfaceStatus::Failed) {
                view.stop.store(true, Ordering::Release);
                if let Some(transport) = view.transport.take() {
                    transport.close();
                }
                if let Some(message) = &surface.error {
                    view.error = Some(PaneError {
                        code: Some(compi_protocol::ErrorCode::SurfaceUnavailable),
                        message: message.clone(),
                    });
                }
                view.state = if surface.status == SurfaceStatus::Lost {
                    ConnectionState::Exited(surface.exit_code.unwrap_or(0))
                } else {
                    ConnectionState::Failed
                };
                continue;
            }
            if surface.status == SurfaceStatus::Exited {
                view.state = ConnectionState::Exited(surface.exit_code.unwrap_or(0));
                if view.stop.load(Ordering::Acquire) && view.final_attachment_attempted {
                    continue;
                }
            }
            if view.stop.load(Ordering::Acquire) {
                if let Ok(mut routes) = EVENT_ROUTES.lock() {
                    routes.remove(&view.id);
                }
                view.id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);
                view.stop = Arc::new(AtomicBool::new(false));
                view.state = if surface.status == SurfaceStatus::Exited {
                    view.final_attachment_attempted = true;
                    ConnectionState::Exited(surface.exit_code.unwrap_or(0))
                } else if matches!(view.state, ConnectionState::Exited(_)) {
                    view.final_attachment_attempted = true;
                    view.state
                } else if view.mirror.snapshot().is_some() {
                    ConnectionState::Reconnecting
                } else {
                    ConnectionState::Connecting
                };
                view.diagnostic_started_at = perf::enabled().then(Instant::now);
                view.diagnostic_screen_logged = false;
                view.diagnostic_frame_logged = false;
                view.image_pending.clear();
                if let Ok(mut routes) = EVENT_ROUTES.lock() {
                    routes.insert(view.id, self.event_tx.0.clone());
                }
                let previous_closed = view.closed.clone();
                view.closed = Arc::new(AtomicBool::new(false));
                spawn_tab_worker(
                    view.id,
                    surface_id,
                    view.cols,
                    view.rows,
                    self.event_tx.clone(),
                    self.target.clone(),
                    WorkerLifecycle {
                        stop: view.stop.clone(),
                        previous_closed,
                        closed: view.closed.clone(),
                        update_quiesced: self.update_quiesced.clone(),
                        connection_guard: self.update_connection_guard.clone(),
                        lifetime: view.lifetime.clone(),
                        diagnostic_started_at: view.diagnostic_started_at,
                    },
                );
            }
        }
        self.focused_view = self.state.focused_pane(workspace).and_then(|pane| {
            self.surface_views
                .iter()
                .find(|view| &view.pane_id == pane)
                .map(|view| view.id)
        });
    }

    fn select_terminal(&mut self, id: TabId, restore: bool) {
        self.close_file_tree();
        self.report_focus(false);
        if let Some(workspace) = &self.workspace {
            if restore {
                self.state.restore_tab(workspace, &id);
            } else {
                self.state.select_tab(workspace, &id);
            }
        }
        // A tab whose project is not known yet leaves the one used last.
        if let Some(project) = self.tab_by_id(&id).and_then(|tab| tab.project.clone()) {
            self.state.last_project = Some(self.section_project(Some(&project)));
        }
        self.unfold_for(&id);
        self.workspace_scroll.set_offset(point(px(0.0), px(0.0)));
        self.sync_visible_views();
        self.save_state();
        if let Some(index) = self.strip_index(&id) {
            // The strip scrolls at its next layout, which only a draw of it runs.
            self.tab_scroll_handle.scroll_to_item(index);
            self.regions.touch_tab_strip();
        }
    }

    fn hide_terminal(&mut self, id: &TabId) {
        if let Some(workspace) = &self.workspace {
            self.state.hide_tab(workspace, id);
        }
        self.sync_visible_views();
        self.save_state();
    }

    fn focus_pane(&mut self, pane: PaneId) {
        if self.focused_view().is_some_and(|view| view.pane_id == pane) {
            return;
        }
        if self
            .file_tree
            .as_ref()
            .is_some_and(|tree| tree.pane_id != pane)
        {
            self.close_file_tree();
        }
        let floating = self.state.is_floating(&pane);
        let tab_id = self.selected_tab().map(|tab| tab.id.clone());
        self.report_focus(false);
        if let Some(workspace) = &self.workspace {
            self.state.focus_pane(workspace, &pane);
        }
        if !floating && let Some(tab_id) = &tab_id {
            self.pane_zoom.retarget(tab_id, pane.clone());
        }
        self.focused_view = self
            .surface_views
            .iter()
            .find(|view| view.pane_id == pane)
            .map(|view| view.id);
        self.report_focus(self.overlay.is_none());
        if floating {
            // Floats sit outside the scrolled split canvas; nothing to reveal.
        } else if self.pane_zoomed() {
            self.workspace_scroll.set_offset(point(px(0.0), px(0.0)));
        } else if let Some(layout) = &self.layout {
            let offset = self.workspace_scroll.offset();
            let cursor = self
                .focused_view()
                .and_then(|view| view.mirror.snapshot())
                .and_then(|snapshot| {
                    layout.pane(&pane).map(|geometry| layout::Rect {
                        x: geometry.canvas.x
                            + f32::from(snapshot.cursor.col) * self.typography.cell_width,
                        y: geometry.canvas.y
                            + f32::from(snapshot.cursor.row) * self.typography.cell_height,
                        width: self.typography.cell_width,
                        height: self.typography.cell_height,
                    })
                });
            let reveal = layout.reveal_pane(
                &pane,
                cursor,
                layout::Point {
                    x: -f32::from(offset.x),
                    y: -f32::from(offset.y),
                },
            );
            self.workspace_scroll
                .set_offset(point(px(-reveal.x), px(-reveal.y)));
        }
        self.save_state();
    }

    /// One device pixel, so split and sidebar seams stay crisp at every display scale.
    fn seam_width(&self) -> f32 {
        1.0 / positive_scale(self.typography_scale)
    }

    /// The surface behind panes and tabs: the app background, or in Comfy the terminal
    /// background darkened so islands read against it by tone alone, whatever the
    /// themes: they rest without an edge line.
    /// Terminal colours themselves are never changed.
    fn canvas_color(&self) -> u32 {
        if !self.comfy() {
            return self.colors().background;
        }
        let terminal = self.terminal_theme.terminal().background & 0x00ff_ffff;
        crate::color_math::step_lstar(
            terminal,
            if crate::color_math::is_dark(terminal) {
                -5.5
            } else {
                -4.0
            },
        )
    }

    /// Comfy's canvas tone at the window's background opacity, painted around the
    /// islands but never under them: `holes` (rounded by `PANE_RADIUS`) are cut out, so
    /// a translucent canvas follows the opacity setting without doubling up behind a
    /// translucent pane or sidebar.
    fn comfy_canvas(
        &self,
        holes: impl Fn(Bounds<Pixels>) -> Vec<Bounds<Pixels>> + 'static,
    ) -> impl IntoElement {
        let fill = material_color(self.canvas_color(), self.effective_background_opacity());
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let mut path = PathBuilder::fill().with_style(gpui::PathStyle::Fill(
                    gpui::FillOptions::default().with_fill_rule(gpui::FillRule::EvenOdd),
                ));
                rounded_rect_path(&mut path, bounds, 0.0);
                for hole in holes(bounds) {
                    rounded_rect_path(&mut path, hole, PANE_RADIUS);
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, fill);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Logical width the sidebar takes when open: the device-aligned sidebar plus its seam.
    pub(super) fn sidebar_full_extent(&self) -> f32 {
        let scale = positive_scale(self.typography_scale);
        let width = (self.sidebar_width * scale).round() / scale;
        // Comfy insets the sidebar island by a gutter; the panes' own margin is the gap
        // to its right. Compact keeps a flush sidebar with a one-device-pixel seam.
        if self.comfy() {
            PANE_GUTTER + width
        } else {
            width + self.seam_width()
        }
    }

    /// Logical width left of the terminal area: the open sidebar's extent, or 0 when closed.
    fn sidebar_extent(&self) -> f32 {
        if self.sidebar_open {
            self.sidebar_full_extent()
        } else {
            0.0
        }
    }

    fn comfy(&self) -> bool {
        self.config.density == crate::theme::WorkspaceDensity::Comfy
    }

    fn metrics(&self) -> LayoutMetrics {
        let comfy = self.comfy();
        LayoutMetrics {
            cell_width: self.typography.cell_width,
            line_height: self.typography.cell_height,
            padding_x: TERMINAL_PADDING,
            padding_y: TERMINAL_PADDING,
            pane_chrome_height: 0.0,
            divider_thickness: if comfy {
                PANE_GUTTER
            } else {
                self.seam_width()
            },
            margin: if comfy { PANE_GUTTER } else { 0.0 },
            scale_factor: self.typography_scale,
        }
    }

    /// Lays the panes out for the window as it is now; returns whether another frame
    /// is owed (a landing plays, or a resize waits). Nothing is computed while the inputs
    /// of the last settled pass hold.
    fn rebuild_layout(&mut self, window: &Window, force: bool) -> bool {
        let now = Instant::now();
        let reduced = motion::reduced();
        let moving = self.motion.landing() || self.motion.sidebar_moving(now, reduced);
        if self
            .regions
            .layout
            .holds(&self.layout_key(window), force, moving)
        {
            return false;
        }
        self.follow_shown_layout();
        let sidebar_moving = self.motion.advance_sidebar(now, reduced);
        let (viewport_width, viewport_height) = logical_viewport_dimensions(window);
        let metrics = self.metrics();
        let available = layout::Size {
            width: (viewport_width - self.sidebar_extent()).max(1.0),
            height: (viewport_height - CHROME_HEIGHT).max(1.0),
        };
        self.float_area = available;
        self.float_layouts = self.compute_float_layouts(available, metrics);
        // Floating panes leave the selected tab's split for this window only; their
        // siblings fill the space and divider addresses still target the saved tree.
        let tiled = self.selected_tab().and_then(|tab| {
            let tree = self.preview_layout.as_ref().unwrap_or(&tab.layout);
            let floating = |pane: &PaneId| self.state.is_floating(pane);
            let pruned = if self
                .state
                .floating
                .iter()
                .any(|float| layout_contains_pane(tree, &float.pane_id))
            {
                std::borrow::Cow::Owned(layout::without_panes(tree, &floating)?)
            } else {
                std::borrow::Cow::Borrowed(tree)
            };
            let mut layout = layout::compute_layout(&pruned, available, metrics);
            if layout.has_overflow() {
                layout = layout::compute_layout(
                    &pruned,
                    layout::Size {
                        width: (available.width - 8.0).max(1.0),
                        height: (available.height - 8.0).max(1.0),
                    },
                    metrics,
                );
            }
            if matches!(pruned, std::borrow::Cow::Owned(_)) {
                for divider in &mut layout.dividers {
                    divider.path = layout::saved_path(tree, &divider.path, &floating);
                }
            }
            Some((tab.id.clone(), layout))
        });
        let zoom_layout = tiled.as_ref().and_then(|(tab_id, layout)| {
            let pane = layout.pane(self.pane_zoom.pane(tab_id)?)?;
            let tree = leaf_node(&self.selected_tab()?.layout, &pane.pane_id)?;
            Some(layout::compute_layout(tree, available, metrics))
        });
        if zoom_layout.is_none()
            && let Some(tab_id) = self.selected_tab().map(|tab| tab.id.clone())
        {
            self.pane_zoom.clear(&tab_id);
        }
        // A landing interpolates drawn rects only; shells resize once, as it ends.
        let float_layouts = &self.float_layouts;
        let motion = self.motion.advance(
            || {
                zoom_layout
                    .as_ref()
                    .or(tiled.as_ref().map(|(_, layout)| layout))
                    .into_iter()
                    .flat_map(|layout| {
                        layout
                            .panes
                            .iter()
                            .map(|pane| (pane.pane_id.clone(), pane.rect))
                    })
                    .chain(
                        float_layouts
                            .iter()
                            .map(|float| (float.pane.pane_id.clone(), float.frame)),
                    )
                    .collect()
            },
            Instant::now(),
        );
        let landing = motion == motion::MotionStep::Landing;
        // A moving divider lets content re-measure and shells reflow at most every
        // `DIVIDER_SETTLE`; its release forces both.
        if let (Some(drag), Some((_, layout))) = (&mut self.divider_drag, &tiled)
            && (force || drag.settled.0.elapsed() >= DIVIDER_SETTLE)
        {
            drag.settled = (Instant::now(), settled_sizes(layout));
        }
        let throttle = if self.divider_drag.is_some() {
            DIVIDER_SETTLE
        } else {
            Duration::from_millis(32)
        };
        let resize_due = !landing
            && (force
                || motion == motion::MotionStep::Landed
                || self.last_resize.elapsed() >= throttle);
        let mut needs_frame = landing || sidebar_moving;
        let tiled_panes = tiled.as_ref().map_or(&[][..], |(_, layout)| &layout.panes);
        let geometries = tiled_panes
            .iter()
            .map(|pane| {
                zoom_layout
                    .as_ref()
                    .and_then(|zoom| zoom.pane(&pane.pane_id))
                    .unwrap_or(pane)
            })
            .chain(self.float_layouts.iter().map(|float| &float.pane));
        for geometry in geometries {
            let (cols, rows) = geometry.grid_size(metrics);
            let Some(view) = self
                .surface_views
                .iter_mut()
                .find(|view| view.pane_id == geometry.pane_id)
            else {
                continue;
            };
            if (view.cols, view.rows) == (cols, rows) {
                continue;
            }
            if resize_due {
                view.cols = cols;
                view.rows = rows;
                view.send(ClientMessage::Resize { cols, rows });
            } else {
                needs_frame = true;
            }
        }
        if resize_due {
            self.last_resize = Instant::now();
        }
        if let Some(dimensions) = self.focused_view().map(|view| (view.cols, view.rows)) {
            self.terminal_cols = dimensions.0;
            self.terminal_rows = dimensions.1;
        }
        self.layout = tiled.map(|(_, layout)| layout);
        self.zoom_layout = zoom_layout;
        // Taken after the resizes above, which moved terminal grids to this layout.
        let key = self.layout_key(window);
        self.regions.layout.record(key, !needs_frame);
        needs_frame
    }

    /// What `rebuild_layout` computes from; see `regions::LayoutKey`.
    fn layout_key(&self, window: &Window) -> regions::LayoutKey {
        let metrics = self.metrics();
        let selected = self.selected_tab().map(|tab| tab.id.clone());
        let mut views = regions::Stamp::default();
        for view in &self.surface_views {
            views
                .add(view.id)
                .add(&view.pane_id)
                .add((view.cols, view.rows));
        }
        views.add(self.focused_view().map(|view| view.id));
        regions::LayoutKey {
            viewport: logical_viewport_dimensions(window),
            extent: self.sidebar_extent(),
            metrics: [
                metrics.cell_width,
                metrics.line_height,
                metrics.divider_thickness,
                metrics.margin,
                metrics.scale_factor,
            ],
            workspace: self.regions.workspace,
            zoom: selected
                .as_ref()
                .and_then(|tab| self.pane_zoom.pane(tab).cloned()),
            selected,
            preview: self.preview_layout.is_some(),
            floating: self.state.floating.clone(),
            views: views.finish(),
            held: (self.layout.is_some(), self.zoom_layout.is_some()),
        }
    }

    /// Floating frames from their saved fractions, never smaller than one minimum
    /// terminal plus the title strip unless the window itself is smaller.
    fn compute_float_layouts(
        &self,
        area: layout::Size,
        metrics: LayoutMetrics,
    ) -> Vec<FloatLayout> {
        // A float's frame is its own surface: no workspace gutter inside it.
        let metrics = LayoutMetrics {
            margin: 0.0,
            ..metrics
        };
        let mut leaves = self.floating_leaves().into_iter();
        self.state
            .floating
            .iter()
            .filter_map(|float| {
                let tree = leaves.find(|leaf| leaf.leaf_pane() == Some(&float.pane_id))?;
                // A float is never smaller than its pane kind's minimum plus the title strip.
                let minimum = metrics.minimum(layout::PaneKind::of(&tree));
                let minimum = layout::Size {
                    width: minimum.width,
                    height: minimum.height + FLOAT_TITLE_HEIGHT,
                };
                let frame = layout::float_frame(
                    layout::Rect {
                        x: float.rect.x,
                        y: float.rect.y,
                        width: float.rect.width,
                        height: float.rect.height,
                    },
                    area,
                    minimum,
                );
                let body = layout::Size {
                    width: frame.width,
                    height: (frame.height - FLOAT_TITLE_HEIGHT).max(1.0),
                };
                let mut pane = layout::compute_layout(&tree, body, metrics).panes.pop()?;
                for rect in [&mut pane.rect, &mut pane.canvas] {
                    rect.x += frame.x;
                    rect.y += frame.y + FLOAT_TITLE_HEIGHT;
                }
                Some(FloatLayout { frame, pane })
            })
            .collect()
    }

    /// Floating panes that still exist anywhere in the workspace, back to front, as
    /// their terminal or content leaves.
    fn floating_leaves(&self) -> Vec<LayoutNode> {
        let Some(workspace) = &self.workspace else {
            return Vec::new();
        };
        self.state
            .floating
            .iter()
            .filter_map(|float| {
                workspace
                    .sessions
                    .iter()
                    .flat_map(|session| &session.tabs)
                    .find_map(|tab| leaf_node(&tab.layout, &float.pane_id))
                    .cloned()
            })
            .collect()
    }

    pub(super) fn grid_point(&self, position: Point<Pixels>) -> Option<GridPoint> {
        let view = self.focused_view()?;
        self.grid_point_for_pane(position, &view.pane_id, false)
    }

    pub(super) fn grid_point_for_pane(
        &self,
        position: Point<Pixels>,
        pane_id: &PaneId,
        clamp: bool,
    ) -> Option<GridPoint> {
        let view = self
            .surface_views
            .iter()
            .find(|view| &view.pane_id == pane_id)?;
        // Floating frames are fixed to the terminal area, not the scrolled canvas.
        let (canvas, offset) = match self
            .float_layouts
            .iter()
            .find(|float| &float.pane.pane_id == pane_id)
        {
            Some(float) => (float.pane.canvas, point(px(0.0), px(0.0))),
            None => (
                self.visible_layout()?.pane(pane_id)?.canvas,
                self.workspace_scroll.offset(),
            ),
        };
        let x = f32::from(position.x) - self.sidebar_extent() - canvas.x - f32::from(offset.x);
        let y = f32::from(position.y) - CHROME_HEIGHT - canvas.y - f32::from(offset.y);
        if !x.is_finite() || !y.is_finite() || view.cols <= 0 || view.rows <= 0 {
            return None;
        }
        if !clamp && (x < 0.0 || y < 0.0) {
            return None;
        }
        let col = (x / self.typography.cell_width).floor();
        let row = (y / self.typography.cell_height).floor();
        if !clamp && (col >= f32::from(view.cols) || row >= f32::from(view.rows)) {
            return None;
        }
        Some(GridPoint {
            row: (row as usize).min(view.rows as usize - 1),
            col: (col as usize).min(view.cols as usize - 1),
        })
    }
}

fn logical_viewport_dimensions(window: &Window) -> (f32, f32) {
    let viewport = window.viewport_size();
    (f32::from(viewport.width), f32::from(viewport.height))
}

fn opacity_at_slider_position(position: Pixels, bounds: Bounds<Pixels>) -> f32 {
    let progress = (f32::from(position - bounds.origin.x) / f32::from(bounds.size.width).max(1.0))
        .clamp(0.0, 1.0);
    crate::config::MIN_TERMINAL_OPACITY
        + progress * (crate::config::MAX_TERMINAL_OPACITY - crate::config::MIN_TERMINAL_OPACITY)
}

/// Every leaf in reading order with its terminal surface; content panes have none.
fn collect_leaves(tree: &LayoutNode, output: &mut Vec<(PaneId, Option<SurfaceId>)>) {
    match tree {
        LayoutNode::Pane {
            pane_id,
            surface_id,
            ..
        } => output.push((pane_id.clone(), Some(surface_id.clone()))),
        LayoutNode::Content { pane_id, .. } => output.push((pane_id.clone(), None)),
        LayoutNode::Split { first, second, .. } => {
            collect_leaves(first, output);
            collect_leaves(second, output);
        }
    }
}

/// The pane that takes `pane`'s room when it closes: the leaf of its sibling nearest
/// to it (the sibling's last leaf when `pane` is the second side, else its first).
fn heir_pane(tree: &LayoutNode, pane: &PaneId) -> Option<PaneId> {
    let LayoutNode::Split { first, second, .. } = tree else {
        return None;
    };
    let edge = |node: &LayoutNode, last: bool| {
        let mut leaves = Vec::new();
        collect_leaves(node, &mut leaves);
        let leaf = if last {
            leaves.pop()
        } else {
            leaves.into_iter().next()
        };
        leaf.map(|(pane, _)| pane)
    };
    if first.leaf_pane() == Some(pane) {
        return edge(second, false);
    }
    if second.leaf_pane() == Some(pane) {
        return edge(first, true);
    }
    heir_pane(first, pane).or_else(|| heir_pane(second, pane))
}

fn set_ratio(tree: &mut LayoutNode, path: &[bool], value: f32) {
    if let LayoutNode::Split {
        ratio,
        first,
        second,
        ..
    } = tree
    {
        if let Some((branch, rest)) = path.split_first() {
            set_ratio(if *branch { second } else { first }, rest, value);
        } else {
            *ratio = value;
        }
    }
}

impl CompiApp {
    fn command_context(&self, cx: &App) -> commands::CommandContext {
        let workspace = self.workspace.as_ref();
        let session = workspace.and_then(|workspace| self.state.selected_session(workspace));
        let tab = self.selected_tab();
        let pane = self.focused_pane();
        let status = self
            .focused_view()
            .and_then(|view| workspace?.surface(&view.surface_id))
            .map(|surface| surface.status);
        // A chat splits off a draft in a content pane, anything else a terminal.
        let split_kind = if workspace
            .zip(pane)
            .and_then(|(workspace, pane)| content::find_leaf(workspace, pane))
            .and_then(chat::split_draft)
            .is_some()
        {
            layout::PaneKind::Content
        } else {
            layout::PaneKind::Terminal
        };
        let split_reason = |axis| {
            self.layout
                .as_ref()
                .and_then(|layout| {
                    pane.map(|pane| layout.split_feasibility(pane, axis, split_kind).err())
                })
                .flatten()
        };
        let neighbor = |direction| {
            self.layout
                .as_ref()
                .and_then(|layout| pane.and_then(|pane| layout.focus_neighbor(pane, direction)))
                .is_some()
        };
        let live_surface_count = workspace.map_or(0, |workspace| {
            workspace
                .surfaces
                .iter()
                .filter(|surface| {
                    matches!(
                        surface.status,
                        SurfaceStatus::Starting | SurfaceStatus::Running | SurfaceStatus::Ending
                    )
                })
                .count()
        });
        let visible: Vec<_> = session
            .map(|session| self.state.visible_tabs(session).collect())
            .unwrap_or_default();
        let file_scope = self.file_scope();
        let git = self.git_pane();
        let git_refusal = |command: remote::RemoteCommand| {
            git.as_ref()
                .ok()
                .and_then(|(_, listing)| command.refusal(listing))
        };
        commands::CommandContext {
            connected: workspace.is_some() && !self.loading_surfaces,
            workspace_count: workspace.map_or(0, |workspace| workspace.sessions.len()),
            tab_count: visible.len(),
            hidden_tab_count: self.state.hidden_tabs.len(),
            pane_count: self.layout.as_ref().map_or(0, |layout| layout.panes.len()),
            tab_pane_count: pane
                .and_then(|pane| {
                    workspace?
                        .sessions
                        .iter()
                        .flat_map(|session| &session.tabs)
                        .find(|tab| layout_contains_pane(&tab.layout, pane))
                })
                .map_or(0, |tab| leaf_count(&tab.layout)),
            pane_floating: pane.is_some_and(|pane| self.state.is_floating(pane)),
            floating_count: self.state.floating.len(),
            tiled_pane_available: workspace
                .and_then(|workspace| self.state.tiled_focus(workspace))
                .is_some(),
            has_workspace: session.is_some(),
            has_tab: tab.is_some(),
            has_pane: pane.is_some(),
            content_pane: self.focused_pane_content().is_some(),
            pane_view: workspace
                .zip(pane)
                .and_then(|(workspace, pane)| content::find_leaf(workspace, pane)?.view())
                .is_some(),
            browser_pane: self
                .focused_pane_content()
                .is_some_and(|content| content.browser().is_some()),
            file_tab: self
                .focused_content()
                .is_some_and(|content| content.active_file().is_some()),
            diff_tab: self
                .focused_content()
                .is_some_and(|content| content.active_diff().is_some()),
            readable_tab: self
                .focused_content()
                .and_then(|content| content.active.as_ref())
                .is_some_and(|tab| content::notes::readable(tab.path())),
            files_reason: file_scope.as_ref().err().copied(),
            chat_reason: self.chat_scope().err(),
            file_search_reason: file_scope
                .as_ref()
                .ok()
                .and_then(|scope| scope.search.as_ref().err().copied()),
            git_reason: git.as_ref().err().copied(),
            pull_reason: git_refusal(remote::RemoteCommand::Pull),
            push_reason: git_refusal(remote::RemoteCommand::Push),
            tab_index: tab
                .and_then(|tab| visible.iter().position(|item| item.id == tab.id))
                .unwrap_or(0),
            shown_tab_count: session.map_or(0, |session| {
                self.state.shown_tabs(session).count()
                    + usize::from(tab.is_some_and(|tab| crate::client_state::folded(session, tab)))
            }),
            tab_grouped: tab.is_some_and(|tab| self.tab_group(&tab.id).is_some()),
            has_selection: self
                .focused_view()
                .filter(|_| !self.focused_shell_hidden())
                .and_then(|view| selected_text(view.mirror.snapshot(), view.selection))
                .is_some(),
            terminal_available: self
                .focused_view()
                .filter(|_| !self.focused_shell_hidden())
                .is_some_and(|view| view.transport.is_some()),
            can_paste: true,
            surface_status: status,
            live_surface_count,
            mutation_pending: self.mutation_pending,
            transfer_in_progress: self.transferred_seed.is_some(),
            daemon_restarting: self.daemon_restarting,
            remote_target: self.target.is_remote(),
            other_window_available: cx.windows().len() > 1,
            structure: self
                .overlay_structure
                .unwrap_or_else(|| workspace.map_or(0, structure_key)),
            current_structure: workspace.map_or(0, structure_key),
            split_right_reason: split_reason(SplitAxis::Horizontal),
            split_down_reason: split_reason(SplitAxis::Vertical),
            pane_zoomed: self.pane_zoomed(),
            resize_reason: if self
                .layout
                .as_ref()
                .is_some_and(|layout| !layout.dividers.is_empty())
            {
                None
            } else {
                Some("This terminal has no split divider")
            },
            focus_left: neighbor(layout::Direction::Left),
            focus_right: neighbor(layout::Direction::Right),
            focus_up: neighbor(layout::Direction::Up),
            focus_down: neighbor(layout::Direction::Down),
            arrangement_pane_count: tab.map_or(0, |tab| leaf_count(&tab.layout)),
            has_previous_arrangement: tab
                .is_some_and(|tab| tab.previous_layout.is_some() || tab.merge.is_some()),
            has_merged_tabs: tab.is_some_and(|tab| tab.merge.is_some()),
            sidebar_cards: self.sidebar_card_count(),
            chat_thread: self.focused_chat_thread().is_some(),
        }
    }

    /// Follows a popup's open state as its control reports it; a close reported late,
    /// after another popup opened, leaves that one open.
    pub(super) fn set_popup(&mut self, popup: Popup, open: bool) {
        if open {
            self.popup = Some(popup);
        } else if self.popup == Some(popup) {
            self.popup = None;
        }
    }

    fn open_overlay(&mut self, overlay: Overlay, text: &str) {
        self.close_file_tree();
        self.finish_dismiss_overlay();
        self.report_focus(false);
        self.overlay_structure = self.workspace.as_ref().map(structure_key);
        self.popup = None;
        self.context_menu = None;
        self.tab_menu = None;
        self.overlay = Some(overlay);
        self.overlay_index = 0;
        self.overlay_focus = 0;
        self.overlay_generation = self.overlay_generation.wrapping_add(1);
        self.overlay_closing_since = None;
        self.overlay_scroll.set_offset(point(px(0.0), px(0.0)));
        self.ime_text = text.to_owned();
        self.ime_marked_range = None;
        let end = text.encode_utf16().count();
        self.ime_selected_range = end..end;
    }

    fn dismiss_overlay(&mut self) {
        if self.overlay.is_some() {
            // Selects and menus inside the overlay go with it.
            self.popup = None;
        }
        // Closing the first-launch question keeps Terminal first, and it is not asked
        // again.
        if matches!(self.overlay, Some(Overlay::ChooseNewTab))
            && self.config.new_tab.is_none()
            && let Err(error) = self.config.save_new_tab(crate::config::NewTab::Terminal)
        {
            self.global_error = Some(error);
        }
        if self.overlay.is_some() && self.overlay_closing_since.is_none() {
            self.overlay_closing_since = Some(Instant::now());
        }
    }

    /// The first-launch answer, saved for every window; Chat first opens a new thread
    /// right away.
    fn choose_new_tab(&mut self, new_tab: crate::config::NewTab, cx: &mut Context<Self>) {
        self.set_new_tab(new_tab, cx);
        self.dismiss_overlay();
        if new_tab == crate::config::NewTab::Chat {
            self.create_thread_tab(self.new_tab_agent(), cx);
        }
        cx.notify();
    }

    fn finish_dismiss_overlay(&mut self) {
        self.add_project = None;
        self.image_inspector = None;
        self.overlay = None;
        self.overlay_closing_since = None;
        self.ime_text.clear();
        self.ime_marked_range = None;
        self.ime_selected_range = 0..0;
        self.overlay_structure = None;
        self.report_focus(true);
    }

    fn set_theme(&mut self, theme: Arc<ThemeDefinition>) {
        self.theme = theme;
    }

    fn set_terminal_theme(&mut self, theme: Arc<ThemeDefinition>) {
        let changed = self.terminal_theme.terminal() != theme.terminal();
        self.terminal_theme = theme;
        if !changed {
            return;
        }
        for view in &self.surface_views {
            if let Ok(mut cache) = view.row_render_cache.lock() {
                cache.clear();
            }
        }
    }

    fn handle_app_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if self.inspector_key(key, window, cx) {
            return true;
        }
        if self.handle_tree_key(key, window, cx) {
            return true;
        }
        if self.overlay.is_some() {
            if self.overlay_closing_since.is_some() {
                return true;
            }
            if matches!(self.overlay, Some(Overlay::AddProject)) {
                // The picker handles navigation before key bindings. Other
                // keystrokes belong to its controls, never to the terminal.
                return false;
            }
            if self.handle_dialog_key(key, window, cx) {
                return true;
            }
            match key.key.as_str() {
                "escape" => {
                    self.dismiss_overlay();
                    window.focus(&self.focus_handle, cx);
                }
                "enter"
                    if (key.modifiers.control || key.modifiers.platform)
                        && matches!(self.overlay, Some(Overlay::Palette)) =>
                {
                    self.change_palette_shortcut(window, cx);
                }
                "enter" => {
                    self.activate_overlay(window, cx);
                }
                "up" | "down" => {
                    let choices = self.overlay_choices(cx);
                    let count = choices.len().max(1);
                    self.overlay_index = if key.key == "up" {
                        (self.overlay_index + count - 1) % count
                    } else {
                        (self.overlay_index + 1) % count
                    };
                    if choices
                        .get(self.overlay_index)
                        .is_some_and(|choice| choice.reason.is_some())
                    {
                        self.overlay_scroll
                            .scroll_to_top_of_item(self.overlay_index);
                    } else {
                        self.overlay_scroll.scroll_to_item(self.overlay_index);
                    }
                }
                "backspace"
                    if matches!(self.overlay, Some(Overlay::Palette))
                        && self.ime_text.is_empty()
                        && self.palette_scope().is_some() =>
                {
                    self.clear_palette_scope();
                }
                "delete" if self.selected_palette_thread(cx).is_some() => {
                    if let Some(chat) = self.selected_palette_thread(cx) {
                        self.delete_thread(chat, cx);
                    }
                }
                "backspace" | "delete"
                    if !matches!(
                        self.overlay,
                        Some(Overlay::Confirm { .. } | Overlay::Diagnostics)
                    ) =>
                {
                    let mut range = self.ime_selected_range.clone();
                    if range.is_empty() {
                        let byte = utf16_byte_index(&self.ime_text, range.start);
                        if key.key == "backspace" {
                            if let Some(character) = self.ime_text[..byte].chars().next_back() {
                                range.start = range.start.saturating_sub(character.len_utf16());
                            }
                        } else if let Some(character) = self.ime_text[byte..].chars().next() {
                            range.end += character.len_utf16();
                        }
                    }
                    self.edit_overlay_text(Some(range), "");
                }
                "left" | "right" | "home" | "end" => {
                    let end = self.ime_text.encode_utf16().count();
                    let at = match key.key.as_str() {
                        "home" => 0,
                        "end" => end,
                        "left" => self.ime_selected_range.start.saturating_sub(1),
                        _ => (self.ime_selected_range.end + 1).min(end),
                    };
                    self.ime_selected_range = at..at;
                }
                "a" if key.modifiers.platform || key.modifiers.control => {
                    self.ime_selected_range = 0..self.ime_text.encode_utf16().count();
                }
                "v" if key.modifiers.platform || key.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.edit_overlay_text(None, &text);
                    }
                }
                "c" if key.modifiers.platform || key.modifiers.control => {
                    let start = utf16_byte_index(&self.ime_text, self.ime_selected_range.start);
                    let end = utf16_byte_index(&self.ime_text, self.ime_selected_range.end);
                    if start < end {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.ime_text[start..end].to_owned(),
                        ));
                    }
                }
                _ => {
                    // Printable and composing input belongs to native text fields, never menus.
                    if key.key_char.is_some() && !key.modifiers.control && !key.modifiers.platform {
                        return false;
                    }
                }
            }
            cx.notify();
            return true;
        }
        if key.key == "escape" && self.cancel_pane_drag() {
            cx.notify();
            return true;
        }
        if key.key == "escape" && self.cancel_sidebar_drag(window, cx) {
            cx.notify();
            return true;
        }
        if key.key == "escape" && (self.dragging_tab.is_some() || self.dragging_group.is_some()) {
            self.dragging_tab = None;
            self.dragging_group = None;
            self.tab_drag_origin = None;
            self.drag_position = None;
            cx.notify();
            return true;
        }
        if key.key == "escape" && !self.tab_pick.tabs().is_empty() {
            self.clear_tab_pick();
            cx.notify();
            return true;
        }
        if key.key == "escape" && self.divider_drag.is_some() {
            self.divider_drag = None;
            self.preview_layout = None;
            self.rebuild_layout(window, true);
            cx.notify();
            return true;
        }
        if key.key == "escape"
            && let Some(drag) = self.float_drag.take()
        {
            self.state.set_float_rect(&drag.pane_id, drag.before);
            self.rebuild_layout(window, true);
            cx.notify();
            return true;
        }
        if self.editor_has_keyboard(window, cx) {
            // The keystroke interceptor already ran Compi's shortcuts; the rest is text.
            return false;
        }
        let platform = if cfg!(target_os = "macos") {
            commands::Platform::Mac
        } else {
            commands::Platform::Windows
        };
        let route = commands::resolve_key(
            platform,
            commands::ShortcutKey {
                key: &key.key,
                control: key.modifiers.control,
                shift: key.modifiers.shift,
                alt: key.modifiers.alt,
                command: key.modifiers.platform,
            },
            // A content pane keeps the shortcuts a terminal leaves to the shell.
            if self.focused_pane_content().is_some() {
                commands::InputOwner::Content
            } else {
                commands::InputOwner::Terminal
            },
            &self.command_context(cx),
            &self.config.keybindings,
        );
        match route {
            commands::KeyRoute::Command(command) => {
                self.execute(command, window, cx);
                true
            }
            commands::KeyRoute::Disabled(_, reason) => {
                self.global_error = Some(reason.into());
                cx.notify();
                true
            }
            commands::KeyRoute::Owned => true,
            commands::KeyRoute::Terminal | commands::KeyRoute::Editor => false,
        }
    }

    pub(super) fn edit_overlay_text(&mut self, range: Option<Range<usize>>, text: &str) {
        if matches!(
            self.overlay,
            Some(
                Overlay::Confirm { .. }
                    | Overlay::ConfirmDiscard { .. }
                    | Overlay::ConfirmQuitProcess { .. }
                    | Overlay::ConfirmRemoveProject { .. }
                    | Overlay::ConfirmRemoveWorktree { .. }
                    | Overlay::Unsaved { .. }
                    | Overlay::Diagnostics
                    | Overlay::ChooseNewTab
                    | Overlay::AddProject
            )
        ) {
            return;
        }
        let range = range
            .or_else(|| self.ime_marked_range.clone())
            .unwrap_or_else(|| self.ime_selected_range.clone());
        let length = self.ime_text.encode_utf16().count();
        let start = range.start.min(length);
        let end = range.end.max(start).min(length);
        self.ime_text.replace_range(
            utf16_byte_index(&self.ime_text, start)..utf16_byte_index(&self.ime_text, end),
            text,
        );
        let cursor = start + text.encode_utf16().count();
        self.ime_selected_range = cursor..cursor;
        self.ime_marked_range = None;
        self.overlay_index = 0;
        match self.overlay {
            Some(Overlay::Palette) => self.palette_query_changed(),
            Some(Overlay::ProjectIcon(_)) => self.icon_picker_text_changed(),
            _ => {}
        }
    }

    fn execute(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = command.disabled_reason(&self.command_context(cx)) {
            self.global_error = Some(reason.into());
            cx.notify();
            return;
        }
        let tab_id = self.selected_tab().map(|tab| tab.id.clone());
        let pane_id = self.focused_pane().cloned();
        let surface = self
            .focused_view()
            .and_then(|view| self.workspace.as_ref()?.surface(&view.surface_id))
            .cloned();
        match command {
            Command::OpenPalette => self.open_palette(None, cx),
            Command::SidebarCard1
            | Command::SidebarCard2
            | Command::SidebarCard3
            | Command::SidebarCard4
            | Command::SidebarCard5
            | Command::SidebarCard6
            | Command::SidebarCard7
            | Command::SidebarCard8
            | Command::SidebarCard9 => {
                if let Some(number) = command.sidebar_card() {
                    self.open_sidebar_card(number, window, cx);
                }
            }
            Command::CreateWorkspace => self.open_overlay(
                Overlay::Text {
                    purpose: TextPurpose::CreateWorkspace,
                    title: "New workspace",
                },
                "",
            ),
            Command::SwitchWorkspace => self.open_overlay(Overlay::Workspaces, ""),
            Command::RenameWorkspace => {
                if let Some(session) = self
                    .workspace
                    .as_ref()
                    .and_then(|workspace| self.state.selected_session(workspace))
                {
                    let id = session.id.clone();
                    let label = session.label.clone();
                    self.open_overlay(
                        Overlay::Text {
                            purpose: TextPurpose::RenameWorkspace(id),
                            title: "Rename workspace",
                        },
                        &label,
                    );
                }
            }
            Command::RemoveWorkspace => {
                if let Some(session_id) = self.state.selected_session.clone() {
                    self.remove_workspace(session_id);
                }
            }
            Command::NewTab => match self.config.new_tab.unwrap_or_default() {
                crate::config::NewTab::Chat => self.create_thread_tab(self.new_tab_agent(), cx),
                crate::config::NewTab::Terminal => self.create_terminal_tab(cx),
            },
            Command::NewTerminalTab => self.create_terminal_tab(cx),
            Command::NewThreadTab => self.create_thread_tab(self.new_tab_agent(), cx),
            Command::SwitchTab => self.open_overlay(Overlay::Tabs { hidden_only: false }, ""),
            Command::RestoreHiddenTab => self.open_overlay(Overlay::Tabs { hidden_only: true }, ""),
            Command::PreviousTab | Command::NextTab => {
                if let Some(session) = self
                    .workspace
                    .as_ref()
                    .and_then(|workspace| self.state.selected_session(workspace))
                {
                    // Folded groups' tabs are skipped; the selected one stays reachable.
                    let tabs: Vec<_> = self
                        .state
                        .visible_tabs(session)
                        .filter(|tab| {
                            !crate::client_state::folded(session, tab)
                                || Some(&tab.id) == tab_id.as_ref()
                        })
                        .map(|tab| tab.id.clone())
                        .collect();
                    if !tabs.is_empty() {
                        let index = tabs
                            .iter()
                            .position(|id| Some(id) == tab_id.as_ref())
                            .unwrap_or(0);
                        let next = if command == Command::PreviousTab {
                            (index + tabs.len() - 1) % tabs.len()
                        } else {
                            (index + 1) % tabs.len()
                        };
                        self.select_terminal(tabs[next].clone(), false);
                    }
                }
            }
            Command::RenameTab => {
                if let Some(id) = self.selected_tab().map(|tab| tab.id.clone()) {
                    self.rename_tab(&id);
                }
            }
            Command::MoveTabLeft | Command::MoveTabRight => {
                let chips = self.tab_strip_chips();
                let step = self
                    .workspace
                    .as_ref()
                    .and_then(|workspace| self.state.selected_session(workspace))
                    .zip(tab_id.as_ref())
                    .and_then(|(session, tab_id)| {
                        let (index, group) = tab_groups::keyboard_move(
                            session,
                            &chips,
                            tab_id,
                            command == Command::MoveTabLeft,
                        )?;
                        Some((session.id.clone(), index, group))
                    });
                if let (Some(tab_id), Some((session_id, index, group))) = (tab_id, step) {
                    self.mutate(
                        WorkspaceMutation::MoveTab {
                            session_id,
                            tab_id,
                            index,
                            group,
                        },
                        false,
                    );
                }
            }
            Command::GroupTab => {
                if let Some(tab_id) = tab_id {
                    self.choose_tab_group(tab_id);
                }
            }
            Command::RemoveTabFromGroup => {
                if let Some(tab_id) = tab_id {
                    self.join_group(tab_id, None);
                }
            }
            Command::RenameTabGroup
            | Command::ToggleTabGroupFold
            | Command::UngroupTabGroup
            | Command::CloseTabGroup
            | Command::MoveTabGroupToNewWindow => {
                if let Some(group) = self.selected_group().map(|group| group.id.clone()) {
                    match command {
                        Command::RenameTabGroup => self.rename_group(&group),
                        Command::ToggleTabGroupFold => self.toggle_group_fold(&group),
                        Command::UngroupTabGroup => self.ungroup(&group),
                        Command::CloseTabGroup => self.close_group(&group, window, cx),
                        _ => self.move_group_to_new_window(&group, window, cx),
                    }
                }
            }
            Command::DetachTab => {
                if let Some(tab_id) = tab_id {
                    self.hide_terminal(&tab_id);
                }
            }
            Command::RemoveTab => {
                if let Some(tab_id) = tab_id {
                    self.close_work(
                        WorkspaceMutation::RemoveTab { tab_id },
                        "Close this tab and end every process in its panes?",
                        "Close tab",
                        window,
                        cx,
                    );
                }
            }
            Command::NewWindow => {
                if let Err(error) =
                    open_compi_window(self.target.clone(), None, self.config.clone(), None, cx)
                {
                    self.global_error = Some(error.to_string());
                }
            }
            Command::MoveTabToNewWindow => {
                if let Some(tab_id) = tab_id {
                    self.transfer_tabs(vec![tab_id], None, window, cx);
                }
            }
            Command::MoveTabToWindow => self.open_overlay(Overlay::Windows, ""),
            Command::SplitRight | Command::SplitDown => {
                if tab_id
                    .as_ref()
                    .is_some_and(|tab_id| self.pane_zoom.clear(tab_id))
                {
                    self.zoom_layout = None;
                    self.workspace_scroll.set_offset(point(px(0.0), px(0.0)));
                    self.rebuild_layout(window, true);
                }
                if let Some(pane_id) = pane_id {
                    let axis = if command == Command::SplitRight {
                        SplitAxis::Horizontal
                    } else {
                        SplitAxis::Vertical
                    };
                    // A chat splits off a new thread draft in its folder; anything else
                    // a terminal.
                    let draft = self
                        .workspace
                        .as_ref()
                        .and_then(|workspace| content::find_leaf(workspace, &pane_id))
                        .and_then(chat::split_draft)
                        .cloned();
                    if let Some(source) = draft {
                        self.open_draft_split(&pane_id, axis, &source);
                    } else if let Some(layout) = &self.layout {
                        let new_pane = layout::PaneKind::Terminal;
                        match layout
                            .split_feasibility(&pane_id, axis, new_pane)
                            .and_then(|rect| {
                                layout
                                    .split_minimum(&pane_id, new_pane)
                                    .map(|minimum| (rect, minimum))
                                    .ok_or("The focused pane no longer exists")
                            }) {
                            Ok((rect, minimum)) => {
                                let metrics = self.metrics();
                                self.mutate(
                                    WorkspaceMutation::SplitPane {
                                        pane_id,
                                        axis,
                                        cols: self.terminal_cols,
                                        rows: self.terminal_rows,
                                        working_directory: inherited_working_directory(
                                            self.focused_view()
                                                .and_then(|view| view.mirror.snapshot()),
                                        ),
                                        geometry: compi_protocol::SplitGeometry {
                                            width: rect.width,
                                            height: rect.height,
                                            min_width: minimum.width,
                                            min_height: minimum.height,
                                            divider: metrics.divider_thickness,
                                        },
                                    },
                                    true,
                                );
                            }
                            Err(reason) => self.global_error = Some(reason.into()),
                        }
                    }
                }
            }
            Command::TogglePaneZoom => {
                if let (Some(tab_id), Some(pane_id)) = (tab_id, pane_id) {
                    self.pane_zoom.toggle(tab_id, pane_id);
                    self.divider_drag = None;
                    self.preview_layout = None;
                    self.workspace_scroll.set_offset(point(px(0.0), px(0.0)));
                }
            }
            Command::FocusLeft | Command::FocusRight | Command::FocusUp | Command::FocusDown => {
                let direction = match command {
                    Command::FocusLeft => layout::Direction::Left,
                    Command::FocusRight => layout::Direction::Right,
                    Command::FocusUp => layout::Direction::Up,
                    _ => layout::Direction::Down,
                };
                if let Some(next) = self
                    .layout
                    .as_ref()
                    .and_then(|layout| {
                        pane_id
                            .as_ref()
                            .and_then(|pane| layout.focus_neighbor(pane, direction))
                    })
                    .cloned()
                {
                    self.focus_pane(next);
                }
            }
            Command::ResizeSplitDecrease
            | Command::ResizeSplitIncrease
            | Command::ResetSplitRatio => {
                if let Some(layout) = &self.layout
                    && let Some(divider) = pane_id
                        .as_ref()
                        .and_then(|pane| layout.divider_for_pane(pane))
                {
                    let value = if command == Command::ResetSplitRatio {
                        0.5
                    } else {
                        divider.saved_ratio
                            + if command == Command::ResizeSplitDecrease {
                                -0.05
                            } else {
                                0.05
                            }
                    };
                    if divider.max_ratio <= divider.min_ratio {
                        self.global_error =
                            Some("The divider cannot move at this window size".into());
                    } else if let Some(tab_id) = tab_id {
                        self.mutate(
                            WorkspaceMutation::SetSplitRatio {
                                tab_id,
                                path: divider.path.clone(),
                                ratio: value.clamp(divider.min_ratio, divider.max_ratio),
                            },
                            false,
                        );
                    }
                }
            }
            Command::DetachPane => {
                if let Some(pane_id) = pane_id {
                    self.mutate(WorkspaceMutation::DetachPane { pane_id }, true);
                }
            }
            Command::TogglePaneFloat => {
                if let Some(pane_id) = pane_id {
                    if self.state.is_floating(&pane_id) {
                        self.dock_pane(&pane_id);
                    } else {
                        self.float_pane(pane_id);
                    }
                }
            }
            Command::ToggleFloatingFocus | Command::NextFloatingPane => {
                let target = self.workspace.as_ref().and_then(|workspace| {
                    let float_focused = self.state.focused_float(workspace).is_some();
                    match (command, float_focused) {
                        (Command::ToggleFloatingFocus, true) => {
                            self.state.tiled_focus(workspace).cloned()
                        }
                        // Raising the back-most float cycles through every float.
                        (Command::NextFloatingPane, true) => self
                            .state
                            .floating
                            .first()
                            .map(|float| float.pane_id.clone()),
                        _ => self
                            .state
                            .floating
                            .last()
                            .map(|float| float.pane_id.clone()),
                    }
                });
                if let Some(target) = target {
                    self.focus_pane(target);
                }
            }
            Command::LayoutColumns => {
                self.apply_layout_builtin(crate::arrangement::Builtin::Columns, window)
            }
            Command::LayoutRows => {
                self.apply_layout_builtin(crate::arrangement::Builtin::Rows, window)
            }
            Command::LayoutGrid => {
                self.apply_layout_builtin(crate::arrangement::Builtin::Grid, window)
            }
            Command::LayoutMainSide => {
                self.apply_layout_builtin(crate::arrangement::Builtin::MainSide, window)
            }
            Command::LayoutMainTop => {
                self.apply_layout_builtin(crate::arrangement::Builtin::MainTop, window)
            }
            Command::LayoutEqualize => {
                self.apply_layout_builtin(crate::arrangement::Builtin::Equalize, window)
            }
            Command::SaveArrangement => self.open_save_arrangement(),
            Command::MirrorArrangement
            | Command::FlipArrangement
            | Command::RestoreArrangement
            | Command::SplitMergedTabs
            | Command::SwapPaneLeft
            | Command::SwapPaneRight
            | Command::SwapPaneUp
            | Command::SwapPaneDown => self.run_arrangement_command(command, window),
            Command::RemovePane => {
                if let Some(pane_id) = pane_id {
                    self.close_pane(&pane_id, window, cx);
                }
            }
            Command::EndSurface => {
                if let Some(pane_id) = pane_id {
                    self.end_process(&pane_id);
                }
            }
            Command::RestartSurface => {
                if let Some(surface) = surface {
                    self.mutate(
                        WorkspaceMutation::RestartSurface {
                            surface_id: surface.id,
                            expected_lifetime: surface.process_lifetime_id,
                            cols: self.terminal_cols,
                            rows: self.terminal_rows,
                        },
                        false,
                    );
                }
            }
            Command::ToggleSidebar => {
                self.toggle_sidebar_open();
                if self.sidebar_open {
                    self.clear_whats_new_dot(window, cx);
                }
            }
            Command::ResetSidebarWidth => {
                self.reset_sidebar_width();
            }
            Command::BrowseFiles => self.toggle_pane_view(window, cx),
            Command::JumpProject => self.open_palette(Some(palette::Scope::Projects), cx),
            Command::ShowFiles => self.show_files(false, window, cx),
            Command::NewEditor => self.show_files(true, window, cx),
            Command::ShowChanges => self.show_changes(window, cx),
            Command::DiffThisFile => self.diff_this_file(window, cx),
            Command::ToggleMarkdownRead => self.toggle_markdown_read(window, cx),
            Command::NextChange => self.step_editor_change(true, window, cx),
            Command::PreviousChange => self.step_editor_change(false, window, cx),
            Command::OpenFile => self.open_palette(Some(palette::Scope::Files), cx),
            Command::FindProjectFile => {
                self.open_palette(Some(palette::Scope::ProjectFiles), cx);
            }
            Command::GitFetch | Command::GitPull | Command::GitPush => {
                let remote = match command {
                    Command::GitFetch => remote::RemoteCommand::Fetch,
                    Command::GitPull => remote::RemoteCommand::Pull,
                    _ => remote::RemoteCommand::Push,
                };
                match self.git_pane().map(|(pane, _)| pane) {
                    Ok(pane) => self.run_remote(&pane, remote, window),
                    Err(reason) => self.global_error = Some(reason.into()),
                }
            }
            Command::SwitchBranch | Command::CreateBranch => {
                match self.git_pane().map(|(pane, _)| pane) {
                    Ok(pane) => {
                        self.open_branch_picker(&pane, command == Command::CreateBranch, window, cx)
                    }
                    Err(reason) => self.global_error = Some(reason.into()),
                }
            }
            Command::Copy => self.copy_selection(cx),
            Command::Paste => self.paste_clipboard(cx),
            Command::SelectAll => {
                if let Some(view) = self.focused_view_mut()
                    && let Some(snapshot) = view.mirror.snapshot()
                {
                    view.selection = Some(Selection {
                        anchor: GridPoint { row: 0, col: 0 },
                        head: GridPoint {
                            row: snapshot.scrollback.len() + snapshot.cells.len().saturating_sub(1),
                            col: usize::from(snapshot.cols).saturating_sub(1),
                        },
                    });
                }
                self.save_state();
            }
            Command::ClearScrollback => {
                if let Some(view) = self.focused_view_mut() {
                    view.selection = None;
                    view.scroll_offset = 0;
                    view.new_lines = 0;
                    view.pending_scroll = None;
                    view.send(ClientMessage::ClearScrollback);
                }
            }
            Command::ZoomIn | Command::ZoomOut | Command::ZoomReset => {
                if self.focused_pane_shows_chat() {
                    self.step_chat_text_size(command, window, cx);
                } else if self.focused_content().is_some() {
                    self.step_file_text_size(command, window, cx);
                } else {
                    let size = zoom_size(
                        command,
                        self.config.font.size,
                        crate::config::MIN_FONT_SIZE,
                        crate::config::MAX_FONT_SIZE,
                    );
                    self.apply_font_size(size, window, cx);
                }
            }
            Command::OpenQuickAppearance => self.open_quick_appearance(),
            Command::OpenSettings => self.open_settings(None, None, window, cx),
            Command::OpenMonitor => self.open_monitor(window, cx),
            Command::OpenReview => self.open_review(window, cx),
            Command::OpenBrowser => self.open_browser(compi_protocol::BrowserContent::BLANK.into()),
            Command::OpenChat => {
                self.open_chat(self.new_tab_agent(), window, cx);
            }
            Command::OpenChatWith(agent) => {
                self.open_chat(agent, window, cx);
            }
            Command::Threads => self.open_palette(Some(palette::Scope::Threads), cx),
            Command::ExportThread => {
                if let Some(chat) = self.focused_chat_thread() {
                    self.export_thread(&chat, cx);
                }
            }
            Command::SendSelectionToChat => self.send_selection_to_chat(window, cx),
            Command::BrowserBack => self.browser_navigate(browser::Navigation::Back),
            Command::BrowserForward => self.browser_navigate(browser::Navigation::Forward),
            Command::BrowserReload => self.browser_navigate(browser::Navigation::Reload),
            Command::FocusAddressBar => {
                if let Some(pane_id) = self.focused_pane().cloned() {
                    self.focus_address(&pane_id, window, cx);
                }
            }
            Command::CheckForUpdates => {
                self.open_settings(Some(SettingsSection::Updates), None, window, cx);
                self.updates.check();
            }
            Command::OpenPromptSettings => {
                let stop = self.prompt_group_stop();
                self.open_settings(Some(SettingsSection::Terminal), stop, window, cx);
            }
            Command::OpenNotificationSettings => {
                self.open_settings(Some(SettingsSection::Notifications), None, window, cx);
            }
            Command::TestNotification => self.test_notification(window, cx),
            Command::OpenThemeCatalog => {
                self.open_theme_settings(catalog::CatalogTarget::Both, window, cx)
            }
            Command::ToggleThemeAppearance => self.toggle_theme_appearance(window, cx),
            Command::AppearanceSystem => {
                self.set_appearance_mode(crate::theme::AppearanceMode::System, window, cx)
            }
            Command::AppearanceLight => {
                self.set_appearance_mode(crate::theme::AppearanceMode::Light, window, cx)
            }
            Command::AppearanceDark => {
                self.set_appearance_mode(crate::theme::AppearanceMode::Dark, window, cx)
            }
            Command::OpenConfiguration => {
                let path = self.config.path.clone();
                if !path.as_os_str().is_empty() {
                    if let Err(error) = open_local_path(&path) {
                        self.global_error = Some(error);
                    }
                } else {
                    self.global_error =
                        Some("No configuration path could be resolved; see Diagnostics".into());
                }
            }
            Command::ResetClientLayout => {
                self.state.reset(&self.defaults);
                for view in &mut self.surface_views {
                    view.scroll_offset = 0;
                    view.new_lines = 0;
                    view.pending_scroll = None;
                    view.selection = None;
                }
                self.sidebar_width = self.state.sidebar_width;
                let effective = inherited_appearance(&self.config, &self.state.appearance);
                self.set_theme(self.resolve_theme(&effective.theme));
                self.set_terminal_theme(self.resolve_theme(effective.effective_terminal_theme()));
                self.terminal_opacity = effective.terminal_opacity;
                self.background_effect = effective.background_effect;
                self.terminal_theme_override = effective.terminal_theme_override;
                self.transparent_background = effective.transparent_background;
                self.apply_window_background(window);
                if let Some(workspace) = &self.workspace {
                    self.state.reconcile(None, workspace);
                }
                self.sync_visible_views();
                self.save_state();
                window.resize(size(px(960.0), px(640.0)));
            }
            Command::Reconnect => {
                for view in &mut self.surface_views {
                    view.stop.store(true, Ordering::Release);
                    if let Some(transport) = view.transport.take() {
                        transport.close();
                    }
                    view.image_pending.clear();
                    view.image_rejected.clear();
                    view.image_error = None;
                }
                self.global_error = None;
                self.sync_visible_views();
                self.refresh_surfaces(false);
            }
            Command::RestartDaemon => {
                let target = self.target.clone();
                let sender = self.event_tx.clone();
                thread::spawn(move || {
                    sender.send(UiEvent::LifecycleLoaded(
                        target.lifecycle_status().map_err(|error| error.to_string()),
                    ));
                });
            }
            Command::RestartCompi => self.guard_unsaved(
                unsaved::CloseScope::App,
                unsaved::AfterUnsaved::Restart,
                window,
                cx,
            ),
            Command::OpenDiagnostics => self.open_overlay(Overlay::Diagnostics, ""),
            Command::RecoverUnsavedEdits => self.list_backups(),
            Command::Quit => self.guard_unsaved(
                unsaved::CloseScope::App,
                unsaved::AfterUnsaved::Quit,
                window,
                cx,
            ),
        }
        self.rebuild_layout(window, true);
        cx.notify();
    }

    /// Starts a new Compi on this window's server that opens once this process has
    /// exited (`--after-exit`), for Restart Compi: the installation's launcher where
    /// there is one, so the newest version opens, else this program.
    pub(super) fn launch_after_exit(&self) -> Result<(), String> {
        #[cfg(windows)]
        let program = crate::taskbar::relaunch_program();
        #[cfg(not(windows))]
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut command = std::process::Command::new(program);
        command
            .arg("--after-exit")
            .arg(std::process::id().to_string());
        let (instance, connect) = self.target.launch_options();
        if let Some(instance) = instance {
            command.args(["--instance", &instance]);
        }
        if let Some(connect) = connect {
            command.args(["--connect", &connect]);
        }
        command
            .env_remove("COMPI_SURFACE_ID")
            .env_remove("COMPI_SHELL_CWD")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: it outlives this process.
            command.creation_flags(0x0000_0008 | 0x0000_0200);
        }
        command.spawn().map(drop).map_err(|error| error.to_string())
    }

    fn confirm_removal(&mut self, operation: WorkspaceMutation, title: &str, action: &'static str) {
        self.open_overlay(
            Overlay::Confirm {
                operation,
                title: title.into(),
                action,
                revision: self
                    .workspace
                    .as_ref()
                    .map_or(0, |workspace| workspace.revision),
            },
            "",
        );
    }

    /// Remove workspace: asks first, as it ends every process in it.
    fn remove_workspace(&mut self, session_id: SessionId) {
        self.confirm_removal(
            WorkspaceMutation::RemoveSession { session_id },
            "Remove workspace and end all its processes?",
            "Remove workspace",
        );
    }

    /// Closing a tab or pane: one click by default; with "Confirm before closing" on,
    /// a confirmation whose close button has focus, so Enter closes. Unsaved edits in
    /// its content panes ask last.
    fn close_work(
        &mut self,
        operation: WorkspaceMutation,
        title: &str,
        action: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.config.confirm_close {
            self.remove_work(operation, window, cx);
            return;
        }
        self.confirm_removal(operation, title, action);
        self.overlay_focus = 1;
    }

    /// Removes a pane, tab or workspace once unsaved edits in it are saved or dropped.
    fn remove_work(
        &mut self,
        operation: WorkspaceMutation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panes = self
            .workspace
            .as_ref()
            .map(|workspace| unsaved::removed_panes(workspace, &operation))
            .unwrap_or_default();
        self.guard_unsaved(
            unsaved::CloseScope::Panes(panes),
            unsaved::AfterUnsaved::Mutate(operation),
            window,
            cx,
        );
    }

    fn activate_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlay.clone() else {
            return;
        };
        match overlay {
            Overlay::ImageInspector => self.dismiss_overlay(),
            Overlay::Text { purpose, .. } => {
                let label = self.ime_text.trim().to_owned();
                if label.is_empty() && !purpose.allows_empty() {
                    self.global_error = Some("Enter a non-empty name".into());
                    return;
                }
                self.dismiss_overlay();
                let operation = match purpose {
                    TextPurpose::CreateWorkspace => WorkspaceMutation::CreateSession { label },
                    TextPurpose::RenameWorkspace(session_id) => {
                        WorkspaceMutation::RenameSession { session_id, label }
                    }
                    TextPurpose::RenameTab(tab_id) => {
                        WorkspaceMutation::RenameTab { tab_id, label }
                    }
                    TextPurpose::RenameThread(chat) => {
                        self.rename_thread(&chat, label, window, cx);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    TextPurpose::SaveArrangement(tab_id) => {
                        self.save_arrangement(&tab_id, &label);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    TextPurpose::NewTabGroup(tab_id) => {
                        self.create_group(tab_id, label);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    TextPurpose::NewTabGroupFor(tab_ids) => {
                        self.create_group_for(tab_ids, label);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    TextPurpose::RenameTabGroup(group_id) => WorkspaceMutation::UpdateTabGroup {
                        group_id,
                        name: Some(label),
                        color: None,
                        folded: None,
                    },
                    TextPurpose::RenameProjectGroup(from) => {
                        self.rename_project_group(&from, &label, cx);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    TextPurpose::NewProjectGroup(project) => {
                        self.set_project_group(&project, Some(label), cx);
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                };
                self.mutate(operation, true);
            }
            Overlay::Confirm {
                operation,
                revision,
                ..
            } => {
                if self
                    .workspace
                    .as_ref()
                    .is_none_or(|workspace| workspace.revision != revision)
                {
                    self.global_error = Some("Workspace changed while confirmation was open. Cancel and review the current targets before removing work.".into());
                    return;
                }
                self.dismiss_overlay();
                self.remove_work(operation, window, cx);
            }
            Overlay::ConfirmDiscard {
                pane_id,
                repo,
                paths,
                untracked,
            } => {
                self.dismiss_overlay();
                self.git_write(
                    &pane_id,
                    repo,
                    compi_protocol::GitAction::Discard { paths, untracked },
                    window,
                    cx,
                );
            }
            Overlay::ConfirmQuitProcess {
                source,
                pid,
                start_time,
                name,
                force,
                ..
            } => {
                self.dismiss_overlay();
                self.quit_process(source, (pid, start_time), name, force, cx);
            }
            Overlay::ConfirmRemoveProject { project, threads } => {
                self.dismiss_overlay();
                self.remove_project(project, threads, cx);
            }
            Overlay::ConfirmRemoveWorktree { chat, close, .. } => {
                self.dismiss_overlay();
                self.remove_worktree_flow(chat, close, true, cx);
            }
            Overlay::ConfirmDaemonRestart {
                revision, consent, ..
            } => {
                if self
                    .workspace
                    .as_ref()
                    .is_none_or(|workspace| workspace.revision != revision)
                {
                    self.global_error = Some(
                        "Workspace changed while confirmation was open. Cancel and review the live surfaces before restarting the daemon."
                            .into(),
                    );
                    return;
                }
                self.dismiss_overlay();
                self.guard_unsaved(
                    unsaved::CloseScope::App,
                    unsaved::AfterUnsaved::RestartDaemon(consent),
                    window,
                    cx,
                );
            }
            Overlay::Unsaved { .. } => self.answer_unsaved(self.overlay_focus, window, cx),
            Overlay::Diagnostics => self.dismiss_overlay(),
            Overlay::ChooseNewTab => {
                self.choose_new_tab(crate::config::NewTab::ALL[self.overlay_focus.min(1)], cx)
            }
            other => {
                let choices = self.overlay_choices(cx);
                if let Some(choice) = choices.get(self.overlay_index).cloned() {
                    if let Some(reason) = choice.reason {
                        self.global_error = Some(reason);
                        return;
                    }
                    if let ChoiceAction::Family(family) = &choice.action {
                        self.open_palette_family(*family);
                        cx.notify();
                        return;
                    }
                    self.dismiss_overlay();
                    match choice.action {
                        ChoiceAction::Command(command) => {
                            if matches!(other, Overlay::Palette) {
                                self.state.remember_command(command.spec().id);
                                self.save_state();
                            }
                            self.execute(command, window, cx);
                        }
                        ChoiceAction::Family(_) => {}
                        ChoiceAction::Workspace(id) => {
                            if let Some(workspace) = &self.workspace {
                                self.state.select_session(workspace, &id);
                            }
                            self.sync_visible_views();
                            self.save_state();
                        }
                        ChoiceAction::Tab(id) => self.select_terminal(id, true),
                        ChoiceAction::Project(path) => self.create_terminal(Some(path)),
                        ChoiceAction::File(path) => self.open_palette_file(path, window, cx),
                        ChoiceAction::Thread(chat) => {
                            if let Some(thread) = self.palette_thread(&chat).cloned() {
                                self.open_thread(thread.chat, window, cx);
                            }
                        }
                        ChoiceAction::Window(handle) => {
                            if let Some(tab) = self.selected_tab().map(|tab| tab.id.clone()) {
                                self.transfer_tabs(vec![tab], Some(handle), window, cx);
                            }
                        }
                        ChoiceAction::NewTabGroup(tab_id) => self.name_new_group(tab_id),
                        ChoiceAction::JoinTabGroup(tab_id, group_id) => {
                            self.join_group(tab_id, Some(group_id));
                        }
                        ChoiceAction::Recover(index) => {
                            if let Overlay::Recover { backups } = &other
                                && let Some(backup) = backups.get(index).cloned()
                            {
                                self.recover_backup(backup, window, cx);
                            }
                        }
                    }
                }
            }
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }
}

#[derive(Clone)]
enum ChoiceAction {
    Command(Command),
    Workspace(SessionId),
    Tab(TabId),
    /// A family's › row, from the palette: the palette lists its commands.
    Family(commands::CommandFamily),
    /// A visited directory, from the palette, opened in a new tab.
    Project(String),
    /// A found file, from the palette, opened in the editor.
    File(String),
    /// A thread, from the palette, by its chat's id: opened, or its pane focused.
    Thread(String),
    Window(AnyWindowHandle),
    /// A backup in `Overlay::Recover`, by index.
    Recover(usize),
    /// Name a new group holding the tab.
    NewTabGroup(TabId),
    /// Move the tab into the group.
    JoinTabGroup(TabId, compi_protocol::TabGroupId),
}
#[derive(Clone)]
struct Choice {
    title: String,
    detail: String,
    group: Option<&'static str>,
    reason: Option<String>,
    action: ChoiceAction,
}

fn open_local_path(path: &std::path::Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file
            .write_all(b"version = 1\n")
            .map_err(|error| error.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    #[cfg(windows)]
    let result = std::process::Command::new("notepad.exe").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-e")
        .arg(path)
        .spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

fn concise_path_title(path: &str) -> String {
    let path = path.trim();
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return if path.starts_with('/') {
            "/".into()
        } else {
            "Terminal".into()
        };
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or("Terminal")
        .to_owned()
}

fn concise_tab_title(title: &str) -> &str {
    let title = title.trim();
    let bytes = title.as_bytes();
    let is_drive_path = bytes.len() > 2 && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    if title.starts_with('/') || title.starts_with("~/") || title.starts_with('\\') || is_drive_path
    {
        let trimmed = title.trim_end_matches(['/', '\\']);
        trimmed
            .rsplit(['/', '\\'])
            .next()
            .filter(|segment| !segment.is_empty())
            .unwrap_or(if title.starts_with('/') {
                "/"
            } else {
                "Terminal"
            })
    } else {
        title
    }
}

fn observed_caption_title(title: &str) -> Option<&str> {
    let title = title.trim();
    (!title.is_empty() && !title.eq_ignore_ascii_case("Terminal")).then(|| concise_tab_title(title))
}

fn cache_surface_name(
    names: &mut HashMap<SurfaceId, (compi_protocol::ProcessLifetimeId, String, Option<String>)>,
    view: &SurfaceView,
) {
    let Some(snapshot) = view.mirror.snapshot() else {
        return;
    };
    let title = observed_caption_title(&snapshot.title);
    let directory = snapshot
        .current_directory
        .as_deref()
        .filter(|directory| !directory.trim().is_empty());
    if title.is_none() && directory.is_none() {
        return;
    }
    let Some(cached) = names.get_mut(&view.surface_id) else {
        names.insert(
            view.surface_id.clone(),
            (
                view.lifetime.clone(),
                title.unwrap_or_default().to_owned(),
                directory.map(str::to_owned),
            ),
        );
        return;
    };
    if cached.0 != view.lifetime {
        *cached = (view.lifetime.clone(), String::new(), None);
    }
    if let Some(title) = title
        && cached.1 != title
    {
        cached.1 = title.to_owned();
    }
    if let Some(directory) = directory
        && cached.2.as_deref() != Some(directory)
    {
        cached.2 = Some(directory.to_owned());
    }
}

#[derive(Clone)]
struct TabPane {
    pane_id: PaneId,
    title: String,
    directory: Option<String>,
    /// Floating in this window; shown in the pane list.
    floating: bool,
}

impl CompiApp {
    /// The project of the tab holding pane `pane_id`.
    fn pane_project(&self, pane_id: &PaneId) -> Option<&compi_protocol::Project> {
        self.workspace
            .as_ref()?
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find(|tab| layout_contains_pane(&tab.layout, pane_id))?
            .project
            .as_ref()
    }

    fn tab_panes(&self, tab: &WorkspaceTab) -> Vec<TabPane> {
        crate::arrangement::leaves(&tab.layout)
            .into_iter()
            .enumerate()
            .filter_map(|(index, leaf)| match leaf {
                LayoutNode::Content { pane_id, content } => {
                    let (title, directory) = match content {
                        compi_protocol::PaneContent::Files(folder) => {
                            (folder.folder_name().to_owned(), Some(folder.root))
                        }
                        compi_protocol::PaneContent::Settings(_) => ("Settings".to_owned(), None),
                        compi_protocol::PaneContent::Monitor(_) => ("Monitor".to_owned(), None),
                        compi_protocol::PaneContent::Review(_) => ("Review".to_owned(), None),
                        compi_protocol::PaneContent::Browser(browser) => {
                            (self.browser_title(&pane_id, &browser.url), None)
                        }
                        compi_protocol::PaneContent::Chat(chat) => (
                            self.thread_name(&chat.id)
                                .unwrap_or_else(|| chat.harness.name().to_owned()),
                            Some(chat.folder),
                        ),
                    };
                    Some(TabPane {
                        floating: self.state.is_floating(&pane_id),
                        pane_id,
                        title,
                        directory,
                    })
                }
                LayoutNode::Pane {
                    pane_id,
                    surface_id,
                    ..
                } => Some(self.terminal_tab_pane(index, pane_id, &surface_id)),
                LayoutNode::Split { .. } => None,
            })
            .collect()
    }

    fn terminal_tab_pane(&self, index: usize, pane_id: PaneId, surface_id: &SurfaceId) -> TabPane {
        let surface = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(surface_id));
        let view = self
            .surface_views
            .iter()
            .find(|view| &view.surface_id == surface_id);
        let snapshot = view.and_then(|view| view.mirror.snapshot());
        let cached = self
            .surface_names
            .get(surface_id)
            .filter(|(lifetime, _, _)| {
                surface.is_none_or(|surface| surface.process_lifetime_id == *lifetime)
            });
        let directory = snapshot
            .and_then(|snapshot| snapshot.current_directory.clone())
            .filter(|directory| !directory.trim().is_empty())
            .or_else(|| cached.and_then(|(_, _, directory)| directory.clone()))
            .or_else(|| {
                surface?
                    .working_directory
                    .as_ref()
                    .map(|cwd| cwd.resolved_wsl_path.clone())
            });
        let title = snapshot
            .and_then(|snapshot| observed_caption_title(&snapshot.title))
            .map(str::to_owned)
            .or_else(|| {
                cached
                    .map(|(_, title, _)| title)
                    .filter(|title| !title.is_empty())
                    .cloned()
            })
            .or_else(|| directory.as_deref().map(concise_path_title))
            .unwrap_or_else(|| format!("Terminal {}", index + 1));
        TabPane {
            floating: self.state.is_floating(&pane_id),
            pane_id,
            title,
            directory,
        }
    }

    fn tab_by_id(&self, tab_id: &TabId) -> Option<&WorkspaceTab> {
        self.workspace
            .as_ref()?
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find(|tab| &tab.id == tab_id)
    }

    /// The tab's pane count and the pane's terminal surface (`None` for content).
    fn tab_pane_target(
        &self,
        tab_id: &TabId,
        pane_id: &PaneId,
    ) -> Option<(usize, Option<SurfaceId>)> {
        let mut leaves = Vec::new();
        collect_leaves(&self.tab_by_id(tab_id)?.layout, &mut leaves);
        let count = leaves.len();
        leaves
            .into_iter()
            .find(|(id, _)| id == pane_id)
            .map(|(_, surface_id)| (count, surface_id))
    }

    fn tab_label(&self, tab: &WorkspaceTab) -> String {
        let panes = self.tab_panes(tab);
        let (primary, secondary) = self.metadata_tab_caption(tab, &panes);
        match secondary {
            Some(secondary) => format!("{primary} · {secondary}"),
            None => primary,
        }
    }

    fn tab_status(&self, tab: &WorkspaceTab) -> String {
        let mut leaves = Vec::new();
        collect_leaves(&tab.layout, &mut leaves);
        let mut statuses = Vec::new();
        for id in leaves.iter().filter_map(|(_, id)| id.as_ref()) {
            if let Some(surface) = self
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.surface(id))
            {
                let label = match surface.status {
                    SurfaceStatus::Running => "Running",
                    SurfaceStatus::Starting => "Starting",
                    SurfaceStatus::Ending => "Ending",
                    SurfaceStatus::Exited => "Exited",
                    SurfaceStatus::Failed => "Failed",
                    SurfaceStatus::Lost => "Ended",
                };
                if !statuses.contains(&label) {
                    statuses.push(label);
                }
            }
        }
        let mut status = statuses.join(", ");
        if let Some(headline) = self
            .tab_program_headline(tab)
            .filter(|_| self.config.program_status.sidebar)
        {
            status = format!(
                "{} · {status}",
                crate::program_status::headline_label(headline)
            );
        }
        if self.state.hidden_tabs.contains(&tab.id) {
            status.push_str(" · Hidden");
        }
        if leaves.len() > 1 {
            status.push_str(&format!(" · {} panes", leaves.len()));
        }
        status
    }
    fn command_label(&self, command: Command) -> &'static str {
        if command == Command::TogglePaneZoom && self.pane_zoomed() {
            "Restore split layout"
        } else if command == Command::ToggleMarkdownRead
            && self
                .focused_content()
                .and_then(|content| content.active.as_ref())
                .is_some_and(|tab| content::is_svg(tab.path()))
        {
            if self.focused_markdown_read() {
                "Edit SVG"
            } else {
                "View SVG"
            }
        } else if command == Command::ToggleMarkdownRead && self.focused_markdown_read() {
            "Edit Markdown"
        } else if command == Command::TogglePaneFloat
            && self
                .focused_pane()
                .is_some_and(|pane| self.state.is_floating(pane))
        {
            "Dock pane"
        } else if command == Command::ToggleTabGroupFold
            && self.selected_group().is_some_and(|group| group.folded)
        {
            "Unfold tab group"
        } else {
            command.spec().label
        }
    }

    fn configured_shortcut(&self, command: Command) -> Option<&str> {
        let platform = if cfg!(target_os = "macos") {
            commands::Platform::Mac
        } else {
            commands::Platform::Windows
        };
        command
            .spec()
            .configured_shortcut(platform, &self.config.keybindings)
    }

    fn overlay_choices(&self, cx: &App) -> Vec<Choice> {
        let query = self.ime_text.to_lowercase();
        let mut choices = Vec::new();
        match &self.overlay {
            Some(Overlay::Palette) => choices = self.palette_choices(cx).0,
            Some(Overlay::Workspaces) => {
                if let Some(workspace) = &self.workspace {
                    for session in &workspace.sessions {
                        if session.label.to_lowercase().contains(&query) {
                            choices.push(Choice {
                                title: session.label.clone(),
                                detail: format!("{} terminal tabs", session.tabs.len()),
                                group: None,
                                reason: None,
                                action: ChoiceAction::Workspace(session.id.clone()),
                            });
                        }
                    }
                }
            }
            Some(Overlay::Tabs { hidden_only }) => {
                if let Some(workspace) = &self.workspace {
                    for session in &workspace.sessions {
                        for tab in &session.tabs {
                            let title = match tab.group.as_ref().and_then(|id| session.group(id)) {
                                Some(group) => format!(
                                    "{} / {} / {}",
                                    session.label,
                                    tab_groups::group_title(group),
                                    self.tab_label(tab)
                                ),
                                None => format!("{} / {}", session.label, self.tab_label(tab)),
                            };
                            if (!hidden_only || self.state.hidden_tabs.contains(&tab.id))
                                && title.to_lowercase().contains(&query)
                            {
                                choices.push(Choice {
                                    title,
                                    detail: self.tab_status(tab),
                                    group: None,
                                    reason: None,
                                    action: ChoiceAction::Tab(tab.id.clone()),
                                });
                            }
                        }
                    }
                }
            }
            Some(Overlay::TabGroups { tab_id }) => {
                choices = self.tab_group_choices(tab_id, &query);
            }
            Some(Overlay::Windows) => {
                for handle in cx.windows() {
                    if let Some(typed) = handle.downcast::<CompiApp>()
                        && let Ok(other) = typed.read(cx)
                        && !std::ptr::eq(other, self)
                        && other.target == self.target
                    {
                        let title = other.window_title.clone();
                        if title.to_lowercase().contains(&query) {
                            choices.push(Choice {
                                title,
                                detail: other.slot_id.clone(),
                                group: None,
                                reason: None,
                                action: ChoiceAction::Window(handle),
                            });
                        }
                    }
                }
            }
            Some(Overlay::Recover { backups }) => {
                choices = self.recover_choices(backups, &query);
            }
            _ => {}
        }
        choices
    }

    /// Every image this window's caches hold for drawing: live terminals' graphics,
    /// previews, the inspected image, Monitor's icons and content panes' images.
    fn cached_images(&self) -> impl Iterator<Item = &Arc<RenderImage>> {
        self.surface_views
            .iter()
            .filter(|view| !view.stop.load(Ordering::Acquire))
            .flat_map(|view| view.image_cache.values().map(|(_, image)| image))
            .chain(
                self.image_previews
                    .iter()
                    .map(|preview| &preview.image.thumbnail),
            )
            .chain(
                self.image_inspector
                    .iter()
                    .filter_map(|inspector| inspector.image.as_ref()),
            )
            .chain(self.monitor.icon_images())
            .chain(self.content.images())
    }

    pub(super) fn render_workspace_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        record_frame_metrics();
        // Compi's resource use draws the samples; Copy diagnostics copies them. A sample
        // arrives with the 500 ms poll, whose event redraws the window, so sampling never
        // asks for frames of its own: the frame rate counts only frames something caused.
        let performance_visible = self.settings_row_shown(settings::RESOURCES_ROW)
            || self.settings_row_shown(settings::DIAGNOSTICS_ROW);
        self.performance_enabled.store(
            self.state.show_fps || performance_visible,
            Ordering::Release,
        );
        if let Some(started) = self.overlay_closing_since {
            if started.elapsed() >= dialogs::overlay_close_duration() {
                self.finish_dismiss_overlay();
            } else {
                let view_id = cx.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(view_id));
            }
        }
        if let Some((
            appearance,
            favorites,
            ui_font,
            density,
            terminal_font,
            chat_text_size,
            file_text_size,
            ui_text_sizes,
        )) = self.pending_appearance_reload.take()
        {
            self.sync_global_appearance(
                appearance,
                favorites,
                ui_font,
                density,
                terminal_font,
                chat_text_size,
                file_text_size,
                ui_text_sizes,
                window,
            );
            self.regions.redraw_views(window);
            self.redraw_transcripts(window);
        }
        if self.refresh_typography(window) {
            self.rebuild_layout(window, true);
            self.regions.redraw_views(window);
            self.redraw_transcripts(window);
        }
        self.restart_visible_lost_shell();
        self.prune_tab_menu(window, cx);
        if self.tab_bar_visible() {
            self.refresh_tab_strip(window);
        }
        if self.rebuild_layout(window, false) {
            let view_id = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(view_id));
        }
        self.sync_editor_theme(cx);
        controls::set_spinner_style(self.config.spinner);
        motion::set_motion(self.config.motion, cx);
        self.prepare_views(window, cx);
        self.prepare_content(window, cx);
        self.prepare_settings(window, cx);
        self.prepare_monitor(window, cx);
        self.prepare_review(window, cx);
        self.prepare_browsers(window, cx);
        self.prepare_chats(window, cx);
        self.reconcile_keyboard_focus(window, cx);
        for view in &mut self.surface_views {
            if !view.stop.load(Ordering::Acquire) {
                view.refresh_images(
                    self.typography.cell_width,
                    self.typography.cell_height,
                    self.event_tx.clone(),
                );
            }
        }
        if self.surface_views.iter().any(|view| view.image_retry) {
            let view_id = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(view_id));
        }
        // Release sprite-atlas entries as application caches release offscreen
        // graphics, removed previews, and closed inspections. While the caches hold
        // the images of the last scan, there is nothing to match.
        let images = regions::ImageSetKey::of(
            self.cached_images()
                .map(|image| Arc::as_ptr(image) as usize),
        );
        if self.regions.images.due(images, self.rendered_images.len()) {
            let mut ids = std::mem::take(&mut self.rendered_image_ids);
            let mut rendered = std::mem::take(&mut self.rendered_images);
            ids.clear();
            for image in self.cached_images() {
                let id = Arc::as_ptr(image) as usize;
                ids.insert(id);
                rendered.entry(id).or_insert_with(|| image.clone());
            }
            rendered.retain(|id, image| {
                if ids.contains(id) {
                    true
                } else {
                    let _ = window.drop_image(image.clone());
                    false
                }
            });
            self.regions.images.scanned(images, rendered.len());
            self.rendered_image_ids = ids;
            self.rendered_images = rendered;
        }
        let colors = *self.colors();
        let title = self
            .selected_tab()
            .map(|tab| format!("{} · Compi", self.tab_label(tab)))
            .unwrap_or_else(|| "Compi".into());
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        for view in &mut self.surface_views {
            if view.diagnostic_screen_logged
                && !view.diagnostic_frame_logged
                && (self
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.pane(&view.pane_id).is_some())
                    || self
                        .float_layouts
                        .iter()
                        .any(|float| float.pane.pane_id == view.pane_id))
                && let Some(started_at) = view.diagnostic_started_at
            {
                view.diagnostic_frame_logged = true;
                let surface_id = view.surface_id.clone();
                let lifetime = view.lifetime.clone();
                window.on_next_frame(move |_, _| {
                    perf::log_surface_startup_stage(
                        &surface_id,
                        &lifetime,
                        "client_first_nonempty_frame",
                        started_at.elapsed(),
                    );
                });
            }
        }
        if self.ready_probe_render_pending && !self.ready_probe_logged {
            self.ready_probe_render_pending = false;
            self.ready_probe_logged = true;
            let started_at = self.started_at;
            let sent_at = self.ready_probe_sent_at;
            window.on_next_frame(move |_, _| {
                perf::log_startup_metric("ready_for_input_ms", started_at.elapsed());
                if let Some(sent_at) = sent_at {
                    perf::log_startup_metric("input_to_render_ms", sent_at.elapsed());
                }
            });
        }
        if !self.pending_present_latency_ids.is_empty() {
            let ids = std::mem::take(&mut self.pending_present_latency_ids);
            window.on_next_frame(move |_, _| {
                for id in ids {
                    perf::log_input_latency_stage(id, "frame_presented", None);
                }
            });
        }
        let notice = self
            .global_error
            .clone()
            .map(|error| (error, false, true))
            .or_else(|| {
                self.surface_views
                    .is_empty()
                    .then(|| self.connection_error.clone())
                    .flatten()
                    .map(|error| (error, true, true))
            })
            .or_else(|| {
                self.state_save_error
                    .lock()
                    .ok()?
                    .as_ref()
                    .map(|error| (format!("Window state is unsaved: {error}"), false, false))
            });
        let root = div()
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .when(self.effective_background_opacity() >= 1.0, |root| {
                root.bg(material_color(colors.background, 1.0))
            })
            .flex()
            .flex_col()
            .font_family(self.ui_font.family())
            .text_size(px(UI_BODY_TEXT_SIZE))
            .font_weight(FontWeight::NORMAL)
            .text_color(color(colors.foreground))
            .capture_key_down(cx.listener(|this, _: &KeyDownEvent, _, _| {
                this.notifications.input_seen();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_app_key(event, window, cx)
                    || (this.overlay.is_none() && this.handle_keystroke(&event.keystroke))
                {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(Self::on_workspace_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_workspace_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_workspace_mouse_up))
            .child(gpui_base::TextSelectionLayer)
            .child(self.render_input_watch(cx))
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .when_some(
                        {
                            let drawn = self.drawn_sidebar_extent();
                            (drawn > 0.0).then_some(drawn)
                        },
                        |row, drawn| {
                            let full = self.sidebar_full_extent();
                            let sliding = (drawn - full).abs() > 0.5;
                            // Its own view, drawn again only when what it shows changed.
                            let view = self.scaled(
                                crate::config::UiTextArea::Sidebar,
                                div().w(px(full)).h_full().flex_none().child(
                                    self.regions
                                        .sidebar
                                        .clone()
                                        .cached(gpui::StyleRefinement::default().size_full()),
                                ),
                            );
                            row.child(if sliding {
                                div()
                                    .relative()
                                    .w(px(drawn))
                                    .h_full()
                                    .flex_none()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .right_0()
                                            .w(px(full))
                                            .child(view),
                                    )
                                    .into_any_element()
                            } else {
                                view
                            })
                        },
                    )
                    .child(self.render_panes(cx)),
            )
            .when_some(notice, |root, (error, can_reconnect, dismissible)| {
                // Pages under the banner and its margin are cut back to the panes row,
                // as under a float above all others.
                root.child(
                    div()
                        .relative()
                        .flex_none()
                        .px_2()
                        .pb_2()
                        .children(self.record_browser_float(usize::MAX))
                        .child(motion::reveal(
                            "error-banner",
                            true,
                            motion::OVERLAY,
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(RADIUS_CARD))
                                .bg(color(colors.surface))
                                .border_1()
                                .border_color(color(colors.error))
                                .text_color(color(colors.error))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(div().min_w_0().child(error))
                                .when(can_reconnect || dismissible, |banner| {
                                    banner.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .gap_3()
                                            .when(can_reconnect, |actions| {
                                                actions.child(self.command_button(
                                                    "error-reconnect",
                                                    "Reconnect",
                                                    Command::Reconnect,
                                                    cx,
                                                ))
                                            })
                                            .when(dismissible, |actions| {
                                                actions.child(
                                                    controls::text_button(
                                                        "dismiss-error",
                                                        "Dismiss",
                                                    )
                                                    .ghost()
                                                    .header()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if can_reconnect {
                                                            this.connection_error = None;
                                                        } else {
                                                            this.global_error = None;
                                                        }
                                                        cx.notify();
                                                    })),
                                                )
                                            }),
                                    )
                                }),
                            |banner, frame| {
                                banner
                                    .relative()
                                    .top(px(8.0 * (1.0 - frame.progress)))
                                    .opacity(frame.progress)
                                    .into_any_element()
                            },
                        )),
                )
            })
            .child(self.render_corner(window, cx))
            .when(self.state.show_fps, |root| {
                root.child(self.render_fps_overlay())
            })
            .when(self.overlay.is_some(), |root| {
                root.child(self.scaled(
                    crate::config::UiTextArea::Interface,
                    if let Some(picker) = &self.add_project {
                        self.animate_overlay(self.render_add_project(picker, window, cx), true)
                    } else {
                        self.render_overlay(window, cx)
                    },
                ))
            })
            .when_some(
                self.drag_position
                    .filter(|_| self.dragging_tab.is_some() || self.dragging_group.is_some()),
                |root, position| {
                    root.child(
                        div()
                            .absolute()
                            .left(position.x + px(12.0))
                            .top(position.y + px(12.0))
                            .px_3()
                            .py_2()
                            .rounded(px(RADIUS_CARD))
                            .shadow(island_shadow(true))
                            .bg(color(colors.surface))
                            .border_1()
                            .border_color(color(colors.border))
                            .text_size(px(UI_SMALL_TEXT_SIZE))
                            .child(if self.dragging_group.is_some() {
                                "Move tab group"
                            } else {
                                "Move terminal tab"
                            }),
                    )
                },
            )
            .children(self.render_pane_drag_card())
            .children(self.render_chat_model_overlay(window, cx))
            .children(self.render_menus(window, cx));
        root.into_any_element()
    }

    /// A labeled button that runs `command`, disabled (with the reason as its tooltip)
    /// while the command cannot run.
    fn command_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        command: Command,
        cx: &Context<Self>,
    ) -> controls::Control {
        let reason = command
            .disabled_reason(&self.command_context(cx))
            .map(str::to_owned);
        controls::text_button(id, label)
            .header()
            .disabled_because(reason)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute(command, window, cx);
                cx.stop_propagation();
            }))
    }

    fn command_icon_button(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: ChromeIcon,
        command: Command,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let reason = command
            .disabled_reason(&self.command_context(cx))
            .map(str::to_owned);
        let disabled = reason.is_some();
        let label = self.command_label(command);
        let title = match self.configured_shortcut(command) {
            Some(shortcut) => format!("{label} · {shortcut}"),
            None => label.to_owned(),
        };
        // A toggle that is on (the sidebar shown, a zoomed pane) has the selected fill.
        let (rest, hover) = if active {
            (colors.selected, colors.selected)
        } else {
            (controls::CLEAR, colors.surface_hover)
        };
        let fill = controls::hover_fill("hover", rest, hover, colors.pressed)
            .rounded(px(RADIUS_CONTROL))
            .inert(disabled);
        div()
            .id(id)
            .relative()
            .size(px(HEIGHT_TOOLBAR))
            .rounded(px(RADIUS_CONTROL))
            .flex()
            .items_center()
            .justify_center()
            .when(disabled, |button| button.opacity(OPACITY_DISABLED))
            .child(fill)
            .when(!disabled, |button| button.cursor_pointer())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!disabled, |button| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.execute(command, window, cx);
                    cx.stop_propagation();
                }))
            })
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip_below_y(
                CHROME_HEIGHT,
                title,
                reason.map(Into::into),
                None,
            ))
            .child(chrome_icon(
                icon,
                color(if active {
                    colors.foreground
                } else {
                    colors.muted
                }),
            ))
            .into_any_element()
    }

    fn pane_actions_menu_button(&self, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        div()
            .id("pane-actions-menu")
            .relative()
            .size(px(HEIGHT_TOOLBAR))
            .rounded(px(RADIUS_CONTROL))
            .flex()
            .items_center()
            .justify_center()
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(px(RADIUS_CONTROL)),
            )
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_header_pane_menu(window, cx);
                cx.stop_propagation();
                cx.notify();
            }))
            .when(self.context_menu.is_none(), |button| {
                button
                    .tooltip_show_delay(controls::tooltip_delay())
                    .tooltip(controls::tooltip_below_y(
                        CHROME_HEIGHT,
                        "Pane actions",
                        None,
                        None,
                    ))
            })
            .child(chrome_icon(ChromeIcon::PaneActions, color(colors.muted)))
            .into_any_element()
    }

    fn tab_bar_visible(&self) -> bool {
        match self.config.tab_bar_visibility {
            crate::config::TabBarVisibility::Always => true,
            crate::config::TabBarVisibility::OnHover => self.tab_bar_hovered,
            crate::config::TabBarVisibility::SidebarOnly => false,
        }
    }

    /// The tab strip's chips and the new-tab drop space, scrolling sideways; drawn by
    /// `regions::TabStripView` inside the title bar.
    fn render_tab_chips(
        &self,
        motion: &mut motion::StripMotion<tab_groups::Chip>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let header_alpha = self.effective_background_opacity();
        let (window_width, _) = logical_viewport_dimensions(window);
        let metrics = header_metrics(window_width, titlebar_leading_width(window));
        let session = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.state.selected_session(workspace));
        // A pane dragged over the tab bar: the tab it would join, or new-tab space.
        let pane_drop = self.pane_drag_tab_target();
        let new_tab_drop = matches!(pane_drop, Some(None));
        let drop_mark = self.strip_drop_mark(window);
        let chips = &self.tab_strip.chips;
        // Tab chips (and the new-tab drop space) are toolbar-high, centred in the bar.
        let chip_inset = (CHROME_HEIGHT - HEIGHT_TOOLBAR) / 2.0;
        // `line`: the tab's group colour, and whether it is the group's last chip.
        let render_tab = |index: usize,
                          tab: &WorkspaceTab,
                          width: f32,
                          line: Option<(u32, bool)>| {
            let id = tab.id.clone();
            let context_id = id.clone();
            let close_id = id.clone();
            let close_title = match self.configured_shortcut(Command::RemoveTab) {
                Some(shortcut) => format!("Close tab · {}", controls::key_label(shortcut)),
                None => "Close tab".to_owned(),
            };
            let selected = self
                .selected_tab()
                .is_some_and(|selected| selected.id == id);
            let picked = self.tab_pick.contains(&id);
            let context_session = session.map(|session| session.id.clone());
            let panes = self.tab_panes(tab);
            let (primary, secondary) = self.metadata_tab_caption(tab, &panes);
            let drop_here = pane_drop.is_some_and(|tab| tab == Some(&id));
            let headline = (self.config.program_status.tabs)
                .then(|| self.tab_program_headline(tab))
                .flatten();
            let full_title = match &secondary {
                Some(secondary) => format!("{primary} · {secondary}"),
                None => primary.clone(),
            };
            let (tooltip_title, tooltip_detail) =
                self.tab_tooltip(tab, &full_title, headline.is_some());
            let tab_chat = self.tab_chat_content(tab);
            let tab_leading = tab_chat
                .map(|chat| controls::TooltipIcon::Image(chat::harness_mark(chat.harness)))
                .unwrap_or(controls::TooltipIcon::Glyph(
                    controls::IconName::SquareTerminal,
                ));
            let tab_badge = headline.map(|headline| {
                (
                    crate::program_status::state_label(headline.state).into(),
                    self.program_state_color(headline.state),
                )
            });
            let mut tab_rows: Vec<controls::TooltipRow> = Vec::new();
            if let Some(branch) = tab_chat
                .and_then(|chat| chat.worktree.as_ref())
                .map(|wt| wt.branch.trim())
                .filter(|branch| !branch.is_empty())
            {
                tab_rows.push(controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(controls::IconName::GitBranch)),
                    branch.to_owned(),
                ));
            }
            if let Some(project) = tab.project.as_ref() {
                let mut parts = vec![self.project_name(project)];
                let short_root = chat::folder_label(&project.root);
                if !short_root.is_empty() && short_root.as_ref() != parts[0] {
                    parts.push(short_root.to_string());
                }
                tab_rows.push(controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(controls::IconName::Folder)),
                    parts.join(" · "),
                ));
            }
            if let Some(group) = self.tab_group(&tab.id) {
                tab_rows.push(controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(controls::IconName::ListTree)),
                    format!("In {}", tab_groups::group_title(group)),
                ));
            }
            if let Some(detail) = tooltip_detail {
                let dot =
                    headline.map(|h| controls::TooltipIcon::Dot(self.program_state_color(h.state)));
                for line in detail
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                {
                    tab_rows.push(controls::TooltipRow::new(dot, line.to_owned()));
                }
            }
            let tab_hover_card = controls::TooltipCard {
                leading: Some(tab_leading),
                title: tooltip_title.into(),
                badge: tab_badge,
                rows: tab_rows,
            };
            // Not over its own menu or while the tab is dragged.
            let tooltip = !self.tab_menu_open()
                && self.context_menu.is_none()
                && self.dragging_tab.is_none()
                && self.dragging_group.is_none();
            let program_status =
                headline.map(|headline| self.program_status_glyph(headline, false));
            let on_press = cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                let shift = event.modifiers.shift;
                let toggle = event.modifiers.control || event.modifiers.platform;
                if shift || toggle {
                    // Picking only: the tab is not opened, and no drag starts.
                    let order = this.strip_tab_order();
                    this.pick_click(&order, &id, shift, toggle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                this.select_terminal(id.clone(), false);
                this.pick_click(&[], &id, false, false);
                this.dragging_tab = Some(id.clone());
                this.tab_drag_origin = Some(event.position);
                this.titlebar_drag = false;
                cx.stop_propagation();
                cx.notify();
            });
            let on_menu = cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                // Picked tabs act together; otherwise the menu targets this tab
                // without switching to it, its pane actions on its own panes.
                let picked = context_session.clone().is_some_and(|session_id| {
                    this.open_pick_menu(context_id.clone(), session_id, event.position, window, cx)
                });
                if !picked {
                    this.open_tab_menu(context_id.clone(), event.position, window, cx);
                }
                cx.stop_propagation();
                cx.notify();
            });
            let on_close = cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select_terminal(close_id.clone(), false);
                this.execute(Command::RemoveTab, window, cx);
                cx.stop_propagation();
            });
            // The hover fill and the close button fade in together as the pointer
            // comes over the chip.
            controls::hover_fade(("tab-chip", index), move |fade, _, _| {
                div()
                    .id(("terminal-tab", index))
                    .relative()
                    .h_full()
                    .w(px(width))
                    .flex_none()
                    // Narrower than its content while it widens in.
                    .overflow_hidden()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(color(if selected {
                        colors.foreground
                    } else {
                        colors.muted
                    }))
                    .cursor_pointer()
                    .child(
                        div()
                            .absolute()
                            .left(px(2.0))
                            .right(px(2.0))
                            .top(px(chip_inset + 1.0))
                            .bottom(px(chip_inset + 1.0))
                            .rounded(px(RADIUS_CONTROL))
                            // The selected chip's fill is the strip's sliding highlight.
                            .when(picked && !selected, |tab| {
                                tab.bg(color(colors.selected).opacity(header_alpha))
                                    .border_1()
                                    .border_color(color(colors.line_subtle()).opacity(header_alpha))
                            })
                            .when(!selected && !picked, |tab| {
                                let fill =
                                    fade.mix(controls::CLEAR, colors.surface_hover, colors.pressed);
                                tab.bg(color(fill).opacity(header_alpha)).when(
                                    fade.hover > 0.01,
                                    |tab| {
                                        tab.border_1().border_color(
                                            color(colors.line_subtle())
                                                .opacity(header_alpha * fade.hover),
                                        )
                                    },
                                )
                            })
                            // A pane dragged over the tab: the active drop target.
                            .when(drop_here, |tab| {
                                tab.border_1()
                                    .border_color(color(colors.accent))
                                    .bg(color(colors.accent).opacity(pane_drag::ZONE_FILL_ALPHA))
                            }),
                    )
                    .on_mouse_down(MouseButton::Left, on_press)
                    .on_mouse_down(MouseButton::Right, on_menu)
                    .child(
                        // Glyph and title share one hover: the full title and, when panes
                        // report, their status. The close button keeps its own.
                        div()
                            .id(("tab-label", index))
                            .min_w_0()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(program_status)
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_initial()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .font_weight(if selected {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .child(primary),
                                    )
                                    .when_some(secondary, |label, secondary| {
                                        label.child(div().flex_none().child("·")).child(
                                            div()
                                                .min_w_0()
                                                .flex_none()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(secondary),
                                        )
                                    }),
                            )
                            .when(tooltip, |label| {
                                label.tooltip_show_delay(controls::tooltip_delay()).tooltip(
                                    controls::tooltip_card_below_y(CHROME_HEIGHT, tab_hover_card),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .opacity(fade.hover)
                            .when(fade.hover == 0.0, |close| close.invisible())
                            .child(controls::hover_fade(
                                ("close-tab-fade", index),
                                move |press, _, _| {
                                    // Over the tab's own hover or selected fill, so one
                                    // step stronger.
                                    let fill =
                                        press.mix(controls::CLEAR, colors.pressed, colors.pressed);
                                    div()
                                        .id(("close-tab", index))
                                        .size(px(HEIGHT_COMPACT))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(RADIUS_CONTROL))
                                        .bg(color(fill))
                                        .cursor_pointer()
                                        .text_color(color(colors.muted))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(on_close)
                                        .tooltip_show_delay(controls::tooltip_delay())
                                        .tooltip(controls::tooltip_below_y(
                                            CHROME_HEIGHT,
                                            close_title,
                                            Some("Ends the processes in its panes".into()),
                                            None,
                                        ))
                                        .child(chrome_icon(ChromeIcon::Close, color(colors.muted)))
                                },
                            )),
                    )
                    .when_some(line, |chip, (tint, last)| {
                        chip.child(
                            div()
                                .absolute()
                                .left_0()
                                .right(px(if last { 4.0 } else { 0.0 }))
                                .bottom_0()
                                .h(px(2.0))
                                .bg(color(tint)),
                        )
                    })
            })
            .into_any_element()
        };
        let selected = self
            .selected_tab()
            .map(|tab| tab_groups::Chip::Tab(tab.id.clone()));
        let frame = motion.frame_at(
            regions::stamp_of(session.map(|session| &session.id)),
            chips
                .iter()
                .map(|placed| (placed.chip.clone(), placed.end - placed.start)),
            selected.as_ref(),
            Instant::now(),
            motion::reduced(),
        );
        if frame.moving {
            window.request_animation_frame();
        }
        let origin = chips.first().map_or(0.0, |placed| placed.start);
        let highlight = frame.highlight.map(|(x, width)| {
            div()
                .absolute()
                .left(px(origin + x + 2.0))
                .w(px((width - 4.0).max(0.0)))
                .top(px(chip_inset + 1.0))
                .bottom(px(chip_inset + 1.0))
                .rounded(px(RADIUS_CONTROL))
                .overflow_hidden()
                .border_1()
                .border_color(color(colors.line()).opacity(header_alpha))
                .bg(color(colors.raised()).opacity(header_alpha))
                .shadow(controls::selected_shadow(colors.is_dark()))
                .when(colors.is_dark(), |chip| {
                    chip.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(4.0))
                            .right(px(4.0))
                            .h(px(1.0))
                            .bg(color(colors.foreground).opacity(0.08 * header_alpha)),
                    )
                })
        });
        let tabs = frame.chips.into_iter().filter_map(|drawn| {
            if drawn.leaving {
                // A closed chip's room, collapsing where it stood.
                return Some(div().h_full().w(px(drawn.width)).flex_none().into_any_element());
            }
            let index = chips.iter().position(|placed| placed.chip == drawn.key)?;
            let placed = &chips[index];
            let session = session?;
            let width = drawn.width;
            let group_of = |id: &TabId| {
                session
                    .tabs
                    .iter()
                    .find(|tab| &tab.id == id)
                    .and_then(|tab| tab.group.as_ref())
            };
            match &placed.chip {
                tab_groups::Chip::Tab(id) => {
                    let tab = session.tabs.iter().find(|tab| &tab.id == id)?;
                    let line = tab.group.as_ref().and_then(|group| session.group(group)).map(
                        |group| {
                            let last = !matches!(
                                chips.get(index + 1).map(|next| &next.chip),
                                Some(tab_groups::Chip::Tab(next)) if group_of(next) == Some(&group.id)
                            );
                            (self.group_color(group.color), last)
                        },
                    );
                    let chip = render_tab(index, tab, width, line);
                    Some(if drawn.offset_x == 0.0 && drawn.opacity >= 1.0 {
                        chip
                    } else {
                        div()
                            .relative()
                            .flex_none()
                            .h_full()
                            .left(px(drawn.offset_x))
                            .opacity(drawn.opacity)
                            .child(chip)
                            .into_any_element()
                    })
                }
                tab_groups::Chip::Label(id) => {
                    let group = session.group(id)?;
                    let count = session
                        .tabs
                        .iter()
                        .filter(|tab| tab.group.as_ref() == Some(id))
                        .count();
                    let lit = matches!(&drop_mark, Some(tab_groups::DropMark::Label(lit)) if lit == id);
                    let chip = self.render_group_label(index, group, count, width, lit, cx);
                    Some(if drawn.offset_x == 0.0 && drawn.opacity >= 1.0 {
                        chip
                    } else {
                        div()
                            .relative()
                            .flex_none()
                            .h_full()
                            .left(px(drawn.offset_x))
                            .opacity(drawn.opacity)
                            .child(chip)
                            .into_any_element()
                    })
                }
            }
        });
        div()
            .id("terminal-tabs")
            .size_full()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll_handle)
            .on_scroll_wheel(cx.listener(Self::on_tab_scroll))
            .children(highlight)
            .children(tabs)
            .when(new_tab_drop, |strip| {
                strip.child(
                    div()
                        .relative()
                        .h_full()
                        .w(px(metrics.tab_width))
                        .flex_none()
                        .px_3()
                        .flex()
                        .items_center()
                        .text_color(color(colors.foreground))
                        .child(
                            div()
                                .absolute()
                                .left(px(2.0))
                                .right(px(2.0))
                                .top(px(chip_inset))
                                .bottom(px(chip_inset))
                                .rounded(px(RADIUS_CONTROL))
                                .border_1()
                                .border_color(color(colors.accent))
                                .bg(color(colors.accent).opacity(pane_drag::ZONE_FILL_ALPHA)),
                        )
                        .child("New tab"),
                )
            })
            .into_any_element()
    }

    fn render_titlebar(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let header_alpha = self.effective_background_opacity();
        let (window_width, _) = logical_viewport_dimensions(window);
        let leading_width = titlebar_leading_width(window);
        let metrics = header_metrics(window_width, leading_width);
        let trailing_width =
            WINDOW_CONTROLS_WIDTH + HEADER_BUTTON_SLOT_WIDTH + metrics.pane_actions_width;
        let tab_region_right = (window_width - trailing_width).max(leading_width);
        let drop_mark = self.strip_drop_mark(window);
        // The drop bar is toolbar-high, as the chips are, centred in the bar.
        let chip_inset = (CHROME_HEIGHT - HEIGHT_TOOLBAR) / 2.0;
        div()
            .id("workspace-titlebar")
            .h(px(CHROME_HEIGHT))
            .w_full()
            .flex_none()
            .relative()
            .text_size(px(UI_SMALL_TEXT_SIZE))
            .bg(material_color(self.canvas_color(), header_alpha))
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if this.tab_bar_hovered != *hovered {
                    this.tab_bar_hovered = *hovered;
                    if this.config.tab_bar_visibility == crate::config::TabBarVisibility::OnHover {
                        if *hovered {
                            this.refresh_tab_strip(window);
                        }
                        cx.notify();
                    }
                }
            }))
            // Comfy's gutter already separates the header from the pane islands.
            .when(!self.comfy(), |bar| {
                bar.border_b_1().border_color(color(colors.border))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _| {
                    // Empty space between the chips: the pick is dropped.
                    this.clear_tab_pick();
                    this.titlebar_drag = true;
                    this.tab_drag_origin = Some(event.position);
                    #[cfg(target_os = "macos")]
                    if event.click_count == 2 {
                        window.titlebar_double_click();
                        this.titlebar_drag = false;
                    }
                    #[cfg(windows)]
                    if event.click_count == 2 {
                        toggle_window_maximized(window);
                        this.titlebar_drag = false;
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_header_menu(event.position, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("app-mark-slot")
                    .absolute()
                    .left(px(leading_width - TITLEBAR_BRAND_WIDTH))
                    .top_0()
                    .h_full()
                    .w(px(HEADER_BUTTON_SLOT_WIDTH))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(brand::titlebar_mark(&self.theme)),
            )
            .child(
                div()
                    .id("sidebar-toggle-slot")
                    .absolute()
                    .left(px(leading_width - HEADER_BUTTON_SLOT_WIDTH))
                    .top_0()
                    .h_full()
                    .w(px(HEADER_BUTTON_SLOT_WIDTH))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child({
                        let toggle = self.command_icon_button(
                            "sidebar-toggle",
                            ChromeIcon::Sidebar,
                            Command::ToggleSidebar,
                            self.sidebar_open,
                            cx,
                        );
                        // With the sidebar hidden, Quick Appearance opens from here.
                        if !self.sidebar_open && self.popup == Some(Popup::QuickAppearance) {
                            self.render_quick_appearance(
                                "quick-appearance-header",
                                toggle,
                                Anchor::TopLeft,
                                false,
                                window,
                                cx,
                            )
                        } else {
                            toggle
                        }
                    })
                    .when(self.whats_new_dot() || self.update_dot, |slot| {
                        slot.child(
                            div()
                                .absolute()
                                .top(px(9.0))
                                .right(px(9.0))
                                .size(px(DOT))
                                .rounded_full()
                                .bg(color(colors.accent)),
                        )
                    }),
            )
            .when_some(
                match &drop_mark {
                    Some(tab_groups::DropMark::Bar(x)) => Some(*x),
                    _ => None,
                },
                |bar, x| {
                    let insertion =
                        (leading_width + f32::from(self.tab_scroll_handle.offset().x) + x - 1.0)
                            .clamp(leading_width, tab_region_right);
                    bar.child(
                        div()
                            .absolute()
                            .left(px(insertion))
                            .top(px(chip_inset))
                            .bottom(px(chip_inset))
                            .w(px(2.0))
                            .bg(color(colors.accent)),
                    )
                },
            )
            .when(self.tab_bar_visible(), |bar| {
                // The chips are their own view, drawn again only when what they show
                // changed; the bar around them stays the window's.
                bar.child(
                    div()
                        .absolute()
                        .left(px(leading_width))
                        .right(px(trailing_width))
                        .h_full()
                        .child(
                            self.regions
                                .tab_strip
                                .clone()
                                .cached(gpui::StyleRefinement::default().size_full()),
                        ),
                )
            })
            .child(
                div()
                    .id("new-terminal-slot")
                    .absolute()
                    .right(px(WINDOW_CONTROLS_WIDTH + metrics.pane_actions_width))
                    .top_0()
                    .h_full()
                    .w(px(HEADER_BUTTON_SLOT_WIDTH))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.open_new_tab_menu(event.position, window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(self.command_icon_button(
                        "new-terminal",
                        ChromeIcon::Add,
                        Command::NewTab,
                        false,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("pane-actions-slot")
                    .absolute()
                    .right(px(WINDOW_CONTROLS_WIDTH))
                    .top_0()
                    .h_full()
                    .w(px(metrics.pane_actions_width))
                    .border_l_1()
                    .border_color(color(colors.border))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match metrics.pane_actions {
                        PaneActionsMode::Full => div()
                            .flex()
                            .items_center()
                            .child(self.command_icon_button(
                                "split-right",
                                ChromeIcon::SplitRight,
                                Command::SplitRight,
                                false,
                                cx,
                            ))
                            .child(self.command_icon_button(
                                "split-down",
                                ChromeIcon::SplitDown,
                                Command::SplitDown,
                                false,
                                cx,
                            ))
                            .child(self.command_icon_button(
                                "toggle-pane-zoom",
                                if self.pane_zoomed() {
                                    ChromeIcon::PaneRestore
                                } else {
                                    ChromeIcon::PaneZoom
                                },
                                Command::TogglePaneZoom,
                                self.pane_zoomed(),
                                cx,
                            ))
                            .into_any_element(),
                        PaneActionsMode::Compact => self.pane_actions_menu_button(cx),
                    }),
            )
            .when(cfg!(windows), |bar| {
                bar.child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .h_full()
                        .w(px(WINDOW_CONTROLS_WIDTH))
                        .flex()
                        .child(window_control(
                            "minimize",
                            ChromeIcon::Minimize,
                            WindowControlArea::Min,
                            false,
                            colors,
                        ))
                        .child(window_control(
                            "maximize",
                            ChromeIcon::Maximize,
                            WindowControlArea::Max,
                            false,
                            colors,
                        ))
                        .child(window_control(
                            "close-window",
                            ChromeIcon::Close,
                            WindowControlArea::Close,
                            true,
                            colors,
                        )),
                )
            })
            .into_any_element()
    }

    fn on_sidebar_divider_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.click_count == 2 {
            self.sidebar_width = self.config.configured_sidebar_width;
            self.state.sidebar_width = self.sidebar_width;
            self.save_state();
        } else {
            self.sidebar_drag = true;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Comfy's sidebar resize handle: the gap between the sidebar island and the panes,
    /// which is the pane canvas's left gutter, widened to `SEAM_GRAB` around its centre.
    /// A thin line shows on hover or drag.
    fn render_sidebar_gap_handle(&self, cx: &Context<Self>) -> impl IntoElement {
        let tint = self.colors().muted;
        let rest = if self.sidebar_drag {
            tint
        } else {
            controls::CLEAR
        };
        let line = 2.0 * self.seam_width();
        let on_down = cx.listener(Self::on_sidebar_divider_down);
        controls::hover_fade("sidebar-seam", move |fade, _, _| {
            div()
                .id("sidebar-divider")
                .absolute()
                .top_0()
                .bottom_0()
                .left(px((PANE_GUTTER - SEAM_GRAB) / 2.0))
                .w(px(SEAM_GRAB))
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px((SEAM_GRAB - line) / 2.0))
                        .w(px(line))
                        .bg(color(fade.mix(rest, tint, tint))),
                )
                .on_mouse_down(MouseButton::Left, on_down)
        })
    }

    fn render_panes(&self, cx: &Context<Self>) -> AnyElement {
        let tiled = self.render_tiled_panes(cx);
        let gap_handle = self.comfy() && self.sidebar_open;
        if self.float_layouts.is_empty() && !gap_handle {
            return tiled;
        }
        // Floats sit above the split canvas (and the sidebar gap handle) and below
        // modal overlays.
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .child(tiled)
            .when(gap_handle, |panes| {
                panes.child(self.render_sidebar_gap_handle(cx))
            })
            .children(
                self.float_layouts
                    .iter()
                    .enumerate()
                    .map(|(index, float)| self.render_floating_pane(index, float, cx)),
            )
            .into_any_element()
    }

    fn render_tiled_panes(&self, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let Some(layout) = self.visible_layout() else {
            if let Some(element) = self.render_floated_tab_placeholder(cx) {
                return element;
            }
            return self.render_empty_workspace(cx);
        };
        let comfy = self.comfy();
        let leaving = self.leaving_rects();
        // Settings pages fading out where they stood: under the pane now there, which
        // comes in over them; over a pane's closing room, clipped to it as it collapses.
        let (mut settings_under, mut settings_over) = (Vec::new(), Vec::new());
        for (pane_id, stood) in self.settings_exits() {
            let shown = layout
                .panes
                .iter()
                .find(|pane| pane.pane_id == pane_id)
                .map(|pane| self.drawn_rect(&pane.pane_id, pane.rect));
            let within = |room: &layout::Rect| {
                room.x >= stood.x - 1.0
                    && room.y >= stood.y - 1.0
                    && room.x + room.width <= stood.x + stood.width + 1.0
                    && room.y + room.height <= stood.y + stood.height + 1.0
            };
            let clip = shown
                .or_else(|| leaving.iter().copied().find(within))
                .unwrap_or(stood);
            let Some(page) = self.render_settings_exit(&pane_id, cx) else {
                continue;
            };
            let page = div()
                .absolute()
                .left(px(clip.x))
                .top(px(clip.y))
                .w(px(clip.width))
                .h(px(clip.height))
                .overflow_hidden()
                .when(comfy, |room| room.rounded(px(PANE_RADIUS)))
                .child(
                    div()
                        .absolute()
                        .left(px(stood.x - clip.x))
                        .top(px(stood.y - clip.y))
                        .w(px(stood.width))
                        .h(px(stood.height))
                        .flex()
                        .flex_col()
                        .bg(material_color(
                            colors.background,
                            self.effective_background_opacity(),
                        ))
                        .child(page),
                );
            if shown.is_some() {
                settings_under.push(page);
            } else {
                settings_over.push(page);
            }
        }
        // Focus needs marking only when there is another pane to tell it apart from.
        let mark_focus = layout.panes.len() + self.float_layouts.len() > 1;
        // While a pane is being moved, the drop zones are the only emphasis.
        let marking = mark_focus && !self.pane_drag_moving();
        let indicator = self.config.focus_indicator;
        let radius = if comfy { PANE_RADIUS } else { 0.0 };
        // Comfy islands rest on a short shadow; a translucent pane would show it through.
        let shadow = comfy && self.effective_background_opacity() >= 1.0;
        let panes = layout.panes.iter().enumerate().map(|(index, geometry)| {
            let focused = self.focused_pane() == Some(&geometry.pane_id);
            // Comfy islands get a crisp hairline rim; Outline focus replaces it with accent.
            let edge = if marking && focused && indicator == FocusIndicator::Outline {
                Some((colors.accent, 1.0))
            } else if comfy {
                Some((colors.line_strong(), 0.90))
            } else {
                None
            };
            let rect = self.drawn_rect(&geometry.pane_id, geometry.rect);
            if geometry.surface_id.is_none() || self.shows_view(&geometry.pane_id) {
                self.note_settings_drawn(&geometry.pane_id, rect);
            }
            let pane = self
                .render_pane(("pane", index), geometry, rect, cx)
                .when(comfy, |pane| pane.rounded(px(PANE_RADIUS)))
                .when(shadow, |pane| pane.shadow(island_shadow(false)))
                // What replaces a Settings page comes in over it as it fades.
                .when_some(self.settings_fade_in(&geometry.pane_id), |pane, shown| {
                    pane.opacity(shown)
                });
            let pane = self.decorate_dragged_pane(pane, &geometry.pane_id).when(
                marking && !focused && indicator == FocusIndicator::Dim,
                |pane| pane.child(self.render_focus_dim(radius)),
            );
            let still = self.pane_drag.is_none();
            let grip = still
                .then(|| self.render_pane_grip(index, geometry.pane_id.clone(), rect.width, cx));
            let mut over = Vec::new();
            if still && self.config.program_status.panes {
                over.extend(self.render_pane_program_status(index, &geometry.pane_id));
            }
            if still {
                over.extend(self.render_draft_return(&geometry.pane_id, true, cx));
            }
            if let Some((edge, alpha)) = edge {
                // Drawn late so the outline is never covered; it has no hitbox.
                over.push(
                    div()
                        .absolute()
                        .inset_0()
                        .when(comfy, |outline| outline.rounded(px(PANE_RADIUS)))
                        .border_1()
                        .border_color(color(edge).opacity(alpha))
                        .into_any_element(),
                );
            }
            // Over the edge, which would otherwise cover the line on the top edge.
            if marking && focused && indicator == FocusIndicator::Marker {
                over.push(self.render_focus_marker(&geometry.pane_id, radius));
            }
            // The grip fades in while the pointer is over the pane.
            controls::hover_fade(("pane-fade", index), move |fade, _, _| {
                pane.children(grip.map(|grip| grip(fade.hover)))
                    .children(over)
            })
        });
        let dividers = layout.dividers.iter().enumerate().map(|(index, divider)| {
            let dragging = self
                .divider_drag
                .as_ref()
                .is_some_and(|drag| drag.index == index);
            let side_by_side = divider.axis == SplitAxis::Horizontal;
            // Compact: the visible seam is the one-device-pixel `divider.rect`. Comfy: the
            // divider is the gutter itself, and only hover or drag draws a thin line in its
            // centre. The grab zone is at least `SEAM_GRAB` wide and never reaches text.
            let grab = SEAM_GRAB.max(if side_by_side {
                divider.rect.width
            } else {
                divider.rect.height
            });
            let line_width = 2.0 * self.seam_width();
            let (zone, line) = if side_by_side {
                (
                    layout::Rect {
                        x: divider.rect.x + (divider.rect.width - grab) / 2.0,
                        width: grab,
                        ..divider.rect
                    },
                    if comfy {
                        layout::Rect {
                            x: divider.rect.x + (divider.rect.width - line_width) / 2.0,
                            width: line_width,
                            ..divider.rect
                        }
                    } else {
                        divider.rect
                    },
                )
            } else {
                (
                    layout::Rect {
                        y: divider.rect.y + (divider.rect.height - grab) / 2.0,
                        height: grab,
                        ..divider.rect
                    },
                    if comfy {
                        layout::Rect {
                            y: divider.rect.y + (divider.rect.height - line_width) / 2.0,
                            height: line_width,
                            ..divider.rect
                        }
                    } else {
                        divider.rect
                    },
                )
            };
            // Hover and drag show the resize line in `muted`; at rest only Compact has one.
            let line_color = if dragging {
                Some(colors.muted)
            } else {
                (!comfy).then_some(colors.border)
            };
            let on_down = cx.listener(move |this, _, _, cx| {
                if let (Some(workspace), Some(tab), Some(layout)) =
                    (&this.workspace, this.selected_tab(), &this.layout)
                {
                    if let Some(reason) = layout.dividers[index].disabled_reason() {
                        this.global_error = Some(reason.into());
                    } else {
                        this.divider_drag = Some(DividerDrag {
                            revision: workspace.revision,
                            index,
                            tree: tab.layout.clone(),
                            settled: (Instant::now(), settled_sizes(layout)),
                        });
                    }
                }
                cx.stop_propagation();
                cx.notify();
            });
            let rest = line_color.unwrap_or(controls::CLEAR);
            controls::hover_fade(("split-seam", index), move |fade, _, _| {
                div()
                    .id(("split-divider", index))
                    .absolute()
                    .left(px(zone.x))
                    .top(px(zone.y))
                    .w(px(zone.width))
                    .h(px(zone.height))
                    .cursor(if side_by_side {
                        gpui::CursorStyle::ResizeLeftRight
                    } else {
                        gpui::CursorStyle::ResizeUpDown
                    })
                    .child(
                        div()
                            .absolute()
                            .left(px(line.x - zone.x))
                            .top(px(line.y - zone.y))
                            .w(px(line.width))
                            .h(px(line.height))
                            .bg(color(fade.mix(rest, colors.muted, colors.muted))),
                    )
                    .on_mouse_down(MouseButton::Left, on_down)
            })
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            // A sidebar card dropped here joins the shown tab, on the right.
            .group("card-drop")
            .on_drop(cx.listener(|this, drag: &sidebar::CardDrag, _, cx| {
                this.drop_card_on_panes(drag, cx);
            }))
            .overflow_hidden()
            .child({
                let drawn_viewport_width = (layout.viewport.width + self.sidebar_extent()
                    - self.drawn_sidebar_extent())
                .max(1.0);
                let drawn_canvas_width = layout.canvas.width.max(drawn_viewport_width);
                div()
                    .id("workspace-canvas-scroll")
                    .w(px(drawn_viewport_width))
                    .h(px(layout.viewport.height))
                    .overflow_scroll()
                    .track_scroll(&self.workspace_scroll)
                    .child(
                        div()
                            .relative()
                            .w(px(drawn_canvas_width))
                            .h(px(layout.canvas.height))
                            .when(comfy, |canvas| {
                                let islands: Vec<_> = layout
                                    .panes
                                    .iter()
                                    .map(|pane| self.drawn_rect(&pane.pane_id, pane.rect))
                                    .chain(leaving.iter().copied())
                                    .collect();
                                canvas.child(self.comfy_canvas(move |bounds| {
                                    islands
                                        .iter()
                                        .map(|rect| {
                                            Bounds::new(
                                                point(
                                                    bounds.left() + px(rect.x),
                                                    bounds.top() + px(rect.y),
                                                ),
                                                size(px(rect.width), px(rect.height)),
                                            )
                                        })
                                        .collect()
                                }))
                            })
                            // A closed pane's room, collapsing as its neighbour widens.
                            .children(leaving.iter().map(|rect| {
                                div()
                                    .absolute()
                                    .left(px(rect.x))
                                    .top(px(rect.y))
                                    .w(px(rect.width))
                                    .h(px(rect.height))
                                    .when(comfy, |room| room.rounded(px(PANE_RADIUS)))
                                    .bg(material_color(
                                        self.terminal_theme.terminal().background,
                                        self.effective_background_opacity(),
                                    ))
                            }))
                            .children(settings_under)
                            .children(panes)
                            .children(settings_over)
                            // Seams sit where panes are going; they show once panes land.
                            .when(!self.motion.landing(), |canvas| canvas.children(dividers))
                            .children(self.render_drop_preview(layout)),
                    )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(PANE_RADIUS))
                    .group_drag_over::<sidebar::CardDrag>("card-drop", move |style| {
                        style
                            .border_1()
                            .border_color(color(colors.accent))
                            .bg(color(colors.accent).opacity(pane_drag::ZONE_FILL_ALPHA))
                    })
                    // Drag styles apply only to elements with a hitbox.
                    .drag_over::<sidebar::CardDrag>(|style, _, _, _| style),
            )
            .when(layout.canvas.width > layout.viewport.width, |pane| {
                pane.child(self.render_workspace_scrollbar(true, cx))
            })
            .when(layout.canvas.height > layout.viewport.height, |pane| {
                pane.child(self.render_workspace_scrollbar(false, cx))
            })
            .into_any_element()
    }

    /// One pane at `rect` within its parent: its terminal (or a picker over it), or its
    /// content: a content pane's, or a terminal's view while it shows one, which covers
    /// the whole pane. Tiled and floating presentations share it, so both use the same
    /// attached view.
    fn render_pane(
        &self,
        id: impl Into<gpui::ElementId>,
        geometry: &layout::PaneLayout,
        rect: layout::Rect,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        if geometry.surface_id.is_none() || self.shows_view(&geometry.pane_id) {
            // Content is laid out at its settled size, clipped to the frame: while a
            // divider moves, text re-measures at most every `DIVIDER_SETTLE`.
            let (width, height) = self
                .divider_drag
                .as_ref()
                .and_then(|drag| drag.settled.1.get(&geometry.pane_id).copied())
                .unwrap_or((rect.width, rect.height));
            let body = layout::Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            };
            let content = self
                .render_content_pane("pane-content", geometry, body, cx)
                .when(self.comfy(), |content| content.rounded(px(PANE_RADIUS)));
            return div()
                .id(id)
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
                .overflow_hidden()
                .child(content);
        }
        let colors = *self.colors();
        let pane_id = geometry.pane_id.clone();
        let tree_active = self
            .file_tree
            .as_ref()
            .is_some_and(|tree| tree.pane_id == pane_id);
        let focus_id = pane_id.clone();
        let input_id = pane_id.clone();
        let scroll_id = pane_id.clone();
        let move_id = pane_id.clone();
        let release_id = pane_id.clone();
        let release_out_id = pane_id.clone();
        let view = self
            .surface_views
            .iter()
            .find(|view| view.pane_id == pane_id);
        let focused = view.is_some_and(|view| Some(view.id) == self.focused_view);
        // An ended shell keeps its final screen; dimming it shows the pane is no longer live.
        let ended = view.is_some_and(|view| {
            matches!(
                view.state,
                ConnectionState::Exited(_) | ConnectionState::Failed
            )
        });
        let input_owned = focused;
        let drop_view_id = view.map(|view| view.id);
        let new_lines = view
            .filter(|view| view.scroll_offset > 0 || view.pending_scroll.is_some())
            .map_or(0, |view| view.new_lines);
        let paint = view.and_then(|view| {
            PaintModel::from_tab(
                view,
                self.typography.clone(),
                self.terminal_theme.clone(),
                input_owned && self.overlay.is_none(),
            )
        });
        // In Comfy the thumb's ends stay clear of the rounded corners.
        let thumb_inset = if self.comfy() { PANE_RADIUS / 2.0 } else { 2.0 };
        let terminal_scroll = view.and_then(|view| {
            let snapshot = view.mirror.snapshot()?;
            if snapshot.modes.alternate_screen || snapshot.scrollback.is_empty() {
                return None;
            }
            let track = (rect.height - 2.0 * thumb_inset).max(1.0);
            let visible = snapshot.cells.len().max(1) as f32;
            let history_len = snapshot.scrollback.len();
            let history = history_len as f32;
            let thumb = (track * visible / (visible + history)).max(18.0).min(track);
            // The thumb follows the rows as they are drawn, gliding with a wheel notch.
            let position = view.history_glide.position(
                view.scroll_offset.min(history_len),
                history_len,
                Instant::now(),
            );
            let progress = 1.0 - position / history;
            Some(((track - thumb) * progress, thumb))
        });
        let input = cx.entity();
        let input_focus = self.focus_handle.clone();
        let composition = (input_owned && self.overlay.is_none() && !self.ime_text.is_empty())
            .then(|| SharedString::from(self.ime_text.clone()));
        div()
            .id(id)
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .bg(material_color(
                if tree_active {
                    colors.background
                } else {
                    self.terminal_theme.terminal().background
                },
                self.effective_background_opacity(),
            ))
            .flex()
            .flex_col()
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                    if let Some(view_id) = drop_view_id {
                        this.drop_image_files(paths, view_id, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_terminal_menu(&focus_id, event.position, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when(!tree_active, |pane| {
                pane.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .p(px(TERMINAL_PADDING))
                        .relative()
                        .overflow_hidden()
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.focus_pane(input_id.clone());
                                this.on_terminal_mouse_down(event, window, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, event, window, cx| {
                                this.on_terminal_mouse_up(event, &release_id, window, cx);
                            }),
                        )
                        .on_mouse_up_out(
                            MouseButton::Left,
                            cx.listener(move |this, event, window, cx| {
                                this.on_terminal_mouse_up(event, &release_out_id, window, cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(move |this, event, window, cx| {
                            this.on_terminal_mouse_move(event, &move_id, window, cx);
                        }))
                        .on_scroll_wheel(cx.listener(
                            move |this, event: &ScrollWheelEvent, window, cx| {
                                // Wheel input targets the hovered pane without changing keyboard focus.
                                let previous = this.focused_view;
                                this.focused_view = this
                                    .surface_views
                                    .iter()
                                    .find(|view| view.pane_id == scroll_id)
                                    .map(|view| view.id);
                                this.on_terminal_scroll(event, window, cx);
                                this.focused_view = previous;
                                cx.stop_propagation();
                            },
                        ))
                        .child(
                            canvas(
                                move |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    if input_owned {
                                        window.handle_input(
                                            &input_focus,
                                            ElementInputHandler::new(bounds, input.clone()),
                                            cx,
                                        );
                                    }
                                    if let Some(paint) = paint {
                                        paint_terminal(bounds, &paint, window);
                                        if let Some(composition) = composition {
                                            paint_composition(
                                                bounds,
                                                paint.cursor,
                                                composition,
                                                &paint.typography,
                                                paint.theme.terminal(),
                                                window,
                                                cx,
                                            );
                                        }
                                    }
                                },
                            )
                            .size_full(),
                        )
                        // One veil over the final screen: per-element opacity would fade each
                        // cell quad separately and show seams between them.
                        .when(ended, |body| {
                            body.child(div().absolute().inset_0().bg(material_color(
                                self.terminal_theme.terminal().background,
                                OPACITY_DISABLED,
                            )))
                        }),
                )
            })
            .when(tree_active, |pane| pane.child(self.render_file_tree(cx)))
            .when_some(
                terminal_scroll.filter(|_| !tree_active),
                |pane, (position, length)| {
                    pane.child(
                        div()
                            .absolute()
                            .right(px(2.0))
                            .top(px(thumb_inset + position))
                            .w(px(2.0))
                            .h(px(length))
                            .rounded_full()
                            .bg(color(colors.border)),
                    )
                },
            )
            .children(
                (!tree_active)
                    .then(|| self.render_server_card(&pane_id, rect.width, new_lines > 0, cx))
                    .flatten(),
            )
            .when(!tree_active && new_lines > 0, |pane| {
                pane.child(
                    div().absolute().bottom(px(8.0)).right(px(12.0)).child(
                        controls::text_button(
                            "terminal-new-lines",
                            format!("↓ {new_lines} new lines"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(view) = this
                                .surface_views
                                .iter_mut()
                                .find(|view| view.pane_id == pane_id)
                            {
                                view.scroll_offset = 0;
                                view.new_lines = 0;
                                view.pending_scroll = None;
                            }
                            this.save_state();
                            cx.notify();
                        })),
                    ),
                )
            })
    }

    /// A floating pane: a title strip (program status, name, and on hover the pane
    /// menu and close) that moves the float, the shared pane body, and edge/corner
    /// resize handles. The keyboard owner has an accent border.
    fn render_floating_pane(
        &self,
        index: usize,
        float: &FloatLayout,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        // A float is a card in both densities.
        let radius = RADIUS_CARD;
        let pane_id = float.pane.pane_id.clone();
        let frame = self.drawn_rect(&pane_id, float.frame);
        let focused = self.focused_pane() == Some(&pane_id);
        let indicator = self.config.focus_indicator;
        let marking = self.visible_layout().map_or(0, |layout| layout.panes.len())
            + self.float_layouts.len()
            > 1;
        let drag = self
            .float_drag
            .as_ref()
            .filter(|drag| drag.pane_id == pane_id && drag.mode == FloatDragMode::Move);
        // Lifted while moved; see-through over a dock target so its zone shows.
        let moving = drag.is_some();
        let docking = drag.is_some_and(|drag| drag.dock.is_some());
        let (title, tab_label) = self.floating_caption(&pane_id);
        let program_status = self
            .config
            .program_status
            .panes
            .then(|| self.render_floating_program_status(index, &pane_id, &title))
            .flatten();
        let body = layout::Rect {
            x: 0.0,
            y: FLOAT_TITLE_HEIGHT,
            width: frame.width,
            height: (frame.height - FLOAT_TITLE_HEIGHT).max(1.0),
        };
        let handle = |id: &'static str, mode: FloatDragMode, rect: layout::Rect| {
            let pane_id = pane_id.clone();
            div()
                .id((id, index))
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
                .cursor(match mode {
                    FloatDragMode::Right => gpui::CursorStyle::ResizeLeftRight,
                    FloatDragMode::Bottom => gpui::CursorStyle::ResizeUpDown,
                    _ => gpui::CursorStyle::ResizeUpLeftDownRight,
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.start_float_drag(pane_id.clone(), mode, event.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
        };
        let raise_id = pane_id.clone();
        let move_id = pane_id.clone();
        let menu_id = pane_id.clone();
        let actions_id = pane_id.clone();
        let close_id = pane_id.clone();
        let close_title = self.close_pane_title(&pane_id);
        let shell = div()
            .id(("floating-frame", index))
            .absolute()
            .left(px(frame.x))
            .top(px(frame.y))
            .w(px(frame.width))
            .h(px(frame.height))
            .occlude()
            // Occluding blocks the root's move handler while the pointer is over a
            // float; drags (move/resize, selections) must still see every event.
            .on_mouse_move(cx.listener(Self::on_workspace_mouse_move))
            .rounded(px(radius))
            .shadow(island_shadow(moving))
            .when(docking, |frame| frame.opacity(FLOAT_DOCKING_OPACITY))
            .bg(color(colors.surface))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.focus_pane(raise_id.clone());
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let title_bar = div()
            .id(("floating-title", index))
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(frame.width))
            .h(px(FLOAT_TITLE_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_t(px(radius))
            .border_b_1()
            .border_color(color(colors.border))
            .text_size(px(UI_SMALL_TEXT_SIZE))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.focus_pane(move_id.clone());
                    this.start_float_drag(move_id.clone(), FloatDragMode::Move, event.position);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus_pane(menu_id.clone());
                    this.open_pane_menu(&menu_id, event.position, Anchor::TopLeft, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .children(program_status)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(color(if focused {
                        colors.foreground
                    } else {
                        colors.muted
                    }))
                    .child(match tab_label {
                        Some(tab) => format!("{title} · {tab}"),
                        None => title,
                    }),
            );
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .child(
                controls::icon_button(
                    ("floating-actions", index),
                    controls::IconName::Ellipsis,
                    "Pane actions",
                )
                .menu_open(self.context_menu.is_some())
                .on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        this.open_pane_menu(
                            &actions_id,
                            event.position(),
                            Anchor::TopLeft,
                            window,
                            cx,
                        );
                    },
                )),
            )
            .child(
                controls::icon_button(
                    ("floating-close", index),
                    controls::IconName::X,
                    close_title,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.close_pane(&close_id, window, cx);
                    window.focus(&this.focus_handle, cx);
                    this.rebuild_layout(window, true);
                    cx.notify();
                })),
            );
        let mut below = vec![
            self.render_pane(("floating-pane", index), &float.pane, body, cx)
                .rounded_b(px(radius))
                .into_any_element(),
            handle(
                "floating-resize-right",
                FloatDragMode::Right,
                layout::Rect {
                    x: frame.width - FLOAT_RESIZE_HANDLE,
                    y: FLOAT_TITLE_HEIGHT,
                    width: FLOAT_RESIZE_HANDLE,
                    height: body.height,
                },
            )
            .into_any_element(),
            handle(
                "floating-resize-bottom",
                FloatDragMode::Bottom,
                layout::Rect {
                    x: 0.0,
                    y: frame.height - FLOAT_RESIZE_HANDLE,
                    width: frame.width,
                    height: FLOAT_RESIZE_HANDLE,
                },
            )
            .into_any_element(),
            handle(
                "floating-resize-corner",
                FloatDragMode::Corner,
                layout::Rect {
                    x: frame.width - 2.0 * FLOAT_RESIZE_HANDLE,
                    y: frame.height - 2.0 * FLOAT_RESIZE_HANDLE,
                    width: 2.0 * FLOAT_RESIZE_HANDLE,
                    height: 2.0 * FLOAT_RESIZE_HANDLE,
                },
            )
            .into_any_element(),
        ];
        if marking && !focused && indicator == FocusIndicator::Dim {
            below.push(self.render_focus_dim(radius).into_any_element());
        }
        below.push(
            // Drawn last so the outline is never covered; it has no hitbox. The
            // keyboard owner's accent border is its focus mark under every
            // focus-indicator setting.
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .border_1()
                .border_color(color(if focused {
                    colors.accent
                } else {
                    colors.border
                }))
                .into_any_element(),
        );
        below.extend(
            self.record_browser_float(index)
                .map(IntoElement::into_any_element),
        );
        // The actions are hidden until the pointer is over the float, fading in and
        // out with it; Dock is in the menu.
        controls::hover_fade(("floating-fade", index), move |fade, _, _| {
            shell
                .child(
                    title_bar.child(
                        actions
                            .opacity(fade.hover)
                            .when(fade.hover == 0.0, |actions| actions.invisible()),
                    ),
                )
                .children(below)
        })
        .into_any_element()
    }

    /// The floating pane's title, plus its tab's label when that tab is not selected.
    fn floating_caption(&self, pane: &PaneId) -> (String, Option<String>) {
        let Some(tab) = self.workspace.as_ref().and_then(|workspace| {
            workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| layout_contains_pane(&tab.layout, pane))
        }) else {
            return ("Terminal".into(), None);
        };
        let title = self
            .tab_panes(tab)
            .into_iter()
            .find(|item| &item.pane_id == pane)
            .map_or_else(|| "Terminal".into(), |item| item.title);
        let selected = self
            .selected_tab()
            .is_some_and(|selected| selected.id == tab.id);
        // Unnamed tabs have no useful label; the pane title already identifies them.
        let label = tab.label.trim();
        (
            title,
            (!selected && !label.is_empty()).then(|| label.to_owned()),
        )
    }

    fn render_empty_workspace(&self, cx: &Context<Self>) -> AnyElement {
        use controls::IconName;

        let hidden = !self.state.hidden_tabs.is_empty();
        let hint = if hidden {
            "Hidden tabs keep running. Restore one or open a new tab."
        } else if self.state.selected_session.is_none() {
            "Create a workspace to open your first tab."
        } else {
            match self.config.new_tab.unwrap_or_default() {
                crate::config::NewTab::Chat => "Start a chat or create a workspace.",
                crate::config::NewTab::Terminal => "Open a terminal or create a workspace.",
            }
        };
        let action = |id, label, command, icon: IconName| {
            self.command_button(id, label, command, cx)
                .soft()
                .icon(icon)
        };
        let actions = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .child(action(
                "empty-new-terminal",
                "New tab",
                Command::NewTab,
                IconName::Plus,
            ))
            .child(action(
                "empty-new-workspace",
                "New workspace",
                Command::CreateWorkspace,
                IconName::LayoutDashboard,
            ))
            .when(hidden, |actions| {
                actions.child(action(
                    "empty-restore",
                    "Restore hidden tab",
                    Command::RestoreHiddenTab,
                    IconName::Eye,
                ))
            })
            .child(action(
                "empty-settings",
                "Settings",
                Command::OpenSettings,
                IconName::Settings,
            ))
            .child(action(
                "empty-monitor",
                "Monitor",
                Command::OpenMonitor,
                IconName::Monitor,
            ));
        let content = div()
            .w_full()
            .max_w(ui_rems(680.0))
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .text_center()
            .child(brand::mark(&self.theme, EMPTY_WORKSPACE_MARK))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(ui_rems(UI_TITLE_TEXT_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .child("No open tabs"),
                    )
                    .child(
                        div()
                            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                            .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                            .text_color(color(self.colors().muted))
                            .child(hint),
                    ),
            )
            .child(actions);
        self.render_empty_island(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .child(motion::reveal(
                    "empty-workspace",
                    true,
                    motion::PANEL,
                    content,
                    |content, frame| content.opacity(frame.progress).into_any_element(),
                )),
        )
    }

    /// The selected tab's panes are all floating: keep the tab, explain where
    /// its terminals are, and offer Dock rather than an empty-workspace state.
    fn render_floated_tab_placeholder(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tab = self.selected_tab()?;
        let mut leaves = Vec::new();
        collect_leaves(&tab.layout, &mut leaves);
        if !leaves.iter().any(|(pane, _)| self.state.is_floating(pane)) {
            return None;
        }
        let colors = *self.colors();
        let notice = if leaves
            .iter()
            .any(|(pane, surface)| surface.is_none() && self.state.is_floating(pane))
        {
            "This tab's pane is floating."
        } else {
            "This tab's terminal is floating. Its process keeps running."
        };
        Some(
            self.render_empty_island(
                div()
                    .p_4()
                    .flex()
                    .flex_col()
                    // Top-left stays clear of floats, which open on the right by default.
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(UI_SMALL_TEXT_SIZE))
                            .text_color(color(colors.muted))
                            .child(notice),
                    )
                    .children(
                        leaves
                            .iter()
                            .filter(|(pane, _)| self.state.is_floating(pane))
                            .enumerate()
                            .map(|(index, (pane, _))| {
                                self.pane_command_button(
                                    ("dock-floated-tab", index),
                                    "Dock pane",
                                    Command::TogglePaneFloat,
                                    pane,
                                    cx,
                                )
                            }),
                    ),
            ),
        )
    }

    /// The pane area when no tiled pane shows. In Comfy it is an island like a pane:
    /// inset by the gutter on the canvas, rounded, with the same shadow and no edge.
    fn render_empty_island(&self, content: impl IntoElement) -> AnyElement {
        let comfy = self.comfy();
        let island = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .bg(material_color(
                if comfy {
                    self.terminal_theme.terminal().background
                } else {
                    self.colors().background
                },
                self.effective_background_opacity(),
            ))
            .child(content);
        let area = div().flex_1().size_full().min_w_0().flex();
        if !comfy {
            return area.child(island).into_any_element();
        }
        area.relative()
            .p(px(PANE_GUTTER))
            .child(self.comfy_canvas(|bounds| {
                let gutter = px(PANE_GUTTER);
                vec![Bounds::new(
                    point(bounds.left() + gutter, bounds.top() + gutter),
                    size(
                        bounds.size.width - gutter * 2.0,
                        bounds.size.height - gutter * 2.0,
                    ),
                )]
            }))
            .child(
                island
                    .rounded(px(PANE_RADIUS))
                    .border_1()
                    .border_color(color(self.colors().line_strong()).opacity(0.90))
                    .when(self.effective_background_opacity() >= 1.0, |island| {
                        island.shadow(island_shadow(false))
                    }),
            )
            .into_any_element()
    }

    fn start_float_drag(&mut self, pane_id: PaneId, mode: FloatDragMode, origin: Point<Pixels>) {
        let Some(float) = self
            .float_layouts
            .iter()
            .find(|float| float.pane.pane_id == pane_id)
        else {
            return;
        };
        let Some(before) = self
            .state
            .floating
            .iter()
            .find(|float| float.pane_id == pane_id)
            .map(|float| float.rect)
        else {
            return;
        };
        self.float_drag = Some(FloatDrag {
            pane_id,
            mode,
            origin,
            start: float.frame,
            before,
            dock: None,
        });
    }

    /// Preview a move/resize locally; the next render's `rebuild_layout` coalesces
    /// the PTY resize, and the placement is saved on release.
    fn update_float_drag(&mut self, position: Point<Pixels>) {
        let Some(drag) = &self.float_drag else {
            return;
        };
        let dx = f32::from(position.x - drag.origin.x);
        let dy = f32::from(position.y - drag.origin.y);
        let area = self.float_area;
        let leaf = self.metrics().leaf_minimum();
        let mut frame = drag.start;
        if drag.mode == FloatDragMode::Move {
            // Moving never resizes the terminal; the frame stays inside the area.
            frame.x = (frame.x + dx).clamp(0.0, (area.width - frame.width).max(0.0));
            frame.y = (frame.y + dy).clamp(0.0, (area.height - frame.height).max(0.0));
        } else {
            if matches!(drag.mode, FloatDragMode::Right | FloatDragMode::Corner) {
                frame.width = (frame.width + dx).max(leaf.width).min(area.width - frame.x);
            }
            if matches!(drag.mode, FloatDragMode::Bottom | FloatDragMode::Corner) {
                frame.height = (frame.height + dy)
                    .max(leaf.height + FLOAT_TITLE_HEIGHT)
                    .min(area.height - frame.y);
            }
        }
        let fraction = layout::float_fraction(frame, self.float_area);
        let pane_id = drag.pane_id.clone();
        // A move past the drag threshold may end docked; a nudge never does.
        let docking =
            drag.mode == FloatDragMode::Move && drag_threshold_crossed(drag.origin, position);
        self.state.set_float_rect(
            &pane_id,
            FloatRect {
                x: fraction.x,
                y: fraction.y,
                width: fraction.width,
                height: fraction.height,
            },
        );
        if docking {
            self.refresh_float_dock(&pane_id, position);
        } else if let Some(drag) = &mut self.float_drag {
            drag.dock = None;
        }
    }

    fn render_workspace_scrollbar(&self, horizontal: bool, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let layout = self
            .visible_layout()
            .expect("scrollbars render only with a visible layout");
        let offset = self.workspace_scroll.offset();
        let (viewport, canvas, scroll) = if horizontal {
            (
                layout.viewport.width,
                layout.canvas.width,
                -f32::from(offset.x),
            )
        } else {
            (
                layout.viewport.height,
                layout.canvas.height,
                -f32::from(offset.y),
            )
        };
        let length = (viewport * viewport / canvas).max(20.0);
        let position = (viewport - length) * scroll / (canvas - viewport).max(1.0);
        div()
            .id(if horizontal {
                "workspace-horizontal-scrollbar"
            } else {
                "workspace-vertical-scrollbar"
            })
            .absolute()
            .when(horizontal, |bar| {
                bar.left_0().bottom_0().w(px(viewport)).h(px(8.0))
            })
            .when(!horizontal, |bar| {
                bar.top_0().right_0().h(px(viewport)).w(px(8.0))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.workspace_scroll_drag = Some(horizontal);
                    this.scroll_workspace_to(event.position, horizontal);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .rounded_full()
                    .bg(color(colors.border))
                    .when(horizontal, |thumb| {
                        thumb
                            .left(px(position))
                            .top(px(3.0))
                            .w(px(length))
                            .h(px(2.0))
                    })
                    .when(!horizontal, |thumb| {
                        thumb
                            .top(px(position))
                            .left(px(3.0))
                            .h(px(length))
                            .w(px(2.0))
                    }),
            )
            .into_any_element()
    }
}

impl CompiApp {
    fn scroll_workspace_to(&mut self, position: Point<Pixels>, horizontal: bool) {
        let Some(layout) = self.visible_layout() else {
            return;
        };
        let old = self.workspace_scroll.offset();
        let x = f32::from(position.x) - self.sidebar_extent();
        let y = f32::from(position.y) - CHROME_HEIGHT;
        let offset = if horizontal {
            point(
                px(-(x / layout.viewport.width).clamp(0.0, 1.0)
                    * (layout.canvas.width - layout.viewport.width).max(0.0)),
                old.y,
            )
        } else {
            point(
                old.x,
                px(-(y / layout.viewport.height).clamp(0.0, 1.0)
                    * (layout.canvas.height - layout.viewport.height).max(0.0)),
            )
        };
        self.workspace_scroll.set_offset(offset);
    }

    fn on_workspace_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.dragging()
            && self.config.tab_bar_visibility == crate::config::TabBarVisibility::OnHover
        {
            let (width, _) = logical_viewport_dimensions(window);
            let x = f32::from(event.position.x);
            let y = f32::from(event.position.y);
            let hovered = (0.0..width).contains(&x) && (0.0..CHROME_HEIGHT).contains(&y);
            if self.tab_bar_hovered != hovered {
                self.tab_bar_hovered = hovered;
                if hovered {
                    self.refresh_tab_strip(window);
                }
                cx.notify();
            }
        }
        if !event.dragging() {
            return;
        }
        if self.pane_drag.is_some() {
            self.update_pane_drag(event.position, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(pane_id) = self
            .surface_views
            .iter()
            .find(|view| view.selecting || view.mouse_reporting_down)
            .map(|view| view.pane_id.clone())
            && self
                .grid_point_for_pane(event.position, &pane_id, false)
                .is_none()
        {
            self.on_terminal_mouse_move(event, &pane_id, window, cx);
            return;
        }
        if self.float_drag.is_some() {
            self.update_float_drag(event.position);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(horizontal) = self.workspace_scroll_drag {
            self.scroll_workspace_to(event.position, horizontal);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.drag_monitor_column(event.position.x) || self.drag_files_sidebar(event.position.x) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.sidebar_drag {
            // The pointer holds the seam (Compact) or the middle of the gap (Comfy).
            let offset = if self.comfy() { PANE_GUTTER * 1.5 } else { 0.0 };
            self.sidebar_width = (f32::from(event.position.x) - offset).clamp(
                crate::config::MIN_SIDEBAR_WIDTH,
                crate::config::MAX_SIDEBAR_WIDTH,
            );
            self.motion.snap_sidebar();
            self.rebuild_layout(window, false);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(drag) = &self.divider_drag {
            if let Some(layout) = &self.layout {
                let divider = &layout.dividers[drag.index];
                let offset = self.workspace_scroll.offset();
                let position = layout::Point {
                    x: f32::from(event.position.x - offset.x) - self.sidebar_extent(),
                    y: f32::from(event.position.y - offset.y) - CHROME_HEIGHT,
                };
                let ratio = divider.ratio_at(position);
                let mut tree = drag.tree.clone();
                set_ratio(&mut tree, &divider.path, ratio);
                self.preview_layout = Some(tree);
                self.rebuild_layout(window, false);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(origin) = self.tab_drag_origin
            && drag_threshold_crossed(origin, event.position)
        {
            if self.titlebar_drag {
                self.tab_drag_origin = None;
                self.titlebar_drag = false;
                start_native_window_move(window);
            } else if self.dragging_tab.is_some() || self.dragging_group.is_some() {
                self.drag_position = Some(event.position);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_workspace_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A tab or group label's press ends with this release, whatever else is under
        // way: left set, it would take a later Escape from whatever has the keyboard.
        if self.dragging_tab.is_some() || self.dragging_group.is_some() {
            let moved = self.drag_position.take().is_some();
            self.tab_drag_origin = None;
            self.titlebar_drag = false;
            self.finish_strip_drag(event.position, moved, window, cx);
            cx.notify();
            return;
        }
        if let Some(origin) = self.opacity_drag_origin.take() {
            let opacity = self.terminal_opacity;
            self.terminal_opacity = origin;
            let mut next = self.scoped_appearance();
            next.terminal_opacity = opacity;
            self.apply_scoped_appearance(next, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.pane_drag.is_some() {
            self.finish_pane_drag(window, cx);
            cx.notify();
            return;
        }
        if let Some(pane_id) = self
            .surface_views
            .iter()
            .find(|view| view.selecting || view.mouse_reporting_down)
            .map(|view| view.pane_id.clone())
        {
            self.on_terminal_mouse_up(event, &pane_id, window, cx);
            cx.notify();
            return;
        }
        if let Some(drag) = self.float_drag.take() {
            match drag.dock {
                Some(target) => self.dock_float(drag.pane_id, target),
                None => self.save_state(),
            }
            self.rebuild_layout(window, true);
            cx.notify();
            return;
        }
        if self.workspace_scroll_drag.take().is_some() {
            cx.notify();
            return;
        }
        if self.finish_monitor_column_drag() || self.finish_files_sidebar_drag() {
            cx.notify();
            return;
        }
        if self.sidebar_drag {
            self.sidebar_drag = false;
            self.state.sidebar_width = self.sidebar_width;
            self.save_state();
            self.rebuild_layout(window, true);
        }
        if let Some(drag) = self.divider_drag.take() {
            if self.preview_layout.is_none() {
                cx.notify();
                return;
            }
            if self
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.revision == drag.revision)
            {
                if let (Some(layout), Some(tab)) = (&self.layout, self.selected_tab()) {
                    let divider = &layout.dividers[drag.index];
                    let operation = WorkspaceMutation::SetSplitRatio {
                        tab_id: tab.id.clone(),
                        path: divider.path.clone(),
                        ratio: divider.effective_ratio,
                    };
                    self.mutate(operation, false);
                }
            } else {
                self.preview_layout = None;
                self.global_error =
                    Some("The divider changed in another window; preview cancelled".into());
            }
            self.rebuild_layout(window, true);
            cx.notify();
            return;
        }
        let moved = self.drag_position.take().is_some();
        self.tab_drag_origin = None;
        self.titlebar_drag = false;
        self.finish_strip_drag(event.position, moved, window, cx);
        cx.notify();
    }

    /// Moves tabs to another window, once unsaved edits in their content panes (whose
    /// editors live in this window) are saved or dropped.
    fn transfer_tabs(
        &mut self,
        tab_ids: Vec<TabId>,
        destination: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panes = self
            .workspace
            .as_ref()
            .map(|workspace| {
                tab_ids
                    .iter()
                    .flat_map(|tab_id| unsaved::tab_panes(workspace, tab_id))
                    .collect()
            })
            .unwrap_or_default();
        self.guard_unsaved(
            unsaved::CloseScope::Panes(panes),
            unsaved::AfterUnsaved::Transfer {
                tab_ids,
                destination,
            },
            window,
            cx,
        );
    }

    /// Moves `tab_ids`, of one workspace, with their live views to `destination` or
    /// a new window showing only them.
    fn transfer_tab_mode(
        &mut self,
        tab_ids: Vec<TabId>,
        destination: Option<AnyWindowHandle>,
        activate_destination: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_viewports();
        if self.mutation_pending || self.transferred_seed.is_some() {
            self.global_error =
                Some("Wait for the pending workspace change before transferring".into());
            return;
        }
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let tabs: Vec<_> = tab_ids
            .iter()
            .filter_map(|id| {
                workspace
                    .sessions
                    .iter()
                    .flat_map(|session| &session.tabs)
                    .find(|tab| &tab.id == id)
            })
            .collect();
        if tabs.is_empty() || tabs.len() != tab_ids.len() {
            self.global_error = Some("The terminal tab no longer exists".into());
            return;
        }
        let mut leaves = Vec::new();
        for tab in &tabs {
            collect_leaves(&tab.layout, &mut leaves);
        }
        let surfaces: HashSet<_> = leaves.iter().filter_map(|(_, id)| id.clone()).collect();
        // Resolve creation and all fallible preconditions before releasing a source view.
        let is_new = destination.is_none();
        let target = if let Some(destination) = destination {
            let Some(target) = destination.downcast::<CompiApp>() else {
                self.global_error = Some("Destination is not a Compi window".into());
                return;
            };
            target
        } else {
            let mut config = self.config.clone();
            config.font = self.font_settings.clone();
            let display_appearance = self.accepted_appearance();
            let seed = TransferSeed {
                tab_ids: tab_ids.clone(),
                source_state: self.state.clone(),
                display_appearance,
                display_sidebar_width: self.sidebar_width,
                activate: activate_destination,
            };
            match open_compi_window(self.target.clone(), None, config, Some(seed), cx) {
                Ok(target) => target,
                Err(error) => {
                    self.global_error = Some(format!(
                        "Could not create destination window; terminal stayed here: {error}"
                    ));
                    return;
                }
            }
        };
        if target.window_id() == Window::window_handle(window).window_id() {
            return;
        }
        let ready = target.update(cx, |other, _, _| {
            other.target == self.target
                && !other.mutation_pending
                && other.workspace.as_ref().is_some_and(|snapshot| {
                    snapshot.server_id == workspace.server_id
                        && snapshot.server_generation == workspace.server_generation
                })
        });
        if !matches!(ready, Ok(true)) {
            self.global_error =
                Some("Destination changed or is busy; terminal stayed in its source window".into());
            if is_new {
                let _ = target.update(cx, |_, window, _| window.remove_window());
            }
            return;
        }
        // A shell of these tabs waiting in `compi tree` is answered here: the
        // destination does not know it waits.
        for tab in &tabs {
            self.cancel_shell_reply_in(&tab.layout);
        }
        self.report_focus(false);
        let mut transferred = Some(
            self.surface_views
                .extract_if(.., |view| surfaces.contains(&view.surface_id))
                .collect::<Vec<_>>(),
        );
        // Content panes have no view; they move with the tab's layout. Only the tab shown
        // here has attached views; the other tabs' panes attach in the destination when
        // it shows them.
        let mut shown = Vec::new();
        if let Some(tab) = self.selected_tab().filter(|tab| tab_ids.contains(&tab.id)) {
            collect_leaves(&tab.layout, &mut shown);
        }
        let shown: HashSet<_> = shown.into_iter().filter_map(|(_, id)| id).collect();
        if transferred.as_ref().is_none_or(|views| {
            shown
                .iter()
                .any(|surface| !views.iter().any(|view| &view.surface_id == surface))
        }) {
            self.surface_views
                .extend(transferred.take().unwrap_or_default());
            self.global_error =
                Some("Not every pane is available for transfer; source view retained".into());
            if is_new {
                let _ = target.update(cx, |_, window, _| window.remove_window());
            }
            return;
        }
        // The destination selects the tab selected here, else the first.
        let selected = self
            .selected_tab()
            .map(|tab| tab.id.clone())
            .filter(|id| tab_ids.contains(id))
            .unwrap_or_else(|| tab_ids[0].clone());
        let focus = self.state.focused_panes.get(selected.as_str()).cloned();
        let result = target.update(cx, |other, target_window, target_cx| {
            // Moving existing workers transfers their single controller; no attach, restart,
            // resize or input can interleave across this synchronous UI-thread boundary.
            other.capture_viewports();
            for view in &mut other.surface_views {
                view.stop.store(true, Ordering::Release);
                if let Some(transport) = view.transport.take() {
                    transport.close();
                }
                if let Ok(mut routes) = EVENT_ROUTES.lock() {
                    routes.remove(&view.id);
                }
                view.discard_replica();
            }
            other
                .surface_views
                .retain(|view| !surfaces.contains(&view.surface_id));
            let views = transferred.take().expect("transfer bundle owned by source");
            for view in &views {
                if let Ok(mut cache) = view.row_render_cache.lock() {
                    cache.clear();
                }
            }
            if let Ok(mut routes) = EVENT_ROUTES.lock() {
                for view in &views {
                    routes.insert(view.id, other.event_tx.0.clone());
                }
            }
            other.surface_views.extend(views);
            other.workspace = Some(workspace.clone());
            for tab_id in &tab_ids {
                other.state.restore_tab(&workspace, tab_id);
                other.pane_zoom.clear(tab_id);
            }
            other.state.select_tab(&workspace, &selected);
            other.zoom_layout = None;
            if let Some(focus) = &focus {
                other.state.focus_pane(&workspace, focus);
            }
            other.focused_view = other.state.focused_pane(&workspace).and_then(|pane| {
                other
                    .surface_views
                    .iter()
                    .find(|view| &view.pane_id == pane)
                    .map(|view| view.id)
            });
            other.transferred_seed = None;
            other.save_state();
            other.rebuild_layout(target_window, true);
            if activate_destination {
                target_window.focus(&other.focus_handle, target_cx);
            }
            other.report_focus(target_window.is_window_active() && other.overlay.is_none());
            target_cx.notify();
        });
        if let Err(error) = result {
            self.surface_views
                .extend(transferred.take().unwrap_or_default());
            for view in &self.surface_views {
                if let Ok(mut routes) = EVENT_ROUTES.lock() {
                    routes.insert(view.id, self.event_tx.0.clone());
                }
            }
            self.global_error = Some(format!(
                "Could not transfer the terminal; source ownership restored: {error}"
            ));
            self.report_focus(window.is_window_active() && self.overlay.is_none());
            if is_new {
                let _ = target.update(cx, |_, window, _| window.remove_window());
            }
        } else {
            self.zoom_layout = None;
            for tab_id in &tab_ids {
                self.pane_zoom.clear(tab_id);
                self.state.hide_tab(&workspace, tab_id);
                // The destination builds its own editors, restoring any edits from backups.
                self.release_content_panes(&unsaved::tab_panes(&workspace, tab_id), cx);
            }
            self.sync_visible_views();
            self.save_state();
            self.rebuild_layout(window, true);
        }
    }
}

#[cfg(target_os = "macos")]
fn native_material_available() -> bool {
    unsafe {
        let workspace: *mut objc2::runtime::AnyObject =
            msg_send![class!(NSWorkspace), sharedWorkspace];
        let reduced: bool = msg_send![workspace, accessibilityDisplayShouldReduceTransparency];
        !reduced
    }
}

#[cfg(windows)]
fn native_material_available() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut core::ffi::c_void,
            size: *mut u32,
        ) -> i32;
    }
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = "EnableTransparency\0".encode_utf16().collect();
    let mut enabled = 0u32;
    let mut size = 4u32;
    // Query the user's accessibility/personalization preference. A missing or
    // unreadable setting chooses the readable opaque fallback.
    unsafe {
        RegGetValueW(
            0x8000_0001u32 as i32 as isize,
            subkey.as_ptr(),
            name.as_ptr(),
            0x10,
            std::ptr::null_mut(),
            (&mut enabled as *mut u32).cast(),
            &mut size,
        ) == 0
            && enabled != 0
    }
}

impl CompiApp {
    fn render_editor(&self, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let editor_focused =
            !matches!(self.overlay, Some(Overlay::Text { .. })) || self.overlay_focus == 0;
        // The caret shows where typing goes; the field's edge stays the plain border.
        div()
            .relative()
            .mx_3()
            .mb_2()
            .px_3()
            .h(px(HEIGHT_TOOLBAR))
            .rounded(px(RADIUS_CONTROL))
            .border_1()
            .border_color(color(colors.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.overlay_focus = 0;
                    window.focus(&this.focus_handle, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(self.render_query_text("Type to search or enter a name…", editor_focused, cx))
            .into_any_element()
    }

    /// The overlay's text (`ime_text`) with its caret, selection and composition, or
    /// `placeholder` while empty; it takes the window's text input.
    pub(super) fn render_query_text(
        &self,
        placeholder: &'static str,
        editor_focused: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let text = self.ime_text.clone();
        let selection = self.ime_selected_range.clone();
        let marked = self.ime_marked_range.clone();
        let ui_font = self.ui_font.family();
        let input = cx.entity();
        let focus = self.focus_handle.clone();
        canvas(
            move |_, _, _| (),
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, input.clone()), cx);
                let displayed: SharedString = if text.is_empty() {
                    placeholder.into()
                } else {
                    text.clone().into()
                };
                let run = TextRun {
                    len: displayed.len(),
                    font: gpui::font(ui_font),
                    color: color(modal_text_color(
                        if text.is_empty() {
                            colors.muted
                        } else {
                            colors.foreground
                        },
                        &colors,
                    )),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line_height = px(UI_SMALL_LINE_HEIGHT);
                let line = window.text_system().shape_line(
                    displayed,
                    px(UI_SMALL_TEXT_SIZE),
                    &[run],
                    None,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let start = utf16_byte_index(&text, selection.start);
                    let end = utf16_byte_index(&text, selection.end);
                    let caret = if text.is_empty() {
                        px(0.0)
                    } else {
                        line.x_for_index(end)
                    };
                    let scroll = (caret - bounds.size.width + px(4.0)).max(px(0.0));
                    // One line, centred in the field.
                    let top =
                        bounds.top() + ((bounds.size.height - line_height) / 2.0).max(px(0.0));
                    let origin = point(bounds.left() - scroll, top);
                    if start != end {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + line.x_for_index(start), origin.y),
                                size(line.x_for_index(end) - line.x_for_index(start), line_height),
                            ),
                            color(colors.selection),
                        ));
                    }
                    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                    if editor_focused {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + caret, origin.y),
                                size(px(1.0), line_height),
                            ),
                            color(colors.foreground),
                        ));
                    }
                    if editor_focused && let Some(marked) = marked {
                        let start = line.x_for_index(utf16_byte_index(&text, marked.start));
                        let end = line.x_for_index(utf16_byte_index(&text, marked.end));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + start, origin.y + line_height - px(1.0)),
                                size(end - start, px(1.0)),
                            ),
                            color(colors.accent),
                        ));
                    }
                });
            },
        )
        .size_full()
        .into_any_element()
    }
}

impl CompiApp {
    fn pane_command_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        command: Command,
        pane: &PaneId,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pane = pane.clone();
        controls::text_button(id, label)
            .header()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus_pane(pane.clone());
                this.execute(command, window, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }
}

impl CompiApp {
    fn capture_viewports(&mut self) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        for view in &mut self.surface_views {
            // A fresh replica must consume its saved anchor on the first
            // authoritative snapshot before an incidental window save clears it.
            if view.mirror.snapshot().is_none() {
                continue;
            }
            if view.scroll_offset == 0 && view.selection.is_none() {
                self.state.viewports.remove(view.surface_id.as_str());
                continue;
            }
            let Some(fingerprint) = view.viewport_fingerprint() else {
                continue;
            };
            let Some(snapshot) = view.mirror.snapshot() else {
                continue;
            };
            self.state.viewports.insert(
                view.surface_id.to_string(),
                SavedViewport {
                    identity: compi_protocol::TerminalIdentity {
                        server_id: workspace.server_id.clone(),
                        server_generation: workspace.server_generation.clone(),
                        surface_id: view.surface_id.clone(),
                        process_lifetime_id: view.lifetime.clone(),
                    },
                    cols: snapshot.cols,
                    rows: snapshot.rows,
                    scroll_offset: view.scroll_offset.min(snapshot.scrollback.len()),
                    selection: view.selection.map(|selection| {
                        [
                            [selection.anchor.row, selection.anchor.col],
                            [selection.head.row, selection.head.col],
                        ]
                    }),
                    fingerprint,
                    sequence: Some(snapshot.sequence),
                },
            );
        }
    }
}

struct FingerprintWriter(Sha256);

impl std::io::Write for FingerprintWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl SurfaceView {
    fn viewport_fingerprint(&mut self) -> Option<[u8; 32]> {
        let snapshot = self.mirror.snapshot()?;
        if let Some((sequence, fingerprint)) = self.viewport_fingerprint
            && sequence == snapshot.sequence
        {
            return Some(fingerprint);
        }
        let mut writer = FingerprintWriter(Sha256::new());
        serde_json::to_writer(
            &mut writer,
            &(
                snapshot.cols,
                snapshot.rows,
                snapshot.modes.alternate_screen,
                &snapshot.scrollback,
                &snapshot.cells,
            ),
        )
        .ok()?;
        let fingerprint = writer.0.finalize().into();
        self.viewport_fingerprint = Some((snapshot.sequence, fingerprint));
        Some(fingerprint)
    }

    fn restore_viewport(
        &mut self,
        saved: SavedViewport,
        identity: &compi_protocol::TerminalIdentity,
    ) {
        if &saved.identity != identity {
            return;
        }
        let Some(snapshot) = self.mirror.snapshot() else {
            return;
        };
        if saved.cols != snapshot.cols
            || saved.rows != snapshot.rows
            || saved.sequence != Some(snapshot.sequence)
            || saved.scroll_offset > snapshot.scrollback.len()
        {
            return;
        }
        if saved.selection.is_some_and(|points| {
            points.iter().any(|[row, col]| {
                // History rows are as wide as the screen.
                *col >= usize::from(snapshot.cols)
                    || row
                        .checked_sub(snapshot.scrollback.len())
                        .is_some_and(|row| {
                            snapshot
                                .cells
                                .get(row)
                                .is_none_or(|row| *col >= row.cells.len())
                        })
            })
        }) {
            return;
        }
        if self.viewport_fingerprint() != Some(saved.fingerprint) {
            return;
        }
        self.scroll_offset = saved.scroll_offset;
        self.selection = saved.selection.map(|[anchor, head]| Selection {
            anchor: GridPoint {
                row: anchor[0],
                col: anchor[1],
            },
            head: GridPoint {
                row: head[0],
                col: head[1],
            },
        });
        self.selecting = false;
    }
}

impl CompiApp {
    fn reap_retired_views(&mut self) {
        let floating: HashSet<_> = self
            .floating_leaves()
            .iter()
            .filter_map(|leaf| leaf.surface_id().cloned())
            .collect();
        let tab = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.state.selected_tab(workspace));
        self.surface_views.retain(|view| {
            !view.closed.load(Ordering::Acquire)
                || tab.is_some_and(|tab| contains_surface(&tab.layout, &view.surface_id))
                || floating.contains(&view.surface_id)
        });
    }

    /// Present a pane above the window, reusing its attached view; never a new
    /// surface or a second attachment. The split tree on the server is unchanged.
    /// A pane from a tab that is not shown attaches here, as the same surface.
    fn float_pane(&mut self, pane: PaneId) {
        if self.workspace.is_none() {
            return;
        }
        self.report_focus(false);
        let floated = self
            .workspace
            .as_ref()
            .is_some_and(|workspace| self.state.float_pane(workspace, &pane));
        if !floated {
            self.report_focus(self.overlay.is_none());
            self.global_error = Some("This pane can no longer float".into());
            return;
        }
        self.arm_landing();
        self.divider_drag = None;
        self.preview_layout = None;
        self.sync_visible_views();
        self.report_focus(self.overlay.is_none());
        self.save_state();
    }

    /// Dock is presentation only: the pane returns to its current tile and its
    /// process keeps running. A view no longer visible releases its attachment.
    fn dock_pane(&mut self, pane: &PaneId) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        if !self.state.dock_pane(workspace, pane) {
            return;
        }
        if self
            .float_drag
            .as_ref()
            .is_some_and(|drag| &drag.pane_id == pane)
        {
            self.float_drag = None;
        }
        self.arm_landing();
        self.report_focus(false);
        self.sync_visible_views();
        self.report_focus(self.overlay.is_none());
        self.save_state();
    }
}

/// Identity of what menus and the palette target: server, hierarchy, labels, pane
/// leaves, and process lifetimes. Size, status, and split-ratio observations advance
/// the server revision but leave this unchanged, so they never stale an open menu.
fn structure_key(workspace: &WorkspaceSnapshot) -> u64 {
    fn layout(node: &LayoutNode, hasher: &mut DefaultHasher) {
        match node {
            LayoutNode::Pane {
                pane_id,
                surface_id,
                view,
            } => {
                0_u8.hash(hasher);
                pane_id.as_str().hash(hasher);
                surface_id.as_str().hash(hasher);
                // Whether it carries a view, and of what kind, decides its menu; the
                // shown side and the view's state do not.
                view.as_ref()
                    .map(|view| std::mem::discriminant(&view.content))
                    .hash(hasher);
            }
            // What a content pane shows is not part of what menus target.
            LayoutNode::Content { pane_id, .. } => {
                2_u8.hash(hasher);
                pane_id.as_str().hash(hasher);
            }
            LayoutNode::Split {
                axis,
                first,
                second,
                ..
            } => {
                1_u8.hash(hasher);
                (*axis == SplitAxis::Horizontal).hash(hasher);
                layout(first, hasher);
                layout(second, hasher);
            }
        }
    }
    let mut hasher = DefaultHasher::new();
    workspace.server_id.as_str().hash(&mut hasher);
    workspace.server_generation.as_str().hash(&mut hasher);
    for session in &workspace.sessions {
        session.id.as_str().hash(&mut hasher);
        session.label.hash(&mut hasher);
        for tab in &session.tabs {
            tab.id.as_str().hash(&mut hasher);
            tab.label.hash(&mut hasher);
            layout(&tab.layout, &mut hasher);
        }
    }
    for surface in &workspace.surfaces {
        surface.id.as_str().hash(&mut hasher);
        surface.process_lifetime_id.as_str().hash(&mut hasher);
    }
    hasher.finish()
}

/// The size `command` (Zoom in, out or reset) makes of `current`: 1 px steps on whole
/// sizes within `min`–`max`, or `None` for the default.
fn zoom_size(command: Command, current: f32, min: f32, max: f32) -> Option<f32> {
    match command {
        Command::ZoomIn => Some((current.floor() + 1.0).min(max)),
        Command::ZoomOut => Some((current.ceil() - 1.0).max(min)),
        _ => None,
    }
}

fn positive_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn leaf_count(tree: &LayoutNode) -> usize {
    match tree {
        LayoutNode::Pane { .. } | LayoutNode::Content { .. } => 1,
        LayoutNode::Split { first, second, .. } => leaf_count(first) + leaf_count(second),
    }
}

/// The terminal or content leaf of `pane`.
pub(super) fn leaf_node<'a>(tree: &'a LayoutNode, pane: &PaneId) -> Option<&'a LayoutNode> {
    match tree {
        LayoutNode::Pane { pane_id, .. } | LayoutNode::Content { pane_id, .. } => {
            (pane_id == pane).then_some(tree)
        }
        LayoutNode::Split { first, second, .. } => {
            leaf_node(first, pane).or_else(|| leaf_node(second, pane))
        }
    }
}

fn layout_contains_pane(tree: &LayoutNode, pane: &PaneId) -> bool {
    leaf_node(tree, pane).is_some()
}

fn contains_surface(tree: &LayoutNode, surface: &SurfaceId) -> bool {
    match tree {
        LayoutNode::Pane { surface_id, .. } => surface_id == surface,
        LayoutNode::Content { .. } => false,
        LayoutNode::Split { first, second, .. } => {
            contains_surface(first, surface) || contains_surface(second, surface)
        }
    }
}

impl CompiApp {
    fn pane_diagnostics(&self, view: &SurfaceView) -> String {
        let surface = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(&view.surface_id));
        let mut details = Vec::new();
        if let Some(error) = surface.and_then(|surface| surface.error.as_ref()) {
            details.push(error.clone());
        }
        if let Some(error) = &view.error {
            let message = match error.code {
                Some(code) => format!("{code:?}: {}", error.message),
                None => error.message.clone(),
            };
            if !details.iter().any(|detail| detail == &error.message) {
                details.push(message);
            }
        }
        if let Some(code) = surface
            .and_then(|surface| surface.exit_code)
            .filter(|code| *code != 0)
        {
            details.push(format!("Exit code: {code}"));
        }
        if view
            .error
            .as_ref()
            .is_some_and(|error| error.code == Some(compi_protocol::ErrorCode::AlreadyAttached))
        {
            details.push("Release this pane in the other window, then retry attachment. Retrying does not take control from that window.".into());
        }
        if let Some(error) = &view.image_error {
            details.push(format!("Image: {error}"));
        }
        if matches!(
            view.state,
            ConnectionState::Disconnected | ConnectionState::Reconnecting | ConnectionState::Failed
        ) && let Some(error) = &self.connection_error
            && !details.iter().any(|detail| detail == error)
        {
            details.push(error.clone());
        }
        details.join("\n")
    }
}

/// Appends one closed rectangle with circular corners (radius clamped to fit) to `path`.
fn rounded_rect_path(path: &mut PathBuilder, bounds: Bounds<Pixels>, radius: f32) {
    let (left, top, right, bottom) = (bounds.left(), bounds.top(), bounds.right(), bounds.bottom());
    let radius = px(radius
        .min(f32::from(bounds.size.width) / 2.0)
        .min(f32::from(bounds.size.height) / 2.0)
        .max(0.0));
    // Control-point offset of a cubic Bézier approximating a quarter circle.
    let k = radius * 0.552_284_7;
    path.move_to(point(left + radius, top));
    path.line_to(point(right - radius, top));
    path.cubic_bezier_to(
        point(right, top + radius),
        point(right - radius + k, top),
        point(right, top + radius - k),
    );
    path.line_to(point(right, bottom - radius));
    path.cubic_bezier_to(
        point(right - radius, bottom),
        point(right, bottom - radius + k),
        point(right - radius + k, bottom),
    );
    path.line_to(point(left + radius, bottom));
    path.cubic_bezier_to(
        point(left, bottom - radius),
        point(left + radius - k, bottom),
        point(left, bottom - radius + k),
    );
    path.line_to(point(left, top + radius));
    path.cubic_bezier_to(
        point(left + radius, top),
        point(left, top + radius - k),
        point(left + radius - k, top),
    );
    path.close();
}

/// A resolved project establishes membership without changing how the pane names
/// its folder. A deliberate move to a different project still starts at its root.
fn resolved_tab_folder(
    project: compi_protocol::Project,
    folder: compi_protocol::Project,
    resolved: Option<&compi_protocol::Project>,
) -> compi_protocol::Project {
    if resolved.is_some_and(|resolved| crate::config::folder_in_project(&project, resolved)) {
        folder
    } else {
        project
    }
}

/// The control poll's memory between ticks: what it last told the window, and how long
/// to wait before reconnecting after the daemon connection failed.
#[derive(Debug, Default)]
struct ControlPoll {
    sent: Option<WorkspaceSnapshot>,
    failures: u32,
    wait_ticks: u32,
}

impl ControlPoll {
    /// The longest wait between reconnect attempts, in 500 ms ticks.
    const MAX_WAIT_TICKS: u32 = 15;

    /// Whether this tick may connect; while backing off it counts the tick instead.
    fn may_connect(&mut self) -> bool {
        if self.wait_ticks == 0 {
            return true;
        }
        self.wait_ticks -= 1;
        false
    }

    /// A connection attempt failed: wait 1, 3, 7, then 15 ticks before the next one. The
    /// window shows the error, so the next workspace read is news again.
    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
        self.wait_ticks = ((1_u32 << self.failures.min(4)) - 1).min(Self::MAX_WAIT_TICKS);
        self.sent = None;
    }

    fn connected(&mut self) {
        self.failures = 0;
        self.wait_ticks = 0;
    }

    /// The window ignored or lost what was sent; send the next read whatever it holds.
    fn forget_workspace(&mut self) {
        self.sent = None;
    }

    /// Whether `workspace` differs from what the window was last sent, remembering it if so.
    fn workspace_changed(&mut self, workspace: &WorkspaceSnapshot) -> bool {
        if self.sent.as_ref() == Some(workspace) {
            return false;
        }
        self.sent = Some(workspace.clone());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::heir_pane;
    use compi_protocol::{LayoutNode, SplitAxis, SurfaceId};

    #[test]
    fn a_closing_pane_leaves_the_keyboard_to_the_neighbour_taking_its_room() {
        let leaf = |id: &str| LayoutNode::terminal(PaneId::new(id), SurfaceId::new(id));
        let split = |axis, first, second| LayoutNode::Split {
            axis,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        // a beside ((b over c) beside d).
        let tree = split(
            SplitAxis::Horizontal,
            leaf("a"),
            split(
                SplitAxis::Horizontal,
                split(SplitAxis::Vertical, leaf("b"), leaf("c")),
                leaf("d"),
            ),
        );
        let heir = |pane: &str| heir_pane(&tree, &PaneId::new(pane));
        // The first side's room goes to the nearest leaf of what follows it.
        assert_eq!(heir("a"), Some(PaneId::new("b")));
        assert_eq!(heir("b"), Some(PaneId::new("c")));
        // The second side's room goes to the nearest leaf before it.
        assert_eq!(heir("c"), Some(PaneId::new("b")));
        assert_eq!(heir("d"), Some(PaneId::new("c")));
        // A lone pane, or one not in the tree, has no heir.
        assert_eq!(heir("x"), None);
        assert_eq!(heir_pane(&leaf("a"), &PaneId::new("a")), None);
    }

    use super::{
        AppearanceField, AppearanceSettings, BackgroundEffect, LoadedConfig, ThemeId,
        WindowAppearanceOverrides, commit_appearance_overrides, inherited_appearance,
        material_opacity,
    };
    use super::{
        COMPACT_TAB_WIDTH, HEADER_BUTTON_SLOT_WIDTH, PANE_ACTIONS_COMPACT_WIDTH,
        PANE_ACTIONS_FULL_WIDTH, PaneActionsMode, PaneZoomState, TAB_WIDTH, TITLEBAR_BRAND_WIDTH,
        TITLEBAR_TRAFFIC_LIGHT_INSET, WINDOW_CONTROLS_WIDTH, concise_path_title, concise_tab_title,
        display_index_for_bounds, header_metrics, opacity_at_slider_position,
    };
    use compi_protocol::{PaneId, TabId};
    use gpui::{Bounds, point, px, size};

    fn snapshot(revision: u64) -> compi_protocol::WorkspaceSnapshot {
        compi_protocol::WorkspaceSnapshot {
            server_id: compi_protocol::ServerId::new("server"),
            server_generation: compi_protocol::ServerGeneration::new("generation"),
            revision,
            initialized: true,
            sessions: Vec::new(),
            surfaces: Vec::new(),
            recovery_message: None,
        }
    }

    #[test]
    fn control_poll_sends_only_changed_workspaces() {
        let mut poll = super::ControlPoll::default();
        assert!(poll.workspace_changed(&snapshot(1)));
        assert!(!poll.workspace_changed(&snapshot(1)));
        assert!(poll.workspace_changed(&snapshot(2)));
        // After an error the window shows Disconnected, so the same workspace is news.
        poll.failed();
        assert!(poll.workspace_changed(&snapshot(2)));
        poll.forget_workspace();
        assert!(poll.workspace_changed(&snapshot(2)));
    }

    #[test]
    fn control_poll_backs_off_reconnecting_until_connected() {
        let mut poll = super::ControlPoll::default();
        // Every attempt fails, as while the daemon stays down.
        let failing_attempts = |poll: &mut super::ControlPoll, ticks: usize| {
            (0..ticks)
                .filter(|_| {
                    let attempt = poll.may_connect();
                    if attempt {
                        poll.failed();
                    }
                    attempt
                })
                .count()
        };
        assert!(poll.may_connect());
        poll.failed();
        assert!(!poll.may_connect());
        assert!(poll.may_connect());
        poll.failed();
        poll.failed();
        poll.failed();
        poll.failed();
        // Capped at one attempt every 16 ticks (8 s).
        assert_eq!(failing_attempts(&mut poll, 32), 2);
        poll.connected();
        assert!(poll.may_connect());
    }

    #[test]
    fn linked_wsl_folder_keeps_its_execution_environment_for_new_tabs() {
        use compi_protocol::{ContentEnvironment, Project};
        let project = Project {
            environment: ContentEnvironment::Host,
            root: r"C:\Users\me\Proj\compi".into(),
        };
        let folder = Project {
            environment: ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: "/home/me/proj/compi".into(),
        };
        assert!(!crate::config::folder_in_project(&project, &folder));
        assert_eq!(
            super::resolved_tab_folder(project.clone(), folder.clone(), Some(&project)),
            folder
        );
    }

    #[test]
    fn reassigned_or_unresolved_folder_uses_the_destination_project() {
        use compi_protocol::{ContentEnvironment, Project};
        let destination = Project {
            environment: ContentEnvironment::Host,
            root: r"C:\work\other".into(),
        };
        let folder = Project {
            environment: ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: "/home/me/proj/compi".into(),
        };
        let resolved = Project {
            environment: ContentEnvironment::Host,
            root: r"C:\work\compi".into(),
        };
        assert_eq!(
            super::resolved_tab_folder(destination.clone(), folder.clone(), Some(&resolved)),
            destination
        );
        assert_eq!(
            super::resolved_tab_folder(destination.clone(), folder, None),
            destination
        );
    }

    #[test]
    fn split_overrides_inherit_independently_and_preserve_missing_theme_ids() {
        let mut config = LoadedConfig::default();
        config.configured_appearance.theme = ThemeId::parse("compi-neutral").unwrap();
        config.configured_appearance.terminal_theme = ThemeId::parse("dracula").unwrap();
        config.configured_appearance.terminal_theme_override = true;
        let application = ThemeId::parse("user-unavailable").unwrap();
        let overrides = WindowAppearanceOverrides {
            theme: Some(application.clone()),
            terminal_opacity: Some(0.7),
            ..WindowAppearanceOverrides::default()
        };
        let inherited = inherited_appearance(&config, &overrides);
        assert_eq!(inherited.theme, application);
        assert_eq!(
            inherited.terminal_theme,
            config.configured_appearance.terminal_theme
        );
        assert_eq!(inherited.terminal_opacity, 0.7);
        assert!(inherited.transparent_background);
        assert_eq!(
            material_opacity(
                inherited.transparent_background,
                inherited.terminal_opacity,
                true
            ),
            0.7
        );
        config.configured_appearance.terminal_theme = ThemeId::parse("dark-glass").unwrap();
        let updated = inherited_appearance(&config, &overrides);
        assert_eq!(updated.theme, application);
        assert_eq!(
            updated.terminal_theme,
            config.configured_appearance.terminal_theme
        );
    }

    #[test]
    fn cli_theme_locks_both_palettes_without_locking_window_material() {
        let mut config = LoadedConfig::default();
        let cli_id = ThemeId::parse("compi-neutral").unwrap();
        config.provenance.theme = crate::config::ValueSource::CommandLine;
        config.appearance = AppearanceSettings {
            theme: cli_id.clone(),
            terminal_theme: cli_id.clone(),
            ..config.appearance
        };
        let overrides = WindowAppearanceOverrides {
            theme: Some(ThemeId::parse("user-app").unwrap()),
            terminal_theme: Some(ThemeId::parse("user-terminal").unwrap()),
            background_effect: Some(BackgroundEffect::Clear),
            terminal_opacity: Some(0.4),
            terminal_theme_override: Some(true),
            transparent_background: Some(false),
            mode: None,
        };
        let inherited = inherited_appearance(&config, &overrides);
        assert_eq!(inherited.theme, cli_id);
        assert_eq!(inherited.terminal_theme, cli_id);
        assert_eq!(inherited.background_effect, BackgroundEffect::Clear);
        assert_eq!(inherited.terminal_opacity, 0.4);
        assert!(!inherited.terminal_theme_override);
        assert!(!inherited.transparent_background);
    }

    #[test]
    fn follow_theme_uses_current_application_palette_and_remembers_override_across_scopes() {
        let mut config = LoadedConfig::default();
        config.configured_appearance.theme = ThemeId::parse("nord").unwrap();
        config.configured_appearance.terminal_theme = ThemeId::parse("dracula").unwrap();
        config.configured_appearance.terminal_theme_override = true;
        let mut overrides = WindowAppearanceOverrides {
            theme: Some(ThemeId::parse("warm-carbon").unwrap()),
            ..WindowAppearanceOverrides::default()
        };
        let previous = inherited_appearance(&config, &overrides);
        let mut next = previous.clone();
        next.terminal_theme_override = false;
        commit_appearance_overrides(
            &mut overrides,
            &previous,
            &next,
            false,
            false,
            Some(AppearanceField::TerminalOverride),
        );
        let followed = inherited_appearance(&config, &overrides);
        assert_eq!(followed.effective_terminal_theme().id(), "warm-carbon");
        assert_eq!(followed.terminal_theme.id(), "dracula");
        config.configured_appearance.theme = ThemeId::parse("catppuccin-latte").unwrap();
        let followed = inherited_appearance(&config, &overrides);
        assert_eq!(followed.effective_terminal_theme().id(), "warm-carbon");
        next = followed.clone();
        next.terminal_theme_override = true;
        commit_appearance_overrides(
            &mut overrides,
            &followed,
            &next,
            false,
            false,
            Some(AppearanceField::TerminalOverride),
        );
        assert_eq!(
            inherited_appearance(&config, &overrides)
                .effective_terminal_theme()
                .id(),
            "dracula"
        );
    }

    #[test]
    fn transparency_toggle_preserves_material_preferences_and_unrelated_overrides() {
        let config = LoadedConfig::default();
        let mut overrides = WindowAppearanceOverrides {
            theme: Some(ThemeId::parse("nord").unwrap()),
            terminal_theme: Some(ThemeId::parse("dracula").unwrap()),
            terminal_theme_override: Some(true),
            terminal_opacity: Some(0.43),
            background_effect: Some(BackgroundEffect::Clear),
            transparent_background: Some(true),
            mode: None,
        };
        let original = overrides.clone();
        for enabled in [false, true] {
            let previous = inherited_appearance(&config, &overrides);
            let mut next = previous.clone();
            next.transparent_background = enabled;
            commit_appearance_overrides(
                &mut overrides,
                &previous,
                &next,
                false,
                false,
                Some(AppearanceField::Transparency),
            );
            let effective = inherited_appearance(&config, &overrides);
            assert_eq!(effective.terminal_opacity, 0.43);
            assert_eq!(effective.background_effect, BackgroundEffect::Clear);
            assert_eq!(effective.effective_terminal_theme().id(), "dracula");
            assert_eq!(
                material_opacity(
                    effective.transparent_background,
                    effective.terminal_opacity,
                    true
                ),
                if enabled { 0.43 } else { 1.0 }
            );
            assert_eq!(
                material_opacity(
                    effective.transparent_background,
                    effective.terminal_opacity,
                    false
                ),
                1.0
            );
        }
        assert_eq!(overrides, original);
        // Global has the requested value already: only the explicitly edited
        // window flag is cleared, never its remembered opacity, blur or colors.
        commit_appearance_overrides(
            &mut overrides,
            &config.configured_appearance,
            &config.configured_appearance,
            true,
            false,
            Some(AppearanceField::Transparency),
        );
        let mut expected = original;
        expected.transparent_background = None;
        assert_eq!(overrides, expected);
    }

    #[test]
    fn locked_color_commits_still_allow_scoped_material_changes() {
        let previous = AppearanceSettings::default();
        let mut next = previous.clone();
        next.theme = ThemeId::parse("nord").unwrap();
        next.terminal_theme = ThemeId::parse("dracula").unwrap();
        next.terminal_theme_override = true;
        next.transparent_background = false;
        next.terminal_opacity = 0.43;
        let mut overrides = WindowAppearanceOverrides {
            theme: Some(ThemeId::parse("warm-carbon").unwrap()),
            ..WindowAppearanceOverrides::default()
        };
        let preserved = overrides.clone();
        commit_appearance_overrides(&mut overrides, &previous, &next, false, true, None);
        assert_eq!(overrides.theme, preserved.theme);
        assert_eq!(overrides.terminal_theme, preserved.terminal_theme);
        assert_eq!(
            overrides.terminal_theme_override,
            preserved.terminal_theme_override
        );
        assert_eq!(overrides.transparent_background, Some(false));
        assert_eq!(overrides.terminal_opacity, Some(0.43));
    }

    #[test]
    fn restored_window_selects_the_display_containing_its_saved_center() {
        let displays = [
            Bounds::new(point(px(0.0), px(0.0)), size(px(1706.0), px(928.0))),
            Bounds::new(point(px(-3440.0), px(0.0)), size(px(3440.0), px(1392.0))),
        ];
        let saved = Bounds::new(point(px(-3275.0), px(368.0)), size(px(953.0), px(636.0)));

        assert_eq!(display_index_for_bounds(saved, displays), Some(1));
        assert_eq!(
            display_index_for_bounds(
                Bounds::new(point(px(9000.0), px(9000.0)), size(px(953.0), px(636.0)),),
                displays,
            ),
            None
        );
    }

    #[test]
    fn opacity_slider_maps_and_clamps_its_track() {
        let bounds = Bounds {
            origin: point(px(10.0), px(0.0)),
            size: size(px(100.0), px(24.0)),
        };
        assert_eq!(opacity_at_slider_position(px(0.0), bounds), 0.1);
        assert!((opacity_at_slider_position(px(37.3), bounds) - 0.3457).abs() < 0.000001);
        assert_eq!(opacity_at_slider_position(px(120.0), bounds), 1.0);
    }

    #[test]
    fn terminal_tab_titles_keep_identity_without_exposing_full_paths() {
        assert_eq!(concise_tab_title("/home/user/projects/compi"), "compi");
        assert_eq!(concise_tab_title(r"C:\Users\user\projects\compi"), "compi");
        assert_eq!(concise_path_title("/"), "/");
        assert_eq!(
            concise_tab_title("user@host: ~/compi"),
            "user@host: ~/compi"
        );
    }

    #[test]
    fn pane_zoom_tracks_tabs_and_directional_focus_independently() {
        let tab_a = TabId::from("tab-a");
        let tab_b = TabId::from("tab-b");
        let pane_a = PaneId::from("pane-a");
        let pane_b = PaneId::from("pane-b");
        let pane_c = PaneId::from("pane-c");
        let mut zoom = PaneZoomState::default();

        assert!(zoom.toggle(tab_a.clone(), pane_a));
        assert!(zoom.toggle(tab_b.clone(), pane_b.clone()));
        zoom.retarget(&tab_a, pane_c.clone());

        assert_eq!(zoom.pane(&tab_a), Some(&pane_c));
        assert_eq!(zoom.pane(&tab_b), Some(&pane_b));
    }

    #[test]
    fn split_and_authoritative_invalidation_clear_zoom_safely() {
        let tab_a = TabId::from("tab-a");
        let tab_b = TabId::from("tab-b");
        let pane_a = PaneId::from("pane-a");
        let pane_b = PaneId::from("pane-b");
        let mut zoom = PaneZoomState::default();
        zoom.toggle(tab_a.clone(), pane_a);
        zoom.toggle(tab_b.clone(), pane_b.clone());

        assert!(zoom.clear(&tab_a));
        assert!(zoom.pane(&tab_a).is_none());
        assert_eq!(zoom.pane(&tab_b), Some(&pane_b));

        zoom.retain_valid(|tab, pane| tab != &tab_b || pane != &pane_b);
        assert!(zoom.pane(&tab_b).is_none());
    }

    #[test]
    fn narrow_header_collapses_before_active_tab_becomes_a_sliver() {
        let leading_width = TITLEBAR_BRAND_WIDTH + TITLEBAR_TRAFFIC_LIGHT_INSET;
        let wide_threshold = leading_width
            + WINDOW_CONTROLS_WIDTH
            + HEADER_BUTTON_SLOT_WIDTH
            + PANE_ACTIONS_FULL_WIDTH
            + TAB_WIDTH;
        assert_eq!(
            header_metrics(wide_threshold, leading_width).pane_actions,
            PaneActionsMode::Full
        );
        assert_eq!(
            header_metrics(wide_threshold - 1.0, leading_width).pane_actions,
            PaneActionsMode::Compact
        );

        let minimum = header_metrics(420.0, leading_width);
        assert_eq!(minimum.pane_actions, PaneActionsMode::Compact);
        assert!(minimum.tab_width >= COMPACT_TAB_WIDTH);
        let occupied = leading_width
            + WINDOW_CONTROLS_WIDTH
            + HEADER_BUTTON_SLOT_WIDTH
            + PANE_ACTIONS_COMPACT_WIDTH
            + minimum.tab_width;
        assert!(occupied <= 420.0);
    }
}
