//! Chat panes: a conversation with an agent harness that the daemon runs, shown in
//! a content pane or as a terminal's view. The chat (`PaneContent::Chat`) names the
//! harness, its folder and environment, and once the harness made one, its session, which
//! the pane keeps so a restarted daemon resumes it.
//!
//! A new chat starts as a draft (`draft`): its message box centred, nothing kept by the
//! daemon until its first prompt. From then on it is a thread the daemon keeps: closing
//! its pane or view ends its agent, and the palette's Threads opens it again
//! (`open_thread`) until it is deleted.
//!
//! The transcript lives in the daemon. While a pane shows a chat, a watcher of its own
//! (`watch_chat`, on Monitor's watching loop) keeps a connection that watches it:
//! `WatchChat` brings the whole state, then each change arrives in order. A failed
//! connection shows as reconnecting and is retried; the watcher stops [`LINGER`] after the
//! chat stops being shown. Sending, stopping, answering, settings, sessions and restarts
//! go over short connections of their own, off the UI thread, with errors shown in the
//! pane.
//!
//! Client state is per chat (`ChatModel`): the state as last reported, a row per entry
//! (`rows`: Markdown views, tool cards with their diffs, what the reader unfolded), the
//! transcript's scroll position, the composer's draft, attachments and completion, and
//! an open question's answers. It stays while the chat's pane or view is in the
//! workspace, shown or not; once neither is, the thread lives on in the daemon alone.
use super::monitor::watch::{self, LINGER, SlotChange, WatchEnd, WatchLink, WatchSlot};
use super::rem_scope::WithRemSize;
use super::*;
use crate::chat::now_ms;
use crate::gui::controls::{self, IconName, icon_button, text_button};
use compi_protocol::chat::{
    ChatAnswer, ChatAnswers, ChatApproval, ChatContent, ChatDelivery, ChatEntry, ChatEvent,
    ChatHarness, ChatImage, ChatLoginStep, ChatPermission, ChatPicks, ChatQuestion, ChatQueued,
    ChatSessionInfo, ChatState, ChatStatus, ChatWorktree, unnamed_worktree_branch,
};
use compi_protocol::{ContentEnvironment, ContentTab, FolderContent, GitScope, PaneContent};
use gpui::{
    AnyElement, ElementId, Entity, MouseButton, Pixels, ScrollStrategy, StyleRefinement,
    UniformListScrollHandle, WeakEntity, img, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::text::{TextView, TextViewMotion, TextViewState};
use gpui_component::{RopeExt as _, Sizable as _};
use std::rc::Rc;

mod composer;
mod composer_field;
mod draft;
mod export;
mod models;
mod plan_strip;
mod question;
mod rows;
mod run_review;
mod scroller;
mod search;
mod sessions;
mod sign_in;
mod status;
mod svg;
mod timeline;
mod transcript;

use composer::{CompiCommand, Completion, DraftImage, QueuedEdit, Recall, cost_label, fenced};
pub(in crate::gui) use draft::split_draft;
use draft::{DiscardNotice, Discarded, DraftReturn};
use models::{ModelPicker, PickerAnchor, PickerColumn};
use question::QuestionForm;
use rows::{ChatRow, RowFrame};
use scroller::TranscriptScroll;
use sessions::SessionSheet;
use transcript::TranscriptView;

/// The composer grows with its text between these many lines.
const COMPOSER_MIN_ROWS: usize = 1;
const COMPOSER_MAX_ROWS: usize = 8;
/// The chat pane's group, so the composer card lights up while files are dragged over
/// any part of the pane.
const CHAT_DROP_GROUP: &str = "chat-drop";
/// A prompt on its way shows a little faint until the daemon's transcript has it.
const PENDING_OPACITY: f32 = 0.6;
/// The keys that do the other of steering and queueing while a turn runs; see
/// `ChatModel::delivery`.
pub(super) const SECONDARY_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd+Enter"
} else {
    "Ctrl+Enter"
};

/// What a chat watcher reports, tagged with its chat and generation.
pub(in crate::gui) struct ChatUpdate {
    chat: Arc<str>,
    generation: u64,
    event: ChatWatchEvent,
}

impl ChatUpdate {
    /// Text streaming into an entry: its view redraws once it parsed the text, so the
    /// change needs no redraw of its own before then.
    pub(in crate::gui) fn streams_text(&self) -> bool {
        matches!(self.event, ChatWatchEvent::Changed(ChatEvent::Text { .. }))
    }
}

enum ChatWatchEvent {
    /// Watching: the chat's whole state. Boxed: it is several times the size of the rest.
    Watching(Box<ChatState>),
    Changed(ChatEvent),
    /// The connection failed or ended; the watcher retries.
    Failed(String),
}

/// How a chat's watcher stands.
#[derive(Hash)]
enum Link {
    Connecting,
    Live,
    /// Why the last connection failed; the watcher retries.
    Reconnecting(String),
}

/// The chat's menus and popovers; one is open at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ChatMenu {
    /// The header's ⋯ menu.
    Header,
    /// The model picker, which holds the chat's permissions too.
    Models,
    /// The other settings.
    More,
    /// The ⋯ menu on a new-thread draft's Open here list.
    OpenMore,
}

/// Whether the chat's folder is in a Git repository, read once: Open in diff needs one,
/// and a draft's header names its branch and changes.
enum Repo {
    Reading,
    /// Its top level, the branch checked out (`None` when detached or unborn), and how
    /// many files have changes (`truncated`: more than the listing holds).
    At {
        top: String,
        branch: Option<String>,
        changes: usize,
        truncated: bool,
    },
    None,
    /// A failed status read doesn't tell us whether a checkout is possible.
    Failed(SharedString),
}

/// Why Open in diff cannot act in a chat whose folder stands as `repo`.
fn diff_refusal(repo: &Repo) -> Option<&'static str> {
    match repo {
        Repo::At { .. } => None,
        Repo::Reading => Some("Checking for a Git repository"),
        Repo::None => Some("The chat's folder is not in a Git repository"),
        Repo::Failed(_) => Some("Could not read the Git repository"),
    }
}

/// A worktree handoff keeps the chat ID. Its workspace update and watcher
/// reset travel independently; never copy a session across that boundary.
/// A branch rename in the same checkout is the update we want to keep.
fn same_checkout(chat: &ChatContent, state: &ChatState) -> bool {
    chat.worktree.as_ref().map(|tree| &tree.repo) == state.worktree.as_ref().map(|tree| &tree.repo)
}

/// How many files `listing` has changes in: each path once, staged or not, leaving out
/// changes to line endings alone.
fn changed_files(listing: &compi_protocol::GitChanges) -> usize {
    let mut paths: Vec<&str> = listing
        .changes
        .iter()
        .filter(|change| !change.line_endings_only)
        .map(|change| change.path.as_str())
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths.len()
}

/// A prompt shown at the transcript's end before the daemon's transcript has it; its row
/// follows the entries' rows, and the daemon's entry for it takes that row's place.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    /// The entry the daemon adds for it.
    entry: ChatEntry,
    /// The send it came from (`ChatModel::take_sent`).
    send: u64,
    /// How many entries the transcript had when it was sent: its entry comes after them.
    after: usize,
    /// The daemon accepted it.
    accepted: bool,
}

impl Pending {
    /// Whether the daemon's prompt `text`, with `files` and `images`, is this one.
    fn is(&self, text: &str, files: &[String], images: &[String]) -> bool {
        matches!(
            &self.entry,
            ChatEntry::User { text: sent, files: sent_files, images: sent_images, .. }
                if sent == text && sent_files == files && sent_images == images
        )
    }
}

/// The pending prompt the daemon's new `entry` is: the first one it repeats.
fn pending_entry(pending: &[Pending], entry: &ChatEntry) -> Option<usize> {
    let ChatEntry::User {
        text,
        files,
        images,
        ..
    } = entry
    else {
        return None;
    };
    pending.iter().position(|sent| sent.is(text, files, images))
}

/// The pending prompts the daemon queued, in order, its queue going from `was` to `now`:
/// each prompt newly queued is the first pending one it repeats. They show in the queue.
fn queued_pending(pending: &[Pending], was: &[ChatQueued], now: &[ChatQueued]) -> Vec<usize> {
    let mut queued = Vec::new();
    for item in now
        .iter()
        .filter(|item| !was.iter().any(|old| old.id == item.id))
    {
        if let Some(at) = (0..pending.len()).find(|at| {
            !queued.contains(at) && pending[*at].is(&item.text, &item.files, &item.images)
        }) {
            queued.push(at);
        }
    }
    queued.sort_unstable();
    queued
}

/// The pending prompts a whole new state settles, in order: those its transcript holds
/// past the entries there were when each was sent, each entry one prompt; those its queue
/// holds; and those the daemon accepted, except while starting a new agent.
fn settled_pending(pending: &[Pending], state: &ChatState) -> Vec<usize> {
    let mut settled = vec![false; pending.len()];
    let mut claim = |text: &str, files: &[String], images: &[String], at: Option<usize>| {
        if let Some(found) = (0..pending.len()).find(|&found| {
            !settled[found]
                && at.is_none_or(|at| pending[found].after <= at)
                && pending[found].is(text, files, images)
        }) {
            settled[found] = true;
        }
    };
    for (at, entry) in state.entries.iter().enumerate() {
        if let ChatEntry::User {
            text,
            files,
            images,
            ..
        } = entry
        {
            claim(text, files, images, Some(at));
        }
    }
    for item in &state.queued {
        claim(&item.text, &item.files, &item.images, None);
    }
    // The worktree agent's Reset can arrive after the handoff was accepted
    // but before its first entry. The opening prompt is not in the queue.
    let opening =
        !state.thread && state.entries.is_empty() && matches!(state.status, ChatStatus::Starting);
    (0..pending.len())
        .filter(|&at| settled[at] || (pending[at].accepted && !opening))
        .collect()
}

/// A prompt taken from the composer and on its way, with what the composer gets back if
/// the daemon refuses it.
struct Unsent {
    send: u64,
    draft: SharedString,
    attachments: Vec<String>,
    images: Vec<DraftImage>,
}

/// What the composer holds once a refused prompt `sent` comes back to it, `typed` having
/// been typed since: the prompt, then what was typed.
fn restored_draft(sent: &str, typed: &str) -> String {
    if typed.trim().is_empty() {
        sent.to_owned()
    } else {
        format!("{}\n{typed}", sent.trim_end())
    }
}

/// What a request's outcome does to the composer.
enum FromComposer {
    /// Nothing: the request did not come from it.
    No,
    /// The question stays locked until the watcher retires it, unless the reply fails.
    Answer(u64),
    /// `draft` clears once accepted, unless the reader typed on (`ChatModel::clear_sent`).
    ClearOnAccept(SharedString),
    /// The prompt `ChatModel::take_sent` took as this send: let go once accepted, given
    /// back if refused.
    Sent(u64),
}

/// How streamed text fades in: over [`super::motion::stream_fade()`], opacity only, easing
/// out; at once while motion is reduced.
fn stream_motion() -> TextViewMotion {
    if super::motion::reduced() {
        return TextViewMotion::default();
    }
    TextViewMotion::default()
        .with_stream_fade(super::motion::stream_fade())
        // CSS's ease-out cubic, the curve of `motion::ease_out_cubic`.
        .with_stream_fade_easing(gpui_base::Easing::CubicBezier {
            x1: 0.33,
            y1: 1.0,
            x2: 0.68,
            y2: 1.0,
        })
}

/// Hashes `text` to a 64-bit key for non-allocating element and disclosure ids.
fn hash_str(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// An [`ElementId`] unique to `name` in chat `chat`.
pub(super) fn chat_element_id(name: &'static str, chat: &str) -> ElementId {
    ElementId::NamedInteger(name.into(), hash_str(chat))
}

/// An [`ElementId`] unique to `name` and `key` in chat `chat`.
pub(super) fn chat_keyed_element_id(name: &'static str, chat: &str, key: u64) -> ElementId {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    chat.hash(&mut hasher);
    key.hash(&mut hasher);
    ElementId::NamedInteger(name.into(), hasher.finish())
}

/// A transcript disclosure the reader just opened, fading in over [`super::motion::layout()`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Disclosure {
    /// A tool card's or thought's body at row `index`.
    RowBody(usize),
    /// The work revealed under a folded turn's line at row `index`.
    Turn(usize),
    /// The members revealed under a folded run's line at row `index`.
    Run(usize),
    /// A sub-agent card's list of agents at row `index`.
    AgentCard(usize),
    /// A sub-agent line's body on tool row `index`, keyed by hashed agent id.
    AgentLine(usize, u64),
}

/// Active disclosure fades for one chat transcript. Only user-triggered openings enter
/// here, so scrolled or newly streamed rows never replay and collapses stay instant.
#[derive(Clone, Debug, Default)]
pub(super) struct DisclosureFades {
    active: HashMap<Disclosure, super::motion::Tween>,
}

impl DisclosureFades {
    fn open(&mut self, key: Disclosure) {
        let now = Instant::now();
        self.active.retain(|_, tween| !tween.finished(now));
        if super::motion::reduced() {
            return;
        }
        let mut tween =
            super::motion::Tween::new(0.0, super::motion::layout(), super::motion::ease_out_cubic);
        tween.start(0.0, 1.0);
        self.active.insert(key, tween);
    }

    fn close(&mut self, key: &Disclosure) {
        self.active.remove(key);
    }

    /// The opacity for `key` at `now` while it is fading in; `None` once settled or with
    /// reduced motion.
    pub(super) fn opacity(&self, key: Disclosure, now: Instant) -> Option<f32> {
        if self.active.is_empty() || super::motion::reduced() {
            return None;
        }
        let tween = self.active.get(&key)?;
        let value = tween.value_at(now);
        (value < tween.target()).then_some(value)
    }

    /// Like [`Self::opacity`] for a sub-agent line, skipping hashing when nothing fades.
    pub(super) fn agent_line_opacity(
        &self,
        index: usize,
        agent: &str,
        now: Instant,
    ) -> Option<f32> {
        if self.active.is_empty() || super::motion::reduced() {
            return None;
        }
        self.opacity(Disclosure::AgentLine(index, hash_str(agent)), now)
    }

    /// Some opened disclosure is still fading in at `now`.
    fn moving(&self, now: Instant) -> bool {
        !self.active.is_empty()
            && !super::motion::reduced()
            && self.active.values().any(|tween| !tween.finished(now))
    }
}

/// One chat's client state.
struct ChatModel {
    /// What the watcher asks the daemon for: the pane's chat, its session kept current.
    watched: Arc<Mutex<ChatContent>>,
    slot: WatchSlot,
    link: Link,
    /// The chat as the daemon last reported it; `None` before its first report.
    state: Option<ChatState>,
    /// One per entry of `state`, then one per `pending` prompt.
    rows: Rc<Vec<ChatRow>>,
    /// Prompts shown before the daemon's transcript has them, in the order sent.
    pending: Vec<Pending>,
    /// The prompt on its way, which a refusal gives back to the composer.
    unsent: Option<Unsent>,
    /// Prompts sent so far, numbering each send.
    sends: u64,
    /// How each entry shows: folded into its turn's or run's line, or as itself.
    plan: Rc<Vec<timeline::Shown>>,
    /// The turns and runs of calls the reader unfolded.
    unfolded: timeline::Unfolded,
    /// Disclosures the reader just opened, fading in over `motion::layout()`.
    disclosures: Rc<DisclosureFades>,
    scroller: TranscriptScroll,
    /// The transcript as a view of its own, drawn again only when what it shows changed.
    transcript: Entity<TranscriptView>,
    /// Counts changes to what the transcript draws that its stamp does not hold: its
    /// rows, how they fold, the pending prompts, a scroll by key; see
    /// `CompiApp::transcript_shows`. Each is followed by a notify of the window.
    transcript_rev: u64,
    composer: Entity<TextareaState>,
    _composer_events: Subscription,
    /// Keyboard focus of the pane; the composer and the transcript's text sit inside it.
    focus: FocusHandle,
    /// The folder, as tool cards name paths relative to it and as the header shows it.
    folder: String,
    folder_label: SharedString,
    /// Files to attach to the next prompt: absolute paths in the chat's environment.
    attachments: Vec<String>,
    /// Images to send with the next prompt, read where they were picked.
    images: Vec<DraftImage>,
    /// Up and Down walking earlier prompts.
    recall: Option<Recall>,
    /// The queued prompt open in the composer for editing.
    editing: Option<QueuedEdit>,
    /// The `/` command or `@` file list over the composer.
    completion: Option<Completion>,
    /// The draft Escape closed the completion on: it stays closed until the draft changes.
    dismissed: Option<SharedString>,
    /// The latest file search; earlier replies are dropped.
    file_request: u64,
    menu: Option<ChatMenu>,
    /// The model picker's search and highlights, while it is open.
    picker: Option<ModelPicker>,
    /// The session picker over the pane, while open.
    sessions: Option<SessionSheet>,
    /// Multi-file diff review modal opened from a folded turn or work run.
    run_review: Option<run_review::RunReviewModal>,
    /// Floating `Ctrl+F` in-chat find bar, while open.
    find: Option<search::ChatFind>,
    /// Inline `Ctrl+R` fuzzy prompt recall popup above the composer, while open.
    recall_popup: Option<search::PromptRecall>,
    repo: Repo,
    /// The answers being given to the open question.
    question: Option<QuestionForm>,
    /// Requests on their way.
    requests: usize,
    /// Why the last request failed.
    error: Option<String>,
    /// The session last sent to the daemon as the pane's.
    session_sent: Option<String>,
    /// The worktree last sent to the daemon as the pane's, its branch renamed.
    worktree_sent: Option<ChatWorktree>,
    /// Where the composer card was last drawn (window coordinates), for the model picker.
    picker_anchor: Rc<PickerAnchor>,
    /// The permissions this chat's harness starts with, picked in its model picker;
    /// `None` follows Settings → Agents → Approvals. The watcher passes it on.
    approval: Arc<Mutex<Option<ChatApproval>>>,
    /// What its new sessions start on, which the watcher's next `WatchChat` passes on:
    /// what Compi remembers of its harness, on its project's model (see
    /// `LoadedConfig::new_session_picks`); kept current before each frame.
    start: Arc<Mutex<ChatPicks>>,
    /// The providers list (`/providers`) shows above the message box.
    providers_open: bool,
    agents_open: bool,
    plan_strip: plan_strip::PlanStrip,
    status_bounds: Rc<status::Geometry>,
    figure_preview: Option<rows::mermaid::FigurePreview>,
    /// The update the user dismissed; its card stays hidden while the daemon shows it.
    update_seen: Option<compi_protocol::chat::ChatAgentUpdate>,
    /// A draft's column width, from its pane's width as last drawn; zero until then.
    draft_width: Rc<std::cell::Cell<Pixels>>,
    /// A listing for the draft's base branch menu is on its way.
    draft_branches_loading: bool,
}

/// The chats of this window.
#[derive(Default)]
pub(in crate::gui) struct ChatUi {
    chats: HashMap<String, ChatModel>,
    /// A redraw is due for a working chat's elapsed times.
    ticking: bool,
    /// Settings → Agents → Approvals, which each watcher's next `WatchChat` passes on.
    approval: Arc<Mutex<ChatApproval>>,
    /// Text for each chat's draft (terminal text sent to it), until the chat has client
    /// state.
    pending: HashMap<String, String>,
    /// The permissions picked for a draft that started again as another chat (another
    /// agent or project), until that chat has client state.
    carried_approvals: HashMap<String, ChatApproval>,
    /// A draft with typed text that a close on its way to the daemon throws away.
    discarding: Option<(MutationId, Discarded)>,
    /// Git removal waits for the daemon to acknowledge this chat's close.
    removing_worktree: Option<Box<(MutationId, ChatContent, bool)>>,
    /// "Draft discarded · Undo", while it shows.
    discarded: Option<DiscardNotice>,
    /// Panes an "Open here" pick put in a draft's place, each with that draft: an arrow
    /// at the pane's top left goes back to a new thread while the pane shows the pick.
    returns: HashMap<PaneId, DraftReturn>,
    /// An "Open here" pick on its way to the daemon, whose receipt names its new pane.
    returning: Option<(MutationId, DraftReturn)>,
    /// The agents installed in each environment, as a draft's model picker last asked;
    /// an empty list while the answer is on its way.
    agents: HashMap<ContentEnvironment, Vec<ChatHarness>>,
    /// The models each agent listed last, in any chat of any window; Settings → Projects
    /// offers them for a project's new threads.
    listed: crate::listed_models::ListedModels,
    /// The model picker of Settings → Projects' New threads, while open.
    project_picker: Option<models::ProjectPicker>,
}

impl ChatUi {
    /// A new window's chats, with the agents' model lists Compi kept.
    pub(in crate::gui) fn new() -> Self {
        Self {
            listed: crate::listed_models::ListedModels::load(),
            ..Self::default()
        }
    }

    /// A draft started again as chat `id` (another agent or project) keeps what was
    /// typed, `text`, and the permissions picked for it, `approval`, once `id` has
    /// client state.
    fn carry_draft(&mut self, id: String, text: String, approval: Option<ChatApproval>) {
        if let Some(approval) = approval {
            self.carried_approvals.insert(id.clone(), approval);
        }
        if !text.trim().is_empty() {
            self.pending.insert(id, text);
        }
    }
}

/// Every chat in `node` with its pane: content panes, and terminal views on either side.
fn chat_leaves<'a>(node: &'a LayoutNode, output: &mut Vec<(&'a PaneId, &'a ChatContent)>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            chat_leaves(first, output);
            chat_leaves(second, output);
        }
        leaf => {
            if let (Some(pane_id), Some(PaneContent::Chat(chat))) =
                (leaf.leaf_pane(), leaf.content())
            {
                output.push((pane_id, chat));
            }
        }
    }
}

/// A terminal keeps its shell, a split keeps its siblings, and a lone content
/// pane must close its tab: the daemon only accepts RemovePane for a split.
fn worktree_close(
    layout: &LayoutNode,
    tab: Option<&TabId>,
    chat: &str,
) -> Option<WorkspaceMutation> {
    if let LayoutNode::Split { first, second, .. } = layout {
        return worktree_close(first, None, chat).or_else(|| worktree_close(second, None, chat));
    }
    if !matches!(layout.content(), Some(PaneContent::Chat(content)) if content.id == chat) {
        return None;
    }
    let pane_id = layout.leaf_pane()?.clone();
    Some(if layout.surface_id().is_some() {
        WorkspaceMutation::CloseView { pane_id }
    } else if let Some(tab) = tab {
        WorkspaceMutation::RemoveTab {
            tab_id: tab.clone(),
        }
    } else {
        WorkspaceMutation::RemovePane { pane_id }
    })
}

/// The agent's own mark, in its colours (`controls::agent_mark_path`).
pub(super) fn harness_mark(harness: ChatHarness) -> &'static str {
    static MARKS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        ChatHarness::ALL
            .into_iter()
            .map(|harness| -> &'static str { controls::agent_mark_path(harness).leak() })
            .collect()
    });
    MARKS[harness as usize]
}

/// `folder` shortened to its last two names.
pub(super) fn folder_label(folder: &str) -> SharedString {
    let names: Vec<&str> = folder
        .split(['/', '\\'])
        .filter(|name| !name.is_empty())
        .collect();
    match names.as_slice() {
        [.., parent, name] if names.len() > 2 => format!("…/{parent}/{name}").into(),
        _ => folder.to_owned().into(),
    }
}

/// A span of `ms` milliseconds as the transcript shows it: `0.4s`, `12s`, `1m 05s`.
fn duration_label(ms: u64) -> String {
    if ms < 10_000 {
        return format!("{:.1}s", ms as f64 / 1000.0);
    }
    let seconds = ms / 1000;
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

/// The daemon names threads. Never flash a prompt between Entry and Title.
fn chat_title(state: &ChatState) -> Option<String> {
    state
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// What Esc in a chat does once its completion list, pickers and menus are closed: it
/// drops the queued prompt being edited, else with the draft `empty` answers a waiting
/// `permission` with its reject option, else stops the turn while one is `working`, else
/// nothing. Esc never leaves the chat: the keyboard stays where it is and the pane never
/// shows its shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatEscape {
    EndQueuedEdit,
    Reject,
    Stop,
    Nothing,
}

fn chat_escape(editing: bool, empty: bool, permission: bool, working: bool) -> ChatEscape {
    if editing {
        ChatEscape::EndQueuedEdit
    } else if empty && permission {
        ChatEscape::Reject
    } else if working {
        ChatEscape::Stop
    } else {
        ChatEscape::Nothing
    }
}

/// Whether `key` pastes into a chat: Ctrl+V (Cmd+V on macOS), and with Shift whether the
/// text is typed in whatever its length.
fn chat_paste_key(key: &Keystroke) -> Option<bool> {
    let modifiers = &key.modifiers;
    let paste_modifier = if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    };
    (key.key == "v" && paste_modifier && !modifiers.alt).then_some(modifiers.shift)
}

/// Tokens as the footer shows them: `950`, `31k`, `1.2M`.
fn token_label(tokens: u64) -> String {
    let scaled = |value: u64, unit: u64, suffix: &str| {
        if value < unit * 10 && !value.is_multiple_of(unit) {
            format!("{:.1}{suffix}", value as f64 / unit as f64)
        } else {
            format!("{}{suffix}", value / unit)
        }
    };
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => scaled(tokens, 1_000, "k"),
        _ => scaled(tokens, 1_000_000, "M"),
    }
}

impl ChatModel {
    /// The harness the chat talks to.
    fn harness(&self) -> ChatHarness {
        self.state.as_ref().map_or_else(
            || {
                self.watched
                    .lock()
                    .map(|chat| chat.harness)
                    .unwrap_or_default()
            },
            |state| state.harness,
        )
    }

    /// What the transcript draws changed; see `transcript_rev`.
    fn touch_transcript(&mut self) {
        self.transcript_rev += 1;
    }

    /// Whether the chat `chat` (this model's) is still a draft: nothing sent yet. A first
    /// prompt on its way already shows the transcript.
    fn draft(&self, chat: &ChatContent) -> bool {
        self.pending.is_empty() && draft::is_draft(self.state.as_ref(), chat.session.as_deref())
    }

    /// The permissions picked for this chat; `None` follows Settings → Agents → Approvals.
    fn chosen_approval(&self) -> Option<ChatApproval> {
        self.approval.lock().ok().and_then(|approval| *approval)
    }

    /// The permissions the harness starts with: the chat's pick, else `default`
    /// (Settings → Agents → Approvals).
    fn approval(&self, default: ChatApproval) -> ChatApproval {
        self.chosen_approval().unwrap_or(default)
    }

    /// How Enter, or with `secondary` Ctrl/Cmd+Enter, hands the draft over. While a turn
    /// runs, Enter steers it or queues after it as `enter` says and the secondary key does
    /// the other; otherwise Enter starts the next turn and the secondary key queues.
    fn delivery(&self, secondary: bool, enter: crate::config::ChatEnter) -> ChatDelivery {
        let working = self.state.as_ref().is_some_and(ChatState::working);
        let queue = if working {
            secondary != (enter == crate::config::ChatEnter::Queue)
        } else {
            secondary
        };
        if queue {
            ChatDelivery::Queue
        } else if working {
            ChatDelivery::Steer
        } else {
            ChatDelivery::Prompt
        }
    }

    /// Why a prompt cannot be handed over as `delivery` now.
    fn send_refusal(&self, delivery: ChatDelivery) -> Option<&'static str> {
        if self.requests > 0 {
            return Some("Wait for the last request to finish");
        }
        let Some(state) = &self.state else {
            return Some(match self.link {
                Link::Reconnecting(_) => "Reconnecting to the daemon",
                Link::Connecting | Link::Live => "Connecting to the chat",
            });
        };
        match (&state.status, delivery) {
            (ChatStatus::Ready, _)
            | (ChatStatus::Starting, ChatDelivery::Queue)
            | (ChatStatus::Working { .. }, ChatDelivery::Steer | ChatDelivery::Queue) => None,
            (ChatStatus::Starting, _) => Some("Wait for the chat to start"),
            (ChatStatus::Working { .. }, ChatDelivery::Prompt) => {
                Some("Wait for the reply, or stop it")
            }
            (ChatStatus::Failed { .. }, _) => Some("Restart the chat first"),
        }
    }

    /// Takes the chat's whole state. Entries that only went on keep their rows (their
    /// views grow, what the reader unfolded stays), so a reconnect keeps the transcript
    /// where the reader is; anything else starts the transcript over. Pending prompts the
    /// state settles go; the rest stay at the end.
    fn adopt(&mut self, state: ChatState, cx: &mut App) {
        self.touch_transcript();
        self.remove_pending_at(settled_pending(&self.pending, &state));
        let old = self
            .state
            .as_ref()
            .map_or(&[][..], |state| state.entries.as_slice());
        let new = state.entries.as_slice();
        let rows = Rc::make_mut(&mut self.rows);
        let pending = rows.split_off(rows.len() - self.pending.len());
        let kept = rows.len() == old.len()
            && old.len() <= new.len()
            && old
                .iter()
                .zip(new)
                .all(|(was, now)| rows::continues(was, now));
        if kept {
            for (index, (was, now)) in old.iter().zip(new).enumerate() {
                if was == now {
                    continue;
                }
                rows::update_row(&mut rows[index], was, now, &self.folder, cx);
                self.scroller.remeasure_row(index);
            }
            let added = new.len() - old.len();
            rows.extend(
                new[old.len()..]
                    .iter()
                    .map(|entry| rows::chat_row(entry, &self.folder, cx)),
            );
            if added > 0 {
                self.scroller.insert(old.len(), added);
            }
        } else {
            *rows = new
                .iter()
                .map(|entry| rows::chat_row(entry, &self.folder, cx))
                .collect();
            self.scroller.reset(rows.len() + pending.len());
            self.unfolded = timeline::Unfolded::default();
            self.figure_preview = None;
            self.agents_open = false;
            self.plan_strip.close();
            self.disclosures = Rc::default();
        }
        rows.extend(pending);
        self.state = Some(state);
        self.replan();
    }

    /// Works out again how entries show (a turn settled, a call came in, the reader
    /// unfolded something), laying out again each row that changed and drawing the
    /// transcript again when any did.
    fn replan(&mut self) {
        let Some(state) = &self.state else {
            return;
        };
        let permission = state
            .permission
            .as_ref()
            .and_then(|permission| permission.tool.as_deref());
        self.unfolded.decision = state.question.is_some() || state.permission.is_some();
        if self.unfolded.decision || matches!(state.status, ChatStatus::Failed { .. }) {
            self.plan_strip.close();
            self.agents_open = false;
            self.figure_preview = None;
        }
        if self.agents_open && !state.entries.iter().any(|entry|
            matches!(entry, ChatEntry::Tool(t) if t.agents.iter().any(|a| a.status.is_open()))
        ) {
            self.agents_open = false;
        }
        if self.find.is_none()
            && let Some(index) = self.unfolded.revealed
            && !matches!(
                state.entries.get(index),
                Some(ChatEntry::Thought { ended_ms: None, .. })
            )
            && !matches!(state.entries.get(index), Some(ChatEntry::Tool(t)) if t.status.is_open())
        {
            self.unfolded.revealed = None;
        }
        let plan = timeline::plan(&state.entries, state.working(), permission, &self.unfolded);
        for (index, (was, now)) in self.plan.iter().zip(&plan).enumerate() {
            if was != now {
                self.scroller.remeasure_row(index);
            }
        }
        if *self.plan != plan {
            self.transcript_rev += 1;
        }
        self.plan = Rc::new(plan);
    }

    /// Unfolds the turn, run of calls and sub-agent card that fold entry `index` away.
    fn reveal(&mut self, index: usize) {
        self.unfolded.revealed = Some(index);
        self.replan();
    }

    /// Applies one change, as the daemon did before sending it.
    fn apply(&mut self, event: ChatEvent, cx: &mut App) {
        if let ChatEvent::Reset { state } = event {
            self.adopt(*state, cx);
            return;
        }
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if transcript::changes_transcript(&event) {
            self.transcript_rev += 1;
        }
        match event {
            ChatEvent::Entry { entry } => {
                let at = state.entries.len();
                let rows = Rc::make_mut(&mut self.rows);
                match pending_entry(&self.pending, &entry) {
                    // The daemon's entry for a pending prompt takes its row, drawn as is.
                    Some(found) => {
                        let sent = self.pending.remove(found);
                        if found > 0 {
                            let row = rows.remove(at + found);
                            rows.insert(at, row);
                            self.scroller.remove(at + found, 1);
                            self.scroller.insert(at, 1);
                        }
                        rows::update_row(&mut rows[at], &sent.entry, &entry, &self.folder, cx);
                        self.scroller.remeasure_row(at);
                    }
                    None => {
                        rows.insert(at, rows::chat_row(&entry, &self.folder, cx));
                        self.scroller.insert(at, 1);
                    }
                }
                state.entries.push(entry);
            }
            ChatEvent::Text { index, text } => {
                let mut live_thought = false;
                if let Some(row) = Rc::make_mut(&mut self.rows).get_mut(index) {
                    row.push_raw(&text);
                    live_thought = row.is_live_thought();
                    if let Some(view) = row.text_view() {
                        let motion = stream_motion();
                        view.update(cx, |view, cx| {
                            view.set_motion(motion);
                            view.push_str(&text, cx);
                        });
                        self.scroller.remeasure_row(index);
                    }
                }
                state.apply(ChatEvent::Text { index, text });
                if live_thought {
                    self.touch_transcript();
                }
                // Text that streams in changes no entry's place in a fold.
                return;
            }
            ChatEvent::Replace { index, entry } => {
                if let (Some(was), Some(row)) = (
                    state.entries.get(index),
                    Rc::make_mut(&mut self.rows).get_mut(index),
                ) {
                    rows::update_row(row, was, &entry, &self.folder, cx);
                    self.scroller.remeasure_row(index);
                }
                state.apply(ChatEvent::Replace { index, entry });
            }
            // A pending prompt the daemon queued shows in the queue instead.
            ChatEvent::Queued { queued } => {
                let moved = queued_pending(&self.pending, &state.queued, &queued);
                state.apply(ChatEvent::Queued { queued });
                self.remove_pending_at(moved);
            }
            // A turn that ended owes no entry to the prompts it accepted: one it never
            // took goes on in a turn of its own, with an entry of its own. A chat that
            // only finished starting still owes its first prompt's.
            ChatEvent::Status { status } => {
                let ended = state.working() && !matches!(status, ChatStatus::Working { .. });
                state.apply(ChatEvent::Status { status });
                if ended {
                    let accepted = (0..self.pending.len())
                        .filter(|&at| self.pending[at].accepted)
                        .collect();
                    self.remove_pending_at(accepted);
                }
            }
            event => state.apply(event),
        }
        self.replan();
    }

    /// Whether a prompt handed over as `delivery` goes into the transcript at once: a
    /// prompt, and a steer (a harness that cannot steer queues it, and `ChatEvent::Queued`
    /// moves it to the queue). A queued prompt shows in the queue first.
    fn shows_at_once(delivery: ChatDelivery) -> bool {
        matches!(delivery, ChatDelivery::Prompt | ChatDelivery::Steer)
    }

    /// Takes the composer's prompt, `draft`, as sent, at once: the composer and its
    /// attachments clear, and with `shown` the prompt shows at the transcript's end, the
    /// transcript gliding to it, until the daemon's entry for it takes its place. The
    /// send's number answers for the request's outcome.
    fn take_sent(
        &mut self,
        draft: SharedString,
        shown: Option<ChatEntry>,
        window: &mut Window,
        cx: &mut App,
    ) -> u64 {
        self.plan_strip.close();
        self.agents_open = false;
        self.sends += 1;
        let send = self.sends;
        self.unsent = Some(Unsent {
            send,
            draft,
            attachments: std::mem::take(&mut self.attachments),
            images: std::mem::take(&mut self.images),
        });
        self.composer.update(cx, |composer, cx| {
            composer.set_value(String::new(), window, cx);
        });
        self.recall = None;
        self.completion = None;
        if let Some(entry) = shown {
            let at = self.rows.len();
            Rc::make_mut(&mut self.rows).push(rows::chat_row(&entry, &self.folder, cx));
            self.pending.push(Pending {
                entry,
                send,
                after: at - self.pending.len(),
                accepted: false,
            });
            self.scroller.insert(at, 1);
            self.scroller.follow();
            self.touch_transcript();
        }
        send
    }

    /// The daemon accepted send `send`: its images are let go, and its pending prompt
    /// waits for its entry.
    fn sent(&mut self, send: u64, cx: &mut App) {
        if let Some(unsent) = self.unsent.take_if(|unsent| unsent.send == send) {
            for image in &unsent.images {
                image.release(cx);
            }
        }
        if let Some(pending) = self.pending.iter_mut().find(|pending| pending.send == send) {
            pending.accepted = true;
        }
    }

    /// The daemon refused send `send`: its pending prompt goes, and the composer gets the
    /// prompt back, before anything typed since, with its attachments.
    fn unsend(&mut self, send: u64, window: &mut Window, cx: &mut App) {
        if let Some(at) = self.pending.iter().position(|pending| pending.send == send) {
            self.remove_pending(at);
        }
        let Some(unsent) = self.unsent.take_if(|unsent| unsent.send == send) else {
            return;
        };
        let text = restored_draft(&unsent.draft, &self.composer.read(cx).value());
        self.composer.update(cx, |composer, cx| {
            composer.set_value(text, window, cx);
        });
        let mut attachments = unsent.attachments;
        for path in std::mem::take(&mut self.attachments) {
            if !attachments.contains(&path) {
                attachments.push(path);
            }
        }
        self.attachments = attachments;
        let mut images = unsent.images;
        images.append(&mut self.images);
        self.images = images;
    }

    /// Pending prompt `at` goes, with its row.
    fn remove_pending(&mut self, at: usize) {
        let row = self.rows.len() - self.pending.len() + at;
        Rc::make_mut(&mut self.rows).remove(row);
        self.pending.remove(at);
        self.scroller.remove(row, 1);
        self.touch_transcript();
    }

    /// The pending prompts at `ats` (ascending) go, with their rows.
    fn remove_pending_at(&mut self, ats: Vec<usize>) {
        for at in ats.into_iter().rev() {
            self.remove_pending(at);
        }
    }

    /// Clears the composer and its attachments after `draft` was sent, unless the reader
    /// typed on meanwhile; a saved queued edit brings back the draft it set aside.
    fn clear_sent(&mut self, draft: &SharedString, window: &mut Window, cx: &mut App) {
        if self.composer.read(cx).value() != *draft {
            return;
        }
        for image in self.images.drain(..) {
            image.release(cx);
        }
        self.attachments.clear();
        if !self.end_queued_edit(window, cx) {
            self.composer.update(cx, |composer, cx| {
                composer.set_value(String::new(), window, cx);
            });
        }
        self.recall = None;
        self.completion = None;
    }

    /// Ends the queued edit, if one is open: the draft and attachments it set aside come
    /// back. Whether one was open.
    fn end_queued_edit(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let Some(edit) = self.editing.take() else {
            return false;
        };
        self.composer.update(cx, |composer, cx| {
            composer.set_value(edit.draft, window, cx);
        });
        for image in self.images.drain(..) {
            image.release(cx);
        }
        self.attachments = edit.attachments;
        self.images = edit.images;
        self.completion = None;
        true
    }
}

/// The permissions a watcher's `WatchChat` starts the harness with: the chat's own, when
/// its draft set them, else Settings → Agents → Approvals.
struct WatchApproval {
    chosen: Arc<Mutex<Option<ChatApproval>>>,
    default: Arc<Mutex<ChatApproval>>,
}

impl WatchApproval {
    /// The permissions as they are now; `None` once a lock is poisoned.
    fn get(&self) -> Option<ChatApproval> {
        let chosen = *self.chosen.lock().ok()?;
        chosen.or_else(|| self.default.lock().ok().map(|approval| *approval))
    }
}

/// Starts the watcher of chat `id`: each connection watches `chat` as it is then, so a
/// session the pane learned resumes after a daemon restart, with `approval` and what a
/// new session starts on (`picks`) as they are then.
fn watch_chat(
    link: WatchLink,
    id: Arc<str>,
    chat: Arc<Mutex<ChatContent>>,
    approval: WatchApproval,
    picks: Arc<Mutex<ChatPicks>>,
    generation: u64,
    stop: mpsc::Receiver<()>,
) {
    thread::spawn(move || {
        let send = |event| {
            link.sender.send(UiEvent::Chat(ChatUpdate {
                chat: id.clone(),
                generation,
                event,
            }))
        };
        watch::run(
            &link,
            &stop,
            |error| send(ChatWatchEvent::Failed(error)),
            |client| {
                let Ok(content) = chat.lock().map(|chat| chat.clone()) else {
                    return WatchEnd::Stopped;
                };
                let Some(approval) = approval.get() else {
                    return WatchEnd::Stopped;
                };
                let Ok(picks) = picks.lock().map(|picks| picks.clone()) else {
                    return WatchEnd::Stopped;
                };
                let state = match client.watch_chat(content, approval, picks) {
                    Ok(state) => state,
                    Err(error) => {
                        return WatchEnd::Failed(format!(
                            "The daemon could not run the chat: {error}"
                        ));
                    }
                };
                if !send(ChatWatchEvent::Watching(Box::new(state))) {
                    return WatchEnd::Stopped;
                }
                watch::poll(
                    client,
                    &link,
                    &stop,
                    // A chat is quiet between turns; that is not staleness.
                    || true,
                    |message| {
                        let ServerMessage::ChatChanged { event } = message else {
                            return None;
                        };
                        Some(send(ChatWatchEvent::Changed(event)))
                    },
                )
            },
        );
    });
}

impl CompiApp {
    /// New chat: a chat with `harness` in the focused terminal's folder, shown in its
    /// place or, as Settings → Chat → Opening a chat says, beside it; from another pane,
    /// or a terminal already carrying a chat, in that pane's folder, beside it. The new
    /// chat's id, when one was asked for.
    pub(super) fn open_chat(
        &mut self,
        harness: ChatHarness,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.overlay.is_some() {
            self.dismiss_overlay();
        }
        self.popup = None;
        let (environment, folder) = match self.chat_scope() {
            Ok(scope) => scope,
            Err(reason) => {
                self.global_error = Some(reason.into());
                return None;
            }
        };
        let mut chat = crate::chat::new_chat(
            harness,
            environment,
            folder,
            self.config.chat_prefer(harness),
        );
        chat.worktree = self
            .focused_pane_content()
            .and_then(PaneContent::chat)
            .and_then(|source| source.worktree.clone());
        let id = chat.id.clone();
        let content = PaneContent::Chat(chat);
        // A terminal already carrying a chat keeps it as its view; the new one goes beside.
        let in_place = self.focused_terminal().filter(|terminal| {
            self.config.chat_open == crate::config::ChatOpen::InPlace
                && self.pane_chat_content(terminal).is_none()
        });
        let opened = if let Some(terminal) = in_place {
            self.show_view(&terminal, content, window, cx)
        } else if let Some(beside) = self.focused_pane().cloned() {
            self.open_content_beside(&beside, content)
        } else {
            false
        };
        opened.then_some(id)
    }

    /// What chat `chat`'s header calls it, while this window watches it.
    pub(super) fn watched_chat_title(&self, chat: &str) -> Option<String> {
        self.chat
            .chats
            .get(chat)?
            .state
            .as_ref()
            .and_then(chat_title)
    }

    /// Opens thread `chat`: the pane or view holding it is revealed and focused; an ended
    /// thread opens in a new tab of the selected workspace, its agent started again on
    /// the same session.
    pub(super) fn open_thread(
        &mut self,
        chat: ChatContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        if let Some((session, tab, pane_id)) = program_status::chat_place(workspace, &chat.id) {
            self.reveal_pane(
                session,
                tab,
                pane_id,
                compi_protocol::PaneSide::View,
                window,
                cx,
            );
            return;
        }
        let Some(session_id) = self
            .state
            .selected_session(workspace)
            .map(|session| session.id.clone())
        else {
            self.global_error = Some("Select a workspace first".into());
            return;
        };
        self.mutate(WorkspaceMutation::OpenThread { session_id, chat }, true);
    }

    /// Send selection to chat: the focused terminal's selected text goes to the end of a
    /// chat's draft as a fenced block: the chat the terminal carries as its view (shown),
    /// else the first chat of the tab (focused), else a new chat.
    pub(super) fn send_selection_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self
            .focused_view()
            .filter(|_| !self.focused_shell_hidden())
            .and_then(|view| selected_text(view.mirror.snapshot(), view.selection))
        else {
            return;
        };
        let Some(terminal) = self.focused_terminal() else {
            return;
        };
        let own = self
            .pane_chat_content(&terminal)
            .map(|chat| chat.id.clone());
        let chat = if let Some(chat) = own {
            self.reveal_view(&terminal);
            Some(chat)
        } else if let Some((pane, chat)) = self.tab_chat() {
            self.focus_pane(pane);
            Some(chat)
        } else {
            self.open_chat(self.new_tab_agent(), window, cx)
        };
        let Some(chat) = chat else {
            return;
        };
        let block = fenced(&text);
        let pending = self.chat.pending.entry(chat).or_default();
        if !pending.is_empty() {
            pending.push_str("\n\n");
        }
        pending.push_str(&block);
    }

    /// The first chat in the selected tab, and its pane.
    fn tab_chat(&self) -> Option<(PaneId, String)> {
        let mut chats = Vec::new();
        chat_leaves(&self.selected_tab()?.layout, &mut chats);
        chats
            .first()
            .map(|(pane, chat)| ((*pane).clone(), chat.id.clone()))
    }

    /// A chat view can be in a different checkout from its terminal's shell.
    /// Use the shown chat's actual folder before falling back to the terminal or Files.
    pub(super) fn chat_scope(&self) -> Result<(ContentEnvironment, String), &'static str> {
        if let Some(PaneContent::Chat(chat)) = self.focused_pane_content() {
            return Ok((chat.environment.clone(), chat.folder.clone()));
        }
        if let Some(terminal) = self.focused_terminal() {
            return self.shell_folder(&terminal);
        }
        self.file_scope()
            .map(|scope| (scope.environment, scope.folder))
    }

    /// The chat `pane_id` holds, shown or not.
    pub(super) fn pane_chat_content(&self, pane_id: &PaneId) -> Option<&ChatContent> {
        content::find_pane_content(self.workspace.as_ref()?, pane_id)?.chat()
    }

    /// Whether `chat` is a draft, when this window has its client state.
    pub(super) fn chat_draft(&self, chat: &ChatContent) -> Option<bool> {
        Some(self.chat.chats.get(&chat.id)?.draft(chat))
    }

    /// The model last reported by this window's watcher, including unlisted choices.
    pub(super) fn watched_chat_model(
        &self,
        chat: &str,
    ) -> Option<compi_protocol::chat::ChatChoice> {
        let option = self.chat.chats.get(chat)?.state.as_ref()?.option("model")?;
        if option.current.is_empty() {
            return None;
        }
        Some(
            option
                .choices
                .iter()
                .find(|choice| choice.value == option.current)
                .cloned()
                .unwrap_or_else(|| compi_protocol::chat::ChatChoice {
                    value: option.current.clone(),
                    name: option.current.clone(),
                    description: None,
                    group: None,
                }),
        )
    }

    /// The client state of the chat `pane_id` holds, shown or not.
    fn pane_chat(&self, pane_id: &PaneId) -> Option<&ChatModel> {
        self.chat.chats.get(&self.pane_chat_content(pane_id)?.id)
    }

    fn focused_chat(&self) -> Option<&ChatModel> {
        self.pane_chat(self.focused_pane()?)
    }

    /// The ID of the chat the focused pane holds, when the daemon keeps it as a thread.
    pub(super) fn focused_chat_thread(&self) -> Option<String> {
        let pane = self.focused_pane()?;
        let chat = self.pane_chat_content(pane)?;
        self.chat
            .chats
            .get(&chat.id)?
            .state
            .as_ref()
            .filter(|state| state.thread)
            .map(|_| chat.id.clone())
    }

    /// Whether the focused pane shows a chat, as a content pane or a terminal's view: Zoom
    /// in, out and reset then size chat text.
    pub(super) fn focused_pane_shows_chat(&self) -> bool {
        self.focused_pane_content()
            .and_then(PaneContent::chat)
            .zip(self.focused_pane())
            .is_some_and(|(chat, pane)| !self.settings_over_chat(pane, &chat.id))
    }

    /// Zoom in, out or reset (`command`) of the chat text size, in every window.
    pub(super) fn step_chat_text_size(
        &mut self,
        command: Command,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let size = zoom_size(
            command,
            self.config.chat_text_size,
            crate::config::MIN_CHAT_TEXT_SIZE,
            crate::config::MAX_CHAT_TEXT_SIZE,
        );
        if size.unwrap_or(crate::config::DEFAULT_CHAT_TEXT_SIZE) == self.config.chat_text_size {
            return;
        }
        if let Err(error) = self.config.save_chat_text_size(size) {
            self.global_error = Some(error);
            return;
        }
        self.remeasure_chats();
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }

    /// Lays every chat's transcript out again, after its text size changed.
    pub(super) fn remeasure_chats(&mut self) {
        for model in self.chat.chats.values_mut() {
            model.scroller.remeasure();
            model.touch_transcript();
        }
    }

    /// The pane holding chat `chat`, and the chat.
    fn chat_pane(&self, chat: &str) -> Option<(PaneId, ChatContent)> {
        let workspace = self.workspace.as_ref()?;
        let mut leaves = Vec::new();
        for session in &workspace.sessions {
            for tab in &session.tabs {
                chat_leaves(&tab.layout, &mut leaves);
            }
        }
        leaves
            .into_iter()
            .find(|(_, content)| content.id == chat)
            .map(|(pane_id, content)| (pane_id.clone(), content.clone()))
    }

    /// Before drawing: state for each chat shown, kept while its pane or view is in the
    /// workspace; a watcher per chat shown (lingering after); the form of a question
    /// asked; each chat's session sent to the daemon once the harness has one, and its
    /// worktree once the daemon renamed its branch; the threads listed for a draft's
    /// Continue; and a redraw each second while one works.
    pub(super) fn prepare_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prune_draft_returns();
        let Some(workspace) = &self.workspace else {
            return;
        };
        let mut present = Vec::new();
        for session in &workspace.sessions {
            for tab in &session.tabs {
                chat_leaves(&tab.layout, &mut present);
            }
        }
        self.chat
            .chats
            .retain(|id, _| present.iter().any(|(_, chat)| chat.id == *id));
        // Text and permissions for a chat that went away go too; a chat still being
        // opened keeps them.
        if !self.mutation_pending {
            let is_present = |id: &String| present.iter().any(|(_, chat)| chat.id == *id);
            self.chat.pending.retain(|id, _| is_present(id));
            self.chat.carried_approvals.retain(|id, _| is_present(id));
        }
        let shown: Vec<String> = self
            .shown_content_panes()
            .filter_map(|pane| {
                let chat = content::find_pane_content(workspace, pane)?.chat()?;
                Some(chat.id.clone())
            })
            .collect();
        for &(_, chat) in &present {
            if let Some(model) = self.chat.chats.get_mut(&chat.id) {
                if model.folder != chat.folder {
                    // First send can move the same ID into a worktree. Its watcher and
                    // unsent composer survive; path-dependent presentation does not.
                    model.folder.clone_from(&chat.folder);
                    model.folder_label = folder_label(&chat.folder);
                    model.repo = Repo::Reading;
                    model.completion = None;
                    model.file_request += 1;
                    self.read_chat_repo(chat, cx);
                }
            } else if shown.contains(&chat.id) {
                let approval = self.chat.carried_approvals.remove(&chat.id);
                let model = self.new_chat_model(chat, approval, window, cx);
                self.chat.chats.insert(chat.id.clone(), model);
            }
        }
        let mutation_pending = self.mutation_pending;
        let mut update = None;
        let starts: Vec<ChatPicks> = present
            .iter()
            .map(|&(pane_id, chat)| {
                let project = self.config.chat_project(
                    &chat.environment,
                    chat.project_folder(),
                    self.pane_project(pane_id),
                );
                self.config.new_session_picks(chat.harness, Some(&project))
            })
            .collect();
        for (&(pane_id, chat), start) in present.iter().zip(starts) {
            let Some(model) = self.chat.chats.get_mut(&chat.id) else {
                continue;
            };
            if let Ok(mut watched) = model.watched.lock()
                && *watched != *chat
            {
                *watched = chat.clone();
            }
            if let Ok(mut picks) = model.start.lock()
                && *picks != start
            {
                *picks = start;
            }
            let Some(state) = model
                .state
                .as_ref()
                .filter(|state| same_checkout(chat, state))
            else {
                continue;
            };
            if mutation_pending || update.is_some() {
                continue;
            }
            let mut next = chat.clone();
            if let Some(session) = &state.session
                && chat.session.as_ref() != Some(session)
                && model.session_sent.as_ref() != Some(session)
            {
                model.session_sent = Some(session.clone());
                next.session = Some(session.clone());
            }
            // A branch is renamed once, from `compi/<id>`: an older state never undoes it.
            if let (Some(shown), Some(live)) = (&chat.worktree, &state.worktree)
                && shown != live
                && unnamed_worktree_branch(&chat.folder, &shown.branch)
                && !unnamed_worktree_branch(&chat.folder, &live.branch)
                && model.worktree_sent.as_ref() != Some(live)
            {
                model.worktree_sent = Some(live.clone());
                next.worktree = Some(live.clone());
            }
            if next != *chat {
                update = Some((pane_id.clone(), next));
            }
        }
        if let Some((pane_id, chat)) = update {
            self.mutate(
                WorkspaceMutation::UpdateContent {
                    pane_id,
                    content: PaneContent::Chat(chat),
                },
                false,
            );
        }
        for id in &shown {
            self.prepare_chat_question(id, window, cx);
            self.prepare_model_picker(id, window, cx);
            self.settle_queued_edit(id, window, cx);
        }
        self.take_pending_chat_text(window, cx);
        if let Ok(mut approval) = self.chat.approval.lock() {
            *approval = self.config.chat_approval;
        }
        let link = self.watch_link();
        let mut linger = false;
        for (id, model) in &mut self.chat.chats {
            match model.slot.want(shown.contains(id)) {
                SlotChange::Start(generation, stop) => {
                    model.link = Link::Connecting;
                    watch_chat(
                        link.clone(),
                        id.as_str().into(),
                        model.watched.clone(),
                        WatchApproval {
                            chosen: model.approval.clone(),
                            default: self.chat.approval.clone(),
                        },
                        model.start.clone(),
                        generation,
                        stop,
                    );
                }
                SlotChange::Linger => linger = true,
                SlotChange::Unchanged => {}
            }
        }
        if linger {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LINGER).await;
                this.update(cx, |this, cx| {
                    if this.expire_chat_watchers() {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        // Elapsed times count each second while a turn or a sub-agent runs.
        let working = shown.iter().any(|id| {
            self.chat
                .chats
                .get(id)
                .and_then(|model| model.state.as_ref())
                .is_some_and(|state| {
                    state.working() || !rows::running_agents(&state.entries).is_empty()
                })
        });
        if working && !self.chat.ticking {
            self.chat.ticking = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                this.update(cx, |this, cx| {
                    this.chat.ticking = false;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// A model for `chat`, with the permissions `approval` picked for it, if any.
    fn new_chat_model(
        &self,
        chat: &ChatContent,
        approval: Option<ChatApproval>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ChatModel {
        let composer = cx.new(|cx| {
            // The card draws the harness's mark and hints over the empty draft.
            TextareaState::new(window, cx)
                .auto_grow(COMPOSER_MIN_ROWS, COMPOSER_MAX_ROWS)
                .submit_on_enter(true)
        });
        let id = chat.id.clone();
        let events = cx.subscribe_in(
            &composer,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                // Enter sends (or completes), Ctrl+Enter is the other of steer and queue
                // (see `ChatModel::delivery`); Shift+Enter is a new line, the field's own.
                InputEvent::PressEnter {
                    secondary,
                    shift: false,
                } => {
                    this.send_chat(&id, *secondary, window, cx);
                    cx.notify();
                }
                InputEvent::Change => {
                    this.acknowledge_chat_results(&id);
                    this.chat_composer_changed(&id, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        self.read_chat_repo(chat, cx);
        let app = cx.entity();
        ChatModel {
            watched: Arc::new(Mutex::new(chat.clone())),
            slot: WatchSlot::default(),
            link: Link::Connecting,
            state: None,
            rows: Rc::default(),
            pending: Vec::new(),
            unsent: None,
            sends: 0,
            plan: Rc::default(),
            unfolded: timeline::Unfolded::default(),
            disclosures: Rc::default(),
            scroller: TranscriptScroll::new(),
            transcript: cx.new(|cx| TranscriptView::new(&app, &chat.id, cx)),
            transcript_rev: 0,
            composer,
            _composer_events: events,
            focus: cx.focus_handle(),
            folder: chat.folder.clone(),
            folder_label: folder_label(&chat.folder),
            attachments: Vec::new(),
            images: Vec::new(),
            recall: None,
            editing: None,
            completion: None,
            dismissed: None,
            file_request: 0,
            menu: None,
            picker: None,
            sessions: None,
            run_review: None,
            find: None,
            recall_popup: None,
            repo: Repo::Reading,
            question: None,
            requests: 0,
            error: None,
            session_sent: None,
            worktree_sent: None,
            picker_anchor: Rc::default(),
            approval: Arc::new(Mutex::new(approval)),
            start: Arc::default(),
            providers_open: false,
            agents_open: false,
            plan_strip: Default::default(),
            status_bounds: Rc::default(),
            figure_preview: None,
            update_seen: None,
            draft_width: Rc::default(),
            draft_branches_loading: false,
        }
    }

    /// Reads whether `chat`'s folder is in a Git repository, for Open in diff, and its
    /// branch and changed files, for the line under the composer and a draft's header.
    fn read_chat_repo(&self, chat: &ChatContent, cx: &mut Context<Self>) {
        let target = self.target.clone();
        let (id, environment, folder) = (
            chat.id.clone(),
            chat.environment.clone(),
            chat.folder.clone(),
        );
        let requested_folder = folder.clone();
        cx.spawn(async move |this, cx| {
            let listing = cx
                .background_executor()
                .spawn(async move {
                    (|| -> crate::Result<_> {
                        target.connect()?.read_git_changes(environment, folder)
                    })()
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(model) = this.chat.chats.get_mut(&id)
                    && model.folder == requested_folder
                {
                    model.repo = match listing {
                        Ok(Some(listing)) => Repo::At {
                            changes: changed_files(&listing),
                            truncated: listing.truncated,
                            top: listing.repo,
                            branch: listing.branch,
                        },
                        Ok(None) => Repo::None,
                        Err(error) => Repo::Failed(error.to_string().into()),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Stops each watcher no pane has shown for [`LINGER`]; whether one stopped.
    fn expire_chat_watchers(&mut self) -> bool {
        let mut stopped = false;
        for model in self.chat.chats.values_mut() {
            stopped |= model.slot.expire();
        }
        stopped
    }

    /// What a new session of chat `chat` starts on.
    fn chat_start_picks(&self, chat: &str) -> ChatPicks {
        self.chat_pane(chat)
            .map(|(pane_id, content)| {
                let project = self.config.chat_project(
                    &content.environment,
                    content.project_folder(),
                    self.pane_project(&pane_id),
                );
                self.config
                    .new_session_picks(content.harness, Some(&project))
            })
            .unwrap_or_default()
    }

    pub(super) fn chat_event(&mut self, update: ChatUpdate, cx: &mut Context<Self>) {
        let Some(model) = self.chat.chats.get_mut(&*update.chat) else {
            return;
        };
        if !model.slot.is_current(update.generation) {
            return;
        }
        let refresh_plan = plan_strip::changes_plan(&update.event, model.state.as_ref());
        let lists_models = match &update.event {
            ChatWatchEvent::Watching(_) => true,
            ChatWatchEvent::Changed(event) => matches!(
                event,
                ChatEvent::Reset { .. } | ChatEvent::Options { .. } | ChatEvent::Plans { .. }
            ),
            ChatWatchEvent::Failed(_) => false,
        };
        match update.event {
            ChatWatchEvent::Watching(state) => {
                model.link = Link::Live;
                model.adopt(*state, cx);
            }
            ChatWatchEvent::Changed(event) => model.apply(event, cx),
            ChatWatchEvent::Failed(error) => model.link = Link::Reconnecting(error),
        }
        if refresh_plan && let Some(state) = &model.state {
            model.plan_strip.refresh(&state.entries, &update.chat, cx);
        }
        if lists_models {
            self.keep_listed_models(&update.chat, cx);
        }
    }

    /// Keeps the models chat `chat`'s agent lists as what that agent lists, in every
    /// window and in Compi's data folder, when they changed.
    fn keep_listed_models(&mut self, chat: &str, cx: &mut Context<Self>) {
        let Some(state) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.state.as_ref())
        else {
            return;
        };
        let Some(option) = state.option("model") else {
            return;
        };
        let harness = state.harness;
        let models = crate::listed_models::AgentModels {
            choices: option.choices.clone(),
            plans: state
                .plans
                .iter()
                .map(|plan| plan.provider.clone())
                .collect(),
        };
        if !self.chat.listed.set(harness, models.clone()) {
            return;
        }
        let listed = self.chat.listed.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = listed.save() {
                    eprintln!("Compi: {error}");
                }
            })
            .detach();
        cx.defer(move |cx| {
            for handle in cx.windows() {
                if let Some(typed) = handle.downcast::<CompiApp>() {
                    let _ = typed.update(cx, |app, _, _| {
                        app.chat.listed.set(harness, models.clone());
                    });
                }
            }
        });
    }

    /// Sends `message` about chat `chat` on a connection of its own; a failure shows in
    /// the pane, and the outcome does to the composer what `composer` says.
    fn chat_request(
        &mut self,
        chat: &str,
        message: ClientMessage,
        composer: FromComposer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.requests += 1;
        model.error = None;
        // A rejected OMP pick must not become the default for the next conversation.
        let remember = match &message {
            ClientMessage::SetChatOption { option, value, .. }
                if model.harness() == ChatHarness::Omp
                    && model
                        .state
                        .as_ref()
                        .and_then(|state| state.option("model"))
                        .is_some_and(|models| &models.id == option) =>
            {
                Some(value.clone())
            }
            _ => None,
        };
        let target = self.target.clone();
        let chat = chat.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    (|| -> crate::Result<()> {
                        target.connect()?.chat_request(message)?;
                        Ok(())
                    })()
                    .map_err(|error| error.to_string())
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Some(model) = this.chat.chats.get_mut(&chat) {
                    model.requests = model.requests.saturating_sub(1);
                    match result {
                        Ok(()) => {
                            match composer {
                                FromComposer::No | FromComposer::Answer(_) => {}
                                FromComposer::ClearOnAccept(draft) => {
                                    model.clear_sent(&draft, window, cx);
                                }
                                FromComposer::Sent(send) => model.sent(send, cx),
                            }
                            if let Some(value) = remember {
                                this.remember_models(
                                    ChatHarness::Omp,
                                    |models| models.picked_model(&value),
                                    cx,
                                );
                            }
                        }
                        Err(error) => {
                            if let FromComposer::Sent(send) = composer {
                                model.unsend(send, window, cx);
                            }
                            if let FromComposer::Answer(id) = composer
                                && let Some(form) = &mut model.question
                                && form.id == id
                            {
                                form.sending = false;
                            }
                            model.error = Some(error);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a new thread draft in the same worktree as `chat`, in a new tab of the
    /// selected workspace.
    pub(super) fn new_thread_in_worktree(&mut self, source: &ChatContent) {
        let Some(session_id) = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.state.selected_session(workspace))
            .map(|session| session.id.clone())
        else {
            self.global_error = Some("Select a workspace first".into());
            return;
        };
        let mut draft = crate::chat::new_chat(
            source.harness,
            source.environment.clone(),
            source.folder.clone(),
            source.prefer,
        );
        draft.worktree = source.worktree.clone();
        self.mutate(
            WorkspaceMutation::CreateContentTab {
                session_id,
                label: String::new(),
                content: PaneContent::Chat(draft),
            },
            true,
        );
    }

    fn worktree_close_operation(&self, chat: &str) -> Option<WorkspaceMutation> {
        self.workspace
            .as_ref()?
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find_map(|tab| worktree_close(&tab.layout, Some(&tab.id), chat))
    }

    pub(super) fn remove_open_worktree(&mut self, chat: ChatContent, cx: &mut Context<Self>) {
        if let Some(close) = self.worktree_close_operation(&chat.id) {
            self.remove_worktree_flow(chat, Some(close), false, cx);
        }
    }

    /// Removes the checkout and its branch, not the saved transcript. When `force`
    /// is false and `close` is `Some`, checks uncommitted changes before closing the open
    /// pane/tab; otherwise closes the pane/tab first (so the agent releases the directory
    /// handle), then runs `GitAction::RemoveWorktree`. If the worktree has uncommitted
    /// edits or unmerged commits, opens `Overlay::ConfirmRemoveWorktree`.
    pub(super) fn remove_worktree_flow(
        &mut self,
        chat: ChatContent,
        close: Option<WorkspaceMutation>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if chat.worktree.is_none() {
            return;
        }
        if !force && close.is_some() {
            let target = self.target.clone();
            let env = chat.environment.clone();
            let folder = chat.folder.clone();
            cx.spawn(async move |this, cx| {
                let dirty = cx
                    .background_executor()
                    .spawn(async move {
                        target
                            .connect()
                            .and_then(|mut client| client.read_git_changes(env, folder))
                            .ok()
                            .flatten()
                            .is_some_and(|listing| changed_files(&listing) > 0)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if dirty {
                        this.open_overlay(
                            Overlay::ConfirmRemoveWorktree {
                                chat,
                                close,
                                reason: "This worktree has uncommitted changes.".into(),
                            },
                            "",
                        );
                        this.overlay_focus = 0;
                        cx.notify();
                        return;
                    }
                    this.execute_remove_worktree(chat, close, false, cx);
                })
                .ok();
            })
            .detach();
            return;
        }
        self.execute_remove_worktree(chat, close, force, cx);
    }

    fn execute_remove_worktree(
        &mut self,
        chat: ChatContent,
        close: Option<WorkspaceMutation>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(op) = close {
            // The tab may have split or changed contents during the dirty check.
            if self.worktree_close_operation(&chat.id).as_ref() != Some(&op) {
                self.global_error = Some("The chat layout changed. Try removing it again.".into());
                return;
            }
            if let Some(id) = self.mutate_in(op, true, None) {
                self.chat.removing_worktree = Some(Box::new((id, chat, force)));
            }
        } else {
            self.remove_closed_worktree(chat, force, false, cx);
        }
    }

    pub(super) fn worktree_close_finished(
        &mut self,
        receipt: Option<&MutationId>,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = self.chat.removing_worktree.take() {
            let (id, chat, force) = *pending;
            if receipt == Some(&id) {
                self.remove_closed_worktree(chat, force, true, cx);
            }
        }
    }

    fn remove_closed_worktree(
        &mut self,
        chat: ChatContent,
        force: bool,
        had_close: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = chat.worktree.clone() else {
            return;
        };
        let target = self.target.clone();
        let env = chat.environment.clone();
        let repo = worktree.repo.clone();
        let path = chat.folder.clone();
        let mut branch = worktree.branch.clone();
        let chat_id = chat.id.clone();
        cx.spawn(async move |this, cx| {
            if had_close {
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
            }
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut client = target.connect().map_err(|error| error.to_string())?;
                    let threads = client.list_threads().map_err(|error| error.to_string())?;
                    for thread in threads {
                        if thread.open
                            && thread.chat.folder == path
                            && thread.chat.environment == env
                        {
                            return Err("Close the open threads in this worktree first.".into());
                        }
                        // The daemon can rename the branch once the thread has a name.
                        if thread.chat.id == chat_id
                            && let Some(listed) = thread.chat.worktree
                        {
                            branch = listed.branch;
                        }
                    }
                    client
                        .git_write(
                            env,
                            repo,
                            compi_protocol::GitAction::RemoveWorktree {
                                path,
                                branch: Some(branch),
                                force,
                            },
                        )
                        .map_err(|error| error.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match outcome {
                    Ok(compi_protocol::GitWriteResult::Done) => {
                        this.sidebar.workspace_changed();
                    }
                    Ok(compi_protocol::GitWriteResult::WorktreeDirty { reason }) => {
                        this.open_overlay(
                            Overlay::ConfirmRemoveWorktree {
                                chat,
                                close: None,
                                reason,
                            },
                            "",
                        );
                        this.overlay_focus = 0;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        this.global_error = Some(format!("Cannot remove worktree: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A request that only needs `ChatAccepted`.
    fn chat_action(
        &mut self,
        chat: &str,
        message: ClientMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chat_request(chat, message, FromComposer::No, window, cx);
    }

    /// Names thread `chat` `title` for good, wherever it shows.
    pub(super) fn rename_thread(
        &mut self,
        chat: &str,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = ClientMessage::RenameThread {
            chat: chat.to_owned(),
            title,
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Sends the composer's text, with its attachments: as the next prompt when the chat
    /// waits for one, else into the running turn or after it as `ChatModel::delivery`
    /// says for Enter or, with `secondary`, Ctrl/Cmd+Enter. Runs Compi's own `/` command
    /// instead; with a completion open, Enter completes.
    fn send_chat(
        &mut self,
        chat: &str,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat.chats.get(chat).is_some_and(ChatModel::answering) {
            return;
        }
        self.acknowledge_chat_results(chat);
        if self.accept_chat_completion(chat, window, cx) {
            return;
        }
        let Some(model) = self.chat.chats.get(chat) else {
            return;
        };
        let draft = model.composer.read(cx).value();
        let text = draft.trim();
        if let Some(edit) = &model.editing {
            if model.requests > 0 {
                return;
            }
            let message = ClientMessage::EditQueuedChat {
                chat: chat.to_owned(),
                queued: edit.id,
                text: text.to_owned(),
            };
            self.chat_request(
                chat,
                message,
                FromComposer::ClearOnAccept(draft),
                window,
                cx,
            );
            return;
        }
        // A sign-in waiting for a code takes what was typed.
        let code_asked = model
            .state
            .as_ref()
            .and_then(|state| state.login.as_ref())
            .is_some_and(|login| matches!(login.step, ChatLoginStep::Code { .. }));
        if code_asked && !text.is_empty() {
            let message = ClientMessage::AnswerChatSignIn {
                chat: chat.to_owned(),
                code: text.to_owned(),
            };
            self.chat_request(
                chat,
                message,
                FromComposer::ClearOnAccept(draft),
                window,
                cx,
            );
            return;
        }
        let harness_commands = model
            .state
            .as_ref()
            .map(|state| state.commands.as_slice())
            .unwrap_or_default();
        if let Some((command, argument)) = composer::compi_command(text, harness_commands) {
            let argument = argument.to_owned();
            self.run_compi_command(chat, command, argument, window, cx);
            return;
        }
        let delivery = model.delivery(secondary, self.config.chat_enter);
        if model.send_refusal(delivery).is_some()
            || (text.is_empty() && model.attachments.is_empty() && model.images.is_empty())
        {
            return;
        }
        let text_owned = text.to_owned();
        let files = model.attachments.clone();
        let images: Vec<_> = model
            .images
            .iter()
            .map(|draft| draft.image.clone())
            .collect();
        // The prompt as the daemon's transcript will show it.
        let entry = ChatEntry::User {
            text: text_owned.clone(),
            files: files.clone(),
            images: images.iter().map(|image| image.name.clone()).collect(),
            sent_ms: None,
            ended_ms: None,
        };
        let (message, at_once) = if let Some((pane_id, content)) = self.chat_pane(chat)
            && model.draft(&content)
        {
            // A pending picker mutation must reach the daemon before this prompt.
            if self.mutation_pending {
                return;
            }
            let project = self.config.chat_project(
                &content.environment,
                content.project_folder(),
                self.pane_project(&pane_id),
            );
            let message = ClientMessage::HandoffChat {
                chat: content.id,
                text: text_owned,
                files,
                images,
                worktree: self.config.new_thread_worktree(Some(&project))
                    == crate::config::ChatWorktreeMode::Worktree,
                approval: model.approval(self.config.chat_approval),
                picks: self
                    .config
                    .new_session_picks(content.harness, Some(&project)),
            };
            (message, true)
        } else {
            let message = ClientMessage::SendChat {
                chat: chat.to_owned(),
                text: text_owned,
                files,
                images,
                delivery,
            };
            (message, ChatModel::shows_at_once(delivery))
        };
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let send = model.take_sent(draft, at_once.then_some(entry), window, cx);
        self.chat_request(chat, message, FromComposer::Sent(send), window, cx);
    }

    /// Drops queued prompt `queued` before it is sent.
    fn remove_queued_chat(
        &mut self,
        chat: &str,
        queued: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = ClientMessage::RemoveQueuedChat {
            chat: chat.to_owned(),
            queued,
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Sends the queue a stopped turn holds: its first prompt now, the rest after it.
    fn send_queued_chat(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) {
        let message = ClientMessage::SendQueuedChat {
            chat: chat.to_owned(),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Drops every queued prompt.
    fn clear_queued_chat(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) {
        let message = ClientMessage::ClearQueuedChat {
            chat: chat.to_owned(),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Runs one of Compi's own `/` commands and clears the draft; attachments stay for
    /// the next prompt.
    fn run_compi_command(
        &mut self,
        chat: &str,
        command: CompiCommand,
        argument: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.completion = None;
        model.composer.update(cx, |composer, cx| {
            composer.set_value(String::new(), window, cx);
        });
        match command {
            CompiCommand::New => self.resume_chat(chat, None, window, cx),
            CompiCommand::Resume => {
                self.open_chat_sessions(
                    chat,
                    &argument,
                    sessions::SessionOrder::ProjectFirst,
                    window,
                    cx,
                );
            }
            CompiCommand::Sessions => {
                self.open_chat_sessions(
                    chat,
                    &argument,
                    sessions::SessionOrder::Recent,
                    window,
                    cx,
                );
            }
            CompiCommand::Model => {
                self.open_model_picker(chat, PickerColumn::Models, window, cx);
            }
            CompiCommand::Providers => self.open_chat_providers(chat, window, cx),
            CompiCommand::Login => self.login_command(chat, &argument, false, window, cx),
            CompiCommand::Logout => self.login_command(chat, &argument, true, window, cx),
            CompiCommand::Update => {
                let message = ClientMessage::UpdateChatAgent {
                    chat: chat.to_owned(),
                };
                self.chat_action(chat, message, window, cx);
            }
        }
    }

    /// Retry after a failed turn: the last prompt again, with its files.
    fn retry_chat(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.chat.chats.get(chat) else {
            return;
        };
        if model.send_refusal(ChatDelivery::Prompt).is_some() {
            return;
        }
        let Some((entry, sent_ms)) = model.state.as_ref().and_then(ChatState::retry_target) else {
            return;
        };
        let message = ClientMessage::RetryChat {
            chat: chat.to_owned(),
            entry,
            sent_ms,
        };
        self.chat_action(chat, message, window, cx);
    }

    fn cancel_chat(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) {
        let message = ClientMessage::CancelChat {
            chat: chat.to_owned(),
        };
        self.chat_action(chat, message, window, cx);
    }

    fn restart_chat(&mut self, chat: &str, window: &mut Window, cx: &mut Context<Self>) {
        let message = ClientMessage::RestartChat {
            chat: chat.to_owned(),
            approval: self.chat_approval(chat),
            picks: self.chat_start_picks(chat),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// The permissions chat `chat`'s harness starts with: its own pick, else
    /// Settings → Agents → Approvals.
    fn chat_approval(&self, chat: &str) -> ChatApproval {
        let default = self.config.chat_approval;
        self.chat
            .chats
            .get(chat)
            .map_or(default, |model| model.approval(default))
    }

    /// Starts the chat over in `session`, or in a new session.
    fn resume_chat(
        &mut self,
        chat: &str,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(model) = self.chat.chats.get_mut(chat) {
            model.menu = None;
        }
        let message = ClientMessage::ResumeChat {
            chat: chat.to_owned(),
            session,
            approval: self.chat_approval(chat),
            picks: self.chat_start_picks(chat),
        };
        self.chat_action(chat, message, window, cx);
    }

    fn set_chat_option(
        &mut self,
        chat: &str,
        option: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(model) = self.chat.chats.get_mut(chat) {
            model.menu = None;
        }
        self.send_chat_option(chat, option, value, window, cx);
    }

    /// Sets the harness setting `option` to `value`, leaving open menus as they are.
    fn send_chat_option(
        &mut self,
        chat: &str,
        option: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = ClientMessage::SetChatOption {
            chat: chat.to_owned(),
            option,
            value,
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Answers the waiting permission with `option`.
    fn answer_chat_permission(
        &mut self,
        chat: &str,
        option: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(permission) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.state.as_ref()?.permission.as_ref())
        else {
            return;
        };
        let message = ClientMessage::AnswerChatPermission {
            chat: chat.to_owned(),
            permission: permission.id,
            option: Some(option),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Answers the waiting permission with its first option of `kinds`, as Enter and
    /// Esc do; whether it had one.
    fn answer_chat_permission_by_kind(
        &mut self,
        chat: &str,
        kinds: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(option) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.state.as_ref()?.permission.as_ref())
            .and_then(|permission| {
                permission
                    .options
                    .iter()
                    .find(|option| kinds.contains(&option.kind.as_str()))
            })
            .map(|option| option.id.clone())
        else {
            return false;
        };
        self.answer_chat_permission(chat, option, window, cx);
        true
    }

    /// Opens or closes one of the chat's menus.
    fn set_chat_menu(&mut self, chat: &str, menu: ChatMenu, open: bool) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if open {
            model.menu = Some(menu);
        } else if model.menu.as_ref() == Some(&menu) {
            model.menu = None;
        }
    }

    /// Loads `text` (for example an earlier user prompt) into `chat`'s composer and
    /// focuses it so the reader can edit and re-send.
    pub(super) fn load_prompt_into_composer(
        &mut self,
        chat: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.show_composer();
        model.recall = None;
        model.completion = None;
        model.composer.update(cx, |composer, cx| {
            composer.set_value(text, window, cx);
        });
        let focus = model.composer.focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Unfolds or folds row `index` of chat `chat`: a tool card or a thought.
    fn toggle_chat_row(&mut self, chat: &str, index: usize) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if let Some(row) = Rc::make_mut(&mut model.rows).get_mut(index) {
            if row.toggle() {
                Rc::make_mut(&mut model.disclosures).open(Disclosure::RowBody(index));
            } else {
                Rc::make_mut(&mut model.disclosures).close(&Disclosure::RowBody(index));
                if model.unfolded.revealed == Some(index) {
                    model.unfolded.revealed = None;
                    model.replan();
                }
            }
            model.scroller.remeasure_row(index);
            model.touch_transcript();
        }
    }

    /// Unfolds or folds the turn whose "Worked" line sits on entry `index`.
    fn toggle_chat_turn(&mut self, chat: &str, index: usize) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let open = model
            .plan
            .get(index)
            .and_then(|s| s.fold.as_ref())
            .is_some_and(|line| line.open);
        model.unfolded.revealed = None;
        if !open {
            model.unfolded.turns.insert(index);
            Rc::make_mut(&mut model.disclosures).open(Disclosure::Turn(index));
        } else {
            model.unfolded.turns.remove(&index);
            Rc::make_mut(&mut model.disclosures).close(&Disclosure::Turn(index));
        }
        model.replan();
    }

    /// Unfolds or folds the run of calls whose line sits on entry `index`.
    fn toggle_chat_run(&mut self, chat: &str, index: usize) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let open = model
            .plan
            .get(index)
            .and_then(|s| s.group.as_ref())
            .is_some_and(|line| line.open);
        model.unfolded.revealed = None;
        if !open {
            model.unfolded.runs.insert(index);
            Rc::make_mut(&mut model.disclosures).open(Disclosure::Run(index));
        } else {
            model.unfolded.runs.remove(&index);
            Rc::make_mut(&mut model.disclosures).close(&Disclosure::Run(index));
        }
        model.replan();
    }

    /// Opens or closes the sub-agent card on entry `index`.
    fn toggle_chat_card(&mut self, chat: &str, index: usize) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let open = model
            .plan
            .get(index)
            .and_then(|shown| shown.card.as_ref())
            .is_some_and(|card| card.open);
        let next = !open;
        model.unfolded.revealed = None;
        model.unfolded.cards.insert(index, next);
        if next {
            Rc::make_mut(&mut model.disclosures).open(Disclosure::AgentCard(index));
        } else {
            Rc::make_mut(&mut model.disclosures).close(&Disclosure::AgentCard(index));
        }
        model.replan();
    }

    /// Folds or unfolds `part` of sub-agent `agent` of the tool call at row `index`: its
    /// line, the rest of its task or its earlier steps.
    fn toggle_chat_agent(&mut self, chat: &str, index: usize, agent: &str, part: rows::AgentPart) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if let Some(row) = Rc::make_mut(&mut model.rows).get_mut(index) {
            let opened = row.toggle_agent(agent, part);
            if matches!(part, rows::AgentPart::Line) {
                let key = Disclosure::AgentLine(index, hash_str(agent));
                if opened {
                    Rc::make_mut(&mut model.disclosures).open(key);
                } else {
                    Rc::make_mut(&mut model.disclosures).close(&key);
                }
            }
            model.scroller.remeasure_row(index);
            model.touch_transcript();
        }
    }

    /// Shows all of the output of the tool call at row `index`, or only its last lines.
    fn toggle_chat_output(&mut self, chat: &str, index: usize, cx: &mut App) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if let Some(row) = Rc::make_mut(&mut model.rows).get_mut(index) {
            row.toggle_output(&model.folder, cx);
            model.scroller.remeasure_row(index);
            model.touch_transcript();
        }
    }

    /// Scrolls to a call, unfolding its turn and run, and its named agent or all of
    /// its agents.
    fn reveal_chat_tool(&mut self, chat: &str, index: usize, agent: Option<&str>) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.agents_open = false;
        model.reveal(index);
        if let Some(row) = Rc::make_mut(&mut model.rows).get_mut(index) {
            let (opened_body, opened_agents) = row.unfold(agent);
            if opened_body {
                Rc::make_mut(&mut model.disclosures).open(Disclosure::RowBody(index));
            }
            for id in opened_agents {
                Rc::make_mut(&mut model.disclosures)
                    .open(Disclosure::AgentLine(index, hash_str(&id)));
            }
            model.scroller.remeasure_row(index);
            model.scroller.scroll_to_row(index);
            model.touch_transcript();
        }
    }

    /// Open in diff: the uncommitted change of `path`, which a tool of chat `chat`
    /// edited, in Compi's diff view: in a files pane of the chat's tab whose folder
    /// holds it, else in a new one beside the chat.
    fn open_chat_diff(
        &mut self,
        chat: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((pane_id, content)) = self.chat_pane(chat) else {
            return;
        };
        let Some(Repo::At { top: repo, .. }) = self.chat.chats.get(chat).map(|model| &model.repo)
        else {
            return;
        };
        let repo = repo.clone();
        let windows = self.windows_paths(&content.environment);
        let file = match crate::content_path::resolve(Some(&content.folder), path, windows) {
            Ok(file) => file,
            Err(error) => {
                self.global_error = Some(format!("Cannot open {path}: {error}"));
                return;
            }
        };
        let Some(relative) = crate::content_path::repo_relative(&repo, &file) else {
            self.global_error = Some(format!("{file} is outside the repository {repo}"));
            return;
        };
        let reuse = self.workspace.as_ref().and_then(|workspace| {
            let tab = workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| layout_contains_pane(&tab.layout, &pane_id))?;
            content::reusable_content(
                &tab.layout,
                &pane_id,
                &content.environment,
                None,
                Some(&file),
            )
            .map(|(pane, _)| pane.clone())
        });
        match reuse {
            Some(files) => {
                self.open_diff(&files, relative, Some(GitScope::Unstaged), None, window, cx);
            }
            None => {
                let tab = ContentTab::diff(
                    crate::content_path::work_tree_path(&repo, &relative),
                    GitScope::Unstaged,
                );
                self.open_content_beside(
                    &pane_id,
                    PaneContent::Files(FolderContent {
                        environment: content.environment,
                        root: repo,
                        tabs: vec![tab.clone()],
                        active: Some(tab),
                    }),
                );
            }
        }
    }

    /// Whether `focused` is inside one of this window's chat panes.
    pub(super) fn chat_owns(&self, focused: &FocusHandle, window: &Window, cx: &App) -> bool {
        self.chat.chats.values().any(|model| {
            *focused == model.focus
                || model.focus.contains_focused(window, cx)
                || model.composer.focus_handle(cx) == *focused
                || model
                    .sessions
                    .as_ref()
                    .is_some_and(|sheet| sheet.search_focus(cx) == *focused)
        })
    }

    /// Whether `pane` shows a chat with client state, and its focus handle.
    pub(super) fn chat_pane_focus(&self, pane_id: &PaneId) -> Option<&FocusHandle> {
        self.pane_chat(pane_id).map(|model| &model.focus)
    }

    /// Focus the session search, open question or draft, without taking focus from
    /// another control inside the pane. Overlays can return focus to a now-hidden draft.
    pub(super) fn chat_keyboard(
        &self,
        pane_id: &PaneId,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let model = self.pane_chat(pane_id)?;
        let wanted = match &model.sessions {
            Some(sheet) => sheet.search_focus(cx),
            None if model.answering() => {
                let target = model.question.as_ref()?.target(cx);
                if model.composer.focus_handle(cx).is_focused(window) {
                    return Some(target);
                }
                target
            }
            None => model.composer.focus_handle(cx),
        };
        let held = model.focus.contains_focused(window, cx) || wanted.is_focused(window);
        (!held).then_some(wanted)
    }

    /// The focused chat pane's draft or the question in its place has the keyboard.
    pub(super) fn chat_composer_has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focused_chat().is_some_and(|model| {
            model.composer.focus_handle(cx).is_focused(window)
                || model
                    .question
                    .as_ref()
                    .is_some_and(|form| form.focused(window, cx))
        })
    }

    /// Keys in the focused chat's composer, before the field's own: Ctrl+V (Cmd+V) with an
    /// image on the clipboard attaches it, and long text becomes a file (Ctrl+Shift+V types
    /// it in); the transcript's paging keys; Alt+Up edits the last queued prompt; in a
    /// draft, Alt+T, F, D, B and M (Option on macOS) open something else in its place,
    /// typed text or not; the completion list's arrows, Tab and Escape; Up and Down walk
    /// earlier prompts; with the draft empty, Enter answers a waiting permission with its
    /// first allow option; Escape does what `chat_escape` says and keeps the keyboard in
    /// the draft.
    pub(super) fn chat_composer_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.chat_composer_has_keyboard(window, cx) {
            return false;
        }
        let Some(chat) = self
            .focused_pane()
            .and_then(|pane| self.pane_chat_content(pane))
            .map(|chat| chat.id.clone())
        else {
            return false;
        };
        if self.dismiss_chat_overlay(&chat, key) || self.chat_run_review_key(&chat, key) {
            cx.notify();
            return true;
        }
        if let Some(model) = self.chat.chats.get(&chat)
            && let Some(form) = &model.question
        {
            if !form.hidden {
                return self.chat_question_key(&chat, key, window, cx);
            }
            if key.key == "tab"
                && key.modifiers.shift
                && !key.modifiers.control
                && !key.modifiers.platform
                && !key.modifiers.alt
            {
                self.show_chat_question(&chat, window, cx);
                return true;
            }
        }
        let modifiers = &key.modifiers;
        if let Some(inline) = chat_paste_key(key) {
            if inline {
                return self.paste_chat_text(&chat, true, window, cx);
            }
            return self.paste_chat_image(cx) || self.paste_chat_text(&chat, false, window, cx);
        }
        if models::opens_picker(key) {
            self.open_model_picker(&chat, PickerColumn::Models, window, cx);
            cx.notify();
            return true;
        }
        if search::opens_find(key) {
            self.open_chat_find(&chat, window, cx);
            cx.notify();
            return true;
        }
        if search::opens_recall(key) {
            self.open_chat_recall(&chat, window, cx);
            cx.notify();
            return true;
        }
        if self.chat_scroll_key(&chat, key) {
            return true;
        }
        let alt_only =
            modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift;
        if key.key == "up" && alt_only && self.edit_last_queued_chat(&chat, window, cx) {
            return true;
        }
        if key.key == "t" && alt_only && self.cycle_chat_thinking(&chat, window, cx) {
            cx.notify();
            return true;
        }
        if key.key == "p" && alt_only && self.toggle_chat_plan(&chat) {
            cx.notify();
            return true;
        }
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            return false;
        }
        if self.chat_completion_key(&chat, &key.key, window, cx) {
            return true;
        }
        if matches!(key.key.as_str(), "up" | "down")
            && self.recall_chat_prompt(&chat, key.key == "up", window, cx)
        {
            return true;
        }
        let Some(model) = self.chat.chats.get(&chat) else {
            return false;
        };
        let empty = model.composer.read(cx).value().trim().is_empty();
        let editing = model.editing.is_some();
        match key.key.as_str() {
            "enter" if empty && !editing => self.answer_chat_permission_by_kind(
                &chat,
                &["allow_once", "allow_always"],
                window,
                cx,
            ),
            "escape" => {
                let state = model.state.as_ref();
                let permission = state.is_some_and(|state| state.permission.is_some());
                let working = state.is_some_and(ChatState::working);
                match chat_escape(editing, empty, permission, working) {
                    ChatEscape::EndQueuedEdit => {
                        if let Some(model) = self.chat.chats.get_mut(&chat) {
                            model.end_queued_edit(window, cx);
                        }
                    }
                    ChatEscape::Reject => {
                        self.answer_chat_permission_by_kind(
                            &chat,
                            &["reject_once", "reject_always"],
                            window,
                            cx,
                        );
                    }
                    ChatEscape::Stop => self.cancel_chat(&chat, window, cx),
                    ChatEscape::Nothing => {}
                }
                true
            }
            _ => false,
        }
    }

    /// Page Up and Page Down scroll chat `chat`'s transcript by a page less a line, and
    /// Ctrl+End (Cmd+Down) goes back to the newest entry, while no list or menu of the
    /// chat is open; whether `key` was one of them.
    fn chat_scroll_key(&mut self, chat: &str, key: &Keystroke) -> bool {
        // A line of message text stays in view across a page.
        let line = self.chat_body_size() * 1.5;
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return false;
        };
        if model.menu.is_some()
            || model.picker.is_some()
            || model.completion.is_some()
            || model.sessions.is_some()
        {
            return false;
        }
        let modifiers = &key.modifiers;
        let plain = !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.shift;
        let latest = !modifiers.alt
            && !modifiers.shift
            && if cfg!(target_os = "macos") {
                modifiers.platform && !modifiers.control && key.key == "down"
            } else {
                modifiers.control && !modifiers.platform && key.key == "end"
            };
        match key.key.as_str() {
            "pageup" | "pagedown" if plain => model.scroller.page(key.key == "pagedown", line),
            _ if latest => model.scroller.scroll_to_end(),
            _ => return false,
        }
        model.touch_transcript();
        true
    }

    /// Keys in a chat pane that its composer and fields left alone.
    fn chat_key_down(
        &mut self,
        pane_id: &PaneId,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.pane_chat_content(pane_id).map(|chat| chat.id.clone()) else {
            return;
        };
        let composer_focused = self
            .chat
            .chats
            .get(&chat)
            .is_some_and(|model| model.composer.focus_handle(cx).is_focused(window));
        if composer_focused {
            // Text belongs to the composer; its keys were taken before it.
            return;
        }
        let key = &event.keystroke;
        if self.dismiss_chat_overlay(&chat, key) || self.chat_run_review_key(&chat, key) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(model) = self.chat.chats.get(&chat) else {
            return;
        };
        if let Some(sheet) = &model.sessions {
            // Its search took its keys before it, and types the rest.
            if !sheet.search_focus(cx).is_focused(window) {
                self.chat_sessions_key(&chat, key, window, cx);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if model.answering()
            && model.focus.is_focused(window)
            && matches!(key.key.as_str(), "tab" | "escape")
            && self.chat_question_key(&chat, key, window, cx)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.chat_scroll_key(&chat, key) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if models::opens_picker(key) {
            if let Some(model) = self.chat.chats.get_mut(&chat) {
                model.show_composer();
            }
            self.open_model_picker(&chat, PickerColumn::Models, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if search::opens_find(key) {
            self.open_chat_find(&chat, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if search::opens_recall(key) {
            if let Some(model) = self.chat.chats.get_mut(&chat) {
                model.show_composer();
            }
            self.open_chat_recall(&chat, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key.key == "p"
            && key.modifiers.alt
            && !key.modifiers.control
            && !key.modifiers.platform
            && !key.modifiers.shift
            && self.toggle_chat_plan(&chat)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(model) = self.chat.chats.get(&chat) else {
            return;
        };
        let modifiers = &key.modifiers;
        let plain = !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.shift;
        let escape = key.key == "escape" && plain;
        if !model.focus.is_focused(window) && !escape {
            // The transcript's text or a question's field has the keyboard.
            return;
        }
        // A paste with the chat itself focused (after a click on its thumbnails or page)
        // goes to the draft, as it would with the draft focused.
        if let Some(inline) = chat_paste_key(key) {
            if let Some(model) = self.chat.chats.get_mut(&chat) {
                model.show_composer();
                window.focus(&model.composer.focus_handle(cx), cx);
            }
            let handled = !inline
                && (self.paste_chat_image(cx) || self.paste_chat_text(&chat, false, window, cx));
            if !handled {
                self.paste_chat_text(&chat, true, window, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let permission = model
            .state
            .as_ref()
            .is_some_and(|state| state.permission.is_some());
        let answered = permission
            && plain
            && match key.key.as_str() {
                "enter" => self.answer_chat_permission_by_kind(
                    &chat,
                    &["allow_once", "allow_always"],
                    window,
                    cx,
                ),
                "escape" => self.answer_chat_permission_by_kind(
                    &chat,
                    &["reject_once", "reject_always"],
                    window,
                    cx,
                ),
                _ => false,
            };
        // Esc never leaves the chat: Ctrl+Shift+E (Cmd+Shift+E) or the pane menu shows a
        // terminal's shell.
        if !answered {
            self.handle_app_key(event, window, cx);
        }
        // Nothing typed in a chat reaches a shell.
        cx.stop_propagation();
        cx.notify();
    }

    /// Chat pane `pane_id`, showing `chat`: a header, the transcript, and the composer
    /// under whatever waits on the reader, or while it is a draft, its message box in the
    /// middle; the session picker over them while open.
    pub(super) fn render_chat_pane(
        &self,
        pane_id: &PaneId,
        chat: &ChatContent,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(model) = self.chat.chats.get(&chat.id) else {
            return div().flex_1().into_any_element();
        };
        let colors = *self.colors();
        let key_pane = pane_id.clone();
        let drop_pane = pane_id.clone();
        let drop_chat = chat.id.clone();
        let pane = div()
            .group(CHAT_DROP_GROUP)
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&model.focus)
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.chat_key_down(&key_pane, event, window, cx);
            }))
            // Files dropped anywhere on the chat attach to the next prompt, and the
            // keyboard goes to the draft to say what they are for.
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, window, cx| {
                    this.focus_pane(drop_pane.clone());
                    if let Some(model) = this.chat.chats.get_mut(&drop_chat) {
                        model.show_composer();
                        window.focus(&model.composer.focus_handle(cx), cx);
                    }
                    this.attach_chat_paths(&drop_chat, paths.paths().to_vec(), cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when(!model.draft(chat), |pane| {
                pane.child(self.render_chat_header(chat, model, cx))
            })
            .map(|pane| {
                if model.draft(chat) {
                    pane.child(self.render_chat_draft(pane_id, chat, model, cx))
                } else {
                    // The transcript is a view of its own (`transcript`), drawn again
                    // only when what it shows changed; this sizes it.
                    let transcript = model
                        .transcript
                        .clone()
                        .cached(StyleRefinement::default().size_full());
                    // Markdown consumes link clicks on mouse-up. Delay the pane
                    // menu until then so it doesn't cover the link first.
                    let menu_pane = pane_id.clone();
                    pane.child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                                    this.open_pane_menu(
                                        &menu_pane,
                                        event.position,
                                        Anchor::TopLeft,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }),
                            )
                            .child(transcript)
                            .child({
                                let geometry = model.status_bounds.clone();
                                gpui::canvas(
                                    move |bounds, _, _| geometry.top.set(bounds.top()),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                            })
                            .when_some(model.find.as_ref(), |area, find| {
                                area.child(self.render_chat_find(chat, find, cx))
                            }),
                    )
                    .child(self.render_chat_footer(chat, model, false, cx))
                }
            })
            .when_some(model.figure_preview.as_ref(), |pane, preview| {
                pane.child(preview.render(&chat.id, cx))
            })
            .when_some(model.sessions.as_ref(), |pane, sheet| {
                pane.child(self.render_chat_sessions(chat, model, sheet, cx))
            })
            .when_some(model.run_review.as_ref(), |pane, modal| {
                pane.child(self.render_chat_run_review(chat, model, modal, cx))
            });
        WithRemSize {
            rem: px(
                DEFAULT_REM * self.config.chat_text_size / crate::config::DEFAULT_CHAT_TEXT_SIZE
            ),
            child: pane.into_any_element(),
        }
        .into_any_element()
    }

    /// Message text's size in pixels at the chat text size: `UI_BODY_TEXT_SIZE` in the
    /// chat's rem.
    fn chat_body_size(&self) -> Pixels {
        px(UI_BODY_TEXT_SIZE * self.config.chat_text_size / crate::config::DEFAULT_CHAT_TEXT_SIZE)
    }

    /// The harness, the chat's title ("New thread" while it is a draft), where it runs
    /// (its folder or worktree, its Git branch, WSL), whether it is reachable, and its
    /// menu. The one place the chat says where it is.
    fn render_chat_header(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let title = if model.draft(chat) {
            Some("New thread".to_owned())
        } else {
            model.state.as_ref().and_then(chat_title)
        };
        let reconnecting = match &model.link {
            Link::Reconnecting(error) => Some(error.clone()),
            Link::Connecting | Link::Live => None,
        };
        let place = match &chat.environment {
            ContentEnvironment::Host if cfg!(windows) => "Windows".to_owned(),
            ContentEnvironment::Host => "Local".to_owned(),
            ContentEnvironment::Wsl { distribution } => format!("WSL: {distribution}"),
        };
        let wsl = matches!(chat.environment, ContentEnvironment::Wsl { .. }).then(|| place.clone());
        let branch = match &model.repo {
            Repo::At {
                branch: Some(branch),
                ..
            } if chat.worktree.is_none() => Some(branch.clone()),
            _ => None,
        };
        let meta = |id: &'static str| {
            div()
                .id(id)
                .min_w_0()
                .max_w(ui_rems(200.0))
                .overflow_hidden()
                .flex()
                .items_center()
                .gap_1()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(muted)
        };
        let truncated = |text: String| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(text)
        };
        div()
            .flex_none()
            .h(ui_rems(HEIGHT_TOOLBAR))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(color(colors.border))
            .child(
                img(harness_mark(chat.harness))
                    .flex_none()
                    .size(ui_rems(ICON_MARK)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(chat.harness.name()),
            )
            .when_some(title, |header, title| {
                header.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                        .child(title),
                )
            })
            .when_some(chat.worktree.as_ref(), |header, worktree| {
                header.child(
                    meta("chat-worktree-badge")
                        .px_1p5()
                        .py_0p5()
                        .rounded(ui_rems(RADIUS_CONTROL))
                        .bg(color(colors.surface_hover))
                        .child(controls::glyph(IconName::GitBranch, muted))
                        .child(truncated(worktree.branch.clone()))
                        .tooltip_show_delay(controls::tooltip_delay())
                        .tooltip(controls::tooltip(
                            format!("Worktree: {}", worktree.branch),
                            Some(format!("{} · {place}", chat.folder).into()),
                            None,
                        )),
                )
            })
            .when(chat.worktree.is_none(), |header| {
                header.child(
                    meta("chat-folder")
                        .child(truncated(model.folder_label.to_string()))
                        .tooltip_show_delay(controls::tooltip_delay())
                        .tooltip(controls::tooltip(
                            chat.folder.clone(),
                            Some(place.clone().into()),
                            None,
                        )),
                )
            })
            .when_some(branch, |header, branch| {
                header.child(
                    meta("chat-branch")
                        .child(controls::glyph(IconName::GitBranch, muted))
                        .child(truncated(branch)),
                )
            })
            .when_some(wsl, |header, wsl| {
                header.child(
                    meta("chat-environment")
                        .child(controls::glyph(IconName::Terminal, muted))
                        .child(truncated(wsl)),
                )
            })
            .child(div().flex_1())
            .when_some(reconnecting, |header, error| {
                header.child(
                    div()
                        .id("chat-reconnecting")
                        .min_w_0()
                        .truncate()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child("Reconnecting…")
                        .tooltip_show_delay(controls::tooltip_delay())
                        .tooltip(controls::tooltip(error, None, None)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .child(self.render_chat_menu(chat, model, cx)),
            )
            .into_any_element()
    }

    /// A centred message in place of the transcript, with what went wrong and an action
    /// under it.
    fn chat_message(
        &self,
        title: SharedString,
        detail: Option<String>,
        action: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let actions = (detail.is_some() || action.is_some()).then(|| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .when_some(detail, |actions, detail| {
                    actions.child(
                        div()
                            .max_w(ui_rems(480.0))
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .child(detail),
                    )
                })
                .children(action)
                .into_any_element()
        });
        controls::empty_state(title, actions, cx)
            .flex_1()
            .min_h_0()
            .into_any_element()
    }

    /// Restart (`RestartChat`) for chat `chat`, whose harness failed.
    fn chat_restart_button(&self, chat: &str, cx: &Context<Self>) -> AnyElement {
        let id = chat.to_owned();
        text_button("chat-restart", "Retry")
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.restart_chat(&id, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Chat `chat`'s transcript, following the newest entry while the reader is at the
    /// bottom and staying put while they read further up; before there is one, what is
    /// happening. Drawn by the chat's `TranscriptView`.
    fn render_chat_transcript(
        &self,
        chat: &str,
        model: &ChatModel,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let harness = model.harness();
        let name = harness.name();
        let Some(state) = &model.state else {
            return match &model.link {
                Link::Reconnecting(error) => self.chat_message(
                    "Could not reach the chat".into(),
                    Some(error.clone()),
                    None,
                    cx,
                ),
                Link::Connecting | Link::Live => {
                    self.chat_message(format!("Starting {name}…").into(), None, None, cx)
                }
            };
        };
        if state.entries.is_empty() && model.pending.is_empty() {
            return match &state.status {
                ChatStatus::Starting => {
                    self.chat_message(format!("Starting {name}…").into(), None, None, cx)
                }
                ChatStatus::Failed { message } => self.chat_message(
                    format!("{name} stopped").into(),
                    Some(message.clone()),
                    Some(self.chat_restart_button(chat, cx)),
                    cx,
                ),
                ChatStatus::Ready | ChatStatus::Working { .. } => self.chat_message(
                    format!("Ask {name} about {}", model.folder_label).into(),
                    None,
                    None,
                    cx,
                ),
            };
        }
        let now = Instant::now();
        if model.disclosures.moving(now) {
            window.request_animation_frame();
        }
        let rows = model.rows.clone();
        let frame = Rc::new(RowFrame {
            app: cx.entity().downgrade(),
            chat: chat.into(),
            colors: *self.colors(),
            body_size: self.chat_body_size(),
            scale_factor: window.scale_factor(),
            mono: self.typography.font.family.clone(),
            mark: harness_mark(harness),
            permission: state.permission.clone(),
            // Retry resends the last prompt after a turn that failed.
            retry: model.send_refusal(ChatDelivery::Prompt).is_none(),
            diff_refusal: diff_refusal(&model.repo),
            dark: self.theme.is_dark(),
            syntax: gpui_component::theme::Theme::global(cx)
                .highlight_theme
                .clone(),
            disclosures: model.disclosures.clone(),
            now,
            find_match: model.find.as_ref().and_then(search::ChatFind::active_row),
        });
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child({
                let plan = model.plan.clone();
                let pending_from = model.rows.len() - model.pending.len();
                model.scroller.render(move |index, cx| {
                    let row = rows::render_row(&rows, &plan, index, &frame, cx);
                    if index < pending_from {
                        return row;
                    }
                    div()
                        .w_full()
                        .opacity(PENDING_OPACITY)
                        .child(row)
                        .into_any_element()
                })
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_in_a_chat_stops_the_turn_and_never_leaves_the_chat() {
        assert_eq!(chat_escape(false, true, false, false), ChatEscape::Nothing);
        assert_eq!(chat_escape(false, false, false, false), ChatEscape::Nothing);
        assert_eq!(chat_escape(false, false, false, true), ChatEscape::Stop);
        // A waiting permission is turned down first while the draft is empty.
        assert_eq!(chat_escape(false, true, true, true), ChatEscape::Reject);
        assert_eq!(chat_escape(false, false, true, true), ChatEscape::Stop);
        assert_eq!(
            chat_escape(true, true, true, true),
            ChatEscape::EndQueuedEdit
        );
    }

    fn prompt(text: &str) -> ChatEntry {
        ChatEntry::User {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: None,
            ended_ms: None,
        }
    }

    #[test]
    fn chat_title_never_uses_prompt_text_while_a_name_is_pending() {
        let mut state = ChatState {
            entries: vec![prompt("A private customer name")],
            ..ChatState::default()
        };
        assert_eq!(chat_title(&state), None);
        state.apply(ChatEvent::Title {
            title: Some("Fix sign-in".into()),
        });
        assert_eq!(chat_title(&state).as_deref(), Some("Fix sign-in"));
    }

    fn pending(text: &str, send: u64, after: usize) -> Pending {
        Pending {
            entry: prompt(text),
            send,
            after,
            accepted: false,
        }
    }

    fn queued(id: u64, text: &str) -> ChatQueued {
        ChatQueued {
            id,
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn the_daemons_entry_takes_the_place_of_the_prompt_it_repeats() {
        let sent = [pending("fix it", 1, 0), pending("and test it", 2, 0)];
        assert_eq!(pending_entry(&sent, &prompt("fix it")), Some(0));
        // A later prompt can arrive first: a steer the harness takes before the next turn.
        assert_eq!(pending_entry(&sent, &prompt("and test it")), Some(1));
        // Another prompt, the agent's reply or a switch line is not one of them.
        assert_eq!(pending_entry(&sent, &prompt("something else")), None);
        assert_eq!(
            pending_entry(
                &sent,
                &ChatEntry::Agent {
                    text: "fix it".into()
                }
            ),
            None
        );
        // Its attachments must match too.
        let with_file = ChatEntry::User {
            text: "fix it".into(),
            files: vec!["C:/repo/a.rs".into()],
            images: Vec::new(),
            sent_ms: Some(1),
            ended_ms: None,
        };
        assert_eq!(pending_entry(&sent, &with_file), None);
    }

    #[test]
    fn the_same_prompt_sent_twice_is_taken_once_per_entry() {
        let mut sent = vec![pending("again", 1, 0), pending("again", 2, 0)];
        let first = pending_entry(&sent, &prompt("again")).unwrap();
        assert_eq!(sent.remove(first).send, 1);
        let second = pending_entry(&sent, &prompt("again")).unwrap();
        assert_eq!(sent.remove(second).send, 2);
        assert_eq!(pending_entry(&sent, &prompt("again")), None);
    }

    #[test]
    fn a_prompt_the_daemon_queued_leaves_the_transcript_for_the_queue() {
        let sent = [pending("steer this", 1, 3), pending("and this", 2, 3)];
        let was = [queued(7, "steer this")];
        // The same text queued earlier is not this prompt; only what was newly queued is.
        assert_eq!(queued_pending(&sent, &was, &was), Vec::<usize>::new());
        let now = [queued(7, "steer this"), queued(8, "steer this")];
        assert_eq!(queued_pending(&sent, &was, &now), vec![0]);
        let both = [queued(8, "and this"), queued(9, "steer this")];
        assert_eq!(queued_pending(&sent, &[], &both), vec![0, 1]);
    }

    #[test]
    fn worktree_reset_keeps_the_accepted_opening_prompt_until_its_entry_arrives() {
        let mut sent = pending("first", 1, 0);
        sent.accepted = true;
        let sent = [sent];
        let mut state = ChatState {
            worktree: Some(ChatWorktree {
                repo: "/repo".into(),
                branch: "compi/abcdef".into(),
            }),
            ..ChatState::default()
        };
        assert!(settled_pending(&sent, &state).is_empty());
        state.entries.push(prompt("first"));
        assert_eq!(settled_pending(&sent, &state), [0]);
    }

    #[test]
    fn worktree_removal_closes_only_the_chat_in_its_current_layout() {
        let chat = crate::chat::new_chat(
            ChatHarness::Omp,
            ContentEnvironment::Host,
            "/repo".into(),
            None,
        );
        let id = chat.id.clone();
        let tab = TabId::new("tab");
        let pane = PaneId::new("chat");
        let content = PaneContent::Chat(chat);
        let single = LayoutNode::Content {
            pane_id: pane.clone(),
            content: content.clone(),
        };
        assert_eq!(worktree_close(&single, Some(&tab), "other"), None);
        assert_eq!(
            worktree_close(&single, Some(&tab), &id),
            Some(WorkspaceMutation::RemoveTab {
                tab_id: tab.clone()
            })
        );
        let split = LayoutNode::Split {
            axis: compi_protocol::SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(LayoutNode::terminal(
                PaneId::new("shell"),
                SurfaceId::new("s"),
            )),
            second: Box::new(single),
        };
        assert_eq!(
            worktree_close(&split, Some(&tab), &id),
            Some(WorkspaceMutation::RemovePane {
                pane_id: pane.clone()
            })
        );
        let view = LayoutNode::Pane {
            pane_id: pane.clone(),
            surface_id: SurfaceId::new("s"),
            view: Some(compi_protocol::PaneView {
                content,
                side: compi_protocol::PaneSide::View,
            }),
        };
        assert_eq!(
            worktree_close(&view, Some(&tab), &id),
            Some(WorkspaceMutation::CloseView { pane_id: pane })
        );
    }

    #[test]
    fn worktree_session_and_rename_sync_only_after_both_sides_move() {
        let mut chat = crate::chat::new_chat(
            ChatHarness::Omp,
            ContentEnvironment::Host,
            "/repo".into(),
            None,
        );
        let old = ChatState {
            session: Some("original".into()),
            ..ChatState::default()
        };
        let moved = ChatState {
            worktree: Some(ChatWorktree {
                repo: "/repo".into(),
                branch: "compi/fix".into(),
            }),
            session: Some("in-worktree".into()),
            ..ChatState::default()
        };
        assert!(!same_checkout(&chat, &moved));
        chat.folder = "/trees/abcdef".into();
        chat.worktree = Some(ChatWorktree {
            repo: "/repo".into(),
            branch: "compi/abcdef".into(),
        });
        assert!(!same_checkout(&chat, &old));
        // A watcher receives the first entry and rename incrementally, not
        // another whole state with `thread` set.
        assert!(same_checkout(&chat, &moved));
    }

    #[test]
    fn a_whole_state_settles_what_it_holds_and_what_was_accepted() {
        let mut sent = vec![
            pending("first", 1, 1),
            pending("queued", 2, 1),
            pending("on its way", 3, 1),
            pending("taken", 4, 1),
        ];
        sent[3].accepted = true;
        let state = ChatState {
            // "first" before the send does not count; the one after it does.
            entries: vec![prompt("first"), prompt("first")],
            queued: vec![queued(1, "queued")],
            ..ChatState::default()
        };
        assert_eq!(settled_pending(&sent, &state), vec![0, 1, 3]);
        // An entry from before the send settles nothing.
        let earlier = ChatState {
            entries: vec![prompt("first")],
            ..ChatState::default()
        };
        assert_eq!(settled_pending(&sent[..1], &earlier), Vec::<usize>::new());
    }

    #[test]
    fn a_refused_prompt_comes_back_before_what_was_typed_since() {
        assert_eq!(restored_draft("fix it", ""), "fix it");
        assert_eq!(restored_draft("fix it", "  \n"), "fix it");
        assert_eq!(restored_draft("fix it\n", "and test"), "fix it\nand test");
    }
}
