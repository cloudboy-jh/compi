//! Projection of the live chat or the thread index. Reads never use Chat::lock:
//! dropping that guard publishes alerts and may save a transcript.
use super::{
    Chat, ChatHub, Inner, ThreadRecord, evidence, lock, names, now_ms, threads::ThreadSummary,
};
use compi_protocol::ContentEnvironment;
use compi_protocol::chat::{ChatEntry, ChatEvent, ChatLogin, ChatLoginStep, ChatState, ChatStatus};
use compi_protocol::thread_metadata::{
    Decision, Evidence, Outcome, State, ThreadMetadata, TitleSource, Turn,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::path::Path;
use std::sync::{
    LazyLock, OnceLock,
    atomic::{AtomicU64, Ordering},
};

/// One namespace across agents, threads, reopens and both kinds of question.
/// Start a fresh range on daemon start, not at 1 again for every new Inner.
pub(super) fn next_id() -> u64 {
    static NEXT: LazyLock<AtomicU64> = LazyLock::new(|| {
        // Keep existing numeric decision IDs exactly representable by JSON
        // clients using doubles. RandomState has fresh keys in each process.
        AtomicU64::new(RandomState::new().hash_one(std::process::id()) & ((1 << 52) - 1))
    });
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct TurnRecord {
    pub turn: Turn,
    /// The transcript boundary stays put when a steer adds another user entry.
    first: usize,
    /// Native turns, not prompts: a steer adds a prompt to the same turn.
    #[serde(default)]
    pub turns: usize,
    #[serde(default)]
    pub completed_turns: usize,
}

impl TurnRecord {
    pub fn entries<'a>(&self, entries: &'a [ChatEntry]) -> &'a [ChatEntry] {
        entries.get(self.first..).unwrap_or_default()
    }

    pub fn observe(&self, entries: &[ChatEntry]) -> Evidence {
        evidence::observe(self.entries(entries))
    }

    /// Older records lack counters. Only Compi sends have times, and steers
    /// in the same turn share an end time. The last turn has its own boundary.
    fn with_counts(mut self, entries: &[ChatEntry]) -> Self {
        if self.turns != 0 {
            return self;
        }
        self.turns = 1;
        self.completed_turns = usize::from(
            self.turn.ended_ms.is_some()
                && matches!(self.turn.outcome, Some(Outcome::Ended) | None),
        );
        let mut ended = None;
        let mut failed = false;
        for entry in entries.iter().take(self.first).rev() {
            match entry {
                ChatEntry::Error { .. } | ChatEntry::Cancelled => failed = true,
                ChatEntry::User {
                    sent_ms: Some(_),
                    ended_ms,
                    ..
                } if ended_ms.is_none() || *ended_ms != ended => {
                    self.turns += 1;
                    self.completed_turns += usize::from(!failed && ended_ms.is_some());
                    ended = *ended_ms;
                    failed = false;
                }
                _ => {}
            }
        }
        self
    }
}

impl ThreadRecord {
    pub(super) fn last_turn(&self) -> Option<TurnRecord> {
        if let Some(mut record) = self.turn.clone() {
            // No live owner: an unclosed turn was interrupted. There is no
            // observed end time in this case, even if the UI settles open calls.
            if record.turn.outcome.is_none() && record.turn.ended_ms.is_none() {
                record.turn.outcome = Some(Outcome::Interrupted);
            }
            return Some(record.with_counts(&self.entries));
        }
        // Legacy files only time Compi sends. Don't invent a turn for an import.
        let (first, started_ms, ended_ms) =
            self.entries
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, entry)| match entry {
                    ChatEntry::User {
                        sent_ms: Some(start),
                        ended_ms,
                        ..
                    } => Some((i, *start, *ended_ms)),
                    _ => None,
                })?;
        let outcome = match self.entries.last() {
            Some(ChatEntry::Cancelled) => Some(Outcome::Cancelled),
            Some(ChatEntry::Error { .. }) => Some(Outcome::Failed),
            _ if ended_ms.is_none() => Some(Outcome::Interrupted),
            _ => None,
        };
        let record = TurnRecord {
            first,
            turns: 0,
            completed_turns: 0,
            turn: Turn {
                id: format!("legacy-{started_ms}-{first}"),
                started_ms,
                ended_ms,
                outcome,
            },
        };
        Some(record.with_counts(&self.entries))
    }
}

#[derive(Default)]
pub(super) struct Progress {
    pub turn: Option<TurnRecord>,
    evidence: OnceLock<Evidence>,
    ready_id: u64,
    login_id: u64,
    updated_ms: u64,
}

impl Progress {
    pub fn event(&mut self, before: &ChatState, event: &ChatEvent) {
        match event {
            ChatEvent::Reset { .. } => *self = Self::default(),
            ChatEvent::Status {
                status: ChatStatus::Working { since_ms },
            } if !before.working() => {
                let mut first = before.entries.len();
                if matches!(
                    before.entries.last(),
                    Some(ChatEntry::User {
                        sent_ms: Some(_),
                        ended_ms: None,
                        ..
                    })
                ) {
                    first -= 1;
                }
                let previous = self.turn.as_ref();
                self.turn = Some(TurnRecord {
                    first,
                    turns: previous.map_or(1, |record| record.turns + 1),
                    completed_turns: previous.map_or(0, |record| record.completed_turns),
                    turn: Turn {
                        id: opaque(&next_id().to_string()),
                        started_ms: *since_ms,
                        ended_ms: None,
                        outcome: None,
                    },
                });
                self.evidence.take();
            }
            ChatEvent::Status {
                status: ChatStatus::Failed { .. },
            } => self.finish(Outcome::Failed),
            ChatEvent::Status {
                status: ChatStatus::Ready,
            } if before.status != ChatStatus::Ready => self.ready_id = next_id(),
            ChatEvent::Session { session } if *session != before.session => {
                self.ready_id = next_id();
                if before.session.is_some() && !before.working() {
                    self.turn = None;
                    self.evidence.take();
                }
            }
            ChatEvent::Permission { .. }
            | ChatEvent::Question { .. }
            | ChatEvent::Queued { .. } => self.ready_id = next_id(),
            ChatEvent::Login { login } => {
                if login_target(login.as_ref()) != login_target(before.login.as_ref()) {
                    self.login_id = next_id();
                    self.ready_id = next_id();
                }
            }
            ChatEvent::Entry { .. } | ChatEvent::Replace { .. } => {
                self.evidence.take();
            }
            ChatEvent::Text { .. } => {}
            _ => return,
        }
        self.updated_ms = now_ms();
    }

    pub fn finish(&mut self, outcome: Outcome) {
        if let Some(record) = &mut self.turn
            && record.turn.outcome.is_none()
            && record.turn.ended_ms.is_none()
        {
            record.completed_turns += usize::from(outcome == Outcome::Ended);
            record.turn.ended_ms = Some(now_ms());
            record.turn.outcome = Some(outcome);
        }
    }
}

impl ChatHub {
    /// Resolve only a live chat. Most IDs pass through verbatim; the private
    /// ones are addressable only by their projected identifier.
    pub(super) fn chat_by_metadata_id(&self, id: &str) -> Option<std::sync::Arc<Chat>> {
        let chats = lock(&self.chats);
        if plain_thread_id(id) {
            return chats.get(id).cloned();
        }
        let digest = id.strip_prefix("id-").filter(|s| s.len() == 64)?;
        chats.iter().find_map(|(raw, chat)| {
            (!plain_thread_id(raw) && opaque(raw) == digest).then(|| chat.clone())
        })
    }

    pub(crate) fn thread_metadata(&self) -> Vec<ThreadMetadata> {
        let mut rows: HashMap<_, _> = self
            .threads
            .list()
            .into_iter()
            .map(|s| (s.chat.id.clone(), (s, Live::default())))
            .collect();
        // Include a first send even when persistence is unavailable. Never hold
        // the hub lock while looking up a directory or inspecting a turn.
        let chats: Vec<_> = lock(&self.chats).values().cloned().collect();
        for chat in chats {
            if let Some(row) = live(&chat) {
                rows.insert(chat.content.id.clone(), row);
            }
        }
        let mut projects = HashMap::new();
        let mut rows: Vec<_> = rows
            .into_values()
            .map(|(summary, live)| {
                let folder = summary.chat.project_folder();
                let host = summary.chat.environment == ContentEnvironment::Host;
                let (project, branch) = projects
                    .entry((host, folder.to_owned()))
                    .or_insert_with(|| location(host, folder));
                let branch = match &summary.chat.worktree {
                    Some(worktree) => branch_name(&worktree.branch),
                    None => branch.clone(),
                };
                project_row(summary, live, project.clone(), branch)
            })
            .collect();
        rows.sort_unstable_by(|a, b| {
            b.updated_ms
                .cmp(&a.updated_ms)
                .then_with(|| a.thread_id.cmp(&b.thread_id))
        });
        rows
    }
}

#[derive(Default)]
struct Live {
    state: Option<State>,
    decision: Option<Decision>,
    reply_id: Option<String>,
    follow_up: bool,
}

fn live(chat: &Chat) -> Option<(ThreadSummary, Live)> {
    let inner = lock(&chat.inner);
    let times = inner.thread?;
    if inner.closed {
        return None;
    }
    let (title, title_source) = inner.thread_name();
    let progress = &inner.progress;
    let evidence = *progress.evidence.get_or_init(|| {
        progress
            .turn
            .as_ref()
            .map(|t| t.observe(&inner.state.entries))
            .unwrap_or_default()
    });
    let mut content = chat.content.clone();
    content.session.clone_from(&inner.state.session);
    content.worktree.clone_from(&inner.state.worktree);
    let summary = ThreadSummary {
        chat: content,
        title_echo: title
            .as_deref()
            .is_some_and(|s| names::echo(s, &inner.state.entries)),
        title,
        title_source,
        model: inner.model.clone(),
        created_ms: times.created_ms,
        updated_ms: times.updated_ms.max(progress.updated_ms),
        turn: progress.turn.as_ref().map(|t| t.turn.clone()),
        evidence,
    };
    let pending = decision(&inner);
    let state = if pending.is_some() {
        State::Waiting
    } else {
        match inner.state.status {
            ChatStatus::Starting => State::Starting,
            ChatStatus::Working { .. } => State::Working,
            ChatStatus::Failed { .. } => State::Failed,
            ChatStatus::Ready => State::Idle,
        }
    };
    let reply_id = match pending {
        Some((_, id)) => Some(inner.reply_id(id)),
        None => inner.follow_up_id(),
    };
    let follow_up = pending.is_none() && reply_id.is_some();
    Some((
        summary,
        Live {
            state: Some(state),
            decision: pending.map(|(kind, _)| kind),
            reply_id,
            follow_up,
        },
    ))
}

impl Inner {
    fn reply_id(&self, id: u64) -> String {
        let turn = self
            .progress
            .turn
            .as_ref()
            .map_or("", |t| t.turn.id.as_str());
        let session = self.state.session.as_deref().unwrap_or_default();
        opaque(&format!("{id}:{turn}:{session}"))
    }

    /// The snapshot and checked send use the same readiness predicate. An
    /// agent able to create a session on its first prompt isn't enough here.
    fn follow_up_id(&self) -> Option<String> {
        if self.closed
            || self.thread.is_none()
            || !self.initialized
            || self.agent.is_none()
            || self.state.status != ChatStatus::Ready
            || self.state.session.as_deref()?.is_empty()
            || decision(self).is_some()
            || self.model_refusal().is_some()
            || self.opening.is_some()
            || !self.queue.is_empty()
        {
            return None;
        }
        Some(self.reply_id(self.progress.ready_id))
    }

    pub(super) fn matches_follow_up(&self, session_id: &str, reply_id: &str) -> bool {
        self.follow_up_id().as_deref() == Some(reply_id)
            && self
                .state
                .session
                .as_deref()
                .is_some_and(|s| opaque(s) == session_id)
    }
}

fn login_target(login: Option<&ChatLogin>) -> Option<(&str, Option<&str>, Option<&str>)> {
    let login = login.filter(|l| !l.sign_out)?;
    let prompt = match &login.step {
        ChatLoginStep::Code { prompt } => Some(prompt.as_str()),
        ChatLoginStep::Waiting { .. } if login.url.is_some() => None,
        _ => return None,
    };
    Some((&login.provider, login.url.as_deref(), prompt))
}

pub(super) fn decision(inner: &Inner) -> Option<(Decision, u64)> {
    if let Some(ask) = &inner.state.permission {
        Some((Decision::Permission, ask.id))
    } else if let Some(ask) = &inner.state.question {
        Some((Decision::Question, ask.id))
    } else if login_target(inner.state.login.as_ref()).is_some() {
        Some((Decision::SignIn, inner.progress.login_id))
    } else {
        None
    }
}

fn plain_thread_id(id: &str) -> bool {
    super::threads::valid_id(id) && label(id)
}

fn project_row(
    summary: ThreadSummary,
    live: Live,
    project: Option<String>,
    branch: Option<String>,
) -> ThreadMetadata {
    let state = live.state.unwrap_or(State::Closed);
    let mut evidence = summary.evidence;
    if state != State::Working {
        evidence.action = None;
    }
    if state == State::Closed && evidence.workers.is_some_and(|w| w.running > 0) {
        // Crash recovery cannot say what became of these workers.
        evidence.workers = None;
    }
    let title = summary.title.filter(|name| {
        label(name) && (summary.title_source == TitleSource::Generated || !summary.title_echo)
    });
    let model = summary.model.as_ref();
    let chat = summary.chat;
    ThreadMetadata {
        thread_id: if plain_thread_id(&chat.id) {
            chat.id
        } else {
            format!("id-{}", opaque(&chat.id))
        },
        session_id: chat.session.as_deref().map(opaque),
        title,
        title_source: summary.title_source,
        project,
        worktree: chat.worktree.is_some(),
        branch,
        harness: chat.harness,
        harness_name: chat.harness.name().to_owned(),
        model_id: model.map(|m| &m.value).filter(|s| qualified(s)).cloned(),
        model_name: model.map(|m| &m.name).filter(|s| label(s)).cloned(),
        created_ms: summary.created_ms,
        updated_ms: summary.updated_ms,
        state,
        turn: summary.turn,
        decision: live.decision,
        follow_up_available: live.follow_up,
        reply_id: live.reply_id,
        evidence,
    }
}

/// A session can itself be a file path. Use it for equality only.
fn opaque(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

/// Never ask Git, launch WSL or read a worktree's gitdir pointer to render a card.
fn location(host: bool, folder: &str) -> (Option<String>, Option<String>) {
    let found = host
        .then(|| crate::project::project_of(&ContentEnvironment::Host, folder))
        .flatten();
    let root = found.as_ref().map_or(folder, |f| f.project.root.as_str());
    let name = root
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| label(name))
        .map(str::to_owned);
    let branch = found.as_ref().filter(|f| f.in_git).and_then(|_| {
        let git = Path::new(root).join(".git");
        if !git.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let head = git.join("HEAD");
        let stat = head.symlink_metadata().ok()?;
        if !stat.is_file() || stat.len() > 256 {
            return None;
        }
        let value = std::fs::read_to_string(head).ok()?;
        branch_name(value.trim().strip_prefix("ref: refs/heads/")?)
    });
    (name, branch)
}

fn branch_name(value: &str) -> Option<String> {
    // Both the initial worktree id and the later prompt/title slug are private.
    (!value.starts_with("compi/") && qualified(value)).then(|| value.to_owned())
}

fn qualified(value: &str) -> bool {
    value.len() <= 96 && !value.contains(' ') && value.split('/').all(label)
}

/// Fail closed on paths, links, email, credential formats, hashes, control
/// characters and opaque machine tokens. Never truncate a rejected label.
fn label(text: &str) -> bool {
    if text.is_empty()
        || text.len() > 80
        || !text.chars().any(char::is_alphabetic)
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-()+·".contains(c))
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    ![
        "secret",
        "password",
        "passwd",
        "token",
        "credential",
        "bearer",
        "api key",
        "api_key",
        "api-key",
        "apikey",
        "private key",
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "github_pat_",
        "akia",
        "asia",
        "xoxb-",
        "eyj",
    ]
    .iter()
    .any(|part| lower.contains(part))
        && text
            .split_whitespace()
            .all(|s| !names::identifier(s) && s.split(['-', '_', '.']).all(|word| word.len() <= 24))
}
