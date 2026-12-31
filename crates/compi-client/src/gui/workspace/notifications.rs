//! Notifications: a terminal's program reporting (OSC 7501), or a chat reporting, that
//! it needs the user (`blocked`: a permission, a question or a sign-in) or that its work
//! is done tells the user, in Compi (a toast at the bottom right of the window showing
//! the pane) or from the system, and a click goes to its pane.
//!
//! Only transitions count: a record entering `blocked` or `done` in a status change.
//! The snapshot a window's watching connection starts with (and restarts with after a
//! reconnect) sets the baseline and is never announced. Records of another process of
//! the same terminal are not the baseline of a new one. Every window watches every
//! terminal, so one window per connection target, the oldest open, announces: the
//! others stay silent. Nothing here acknowledges status; a toast's × only hides it.
//!
//! The pane the user is using stays silent: the focused pane of the active Compi
//! window, until `focused_pane_after` seconds pass without a key press, click or
//! scroll in that window (0: it stays silent while focused).
//!
//! A system notification carries its own sound; a toast shown only in Compi plays it
//! through the same system quiet checks.

use super::settings::{RowCx, SettingsAction, row_description};
use super::*;
use crate::config::{NotificationDelivery, NotificationSettings, NotificationSound};
use crate::gui::controls::IconName;
use crate::gui::open_with;
use crate::gui::os_notifications::{self, OsNotice, OsStatus, OsSubmit, SoundPlayed};
use crate::notification_sounds::{self, ImportedSound};
use crate::program_status::{display_text, inherited_app};
use compi_protocol::PaneSide;
use compi_protocol::program_status::{
    BlockedKind, ChatProgramStatus, ProgramState, ProgramStatusRecord, SurfaceProgramStatus,
};
use gpui::WindowId;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(super) fn toast_surface(colors: &ThemeColors) -> Div {
    div()
        .relative()
        .flex()
        .rounded(ui_rems(RADIUS_CARD))
        .border_1()
        .border_color(color(colors.line()))
        .bg(color(colors.raised()))
        .shadow(controls::overlay_shadow(colors.is_dark()))
        .text_color(color(colors.foreground))
}

pub(super) fn toast_motion(card: Stateful<Div>, frame: motion::RevealFrame) -> AnyElement {
    card.left(px(14.0 * (1.0 - frame.progress)))
        .opacity(frame.progress)
        .into_any_element()
}

pub(super) fn toast_close() -> Div {
    div()
        .relative()
        .flex_none()
        .size(ui_rems(HEIGHT_INLINE))
        .flex()
        .items_center()
        .justify_center()
}

/// How long a toast stays; what still needs the user stays on its tab and pane glyphs.
const TOAST_LIFETIME: Duration = Duration::from_secs(6);
/// The most toasts a window shows at once; older ones go first.
const MAX_TOASTS: usize = 3;
/// Longest reported message a notification repeats.
const MAX_DETAIL_CHARS: usize = 140;
/// How long the system's answer about notifications is reused.
const OS_STATUS_TTL: Duration = Duration::from_secs(3);
/// The waits Settings offers for Focused pane, in seconds; 0 is Never.
const FOCUSED_PANE_CHOICES: [u32; 6] = [0, 15, 30, 60, 120, 300];
/// What Settings and test results call the system that shows notifications.
pub(super) const SYSTEM_NAME: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS"
} else {
    "The system"
};
/// The system whose sounds a shared configuration may name that this one can't play.
const OTHER_SYSTEM_NAME: &str = if cfg!(target_os = "macos") {
    "Windows"
} else {
    "macOS"
};

/// What a notification is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gui) enum NoticeKind {
    Attention,
    Finished,
    Test,
    /// A note from Compi itself, such as the OneDrive one: shown only in Compi, until
    /// closed.
    Note,
    /// Compi saved a file, such as an exported thread: shown only in Compi; a click
    /// shows the file in the system's file manager.
    Saved,
}

/// What a notification opens: a terminal, or the pane holding a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::gui) enum NoticeTarget {
    Surface(SurfaceId),
    Chat(String),
}

/// One notification: what it says and what it opens.
#[derive(Clone, Debug)]
pub(in crate::gui) struct Notice {
    kind: NoticeKind,
    /// None for a test, a note or a saved file.
    target: Option<NoticeTarget>,
    title: String,
    /// The program's message, bounded; may be empty.
    message: String,
    /// The tab and pane it comes from.
    place: String,
    /// The file a saved notice shows in the system's file manager.
    file: Option<PathBuf>,
}

struct Toast {
    id: u64,
    notice: Notice,
    shown: Instant,
    /// Dismissed or expired: it fades out and its room closes, then it goes.
    leaving: Option<Instant>,
    /// Its height when last drawn, for opening and closing its room in the stack.
    height: Rc<Cell<Option<Pixels>>>,
}

impl Toast {
    fn new(id: u64, notice: Notice, now: Instant) -> Self {
        Self {
            id,
            notice,
            shown: now,
            leaving: None,
            height: Rc::default(),
        }
    }
}

/// Shows `toast` last, with the toast it replaces (from the same terminal or chat)
/// and the oldest past [`MAX_TOASTS`] leaving.
fn push_toast(toasts: &mut Vec<Toast>, toast: Toast, now: Instant) {
    for old in toasts.iter_mut() {
        if old.leaving.is_none() && old.notice.target == toast.notice.target {
            old.leaving = Some(now);
        }
    }
    toasts.push(toast);
    let staying = toasts
        .iter()
        .filter(|toast| toast.leaving.is_none())
        .count();
    for old in toasts
        .iter_mut()
        .filter(|toast| toast.leaving.is_none())
        .take(staying.saturating_sub(MAX_TOASTS))
    {
        old.leaving = Some(now);
    }
}

/// Toast `id` leaves; with `snap` (reduced motion) at once.
fn dismiss_toast(toasts: &mut Vec<Toast>, id: u64, now: Instant, snap: bool) {
    if snap {
        toasts.retain(|toast| toast.id != id);
    } else if let Some(toast) = toasts.iter_mut().find(|toast| toast.id == id) {
        toast.leaving.get_or_insert(now);
    }
}

/// Toasts past their time leave, and those that have left go; whether any changed.
/// A note is shown once ever, so it stays until it is closed.
fn age_toasts(toasts: &mut Vec<Toast>, now: Instant, snap: bool) -> bool {
    let mut changed = false;
    for toast in toasts.iter_mut() {
        if toast.leaving.is_none()
            && toast.notice.kind != NoticeKind::Note
            && now.saturating_duration_since(toast.shown) >= TOAST_LIFETIME
        {
            toast.leaving = Some(now);
            changed = true;
        }
    }
    let before = toasts.len();
    toasts.retain(|toast| {
        toast.leaving.is_none_or(|leaving| {
            !snap && now.saturating_duration_since(leaving) < motion::layout()
        })
    });
    changed || toasts.len() != before
}

/// This window's toasts and Settings' notification state.
pub(in crate::gui) struct NotificationsUi {
    window_id: WindowId,
    /// The window is the active one: it has the system's keyboard focus. Followed from
    /// activation changes; GPUI's `active_window` stays set while another app is active.
    pub(super) window_active: bool,
    toasts: Vec<Toast>,
    next_id: u64,
    /// What the last test did, for Settings.
    test_result: Option<String>,
    sounds: Rc<[ImportedSound]>,
    sound_importing: bool,
    pub(super) sound_notice: Option<(bool, String)>,
    os_status: RefCell<Option<(Instant, OsStatus)>>,
    /// The last key press, click or scroll in this window.
    last_input: Instant,
}

/// Every Compi window by the target it connects to, oldest first: the first open one
/// of a target announces for it.
#[derive(Default)]
struct NotificationWindows(Vec<(WindowId, ConnectionTarget)>);

impl gpui::Global for NotificationWindows {}

/// What each system notification opens, by tag.
#[derive(Default)]
struct NotificationRoutes(HashMap<String, (ConnectionTarget, NoticeTarget)>);

impl gpui::Global for NotificationRoutes {}

impl NotificationsUi {
    pub(in crate::gui) fn new(
        window_id: WindowId,
        window_active: bool,
        target: &ConnectionTarget,
        config_path: &Path,
        cx: &mut App,
    ) -> Self {
        let live: Vec<WindowId> = cx
            .windows()
            .iter()
            .map(|window| window.window_id())
            .collect();
        let windows = &mut cx.default_global::<NotificationWindows>().0;
        windows.retain(|(id, _)| live.contains(id));
        windows.push((window_id, target.clone()));
        let (sounds, sound_notice) = match notification_sounds::list(config_path) {
            Ok(sounds) => (sounds.into(), None),
            Err(error) => (Rc::default(), Some((false, error))),
        };
        Self {
            window_id,
            window_active,
            toasts: Vec::new(),
            next_id: 0,
            test_result: None,
            sounds,
            sound_importing: false,
            sound_notice,
            os_status: RefCell::new(None),
            last_input: Instant::now(),
        }
    }

    /// The user pressed a key, clicked or scrolled in this window.
    pub(in crate::gui) fn input_seen(&mut self) {
        self.last_input = Instant::now();
    }

    pub(in crate::gui) fn test_result(&self) -> Option<&str> {
        self.test_result.as_deref()
    }

    /// Whether the system shows Compi's notifications, asked at most every few seconds.
    pub(in crate::gui) fn os_status(&self) -> OsStatus {
        let mut cached = self.os_status.borrow_mut();
        if let Some((at, status)) = cached.as_ref()
            && at.elapsed() < OS_STATUS_TTL
        {
            return status.clone();
        }
        let status = os_notifications::status();
        *cached = Some((Instant::now(), status.clone()));
        status
    }
}

/// Once per process: system notification clicks open their pane.
pub(in crate::gui) fn init(target: &ConnectionTarget, cx: &mut App) {
    let instance = target.state_instance();
    os_notifications::init(cx, instance.as_deref(), open_route);
}

/// Where each delivery goes: in Compi, from the system.
pub(in crate::gui) fn channels(delivery: NotificationDelivery, app_active: bool) -> (bool, bool) {
    match delivery {
        NotificationDelivery::Automatic => (app_active, !app_active),
        NotificationDelivery::InApp => (true, false),
        NotificationDelivery::Os => (false, true),
        NotificationDelivery::Both => (true, true),
    }
}

/// The generic Send test uses the Needs you sound and cue.
fn delivery_sound(kind: NoticeKind, settings: NotificationSettings) -> (NotificationSound, bool) {
    match kind {
        NoticeKind::Finished => (settings.finished_sound, true),
        NoticeKind::Attention | NoticeKind::Test => (settings.attention_sound, false),
        NoticeKind::Note | NoticeKind::Saved => (NotificationSound::Off, false),
    }
}

/// Whether Compi plays the notification sound itself: the event asks for one and shows
/// in Compi, and no system notification carries it (so Both plays it once).
fn sound_in_compi(wants_sound: bool, in_app: bool, system_sound: bool) -> bool {
    wants_sound && in_app && !system_sound
}

fn find_imported(sounds: &[ImportedSound], sound: NotificationSound) -> Option<&ImportedSound> {
    let NotificationSound::Imported(id) = sound else {
        return None;
    };
    sounds.iter().find(|sound| sound.id == id)
}

fn without_imported_sound(mut settings: NotificationSettings, id: u64) -> NotificationSettings {
    let removed = NotificationSound::Imported(id);
    for sound in [&mut settings.attention_sound, &mut settings.finished_sound] {
        if *sound == removed {
            *sound = NotificationSound::Off;
        }
    }
    settings
}

/// Plays the requested cue once and reports what happened, including system quiet checks.
fn play_sound_line(
    sound: NotificationSound,
    finished: bool,
    imported: Option<&ImportedSound>,
) -> String {
    let name = match sound {
        NotificationSound::Compi if finished => "Finished",
        NotificationSound::Compi => "Needs you",
        NotificationSound::Imported(_) => {
            imported.map_or(sound.label(), |sound| sound.label.as_str())
        }
        _ => sound.on_this_system().label(),
    };
    match os_notifications::play_sound(sound, finished, imported.map(|sound| sound.path.as_path()))
    {
        Ok(SoundPlayed::Played) => format!("Played the {name} sound"),
        Ok(SoundPlayed::Handed) => format!(
            "Sent the {name} sound to {SYSTEM_NAME}; Focus or its notification sound setting can keep it quiet"
        ),
        Err(why) => format!("No sound: {}", lowercase_first(&why)),
    }
}

/// `text` with its first letter lowercased, to follow a colon mid-line; a word in
/// capitals (an acronym) stays as it is.
fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if first.is_uppercase() && !second.is_uppercase() => {
            first.to_lowercase().chain([second]).chain(chars).collect()
        }
        _ => text.to_owned(),
    }
}

/// Whether the focused pane of the active window is in use: Never (0) keeps it in use
/// while focused; otherwise input within the last `after` seconds does.
fn focused_pane_in_use(since_input: Duration, after: u32) -> bool {
    after == 0 || since_input < Duration::from_secs(u64::from(after))
}

/// What Focused pane's dropdown calls a wait.
fn focused_pane_label(seconds: u32) -> String {
    match seconds {
        0 => "Never".into(),
        seconds => format!("After {}", wait_text(seconds)),
    }
}

/// A wait of `seconds`, in words: whole minutes as minutes.
fn wait_text(seconds: u32) -> String {
    match seconds {
        1 => "1 second".into(),
        60 => "1 minute".into(),
        seconds if seconds % 60 == 0 => format!("{} minutes", seconds / 60),
        seconds => format!("{seconds} seconds"),
    }
}

/// What the terminal reported last, as the baseline of `after`: records of another
/// process are none for this one.
fn surface_baseline<'a>(
    before: Option<&'a SurfaceProgramStatus>,
    after: &SurfaceProgramStatus,
) -> &'a [ProgramStatusRecord] {
    before
        .filter(|before| before.process_lifetime_id == after.process_lifetime_id)
        .map_or(&[][..], |before| before.records.as_slice())
}

/// The record a status change announces, if any: one entering `blocked` (when
/// `attention`) before one entering `done` (when `finished`). `previous` is what the
/// terminal or chat reported last.
fn announced<'a>(
    previous: &[ProgramStatusRecord],
    after: &'a [ProgramStatusRecord],
    attention: bool,
    finished: bool,
) -> Option<(NoticeKind, &'a ProgramStatusRecord)> {
    let entered = |state: ProgramState| {
        after.iter().find(|record| {
            record.state == state
                && previous
                    .iter()
                    .find(|old| old.id == record.id)
                    .is_none_or(|old| old.state != state)
        })
    };
    if attention && let Some(record) = entered(ProgramState::Blocked) {
        return Some((NoticeKind::Attention, record));
    }
    if finished && let Some(record) = entered(ProgramState::Done) {
        return Some((NoticeKind::Finished, record));
    }
    None
}

/// Untrusted program text made safe to show: invisible and direction-changing
/// characters removed, whitespace runs one space, at most `MAX_DETAIL_CHARS`.
fn bounded(text: &str) -> String {
    let text = display_text(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    let text = words.join(" ");
    if text.chars().count() > MAX_DETAIL_CHARS {
        let mut cut: String = text.chars().take(MAX_DETAIL_CHARS - 1).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

/// The notification for `record`: who reports it and what it needs, its message, and
/// the place (tab and pane) it is in.
fn notice_text(
    kind: NoticeKind,
    record: &ProgramStatusRecord,
    records: &[ProgramStatusRecord],
    pane_title: &str,
) -> (String, String) {
    let who = inherited_app(record, records)
        .map(bounded)
        .filter(|app| !app.is_empty())
        .or_else(|| {
            record
                .title
                .as_deref()
                .map(bounded)
                .filter(|t| !t.is_empty())
        })
        .unwrap_or_else(|| {
            let title = bounded(pane_title);
            if title.is_empty() {
                "A program".into()
            } else {
                title
            }
        });
    let title = match (kind, record.kind) {
        (NoticeKind::Attention, Some(BlockedKind::Permission)) => format!("{who} needs permission"),
        (NoticeKind::Attention, Some(BlockedKind::Question)) => format!("{who} has a question"),
        (NoticeKind::Attention, Some(BlockedKind::Auth)) => format!("{who} needs you to sign in"),
        (NoticeKind::Attention, None) => format!("{who} needs you"),
        (NoticeKind::Finished, _) => format!("{who} finished"),
        (NoticeKind::Test, _) => "Compi notification test".into(),
        (NoticeKind::Note | NoticeKind::Saved, _) => who,
    };
    let message = record.message.as_deref().map(bounded).unwrap_or_default();
    (title, message)
}

/// A short tag for the system: one per terminal or chat, so a newer notification
/// replaces it.
fn tag(target: &NoticeTarget) -> String {
    let digest = match target {
        NoticeTarget::Surface(surface_id) => Sha256::digest(surface_id.as_str().as_bytes()),
        NoticeTarget::Chat(chat) => Sha256::new()
            .chain_update(b"chat:")
            .chain_update(chat.as_bytes())
            .finalize(),
    };
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("compi-{hex}")
}

/// A system notification was clicked: the window showing its pane (else any window of
/// its target that has it) opens it. A pane that is gone opens nothing.
fn open_route(tag: &str, cx: &mut App) {
    let Some((target, notice_target)) = cx
        .try_global::<NotificationRoutes>()
        .and_then(|routes| routes.0.get(tag).cloned())
    else {
        return;
    };
    let mut fallback = None;
    for handle in cx.windows() {
        let Some(typed) = handle.downcast::<CompiApp>() else {
            continue;
        };
        let Ok((same, has, shows)) = typed.read(cx).map(|app| {
            (
                app.target == target,
                app.notice_place(&notice_target).is_some(),
                app.shows_notice_target(&notice_target),
            )
        }) else {
            continue;
        };
        if !same || !has {
            continue;
        }
        if shows {
            fallback = Some(typed);
            break;
        }
        fallback.get_or_insert(typed);
    }
    if let Some(typed) = fallback {
        let _ = typed.update(cx, |app, window, cx| {
            app.open_notice_target(&notice_target, window, cx);
        });
    }
}

impl CompiApp {
    /// Whether this window announces for its target: the oldest open window does.
    fn announces(&self, cx: &App) -> bool {
        let live: Vec<WindowId> = cx
            .windows()
            .iter()
            .map(|window| window.window_id())
            .collect();
        cx.try_global::<NotificationWindows>()
            .and_then(|windows| {
                windows
                    .0
                    .iter()
                    .find(|(id, target)| *target == self.target && live.contains(id))
            })
            .is_none_or(|(id, _)| *id == self.notifications.window_id)
    }

    /// The workspace, tab and pane of `target`, when this window's workspace has it.
    fn notice_place(&self, target: &NoticeTarget) -> Option<(SessionId, TabId, PaneId)> {
        let workspace = self.workspace.as_ref()?;
        match target {
            NoticeTarget::Surface(surface_id) => monitor::surface_pane(workspace, surface_id),
            NoticeTarget::Chat(chat) => program_status::chat_place(workspace, chat),
        }
    }

    /// Whether this window shows the tab of `target`.
    fn shows_notice_target(&self, target: &NoticeTarget) -> bool {
        let (Some(workspace), Some((_, tab_id, _))) =
            (self.workspace.as_ref(), self.notice_place(target))
        else {
            return false;
        };
        workspace
            .sessions
            .iter()
            .flat_map(|session| self.state.visible_tabs(session))
            .any(|tab| tab.id == tab_id)
    }

    /// Whether this window announces now: some kind is on and it is the oldest window.
    fn announcing(&self, cx: &App) -> bool {
        let settings = self.config.notifications;
        (settings.attention || settings.finished) && self.announces(cx)
    }

    /// Before `status` replaces what its terminal reported: announces what it newly
    /// needs the user for, unless another window announces or the user is using it.
    pub(super) fn notice_program_status(
        &mut self,
        status: &SurfaceProgramStatus,
        cx: &mut Context<Self>,
    ) {
        if !self.announcing(cx) {
            return;
        }
        // Only the terminal's current process speaks.
        let current = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(&status.surface_id))
            .is_some_and(|surface| surface.process_lifetime_id == status.process_lifetime_id);
        if !current {
            return;
        }
        let settings = self.config.notifications;
        let previous = surface_baseline(self.program_status.status(&status.surface_id), status);
        let Some((kind, record)) = announced(
            previous,
            &status.records,
            settings.attention,
            settings.finished,
        ) else {
            return;
        };
        let target = NoticeTarget::Surface(status.surface_id.clone());
        self.announce(target, kind, record, &status.records, cx);
    }

    /// Before `status` replaces what its chat reported: announces like a terminal's.
    pub(super) fn notice_chat_program_status(
        &mut self,
        status: &ChatProgramStatus,
        cx: &mut Context<Self>,
    ) {
        if !self.announcing(cx) {
            return;
        }
        let settings = self.config.notifications;
        let previous = self.program_status.chat_records(&status.chat_id);
        let Some((kind, record)) = announced(
            previous,
            &status.records,
            settings.attention,
            settings.finished,
        ) else {
            return;
        };
        let target = NoticeTarget::Chat(status.chat_id.clone());
        self.announce(target, kind, record, &status.records, cx);
    }

    /// Tells the user `record` of `target` needs them or finished, unless they are using
    /// its pane or this window's workspace does not have it.
    fn announce(
        &mut self,
        target: NoticeTarget,
        kind: NoticeKind,
        record: &ProgramStatusRecord,
        records: &[ProgramStatusRecord],
        cx: &mut Context<Self>,
    ) {
        let Some((_, tab_id, pane_id)) = self.notice_place(&target) else {
            return;
        };
        if self.in_use(&pane_id, cx) {
            return;
        }
        let tab = self.tab_by_id(&tab_id);
        let pane_title = tab
            .map(|tab| self.tab_panes(tab))
            .and_then(|panes| panes.into_iter().find(|pane| pane.pane_id == pane_id))
            .map(|pane| pane.title)
            .unwrap_or_default();
        let place = tab
            .map(|tab| bounded(&self.tab_label(tab)))
            .unwrap_or_default();
        let (title, message) = notice_text(kind, record, records, &pane_title);
        let notice = Notice {
            kind,
            target: Some(target),
            title,
            message,
            place,
            file: None,
        };
        self.deliver(notice, cx);
    }

    /// The Compi window that is active, as `(window, focused pane, time since its last
    /// input)`; none while another app is active.
    fn active_compi(&self, cx: &App) -> Option<(WindowId, Option<PaneId>, Duration)> {
        if self.notifications.window_active {
            return Some((
                self.notifications.window_id,
                self.focused_pane().cloned(),
                self.notifications.last_input.elapsed(),
            ));
        }
        cx.windows().into_iter().find_map(|handle| {
            if handle.window_id() == self.notifications.window_id {
                return None;
            }
            let app = handle.downcast::<CompiApp>()?.read(cx).ok()?;
            app.notifications.window_active.then(|| {
                (
                    handle.window_id(),
                    app.focused_pane().cloned(),
                    app.notifications.last_input.elapsed(),
                )
            })
        })
    }

    /// Whether the user is using `pane_id`: it has the keyboard in Compi's active window
    /// and Focused pane's wait has not passed since the last input there.
    fn in_use(&self, pane_id: &PaneId, cx: &App) -> bool {
        let after = self.config.notifications.focused_pane_after;
        self.active_compi(cx)
            .is_some_and(|(_, focused, since_input)| {
                focused.as_ref() == Some(pane_id) && focused_pane_in_use(since_input, after)
            })
    }

    /// Sends `notice` where Notifications says, and says what happened.
    fn deliver(&mut self, notice: Notice, cx: &mut Context<Self>) -> String {
        let settings = self.config.notifications;
        let (sound, finished) = delivery_sound(notice.kind, settings);
        let wants_sound = sound != NotificationSound::Off;
        let active = self.active_compi(cx).is_some();
        let (in_app, os) = channels(settings.delivery, active);
        let mut outcome = Vec::new();
        let mut system_sound = false;
        if os {
            let tag = match &notice.target {
                Some(target) => {
                    let tag = tag(target);
                    cx.default_global::<NotificationRoutes>()
                        .0
                        .insert(tag.clone(), (self.target.clone(), target.clone()));
                    tag
                }
                None => "compi-test".to_owned(),
            };
            let body = [notice.message.as_str(), notice.place.as_str()]
                .into_iter()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let imported = find_imported(&self.notifications.sounds, sound);
            let submitted = os_notifications::show(OsNotice {
                tag,
                title: notice.title.clone(),
                body,
                sound,
                imported_path: imported.map(|sound| sound.path.clone()),
                finished,
            });
            outcome.push(match submitted {
                OsSubmit::Submitted => {
                    system_sound = wants_sound;
                    format!("Sent to {}; it decides whether to show it", SYSTEM_NAME)
                }
                OsSubmit::Unavailable(why) => format!("Not sent to the system: {why}"),
            });
        }
        if in_app {
            match notice
                .target
                .as_ref()
                .and_then(|target| self.window_showing(target, cx))
            {
                Some(handle) => {
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |app, _, cx| app.push_toast(notice, cx));
                    });
                }
                None => self.push_toast(notice, cx),
            }
            outcome.push("Shown in Compi".to_owned());
        }
        if sound_in_compi(wants_sound, in_app, system_sound) {
            let imported = find_imported(&self.notifications.sounds, sound);
            outcome.push(play_sound_line(sound, finished, imported));
        }
        outcome.join(" · ")
    }

    /// Another window that shows the tab of `target`; `None` when it is this one, or
    /// none does (this window shows the toast).
    fn window_showing(
        &self,
        target: &NoticeTarget,
        cx: &App,
    ) -> Option<gpui::WindowHandle<CompiApp>> {
        if self.shows_notice_target(target) {
            return None;
        }
        cx.windows().into_iter().find_map(|handle| {
            if handle.window_id() == self.notifications.window_id {
                return None;
            }
            let typed = handle.downcast::<CompiApp>()?;
            typed
                .read(cx)
                .ok()
                .filter(|app| app.target == self.target && app.shows_notice_target(target))
                .map(|_| typed)
        })
    }

    /// Shows `notice` as a toast, replacing one from the same terminal or chat.
    fn push_toast(&mut self, notice: Notice, cx: &mut Context<Self>) {
        let now = Instant::now();
        let toast = Toast::new(self.notifications.next_id, notice, now);
        push_toast(&mut self.notifications.toasts, toast, now);
        self.notifications.next_id += 1;
        cx.notify();
    }

    /// Takes nothing on screen: records every click and scroll in the window, wherever
    /// it lands and whatever handles it, for Focused pane and for tooltips waiting to show
    /// (`controls::note_pointer_press`). Keys are recorded by the window's root.
    pub(super) fn render_input_watch(&self, cx: &Context<Self>) -> AnyElement {
        let app = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let clicks = app.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        controls::note_pointer_press();
                        let _ = clicks.update(cx, |app, _| app.notifications.input_seen());
                    }
                });
                let scrolls = app.clone();
                window.on_mouse_event(move |_: &ScrollWheelEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        controls::note_pointer_press();
                        let _ = scrolls.update(cx, |app, _| app.notifications.input_seen());
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    /// The bottom-right corner of the window: toasts, then the pasted image cards (not
    /// while a menu or dialog is open).
    pub(super) fn render_corner(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let shelf_height = window.viewport_size().height * 0.32;
        div()
            .absolute()
            .right(ui_rems(12.0))
            .bottom(ui_rems(12.0))
            .max_w(gpui::relative(0.9))
            .flex()
            .flex_col()
            .items_end()
            .gap_2()
            .children(
                self.render_toasts(cx)
                    .into_iter()
                    .map(|toast| self.scaled(crate::config::UiTextArea::Interface, toast)),
            )
            .when(self.overlay.is_none(), |corner| {
                corner.child(self.render_image_previews(shelf_height, cx))
            })
            .into_any_element()
    }

    /// Saves Notifications settings and gives them to every window, since whichever
    /// window announces reads its own copy.
    pub(super) fn set_notification_settings(
        &mut self,
        settings: crate::config::NotificationSettings,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.config.save_notification_settings(settings) {
            self.global_error = Some(error);
            return;
        }
        let own = self.notifications.window_id;
        cx.defer(move |cx| {
            for handle in cx.windows() {
                if handle.window_id() == own {
                    continue;
                }
                if let Some(typed) = handle.downcast::<CompiApp>() {
                    let _ = typed.update(cx, |app, _, cx| {
                        app.config.notifications = settings;
                        cx.notify();
                    });
                }
            }
        });
    }

    /// Adds or removes one library entry in all windows sharing this configuration.
    fn update_imported_sound(
        &mut self,
        imported: ImportedSound,
        remove: bool,
        cx: &mut Context<Self>,
    ) {
        fn update(sounds: &mut Rc<[ImportedSound]>, imported: &ImportedSound, remove: bool) {
            let mut next: Vec<_> = sounds
                .iter()
                .filter(|sound| sound.id != imported.id)
                .cloned()
                .collect();
            if !remove {
                next.push(imported.clone());
                next.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
            }
            *sounds = next.into();
        }
        update(&mut self.notifications.sounds, &imported, remove);
        let own = self.notifications.window_id;
        let config = self.config.path.clone();
        cx.defer(move |cx| {
            for handle in cx.windows() {
                if handle.window_id() == own {
                    continue;
                }
                if let Some(typed) = handle.downcast::<CompiApp>() {
                    let _ = typed.update(cx, |app, _, cx| {
                        if app.config.path == config {
                            update(&mut app.notifications.sounds, &imported, remove);
                            cx.notify();
                        }
                    });
                }
            }
        });
        cx.notify();
    }

    fn import_notification_sound(&mut self, finished: bool, cx: &mut Context<Self>) {
        if self.notifications.sound_importing {
            return;
        }
        self.notifications.sound_importing = true;
        self.notifications.sound_notice = None;
        let config = self.config.path.clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import a notification sound (WAV or MP3)".into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => cx
                        .background_executor()
                        .spawn(async move { notification_sounds::import(&config, &path).map(Some) })
                        .await,
                    None => Ok(None),
                },
                Ok(Err(error)) => Err(format!("Could not open sound picker: {error}")),
                _ => Ok(None),
            };
            let _ = weak.update(cx, |this, cx| {
                this.notifications.sound_importing = false;
                match result {
                    Ok(Some(sound)) => {
                        this.notifications.sound_notice = Some((
                            finished,
                            format!("Imported “{}”. Choose it in either picker.", sound.label),
                        ));
                        this.update_imported_sound(sound, false, cx);
                    }
                    Ok(None) => {}
                    Err(error) => this.notifications.sound_notice = Some((finished, error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_remove_notification_sound(
        &mut self,
        sound: ImportedSound,
        finished: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_popup(Popup::NotificationSound { finished }, false);
        let selected = NotificationSound::Imported(sound.id);
        let settings = self.config.notifications;
        let detail = match (
            settings.attention_sound == selected,
            settings.finished_sound == selected,
        ) {
            (true, true) => "Needs attention and Finished sounds will switch to Off.",
            (true, false) => "The Needs attention sound will switch to Off.",
            (false, true) => "The Finished sound will switch to Off.",
            (false, false) => "This removes the copy in Compi, not the original file.",
        };
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Remove “{}”?", sound.label),
            Some(detail),
            &[
                gpui::PromptButton::cancel("Cancel"),
                gpui::PromptButton::new("Remove"),
            ],
            cx,
        );
        cx.spawn(async move |weak, cx| {
            if !matches!(prompt.await, Ok(1)) {
                return;
            }
            let _ = weak.update(cx, |this, cx| {
                this.remove_notification_sound(sound, finished, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn remove_notification_sound(
        &mut self,
        sound: ImportedSound,
        finished: bool,
        cx: &mut Context<Self>,
    ) {
        let settings = self.config.notifications;
        let updated = without_imported_sound(settings, sound.id);
        if updated != settings {
            self.set_notification_settings(updated, cx);
            if self.config.notifications != updated {
                return;
            }
        }
        match notification_sounds::remove(&sound) {
            Ok(()) => {
                self.notifications.sound_notice = None;
                self.update_imported_sound(sound, true, cx);
            }
            Err(error) => {
                self.notifications.sound_notice = Some((finished, error));
                cx.notify();
            }
        }
    }

    /// Delivery: a dropdown of Automatic, In-app only, System only and Both, each with
    /// what it does.
    pub(super) fn render_notification_delivery_row(
        &self,
        row: &RowCx,
        cx: &Context<Self>,
    ) -> AnyElement {
        let control = self.preference_select(
            row,
            Popup::NotificationDelivery,
            (
                &NotificationDelivery::ALL,
                self.config.notifications.delivery,
            ),
            |delivery| {
                controls::select_option(delivery.label()).detail(match delivery {
                    NotificationDelivery::Automatic => {
                        format!("In Compi while it's active, else from {SYSTEM_NAME}")
                    }
                    NotificationDelivery::InApp => "Only in Compi".into(),
                    NotificationDelivery::Os => format!("Only from {SYSTEM_NAME}"),
                    NotificationDelivery::Both => format!("In Compi and from {SYSTEM_NAME}"),
                })
            },
            |app, delivery, _, cx| {
                let mut settings = app.config.notifications;
                settings.delivery = delivery;
                app.set_notification_settings(settings, cx);
            },
            cx,
        );
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            control,
            row.compact,
        )
    }

    /// Focused pane: a dropdown of how long the focused pane of the active window goes
    /// without input before it notifies too. A value set in the file outside the choices
    /// is listed with them.
    pub(super) fn render_notification_focused_pane_row(
        &self,
        row: &RowCx,
        cx: &Context<Self>,
    ) -> AnyElement {
        let popup = Popup::NotificationFocusedPane;
        let action = SettingsAction::Select(popup);
        let current = self.config.notifications.focused_pane_after;
        let mut choices = FOCUSED_PANE_CHOICES.to_vec();
        if !choices.contains(&current) {
            choices.push(current);
            choices.sort_unstable();
        }
        let focused = self.settings_focused(row, action);
        let open_row = row.clone();
        let select = controls::select(
            "notification-focused-pane-select",
            choices
                .iter()
                .map(|seconds| controls::select_option(focused_pane_label(*seconds))),
            choices.iter().position(|seconds| *seconds == current),
            focused && self.popup == Some(popup),
        )
        .placeholder(focused_pane_label(current))
        .focused(focused)
        .anchor(if row.compact {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        })
        .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
            if *open {
                this.focus_settings_control(&open_row, action);
            }
            this.set_popup(popup, *open);
            cx.notify();
        }))
        .on_pick(cx.listener(move |this, index: &usize, _, cx| {
            if let Some(seconds) = choices.get(*index) {
                let mut settings = this.config.notifications;
                settings.focused_pane_after = *seconds;
                this.set_notification_settings(settings, cx);
            }
            cx.notify();
        }));
        let control =
            self.settings_select_slot(row, select.full_width().into_any_element(), focused, cx);
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            control,
            row.compact,
        )
    }

    /// A sound picker for one event. Play auditions an option; choosing it saves.
    pub(super) fn notification_sound_select(
        &self,
        row: &RowCx,
        finished: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let popup = Popup::NotificationSound { finished };
        let action = SettingsAction::Select(popup);
        let settings = self.config.notifications;
        let current = if finished {
            settings.finished_sound
        } else {
            settings.attention_sound
        };
        let focused = self.settings_focused(row, action);
        let open_row = row.clone();
        let library = self.notifications.sounds.clone();
        let open = focused && self.popup == Some(popup);
        let choices: Rc<[Option<NotificationSound>]> = if open {
            std::iter::once(None)
                .chain(NotificationSound::choices(finished).map(Some))
                .chain(
                    library
                        .iter()
                        .map(|sound| Some(NotificationSound::Imported(sound.id))),
                )
                .collect()
        } else {
            Rc::default()
        };
        let audition_choices = choices.clone();
        let remove_choices = choices.clone();
        let current_label =
            find_imported(&library, current).map_or(current.label(), |sound| sound.label.as_str());
        let importing = self.notifications.sound_importing;
        let select = controls::select(
            if finished {
                "finished-sound-select"
            } else {
                "attention-sound-select"
            },
            choices.iter().map(|sound| {
                let Some(sound) = *sound else {
                    let option = controls::select_option("Import sound…");
                    return if importing {
                        option.disabled_because("Importing…")
                    } else {
                        option.detail("WAV or MP3, up to 5 seconds")
                    };
                };
                if let Some(imported) = find_imported(&library, sound) {
                    return controls::select_option(imported.label.clone())
                        .auditionable()
                        .removable();
                }
                let option = controls::select_option(sound.label());
                if sound == NotificationSound::Off {
                    option
                } else if sound == NotificationSound::Default && current.on_this_system() != current
                {
                    option.auditionable().detail(format!(
                        "{} is a {OTHER_SYSTEM_NAME} sound; {SYSTEM_NAME} plays Default instead.",
                        current.label()
                    ))
                } else {
                    option.auditionable()
                }
            }),
            choices.iter().position(|sound| *sound == Some(current)),
            open,
        )
        .placeholder(current_label.to_owned())
        .full_width()
        .focused(focused)
        .anchor(if row.compact {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        })
        .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
            if *open {
                this.focus_settings_control(&open_row, action);
            }
            this.set_popup(popup, *open);
            cx.notify();
        }))
        .on_audition(move |index| {
            let sound = audition_choices[index].expect("a playable option");
            play_sound_line(sound, finished, find_imported(&library, sound))
        })
        .on_remove(cx.listener(move |this, index: &usize, window, cx| {
            if let Some(sound) = remove_choices[*index]
                && let Some(sound) = find_imported(&this.notifications.sounds, sound).cloned()
            {
                this.confirm_remove_notification_sound(sound, finished, window, cx);
            }
        }))
        .on_pick(cx.listener(move |this, index: &usize, _, cx| {
            if let Some(sound) = choices[*index] {
                let mut settings = this.config.notifications;
                if finished {
                    settings.finished_sound = sound;
                } else {
                    settings.attention_sound = sound;
                }
                this.set_notification_settings(settings, cx);
                this.notifications.sound_notice = None;
            } else {
                this.import_notification_sound(finished, cx);
            }
            cx.notify();
        }));
        div()
            .relative()
            .min_w_0()
            .w_full()
            .child(select)
            .child(self.settings_focus_anchor(focused, cx))
            .into_any_element()
    }

    /// Whether the system shows Compi's notifications, and the way to its settings.
    pub(super) fn render_notification_system_row(
        &self,
        row: &RowCx,
        cx: &Context<Self>,
    ) -> AnyElement {
        let control = match os_notifications::SETTINGS_URL {
            Some(_) => self.settings_button(
                row,
                0,
                "Open system settings",
                SettingsAction::OpenNotificationSystemSettings,
                cx,
            ),
            None => div().into_any_element(),
        };
        self.settings_row(
            row.title,
            self.notification_system_line(),
            control,
            row.compact,
        )
    }

    /// Toasts past their time leave, and those that have left go; runs on the window's
    /// timer.
    pub(super) fn expire_toasts(&mut self, cx: &mut Context<Self>) {
        if age_toasts(
            &mut self.notifications.toasts,
            Instant::now(),
            motion::reduced(),
        ) {
            cx.notify();
        }
    }

    /// Test notification: one sent the way Notifications settings deliver, with no
    /// terminal behind it, and what happened to it for Settings.
    pub(super) fn test_notification(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let notice = Notice {
            kind: NoticeKind::Test,
            target: None,
            title: "Compi notification test".into(),
            message: "Programs that need you, or finish, will notify like this.".into(),
            place: String::new(),
            file: None,
        };
        let result = self.deliver(notice, cx);
        self.notifications.test_result = Some(result);
        cx.notify();
    }

    /// The one-time note that the folder `reported` by a pane syncs with OneDrive, in
    /// this window's corner: never from the system, and it takes no focus.
    pub(super) fn note_onedrive_folder(&mut self, reported: &str, cx: &mut Context<Self>) {
        if self.target.is_remote() || !crate::onedrive::claim(reported) {
            return;
        }
        let notice = Notice {
            kind: NoticeKind::Note,
            target: None,
            title: crate::onedrive::TITLE.into(),
            message: crate::onedrive::MESSAGE.into(),
            place: String::new(),
            file: None,
        };
        self.push_toast(notice, cx);
    }

    /// Says in this window's corner that `file` was saved; a click on it shows the file in
    /// the system's file manager.
    pub(super) fn note_saved(&mut self, title: String, file: PathBuf, cx: &mut Context<Self>) {
        let notice = Notice {
            kind: NoticeKind::Saved,
            target: None,
            title,
            message: file.display().to_string(),
            place: open_with::REVEAL_LABEL.to_owned(),
            file: Some(file),
        };
        self.push_toast(notice, cx);
    }

    /// Opens the pane of `target` from a notification, with the terminal or the chat
    /// showing, and brings its window forward; a pane that is gone opens nothing.
    pub(super) fn open_notice_target(
        &mut self,
        target: &NoticeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((session, tab, pane_id)) = self.notice_place(target) else {
            return;
        };
        let side = match target {
            NoticeTarget::Surface(_) => PaneSide::Terminal,
            NoticeTarget::Chat(_) => PaneSide::View,
        };
        self.reveal_pane(session, tab, pane_id, side, window, cx);
        window.activate_window();
        cx.activate(true);
    }

    /// The toasts, bottom right, newest last, above the pasted image cards, then
    /// "Draft discarded · Undo" while it shows; web pages are cut around them. A toast
    /// slides in from the right as its room opens, and fades as its room closes, so
    /// the others glide to their places.
    pub(super) fn render_toasts(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let discarded = self.render_discard_notice(cx);
        if self.notifications.toasts.is_empty() && discarded.is_none() {
            return None;
        }
        let toasts = self
            .notifications
            .toasts
            .iter()
            .map(|toast| self.render_toast(toast, cx));
        Some(
            div()
                .relative()
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .children(self.record_browser_float(usize::MAX))
                .when(!self.notifications.toasts.is_empty(), |corner| {
                    // Each toast's room holds the gap above it, so the gap opens and
                    // closes with it; the first gap is taken back here.
                    corner.child(
                        div()
                            .mt_neg_2()
                            .flex()
                            .flex_col()
                            .items_end()
                            .children(toasts),
                    )
                })
                .children(discarded)
                .into_any_element(),
        )
    }

    /// One toast in its room. The stack settles over `motion::layout()` while the
    /// card makes a shorter slide and fade.
    fn render_toast(&self, toast: &Toast, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let id = toast.id;
        let notice = &toast.notice;
        let leaving = toast.leaving.is_some();
        let muted = modal_text_color(colors.muted, &colors);
        let (icon, tint) = match notice.kind {
            NoticeKind::Attention => (IconName::CircleAlert, colors.modified),
            NoticeKind::Finished => (IconName::CircleCheck, colors.added),
            NoticeKind::Test => (IconName::Bell, muted),
            NoticeKind::Note => (IconName::Info, muted),
            NoticeKind::Saved => (IconName::CircleCheck, colors.added),
        };
        let target = notice.target.clone();
        let file = notice.file.clone();
        let measured = toast.height.clone();
        let clickable = (target.is_some() || file.is_some()) && !leaving;
        let card = self
            .toast_card(
                icon,
                color(tint),
                notice.title.clone().into(),
                notice.message.clone().into(),
                notice.place.clone().into(),
                clickable,
            )
            .id(("notification-toast", id as usize))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!leaving, |toast| {
                toast.on_click(cx.listener(move |this, _, window, cx| {
                    dismiss_toast(
                        &mut this.notifications.toasts,
                        id,
                        Instant::now(),
                        motion::reduced(),
                    );
                    if let Some(target) = &target {
                        this.open_notice_target(target, window, cx);
                    }
                    if let Some(file) = &file {
                        this.open_natively(file.clone(), open_with::Action::Reveal, cx);
                    }
                    cx.notify();
                }))
            })
            .child(
                toast_close()
                    .id(("dismiss-notification", id as usize))
                    .when(!leaving, |close| {
                        close
                            .cursor_pointer()
                            .child(
                                controls::hover_fill(
                                    "hover",
                                    controls::CLEAR,
                                    colors.selected,
                                    colors.pressed,
                                )
                                .rounded(ui_rems(RADIUS_CONTROL)),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Only the toast goes: the status stays on its tab and pane.
                                dismiss_toast(
                                    &mut this.notifications.toasts,
                                    id,
                                    Instant::now(),
                                    motion::reduced(),
                                );
                                cx.stop_propagation();
                                cx.notify();
                            }))
                    })
                    .child(chrome_icon(ChromeIcon::Close, color(muted))),
            );
        let card = motion::reveal(
            ("toast-card", id as usize),
            !leaving,
            motion::TOAST,
            card,
            toast_motion,
        );
        // The toast under the gap above it, measured so its room can open and close
        // with both.
        let slot = div().relative().flex_none().pt_2().child(card).child(
            gpui::canvas(
                move |bounds, _, _| measured.set(Some(bounds.size.height)),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        let height = toast.height.get();
        motion::reveal(
            ("toast-room", id as usize),
            !leaving,
            motion::ROOM,
            slot,
            move |slot, frame| {
                let room = div().flex().flex_col().justify_end().items_end();
                if frame.progress >= 1.0 {
                    return room.child(slot).into_any_element();
                }
                let full = height.unwrap_or_default();
                room.h(full * frame.progress).child(slot).into_any_element()
            },
        )
        .into_any_element()
    }

    /// The live notification and Settings preview share the same layout.
    pub(super) fn toast_card(
        &self,
        icon: IconName,
        tint: Hsla,
        title: SharedString,
        message: SharedString,
        place: SharedString,
        clickable: bool,
    ) -> Div {
        let colors = self.colors();
        let muted = modal_text_color(colors.muted, colors);
        toast_surface(colors)
            .flex_none()
            .w(ui_rems(320.0))
            .max_w_full()
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .p_3()
            .items_start()
            .gap_2p5()
            .when(clickable, |toast| {
                toast.cursor_pointer().child(
                    controls::hover_fill(
                        "hover",
                        controls::CLEAR,
                        colors.surface_hover,
                        colors.pressed,
                    )
                    .rounded(ui_rems(RADIUS_CARD)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .h(ui_rems(UI_BODY_LINE_HEIGHT))
                    .flex()
                    .items_center()
                    .child(
                        gpui_component::Icon::new(icon)
                            .size(ui_rems(ICON_MARK))
                            .text_color(tint),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                            .font_weight(FontWeight::MEDIUM)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(title),
                    )
                    .when(!message.is_empty(), |text| {
                        text.child(
                            div()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                                .text_color(color(motion::fade_rgb(colors.foreground, muted, 0.35)))
                                .child(message),
                        )
                    })
                    .when(!place.is_empty(), |text| {
                        text.child(
                            div()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(color(muted))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(place),
                        )
                    }),
            )
    }

    /// Settings' line about system notifications.
    pub(super) fn notification_system_line(&self) -> String {
        match self.notifications.os_status() {
            OsStatus::On => format!("{} shows Compi's notifications.", SYSTEM_NAME),
            OsStatus::Off(why) | OsStatus::Unknown(why) => why,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::ProcessLifetimeId;

    fn record(id: Option<&str>, state: ProgramState) -> ProgramStatusRecord {
        ProgramStatusRecord {
            id: id.map(str::to_owned),
            state,
            kind: None,
            progress: None,
            app: None,
            title: None,
            message: None,
        }
    }

    fn status(lifetime: &str, records: Vec<ProgramStatusRecord>) -> SurfaceProgramStatus {
        SurfaceProgramStatus {
            surface_id: SurfaceId::new("surface-1"),
            process_lifetime_id: ProcessLifetimeId::new(lifetime),
            records,
        }
    }

    fn kind(
        before: Option<&SurfaceProgramStatus>,
        after: &SurfaceProgramStatus,
        attention: bool,
        finished: bool,
    ) -> Option<NoticeKind> {
        let previous = surface_baseline(before, after);
        announced(previous, &after.records, attention, finished).map(|(kind, _)| kind)
    }

    #[test]
    fn only_entering_blocked_or_done_is_announced() {
        let working = status("l1", vec![record(None, ProgramState::Working)]);
        let blocked = status("l1", vec![record(None, ProgramState::Blocked)]);
        let done = status("l1", vec![record(None, ProgramState::Done)]);
        let idle = status("l1", vec![record(None, ProgramState::Idle)]);
        let failed = status("l1", vec![record(None, ProgramState::Error)]);
        assert_eq!(
            kind(Some(&working), &blocked, true, true),
            Some(NoticeKind::Attention)
        );
        assert_eq!(
            kind(Some(&working), &done, true, true),
            Some(NoticeKind::Finished)
        );
        // A refresh of the same state, working, idle and failures say nothing.
        assert_eq!(kind(Some(&blocked), &blocked, true, true), None);
        assert_eq!(kind(Some(&done), &done, true, true), None);
        assert_eq!(kind(Some(&idle), &working, true, true), None);
        assert_eq!(kind(Some(&working), &idle, true, true), None);
        assert_eq!(kind(Some(&working), &failed, true, true), None);
        // A terminal that reported nothing before.
        assert_eq!(
            kind(None, &blocked, true, true),
            Some(NoticeKind::Attention)
        );
    }

    #[test]
    fn each_switch_stands_alone() {
        let working = status("l1", vec![record(None, ProgramState::Working)]);
        let blocked = status("l1", vec![record(None, ProgramState::Blocked)]);
        let done = status("l1", vec![record(None, ProgramState::Done)]);
        assert_eq!(kind(Some(&working), &blocked, false, true), None);
        assert_eq!(kind(Some(&working), &done, true, false), None);
        assert_eq!(
            kind(Some(&working), &done, false, true),
            Some(NoticeKind::Finished)
        );
        // Both at once: what needs the user first.
        let both = status(
            "l1",
            vec![
                record(None, ProgramState::Done),
                record(Some("sub"), ProgramState::Blocked),
            ],
        );
        assert_eq!(
            kind(Some(&working), &both, true, true),
            Some(NoticeKind::Attention)
        );
        assert_eq!(
            kind(Some(&working), &both, false, true),
            Some(NoticeKind::Finished)
        );
    }

    #[test]
    fn records_are_told_apart_by_id_and_process() {
        let one_blocked = status(
            "l1",
            vec![
                record(None, ProgramState::Working),
                record(Some("a"), ProgramState::Blocked),
            ],
        );
        // Another record entering blocked while the first still is.
        let two_blocked = status(
            "l1",
            vec![
                record(None, ProgramState::Working),
                record(Some("a"), ProgramState::Blocked),
                record(Some("b"), ProgramState::Blocked),
            ],
        );
        assert_eq!(
            kind(Some(&one_blocked), &two_blocked, true, true),
            Some(NoticeKind::Attention)
        );
        assert_eq!(
            announced(&one_blocked.records, &two_blocked.records, true, true)
                .map(|(_, record)| record.id.as_deref()),
            Some(Some("b"))
        );
        // A restarted process is not compared with the old one's records.
        let restarted = status("l2", vec![record(Some("a"), ProgramState::Blocked)]);
        assert_eq!(
            kind(Some(&one_blocked), &restarted, true, true),
            Some(NoticeKind::Attention)
        );
    }

    #[test]
    fn delivery_uses_each_events_sound_and_the_attention_sound_for_the_test() {
        let settings = NotificationSettings {
            attention_sound: NotificationSound::Off,
            finished_sound: NotificationSound::Compi,
            ..NotificationSettings::default()
        };
        assert_eq!(
            delivery_sound(NoticeKind::Attention, settings),
            (NotificationSound::Off, false)
        );
        assert_eq!(
            delivery_sound(NoticeKind::Finished, settings),
            (NotificationSound::Compi, true)
        );
        let settings = NotificationSettings {
            attention_sound: NotificationSound::Default,
            ..settings
        };
        assert_eq!(
            delivery_sound(NoticeKind::Test, settings),
            (NotificationSound::Default, false)
        );
    }

    #[test]
    fn removing_an_imported_sound_silences_only_alerts_using_it() {
        let removed = NotificationSound::Imported(12);
        let other = NotificationSound::Imported(27);
        let settings = NotificationSettings {
            attention_sound: removed,
            finished_sound: other,
            finished: true,
            delivery: NotificationDelivery::Both,
            ..NotificationSettings::default()
        };
        let updated = without_imported_sound(settings, 12);
        assert_eq!(
            updated,
            NotificationSettings {
                attention_sound: NotificationSound::Off,
                ..settings
            }
        );
        assert_eq!(without_imported_sound(settings, 99), settings);
        let both = without_imported_sound(
            NotificationSettings {
                finished_sound: removed,
                ..settings
            },
            12,
        );
        assert_eq!(
            both,
            NotificationSettings {
                finished_sound: NotificationSound::Off,
                ..updated
            }
        );
    }

    #[test]
    fn compi_plays_the_sound_only_when_no_system_notification_carries_it() {
        // In Compi only (Automatic while active, In-app only): Compi plays it.
        assert!(sound_in_compi(true, true, false));
        // Both: the system notification carries it, so it is asked for once.
        assert!(!sound_in_compi(true, true, true));
        // System only, or the system refused it with nothing shown in Compi.
        assert!(!sound_in_compi(true, false, true));
        assert!(!sound_in_compi(true, false, false));
        // Sound off.
        assert!(!sound_in_compi(false, true, false));
    }

    #[test]
    fn the_focused_pane_notifies_only_after_its_wait_without_input() {
        let secs = Duration::from_secs;
        // Never: in use whenever focused, however long ago the last input was.
        assert!(focused_pane_in_use(secs(3600), 0));
        // Typing just now keeps it quiet; the wait passing lets it notify.
        assert!(focused_pane_in_use(secs(0), 30));
        assert!(focused_pane_in_use(secs(29), 30));
        assert!(!focused_pane_in_use(secs(30), 30));
        assert!(!focused_pane_in_use(secs(31), 30));
    }

    #[test]
    fn delivery_follows_the_mode_and_whether_compi_is_active() {
        use NotificationDelivery::*;
        assert_eq!(channels(Automatic, true), (true, false));
        assert_eq!(channels(Automatic, false), (false, true));
        for active in [true, false] {
            assert_eq!(channels(InApp, active), (true, false));
            assert_eq!(channels(Os, active), (false, true));
            assert_eq!(channels(Both, active), (true, true));
        }
    }

    #[test]
    fn program_text_is_bounded_and_cleaned() {
        let mut blocked = record(None, ProgramState::Blocked);
        blocked.kind = Some(BlockedKind::Permission);
        blocked.app = Some("Claude\u{202E}Code".into());
        blocked.message = Some(format!("Run   rm?\n{}", "x".repeat(400)));
        let (title, message) = notice_text(NoticeKind::Attention, &blocked, &[], "pane");
        assert_eq!(title, "ClaudeCode needs permission");
        assert!(message.starts_with("Run rm? x"));
        assert_eq!(message.chars().count(), MAX_DETAIL_CHARS);
        assert!(message.ends_with('…'));
        // Nothing names the program: the pane's title does.
        let done = record(None, ProgramState::Done);
        assert_eq!(
            notice_text(NoticeKind::Finished, &done, &[], "build").0,
            "build finished"
        );
        assert_eq!(
            notice_text(NoticeKind::Finished, &done, &[], "").0,
            "A program finished"
        );
    }

    #[test]
    fn tags_are_short_stable_and_per_terminal_or_chat() {
        let surface = |id: &str| NoticeTarget::Surface(SurfaceId::new(id));
        let a = tag(&surface("surface-1a17e9e24a8-364c-4"));
        assert_eq!(a, tag(&surface("surface-1a17e9e24a8-364c-4")));
        assert_ne!(a, tag(&surface("surface-2")));
        assert!(a.len() <= 32 && a.is_ascii());
        // A chat never shares a terminal's tag, even under the same name.
        let chat = tag(&NoticeTarget::Chat("surface-2".into()));
        assert_ne!(chat, tag(&surface("surface-2")));
        assert_eq!(chat, tag(&NoticeTarget::Chat("surface-2".into())));
        assert!(chat.len() <= 32 && chat.is_ascii());
    }

    fn notice(kind: NoticeKind, target: Option<NoticeTarget>) -> Notice {
        Notice {
            kind,
            target,
            title: String::new(),
            message: String::new(),
            place: String::new(),
            file: None,
        }
    }

    fn terminal(id: &str) -> Option<NoticeTarget> {
        Some(NoticeTarget::Surface(SurfaceId::new(id)))
    }

    fn ids(toasts: &[Toast], leaving: bool) -> Vec<u64> {
        toasts
            .iter()
            .filter(|toast| toast.leaving.is_some() == leaving)
            .map(|toast| toast.id)
            .collect()
    }

    #[test]
    fn a_replaced_or_crowded_out_toast_leaves_then_goes() {
        let start = Instant::now();
        let mut toasts = Vec::new();
        let finished = notice(NoticeKind::Finished, terminal("a"));
        push_toast(&mut toasts, Toast::new(0, finished, start), start);
        let attention = notice(NoticeKind::Attention, terminal("a"));
        push_toast(&mut toasts, Toast::new(1, attention, start), start);
        assert_eq!(ids(&toasts, true), [0]);
        for (id, surface) in [(2, "b"), (3, "c"), (4, "d")] {
            let notice = notice(NoticeKind::Finished, terminal(surface));
            push_toast(&mut toasts, Toast::new(id, notice, start), start);
        }
        assert_eq!(ids(&toasts, false), [2, 3, 4]);
        assert_eq!(ids(&toasts, true), [0, 1]);
        // Leaving toasts keep their place while their room closes, then go.
        assert!(!age_toasts(
            &mut toasts,
            start + motion::layout() / 2,
            false
        ));
        assert_eq!(toasts.len(), 5);
        assert!(age_toasts(&mut toasts, start + motion::layout(), false));
        assert_eq!(ids(&toasts, false), [2, 3, 4]);
        assert!(ids(&toasts, true).is_empty());
    }

    #[test]
    fn toasts_expire_and_dismiss_with_a_fade_unless_motion_is_reduced() {
        let start = Instant::now();
        let mut toasts = vec![
            Toast::new(0, notice(NoticeKind::Finished, terminal("a")), start),
            Toast::new(1, notice(NoticeKind::Note, None), start),
            Toast::new(2, notice(NoticeKind::Attention, terminal("b")), start),
        ];
        let expired = start + TOAST_LIFETIME;
        assert!(age_toasts(&mut toasts, expired, false));
        // A note stays until it is closed.
        assert_eq!(ids(&toasts, true), [0, 2]);
        dismiss_toast(&mut toasts, 1, expired, false);
        assert_eq!(ids(&toasts, true), [0, 1, 2]);
        assert!(age_toasts(&mut toasts, expired + motion::layout(), false));
        assert!(toasts.is_empty());
        let mut toasts = vec![Toast::new(3, notice(NoticeKind::Note, None), start)];
        dismiss_toast(&mut toasts, 3, start, true);
        assert!(toasts.is_empty());
    }
}
