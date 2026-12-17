use crate::client_state::{
    ClientState, FloatRect, SavedViewport, StateSlot, WindowAppearanceOverrides, WindowGeometry,
};
use crate::commands::{self, Command};
use crate::config::{AppearanceSettings, FontSettings, LoadedConfig};
use crate::connection::ConnectionTarget;
use crate::font_catalog::{TerminalFontPreset, UiFontPreset};
use crate::input::{
    self, Key, KeypadKey, Modifiers, encode_keystroke, encode_mouse, utf16_byte_index,
};
use crate::layout::{self, LayoutMetrics, WorkspaceLayout};
use crate::selection::{GridPoint, Selection, line_selection, selected_text, word_selection};
use crate::theme::{BackgroundEffect, TerminalPalette, ThemeColors, ThemeDefinition, ThemeId};
use crate::theme_store::ThemeLibrary;
use compi_protocol::{
    LayoutNode, MutationId, MutationRequest, PaneId, SessionId, SettingsSection, SplitAxis, TabId,
    WorkspaceMutation, WorkspaceSnapshot, WorkspaceTab,
};
pub mod brand;
mod controls;
mod language_icons;
mod lifecycle;
mod lucide_icons;
mod model_icons;
mod open_with;
mod os_notifications;
mod project_icon;
mod tokens;
use lifecycle::PaneError;
use tokens::*;
mod workspace;
use crate::typography::TerminalTypography;
use crate::viewport::{
    file_link_at, inherited_working_directory, visible_row, visible_to_absolute, web_link_at,
};
use crate::{DaemonClient, MirrorApply, ScreenMirror, ServerEvent};
use base64::Engine as _;
use compi_protocol::perf;
use compi_protocol::{
    Cell, ClientMessage, Color, CursorShape, CursorState, KittyImage, KittyPlacement, MouseMode,
    Row, ScreenMessage, ScreenSnapshot, ScrollbackChange, ServerMessage, SurfaceId, SurfaceStatus,
};
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, Corners, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, FontId, FontStyle, FontWeight, GlyphId, Hsla,
    KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, Render, RenderImage, ScrollHandle, ScrollWheelEvent, SharedString,
    Subscription, TextAlign, TextRun, TitlebarOptions, UTF16Selection, UnderlineStyle, Window,
    WindowBounds, WindowControlArea, WindowOptions, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};
use image::{Frame as ImageFrame, RgbaImage};
#[cfg(target_os = "macos")]
use objc2::{class, msg_send};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smallvec::smallvec;
use std::collections::{HashMap, HashSet, VecDeque, hash_map::DefaultHasher};
use std::fs::{self, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::Write as _;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, VK_ADD, VK_DECIMAL, VK_DIVIDE, VK_MULTIPLY, VK_NUMPAD0,
    VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8,
    VK_NUMPAD9, VK_SUBTRACT,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    HTCAPTION, PostMessageW, SW_RESTORE, ShowWindowAsync, WM_NCLBUTTONDOWN,
};
use workspace::motion::{Tween, ease_out_cubic, wheel_glide};
use workspace::pane_drag::PaneDrag;
use workspace::{
    DividerDrag, FloatDrag, FloatLayout, Overlay, Popup, TransferSeed, open_compi_window,
};

const DEFAULT_COLS: i16 = 100;
const DEFAULT_ROWS: i16 = 30;
const CHROME_HEIGHT: f32 = 40.0;
const TAB_WIDTH: f32 = 176.0;
const COMPACT_TAB_WIDTH: f32 = 120.0;
const HEADER_BUTTON_SLOT_WIDTH: f32 = 40.0;
const PANE_ACTIONS_FULL_WIDTH: f32 = 104.0;
const PANE_ACTIONS_COMPACT_WIDTH: f32 = 40.0;
#[cfg(windows)]
const WINDOW_CONTROLS_WIDTH: f32 = 138.0;
#[cfg(target_os = "macos")]
const WINDOW_CONTROLS_WIDTH: f32 = 0.0;
const TITLEBAR_BRAND_WIDTH: f32 = 80.0;
/// Space reserved for the macOS traffic lights; they are hidden in native fullscreen.
#[cfg(windows)]
const TITLEBAR_TRAFFIC_LIGHT_INSET: f32 = 0.0;
#[cfg(target_os = "macos")]
const TITLEBAR_TRAFFIC_LIGHT_INSET: f32 = 78.0;
const TAB_DRAG_THRESHOLD: f32 = 4.0;
const TERMINAL_PADDING: f32 = 8.0;
/// How long the UI handles daemon events at a time before it lets input and drawing in.
const UI_EVENT_BUDGET: Duration = Duration::from_millis(1);
/// How long arriving daemon events wait for the next frame to take them before they are
/// taken without one: a hidden window draws no frames. A 60 Hz frame.
const UI_EVENT_FRAME_WAIT: Duration = Duration::from_micros(16_667);

/// GPUI's rem in logical pixels; Compi never changes the window's.
const DEFAULT_REM: f32 = 16.0;

/// `size` logical pixels as rems: the same size, except inside an element that scales the
/// rem, as a chat does by its text size.
fn ui_rems(size: f32) -> gpui::Rems {
    gpui::rems(size / DEFAULT_REM)
}

use crate::color_math::{blend_rgb, composite_rgb, relative_luminance};

/// `open`: a file or folder the system asked to open, shown in the first window.
pub fn run(
    target: ConnectionTarget,
    initial_working_directory: Option<String>,
    open: Option<String>,
    config: LoadedConfig,
    launch_requests: Option<std::sync::mpsc::Receiver<crate::window_host::LaunchRequest>>,
) {
    run_application(
        target,
        initial_working_directory,
        open,
        config,
        launch_requests,
        None,
    );
}

pub fn run_restore(
    session: Arc<crate::update_restore::RestoreSession>,
    launch_requests: Option<std::sync::mpsc::Receiver<crate::window_host::LaunchRequest>>,
) {
    let Some(first) = session.windows().first() else {
        return;
    };
    run_application(
        first.target.clone(),
        None,
        None,
        first.config.clone(),
        launch_requests,
        Some(session),
    );
}

fn run_application(
    target: ConnectionTarget,
    initial_working_directory: Option<String>,
    open: Option<String>,
    config: LoadedConfig,
    launch_requests: Option<std::sync::mpsc::Receiver<crate::window_host::LaunchRequest>>,
    restore: Option<Arc<crate::update_restore::RestoreSession>>,
) {
    // Before any window claims (and so writes) its state slot.
    crate::release_notes::initialize();
    // An update in the app skips Setup's package, which writes Compi's Explorer entries
    // and repoints its taskbar pins.
    #[cfg(windows)]
    std::thread::spawn(|| {
        let Ok(install) = compi_update::InstallTarget::detect() else {
            return;
        };
        if install.kind != compi_update::InstallationKind::InstalledWindows {
            return;
        }
        if let Err(error) = crate::explorer::ensure_registered(&install.root) {
            eprintln!("compi: Explorer entries: {error}");
        }
        if let Err(error) = crate::taskbar::repair_shortcuts(&install.root) {
            eprintln!("compi: taskbar shortcuts: {error}");
        }
    });
    // Before any window opens, so every one groups under the instance's ID.
    #[cfg(windows)]
    crate::taskbar::set_process_id(&target);
    let empty_measurement = perf::empty_window_enabled();
    let application = gpui_platform::application().with_assets(controls::Assets);
    // Finder's Open With (and files dropped on the Dock icon) arrive as file URLs.
    let (opened_tx, opened_rx) = async_channel::unbounded::<String>();
    application.on_open_urls(move |urls| {
        for path in urls.iter().filter_map(|url| open_with::file_url_path(url)) {
            let _ = opened_tx.try_send(path);
        }
    });
    application.run(move |cx: &mut App| {
        // `[NSApp terminate:]` exits without returning to the owner of the window host,
        // whose drop would otherwise leave this host in the update inventory.
        #[cfg(target_os = "macos")]
        cx.on_app_quit(|_| {
            crate::window_host::release_update_registration();
            async {}
        })
        .detach();
        let mut config = config;
        if !empty_measurement {
            gpui_component::init(cx);
            // A popover takes Space as Confirm; in a text field inside one (the model
            // search), Space types a space.
            cx.bind_keys([gpui::KeyBinding::new(
                "space",
                gpui::NoAction,
                Some("Popover > Input"),
            )]);
            workspace::notifications::init(&target, cx);
            if let Err(error) = crate::font_catalog::register_bundled(cx.text_system()) {
                config.diagnostics.push(error);
            }
        }
        let opened = if empty_measurement {
            open_empty_measurement_window(cx)
        } else if let Some(session) = &restore {
            session.windows().iter().try_for_each(|saved| {
                workspace::open_restore_window(saved.clone(), session.clone(), cx).map(|_| ())
            })
        } else {
            open_compi_window(target.clone(), initial_working_directory, config, None, cx)
                .map(|_| ())
        };
        if let Err(error) = opened {
            eprintln!("Could not open Compi: {error}");
            cx.quit();
            return;
        }
        if !empty_measurement {
            if let Some(path) = open
                && let Err(error) = workspace::open_from_system(path, cx)
            {
                eprintln!("Could not open the file: {error}");
            }
            cx.spawn(async move |cx| {
                while let Ok(path) = opened_rx.recv().await {
                    cx.update(|cx| {
                        if let Err(error) = workspace::open_from_system(path, cx) {
                            eprintln!("Could not open the file: {error}");
                        }
                    });
                }
            })
            .detach();
        }
        if !empty_measurement && let Some(requests) = launch_requests {
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(40))
                        .await;
                    loop {
                        let request = match requests.try_recv() {
                            Ok(request) => request,
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => return,
                        };
                        let target = target.clone();
                        cx.update(|cx| {
                            let completion = request.completion;
                            let result = match request.mode {
                                crate::window_host::LaunchMode::Ordinary => open_compi_window(
                                    target, request.initial_working_directory, request.config, None, cx,
                                ).map(|_| ()),
                                crate::window_host::LaunchMode::Restore { .. } => {
                                    Err("Update restore must claim a new exclusive GUI host, not an existing process".into())
                                }
                                crate::window_host::LaunchMode::PrepareUpdate { handoff, rollback_handoff, expected_version } => {
                                    workspace::prepare_update_handoff(&handoff, &rollback_handoff, &expected_version, cx)
                                }
                                crate::window_host::LaunchMode::ReleaseForUpdate { handoff } => {
                                    workspace::release_for_update(&handoff, cx)
                                }
                                crate::window_host::LaunchMode::UnprepareUpdate { handoff } => {
                                    workspace::abort_update(&handoff, cx)
                                }
                                crate::window_host::LaunchMode::InstallUpdate { version, consented, outcome } => {
                                    crate::updates::install_for_command(version, consented, outcome)
                                        .map_err(Into::into)
                                }
                                crate::window_host::LaunchMode::Open { path } => {
                                    workspace::open_from_system(path, cx)
                                }
                                crate::window_host::LaunchMode::Control { request } => {
                                    if let Some(completion) = completion {
                                        workspace::presentation::dispatch(request, completion, cx);
                                        Ok(())
                                    } else {
                                        Err("GUI control request has no completion channel".into())
                                    }
                                }
                            };
                            if let Err(error) = result {
                                eprintln!("Compi launch/update request failed: {error}");
                            }
                        });
                    }
                }
            })
            .detach();
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}

struct EmptyMeasurementWindow;

impl Render for EmptyMeasurementWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0x11100f))
    }
}

fn open_empty_measurement_window(cx: &mut App) -> crate::Result<()> {
    let started_at = Instant::now();
    let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: true,
            ..Default::default()
        },
        |_, cx| cx.new(|_| EmptyMeasurementWindow),
    )?;
    window.update(cx, |_, window, _| {
        window.on_next_frame(move |_, _| {
            log_startup_metric("first_window_frame_ms", started_at.elapsed());
        });
    })?;
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(6));
        perf::log_resource_sample("client", "empty_window", 0);
    });
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionState {
    Connecting,
    Attached,
    Reconnecting,
    Disconnected,
    Exited(u32),
    Failed,
}

struct TabTransport {
    commands: Sender<ClientMessage>,
    stop: Arc<AtomicBool>,
}

impl TabTransport {
    fn send(&self, message: ClientMessage) -> crate::Result<()> {
        let latency_id = match &message {
            ClientMessage::Input { latency_id, .. } => *latency_id,
            _ => None,
        };
        self.commands
            .send(message)
            .map_err(|_| "terminal connection writer stopped")?;
        if let Some(latency_id) = latency_id {
            perf::log_input_latency_stage(latency_id, "client_queued", None);
        }
        Ok(())
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct SurfaceView {
    id: u64,
    surface_id: SurfaceId,
    pane_id: PaneId,
    lifetime: compi_protocol::ProcessLifetimeId,
    stop: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    mirror: ScreenMirror,
    state: ConnectionState,
    closing: bool,
    error: Option<PaneError>,
    final_attachment_attempted: bool,
    runtime_unavailable: bool,
    diagnostic_started_at: Option<Instant>,
    diagnostic_screen_logged: bool,
    diagnostic_frame_logged: bool,
    transport: Option<TabTransport>,
    scroll_offset: usize,
    new_lines: usize,
    pending_scroll: Option<crate::viewport::PendingScroll>,
    /// When the grid last changed size: a program's reprint for it may follow.
    resized_at: Option<Instant>,
    wheel: input::WheelAccumulator,
    history_glide: HistoryGlide,
    selection: Option<Selection>,
    selecting: bool,
    mouse_reporting_down: bool,
    image_cache: HashMap<u32, (u64, Arc<RenderImage>)>,
    image_pending: HashMap<u32, u64>,
    image_rejected: HashMap<u32, u64>,
    image_sources: HashMap<u32, (KittyImage, u64)>,
    visible_images: HashSet<u32>,
    image_capacity_rejected: HashSet<u32>,
    image_viewport: Option<(usize, i16, i16, u32, u32, bool)>,
    images_dirty: bool,
    image_retry: bool,
    image_cache_bytes: usize,
    image_error: Option<String>,
    row_render_cache: Arc<Mutex<RowRenderCache>>,
    viewport_fingerprint: Option<(u64, [u8; 32])>,
    cols: i16,
    rows: i16,
}

impl SurfaceView {
    fn send(&mut self, message: ClientMessage) {
        if matches!(message, ClientMessage::Input { .. })
            && (self.closing || self.state != ConnectionState::Attached)
        {
            return;
        }
        let Some(transport) = self.transport.as_ref() else {
            return;
        };
        if let Err(error) = transport.send(message) {
            self.error = Some(PaneError::from_error(error.as_ref()));
            if !matches!(self.state, ConnectionState::Exited(_)) {
                self.state = ConnectionState::Reconnecting;
            }
        }
    }

    fn refresh_images(&mut self, cell_width: f32, cell_height: f32, sender: UiEventSender) {
        let Some(snapshot) = self.mirror.snapshot() else {
            return;
        };
        let viewport = (
            self.scroll_offset,
            self.cols,
            self.rows,
            cell_width.to_bits(),
            cell_height.to_bits(),
            snapshot.modes.alternate_screen,
        );
        if !self.images_dirty && !self.image_retry && self.image_viewport == Some(viewport) {
            return;
        }
        self.images_dirty = false;
        self.image_retry = false;
        self.image_viewport = Some(viewport);
        let active_ids: HashSet<_> = snapshot.images.iter().map(|image| image.id).collect();
        self.image_sources.retain(|id, _| active_ids.contains(id));
        for image in &snapshot.images {
            let unchanged = self.image_sources.get(&image.id).is_some_and(|(old, _)| {
                old.format == image.format
                    && old.width == image.width
                    && old.height == image.height
                    && Arc::ptr_eq(&old.data, &image.data)
            });
            if !unchanged {
                let generation = NEXT_IMAGE_DECODE.fetch_add(1, Ordering::Relaxed);
                self.image_sources
                    .insert(image.id, (image.clone(), generation));
                self.image_rejected.remove(&image.id);
                self.image_capacity_rejected.remove(&image.id);
            }
        }
        let base = snapshot.scrollback.len().saturating_sub(self.scroll_offset) as i64;
        let visible: HashSet<_> = snapshot
            .placements
            .iter()
            .filter_map(|placement| {
                if placement.alternate_screen != snapshot.modes.alternate_screen {
                    return None;
                }
                let (source, _) = self.image_sources.get(&placement.image_id)?;
                let row = i64::from(placement.row)
                    + if placement.alternate_screen {
                        0
                    } else {
                        snapshot.scrollback.len() as i64
                    }
                    - base;
                let rows = placement.rows.map_or_else(
                    || {
                        (source.height as f32 / cell_height.max(1.0))
                            .ceil()
                            .max(1.0) as i64
                    },
                    i64::from,
                );
                let cols = placement.cols.map_or_else(
                    || (source.width as f32 / cell_width.max(1.0)).ceil().max(1.0) as i64,
                    i64::from,
                );
                (row < i64::from(snapshot.rows)
                    && row + rows > 0
                    && i64::from(placement.col) < i64::from(snapshot.cols)
                    && i64::from(placement.col) + cols > 0)
                    .then_some(placement.image_id)
            })
            .collect();
        let visibility_changed = visible != self.visible_images;
        self.visible_images = visible;
        let current = |id: &u32, generation: u64| {
            self.visible_images.contains(id)
                && self
                    .image_sources
                    .get(id)
                    .is_some_and(|(_, expected)| *expected == generation)
        };
        self.image_cache
            .retain(|id, (generation, _)| current(id, *generation));
        self.image_pending
            .retain(|id, generation| current(id, *generation));
        self.image_rejected
            .retain(|id, generation| current(id, *generation));
        let previous_bytes = self.image_cache_bytes;
        self.image_cache_bytes = self
            .image_cache
            .values()
            .map(|(_, image)| decoded_image_bytes(image))
            .sum();
        if visibility_changed || self.image_cache_bytes < previous_bytes {
            self.image_capacity_rejected.clear();
        }
        self.image_capacity_rejected
            .retain(|id| self.visible_images.contains(id));
        if self.image_rejected.is_empty() && self.image_capacity_rejected.is_empty() {
            self.image_error = None;
        }
        let mut reserved: usize = self
            .image_pending
            .keys()
            .filter_map(|id| self.image_sources.get(id))
            .map(|(image, _)| image.width as usize * image.height as usize * 4)
            .sum();
        for image in &snapshot.images {
            if !self.visible_images.contains(&image.id) {
                continue;
            }
            let generation = self.image_sources[&image.id].1;
            if self
                .image_cache
                .get(&image.id)
                .is_some_and(|(cached, _)| *cached == generation)
                || self.image_pending.get(&image.id) == Some(&generation)
                || self.image_rejected.get(&image.id) == Some(&generation)
                || self.image_capacity_rejected.contains(&image.id)
            {
                continue;
            }
            let expected = (image.width as usize)
                .checked_mul(image.height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .unwrap_or(usize::MAX);
            if self
                .image_cache_bytes
                .saturating_add(reserved)
                .saturating_add(expected)
                > SURFACE_IMAGE_CACHE_LIMIT
            {
                self.image_capacity_rejected.insert(image.id);
                self.image_error = Some("Visible images exceed this pane's 64 MiB decoded cache. Scroll to release offscreen previews; original image data is retained.".into());
                continue;
            }
            let job = ImageDecodeJob {
                tab_id: self.id,
                image: image.clone(),
                generation,
                sender: sender.clone(),
            };
            if IMAGE_DECODERS.try_send(job).is_ok() {
                self.image_pending.insert(image.id, generation);
                reserved += expected;
            } else {
                self.image_retry = true;
            }
        }
    }

    fn discard_replica(&mut self) {
        self.mirror = ScreenMirror::default();
        self.viewport_fingerprint = None;
        self.selection = None;
        self.scroll_offset = 0;
        self.new_lines = 0;
        self.pending_scroll = None;
        self.wheel = input::WheelAccumulator::default();
        self.history_glide.jump(0);
        self.selecting = false;
        self.mouse_reporting_down = false;
        self.image_cache.clear();
        self.image_pending.clear();
        self.image_rejected.clear();
        self.image_sources.clear();
        self.visible_images.clear();
        self.image_capacity_rejected.clear();
        self.image_viewport = None;
        self.images_dirty = true;
        self.image_retry = false;
        self.image_cache_bytes = 0;
        self.image_error = None;
        if let Ok(mut cache) = self.row_render_cache.lock() {
            cache.clear();
        }
    }

    fn max_scroll_offset(&self) -> usize {
        self.mirror
            .snapshot()
            .map(|snapshot| snapshot.scrollback.len())
            .unwrap_or(0)
    }
}

/// A terminal's history wheel glide. A notch moves the pane's scroll offset the whole
/// rows it always did, at once, and its rows are drawn easing there over
/// [`wheel_glide()`]; everything but drawing (selection, copying, search, saved state)
/// reads the scroll offset.
#[derive(Clone, Copy, Debug)]
struct HistoryGlide {
    /// How many rows further up than `target` the pane is drawn; eases to none.
    lag: Tween,
    /// The scroll offset the glide settles on. A pane scrolled anywhere else since
    /// (by output, a reprint or a jump) is drawn where it is scrolled.
    target: usize,
    /// A frame of the glide is on its way.
    ticking: bool,
}

impl Default for HistoryGlide {
    fn default() -> Self {
        Self {
            lag: Tween::new(0.0, wheel_glide(), ease_out_cubic),
            target: 0,
            ticking: false,
        }
    }
}

impl HistoryGlide {
    /// How many rows up into the history a pane scrolled `offset` rows up (of `max`)
    /// is drawn at `now`.
    fn position(&self, offset: usize, max: usize, now: Instant) -> f32 {
        if offset != self.target {
            return offset as f32;
        }
        (offset as f32 + self.lag.value_at(now)).clamp(0.0, max as f32)
    }

    /// The rows of a pane scrolled `offset` rows up are still easing at `now`.
    fn moving(&self, offset: usize, now: Instant) -> bool {
        offset == self.target && self.lag.value_at(now) != 0.0
    }

    /// Scrolls a pane scrolled `offset` rows up `rows` further up (down when
    /// negative), within its `max` rows of history, and returns its new scroll
    /// offset. Further notches add to where it is heading, and its rows ease there
    /// afresh from where they are drawn; `snap` puts them there at once, counting
    /// from the row drawn nearest.
    fn push(&mut self, offset: usize, rows: isize, max: usize, now: Instant, snap: bool) -> usize {
        let drawn = self.position(offset, max, now);
        let from = if snap { drawn.round() as usize } else { offset };
        self.target = from.saturating_add_signed(rows).min(max);
        self.lag
            .start_at(drawn - self.target as f32, 0.0, now, snap);
        self.target
    }

    /// Stops the rows on the row drawn nearest at `now` and returns it as the pane's
    /// scroll offset.
    fn stop(&mut self, offset: usize, max: usize, now: Instant) -> usize {
        self.push(offset, 0, max, now, true)
    }

    /// Draws the pane at `offset` at once: typing and pasting jump to the live screen.
    fn jump(&mut self, offset: usize) {
        self.target = offset;
        self.lag.start_at(0.0, 0.0, Instant::now(), true);
    }
}

/// The whole rows up into the history whose window a pane drawn `position` rows up
/// shows, and how much of a row it is drawn above that window's top.
fn drawn_window(position: f32) -> (usize, f32) {
    let rows_up = position.ceil();
    (rows_up as usize, rows_up - position)
}
enum UiEvent {
    LifecycleLoaded(Result<compi_protocol::LifecycleStatus, String>),
    StateSaveFinished,
    ThemeLibraryReloaded {
        library: ThemeLibrary,
        diagnostics: Vec<String>,
    },
    AppearanceReloaded {
        appearance: AppearanceSettings,
        favorites: Vec<ThemeId>,
        ui_font: UiFontPreset,
        density: crate::theme::WorkspaceDensity,
        terminal_font: FontSettings,
        chat_text_size: f32,
        file_text_size: Option<f32>,
        ui_text_sizes: crate::config::UiTextSizes,
        diagnostics: Vec<String>,
    },
    ImagePrepared {
        request: u64,
        origin: workspace::media::InputOrigin,
        result: Result<crate::image_input::PreparedImage, String>,
    },
    ImageInspectorLoaded {
        request: u64,
        result: Result<Arc<RenderImage>, String>,
    },
    ImageClipboardReady(Result<gpui::Image, String>),
    ImageOperationFinished(Result<String, String>),
    SurfacesLoaded(Result<compi_protocol::WorkspaceSnapshot, String>),
    PaletteFilesSearched {
        request: u64,
        result: Result<Vec<compi_protocol::SearchEntry>, String>,
    },
    /// The daemon's answer for a project's image; `None` also when it could not be asked.
    ProjectIconFound {
        project: compi_protocol::Project,
        icon: Option<compi_protocol::ProjectIconImage>,
    },
    /// Files of the palette's project matching its query, and whether the project's
    /// file list is still being read.
    PaletteProjectFilesSearched {
        request: u64,
        result: Result<(Vec<String>, bool), String>,
    },
    ContentListed {
        pane_id: PaneId,
        root: String,
        parent: String,
        result: Result<Vec<compi_protocol::DirectoryEntry>, String>,
    },
    ContentFileRead {
        pane_id: PaneId,
        path: String,
        result: Result<compi_protocol::FileContent, String>,
        /// The file's unsaved edits, for its first read.
        backup: Option<workspace::unsaved::Backup>,
    },
    /// An image file's, or an SVG View's, decoded image or why there is none.
    ContentImageLoaded {
        pane_id: PaneId,
        path: String,
        request: u64,
        result: Result<workspace::content::LoadedImage, String>,
    },
    /// A part of a large text file, or why it could not be read.
    LargeTextPart {
        pane_id: PaneId,
        path: String,
        request: u64,
        result: Result<workspace::content::LargeTextPart, String>,
    },
    ContentFileChecked {
        pane_id: PaneId,
        path: String,
        known: compi_protocol::FileVersion,
        result: Result<compi_protocol::FileState, String>,
    },
    ContentFileSaved {
        pane_id: PaneId,
        path: String,
        /// Where it was saved: `path` itself, or the new file of a Save as.
        target: String,
        result: Result<compi_protocol::FileVersion, workspace::content::SaveFailure>,
    },
    Notes(workspace::content::notes::NoteEvent),
    /// Every save the unsaved-changes prompt started (by batch id) has finished.
    UnsavedSaved(u64),
    UnsavedBackupsListed(Vec<workspace::unsaved::BackupEntry>),
    PromptResponded {
        job: workspace::prompt::PromptJob,
        request: u64,
        result: Result<compi_protocol::prompt::PromptResponse, String>,
    },
    DaemonRestarted(Result<compi_protocol::WorkspaceSnapshot, String>),
    MutationFinished {
        result: Result<(WorkspaceSnapshot, compi_protocol::MutationReceipt), String>,
        select_created: bool,
    },
    TabConnected {
        tab_id: u64,
        transport: TabTransport,
    },
    TabScreen {
        tab_id: u64,
        message: ScreenMessage,
    },
    KittyImageDecoded {
        tab_id: u64,
        image_id: u32,
        generation: u64,
        result: Result<Arc<RenderImage>, String>,
    },
    TabControl {
        tab_id: u64,
        message: ServerMessage,
    },
    /// Every terminal's and chat's program status, replacing what was known.
    ProgramStatusWatched {
        surfaces: Vec<compi_protocol::program_status::SurfaceProgramStatus>,
        chats: Vec<compi_protocol::program_status::ChatProgramStatus>,
    },
    ProgramStatusChanged(compi_protocol::program_status::SurfaceProgramStatus),
    ChatProgramStatusChanged(compi_protocol::program_status::ChatProgramStatus),
    /// What one of the window's Monitor watchers saw.
    Monitor(workspace::monitor::MonitorEvent),
    /// What one of the window's chat watchers saw.
    Chat(workspace::chat::ChatUpdate),
    PerformanceSample(Result<workspace::performance::PerformanceSample, String>),
    TabDisconnected {
        tab_id: u64,
        error: PaneError,
    },
}
#[derive(Clone)]
struct UiEventSender(async_channel::Sender<UiEvent>);

impl UiEventSender {
    fn send(&self, event: UiEvent) -> bool {
        let route = event
            .surface_worker()
            .and_then(|id| EVENT_ROUTES.lock().ok()?.get(&id).cloned());
        route
            .unwrap_or_else(|| self.0.clone())
            .send_blocking(event)
            .is_ok()
    }
}

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_MUTATION_ID: AtomicU64 = AtomicU64::new(1);
static MUTATION_RUN_NONCE: LazyLock<u128> = LazyLock::new(|| {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
});

fn next_mutation_id() -> MutationId {
    MutationId::new(format!(
        "gui-{}-{:x}-{}",
        std::process::id(),
        *MUTATION_RUN_NONCE,
        NEXT_MUTATION_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

/// What the error bar says about a workspace change that failed. A stale revision left
/// after `submit_mutation_rebasing` means tabs changed meanwhile and nothing was applied;
/// anything else may have been.
fn mutation_failure(error: crate::Error) -> String {
    if compi_protocol::is_revision_conflict(&error) {
        "Tabs changed while this change was on its way, so nothing was changed. Try again.".into()
    } else {
        format!(
            "Workspace change outcome is unconfirmed: {error}. Refreshing authoritative state; the operation will not be retried automatically."
        )
    }
}

static EVENT_ROUTES: LazyLock<Mutex<HashMap<u64, async_channel::Sender<UiEvent>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const SURFACE_IMAGE_CACHE_LIMIT: usize = 64 * 1024 * 1024;
static NEXT_IMAGE_DECODE: AtomicU64 = AtomicU64::new(1);

struct ImageDecodeJob {
    tab_id: u64,
    image: KittyImage,
    generation: u64,
    sender: UiEventSender,
}

static IMAGE_DECODERS: LazyLock<mpsc::SyncSender<ImageDecodeJob>> = LazyLock::new(|| {
    let (sender, receiver) = mpsc::sync_channel::<ImageDecodeJob>(8);
    let receiver = Arc::new(Mutex::new(receiver));
    for _ in 0..2 {
        let receiver = receiver.clone();
        thread::spawn(move || {
            loop {
                let job = {
                    let Ok(receiver) = receiver.lock() else {
                        return;
                    };
                    receiver.recv()
                };
                let Ok(job) = job else {
                    return;
                };
                let result = decode_kitty_image(&job.image);
                let _ = job.sender.send(UiEvent::KittyImageDecoded {
                    tab_id: job.tab_id,
                    image_id: job.image.id,
                    generation: job.generation,
                    result,
                });
            }
        });
    }
    sender
});

fn decoded_image_bytes(image: &RenderImage) -> usize {
    image
        .as_bytes(0)
        .map_or(SURFACE_IMAGE_CACHE_LIMIT + 1, <[u8]>::len)
}

impl UiEvent {
    fn surface_worker(&self) -> Option<u64> {
        match self {
            Self::TabConnected { tab_id, .. }
            | Self::TabScreen { tab_id, .. }
            | Self::TabControl { tab_id, .. }
            | Self::TabDisconnected { tab_id, .. }
            | Self::KittyImageDecoded { tab_id, .. } => Some(*tab_id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneActionsMode {
    Full,
    Compact,
}

#[derive(Clone, Copy, Debug)]
struct HeaderMetrics {
    pane_actions: PaneActionsMode,
    pane_actions_width: f32,
    tab_width: f32,
}

/// Width of the leading titlebar region (traffic lights + brand slots) before the tabs.
fn titlebar_leading_width(window: &Window) -> f32 {
    if window.is_fullscreen() {
        TITLEBAR_BRAND_WIDTH
    } else {
        TITLEBAR_BRAND_WIDTH + TITLEBAR_TRAFFIC_LIGHT_INSET
    }
}

fn header_metrics(window_width: f32, leading_width: f32) -> HeaderMetrics {
    let full_fixed =
        leading_width + WINDOW_CONTROLS_WIDTH + HEADER_BUTTON_SLOT_WIDTH + PANE_ACTIONS_FULL_WIDTH;
    let pane_actions = if window_width - full_fixed >= TAB_WIDTH {
        PaneActionsMode::Full
    } else {
        PaneActionsMode::Compact
    };
    let pane_actions_width = match pane_actions {
        PaneActionsMode::Full => PANE_ACTIONS_FULL_WIDTH,
        PaneActionsMode::Compact => PANE_ACTIONS_COMPACT_WIDTH,
    };
    let available = window_width
        - leading_width
        - WINDOW_CONTROLS_WIDTH
        - HEADER_BUTTON_SLOT_WIDTH
        - pane_actions_width;
    HeaderMetrics {
        pane_actions,
        pane_actions_width,
        tab_width: available.clamp(COMPACT_TAB_WIDTH, TAB_WIDTH),
    }
}

#[derive(Default)]
struct PaneZoomState {
    panes: HashMap<TabId, PaneId>,
}

impl PaneZoomState {
    fn pane(&self, tab: &TabId) -> Option<&PaneId> {
        self.panes.get(tab)
    }

    fn toggle(&mut self, tab: TabId, pane: PaneId) -> bool {
        if self.panes.remove(&tab).is_some() {
            false
        } else {
            self.panes.insert(tab, pane);
            true
        }
    }

    fn retarget(&mut self, tab: &TabId, pane: PaneId) {
        if let Some(target) = self.panes.get_mut(tab) {
            *target = pane;
        }
    }

    fn clear(&mut self, tab: &TabId) -> bool {
        self.panes.remove(tab).is_some()
    }

    fn clear_all(&mut self) {
        self.panes.clear();
    }

    fn retain_valid(&mut self, mut valid: impl FnMut(&TabId, &PaneId) -> bool) {
        self.panes.retain(|tab, pane| valid(tab, pane));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsScope {
    #[default]
    Global,
    Window,
}

/// Global appearance read again from the configuration file, applied at the next draw:
/// theme, favorites, interface font, density, terminal font, chat and file text sizes.
type AppearanceReload = (
    AppearanceSettings,
    Vec<ThemeId>,
    UiFontPreset,
    crate::theme::WorkspaceDensity,
    FontSettings,
    f32,
    Option<f32>,
    crate::config::UiTextSizes,
);

struct CompiApp {
    started_at: Instant,
    target: ConnectionTarget,
    updates: Arc<crate::updates::UpdateService>,
    update_quiesced: Arc<AtomicBool>,
    update_connection_guard: Arc<Mutex<()>>,
    restore_session: Option<Arc<crate::update_restore::RestoreSession>>,
    restore_ready: bool,
    initial_working_directory: Option<String>,
    /// A file or folder the system asked this window to open (Explorer's Open with,
    /// Finder's Open With), waiting for the workspace and any change in flight.
    pending_open: Option<String>,
    first_snapshot_logged: bool,
    ready_probe_marker: Option<String>,
    ready_probe_sent_at: Option<Instant>,
    ready_probe_render_pending: bool,
    ready_probe_logged: bool,
    pending_present_latency_ids: Vec<u64>,
    window_title: String,
    focus_handle: FocusHandle,
    /// Content panes' client-local state: keyboard focus, folder trees and open editors.
    /// Their keys never reach a shell; `focus_handle` keeps terminal and overlay input.
    content: workspace::content::ContentUi,
    ime_text: String,
    ime_marked_range: Option<Range<usize>>,
    ime_selected_range: Range<usize>,
    surface_views: Vec<SurfaceView>,
    surface_names: HashMap<SurfaceId, (compi_protocol::ProcessLifetimeId, String, Option<String>)>,
    metadata: workspace::metadata::MetadataUi,
    program_status: workspace::program_status::ProgramStatusUi,
    notifications: workspace::notifications::NotificationsUi,
    focused_view: Option<u64>,
    /// The `compi z` and branch pickers, over the terminal they serve.
    file_tree: Option<workspace::tree::FileTree>,
    tree_scroll: ScrollHandle,
    /// Views in place: a shell waiting for Enter folder, a view moving to its own pane.
    views: workspace::views::ViewsUi,
    /// A branch switch or create the daemon has not answered yet.
    branch_write: Option<workspace::branches::BranchWrite>,
    /// Fetch, Pull and Push: one waiting for its terminal, and the terminal typed into last.
    remote: workspace::remote::RemoteState,
    tab_scroll_handle: ScrollHandle,
    workspace_scroll: ScrollHandle,
    sidebar: workspace::sidebar::SidebarUi,
    /// The sidebar's and tab strip's cached views, and the draw work skipped while its
    /// inputs hold; see `workspace::regions`.
    regions: workspace::regions::Regions,
    sidebar_open: bool,
    whats_new_expanded: bool,
    settings_update_notes_expanded: bool,
    /// A release is on offer and Later wasn't chosen for it.
    update_dot: bool,
    /// The release the sidebar's update button offers, as last drawn.
    update_card: Option<crate::updates::UpdateCard>,
    updates_page_open: bool,
    sidebar_width: f32,
    sidebar_drag: bool,
    workspace_scroll_drag: Option<bool>,
    tab_drag_origin: Option<Point<Pixels>>,
    dragging_tab: Option<TabId>,
    /// A group label picked up in the tab strip; let go without dragging, it folds.
    dragging_group: Option<compi_protocol::TabGroupId>,
    /// The tabs picked with Shift or Ctrl/Cmd in the tab bar or the sidebar, for one
    /// action over all of them; see `workspace::pick`.
    tab_pick: workspace::pick::TabPick,
    drag_position: Option<Point<Pixels>>,
    /// The tab strip's chips as this frame lays them out; see `workspace::tab_groups`.
    tab_strip: workspace::tab_groups::TabStrip,
    /// Whether the pointer is over the titlebar's hover-reveal region.
    tab_bar_hovered: bool,
    titlebar_drag: bool,
    workspace: Option<WorkspaceSnapshot>,
    state_slot: Option<Arc<Mutex<StateSlot>>>,
    slot_id: String,
    state_writes: Arc<Mutex<(Option<ClientState>, bool)>>,
    state_save_error: Arc<Mutex<Option<String>>>,
    state: ClientState,
    defaults: ClientState,
    config: LoadedConfig,
    theme: Arc<ThemeDefinition>,
    terminal_theme: Arc<ThemeDefinition>,
    terminal_theme_override: bool,
    transparent_background: bool,
    theme_library: ThemeLibrary,
    ui_font: UiFontPreset,
    theme_catalog: Option<workspace::catalog::CatalogState>,
    pending_appearance_reload: Option<AppearanceReload>,
    pending_image_inputs: HashSet<u64>,
    image_previews: VecDeque<workspace::media::ImagePreview>,
    image_inspector: Option<workspace::media::InspectorState>,
    image_notice: Option<String>,
    rendered_images: HashMap<usize, Arc<RenderImage>>,
    rendered_image_ids: HashSet<usize>,
    terminal_opacity: f32,
    opacity_drag_origin: Option<f32>,
    background_effect: BackgroundEffect,
    glass: bool,
    settings_scope: SettingsScope,
    /// The system's appearance is dark: what System mode shows; see
    /// `follow_system_appearance`.
    system_dark: bool,
    daemon_restarting: bool,
    overlay: Option<Overlay>,
    overlay_index: usize,
    overlay_scroll: ScrollHandle,
    overlay_focus: usize,
    overlay_generation: u64,
    overlay_closing_since: Option<Instant>,
    /// The palette's scope chip and file search; see `workspace::palette`.
    palette: workspace::palette::PaletteState,
    add_project: Option<workspace::add_project::AddProject>,
    /// Projects' images, asked of the daemon as their icons show; see `project_icon`.
    project_icons: project_icon::ProjectIcons,
    /// Settings panes, Quick Appearance and their keyboard highlight; see `settings`.
    settings: workspace::settings::SettingsUi,
    /// Monitor panes and the window's process samples; see `monitor`.
    monitor: workspace::monitor::MonitorUi,
    /// Review panes' lists; see `review`.
    review: workspace::review::ReviewUi,
    /// Browser panes' pages; see `browser`.
    browser: workspace::browser::BrowserUi,
    /// Chat panes' transcripts, drafts and watchers; see `chat`.
    chat: workspace::chat::ChatUi,
    popup: Option<Popup>,
    /// A menu at the pointer: a right-click, a pane's grip.
    context_menu: Option<controls::ContextMenu>,
    /// The tab menu, with its Panes group.
    tab_menu: Option<workspace::menus::TabMenu>,
    prompt_settings: workspace::prompt::PromptSettingsState,
    performance_enabled: Arc<AtomicBool>,
    performance: workspace::performance::PerformanceMonitor,
    /// What Rebuild renderer or Copy diagnostics last did, under that row: its id and
    /// the notice.
    performance_notice: Option<(&'static str, &'static str)>,
    /// `structure_key` when the open overlay was captured; see `CommandContext::structure`.
    overlay_structure: Option<u64>,
    pane_zoom: PaneZoomState,
    layout: Option<WorkspaceLayout>,
    divider_drag: Option<DividerDrag>,
    /// The pane a close moved the keyboard away from until the daemon answers; a
    /// refused close gives it back.
    closing_focus: Option<PaneId>,
    /// Also covers the last pane of a tab, where focus has nowhere to move yet.
    closing_panes: Vec<PaneId>,
    preview_layout: Option<LayoutNode>,
    last_resize: Instant,
    loading_surfaces: bool,
    zoom_layout: Option<WorkspaceLayout>,
    /// Floating pane geometry in terminal-area coordinates, back to front.
    float_layouts: Vec<FloatLayout>,
    /// Terminal area that floating fractions are relative to.
    float_area: layout::Size,
    float_drag: Option<FloatDrag>,
    /// A tiled pane picked up by its grip; see `workspace::pane_drag`.
    pane_drag: Option<PaneDrag>,
    /// Pane frames gliding to a committed arrangement; see `workspace::motion`.
    motion: workspace::motion::PaneMotion,
    mutation_pending: bool,
    /// The last lost shell this window restarted automatically, and when; retried only
    /// after a pause if the restart did not take effect.
    lost_restart: Option<(compi_protocol::ProcessLifetimeId, Instant)>,
    global_error: Option<String>,
    connection_error: Option<String>,
    font_settings: FontSettings,
    typography: Arc<TerminalTypography>,
    typography_scale: f32,
    config_diagnostics: Vec<String>,
    global_warning: Option<String>,
    event_tx: UiEventSender,
    subscriptions: Vec<Subscription>,
    terminal_cols: i16,
    terminal_rows: i16,
    transferred_seed: Option<TransferSeed>,
}

impl CompiApp {
    fn surface_view_mut(&mut self, tab_id: u64) -> Option<&mut SurfaceView> {
        self.surface_views.iter_mut().find(|tab| tab.id == tab_id)
    }

    fn focused_view(&self) -> Option<&SurfaceView> {
        let active = self.focused_view?;
        self.surface_views.iter().find(|tab| tab.id == active)
    }

    fn focused_view_mut(&mut self) -> Option<&mut SurfaceView> {
        let active = self.focused_view?;
        self.surface_views.iter_mut().find(|tab| tab.id == active)
    }

    /// The pane with the keyboard, terminal or content. `focused_view` is only ever
    /// a terminal, so it is `None` while a content pane has the keyboard; it stays set
    /// while a terminal pane shows its view, whose shell then takes no input.
    fn focused_pane(&self) -> Option<&PaneId> {
        self.state.focused_pane(self.workspace.as_ref()?)
    }

    /// The focused pane's folder and files, if it shows files: a content pane, or a
    /// terminal pane showing its Files view.
    fn focused_content(&self) -> Option<&compi_protocol::FolderContent> {
        self.focused_pane_content()?.folder()
    }

    /// What the focused pane shows instead of a terminal, if anything: a content pane of
    /// any kind, or a terminal pane showing its view.
    fn focused_pane_content(&self) -> Option<&compi_protocol::PaneContent> {
        workspace::content::find_shown_content(self.workspace.as_ref()?, self.focused_pane()?)
    }

    /// The focused terminal pane shows its view: its shell takes no keys, text or paste.
    fn focused_shell_hidden(&self) -> bool {
        self.focused_view.is_some() && self.focused_pane_content().is_some()
    }

    fn refresh_typography(&mut self, window: &Window) -> bool {
        let scale = window.scale_factor();
        if (scale - self.typography_scale).abs() <= f32::EPSILON {
            return false;
        }
        let typography = Arc::new(TerminalTypography::resolve(&self.font_settings, window));
        self.global_warning = diagnostic_warning(&self.config_diagnostics, &typography.diagnostics);
        self.typography = typography;
        self.typography_scale = scale;
        for tab in &self.surface_views {
            if let Ok(mut cache) = tab.row_render_cache.lock() {
                cache.clear();
            }
        }
        true
    }

    fn handle_keystroke(&mut self, keystroke: &Keystroke) -> bool {
        if self.overlay.is_some() {
            return true;
        }
        if self.focused_shell_hidden() {
            return false;
        }
        let Some(tab) = self.focused_view_mut() else {
            return false;
        };
        let (application_cursor, application_keypad, keyboard_protocol_flags) = tab
            .mirror
            .snapshot()
            .map(|snapshot| {
                (
                    snapshot.modes.application_cursor,
                    snapshot.modes.application_keypad,
                    snapshot.modes.keyboard_protocol_flags,
                )
            })
            .unwrap_or_default();
        let keypad = application_keypad.then(active_keypad_key).flatten();
        #[cfg(target_os = "macos")]
        if keystroke.modifiers.platform
            || (keypad.is_none()
                && keystroke.key_char.is_some()
                && !keystroke.modifiers.control
                && !matches!(keystroke.key.as_str(), "enter" | "tab"))
        {
            // AppKit handles printable text, Option/dead keys and IME
            // composition. Commands must not leak into the PTY.
            return false;
        }
        if let Some(bytes) = encode_keystroke(
            &terminal_key(keystroke),
            application_cursor,
            keypad,
            keyboard_protocol_flags,
        ) {
            tab.scroll_offset = 0;
            tab.new_lines = 0;
            tab.history_glide.jump(0);
            tab.pending_scroll = None;
            let latency_id = perf::begin_input_latency();
            if let Some(latency_id) = latency_id {
                perf::log_input_latency_stage(latency_id, "key_receipt", None);
            }
            tab.send(ClientMessage::Input {
                data: bytes,
                latency_id,
                alternate_scroll: false,
            });
            let (surface_id, lifetime) = (tab.surface_id.clone(), tab.lifetime.clone());
            self.acknowledge_program_results(&surface_id, &lifetime);
            return true;
        }
        false
    }

    fn on_tab_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(32.0));
        let delta = if f32::from(delta.x).abs() > f32::EPSILON {
            f32::from(delta.x)
        } else {
            f32::from(delta.y)
        };
        let offset = self.tab_scroll_handle.offset();
        let max_offset = f32::from(self.tab_scroll_handle.max_offset().x);
        let x = (f32::from(offset.x) + delta).clamp(-max_offset, 0.0);
        self.tab_scroll_handle.set_offset(point(px(x), offset.y));
        cx.stop_propagation();
        cx.notify();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self
            .focused_view()
            .and_then(|tab| selected_text(tab.mirror.snapshot(), tab.selection))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.focused_shell_hidden() {
            return;
        }
        let clipboard = cx.read_from_clipboard();
        #[cfg(windows)]
        if !clipboard.as_ref().is_some_and(|item| {
            item.entries()
                .iter()
                .any(|entry| matches!(entry, gpui::ClipboardEntry::Image(_)))
        }) {
            match crate::image_input::clipboard_bitmap() {
                Ok(Some(bytes)) => {
                    if let Some(view_id) = self.focused_view {
                        self.prepare_image_input(
                            crate::image_input::ImageInput::Clipboard(bytes),
                            view_id,
                            cx,
                        );
                    }
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    self.global_error = Some(error);
                    cx.notify();
                    return;
                }
            }
        }
        let Some(item) = clipboard else { return };
        if item
            .entries()
            .iter()
            .any(|entry| matches!(entry, gpui::ClipboardEntry::Image(_)))
        {
            let Some(view_id) = self.focused_view else {
                return;
            };
            for entry in item.into_entries() {
                if let gpui::ClipboardEntry::Image(image) = entry {
                    self.prepare_image_input(
                        crate::image_input::ImageInput::Clipboard(image.bytes),
                        view_id,
                        cx,
                    );
                }
            }
            return;
        }
        let Some(text) = item.text() else { return };
        let Some(tab) = self.focused_view_mut() else {
            return;
        };
        let bracketed = tab
            .mirror
            .snapshot()
            .is_some_and(|snapshot| snapshot.modes.bracketed_paste);
        let data = input::encode_paste(&text, bracketed);
        tab.scroll_offset = 0;
        tab.new_lines = 0;
        tab.pending_scroll = None;
        tab.history_glide.jump(0);
        tab.send(ClientMessage::Input {
            data,
            latency_id: None,
            alternate_scroll: false,
        });
    }
    /// Reports focus in or out to the focused terminal's program. A terminal showing its
    /// view is never reported focused: its shell is out of sight.
    fn report_focus(&mut self, focused: bool) {
        let focused = focused && !self.focused_shell_hidden();
        let Some(tab) = self.focused_view_mut() else {
            return;
        };
        if tab
            .mirror
            .snapshot()
            .is_some_and(|snapshot| snapshot.modes.focus_events)
        {
            tab.send(ClientMessage::Input {
                data: input::encode_focus(focused),
                latency_id: None,
                alternate_scroll: false,
            });
        }
    }

    fn activates_hyperlink(
        button: MouseButton,
        modifiers: gpui::Modifiers,
        has_link: bool,
    ) -> bool {
        button == MouseButton::Left && modifiers.secondary() && has_link
    }

    fn terminal_owns_mouse(
        mouse_mode: MouseMode,
        modifiers: gpui::Modifiers,
        activates_hyperlink: bool,
    ) -> bool {
        mouse_mode != MouseMode::None && !modifiers.shift && !activates_hyperlink
    }

    fn on_terminal_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let Some(point) = self.grid_point(event.position) else {
            return;
        };
        let Some(tab) = self.focused_view_mut() else {
            return;
        };
        if tab.pending_scroll.take().is_some() {
            tab.scroll_offset = 0;
            tab.new_lines = 0;
            tab.selection = None;
            cx.notify();
            return;
        }
        tab.scroll_offset =
            tab.history_glide
                .stop(tab.scroll_offset, tab.max_scroll_offset(), Instant::now());
        let mouse_mode = tab
            .mirror
            .snapshot()
            .map(|snapshot| snapshot.modes.mouse)
            .unwrap_or_default();
        let activates_hyperlink = Self::activates_hyperlink(
            event.button,
            event.modifiers,
            visible_to_absolute(tab.mirror.snapshot(), tab.scroll_offset, point).is_some_and(
                |point| {
                    web_link_at(tab.mirror.snapshot(), point).is_some()
                        || file_link_at(tab.mirror.snapshot(), point).is_some()
                },
            ),
        );
        tab.mouse_reporting_down = false;
        if Self::terminal_owns_mouse(mouse_mode, event.modifiers, activates_hyperlink) {
            if let Some(data) = encode_mouse(
                Some(terminal_button(event.button)),
                false,
                false,
                point.col,
                visible_row(tab.rows, point.row),
                terminal_modifiers(event.modifiers),
            ) {
                tab.mouse_reporting_down = true;
                tab.send(ClientMessage::Input {
                    data,
                    latency_id: None,
                    alternate_scroll: false,
                });
            }
            return;
        }
        let Some(absolute) = visible_to_absolute(tab.mirror.snapshot(), tab.scroll_offset, point)
        else {
            return;
        };
        tab.selection = match event.click_count {
            2 => word_selection(tab.mirror.snapshot(), absolute),
            count if count >= 3 => line_selection(tab.mirror.snapshot(), absolute),
            _ => Some(Selection {
                anchor: absolute,
                head: absolute,
            }),
        };
        tab.selecting = event.click_count == 1;
        cx.notify();
    }

    fn on_terminal_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        pane_id: &PaneId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A pane being moved is not terminal input, even over a mouse-reporting app.
        if self.pane_drag.is_some() {
            return;
        }
        if let Some(selecting_id) = self
            .surface_views
            .iter()
            .find(|view| view.selecting)
            .map(|view| view.pane_id.clone())
            && event.dragging()
        {
            let point = self.grid_point_for_pane(event.position, &selecting_id, true);
            if let Some(tab) = self
                .surface_views
                .iter_mut()
                .find(|view| view.pane_id == selecting_id)
                && let Some(absolute) = point.and_then(|point| {
                    visible_to_absolute(tab.mirror.snapshot(), tab.scroll_offset, point)
                })
                && let Some(selection) = tab.selection.as_mut()
            {
                selection.head = absolute;
                cx.notify();
            }
            return;
        }
        let reporting_id = self
            .surface_views
            .iter()
            .find(|view| view.mouse_reporting_down)
            .map(|view| view.pane_id.clone());
        let target = if event.pressed_button.is_some() {
            reporting_id.as_ref().unwrap_or(pane_id)
        } else {
            pane_id
        };
        let point = self.grid_point_for_pane(event.position, target, reporting_id.is_some());
        let Some(tab) = self
            .surface_views
            .iter_mut()
            .find(|view| &view.pane_id == target)
        else {
            return;
        };
        let mouse_mode = tab
            .mirror
            .snapshot()
            .map(|snapshot| snapshot.modes.mouse)
            .unwrap_or_default();
        if input::reports_mouse_motion(mouse_mode, event.pressed_button.is_some())
            && (tab.mouse_reporting_down || !event.modifiers.shift)
            && let Some(point) = point
            && let Some(data) = encode_mouse(
                event.pressed_button.map(terminal_button),
                false,
                true,
                point.col,
                visible_row(tab.rows, point.row),
                terminal_modifiers(event.modifiers),
            )
        {
            tab.send(ClientMessage::Input {
                data,
                latency_id: None,
                alternate_scroll: false,
            });
        }
    }

    fn on_terminal_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        pane_id: &PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_drag.is_some() {
            return;
        }
        let selecting_id = self
            .surface_views
            .iter()
            .find(|view| view.selecting)
            .map(|view| view.pane_id.clone());
        let reporting_id = self
            .surface_views
            .iter()
            .find(|view| view.mouse_reporting_down)
            .map(|view| view.pane_id.clone());
        let target = selecting_id
            .as_ref()
            .or(reporting_id.as_ref())
            .unwrap_or(pane_id);
        let strict_point = self.grid_point_for_pane(event.position, target, false);
        let point = self.grid_point_for_pane(event.position, target, true);
        let Some(tab) = self
            .surface_views
            .iter_mut()
            .find(|view| &view.pane_id == target)
        else {
            return;
        };
        if tab.mouse_reporting_down {
            tab.mouse_reporting_down = false;
            if let Some(point) = point
                && let Some(data) = encode_mouse(
                    Some(terminal_button(event.button)),
                    true,
                    false,
                    point.col,
                    visible_row(tab.rows, point.row),
                    terminal_modifiers(event.modifiers),
                )
            {
                tab.send(ClientMessage::Input {
                    data,
                    latency_id: None,
                    alternate_scroll: false,
                });
            }
        } else {
            if tab.selecting
                && let Some(absolute) = point.and_then(|point| {
                    visible_to_absolute(tab.mirror.snapshot(), tab.scroll_offset, point)
                })
                && let Some(selection) = tab.selection.as_mut()
            {
                selection.head = absolute;
            }
            tab.selecting = false;
            let clicked_link = if let Some(selection) = tab.selection
                && selection.anchor == selection.head
            {
                tab.selection = None;
                (target == pane_id
                    && strict_point.is_some()
                    && event.button == MouseButton::Left
                    && event.modifiers.secondary())
                .then_some(selection.head)
            } else {
                None
            };
            // Web links win over file paths, as they do over mouse reporting.
            if let Some(point) = clicked_link {
                let snapshot = tab.mirror.snapshot();
                if let Some(uri) = web_link_at(snapshot, point) {
                    // An address of this machine opens here, in place of the shell.
                    if !self.open_local_link(pane_id, &uri, window, cx)
                        && let Err(error) = open_web_url(&uri)
                    {
                        self.global_error = Some(format!("Could not open link: {error}"));
                    }
                } else if let Some(location) = file_link_at(snapshot, point) {
                    self.open_terminal_file_link(pane_id, location, window, cx);
                }
            }
        }
        self.save_state();
        cx.notify();
    }

    fn on_terminal_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(point) = self.grid_point(event.position) else {
            return;
        };
        cx.stop_propagation();
        let cell_height = self.typography.cell_height;
        let delta = f64::from(f32::from(event.delta.pixel_delta(px(cell_height)).y))
            / f64::from(cell_height);
        let Some(tab) = self.focused_view_mut() else {
            return;
        };
        let (mouse_mode, alternate_screen, application_cursor) = tab
            .mirror
            .snapshot()
            .map(|snapshot| {
                (
                    snapshot.modes.mouse,
                    snapshot.modes.alternate_screen,
                    snapshot.modes.application_cursor,
                )
            })
            .unwrap_or_default();
        let route =
            input::WheelRoute::for_modes(mouse_mode, alternate_screen, event.modifiers.shift);
        let lines = tab.wheel.take_lines(delta, route);
        if lines == 0 {
            return;
        }
        let count = lines.unsigned_abs();
        match route {
            input::WheelRoute::Mouse => {
                let data = input::encode_mouse_wheel(
                    lines > 0,
                    count,
                    point.col,
                    visible_row(tab.rows, point.row),
                    terminal_modifiers(event.modifiers),
                );
                tab.send(ClientMessage::Input {
                    data,
                    latency_id: None,
                    alternate_scroll: false,
                });
            }
            input::WheelRoute::Alternate => {
                let data = input::encode_alternate_scroll(lines > 0, count, application_cursor);
                tab.send(ClientMessage::Input {
                    data,
                    latency_id: None,
                    alternate_scroll: true,
                });
            }
            input::WheelRoute::History => {
                // Trackpad deltas already arrive frame by frame; whole rows step
                // directly, as they do with reduced motion.
                let snap = event.delta.precise() || workspace::motion::reduced();
                let now = Instant::now();
                let max = tab.max_scroll_offset();
                tab.scroll_offset =
                    tab.history_glide
                        .push(tab.scroll_offset, lines, max, now, snap);
                tab.pending_scroll = None;
                if tab.scroll_offset == 0 {
                    tab.new_lines = 0;
                }
                if !tab.history_glide.moving(tab.scroll_offset, now) {
                    self.save_state();
                } else if !tab.history_glide.ticking {
                    tab.history_glide.ticking = true;
                    let view_id = tab.id;
                    cx.on_next_frame(window, move |this, window, cx| {
                        this.advance_history_glide(view_id, window, cx);
                    });
                }
                cx.notify();
            }
        }
    }

    /// One frame of a pane's history glide: redraws the pane, and once its rows have
    /// settled (or it was scrolled elsewhere) saves where it is scrolled.
    fn advance_history_glide(&mut self, view_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .surface_views
            .iter_mut()
            .find(|view| view.id == view_id)
        else {
            return;
        };
        cx.notify();
        if view
            .history_glide
            .moving(view.scroll_offset, Instant::now())
        {
            cx.on_next_frame(window, move |this, window, cx| {
                this.advance_history_glide(view_id, window, cx);
            });
            return;
        }
        view.history_glide.ticking = false;
        self.save_state();
    }
}

#[derive(Clone, Copy)]
enum ChromeIcon {
    Mark,
    Sidebar,
    Add,
    SplitRight,
    SplitDown,
    PaneZoom,
    PaneRestore,
    PaneActions,
    Minimize,
    Maximize,
    Close,
}

fn chrome_icon(icon: ChromeIcon, tint: Hsla) -> impl IntoElement {
    canvas(
        move |_, _, _| (),
        move |bounds, _, window, _| {
            let x = |value: f32| bounds.left() + px(value);
            let y = |value: f32| bounds.top() + px(value);
            let mut path = PathBuilder::stroke(px(1.25));
            match icon {
                ChromeIcon::Mark => {
                    brand::paint(bounds, tint, window);
                    return;
                }
                ChromeIcon::Sidebar => {
                    path.move_to(point(x(2.5), y(3.0)));
                    path.line_to(point(x(13.5), y(3.0)));
                    path.line_to(point(x(13.5), y(13.0)));
                    path.line_to(point(x(2.5), y(13.0)));
                    path.line_to(point(x(2.5), y(3.0)));
                    path.move_to(point(x(6.0), y(3.0)));
                    path.line_to(point(x(6.0), y(13.0)));
                }
                ChromeIcon::Add => {
                    path.move_to(point(x(3.0), y(8.0)));
                    path.line_to(point(x(13.0), y(8.0)));
                    path.move_to(point(x(8.0), y(3.0)));
                    path.line_to(point(x(8.0), y(13.0)));
                }
                ChromeIcon::SplitRight => {
                    path.move_to(point(x(2.5), y(3.0)));
                    path.line_to(point(x(13.5), y(3.0)));
                    path.line_to(point(x(13.5), y(13.0)));
                    path.line_to(point(x(2.5), y(13.0)));
                    path.line_to(point(x(2.5), y(3.0)));
                    path.move_to(point(x(7.0), y(3.0)));
                    path.line_to(point(x(7.0), y(13.0)));
                    path.move_to(point(x(9.0), y(8.0)));
                    path.line_to(point(x(12.0), y(8.0)));
                    path.move_to(point(x(10.5), y(6.5)));
                    path.line_to(point(x(10.5), y(9.5)));
                }
                ChromeIcon::SplitDown => {
                    path.move_to(point(x(2.5), y(3.0)));
                    path.line_to(point(x(13.5), y(3.0)));
                    path.line_to(point(x(13.5), y(13.0)));
                    path.line_to(point(x(2.5), y(13.0)));
                    path.line_to(point(x(2.5), y(3.0)));
                    path.move_to(point(x(2.5), y(7.0)));
                    path.line_to(point(x(13.5), y(7.0)));
                    path.move_to(point(x(6.5), y(10.0)));
                    path.line_to(point(x(9.5), y(10.0)));
                    path.move_to(point(x(8.0), y(8.5)));
                    path.line_to(point(x(8.0), y(11.5)));
                }
                ChromeIcon::PaneZoom => {
                    path.move_to(point(x(2.5), y(6.0)));
                    path.line_to(point(x(2.5), y(2.5)));
                    path.line_to(point(x(6.0), y(2.5)));
                    path.move_to(point(x(10.0), y(2.5)));
                    path.line_to(point(x(13.5), y(2.5)));
                    path.line_to(point(x(13.5), y(6.0)));
                    path.move_to(point(x(13.5), y(10.0)));
                    path.line_to(point(x(13.5), y(13.5)));
                    path.line_to(point(x(10.0), y(13.5)));
                    path.move_to(point(x(6.0), y(13.5)));
                    path.line_to(point(x(2.5), y(13.5)));
                    path.line_to(point(x(2.5), y(10.0)));
                }
                ChromeIcon::PaneRestore => {
                    path.move_to(point(x(2.5), y(6.0)));
                    path.line_to(point(x(6.0), y(6.0)));
                    path.line_to(point(x(6.0), y(2.5)));
                    path.move_to(point(x(10.0), y(2.5)));
                    path.line_to(point(x(10.0), y(6.0)));
                    path.line_to(point(x(13.5), y(6.0)));
                    path.move_to(point(x(13.5), y(10.0)));
                    path.line_to(point(x(10.0), y(10.0)));
                    path.line_to(point(x(10.0), y(13.5)));
                    path.move_to(point(x(6.0), y(13.5)));
                    path.line_to(point(x(6.0), y(10.0)));
                    path.line_to(point(x(2.5), y(10.0)));
                }
                ChromeIcon::PaneActions => {
                    for x_offset in [4.0, 8.0, 12.0] {
                        path.move_to(point(x(x_offset - 0.5), y(8.0)));
                        path.line_to(point(x(x_offset + 0.5), y(8.0)));
                    }
                }
                ChromeIcon::Minimize => {
                    path.move_to(point(x(3.0), y(11.0)));
                    path.line_to(point(x(13.0), y(11.0)));
                }
                ChromeIcon::Maximize => {
                    path.move_to(point(x(3.5), y(3.5)));
                    path.line_to(point(x(12.5), y(3.5)));
                    path.line_to(point(x(12.5), y(12.5)));
                    path.line_to(point(x(3.5), y(12.5)));
                    path.line_to(point(x(3.5), y(3.5)));
                }
                ChromeIcon::Close => {
                    path.move_to(point(x(3.5), y(3.5)));
                    path.line_to(point(x(12.5), y(12.5)));
                    path.move_to(point(x(12.5), y(3.5)));
                    path.line_to(point(x(3.5), y(12.5)));
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, tint);
            }
        },
    )
    // The glyphs are drawn on a 16 px grid; the brand mark is a mark.
    .size(px(ICON_MARK))
}

fn window_control(
    id: &'static str,
    icon: ChromeIcon,
    area: WindowControlArea,
    destructive: bool,
    colors: ThemeColors,
) -> impl IntoElement {
    div()
        .id(id)
        .h_full()
        .w(px(WINDOW_CONTROLS_WIDTH / 3.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(colors.muted))
        .hover(move |style| {
            style
                .bg(if destructive {
                    color(colors.error)
                } else {
                    color(colors.surface_hover)
                })
                .text_color(color(colors.foreground))
        })
        .window_control_area(area)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| match area {
            WindowControlArea::Min => window.minimize_window(),
            WindowControlArea::Max => toggle_window_maximized(window),
            WindowControlArea::Close => {
                if let Some(view) = window.root::<CompiApp>().flatten() {
                    view.update(cx, |this, cx| this.request_window_close(window, cx));
                }
            }
            WindowControlArea::Drag => {}
        })
        .child(chrome_icon(icon, color(colors.muted)))
}
fn drag_threshold_crossed(origin: Point<Pixels>, current: Point<Pixels>) -> bool {
    let dx = f32::from(current.x - origin.x);
    let dy = f32::from(current.y - origin.y);
    dx * dx + dy * dy >= TAB_DRAG_THRESHOLD * TAB_DRAG_THRESHOLD
}

#[cfg(windows)]
fn start_native_window_move(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(
            Some(hwnd),
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(0),
        );
    }
}

#[cfg(windows)]
fn toggle_window_maximized(window: &Window) {
    if !window.is_maximized() {
        window.zoom_window();
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindowAsync(hwnd, SW_RESTORE);
    }
}

#[cfg(target_os = "macos")]
fn start_native_window_move(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // GPUI 0.2.2's Mac backend does not implement start_window_move.
    // The GPUI-owned NSView supplies the window and current drag event.
    unsafe {
        let view = handle.ns_view.as_ptr() as *mut objc2::runtime::AnyObject;
        let native_window: *mut objc2::runtime::AnyObject = msg_send![view, window];
        let event: *mut objc2::runtime::AnyObject = msg_send![native_window, currentEvent];
        if !event.is_null() {
            let _: () = msg_send![native_window, performWindowDragWithEvent: event];
        }
    }
}

#[cfg(target_os = "macos")]
fn toggle_window_maximized(window: &Window) {
    window.zoom_window();
}

impl Focusable for CompiApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EntityInputHandler for CompiApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let len = self.ime_text.encode_utf16().count();
        let start = range.start.min(len);
        let end = range.end.max(start).min(len);
        adjusted_range.replace(start..end);
        Some(
            self.ime_text
                [utf16_byte_index(&self.ime_text, start)..utf16_byte_index(&self.ime_text, end)]
                .to_owned(),
        )
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.ime_selected_range.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.ime_marked_range.clone()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.ime_marked_range = None;
            cx.notify();
        } else {
            let text = std::mem::take(&mut self.ime_text);
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            self.edit_overlay_text(range, text);
            cx.notify();
            return;
        }
        if self.file_tree.is_some() {
            self.append_tree_text(text);
            cx.notify();
            return;
        }
        self.ime_text.clear();
        self.ime_marked_range = None;
        self.ime_selected_range = 0..0;
        if !text.is_empty()
            && !self.focused_shell_hidden()
            && let Some(tab) = self.focused_view_mut()
        {
            tab.scroll_offset = 0;
            tab.new_lines = 0;
            tab.pending_scroll = None;
            tab.history_glide.jump(0);
            tab.send(ClientMessage::Input {
                data: text.as_bytes().to_vec(),
                latency_id: None,
                alternate_scroll: false,
            });
            let (surface_id, lifetime) = (tab.surface_id.clone(), tab.lifetime.clone());
            self.acknowledge_program_results(&surface_id, &lifetime);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replace = range
            .or_else(|| self.ime_marked_range.clone())
            .unwrap_or_else(|| self.ime_selected_range.clone());
        let len = self.ime_text.encode_utf16().count();
        let replace = replace.start.min(len)..replace.end.max(replace.start).min(len);
        let start = utf16_byte_index(&self.ime_text, replace.start);
        let end = utf16_byte_index(&self.ime_text, replace.end);
        self.ime_text.replace_range(start..end, new_text);
        let inserted_len = new_text.encode_utf16().count();
        self.ime_marked_range = (!new_text.is_empty())
            .then_some(replace.start..replace.start.saturating_add(inserted_len));
        self.ime_selected_range = new_selected_range
            .map(|selected| {
                replace.start.saturating_add(selected.start)
                    ..replace.start.saturating_add(selected.end)
            })
            .unwrap_or_else(|| {
                let end = replace.start.saturating_add(inserted_len);
                end..end
            });
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.overlay.is_some() {
            return Some(Bounds::new(bounds.origin, size(px(2.0), px(24.0))));
        }
        let cursor = self
            .focused_view()
            .and_then(|tab| tab.mirror.snapshot())
            .map(|snapshot| snapshot.cursor)?;
        let typography = &self.typography;
        Some(Bounds::new(
            point(
                bounds.left() + px(f32::from(cursor.col) * typography.cell_width),
                bounds.top() + px(f32::from(cursor.row) * typography.cell_height),
            ),
            size(px(typography.cell_width), px(typography.cell_height)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.ime_selected_range.end)
    }
}
impl Render for CompiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_workspace_window(window, cx)
    }
}

#[derive(Clone)]
struct PaintModel {
    /// Shared with the mirror's cache of the expanded window: frames between screen
    /// updates neither expand nor copy rows.
    visible_rows: Arc<[Row]>,
    base_row: usize,
    /// While a history glide plays, the row below the window, which the rows' shift
    /// up brings into view.
    trailing_row: Option<Row>,
    /// How much of a row the rows are drawn above the pane's top.
    row_shift: f32,
    scrollback_len: usize,
    cursor: CursorState,
    alternate_screen: bool,
    placements: Vec<KittyPlacement>,
    scroll_offset: usize,
    selection: Option<Selection>,
    images: HashMap<u32, Arc<RenderImage>>,
    row_render_cache: Arc<Mutex<RowRenderCache>>,
    typography: Arc<TerminalTypography>,
    theme: Arc<ThemeDefinition>,
    focused: bool,
}

impl PaintModel {
    fn from_tab(
        tab: &SurfaceView,
        typography: Arc<TerminalTypography>,
        theme: Arc<ThemeDefinition>,
        focused: bool,
    ) -> Option<Self> {
        let snapshot = tab.mirror.snapshot()?;
        let (visible_rows, base_row, trailing_row, row_shift) =
            if let Some(pending) = &tab.pending_scroll {
                (pending.rows.clone(), pending.base, None, 0.0)
            } else {
                let position = tab.history_glide.position(
                    tab.scroll_offset,
                    snapshot.scrollback.len(),
                    Instant::now(),
                );
                let (rows_up, row_shift) = drawn_window(position);
                let (rows, base) = tab.mirror.visible_rows(rows_up)?;
                let trailing = (row_shift > 0.0)
                    .then(|| {
                        let index = base + rows.len();
                        snapshot
                            .scrollback
                            .get(index)
                            .map(|row| row.to_row(usize::from(snapshot.cols)))
                            .or_else(|| {
                                snapshot
                                    .cells
                                    .get(index - snapshot.scrollback.len())
                                    .cloned()
                            })
                    })
                    .flatten();
                (rows, base, trailing, row_shift)
            };
        Some(Self {
            visible_rows,
            base_row,
            trailing_row,
            row_shift,
            scrollback_len: snapshot.scrollback.len(),
            cursor: snapshot.cursor,
            alternate_screen: snapshot.modes.alternate_screen,
            placements: if tab.pending_scroll.is_some() {
                Vec::new()
            } else {
                snapshot.placements.clone()
            },
            scroll_offset: tab.scroll_offset,
            selection: tab
                .pending_scroll
                .is_none()
                .then_some(tab.selection)
                .flatten(),
            images: if tab.pending_scroll.is_some() {
                HashMap::new()
            } else {
                tab.image_cache
                    .iter()
                    .map(|(id, (_, image))| (*id, image.clone()))
                    .collect()
            },
            row_render_cache: tab.row_render_cache.clone(),
            typography,
            theme,
            focused: focused && tab.pending_scroll.is_none(),
        })
    }
}

fn paint_terminal(bounds: Bounds<Pixels>, model: &PaintModel, window: &mut Window) {
    let paint_started_at = Instant::now();
    let rows = || model.visible_rows.iter().chain(model.trailing_row.as_ref());
    let row_count = model.visible_rows.len() + usize::from(model.trailing_row.is_some());
    let base = model.base_row;
    let typography = &model.typography;
    // Rows sit on whole device pixels; the pane clips the shifted rows.
    let scale = window.scale_factor();
    let shift = px((model.row_shift * typography.cell_height * scale).round() / scale);
    let grid = Bounds::new(
        point(bounds.left(), bounds.top() - shift),
        size(bounds.size.width, bounds.size.height + shift),
    );
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        paint_images(grid, model, base, false, typography, window);
        for (row_index, row) in rows().enumerate() {
            paint_row_backgrounds(
                grid,
                row_index,
                row,
                typography,
                model.theme.terminal(),
                window,
            );
        }
        if let Some(selection) = model.selection {
            paint_selection(
                grid,
                selection,
                base,
                row_count,
                typography,
                model.theme.terminal(),
                window,
            );
        }
        paint_cursor(grid, model, base, typography, window);
        for (row_index, row) in rows().enumerate() {
            paint_row_text(
                grid,
                row_index,
                row,
                &model.row_render_cache,
                typography,
                model.theme.terminal(),
                window,
            );
        }
        paint_images(grid, model, base, true, typography, window);
    });
    record_paint_metrics(paint_started_at);
}

fn paint_row_backgrounds(
    bounds: Bounds<Pixels>,
    row_index: usize,
    row: &Row,
    typography: &TerminalTypography,
    theme: &TerminalPalette,
    window: &mut Window,
) {
    let mut start = 0;
    while start < row.cells.len() {
        let (end, background) = background_run(&row.cells, start, theme);
        if let Some(background) = background {
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.left() + px(start as f32 * typography.cell_width),
                        bounds.top() + px(row_index as f32 * typography.cell_height),
                    ),
                    size(
                        px((end - start) as f32 * typography.cell_width),
                        px(typography.cell_height),
                    ),
                ),
                background,
            ));
        }
        start = end;
    }
}

#[derive(Clone)]
struct FixedGlyph {
    col: usize,
    x: Pixels,
    font_id: FontId,
    glyph_id: GlyphId,
    is_emoji: bool,
}

#[derive(Clone)]
struct ShapedRun {
    start: usize,
    end: usize,
    color: Hsla,
    underline: bool,
    strikethrough: bool,
    glyphs: Vec<FixedGlyph>,
}

struct CellMapping {
    bytes: Range<usize>,
    col: usize,
}

struct CachedRow {
    source: Row,
    runs: Arc<Vec<ShapedRun>>,
}

#[derive(Default)]
struct RowRenderCache {
    entries: HashMap<u64, CachedRow>,
    insertion_order: VecDeque<u64>,
}

impl RowRenderCache {
    const MAX_ROWS: usize = 512;

    fn get(&self, fingerprint: u64, row: &Row) -> Option<Arc<Vec<ShapedRun>>> {
        self.entries
            .get(&fingerprint)
            .filter(|cached| cached.source == *row)
            .map(|cached| cached.runs.clone())
    }

    fn insert(&mut self, fingerprint: u64, row: Row, runs: Arc<Vec<ShapedRun>>) {
        if !self.entries.contains_key(&fingerprint) {
            while self.entries.len() >= Self::MAX_ROWS {
                let Some(oldest) = self.insertion_order.pop_front() else {
                    break;
                };
                self.entries.remove(&oldest);
            }
            self.insertion_order.push_back(fingerprint);
        }
        self.entries
            .insert(fingerprint, CachedRow { source: row, runs });
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.insertion_order.clear();
    }
}

fn row_fingerprint(row: &Row) -> u64 {
    let mut hasher = DefaultHasher::new();
    row.hash(&mut hasher);
    hasher.finish()
}

fn paint_row_text(
    bounds: Bounds<Pixels>,
    row_index: usize,
    row: &Row,
    cache: &Arc<Mutex<RowRenderCache>>,
    typography: &TerminalTypography,
    theme: &TerminalPalette,
    window: &mut Window,
) {
    let fingerprint = row_fingerprint(row);
    let cached = cache
        .lock()
        .ok()
        .and_then(|cache| cache.get(fingerprint, row));
    let runs = cached.unwrap_or_else(|| {
        let shaped = Arc::new(shape_row(row, typography, theme, window));
        if let Ok(mut cache) = cache.lock() {
            cache.insert(fingerprint, row.clone(), shaped.clone());
        }
        shaped
    });
    let row_top = bounds.top() + px(row_index as f32 * typography.cell_height);
    let baseline = row_top + px(typography.baseline);
    for run in runs.iter() {
        for glyph in &run.glyphs {
            let origin = point(
                bounds.left() + px(glyph.col as f32 * typography.cell_width) + glyph.x,
                baseline,
            );
            let _ = if glyph.is_emoji {
                window.paint_emoji(
                    origin,
                    glyph.font_id,
                    glyph.glyph_id,
                    px(typography.font_size),
                )
            } else {
                window.paint_glyph(
                    origin,
                    glyph.font_id,
                    glyph.glyph_id,
                    px(typography.font_size),
                    run.color,
                )
            };
        }
        let left = bounds.left() + px(run.start as f32 * typography.cell_width);
        let width = px((run.end - run.start) as f32 * typography.cell_width);
        if run.underline {
            window.paint_quad(fill(
                Bounds::new(
                    point(left, row_top + px(typography.cell_height - 1.0)),
                    size(width, px(1.0)),
                ),
                run.color,
            ));
        }
        if run.strikethrough {
            window.paint_quad(fill(
                Bounds::new(
                    point(left, baseline - px((typography.font_size * 0.3).round())),
                    size(width, px(1.0)),
                ),
                run.color,
            ));
        }
    }
}

fn paint_composition(
    bounds: Bounds<Pixels>,
    cursor: CursorState,
    text: SharedString,
    typography: &TerminalTypography,
    theme: &TerminalPalette,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: text.len(),
        font: typography.font.clone(),
        color: color(theme.foreground),
        background_color: None,
        underline: Some(UnderlineStyle {
            color: Some(color(theme.cursor)),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text, px(typography.font_size), &[run], None);
    let cell_top = bounds.top() + px(f32::from(cursor.row) * typography.cell_height);
    let origin = point(
        bounds.left() + px(f32::from(cursor.col) * typography.cell_width),
        cell_top + px(typography.baseline)
            - ((px(typography.cell_height) - line.ascent - line.descent) / 2.0 + line.ascent),
    );
    window.paint_quad(fill(
        Bounds::new(
            point(origin.x, cell_top),
            size(line.width, px(typography.cell_height)),
        ),
        color(theme.background),
    ));
    let _ = line.paint(
        origin,
        px(typography.cell_height),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn shape_row(
    row: &Row,
    typography: &TerminalTypography,
    theme: &TerminalPalette,
    window: &mut Window,
) -> Vec<ShapedRun> {
    let mut shaped = Vec::new();
    let mut start = 0;
    while start < row.cells.len() {
        if row.cells[start].width == 0 {
            start += 1;
            continue;
        }
        let style = &row.cells[start];
        let mut end = start;
        let mut text = String::new();
        let mut cells = Vec::new();
        while end < row.cells.len() {
            let cell = &row.cells[end];
            if cell.width == 0 {
                end += 1;
                continue;
            }
            if end != start && !same_text_style(style, cell) {
                break;
            }
            let byte_start = text.len();
            if cell.attributes.hidden {
                text.push(' ');
            } else {
                text.push_str(&cell.text);
            }
            cells.push(CellMapping {
                bytes: byte_start..text.len(),
                col: end,
            });
            end += usize::from(cell.width.max(1));
        }
        let (foreground, _) = effective_colors(style, theme);
        let color = if style.attributes.dim {
            foreground.opacity(0.58)
        } else {
            foreground
        };
        let mut terminal_font = typography.font.clone();
        terminal_font.weight = if style.attributes.bold {
            FontWeight::BOLD
        } else {
            FontWeight::MEDIUM
        };
        terminal_font.style = if style.attributes.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let run = TextRun {
            len: text.len(),
            font: terminal_font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            SharedString::from(text),
            px(typography.font_size),
            &[run],
            None,
        );
        let mut glyphs = Vec::new();
        for font_run in &line.runs {
            for glyph in &font_run.glyphs {
                let cell_index = cells
                    .partition_point(|cell| cell.bytes.start <= glyph.index)
                    .saturating_sub(1);
                let Some(cell) = cells
                    .get(cell_index)
                    .filter(|cell| cell.bytes.contains(&glyph.index))
                else {
                    continue;
                };
                glyphs.push(FixedGlyph {
                    col: cell.col,
                    x: glyph.position.x - line.x_for_index(cell.bytes.start),
                    font_id: font_run.font_id,
                    glyph_id: glyph.id,
                    is_emoji: glyph.is_emoji,
                });
            }
        }
        shaped.push(ShapedRun {
            start,
            end,
            color,
            underline: style.attributes.underline || style.hyperlink.is_some(),
            strikethrough: style.attributes.strike,
            glyphs,
        });
        start = end;
    }
    shaped
}

fn paint_selection(
    bounds: Bounds<Pixels>,
    selection: Selection,
    base: usize,
    visible_rows: usize,
    typography: &TerminalTypography,
    theme: &TerminalPalette,
    window: &mut Window,
) {
    let (start, end) = selection.ordered();
    for absolute_row in start.row..=end.row {
        if absolute_row < base || absolute_row >= base + visible_rows {
            continue;
        }
        let visible_row = absolute_row - base;
        let first_col = if absolute_row == start.row {
            start.col
        } else {
            0
        };
        let last_col = if absolute_row == end.row {
            end.col.saturating_add(1)
        } else {
            usize::MAX
        };
        let last_col = last_col
            .min(((f32::from(bounds.size.width) / typography.cell_width).floor() as usize).max(1));
        if last_col <= first_col {
            continue;
        }
        window.paint_quad(fill(
            Bounds::new(
                point(
                    bounds.left() + px(first_col as f32 * typography.cell_width),
                    bounds.top() + px(visible_row as f32 * typography.cell_height),
                ),
                size(
                    px((last_col - first_col) as f32 * typography.cell_width),
                    px(typography.cell_height),
                ),
            ),
            color_with_default_opacity(theme.selection, 0.82),
        ));
    }
}

fn paint_cursor(
    bounds: Bounds<Pixels>,
    model: &PaintModel,
    base: usize,
    typography: &TerminalTypography,
    window: &mut Window,
) {
    if !model.focused || !model.cursor.visible || model.scroll_offset != 0 {
        return;
    }
    let absolute_row = model.scrollback_len + usize::from(model.cursor.row);
    if absolute_row < base {
        return;
    }
    let row = absolute_row - base;
    let col = usize::from(model.cursor.col);
    let (x, y) = (
        bounds.left() + px(col as f32 * typography.cell_width),
        bounds.top() + px(row as f32 * typography.cell_height),
    );
    let cursor_bounds = match model.cursor.shape {
        CursorShape::Block => Bounds::new(
            point(x, y),
            size(px(typography.cell_width), px(typography.cell_height)),
        ),
        CursorShape::Underline => Bounds::new(
            point(x, y + px(typography.cell_height - 2.0)),
            size(px(typography.cell_width), px(2.0)),
        ),
        CursorShape::Bar => Bounds::new(point(x, y), size(px(2.0), px(typography.cell_height))),
    };
    window.paint_quad(fill(
        cursor_bounds,
        color_with_default_opacity(model.theme.terminal().cursor, 0.78),
    ));
}

fn paint_images(
    bounds: Bounds<Pixels>,
    model: &PaintModel,
    base: usize,
    foreground: bool,
    typography: &TerminalTypography,
    window: &mut Window,
) {
    let mut placements: Vec<KittyPlacement> = model
        .placements
        .iter()
        .copied()
        .filter(|placement| (placement.z_index > 0) == foreground)
        .collect();
    placements.sort_by_key(|placement| placement.z_index);
    for placement in placements {
        if placement.alternate_screen != model.alternate_screen {
            continue;
        }
        let Some(image) = model.images.get(&placement.image_id).cloned() else {
            continue;
        };
        let absolute_row = i64::from(placement.row)
            + if placement.alternate_screen {
                0
            } else {
                model.scrollback_len as i64
            };
        let visible_row = absolute_row - base as i64;
        let rows = placement.rows.unwrap_or_else(|| {
            ((image.size(0).height.0 as f32 / typography.cell_height).ceil() as u16).max(1)
        });
        let cols = placement.cols.unwrap_or_else(|| {
            ((image.size(0).width.0 as f32 / typography.cell_width).ceil() as u16).max(1)
        });
        if visible_row + i64::from(rows) <= 0
            || visible_row as f32 * typography.cell_height >= f32::from(bounds.size.height)
        {
            continue;
        }
        let image_bounds = Bounds::new(
            point(
                bounds.left() + px(f32::from(placement.col) * typography.cell_width),
                bounds.top() + px(visible_row as f32 * typography.cell_height),
            ),
            size(
                px(f32::from(cols) * typography.cell_width),
                px(f32::from(rows) * typography.cell_height),
            ),
        );
        let _ = window.paint_image(
            image_bounds,
            image_bounds,
            Corners::default(),
            image,
            0,
            false,
        );
    }
}

fn same_text_style(left: &Cell, right: &Cell) -> bool {
    left.foreground == right.foreground
        && left.background == right.background
        && left.attributes == right.attributes
        && left.hyperlink == right.hyperlink
}

fn effective_colors(cell: &Cell, theme: &TerminalPalette) -> (Hsla, Hsla) {
    let foreground = terminal_color(cell.foreground, true, theme);
    let background = terminal_color(cell.background, false, theme);
    if cell.attributes.inverse {
        (background, foreground)
    } else {
        (foreground, background)
    }
}

fn cell_background_fill(cell: &Cell, theme: &TerminalPalette) -> Option<Hsla> {
    // Only the semantic default leaves the pane's desktop-transparent background exposed.
    // Explicit backgrounds and inverse cells paint exact RGB, including translucent ANSI tokens.
    (cell.attributes.inverse || cell.background != Color::Default).then(|| {
        let mut background = effective_colors(cell, theme).1;
        background.a = 1.0;
        background
    })
}

fn background_run(
    cells: &[Cell],
    start: usize,
    palette: &TerminalPalette,
) -> (usize, Option<Hsla>) {
    let background = cell_background_fill(&cells[start], palette);
    let mut end = start + 1;
    while end < cells.len() && cell_background_fill(&cells[end], palette) == background {
        end += 1;
    }
    (end, background)
}
fn diagnostic_warning(config: &[String], typography: &[String]) -> Option<String> {
    let warning = config
        .iter()
        .chain(typography)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    (!warning.is_empty()).then_some(warning)
}

fn terminal_color(value: Color, foreground: bool, theme: &TerminalPalette) -> Hsla {
    match value {
        Color::Default => color(if foreground {
            theme.foreground
        } else {
            theme.background
        }),
        Color::Rgb(red, green, blue) => {
            color((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
        }
        Color::Indexed(index) => color(theme.indexed(index)),
    }
}

fn color(value: u32) -> Hsla {
    let mut color: Hsla = rgb(value & 0x00ff_ffff).into();
    color.a = (255 - (value >> 24)) as f32 / 255.0;
    color
}

fn material_color(value: u32, opacity: f32) -> Hsla {
    let mut color = color(value);
    if opacity >= 1.0 {
        // Disabling window transparency must yield the token's solid RGB, regardless of its alpha.
        color.a = 1.0;
        color
    } else {
        color.opacity(opacity)
    }
}

fn color_with_default_opacity(value: u32, default_opacity: f32) -> Hsla {
    let color = color(value);
    if value >> 24 == 0 {
        color.opacity(default_opacity)
    } else {
        // An explicit Zed alpha supersedes the legacy opacity of opaque bundled tokens.
        color
    }
}

fn ui_text_color(preferred: u32, background: u32) -> u32 {
    ui_text_color_for(preferred, &[background])
}

fn modal_text_color(preferred: u32, colors: &ThemeColors) -> u32 {
    // Material is independent: assess alpha surfaces over the application color baseline.
    let background = colors.background & 0x00ff_ffff;
    let surface = composite_rgb(colors.surface, background);
    ui_text_color_for(
        preferred,
        &[
            background,
            surface,
            composite_rgb(colors.surface_hover, surface),
            composite_rgb(colors.selection, surface),
        ],
    )
}

fn ui_text_color_for(preferred: u32, backgrounds: &[u32]) -> u32 {
    crate::color_math::readable(preferred, backgrounds, 4.5)
}

#[cfg(windows)]
fn active_keypad_key() -> Option<KeypadKey> {
    [
        (VK_NUMPAD0, KeypadKey::Digit(0)),
        (VK_NUMPAD1, KeypadKey::Digit(1)),
        (VK_NUMPAD2, KeypadKey::Digit(2)),
        (VK_NUMPAD3, KeypadKey::Digit(3)),
        (VK_NUMPAD4, KeypadKey::Digit(4)),
        (VK_NUMPAD5, KeypadKey::Digit(5)),
        (VK_NUMPAD6, KeypadKey::Digit(6)),
        (VK_NUMPAD7, KeypadKey::Digit(7)),
        (VK_NUMPAD8, KeypadKey::Digit(8)),
        (VK_NUMPAD9, KeypadKey::Digit(9)),
        (VK_DECIMAL, KeypadKey::Decimal),
        (VK_DIVIDE, KeypadKey::Divide),
        (VK_MULTIPLY, KeypadKey::Multiply),
        (VK_SUBTRACT, KeypadKey::Subtract),
        (VK_ADD, KeypadKey::Add),
    ]
    .into_iter()
    .find_map(|(virtual_key, keypad)| {
        (unsafe { GetKeyState(virtual_key.0 as i32) } < 0).then_some(keypad)
    })
}

#[cfg(target_os = "macos")]
fn active_keypad_key() -> Option<KeypadKey> {
    // GPUI normalizes keypad digits to text, so recover the physical key
    // only when the terminal has enabled application-keypad mode.
    let key_code: u16 = unsafe {
        let application: *mut objc2::runtime::AnyObject =
            msg_send![class!(NSApplication), sharedApplication];
        let event: *mut objc2::runtime::AnyObject = msg_send![application, currentEvent];
        if event.is_null() {
            return None;
        }
        let event_type: usize = msg_send![event, type];
        if event_type != 10 {
            return None;
        }
        msg_send![event, keyCode]
    };
    match key_code {
        82 => Some(KeypadKey::Digit(0)),
        83 => Some(KeypadKey::Digit(1)),
        84 => Some(KeypadKey::Digit(2)),
        85 => Some(KeypadKey::Digit(3)),
        86 => Some(KeypadKey::Digit(4)),
        87 => Some(KeypadKey::Digit(5)),
        88 => Some(KeypadKey::Digit(6)),
        89 => Some(KeypadKey::Digit(7)),
        91 => Some(KeypadKey::Digit(8)),
        92 => Some(KeypadKey::Digit(9)),
        65 => Some(KeypadKey::Decimal),
        75 => Some(KeypadKey::Divide),
        67 => Some(KeypadKey::Multiply),
        78 => Some(KeypadKey::Subtract),
        69 => Some(KeypadKey::Add),
        _ => None,
    }
}

fn terminal_key(keystroke: &Keystroke) -> Key<'_> {
    Key {
        key: keystroke.key.as_str(),
        key_char: keystroke.key_char.as_deref(),
        modifiers: terminal_modifiers(keystroke.modifiers),
    }
}

fn terminal_modifiers(modifiers: gpui::Modifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.shift,
        alt: modifiers.alt,
        control: modifiers.control,
    }
}

fn terminal_button(button: MouseButton) -> input::MouseButton {
    match button {
        MouseButton::Left => input::MouseButton::Left,
        MouseButton::Middle => input::MouseButton::Middle,
        MouseButton::Right => input::MouseButton::Right,
        MouseButton::Navigate(_) => input::MouseButton::Unsupported,
    }
}

fn open_web_url(uri: &str) -> Result<(), String> {
    #[cfg(windows)]
    let result = std::process::Command::new("rundll32.exe")
        .arg("url.dll,FileProtocolHandler")
        .arg(uri)
        .spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(uri).spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

fn decode_kitty_image(image: &KittyImage) -> Result<Arc<RenderImage>, String> {
    const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
    let decoded_size = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|bytes| *bytes <= MAX_IMAGE_BYTES)
        .ok_or("Image dimensions exceed the 64 MiB decoded image limit")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut buffer = match image.format {
        32 => RgbaImage::from_raw(image.width, image.height, bytes)
            .ok_or("RGBA payload length does not match dimensions")?,
        24 => {
            let expected = decoded_size / 4 * 3;
            if bytes.len() != expected {
                return Err("RGB payload length does not match dimensions".into());
            }
            let mut rgba = Vec::with_capacity(decoded_size);
            for pixel in bytes.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            RgbaImage::from_raw(image.width, image.height, rgba)
                .ok_or("Could not create RGB image")?
        }
        100 => {
            let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes.as_slice()))
                .with_guessed_format()
                .map_err(|error| error.to_string())?
                .into_dimensions()
                .map_err(|error| error.to_string())?;
            if u64::from(width) * u64::from(height) * 4 > MAX_IMAGE_BYTES as u64 {
                return Err("PNG dimensions exceed the 64 MiB decoded image limit".into());
            }
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|error| error.to_string())?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            reader.limits(limits);
            reader
                .decode()
                .map_err(|error| error.to_string())?
                .into_rgba8()
        }
        format => return Err(format!("Unsupported Kitty image format {format}")),
    };
    let raw: &mut [u8] = buffer.as_mut();
    for pixel in raw.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(smallvec![ImageFrame::new(
        buffer
    )])))
}
struct WorkerLifecycle {
    stop: Arc<AtomicBool>,
    previous_closed: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    update_quiesced: Arc<AtomicBool>,
    connection_guard: Arc<Mutex<()>>,
    lifetime: compi_protocol::ProcessLifetimeId,
    diagnostic_started_at: Option<Instant>,
}

fn spawn_tab_worker(
    tab_id: u64,
    surface_id: SurfaceId,
    cols: i16,
    rows: i16,
    sender: UiEventSender,
    connection_target: ConnectionTarget,
    lifecycle: WorkerLifecycle,
) {
    let WorkerLifecycle {
        stop,
        previous_closed,
        closed,
        update_quiesced,
        connection_guard,
        lifetime,
        diagnostic_started_at,
    } = lifecycle;
    thread::spawn(move || {
        while !previous_closed.load(Ordering::Acquire) {
            if stop.load(Ordering::Acquire) {
                closed.store(true, Ordering::Release);
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        if stop.load(Ordering::Acquire) {
            closed.store(true, Ordering::Release);
            return;
        }
        let connection = {
            let _guard = match connection_guard.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            if update_quiesced.load(Ordering::Acquire) {
                closed.store(true, Ordering::Release);
                return;
            }
            connection_target.connect()
        };
        if let Some(started_at) = diagnostic_started_at {
            perf::log_surface_startup_stage(
                &surface_id,
                &lifetime,
                if connection.is_ok() {
                    "client_connected"
                } else {
                    "client_connect_failed"
                },
                started_at.elapsed(),
            );
        }
        let result = run_tab_connection(
            tab_id,
            &surface_id,
            (cols, rows),
            stop.clone(),
            &sender,
            connection,
            diagnostic_started_at.map(|started| (started, &lifetime)),
        );
        closed.store(true, Ordering::Release);
        if stop.load(Ordering::Acquire) {
            return;
        }
        let error = result
            .err()
            .map(|error| PaneError::from_error(error.as_ref()))
            .unwrap_or_else(|| PaneError {
                code: None,
                message: "Daemon connection closed".into(),
            });
        let _ = sender.send(UiEvent::TabDisconnected { tab_id, error });
    });
}

fn run_tab_connection(
    tab_id: u64,
    surface_id: &SurfaceId,
    size: (i16, i16),
    stop: Arc<AtomicBool>,
    sender: &UiEventSender,
    connection: crate::Result<DaemonClient>,
    startup: Option<(Instant, &compi_protocol::ProcessLifetimeId)>,
) -> crate::Result<()> {
    let mut client = connection?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let workspace = client.workspace()?;
        let Some(surface) = workspace.surface(surface_id).cloned() else {
            stop.store(true, Ordering::Release);
            let _ = sender.send(UiEvent::TabControl {
                tab_id,
                message: ServerMessage::Error {
                    code: compi_protocol::ErrorCode::SurfaceNotFound,
                    message: "surface no longer exists".into(),
                    current_revision: Some(workspace.revision),
                },
            });
            return Ok(());
        };
        if matches!(surface.status, SurfaceStatus::Lost | SurfaceStatus::Failed) {
            stop.store(true, Ordering::Release);
            let _ = sender.send(UiEvent::TabControl {
                tab_id,
                message: ServerMessage::Error {
                    code: compi_protocol::ErrorCode::SurfaceUnavailable,
                    message: surface.error.unwrap_or_else(|| {
                        format!("surface is {:?}", surface.status).to_lowercase()
                    }),
                    current_revision: Some(workspace.revision),
                },
            });
            return Ok(());
        }
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        match client.attach_surface(&surface, size.0, size.1) {
            Ok(()) => break,
            Err(error)
                if surface.status == SurfaceStatus::Starting
                    && Instant::now() < deadline
                    && error
                        .downcast_ref::<compi_protocol::DaemonError>()
                        .is_some_and(|error| {
                            matches!(
                                error.code,
                                compi_protocol::ErrorCode::SurfaceNotFound
                                    | compi_protocol::ErrorCode::SurfaceUnavailable
                            )
                        }) =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
    if let Some((started_at, lifetime)) = startup {
        perf::log_surface_startup_stage(
            surface_id,
            lifetime,
            "client_attached",
            started_at.elapsed(),
        );
    }
    while let Some(message) = client.take_pending_screen() {
        let _ = sender.send(UiEvent::TabScreen { tab_id, message });
    }
    let (connection, next_request_id, pending, target, workspace) = client.into_parts();
    for message in pending {
        let _ = sender.send(UiEvent::TabScreen { tab_id, message });
    }
    let target = target.ok_or("terminal attachment target was not established")?;
    let (command_tx, command_rx) = mpsc::channel();
    let transport = TabTransport {
        commands: command_tx,
        stop: stop.clone(),
    };
    if !sender.send(UiEvent::TabConnected { tab_id, transport }) {
        return Err("UI closed while attaching terminal".into());
    }
    let mut reader =
        DaemonClient::from_attached_parts(connection, next_request_id, target, workspace);
    let mut idle = IdleWait::default();
    let mut received = None;
    loop {
        if stop.load(Ordering::Acquire) {
            // A successor waits for this worker, so acknowledge release before
            // allowing another connection to request this surface's controller.
            let _ = reader.request(ClientMessage::Detach)?;
            return Ok(());
        }
        loop {
            let next = match received.take() {
                Some(message) => Ok(message),
                None => command_rx.try_recv(),
            };
            match next {
                Ok(message) => {
                    let latency_id = match &message {
                        ClientMessage::Input { latency_id, .. } => *latency_id,
                        _ => None,
                    };
                    reader.send(message)?;
                    if let Some(latency_id) = latency_id {
                        perf::log_input_latency_stage(latency_id, "client_sent", None);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        match reader.poll_event()? {
            Some(ServerEvent::Screen(message)) => {
                idle.reset();
                if !sender.send(UiEvent::TabScreen { tab_id, message }) {
                    return Ok(());
                }
            }
            Some(ServerEvent::Control { message, .. }) => {
                idle.reset();
                let detached = matches!(&message, ServerMessage::Detached { .. });
                if !sender.send(UiEvent::TabControl { tab_id, message }) {
                    return Ok(());
                }
                if detached && stop.load(Ordering::Acquire) {
                    return Ok(());
                }
            }
            // Input wakes the wait at once; output is checked again after it.
            None => match command_rx.recv_timeout(idle.next()) {
                Ok(message) => {
                    idle.reset();
                    received = Some(message);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
        }
    }
}

/// How long a terminal worker waits for input before looking for output again: 2 ms
/// while the terminal is busy, doubling to 16 ms as it stays quiet, so an idle terminal
/// wakes about 60 times a second instead of 500.
#[derive(Debug)]
struct IdleWait(Duration);

impl IdleWait {
    const BUSY: Duration = Duration::from_millis(2);
    const QUIET: Duration = Duration::from_millis(16);

    fn next(&mut self) -> Duration {
        let wait = self.0;
        self.0 = (wait * 2).min(Self::QUIET);
        wait
    }

    fn reset(&mut self) {
        self.0 = Self::BUSY;
    }
}

impl Default for IdleWait {
    fn default() -> Self {
        Self(Self::BUSY)
    }
}
fn snapshot_contains_marker(snapshot: Option<&ScreenSnapshot>, marker: &str) -> bool {
    snapshot.is_some_and(|snapshot| {
        snapshot
            .scrollback
            .iter()
            .any(|row| row.text.contains(marker))
            || snapshot.cells.iter().any(|row| {
                row.cells
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains(marker)
            })
    })
}

fn log_startup_metric(name: &str, elapsed: Duration) {
    perf::log_startup_metric(name, elapsed);
}

#[derive(Clone, Debug, Default)]
struct RenderPerformance {
    updates_per_second: f32,
    frame_p50_us: u64,
    frame_p95_us: u64,
    paint_p50_us: u64,
    paint_p95_us: u64,
}

struct PaintMetrics {
    last_frame: Option<Instant>,
    frame_intervals_us: VecDeque<u64>,
    paint_times_us: VecDeque<u64>,
    recent_frames: VecDeque<Instant>,
    frames_since_log: usize,
    paints_since_log: usize,
}

impl Default for PaintMetrics {
    fn default() -> Self {
        Self {
            last_frame: None,
            frame_intervals_us: VecDeque::with_capacity(240),
            paint_times_us: VecDeque::with_capacity(240),
            recent_frames: VecDeque::with_capacity(240),
            frames_since_log: 0,
            paints_since_log: 0,
        }
    }
}

static PERFORMANCE_METRICS: LazyLock<Mutex<PaintMetrics>> =
    LazyLock::new(|| Mutex::new(PaintMetrics::default()));

fn push_bounded<T>(values: &mut VecDeque<T>, value: T, limit: usize) {
    if values.len() == limit {
        values.pop_front();
    }
    values.push_back(value);
}

fn record_frame_metrics() {
    let finished_at = Instant::now();
    let Ok(mut metrics) = PERFORMANCE_METRICS.lock() else {
        return;
    };
    if let Some(last_frame) = metrics.last_frame {
        let interval = finished_at.saturating_duration_since(last_frame);
        if interval <= Duration::from_millis(100) {
            push_bounded(
                &mut metrics.frame_intervals_us,
                interval.as_micros() as u64,
                240,
            );
        }
    }
    metrics.last_frame = Some(finished_at);
    push_bounded(&mut metrics.recent_frames, finished_at, 240);
    while metrics
        .recent_frames
        .front()
        .is_some_and(|frame| finished_at.saturating_duration_since(*frame) > Duration::from_secs(1))
    {
        metrics.recent_frames.pop_front();
    }
    metrics.frames_since_log = metrics.frames_since_log.saturating_add(1);
}

fn record_paint_metrics(started_at: Instant) {
    let finished_at = Instant::now();
    let Ok(mut metrics) = PERFORMANCE_METRICS.lock() else {
        return;
    };
    push_bounded(
        &mut metrics.paint_times_us,
        finished_at
            .saturating_duration_since(started_at)
            .as_micros() as u64,
        240,
    );
    metrics.paints_since_log = metrics.paints_since_log.saturating_add(1);
    if !perf::enabled() || metrics.frames_since_log < 120 || metrics.paints_since_log < 240 {
        return;
    }
    let snapshot = render_performance_from(&metrics);
    #[cfg(windows)]
    {
        let process = perf::process_metrics();
        log_performance_sample(
            snapshot.frame_p50_us,
            snapshot.frame_p95_us,
            snapshot.paint_p50_us,
            snapshot.paint_p95_us,
            process.private_bytes.unwrap_or_default() as usize,
            process.handles.unwrap_or_default() as u32,
        );
    }
    #[cfg(target_os = "macos")]
    log_performance_sample(
        snapshot.frame_p50_us,
        snapshot.frame_p95_us,
        snapshot.paint_p50_us,
        snapshot.paint_p95_us,
    );
    metrics.frames_since_log = 0;
    metrics.paints_since_log = 0;
}

fn render_performance_snapshot() -> RenderPerformance {
    let Ok(metrics) = PERFORMANCE_METRICS.lock() else {
        return RenderPerformance::default();
    };
    render_performance_from(&metrics)
}

fn render_performance_from(metrics: &PaintMetrics) -> RenderPerformance {
    let mut frames: Vec<_> = metrics.frame_intervals_us.iter().copied().collect();
    let mut paints: Vec<_> = metrics.paint_times_us.iter().copied().collect();
    frames.sort_unstable();
    paints.sort_unstable();
    let now = Instant::now();
    RenderPerformance {
        updates_per_second: metrics
            .recent_frames
            .iter()
            .filter(|frame| now.saturating_duration_since(**frame) <= Duration::from_secs(1))
            .count() as f32,
        frame_p50_us: percentile_or_zero(&frames, 50),
        frame_p95_us: percentile_or_zero(&frames, 95),
        paint_p50_us: percentile_or_zero(&paints, 50),
        paint_p95_us: percentile_or_zero(&paints, 95),
    }
}

fn percentile_or_zero(sorted: &[u64], percentile: usize) -> u64 {
    sorted
        .get((sorted.len().saturating_sub(1) * percentile) / 100)
        .copied()
        .unwrap_or_default()
}

fn log_performance_sample(
    frame_p50_us: u64,
    frame_p95_us: u64,
    paint_p50_us: u64,
    paint_p95_us: u64,
    #[cfg(windows)] private_bytes: usize,
    #[cfg(windows)] handles: u32,
) {
    let Ok(directory) = compi_protocol::paths::data_dir() else {
        return;
    };
    if fs::create_dir_all(&directory).is_err() {
        return;
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("client-perf.log"))
    {
        #[cfg(windows)]
        let _ = writeln!(
            file,
            "frame_p50_us={frame_p50_us} frame_p95_us={frame_p95_us} \
             paint_p50_us={paint_p50_us} paint_p95_us={paint_p95_us} \
             private_bytes={private_bytes} handles={handles}"
        );
        #[cfg(target_os = "macos")]
        let _ = writeln!(
            file,
            "frame_p50_us={frame_p50_us} frame_p95_us={frame_p95_us} \
             paint_p50_us={paint_p50_us} paint_p95_us={paint_p95_us}"
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn idle_terminal_waits_longer_until_activity() {
        let mut idle = super::IdleWait::default();
        let waits: Vec<_> = (0..5).map(|_| idle.next().as_millis()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 16]);
        idle.reset();
        assert_eq!(idle.next().as_millis(), 2);
    }

    use super::*;
    use crate::color_math::contrast_ratio;
    use crate::theme::ThemePreset;
    #[test]
    fn starts_tab_drag_only_after_crossing_threshold() {
        let origin = point(px(10.0), px(10.0));

        assert!(!drag_threshold_crossed(origin, point(px(12.0), px(12.0))));
        assert!(drag_threshold_crossed(origin, point(px(14.0), px(10.0))));
    }

    #[test]
    fn matching_explicit_background_is_opaque_and_not_grouped_with_default() {
        let palette = ThemePreset::DarkGlass.terminal();
        let value = palette.background;
        let explicit = Cell {
            background: Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8),
            ..Cell::default()
        };
        let mut inverse = Cell::default();
        inverse.attributes.inverse = true;
        let cells = [
            Cell::default(),
            explicit.clone(),
            explicit,
            Cell::default(),
            inverse,
        ];
        assert_eq!(background_run(&cells, 0, palette), (1, None));
        assert_eq!(background_run(&cells, 1, palette), (3, Some(color(value))));
        assert_eq!(background_run(&cells, 3, palette), (4, None));
        assert_eq!(
            background_run(&cells, 4, palette),
            (5, Some(color(palette.foreground)))
        );
    }

    #[test]
    fn inverse_explicit_foreground_matching_default_background_stays_opaque() {
        let palette = ThemePreset::DarkGlass.terminal();
        let value = palette.background;
        let mut cell = Cell {
            foreground: Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8),
            ..Cell::default()
        };
        cell.attributes.inverse = true;
        assert_eq!(cell_background_fill(&cell, palette), Some(color(value)));
    }

    #[test]
    fn packed_theme_alpha_and_material_opacity_compose_without_changing_rgb() {
        let opaque = color(0x123456);
        let translucent = color(0x80123456);
        assert_eq!(
            translucent,
            Hsla {
                a: 127.0 / 255.0,
                ..opaque
            }
        );
        assert_eq!(color(0xff123456), Hsla { a: 0.0, ..opaque });
        assert_eq!(translucent.opacity(0.6).a, (127.0 / 255.0) * 0.6);
        assert_eq!(
            color_with_default_opacity(0x123456, 0.82),
            opaque.opacity(0.82)
        );
        assert_eq!(color_with_default_opacity(0x80123456, 0.82), translucent);
        assert_eq!(color_with_default_opacity(0xff123456, 0.82).a, 0.0);
    }

    #[test]
    fn material_background_respects_disabled_transparency_and_theme_alpha_when_enabled() {
        assert_eq!(material_color(0xff123456, 1.0), color(0x123456));
        assert_eq!(material_color(0x80123456, 1.0), color(0x123456));
        assert_eq!(
            material_color(0x80123456, 0.6),
            color(0x80123456).opacity(0.6)
        );
        assert_eq!(material_color(0xff123456, 0.6).a, 0.0);
        assert_eq!(material_color(0x123456, 0.6), color(0x123456).opacity(0.6));
    }

    #[test]
    fn translucent_terminal_tokens_never_make_explicit_or_inverse_backgrounds_transparent() {
        let mut palette = *ThemePreset::DarkGlass.terminal();
        palette.background = 0xff123456;
        palette.foreground = 0x80abcdef;
        palette.ansi[0] = 0xc0123456;
        assert_eq!(cell_background_fill(&Cell::default(), &palette), None);
        assert_eq!(
            effective_colors(&Cell::default(), &palette).0,
            color(palette.foreground)
        );
        for (background, expected) in [
            (Color::Indexed(0), 0x123456),
            (Color::Indexed(16), 0x000000),
            (Color::Indexed(21), 0x0000ff),
            (Color::Indexed(232), 0x080808),
            (Color::Rgb(0x12, 0x34, 0x56), 0x123456),
        ] {
            let cell = Cell {
                background,
                ..Cell::default()
            };
            assert_eq!(cell_background_fill(&cell, &palette), Some(color(expected)));
        }
        for (foreground, expected) in [
            (Color::Default, 0xabcdef),
            (Color::Indexed(0), 0x123456),
            (Color::Indexed(21), 0x0000ff),
            (Color::Rgb(0x12, 0x34, 0x56), 0x123456),
        ] {
            let mut cell = Cell {
                foreground,
                ..Cell::default()
            };
            cell.attributes.inverse = true;
            assert_eq!(cell_background_fill(&cell, &palette), Some(color(expected)));
        }
        let explicit = Cell {
            background: Color::Indexed(0),
            ..Cell::default()
        };
        let cells = [Cell::default(), explicit.clone(), explicit];
        assert_eq!(background_run(&cells, 0, &palette), (1, None));
        assert_eq!(
            background_run(&cells, 1, &palette),
            (3, Some(color(0x123456)))
        );
    }

    #[test]
    fn modal_alpha_surfaces_keep_readable_text_over_the_solid_color_baseline() {
        let mut colors = *ThemePreset::CompiNeutral.colors();
        colors.background = 0xff123456;
        colors.surface = 0x80456789;
        let adjusted = modal_text_color(0xffffff, &colors);
        for background in [0x123456, composite_rgb(colors.surface, 0x123456)] {
            assert!(contrast_ratio(adjusted, background) >= 4.5);
        }
    }

    #[test]
    fn modal_text_meets_wcag_aa_across_every_theme() {
        for theme in ThemePreset::ALL {
            let colors = theme.colors();
            for preferred in [colors.foreground, colors.muted, colors.error] {
                let adjusted = modal_text_color(preferred, colors);
                assert!(
                    contrast_ratio(adjusted, colors.surface) >= 4.5,
                    "{} surface contrast",
                    theme.id()
                );
                assert!(
                    contrast_ratio(adjusted, colors.surface_hover) >= 4.5,
                    "{} hover contrast",
                    theme.id()
                );
                assert!(
                    contrast_ratio(adjusted, colors.background) >= 4.5,
                    "{} background contrast",
                    theme.id()
                );
                assert!(
                    contrast_ratio(adjusted, colors.selection) >= 4.5,
                    "{} selection contrast",
                    theme.id()
                );
            }
            let accent_text = ui_text_color(colors.background, colors.accent);
            assert!(
                contrast_ratio(accent_text, colors.accent) >= 4.5,
                "{} accent contrast",
                theme.id()
            );
        }
    }

    #[test]
    fn hyperlink_activation_uses_platform_modifier_and_overrides_tui_mouse_reporting() {
        let modifiers = gpui::Modifiers::secondary_key();
        assert!(CompiApp::activates_hyperlink(
            MouseButton::Left,
            modifiers,
            true
        ));
        assert!(!CompiApp::terminal_owns_mouse(
            MouseMode::AnyMotion,
            modifiers,
            true
        ));
        assert!(CompiApp::terminal_owns_mouse(
            MouseMode::AnyMotion,
            modifiers,
            false
        ));
        assert!(!CompiApp::activates_hyperlink(
            MouseButton::Right,
            modifiers,
            true
        ));
    }

    #[test]
    fn decodes_raw_kitty_rgba_for_gpui() {
        let image = KittyImage {
            id: 1,
            format: 32,
            width: 1,
            height: 1,
            data: base64::engine::general_purpose::STANDARD
                .encode([1, 2, 3, 4])
                .into(),
        };
        let decoded = decode_kitty_image(&image).unwrap();
        assert_eq!(decoded.as_bytes(0), Some([3, 2, 1, 4].as_slice()));
    }

    fn after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn history_notch_glides_its_whole_rows_and_rests_on_the_row() {
        let start = Instant::now();
        let mut glide = HistoryGlide::default();
        let offset = glide.push(10, 3, 100, start, false);
        assert_eq!(offset, 13);
        assert_eq!(glide.position(offset, 100, start), 10.0);
        let midway = glide.position(offset, 100, after(start, 50));
        assert!(10.0 < midway && midway < 13.0, "{midway}");
        assert!(glide.moving(offset, after(start, 50)));
        let end = start + wheel_glide();
        assert_eq!(glide.position(offset, 100, end), 13.0);
        assert!(!glide.moving(offset, end));
        assert_eq!(drawn_window(glide.position(offset, 100, end)), (13, 0.0));

        let offset = glide.push(offset, -3, 100, end, false);
        assert_eq!(offset, 10);
        assert_eq!(glide.position(offset, 100, end + wheel_glide()), 10.0);
    }

    #[test]
    fn history_notches_add_up_and_ease_on_from_where_they_are_drawn() {
        let start = Instant::now();
        let mut glide = HistoryGlide::default();
        let offset = glide.push(10, 3, 100, start, false);
        let now = after(start, 40);
        let drawn = glide.position(offset, 100, now);
        let offset = glide.push(offset, 3, 100, now, false);
        assert_eq!(offset, 16);
        assert!((glide.position(offset, 100, now) - drawn).abs() < 1e-4);
        assert_eq!(glide.position(offset, 100, now + wheel_glide()), 16.0);

        let now = after(start, 80);
        let drawn = glide.position(offset, 100, now);
        let offset = glide.push(offset, -3, 100, now, false);
        assert_eq!(offset, 13);
        assert!((glide.position(offset, 100, now) - drawn).abs() < 1e-4);
        assert_eq!(glide.position(offset, 100, now + wheel_glide()), 13.0);
    }

    #[test]
    fn history_glide_stays_within_the_history() {
        let start = Instant::now();
        let mut glide = HistoryGlide::default();
        let offset = glide.push(98, 5, 100, start, false);
        assert_eq!(offset, 100);
        for millis in [0, 30, 60, 90, 120, 150] {
            let drawn = glide.position(offset, 100, after(start, millis));
            assert!((98.0..=100.0).contains(&drawn), "{drawn}");
        }
        let end = start + wheel_glide();
        assert_eq!(glide.push(offset, 3, 100, end, false), 100);
        assert!(!glide.moving(100, end));

        let offset = glide.push(2, -5, 100, end, false);
        assert_eq!(offset, 0);
        let drawn = glide.position(offset, 100, after(start, 200));
        assert!((0.0..=2.0).contains(&drawn), "{drawn}");
        assert_eq!(glide.position(offset, 100, end + wheel_glide()), 0.0);
    }

    #[test]
    fn snapped_history_steps_whole_rows_at_once() {
        let start = Instant::now();
        let mut glide = HistoryGlide::default();
        let offset = glide.push(10, 3, 100, start, true);
        assert_eq!(offset, 13);
        assert_eq!(glide.position(offset, 100, start), 13.0);
        assert!(!glide.moving(offset, start));

        // Mid-glide, a snapped step counts from the row drawn nearest.
        let offset = glide.push(offset, 3, 100, start, false);
        let now = after(start, 30);
        let drawn = glide.position(offset, 100, now);
        let offset = glide.push(offset, 1, 100, now, true);
        assert_eq!(offset, drawn.round() as usize + 1);
        assert_eq!(glide.position(offset, 100, now), offset as f32);
    }

    #[test]
    fn stopped_or_scrolled_elsewhere_history_rests_on_a_row() {
        let start = Instant::now();
        let mut glide = HistoryGlide::default();
        let offset = glide.push(10, 3, 100, start, false);
        let now = after(start, 30);
        let drawn = glide.position(offset, 100, now);
        let stopped = glide.stop(offset, 100, now);
        assert_eq!(stopped, drawn.round() as usize);
        assert_eq!(glide.position(stopped, 100, now), stopped as f32);
        assert!(!glide.moving(stopped, now));

        let offset = glide.push(stopped, 3, 100, now, false);
        // Output moved the pane's scroll offset under the glide: drawn where it is.
        assert_eq!(glide.position(offset + 2, 100, now), (offset + 2) as f32);
        assert!(!glide.moving(offset + 2, now));
    }

    #[test]
    fn drawn_history_window_shows_whole_rows_shifted_up() {
        assert_eq!(drawn_window(0.0), (0, 0.0));
        assert_eq!(drawn_window(12.25), (13, 0.75));
    }
}
