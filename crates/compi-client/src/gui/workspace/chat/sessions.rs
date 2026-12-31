//! Resume and /sessions share a picker. Compi's threads span checkouts, agents and
//! environments. Only sessions without a saved thread go to the current agent to load.
use super::*;
use compi_protocol::Project;
use compi_protocol::chat::{ThreadActivity, ThreadInfo};
use filters::Filter;

mod filters;

/// The sheet's size at the default text size; it shrinks to the pane.
const SHEET_WIDTH: f32 = 880.0;
const SHEET_HEIGHT: f32 = 560.0;
/// How far the session picker sheet slides down as it opens.
const SHEET_SLIDE: f32 = 8.0;
/// A narrower sheet leaves the preview out.
const PREVIEW_MIN_WIDTH: f32 = 640.0;
const PREVIEW_WIDTH: f32 = 340.0;
/// Sessions Page Up and Page Down move the highlight by.
const PAGE_ROWS: usize = 10;
/// The two-line rows and their group headings share a uniform scroll height.
const SESSION_ROW: f32 = 50.0;
/// The most characters of a row's label.
const LABEL_CHARS: usize = 160;

/// Seconds since the Unix epoch of an RFC 3339 time (`2026-11-08T09:30:00.5Z`,
/// `…+01:00`); `None` when it reads otherwise.
fn rfc3339_seconds(text: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = text.get(range)?;
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !matches!(text.as_bytes().get(10), Some(b'T' | b't' | b' ')) || !(1..=12).contains(&month) {
        return None;
    }
    // The zone follows the seconds and any fraction.
    let zone = text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.as_bytes().first()? {
        b'Z' | b'z' => 0,
        sign @ (b'+' | b'-') => {
            let hours: i64 = zone.get(1..3)?.parse().ok()?;
            let minutes: i64 = zone.get(4..6)?.parse().ok()?;
            let offset = hours * 3600 + minutes * 60;
            if *sign == b'+' { offset } else { -offset }
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// How long before `now` (seconds since the epoch) `updated` was, as the list shows it;
/// a time it cannot read shows as given.
fn updated_label(updated: &str, now: i64) -> String {
    match rfc3339_seconds(updated) {
        Some(at) => {
            recent_age(at, now).unwrap_or_else(|| updated.get(..10).unwrap_or(updated).to_owned())
        }
        None => updated.to_owned(),
    }
}

/// How long before `now` `at` was (both seconds since the epoch), as the list shows it;
/// `None` past 30 days, which show as a date.
fn recent_age(at: i64, now: i64) -> Option<String> {
    let ago = (now - at).max(0);
    match ago {
        0..60 => Some("just now".to_owned()),
        60..3600 => Some(format!("{}m ago", ago / 60)),
        3600..86_400 => Some(format!("{}h ago", ago / 3600)),
        86_400..2_592_000 => Some(format!("{}d ago", ago / 86_400)),
        _ => None,
    }
}

/// `bytes` as the picker shows a session's size: `512 B`, `716 KB`, `1.4 MB`.
fn size_label(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * KB;
    match bytes {
        0..KB => format!("{bytes} B"),
        KB..MB => format!("{} KB", (bytes + KB / 2) / KB),
        _ => format!("{:.1} MB", bytes as f64 / MB as f64),
    }
}

/// Seconds since the Unix epoch.
fn now_seconds() -> i64 {
    i64::try_from(now_ms() / 1000).unwrap_or(i64::MAX)
}

/// The heading a session sits under, by the day it last changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Day {
    Today,
    Yesterday,
    /// Two to six days back.
    ThisWeek,
    Earlier,
}

impl Day {
    fn title(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::ThisWeek => "This week",
            Self::Earlier => "Earlier",
        }
    }
}

/// The day of `updated` as seen at `now` (both seconds since the epoch) in a zone
/// `offset` seconds east of UTC: local days, so just after midnight is already today. A
/// time ahead of `now` is today.
fn day_group(updated: i64, now: i64, offset: i64) -> Day {
    let day = |at: i64| (at + offset).div_euclid(86_400);
    match day(now) - day(updated) {
        ..=0 => Day::Today,
        1 => Day::Yesterday,
        2..=6 => Day::ThisWeek,
        _ => Day::Earlier,
    }
}

/// What a search looks in: `session`'s title, first prompt, last reply, folder and id,
/// lowercased.
fn search_text(session: &ChatSessionInfo) -> String {
    [
        session.title.as_deref(),
        session.first_prompt.as_deref(),
        session.last_reply.as_deref(),
        session.folder.as_deref(),
        Some(session.id.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
    .to_lowercase()
}

/// Both strings are folded once, not once per word per row.
fn text_matches(text: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| text.contains(word))
}

/// `text` on one line, its whitespace runs single spaces, cut to [`LABEL_CHARS`].
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LABEL_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionOrder {
    ProjectFirst,
    Recent,
}

#[derive(Clone)]
struct SessionItem {
    info: ChatSessionInfo,
    project: Project,
    project_key: String,
    branch: Option<SharedString>,
    linked: bool,
    missing: bool,
    harness: ChatHarness,
    environment: SharedString,
    activity: ThreadActivity,
    label: SharedString,
    place: SharedString,
    updated: Option<i64>,
    text: String,
    thread: Option<ChatContent>,
    in_project: bool,
}

impl SessionItem {
    fn new(
        mut info: ChatSessionInfo,
        chat: &ChatContent,
        fallback: impl FnOnce() -> Project,
        host: &SharedString,
    ) -> Self {
        let (project, branch, linked, missing) = match info.checkout.take() {
            Some(checkout) => (
                checkout.project,
                checkout.branch,
                checkout.linked,
                checkout.missing,
            ),
            None => (fallback(), None, false, false),
        };
        let saved = chat.worktree.as_ref().filter(|_| {
            info.folder.as_deref() == Some(chat.folder.as_str())
                && project.environment == chat.environment
        });
        let branch = branch
            .as_deref()
            .or_else(|| saved.map(|tree| tree.branch.as_str()));
        let environment = match &project.environment {
            ContentEnvironment::Wsl { .. } => project.environment.to_string().into(),
            ContentEnvironment::Host => host.clone(),
        };
        let mut place = format!("{} · {}", project.name(), chat.harness.name());
        if project.environment != ContentEnvironment::Host {
            place.push_str(&format!(" · {environment}"));
        }
        let label = [info.title.as_deref(), info.first_prompt.as_deref(), branch]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| project.name());
        let mut text = search_text(&info);
        for field in [place.as_str(), &project.root, &environment]
            .into_iter()
            .chain(branch)
        {
            text.push('\n');
            text.push_str(&field.to_lowercase());
        }
        Self {
            label: one_line(label).into(),
            updated: info.updated.as_deref().and_then(rfc3339_seconds),
            place: place.into(),
            branch: branch.map(SharedString::from),
            linked: linked || saved.is_some(),
            missing,
            harness: chat.harness,
            environment,
            activity: ThreadActivity::Idle,
            project_key: crate::config::project_folder_key(&project),
            project,
            text,
            info,
            thread: None,
            in_project: true,
        }
    }

    fn context_line(&self, muted: Hsla) -> gpui::Div {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .text_color(muted)
            .when_some(self.branch.as_ref(), |line, branch| {
                line.child(controls::glyph(IconName::GitBranch, muted))
                    .child(div().min_w_0().truncate().child(branch.clone()))
                    .child("·")
            })
            .child(div().min_w_0().truncate().child(self.place.clone()))
    }

    fn matches(&self, filters: &[Filter], query: &str) -> bool {
        filters.iter().all(|filter| filter.matches(self)) && text_matches(&self.text, query)
    }

    fn export_source(&self, chat: &str) -> export::Source {
        if let Some(thread) = &self.thread {
            return export::Source::Thread(thread.id.clone());
        }
        export::Source::Agent {
            chat: chat.to_owned(),
            session: compi_protocol::chat::SessionExportSource {
                id: self.info.id.clone(),
                title: self.label.to_string(),
                folder: self.info.folder.clone(),
                updated_ms: self
                    .updated
                    .and_then(|seconds| u64::try_from(seconds).ok())
                    .and_then(|seconds| seconds.checked_mul(1000)),
            },
        }
    }

    fn resume_reason(&self) -> Option<&'static str> {
        if self.missing {
            Some("The original checkout is missing. Restore it before resuming.")
        } else {
            None
        }
    }

    /// An agent session from another checkout needs its own process. Never attach a
    /// borrowed Git worktree as a Compi-owned worktree that Compi can remove.
    fn resume_target(&self, chat: &ChatContent) -> Option<ChatContent> {
        if let Some(thread) = &self.thread {
            return Some(thread.clone());
        }
        let folder = self.info.folder.as_ref()?;
        if *folder == chat.folder && self.project.environment == chat.environment {
            return None;
        }
        let mut target = crate::chat::new_chat(
            self.harness,
            self.project.environment.clone(),
            folder.clone(),
            chat.prefer,
        );
        target.session = Some(self.info.id.clone());
        Some(target)
    }

    fn is_current(&self, chat: &str, session: Option<&str>) -> bool {
        match &self.thread {
            Some(saved) => saved.id == chat,
            None => Some(self.info.id.as_str()) == session,
        }
    }

    /// How long ago it last changed, as the list shows it.
    fn age(&self, now: i64) -> Option<String> {
        match (&self.info.updated, self.updated) {
            (Some(updated), _) => Some(updated_label(updated, now)),
            (None, Some(at)) => Some(recent_age(at, now).unwrap_or_else(|| {
                let date = crate::monitor::format_local_time(u64::try_from(at).unwrap_or(0));
                date.get(..10).unwrap_or(&date).to_owned()
            })),
            (None, None) => None,
        }
    }
}

/// A draft has no thread yet. Use its checkout, not the selected tab (which may
/// belong to a different project in a split). Prefer the daemon's resolved root.
fn session_project(chat: &ChatContent, top: Option<&str>, threads: &[ThreadInfo]) -> Project {
    let same_folder =
        |other: &ChatContent| other.environment == chat.environment && other.folder == chat.folder;
    threads
        .iter()
        .find(|t| t.chat.id == chat.id)
        .or_else(|| {
            threads
                .iter()
                .find(|t| same_folder(&t.chat) && t.chat.worktree.is_some())
        })
        .or_else(|| threads.iter().find(|t| same_folder(&t.chat)))
        .and_then(|t| {
            t.checkout
                .as_ref()
                .map(|c| &c.project)
                .or(t.project.as_ref())
                .cloned()
        })
        .unwrap_or_else(|| Project {
            environment: chat.environment.clone(),
            root: chat.worktree.as_ref().map_or_else(
                || top.unwrap_or(&chat.folder).to_owned(),
                |tree| tree.repo.clone(),
            ),
        })
}

fn saved_sessions(
    threads: Vec<ThreadInfo>,
    project: &Project,
    host: &SharedString,
) -> Vec<SessionItem> {
    let key = crate::config::project_folder_key(project);
    threads
        .into_iter()
        .map(|thread| {
            let chat = thread.chat;
            let owner = || {
                thread.project.unwrap_or_else(|| Project {
                    environment: chat.environment.clone(),
                    root: chat.project_folder().to_owned(),
                })
            };
            let info = ChatSessionInfo {
                checkout: thread.checkout,
                id: chat.session.clone().unwrap_or_else(|| chat.id.clone()),
                title: thread.title,
                folder: Some(chat.folder.clone()),
                updated: None,
                size: None,
                first_prompt: None,
                last_reply: None,
            };
            let mut item = SessionItem::new(info, &chat, owner, host);
            item.in_project = item.project_key == key;
            item.activity = thread.activity;
            item.updated = i64::try_from(thread.updated_ms / 1000).ok();
            item.text.push('\n');
            item.text.push_str(&chat.id.to_lowercase());
            item.thread = Some(chat);
            item
        })
        .collect()
}

/// The agent can also list a session held by a saved thread. Keep the original
/// thread as the open/export target and enrich it with the agent's preview.
fn merge_sessions(
    items: &mut Vec<SessionItem>,
    sessions: Vec<ChatSessionInfo>,
    chat: &ChatContent,
    project: &Project,
    host: &SharedString,
) {
    let key = crate::config::project_folder_key(project);
    let mut saved = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(owner) = &item.thread
            && owner.harness == chat.harness
            && let Some(id) = &owner.session
        {
            saved.entry(id.clone()).or_insert_with(Vec::new).push(index);
        }
    }
    for info in sessions {
        let env = info
            .checkout
            .as_ref()
            .map_or(&chat.environment, |c| &c.project.environment);
        let found = saved.get(&info.id).and_then(|indices| {
            indices.iter().copied().find(|&index| {
                let item = &items[index];
                if &item.project.environment == env {
                    return true;
                }
                // A Linux agent can see a Windows thread under /mnt/<drive>.
                info.folder
                    .as_deref()
                    .zip(item.info.folder.as_deref())
                    .is_some_and(|(listed, stored)| {
                        crate::config::folder_key(env, listed)
                            == crate::config::folder_key(&item.project.environment, stored)
                    })
            })
        });
        let Some(index) = found else {
            let mut item = SessionItem::new(info, chat, || project.clone(), host);
            item.in_project = item.project_key == key;
            items.push(item);
            continue;
        };
        let item = &mut items[index];
        if item
            .info
            .title
            .as_deref()
            .is_none_or(|title| title.trim().is_empty())
            && let Some(label) = [info.title.as_deref(), info.first_prompt.as_deref()]
                .into_iter()
                .flatten()
                .find(|s| !s.trim().is_empty())
        {
            item.label = one_line(label).into();
        }
        item.text.push('\n');
        item.text.push_str(&search_text(&info));
        item.updated = item
            .updated
            .max(info.updated.as_deref().and_then(rfc3339_seconds));
        item.info.size = info.size;
        item.info.first_prompt = info.first_prompt;
        item.info.last_reply = info.last_reply;
    }
}

fn order_sessions(items: &mut [SessionItem], order: SessionOrder) {
    items.sort_by_key(|item| {
        (
            order == SessionOrder::ProjectFirst && !item.in_project,
            std::cmp::Reverse(item.updated),
        )
    });
}

/// A row of the picker's list.
#[derive(Clone, Copy)]
enum SheetRow {
    Heading(&'static str, usize),
    /// By index into the listing.
    Session(usize),
}

/// The session picker over a chat pane.
pub(super) struct SessionSheet {
    search: Entity<InputState>,
    _events: Subscription,
    order: SessionOrder,
    filters: Vec<Filter>,
    filters_open: bool,
    items: Rc<Vec<SessionItem>>,
    loading: bool,
    error: Option<String>,
    pub(super) exporting: bool,
    pub(super) export_error: Option<String>,
    /// The sessions matching the search under their days' headings.
    rows: Rc<Vec<SheetRow>>,
    /// The row of each matching session, in order.
    matches: Vec<usize>,
    /// Preserve a deliberate choice when the agent finishes listing, but don't
    /// scroll past newer results just to keep an automatic highlight.
    navigated: bool,
    highlight: usize,
    scroll: UniformListScrollHandle,
    /// Whether the sheet was last drawn wide enough for the preview.
    wide: bool,
}

impl SessionSheet {
    pub(super) fn search_id(&self) -> gpui::EntityId {
        self.search.entity_id()
    }

    pub(super) fn search_focus(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    /// Lays the listing out again for the search, highlighting the first match.
    fn arrange(&mut self, cx: &App) {
        let mut rows = Vec::new();
        self.export_error = None;
        self.matches.clear();
        {
            let query = self.search.read(cx).value().to_lowercase();
            let now = now_seconds();
            let offset = crate::monitor::local_offset(u64::try_from(now).unwrap_or_default());
            let mut heading = 0;
            for (index, item) in self.items.iter().enumerate() {
                if !item.matches(&self.filters, &query) {
                    continue;
                }
                let day = match self.order {
                    SessionOrder::Recent => item
                        .updated
                        .map_or(Day::Earlier, |updated| day_group(updated, now, offset))
                        .title(),
                    SessionOrder::ProjectFirst if item.in_project => "This project",
                    SessionOrder::ProjectFirst => "Other projects",
                };
                match rows.get_mut(heading) {
                    Some(SheetRow::Heading(group, count)) if *group == day => *count += 1,
                    _ => {
                        heading = rows.len();
                        rows.push(SheetRow::Heading(day, 1));
                    }
                }
                self.matches.push(rows.len());
                rows.push(SheetRow::Session(index));
            }
        }
        self.rows = Rc::new(rows);
        self.highlight = 0;
        self.navigated = false;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// The highlighted session.
    fn highlighted(&self) -> Option<&SessionItem> {
        match self.rows.get(*self.matches.get(self.highlight)?)? {
            SheetRow::Session(index) => self.items.get(*index),
            SheetRow::Heading(..) => None,
        }
    }

    /// Highlights match `position`, its day's heading brought into view with the first.
    fn highlight(&mut self, position: usize) {
        let Some(&row) = self.matches.get(position) else {
            return;
        };
        if self.highlight != position {
            self.export_error = None;
        }
        self.highlight = position;
        self.navigated = true;
        let row = if row > 0 && matches!(self.rows[row - 1], SheetRow::Heading(..)) {
            row - 1
        } else {
            row
        };
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
    }
}

impl CompiApp {
    /// Opens the session picker over chat `chat`'s pane, its search holding `query`,
    /// and reads the harness's sessions for it.
    pub(super) fn open_chat_sessions(
        &mut self,
        chat: &str,
        query: &str,
        order: SessionOrder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.menu = None;
        let search = cx.new(|cx| {
            let mut search =
                InputState::new(window, cx).placeholder("Search sessions, branches or projects");
            search.set_value(query.to_owned(), window, cx);
            search
        });
        let id = chat.to_owned();
        let events = cx.subscribe_in(
            &search,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(sheet) = this
                        .chat
                        .chats
                        .get_mut(&id)
                        .and_then(|model| model.sessions.as_mut())
                    {
                        sheet.arrange(cx);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.resume_highlighted_session(&id, window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        // A menu closing hands the keyboard back as the frame ends; the next frame
        // gives it to the search.
        let handle = search.focus_handle(cx);
        window.focus(&handle, cx);
        window.on_next_frame(move |window, cx| window.focus(&handle, cx));
        model.sessions = Some(SessionSheet {
            search,
            _events: events,
            order,
            filters: Vec::new(),
            filters_open: false,
            items: Rc::default(),
            loading: true,
            error: None,
            exporting: false,
            export_error: None,
            rows: Rc::default(),
            matches: Vec::new(),
            navigated: false,
            highlight: 0,
            scroll: UniformListScrollHandle::new(),
            wide: true,
        });
        self.read_chat_sessions(chat, cx);
    }

    /// Show saved threads without waiting for the agent to start. A late response
    /// must not update a picker that was closed and reopened on the same chat.
    fn read_chat_sessions(&mut self, chat: &str, cx: &mut Context<Self>) {
        let Some((_, content)) = self.chat_pane(chat) else {
            return;
        };
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let Some(sheet) = model.sessions.as_mut() else {
            return;
        };
        let top = match &model.repo {
            Repo::At { top, .. } => Some(top.clone()),
            _ => None,
        };
        sheet.loading = true;
        sheet.error = None;
        let request = sheet.search.entity_id();
        let host: SharedString = match self.target.ssh_host() {
            Some(host) => format!("SSH · {host}").into(),
            None if cfg!(windows) => "Windows".into(),
            None if cfg!(target_os = "macos") => "macOS".into(),
            None => "Linux".into(),
        };
        let order = sheet.order;
        let target = self.target.clone();
        let asked = chat.to_owned();
        let agent = cx.background_executor().spawn(async move {
            (|| -> crate::Result<_> { target.connect()?.chat_sessions(&asked) })()
                .map_err(|error| error.to_string())
        });
        let target = self.target.clone();
        let saved = cx.background_executor().spawn(async move {
            let threads = crate::gui::workspace::palette::fetch_threads(&target);
            let project = session_project(
                &content,
                top.as_deref(),
                threads.as_deref().unwrap_or_default(),
            );
            let items = threads.map(|threads| {
                let mut items = saved_sessions(threads, &project, &host);
                order_sessions(&mut items, order);
                items
            });
            (content, project, host, items)
        });
        cx.spawn(async move |this, cx| {
            let (content, project, host, items) = saved.await;
            let chat = &content.id;
            let active = this.update(cx, |this, cx| {
                let model = this.chat.chats.get_mut(chat)?;
                let sheet = model.sessions.as_mut().filter(|s| s.search.entity_id() == request)?;
                match items {
                    Ok(items) => sheet.items = Rc::new(items),
                    Err(error) => sheet.error = Some(format!("Could not read saved threads: {error}")),
                }
                sheet.arrange(cx);
                cx.notify();
                Some(())
            });
            if !matches!(active, Ok(Some(()))) { return; }
            let sessions = agent.await;
            this.update(cx, |this, cx| {
                let Some(model) = this.chat.chats.get_mut(chat) else { return };
                let Some(sheet) = model.sessions.as_mut().filter(|s| s.search.entity_id() == request) else { return };
                sheet.loading = false;
                match sessions {
                    Ok(sessions) => {
                        if sessions.is_empty() {
                            cx.notify();
                            return;
                        }
                        let selected = sheet.highlighted().filter(|_| sheet.navigated)
                            .and_then(|i| i.thread.as_ref()).map(|t| t.id.clone());
                        let items = Rc::make_mut(&mut sheet.items);
                        merge_sessions(items, sessions, &content, &project, &host);
                        order_sessions(items, sheet.order);
                        sheet.arrange(cx);
                        if let Some(id) = selected
                            && let Some(position) = sheet.matches.iter().position(|&row| {
                                matches!(sheet.rows[row], SheetRow::Session(index)
                                    if sheet.items[index].thread.as_ref().is_some_and(|t| t.id == id))
                            })
                        {
                            sheet.highlight(position);
                        }
                    }
                    Err(error) => sheet.error = Some(format!("Could not read agent sessions: {error}")),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Closes chat `chat`'s session picker, handing the keyboard back to its composer.
    fn close_chat_sessions(&mut self, chat: &str, window: &mut Window, cx: &mut App) {
        if let Some(model) = self.chat.chats.get_mut(chat) {
            model.sessions = None;
            let composer = model.composer.focus_handle(cx);
            window.focus(&composer, cx);
        }
    }

    /// Resumes the highlighted session of chat `chat`'s picker and closes it; the chat's
    /// own session only closes it, and another checkout's opens the thread holding it.
    fn resume_highlighted_session(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get(chat) else {
            return;
        };
        let Some(item) = model.sessions.as_ref().and_then(SessionSheet::highlighted) else {
            return;
        };
        let current = model
            .state
            .as_ref()
            .and_then(|state| state.session.as_deref());
        if item.resume_reason().is_some() {
            return;
        }
        let Some((_, source)) = self.chat_pane(chat) else {
            return;
        };
        if item.is_current(chat, current) {
            self.close_chat_sessions(chat, window, cx);
        } else if let Some(thread) = item.resume_target(&source) {
            self.close_chat_sessions(chat, window, cx);
            self.open_thread(thread, window, cx);
        } else {
            let session = item.info.id.clone();
            self.close_chat_sessions(chat, window, cx);
            self.resume_chat(chat, Some(session), window, cx);
        }
    }

    /// Exports the highlighted session of chat `chat`'s picker as Markdown, the picker
    /// staying open.
    fn export_highlighted_session(&mut self, chat: &str, cx: &mut Context<Self>) {
        let Some(sheet) = self
            .chat
            .chats
            .get_mut(chat)
            .and_then(|model| model.sessions.as_mut())
            .filter(|sheet| !sheet.exporting)
        else {
            return;
        };
        let Some(item) = sheet.highlighted() else {
            return;
        };
        let source = item.export_source(chat);
        sheet.exporting = true;
        sheet.export_error = None;
        let picker = (chat.to_owned(), sheet.search_id());
        self.save_export(source, Some(picker), cx);
    }

    /// A click on row `row` of chat `chat`'s picker: highlights its session, and resumes
    /// it when it was highlighted already (the second click of a double click too).
    fn click_chat_session(
        &mut self,
        chat: &str,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = self
            .chat
            .chats
            .get_mut(chat)
            .and_then(|model| model.sessions.as_mut())
        else {
            return;
        };
        let Some(position) = sheet.matches.iter().position(|&listed| listed == row) else {
            return;
        };
        if position == sheet.highlight
            && sheet
                .highlighted()
                .is_some_and(|item| item.resume_reason().is_none())
        {
            self.resume_highlighted_session(chat, window, cx);
            return;
        }
        sheet.highlight(position);
    }

    /// Keys of chat `chat`'s open picker: Up, Down, Page Up, Page Down, Home and End move
    /// the highlight, Enter resumes it, Escape closes the picker. Whether `key` was one.
    pub(super) fn chat_sessions_key(
        &mut self,
        chat: &str,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = &key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            return false;
        }
        match key.key.as_str() {
            "escape" => {
                self.close_chat_sessions(chat, window, cx);
                return true;
            }
            "enter" => {
                self.resume_highlighted_session(chat, window, cx);
                return true;
            }
            _ => {}
        }
        let Some(sheet) = self
            .chat
            .chats
            .get_mut(chat)
            .and_then(|model| model.sessions.as_mut())
        else {
            return false;
        };
        if key.key == "tab" {
            sheet.filters_open = !sheet.filters_open;
            cx.notify();
            return true;
        }
        let last = sheet.matches.len().saturating_sub(1);
        let position = match key.key.as_str() {
            "down" => (sheet.highlight + 1).min(last),
            "up" => sheet.highlight.saturating_sub(1),
            "pagedown" => (sheet.highlight + PAGE_ROWS).min(last),
            "pageup" => sheet.highlight.saturating_sub(PAGE_ROWS),
            "home" => 0,
            "end" => last,
            _ => return false,
        };
        sheet.highlight(position);
        true
    }

    /// The focused chat pane's session search has the keyboard.
    pub(in crate::gui::workspace) fn chat_sessions_search_has_keyboard(
        &self,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.focused_chat()
            .and_then(|model| model.sessions.as_ref())
            .is_some_and(|sheet| sheet.search_focus(cx).is_focused(window))
    }

    /// Keys in the focused chat pane's session search, before the field's own: the
    /// picker's ([`Self::chat_sessions_key`]).
    pub(in crate::gui::workspace) fn chat_sessions_search_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.chat_sessions_search_has_keyboard(window, cx) {
            return false;
        }
        let Some(chat) = self
            .focused_pane()
            .and_then(|pane| self.pane_chat_content(pane))
            .map(|chat| chat.id.clone())
        else {
            return false;
        };
        self.chat_sessions_key(&chat, key, window, cx)
    }

    /// The header's ⋯ button and its menu.
    pub(super) fn render_chat_menu(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = model.menu == Some(ChatMenu::Header);
        // Anchor below the whole header, not the smaller icon inside it.
        let trigger = div()
            .h(ui_rems(HEIGHT_TOOLBAR))
            .flex()
            .items_center()
            .child(
                icon_button("chat-menu-button", IconName::Ellipsis, "Chat actions").menu_open(open),
            );
        let entries = if open {
            Self::chat_menu_entries(chat, model, cx)
        } else {
            Vec::new()
        };
        let id = chat.id.clone();
        controls::menu("chat-menu", trigger, open, entries)
            .anchor(Anchor::TopRight)
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                this.set_chat_menu(&id, ChatMenu::Header, *open);
                cx.notify();
            }))
            .into_any_element()
    }

    fn chat_menu_entries(
        chat: &ChatContent,
        model: &ChatModel,
        cx: &Context<Self>,
    ) -> Vec<controls::MenuEntry> {
        let item =
            |label: &'static str,
             act: fn(&mut CompiApp, &str, &mut Window, &mut Context<CompiApp>)| {
                let id = chat.id.clone();
                controls::menu_item(
                    label,
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        act(this, &id, window, cx);
                        cx.notify();
                    }),
                )
            };
        let mut entries = vec![
            item("New session", |this, chat, window, cx| {
                this.resume_chat(chat, None, window, cx);
            })
            .icon(IconName::MessageSquarePlus)
            .into(),
            item("Resume…", |this, chat, window, cx| {
                this.open_chat_sessions(chat, "", SessionOrder::ProjectFirst, window, cx);
            })
            .icon(IconName::RotateCcwClock)
            .into(),
            item("Restart", |this, chat, window, cx| {
                this.set_chat_menu(chat, ChatMenu::Header, false);
                this.restart_chat(chat, window, cx);
            })
            .icon(IconName::RotateCw)
            .into(),
            item("Export as Markdown", |this, chat, _, cx| {
                this.set_chat_menu(chat, ChatMenu::Header, false);
                this.export_thread(chat, cx);
            })
            .icon(IconName::FileDown)
            .disabled_because(
                (!model.state.as_ref().is_some_and(|state| state.thread))
                    .then_some("Nothing to export before the first message"),
            )
            .into(),
        ];
        if chat.worktree.is_some() {
            let new_chat = chat.clone();
            let remove_chat = chat.clone();
            let menu_id_new = chat.id.clone();
            let menu_id_rm = chat.id.clone();
            entries.push(controls::MenuEntry::Separator);
            entries.push(
                controls::menu_item(
                    "New thread in this worktree",
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_chat_menu(&menu_id_new, ChatMenu::Header, false);
                        this.new_thread_in_worktree(&new_chat);
                        cx.notify();
                    }),
                )
                .icon(IconName::GitBranch)
                .into(),
            );
            entries.push(
                controls::menu_item(
                    "Remove worktree…",
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_chat_menu(&menu_id_rm, ChatMenu::Header, false);
                        this.remove_open_worktree(remove_chat.clone(), cx);
                        cx.notify();
                    }),
                )
                .icon(IconName::Trash)
                .into(),
            );
        }
        entries
    }

    /// The session picker over chat `chat`'s pane: a dimmed backdrop, a click on which
    /// closes it, under a sheet with the search, the list, the highlighted session's
    /// preview where there is room, and a fixed action row.
    pub(super) fn render_chat_sessions(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        sheet: &SessionSheet,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let query = sheet.search.read(cx).value();
        let highlighted = sheet.highlighted();
        // The sheet's width as last laid out decides the preview.
        let measure = {
            let (app, id, wide) = (cx.entity().downgrade(), chat.id.clone(), sheet.wide);
            gpui::canvas(
                move |bounds, window, cx| {
                    let fits = bounds.size.width
                        >= ui_rems(PREVIEW_MIN_WIDTH).to_pixels(window.rem_size());
                    if fits != wide {
                        cx.defer(move |cx| {
                            app.update(cx, |this, cx| {
                                if let Some(sheet) = this
                                    .chat
                                    .chats
                                    .get_mut(&id)
                                    .and_then(|model| model.sessions.as_mut())
                                {
                                    sheet.wide = fits;
                                    cx.notify();
                                }
                            })
                            .ok();
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        };
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_1()
            .pt_1()
            .pb_3()
            .border_b_1()
            .border_color(color(colors.line()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(ui_rems(34.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .bg(color(colors.sunken()))
                    .border_1()
                    .border_color(color(colors.line()))
                    .child(controls::glyph(IconName::Search, muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&sheet.search).appearance(false).cleanable(true)),
                    )
                    .when(sheet.loading, |field| field.child(controls::spinner(muted))),
            )
            .child(self.session_filters(&chat.id, sheet, cx));
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .pt_1()
                    .child(self.render_session_list(chat, model, sheet, &query, cx)),
            )
            .when_some(highlighted.filter(|_| sheet.wide), |body, item| {
                body.child(self.render_session_preview(item))
            });
        let (close, new, resume, export) = (
            chat.id.clone(),
            chat.id.clone(),
            chat.id.clone(),
            chat.id.clone(),
        );
        let export_reason = highlighted.is_none().then_some("Pick a session first");
        let new_session = text_button("chat-sessions-new", "New session")
            .header()
            .icon(IconName::Plus)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.close_chat_sessions(&new, window, cx);
                this.resume_chat(&new, None, window, cx);
                cx.notify();
            }));
        let export = text_button("chat-sessions-export", "Export")
            .header()
            .icon(IconName::FileDown)
            .detail("Save the selected session as Markdown in Downloads")
            .loading(sheet.exporting)
            .disabled_because(export_reason)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.export_highlighted_session(&export, cx);
                cx.notify();
            }));
        let actions = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                text_button("chat-sessions-close", "Cancel")
                    .header()
                    .ghost()
                    .key("escape")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.close_chat_sessions(&close, window, cx);
                        cx.notify();
                    })),
            )
            .child(
                text_button(
                    "chat-sessions-resume",
                    if highlighted.is_some_and(|item| item.thread.is_some()) {
                        "Open thread"
                    } else {
                        "Resume"
                    },
                )
                .primary()
                .header()
                .key("enter")
                .disabled_because(match highlighted {
                    None => Some("Pick a session first"),
                    Some(item) => item.resume_reason(),
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.resume_highlighted_session(&resume, window, cx);
                    cx.notify();
                })),
            );
        // Keep every button in the measured flex row, including when it wraps.
        let foot = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .px_1()
            .pt_3()
            .pb_1()
            .border_t_1()
            .border_color(color(colors.line()))
            .child(
                div()
                    .flex()
                    .flex_grow(1.)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(new_session)
                    .child(export),
            )
            .child(actions);
        let id = chat.id.clone();
        // A click in the sheet keeps the keyboard on its search, not the pane behind.
        let search = sheet.search_focus(cx);
        let bg = color(colors.background);
        let scrim = div()
            .id("chat-sessions-backdrop")
            .absolute()
            .inset_0()
            .p_3()
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.close_chat_sessions(&id, window, cx);
                    cx.notify();
                }),
            );
        let sheet_card = controls::menu_surface(cx)
            .id("chat-sessions")
            .relative()
            .w(ui_rems(SHEET_WIDTH))
            .max_w_full()
            .h(ui_rems(SHEET_HEIGHT))
            .max_h_full()
            .p_2()
            .gap_0()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&search, cx);
                cx.stop_propagation();
            })
            .child(measure)
            .child(head)
            .when(!sheet.filters.is_empty(), |card| {
                card.child(self.session_filter_chips(&chat.id, sheet, cx))
            })
            .when_some(
                sheet.error.as_ref().filter(|_| !sheet.loading),
                |card, error| {
                    let id = chat.id.clone();
                    card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .pt_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(muted)
                                    .child(error.clone()),
                            )
                            .child(text_button("chat-sessions-retry", "Retry").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.read_chat_sessions(&id, cx);
                                    cx.notify();
                                }),
                            )),
                    )
                },
            )
            .child(body)
            .when_some(sheet.export_error.as_ref(), |card, error| {
                card.child(div().px_2().py_1().text_color(muted).child(error.clone()))
            })
            .child(foot);
        super::super::motion::reveal(
            chat_element_id("chat-sessions-in", &chat.id),
            true,
            super::super::motion::PANEL,
            scrim,
            move |scrim, frame| {
                scrim
                    .bg(bg.opacity(MODAL_SCRIM_OPACITY * frame.progress))
                    .child(
                        sheet_card
                            .top(ui_rems(SHEET_SLIDE * (frame.progress - 1.0)))
                            .opacity(frame.progress),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }

    /// The picker's list, or what stands in for it: reading, a failure with Retry, no
    /// sessions, or none matching the search with Clear search.
    fn render_session_list(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        sheet: &SessionSheet,
        query: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let note = |text: String, action: Option<AnyElement>| {
            controls::empty_state(text, action, cx)
                .flex_1()
                .min_h_0()
                .into_any_element()
        };
        if sheet.matches.is_empty() {
            if sheet.loading {
                return note("Reading sessions…".to_owned(), None);
            }
            if !sheet.filters.is_empty() {
                let id = chat.id.clone();
                let clear = text_button("clear-session-filters", "Clear filters").on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.change_session_filter(&id, None, None, window, cx)
                    }),
                );
                return note(
                    "No sessions match these filters".to_owned(),
                    Some(clear.into_any_element()),
                );
            }
            if query.trim().is_empty() {
                return note("No earlier sessions".to_owned(), None);
            }
            let id = chat.id.clone();
            let clear = text_button("chat-sessions-clear", "Clear search").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    if let Some(sheet) = this
                        .chat
                        .chats
                        .get_mut(&id)
                        .and_then(|model| model.sessions.as_mut())
                    {
                        // Setting the value reports no change.
                        sheet
                            .search
                            .update(cx, |search, cx| search.set_value("", window, cx));
                        sheet.arrange(cx);
                    }
                    cx.notify();
                },
            ));
            return note(
                format!("No session matches “{}”", query.trim()),
                Some(clear.into_any_element()),
            );
        }
        let items = sheet.items.clone();
        let rows = sheet.rows.clone();
        let highlighted = sheet.matches.get(sheet.highlight).copied();
        let current = model.state.as_ref().and_then(|state| state.session.clone());
        let now = now_seconds();
        let id = chat.id.clone();
        uniform_list(
            "chat-sessions-list",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|row| match rows[row] {
                        SheetRow::Heading(day, count) => div()
                            .id(("chat-sessions-heading", row))
                            .w_full()
                            .h(ui_rems(SESSION_ROW))
                            .px_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(div().child(day))
                            .child(div().child(count.to_string()))
                            .into_any_element(),
                        SheetRow::Session(index) => {
                            let item = &items[index];
                            let lit = Some(row) == highlighted;
                            let here = item.is_current(&id, current.as_deref());
                            let dim = |text: gpui::Div| {
                                text.text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .text_color(muted)
                            };
                            let age = item.age(now);
                            let id = id.clone();
                            div()
                                .id(("chat-session", row))
                                .w_full()
                                .h(ui_rems(SESSION_ROW))
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_3()
                                .rounded(ui_rems(RADIUS_CONTROL))
                                .cursor_pointer()
                                .when(lit, |line| {
                                    line.bg(color(blend_rgb(colors.overlay(), colors.accent, 0.14)))
                                })
                                .when(!lit, |line| {
                                    line.hover(|s| s.bg(color(colors.surface_hover)))
                                })
                                .child(this.project_icon(Some(&item.project), ICON_MARK))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(item.label.clone()),
                                        )
                                        .child(dim(item.context_line(muted))),
                                )
                                .when(here && !item.missing, |line| {
                                    line.child(dim(div().flex_none()).child("current"))
                                })
                                .when(item.missing, |line| {
                                    line.child(dim(div().flex_none()).child("Missing checkout"))
                                })
                                .children(
                                    age.filter(|_| !item.missing)
                                        .map(|age| dim(div().flex_none()).child(age)),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.click_chat_session(&id, row, window, cx);
                                    cx.notify();
                                }))
                                .into_any_element()
                        }
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .flex_1()
        .min_h_0()
        .track_scroll(&sheet.scroll)
        .into_any_element()
    }

    /// The highlighted session in full: its label, where and when it was saved, its size,
    /// its first prompt and the end of its last reply.
    fn render_session_preview(&self, item: &SessionItem) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let block = |name: &'static str, text: Option<&String>| {
            text.filter(|text| !text.trim().is_empty()).map(|text| {
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(muted)
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                            .child(text.trim().to_owned()),
                    )
            })
        };
        let info = &item.info;
        let mut details = item
            .updated
            .and_then(|at| u64::try_from(at).ok())
            .map(crate::monitor::format_local_time)
            .or_else(|| info.updated.clone())
            .unwrap_or_default();
        if let Some(size) = info.size {
            if !details.is_empty() {
                details.push_str(" · ");
            }
            details.push_str(&size_label(size));
        }
        div()
            .id("chat-session-preview")
            .flex_none()
            .w(ui_rems(PREVIEW_WIDTH))
            .ml_2()
            .pl_4()
            .pr_2()
            .py_4()
            .border_l_1()
            .border_color(color(colors.line()))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(ui_rems(17.))
                            .line_height(ui_rems(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.label.clone()),
                    )
                    .child(div().child(item.place.clone()))
                    .when_some(item.branch.as_ref(), |header, branch| {
                        header.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(controls::glyph(IconName::GitBranch, muted))
                                .child(div().min_w_0().flex_1().child(branch.clone())),
                        )
                    })
                    .when(!details.is_empty(), |header| {
                        header.child(
                            div()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(muted)
                                .child(details),
                        )
                    }),
            )
            .when_some(item.resume_reason(), |preview, reason| {
                preview.child(div().text_color(muted).child(reason))
            })
            .children(block("Folder", info.folder.as_ref()))
            .children(block("First prompt", info.first_prompt.as_ref()))
            .children(block("Last reply", info.last_reply.as_ref()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::{ChatHarness, ChatWorktree, SessionCheckout};
    use compi_protocol::{ContentEnvironment, Project};
    use filters::Facet;

    #[test]
    fn session_times_read_as_ages() {
        assert_eq!(rfc3339_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_seconds("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            rfc3339_seconds("2000-03-01T01:00:00.250+01:00"),
            Some(951_868_800)
        );
        assert_eq!(rfc3339_seconds("yesterday"), None);
        let now = 951_868_800;
        assert_eq!(updated_label("2000-03-01T00:00:00Z", now + 30), "just now");
        assert_eq!(updated_label("2000-03-01T00:00:00Z", now + 7200), "2h ago");
        assert_eq!(
            updated_label("2000-03-01T00:00:00Z", now + 90 * 86_400),
            "2000-03-01"
        );
        assert_eq!(updated_label("soon", now), "soon");
    }

    #[test]
    fn sessions_group_by_local_day() {
        // 2000-03-01T00:00:00Z, and a minute after.
        let midnight = 951_868_800;
        let now = midnight + 60;
        assert_eq!(day_group(midnight, now, 0), Day::Today);
        assert_eq!(day_group(now + 600, now, 0), Day::Today);
        assert_eq!(day_group(midnight - 1, now, 0), Day::Yesterday);
        assert_eq!(day_group(midnight - 86_400, now, 0), Day::Yesterday);
        assert_eq!(day_group(midnight - 86_401, now, 0), Day::ThisWeek);
        // Six days back is this week, seven is earlier.
        assert_eq!(day_group(midnight - 5 * 86_400 - 1, now, 0), Day::ThisWeek);
        assert_eq!(day_group(midnight - 6 * 86_400 - 1, now, 0), Day::Earlier);
        // An hour west of UTC it is still 23:01 the day before, which began at 01:00 UTC.
        assert_eq!(day_group(midnight - 1800, now, -3600), Day::Today);
        assert_eq!(day_group(midnight - 82_800, now, -3600), Day::Today);
        assert_eq!(day_group(midnight - 82_801, now, -3600), Day::Yesterday);
        // An hour east, midnight UTC was 01:00 local, after local midnight.
        assert_eq!(day_group(midnight - 3600, now, 3600), Day::Today);
        assert_eq!(day_group(midnight - 3601, now, 3600), Day::Yesterday);
    }

    #[test]
    fn sessions_match_every_word_anywhere() {
        let session = ChatSessionInfo {
            checkout: None,
            id: "0193-ABC".to_owned(),
            title: Some("Fix login".to_owned()),
            updated: None,
            folder: Some("/work/app".to_owned()),
            size: None,
            first_prompt: Some("The login page\nhangs".to_owned()),
            last_reply: Some("Patched the OAuth callback".to_owned()),
        };
        let text = search_text(&session);
        assert!(text_matches(&text, ""));
        assert!(text_matches(&text, "oauth"));
        assert!(text_matches(&text, "login  fix"));
        assert!(text_matches(&text, "work abc"));
        assert!(text_matches(&text, "page hangs"));
        assert!(!text_matches(&text, "login logout"));
    }

    const REPO: &str = "/work/app";

    fn thread(id: &str, folder: &str, session: Option<&str>, branch: Option<&str>) -> ThreadInfo {
        let mut chat = crate::chat::new_chat(
            ChatHarness::Omp,
            ContentEnvironment::Host,
            folder.to_owned(),
            None,
        );
        chat.id = id.to_owned();
        chat.session = session.map(str::to_owned);
        chat.worktree = branch.map(|branch| ChatWorktree {
            repo: REPO.to_owned(),
            branch: branch.to_owned(),
        });
        ThreadInfo {
            checkout: None,
            chat,
            title: Some(format!("{id} title")),
            title_source: None,
            model: None,
            created_ms: 0,
            updated_ms: 1_000_000,
            activity: ThreadActivity::Idle,
            open: false,
            project: Some(Project {
                environment: ContentEnvironment::Host,
                root: REPO.to_owned(),
            }),
        }
    }

    fn listed(id: &str) -> ChatSessionInfo {
        ChatSessionInfo {
            checkout: None,
            id: id.to_owned(),
            title: None,
            updated: None,
            folder: Some(REPO.to_owned()),
            size: None,
            first_prompt: None,
            last_reply: None,
        }
    }

    fn matches(items: &[SessionItem], filters: &[Filter], query: &str) -> Vec<String> {
        items
            .iter()
            .filter(|item| item.matches(filters, &query.to_lowercase()))
            .map(|item| {
                item.thread
                    .as_ref()
                    .map_or(&item.info.id, |chat| &chat.id)
                    .clone()
            })
            .collect()
    }

    #[test]
    fn fresh_drafts_find_the_main_checkout_and_sibling_worktrees() {
        let mut sibling = thread("other", "/wt/b", Some("s-b"), Some("compi/login"));
        sibling.title = Some("  ".into());
        sibling.chat.harness = ChatHarness::Claude;
        let mut unrelated = thread("unrelated", "/other", Some("s-c"), None);
        unrelated.project.as_mut().unwrap().root = "/other".into();
        let threads = vec![
            thread("main", REPO, Some("s-main"), None),
            thread("a", "/wt/a", Some("s-a"), Some("compi/tests")),
            sibling,
            unrelated,
        ];
        for draft in [
            thread("draft", REPO, None, None),
            thread("draft", "/wt/a", None, None),
            thread("draft", "/wt/new", None, Some("compi/new")),
        ] {
            let project = session_project(&draft.chat, None, &threads);
            let mut items = saved_sessions(threads.clone(), &project, &"Linux".into());
            order_sessions(&mut items, SessionOrder::ProjectFirst);
            assert_eq!(
                matches(&items, &[], ""),
                ["main", "a", "other", "unrelated"]
            );
            let project_filter = Filter::new(Facet::Project, &items[0]);
            assert_eq!(
                matches(&items, &[project_filter], ""),
                ["main", "a", "other"]
            );
            assert_eq!(matches(&items, &[], "LOGIN app Claude"), ["other"]);
            assert_eq!(matches(&items, &[], "s-c"), ["unrelated"]);
            assert_eq!(items[2].label.as_ref(), "compi/login");
            assert_eq!(items[2].branch.as_deref(), Some("compi/login"));
            assert_eq!(items[2].project, items[0].project);
            assert!(items[0].branch.is_none());
            assert_eq!(items[2].thread.as_ref().unwrap().folder, "/wt/b");
        }
    }

    #[test]
    fn a_draft_inside_a_repo_matches_its_worktrees_even_before_a_main_thread_exists() {
        let mut worktree = thread("reviews", "/wt/r", Some("review"), Some("compi/review"));
        worktree.project = None;
        let draft = thread("new", "/work/app/src", None, None);
        let project = session_project(&draft.chat, Some(REPO), &[]);
        let items = saved_sessions(vec![worktree], &project, &"Linux".into());
        assert!(items[0].in_project);
        assert_eq!(matches(&items, &[], "review"), ["reviews"]);
    }

    #[test]
    fn agent_previews_enrich_the_correct_saved_thread_without_hiding_others() {
        let main = thread("owner", REPO, Some("shared"), None);
        let mut wsl = thread("linux", "/mnt/c/app", Some("shared"), None);
        wsl.chat.environment = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        wsl.project = Some(Project {
            environment: wsl.chat.environment.clone(),
            root: "/mnt/c/app".into(),
        });
        let project = main.project.as_ref().unwrap();
        let mut items = saved_sessions(
            vec![wsl, main.clone(), thread("offline", REPO, None, None)],
            project,
            &"Linux".into(),
        );
        let mut info = listed("shared");
        info.first_prompt = Some("OAuth redirect".into());
        merge_sessions(
            &mut items,
            vec![info, listed("external")],
            &main.chat,
            project,
            &"Linux".into(),
        );
        assert_eq!(
            matches(&items, &[Filter::new(Facet::Project, &items[1])], ""),
            ["owner", "offline", "external"]
        );
        assert_eq!(matches(&items, &[], "shared ubuntu"), ["linux"]);
        assert_eq!(matches(&items, &[], "owner OAuth"), ["owner"]);
        assert!(!items[0].is_current("owner", Some("shared")));
        assert!(items[1].is_current("owner", Some("shared")));
    }

    #[test]
    fn order_never_hides_another_project_and_filters_can_be_combined() {
        let mut local = thread("local", REPO, None, None);
        let project = local.project.clone().unwrap();
        local.checkout = Some(SessionCheckout {
            project: project.clone(),
            branch: Some("main".into()),
            linked: false,
            missing: false,
        });
        let mut linked = thread("linked", "/wt/a", Some("wt"), Some("topic"));
        linked.activity = ThreadActivity::Working;
        linked.updated_ms += 2000;
        let mut other = thread("other", "/other", None, None);
        other.project.as_mut().unwrap().root = "/other".into();
        other.updated_ms += 5000;
        let mut items = saved_sessions(vec![local, linked, other], &project, &"SSH · dev".into());
        order_sessions(&mut items, SessionOrder::Recent);
        assert_eq!(matches(&items, &[], ""), ["other", "linked", "local"]);
        order_sessions(&mut items, SessionOrder::ProjectFirst);
        assert_eq!(matches(&items, &[], ""), ["linked", "local", "other"]);
        assert_eq!(matches(&items, &[], "main"), ["local"]);
        let mut filters: Vec<_> = [
            Facet::Branch,
            Facet::Activity,
            Facet::Environment,
            Facet::Agent,
        ]
        .into_iter()
        .map(|facet| Filter::new(facet, &items[0]))
        .collect();
        assert_eq!(matches(&items, &filters, "topic"), ["linked"]);
        filters.push(Filter::new(Facet::Checkout, &items[1]));
        assert!(matches(&items, &filters, "").is_empty());
        assert_eq!(
            matches(&items, &[Filter::new(Facet::Checkout, &items[1])], ""),
            ["local"]
        );
    }

    #[test]
    fn cross_checkout_resume_keeps_location_and_missing_history_stays_exportable() {
        let mut saved = thread("removed", "/wt/old", Some("old"), Some("retired"));
        let project = saved.project.clone().unwrap();
        saved.checkout = Some(SessionCheckout {
            project: project.clone(),
            branch: Some("retired".into()),
            linked: true,
            missing: true,
        });
        let host = "Linux".into();
        let mut items = saved_sessions(vec![saved], &project, &host);
        let source = thread("source", "/wt/current", None, Some("current"));
        let mut external = listed("elsewhere");
        external.folder = Some("/different".into());
        external.checkout = Some(SessionCheckout {
            project: Project {
                root: "/different".into(),
                environment: ContentEnvironment::Host,
            },
            branch: Some("release".into()),
            linked: false,
            missing: false,
        });
        merge_sessions(&mut items, vec![external], &source.chat, &project, &host);
        assert_eq!(matches(&items, &[], "retired"), ["removed"]);
        assert!(items[0].resume_reason().is_some());
        assert!(
            matches!(items[0].export_source("source"), export::Source::Thread(id) if id == "removed")
        );
        assert!(!items[1].in_project && !items[1].linked);
        let target = items[1].resume_target(&source.chat).unwrap();
        assert_eq!(target.folder, "/different");
        assert_eq!(target.session.as_deref(), Some("elsewhere"));
        assert!(target.worktree.is_none());
        items[1].missing = true;
        assert!(items[1].resume_reason().is_some());
        let export::Source::Agent { chat, session } = items[1].export_source("source") else {
            panic!("agent-only transcript must remain exportable");
        };
        assert_eq!(chat, "source");
        assert_eq!(session.id, "elsewhere");
        assert_eq!(session.folder.as_deref(), Some("/different"));
    }
}
