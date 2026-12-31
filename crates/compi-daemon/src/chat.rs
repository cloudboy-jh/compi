//! Native agent chats: the daemon runs each chat's agent like a shell and talks to it
//! over its standard input and output, one JSON message per line, through the agent's
//! driver (`Wire`): OMP speaks the Agent Client Protocol (`acp`), Claude Code its
//! headless JSON stream (`claude`), Codex its app server's JSON-RPC (`codex`), Pi its
//! RPC mode's commands and events (`pi`). OpenCode runs a local HTTP server instead
//! (`opencode`), which says where it listens on its output. One launcher starts every
//! agent where the chat is (`launch`). The transcript lives here; windows watch a chat
//! (`WatchChat`) and get its state, then every change.
//!
//! A chat is keyed by its pane's chat ID and lives as long as a pane or view holds it:
//! once none does, its turn and harness stop (`ChatHub::retain`). Compi saves its
//! transcript as a thread (`threads`) until the thread is deleted
//! (`ChatHub::delete_thread`). The harness keeps its own session; watching a saved
//! thread again starts the harness on that session, after a restart of the daemon too,
//! and the transcript Compi saved stands in for the harness's replay.
use crate::program_status::ChatStatusHub;
use compi_protocol::chat::{
    ChatAgent, ChatAgentsFinished, ChatAnswers, ChatApproval, ChatChange, ChatChoice, ChatContent,
    ChatDelivery, ChatEntry, ChatEvent, ChatHarness, ChatImage, ChatLogin, ChatLoginStep,
    ChatPicks, ChatQueued, ChatSessionInfo, ChatState, ChatStatus, ChatTool, ChatToolStatus,
    ChatWorktree, MAX_CHAT_ATTACHMENTS, MAX_CHAT_IMAGE_BYTES, MAX_CHAT_IMAGES,
    MAX_CHAT_PROMPT_BYTES, MAX_CHAT_QUEUED, ThreadActivity, ThreadExport, ThreadInfo,
};
use compi_protocol::program_status::{BlockedKind, ProgramState, ProgramStatusRecord};
use compi_protocol::thread_metadata::{Outcome, TitleSource};
use compi_protocol::{ContentEnvironment, LayoutNode, Project, SurfaceId, WorkspaceSnapshot};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::ops::{Deref, DerefMut};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod acp;
mod checkout;
mod claude;
mod codex;
mod commits;
mod evidence;
mod export;
mod handoff;
mod launch;
mod login;
mod metadata;
mod names;
mod opencode;
mod orchestration;
mod pi;
mod saved;
mod status;
mod threads;
mod update;

use acp::Acp;
use claude::Claude;
use codex::Codex;
use launch::{Arg, Prepared};
use opencode::OpenCode;
use pi::Pi;
use threads::{ThreadRecord, ThreadStore};

pub(crate) use commits::{ChatCommits, CommitSpan};

/// Standard error kept to explain an exit.
const STDERR_TAIL_BYTES: usize = 2048;
/// How long a stopping harness may take to exit on its own once its input closes.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// How long a window waits for the harness to list its sessions.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the caller waits for OMP to confirm a live model selection.
const MODEL_SWITCH_TIMEOUT: Duration = Duration::from_secs(10);
/// A whole state sent to a window stays this small; tool output and diffs of the oldest
/// calls are left out beyond it, so a long session still fits one control frame.
const WATCH_STATE_BYTES: usize = 6 * 1024 * 1024;
/// Leave space for the enclosing `ServerControl` and its request ID.
const HISTORY_BYTES: usize = compi_protocol::MAX_CONTROL_PAYLOAD - 256;
/// The longest line a sub-agent's activity keeps, in characters.
const AGENT_ACTIVITY_CHARS: usize = 160;
#[cfg(windows)]
pub(crate) const WSL_EXE: &str = r"C:\Windows\System32\wsl.exe";

/// Per saved thread, the calls that ran `git commit` and the change of the thread they
/// were read at.
type SavedCommits = HashMap<String, (u64, Arc<[CommitSpan]>)>;

/// Every chat this daemon runs.
#[derive(Default)]
pub struct ChatHub {
    chats: Mutex<HashMap<String, Arc<Chat>>>,
    /// Private until their first prompt is validated. Lock after `chats`.
    launching: Mutex<HashMap<String, Arc<Chat>>>,
    /// Set under `chats` so a request still resolving a draft cannot start an agent
    /// after the last chat has ended.
    stopping: OnceLock<()>,
    /// First sends for one draft cannot create competing worktrees.
    handoffs: Mutex<std::collections::HashSet<String>>,
    status: ChatStatusHub,
    /// The daemon's instance, which harnesses get as a terminal's shell does.
    instance: OnceLock<Option<String>>,
    threads: Arc<ThreadStore>,
    commits: Mutex<SavedCommits>,
}

/// The daemon's chats.
pub fn hub() -> &'static ChatHub {
    static HUB: LazyLock<ChatHub> = LazyLock::new(ChatHub::default);
    &HUB
}

impl ChatHub {
    /// Names the daemon's instance for the harnesses started from now on, and keeps its
    /// threads apart from other instances'.
    pub fn set_instance(&self, instance: Option<&str>) {
        let _ = self.instance.set(instance.map(str::to_owned));
        self.threads.open(instance);
    }

    fn accepting_chats(&self) -> Result<MutexGuard<'_, HashMap<String, Arc<Chat>>>, String> {
        let chats = lock(&self.chats);
        if self.stopping.get().is_some() {
            return Err("daemon is stopping".into());
        }
        Ok(chats)
    }

    /// Finish open turns before flushing. The last streamed text may exist only in
    /// memory, and a pane closed just before shutdown can still have a queued save.
    pub(crate) fn shutdown(&self) {
        let mut chats = lock(&self.chats);
        let _ = self.stopping.set(());
        for (_, chat) in lock(&self.launching).drain() {
            chat.close();
        }
        for (_, chat) in chats.drain() {
            if let Some(record) = chat.end(EndReason::Shutdown) {
                self.threads.save(record);
            }
        }
        drop(chats);
        self.threads.flush();
    }

    /// The chat's whole state and a receiver of its later changes, starting the chat if it
    /// is not running: on its saved thread, its session resumed, when there is one.
    /// `approval` applies from the harness's next start, this one when it starts it; so
    /// does `surface`, the terminal whose view shows the chat, if one does. `picks` apply
    /// to the next new session, this one when it starts one.
    pub fn watch(
        &self,
        content: &ChatContent,
        approval: ChatApproval,
        picks: ChatPicks,
        surface: Option<SurfaceId>,
    ) -> Result<(ChatState, mpsc::Receiver<ChatEvent>), String> {
        let mut chats = self.accepting_chats()?;
        let chat = self.get_or_start(&mut chats, content, approval, &picks, surface.clone());
        let mut inner = chat.lock();
        drop(chats);
        inner.approval = approval;
        inner.picks = picks;
        inner.show_on(surface);
        let (sender, receiver) = mpsc::channel();
        inner.watchers.push(sender);
        Ok((fit(inner.state.clone(), WATCH_STATE_BYTES), receiver))
    }

    fn get_or_start(
        &self,
        chats: &mut HashMap<String, Arc<Chat>>,
        content: &ChatContent,
        approval: ChatApproval,
        picks: &ChatPicks,
        surface: Option<SurfaceId>,
    ) -> Arc<Chat> {
        match chats.get(&content.id) {
            Some(chat) => chat.clone(),
            None => {
                let thread = self.threads.load(&content.id);
                let chat = Chat::start(
                    content.clone(),
                    self.instance.get().cloned().flatten(),
                    approval,
                    picks.clone(),
                    None,
                    surface,
                    thread,
                );
                chats.insert(content.id.clone(), chat.clone());
                chat
            }
        }
    }

    /// Program status of every chat.
    pub fn program_status(&self) -> &ChatStatusHub {
        &self.status
    }

    /// The user has seen the chat's result: it no longer shows as done or failed.
    pub fn acknowledge(&self, id: &str) {
        if let Ok(chat) = self.get(id) {
            chat.lock().unseen = None;
        }
    }

    pub fn send(
        &self,
        id: &str,
        text: String,
        files: Vec<String>,
        images: Vec<ChatImage>,
        delivery: ChatDelivery,
    ) -> Result<(), String> {
        let prompt = Prompt {
            text,
            files,
            images,
        };
        self.get(id)?.send(prompt, delivery)
    }

    pub(crate) fn send_thread_follow_up(
        &self,
        thread_id: &str,
        session_id: &str,
        reply_id: &str,
        text: String,
    ) -> Result<(), String> {
        const STALE: &str =
            "The thread is no longer ready for this follow-up. Refresh and confirm again.";
        let prompt = Prompt {
            text,
            files: Vec::new(),
            images: Vec::new(),
        };
        prompt.check()?;
        let chat = self.chat_by_metadata_id(thread_id).ok_or(STALE)?;
        let mut inner = chat.lock();
        if !inner.matches_follow_up(session_id, reply_id) {
            return Err(STALE.into());
        }
        // The same guard covers validation and the transition to Working. Do
        // not use send_locked: it can convert a prompt to a queued delivery.
        inner.start_prompt(prompt);
        Ok(())
    }

    pub fn retry(&self, id: &str, entry: usize, sent_ms: Option<u64>) -> Result<(), String> {
        let chat = self.get(id)?;
        let mut inner = chat.lock();
        let prompt = inner.retry_prompt(entry, sent_ms)?;
        chat.send_locked(&mut inner, prompt, ChatDelivery::Prompt)
    }

    pub fn remove_queued(&self, id: &str, queued: u64) -> Result<(), String> {
        self.get(id)?.remove_queued(queued)
    }

    pub fn send_queued(&self, id: &str) -> Result<(), String> {
        self.get(id)?.send_held()
    }

    pub fn clear_queued(&self, id: &str) -> Result<(), String> {
        self.get(id)?.lock().clear_queued();
        Ok(())
    }

    pub fn edit_queued(&self, id: &str, queued: u64, text: String) -> Result<(), String> {
        self.get(id)?.lock().edit_queued(queued, text)
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        self.get(id)?.cancel();
        Ok(())
    }

    pub fn answer(&self, id: &str, permission: u64, option: Option<String>) -> Result<(), String> {
        self.get(id)?.answer(permission, option)
    }

    pub fn answer_question(
        &self,
        id: &str,
        question: u64,
        answers: Option<ChatAnswers>,
    ) -> Result<(), String> {
        self.get(id)?.answer_question(question, answers)
    }

    pub fn set_option(&self, id: &str, option: String, value: String) -> Result<(), String> {
        self.get(id)?.set_option(option, value)
    }

    /// Blocks until the harness lists its sessions, at most `LIST_TIMEOUT`: newest first,
    /// with the first prompt and last reply its files hold.
    pub fn sessions(&self, id: &str) -> Result<Vec<ChatSessionInfo>, String> {
        let chat = self.get(id)?;
        let receiver = chat.list_sessions()?;
        let mut sessions = match receiver.recv_timeout(LIST_TIMEOUT) {
            Ok(result) => result?,
            Err(_) => return Err("the harness did not list its sessions in time".into()),
        };
        // RFC 3339 times in UTC, as every agent's listing gives them, sort as text.
        sessions.sort_by(|a, b| b.updated.cmp(&a.updated));
        let (fill, environment) = {
            let inner = lock(&chat.inner);
            (inner.driver.wire().fill_sessions, inner.agent_environment())
        };
        fill(&environment, &mut sessions);
        checkout::sessions(&environment, &mut sessions);
        fit_sessions(&mut sessions, HISTORY_BYTES);
        Ok(sessions)
    }

    pub fn resume(
        &self,
        id: &str,
        session: Option<String>,
        approval: ChatApproval,
        picks: ChatPicks,
    ) -> Result<(), String> {
        let chat = self.get(id)?;
        {
            let mut inner = chat.lock();
            inner.approval = approval;
            inner.picks = picks;
        }
        chat.resume(session)
    }

    pub fn restart(
        &self,
        id: &str,
        approval: ChatApproval,
        picks: ChatPicks,
    ) -> Result<(), String> {
        let chat = self.get(id)?;
        {
            let mut inner = chat.lock();
            inner.approval = approval;
            inner.picks = picks;
        }
        chat.restart();
        Ok(())
    }

    /// Signs `provider` in for the chat's agent where the chat runs, the way `method`
    /// says or the agent's own.
    pub fn sign_in(
        &self,
        id: &str,
        provider: String,
        method: Option<String>,
    ) -> Result<(), String> {
        self.get(id)?.sign_in(provider, method)
    }

    pub fn answer_sign_in(&self, id: &str, code: String) -> Result<(), String> {
        self.get(id)?.answer_sign_in(code)
    }

    pub fn cancel_sign_in(&self, id: &str) -> Result<(), String> {
        self.get(id)?.lock().stop_sign_in(true);
        Ok(())
    }

    /// Signs `provider` out of the chat's agent: `account`, else all its accounts.
    pub fn sign_out(
        &self,
        id: &str,
        provider: String,
        account: Option<String>,
    ) -> Result<(), String> {
        self.get(id)?.sign_out(provider, account)
    }

    pub fn check_providers(&self, id: &str) -> Result<(), String> {
        self.get(id)?.check_providers();
        Ok(())
    }

    /// Names thread `id` `title`, for good: the agent's own titles no longer replace it.
    pub fn rename_thread(&self, id: &str, title: String) -> Result<(), String> {
        let title = compi_protocol::chat::validate_thread_title(&title)?;
        let chats = self.accepting_chats()?;
        if let Some(chat) = chats.get(id) {
            chat.lock().set_title(title);
        } else {
            let mut record = self
                .threads
                .load(id)
                .ok_or_else(|| format!("there is no thread {id}"))?;
            record.title = Some(title.to_owned());
            record.named = true;
            record.generated = false;
            self.threads.save(record);
        }
        Ok(())
    }

    /// Chat `id`'s worktree branch `from` was renamed `to`: its state shows it and its
    /// thread keeps it, also when the chat ended meanwhile.
    fn branch_renamed(&self, id: &str, from: &str, to: String) {
        let Ok(chats) = self.accepting_chats() else {
            return;
        };
        if let Some(chat) = chats.get(id) {
            let mut inner = chat.lock();
            if !inner.closed {
                inner.branch_renamed(from, to);
                return;
            }
        }
        if let Some(mut record) = self.threads.load(id)
            && let Some(worktree) = record.chat.worktree.as_mut()
            && worktree.branch == from
        {
            worktree.branch = to;
            self.threads.save(record);
        }
    }

    /// Updates the program the chat runs its agent with; the chat shows how it goes.
    pub fn update_chat(&self, id: &str) -> Result<(), String> {
        let chat = self.get(id)?;
        let program = update::Program::of(&chat)?;
        let chats = self.running(&program)?;
        update::start(program, chats, Some(chat), |_| {})
    }

    /// Updates `harness`'s program on `side`, then calls `done` with how it went.
    pub fn update_agent(
        &self,
        harness: ChatHarness,
        side: compi_protocol::chat::AgentSide,
        done: impl FnOnce(Result<compi_protocol::chat::AgentUpdated, String>) + Send + 'static,
    ) {
        let program = update::Program::on(harness, side);
        match self.running(&program) {
            // A failure to start goes to `done` too.
            Ok(chats) => {
                let _ = update::start(program, chats, None, done);
            }
            Err(error) => done(Err(error)),
        }
    }

    /// The chats running `program`; none may be running a turn, which an update would
    /// end.
    fn running(&self, program: &update::Program) -> Result<Vec<Arc<Chat>>, String> {
        let chats: Vec<Arc<Chat>> = lock(&self.chats).values().cloned().collect();
        let chats: Vec<Arc<Chat>> = chats
            .into_iter()
            .filter(|chat| update::Program::of(chat).is_ok_and(|running| running == *program))
            .collect();
        let working = chats
            .iter()
            .filter(|chat| lock(&chat.inner).state.working())
            .count();
        match working {
            0 => Ok(chats),
            1 => Err(format!(
                "A chat is running a turn with {}; stop it or let it finish, then update.",
                program.harness.name()
            )),
            working => Err(format!(
                "{working} chats are running turns with {}; stop them or let them finish, then update.",
                program.harness.name()
            )),
        }
    }

    /// Notes which chats a pane or view of `workspace` holds, and the terminal each shows
    /// in for its harness's next start. A chat none holds ends at once: its running turn
    /// stops, its harness stops, its status goes and its thread is saved.
    pub fn retain(&self, workspace: &WorkspaceSnapshot) {
        let chats: Vec<(String, Arc<Chat>)> = lock(&self.chats)
            .iter()
            .map(|(id, chat)| (id.clone(), chat.clone()))
            .collect();
        if chats.is_empty() {
            return;
        }
        let mut held = held_chats(workspace);
        let mut ended = Vec::new();
        for (id, chat) in chats {
            match held.remove(&id) {
                Some(surface) => chat.lock().show_on(surface),
                // The snapshot can predate a concurrent launch that has just
                // committed its tab and published the chat under the hub lock.
                None if workspace.revision < lock(&chat.inner).opened_revision => {}
                None => ended.push((id, chat)),
            }
        }
        if ended.is_empty() {
            return;
        }
        let mut chats = lock(&self.chats);
        for (id, chat) in ended {
            if chats.get(&id).is_some_and(|kept| Arc::ptr_eq(kept, &chat)) {
                chats.remove(&id);
                if let Some(record) = chat.end(EndReason::PaneClosed) {
                    self.threads.save(record);
                }
            }
        }
    }

    /// Every thread kept, newest change first, with what runs in it and whether a pane or
    /// view of `workspace` holds it.
    pub fn threads(&self, workspace: &WorkspaceSnapshot) -> Vec<ThreadInfo> {
        let held = held_chats(workspace);
        let mut threads: Vec<ThreadInfo> = self
            .threads
            .list()
            .into_iter()
            .map(|mut stored| {
                let id = stored.chat.id.clone();
                let mut activity = ThreadActivity::Idle;
                let running = lock(&self.chats).get(&id).cloned();
                if let Some(chat) = running {
                    let inner = lock(&chat.inner);
                    activity = inner.activity();
                    stored.chat.session = inner.state.session.clone();
                    (stored.title, stored.title_source) = inner.thread_name();
                    stored.model.clone_from(&inner.model);
                    stored.chat.worktree.clone_from(&inner.state.worktree);
                    if let Some(times) = inner.thread {
                        stored.updated_ms = times.updated_ms;
                    }
                }
                ThreadInfo {
                    project: None,
                    checkout: None,
                    open: held.contains_key(&id),
                    chat: stored.chat,
                    title: stored.title,
                    title_source: Some(stored.title_source),
                    model: stored.model,
                    created_ms: stored.created_ms,
                    updated_ms: stored.updated_ms,
                    activity,
                }
            })
            .collect();
        threads.sort_by_key(|thread| std::cmp::Reverse(thread.updated_ms));
        checkout::threads(&mut threads);
        fit_history(
            &mut threads,
            HISTORY_BYTES,
            &[|row| {
                if row
                    .checkout
                    .as_ref()
                    .is_some_and(|checkout| !checkout.missing)
                {
                    row.checkout = None;
                }
            }],
        );
        threads
    }

    /// The threads of `project` that ran `git commit` while `[from_ms, to_ms]` was not far
    /// off, with when those calls ran.
    pub(crate) fn commits(&self, project: &Project, from_ms: u64, to_ms: u64) -> Vec<ChatCommits> {
        let now = now_ms();
        self.threads
            .list()
            .into_iter()
            .filter_map(|stored| {
                let running = lock(&self.chats).get(&stored.chat.id).cloned();
                let until_ms = if running.is_some() {
                    now
                } else {
                    stored.updated_ms
                };
                if !commits::overlaps((stored.created_ms, until_ms), (from_ms, to_ms))
                    || crate::project::project_of(
                        &stored.chat.environment,
                        stored.chat.project_folder(),
                    )
                    .is_none_or(|found| found.project != *project)
                {
                    return None;
                }
                let spans = match running {
                    Some(chat) => {
                        commits::commit_spans(&lock(&chat.inner).state.entries, now).into()
                    }
                    None => self.saved_commits(&stored.chat.id, stored.updated_ms),
                };
                (!spans.is_empty()).then_some(ChatCommits {
                    chat: stored.chat.id,
                    harness: stored.chat.harness,
                    spans,
                })
            })
            .collect()
    }

    /// The calls of saved thread `id`, last changed at `updated_ms`, that ran `git commit`;
    /// read from its transcript once per change.
    fn saved_commits(&self, id: &str, updated_ms: u64) -> Arc<[CommitSpan]> {
        if let Some((read_at, spans)) = lock(&self.commits).get(id)
            && *read_at == updated_ms
        {
            return spans.clone();
        }
        let spans: Arc<[CommitSpan]> = self
            .threads
            .load(id)
            .map(|record| commits::commit_spans(&record.entries, record.updated_ms))
            .unwrap_or_default()
            .into();
        lock(&self.commits).insert(id.to_owned(), (updated_ms, spans.clone()));
        spans
    }

    /// Deletes thread `id`: its harness stops and its transcript goes. A thread a pane or
    /// view of `workspace` holds is kept.
    pub fn delete_thread(&self, id: &str, workspace: &WorkspaceSnapshot) -> Result<(), String> {
        if held_chats(workspace).contains_key(id) {
            return Err("Close its pane first".into());
        }
        let mut chats = self.accepting_chats()?;
        let running = chats.remove(id);
        if running.is_none() && !self.threads.contains(id) {
            return Err(format!("there is no thread {id}"));
        }
        if let Some(chat) = running {
            chat.close();
        }
        self.threads.delete(id);
        lock(&self.commits).remove(id);
        Ok(())
    }

    /// Read the selected session from the same harness and environment that listed it.
    pub fn export_session(
        &self,
        id: &str,
        session: compi_protocol::chat::SessionExportSource,
    ) -> Result<ThreadExport, String> {
        let chat = self.get(id)?;
        if session.id.is_empty() || session.id.contains(['/', '\\', '\0']) {
            return Err("Invalid agent session ID".into());
        }
        let entries = match chat.content.harness {
            ChatHarness::Omp => {
                let environment = lock(&chat.inner).agent_environment();
                let path = saved::session_file(&environment, &session.id)
                    .ok_or("OMP's saved transcript could not be found")?;
                saved::export_entries(&path)?
            }
            ChatHarness::Claude => claude::export_entries(&chat, &session.id)?,
            ChatHarness::Pi => pi::export_entries(&chat, &session.id)?,
            ChatHarness::Codex => codex::export_entries(&chat, &session.id)?,
            ChatHarness::OpenCode => opencode::export_entries(&chat, &session.id)?,
        };
        export::session(&chat.content, session, &entries)
    }

    /// Thread `id` as Markdown: a running chat as it is now, else as last saved.
    pub fn export_thread(&self, id: &str) -> Result<ThreadExport, String> {
        let running = lock(&self.chats).get(id).cloned();
        if let Some(chat) = running {
            let inner = lock(&chat.inner);
            let (title, _) = inner.thread_name();
            // A draft has no thread until its first prompt.
            let (created_ms, updated_ms) = inner
                .thread
                .map(|times| (times.created_ms, times.updated_ms))
                .ok_or("This chat has nothing to export yet")?;
            let content = ChatContent {
                worktree: inner.state.worktree.clone(),
                ..chat.content.clone()
            };
            return Ok(ThreadExport {
                markdown: export::markdown(
                    title.as_deref(),
                    &content,
                    Some((created_ms, updated_ms)),
                    &inner.state.entries,
                ),
                title,
                updated_ms,
            });
        }
        let record = self
            .threads
            .load(id)
            .ok_or_else(|| format!("there is no thread {id}"))?;
        let (title, _) = record.name();
        Ok(ThreadExport {
            markdown: export::markdown(
                title.as_deref(),
                &record.chat,
                Some((record.created_ms, record.updated_ms)),
                &record.entries,
            ),
            title,
            updated_ms: record.updated_ms,
        })
    }

    fn get(&self, id: &str) -> Result<Arc<Chat>, String> {
        lock(&self.chats)
            .get(id)
            .cloned()
            .ok_or_else(|| format!("no chat {id} is running; watch it first"))
    }
}

/// The terminal whose view shows chat `id` in `workspace`; `None` when a content pane
/// shows it, or nothing does.
pub fn chat_surface(workspace: &WorkspaceSnapshot, id: &str) -> Option<SurfaceId> {
    held_chats(workspace).remove(id).flatten()
}

/// The harnesses installed in `environment`, in `ChatHarness::ALL` order, as their
/// launch finds them. They are looked for at once, each for a few seconds at most.
pub fn installed_agents(environment: &ContentEnvironment) -> Vec<ChatHarness> {
    let lookups: Vec<_> = ChatHarness::ALL
        .into_iter()
        .map(|harness| {
            let environment = environment.clone();
            let lookup = thread::Builder::new()
                .name("compi-chat-lookup".into())
                .spawn(move || launch::installed(&environment, harness));
            (harness, lookup)
        })
        .collect();
    lookups
        .into_iter()
        .filter_map(|(harness, lookup)| lookup.ok()?.join().ok()?.then_some(harness))
        .collect()
}

/// Where every agent is installed on this PC, for Settings → Agents: its Windows program
/// and its Linux one (in the default WSL distribution on Windows), each as a chat's
/// launch finds it, with its version, and the newest version published. Everything is
/// looked for at once, each for a few seconds at most.
pub fn agent_installs() -> compi_protocol::chat::AgentInstalls {
    type Lookup<T> = std::io::Result<thread::JoinHandle<Option<T>>>;
    fn spawn<T: Send + 'static>(find: impl FnOnce() -> Option<T> + Send + 'static) -> Lookup<T> {
        thread::Builder::new()
            .name("compi-chat-lookup".into())
            .spawn(find)
    }
    fn join<T>(lookup: Lookup<T>) -> Option<T> {
        lookup.ok()?.join().ok()?
    }
    let windows: Vec<_> = ChatHarness::ALL
        .into_iter()
        .map(|harness| spawn(move || launch::windows_install(harness)))
        .collect();
    let distribution = launch::default_distribution();
    let linux: Vec<_> = ChatHarness::ALL
        .into_iter()
        .map(|harness| {
            let distribution = distribution.clone();
            spawn(move || launch::linux_install(harness, distribution.as_deref()))
        })
        .collect();
    let latest: Vec<_> = ChatHarness::ALL
        .into_iter()
        .map(|harness| spawn(move || launch::latest_version(harness)))
        .collect();
    compi_protocol::chat::AgentInstalls {
        distribution,
        agents: ChatHarness::ALL
            .into_iter()
            .zip(windows.into_iter().zip(linux).zip(latest))
            .map(
                |(harness, ((windows, linux), latest))| compi_protocol::chat::AgentInstall {
                    harness,
                    windows: join(windows),
                    linux: join(linux),
                    latest: join(latest),
                },
            )
            .collect(),
    }
}

/// Every chat a pane or view of `workspace` holds, with the terminal whose view shows
/// it, when a terminal's view does.
fn held_chats(workspace: &WorkspaceSnapshot) -> HashMap<String, Option<SurfaceId>> {
    let mut held = HashMap::new();
    for tab in workspace.sessions.iter().flat_map(|session| &session.tabs) {
        chat_leaves(&tab.layout, &mut held);
    }
    held
}

fn chat_leaves(node: &LayoutNode, output: &mut HashMap<String, Option<SurfaceId>>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            chat_leaves(first, output);
            chat_leaves(second, output);
        }
        leaf => {
            if let Some(chat) = leaf.content().and_then(|content| content.chat()) {
                output.insert(chat.id.clone(), leaf.surface_id().cloned());
            }
        }
    }
}

fn fit_sessions(sessions: &mut Vec<ChatSessionInfo>, budget: usize) {
    fit_history(
        sessions,
        budget,
        &[
            |row| row.last_reply = None,
            |row| row.first_prompt = None,
            |row| row.title = None,
        ],
    );
}

/// Count the escaped wire representation without allocating another copy of the listing.
fn json_bytes(value: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).expect("chat history serializes to JSON");
    count.0
}

/// Preserve rows and their resume locations ahead of optional details. Only if the
/// remaining records alone exceed a control frame do the oldest rows have to go.
fn fit_history<T: serde::Serialize>(rows: &mut Vec<T>, budget: usize, trims: &[fn(&mut T)]) {
    let mut bytes = json_bytes(rows);
    for trim in trims {
        for row in rows.iter_mut().rev() {
            if bytes <= budget {
                return;
            }
            let before = json_bytes(row);
            trim(row);
            bytes -= before - json_bytes(row);
        }
    }
    while bytes > budget
        && let Some(row) = rows.pop()
    {
        bytes -= json_bytes(&row) + 1;
    }
}

/// `state` within `budget` bytes of JSON: the oldest tool calls lose their output, diffs,
/// input and their sub-agents' results, tasks and steps until it fits.
fn fit(mut state: ChatState, budget: usize) -> ChatState {
    let size = |state: &ChatState| serde_json::to_vec(state).map_or(0, |bytes| bytes.len());
    let mut over = size(&state).saturating_sub(budget);
    for index in 0..state.entries.len() {
        if over == 0 {
            break;
        }
        if let ChatEntry::Tool(tool) = &mut state.entries[index] {
            // An estimate of what this call's JSON loses; the total is measured again
            // once the estimate says it fits.
            let mut freed = tool.output.take().map_or(0, |text| text.len());
            freed += tool.input.take().map_or(0, |text| text.len());
            for diff in &mut tool.diffs {
                freed += diff.old_text.take().map_or(0, |text| text.len());
                freed += diff.new_text.take().map_or(0, |text| text.len());
            }
            for agent in &mut tool.agents {
                freed += agent.result.take().map_or(0, |text| text.len());
                freed += agent.assignment.take().map_or(0, |text| text.len());
                freed += std::mem::take(&mut agent.steps)
                    .iter()
                    .map(|step| step.text.len())
                    .sum::<usize>();
            }
            over = over.saturating_sub(freed);
            if over == 0 {
                over = size(&state).saturating_sub(budget);
            }
        }
    }
    state
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// `time` in RFC 3339, in UTC, to the second.
fn rfc3339(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's days-to-civil, for days since 1970-01-01.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

struct Chat {
    content: ChatContent,
    /// The daemon's instance, as `COMPI_INSTANCE` names it.
    instance: Option<String>,
    inner: Mutex<Inner>,
}

/// A prompt on its way to the harness: its text, attached files and images.
struct Prompt {
    text: String,
    files: Vec<String>,
    images: Vec<ChatImage>,
}

impl Prompt {
    fn check(&self) -> Result<(), String> {
        if self.text.trim().is_empty() && self.files.is_empty() && self.images.is_empty() {
            return Err("nothing to send".into());
        }
        if self.text.len() > MAX_CHAT_PROMPT_BYTES {
            return Err(format!(
                "a prompt holds at most {MAX_CHAT_PROMPT_BYTES} bytes"
            ));
        }
        if self.files.len() > MAX_CHAT_ATTACHMENTS {
            return Err(format!(
                "a prompt attaches at most {MAX_CHAT_ATTACHMENTS} files"
            ));
        }
        if self.images.len() > MAX_CHAT_IMAGES {
            return Err(format!("a prompt carries at most {MAX_CHAT_IMAGES} images"));
        }
        // Base64 is four bytes for three.
        if let Some(image) = self
            .images
            .iter()
            .find(|image| image.data.len() > MAX_CHAT_IMAGE_BYTES.div_ceil(3) * 4)
        {
            return Err(format!("{} is too large to send", image.name));
        }
        Ok(())
    }

    fn image_names(&self) -> Vec<String> {
        self.images.iter().map(|image| image.name.clone()).collect()
    }

    /// As the transcript shows it, once the harness has it at `sent_ms`.
    fn entry(&self, sent_ms: u64) -> ChatEntry {
        ChatEntry::User {
            text: self.text.clone(),
            files: self.files.clone(),
            images: self.image_names(),
            sent_ms: Some(sent_ms),
            ended_ms: None,
        }
    }
}

/// The names of the model and thinking level a session has, when it has them.
#[derive(Clone)]
struct PromptSettings {
    model: Option<String>,
    thought_level: Option<String>,
}

struct FinishedAgentWave {
    entry: usize,
    tools: Vec<usize>,
}

/// A thread worktree's branch to rename to `compi/<slug>`, where the chat runs.
#[derive(Debug, PartialEq, Eq)]
struct BranchNaming {
    environment: ContentEnvironment,
    folder: String,
    branch: String,
    slug: String,
}

/// The wire code of the chat's harness and what it keeps of it, chosen by
/// `ChatContent::harness`. Adding an agent adds its variant here and its `Wire`.
enum Driver {
    /// OMP: the Agent Client Protocol.
    Acp(Box<Acp>),
    /// Claude Code: its headless JSON stream.
    Claude(Box<Claude>),
    /// Codex: its app server's JSON-RPC.
    Codex(Box<Codex>),
    /// OpenCode: its local HTTP server and event stream.
    OpenCode(Box<OpenCode>),
    /// Pi: its RPC mode's commands and events.
    Pi(Box<Pi>),
}

impl Default for Driver {
    fn default() -> Self {
        Self::Acp(Box::default())
    }
}

impl Driver {
    fn new(harness: ChatHarness) -> Self {
        match harness {
            ChatHarness::Omp => Self::default(),
            ChatHarness::Claude => Self::Claude(Box::default()),
            ChatHarness::Codex => Self::Codex(Box::default()),
            ChatHarness::OpenCode => Self::OpenCode(Box::default()),
            ChatHarness::Pi => Self::Pi(Box::default()),
        }
    }

    /// What the core asks of this driver.
    fn wire(&self) -> &'static Wire {
        match self {
            Self::Acp(_) => &acp::WIRE,
            Self::Claude(_) => &claude::WIRE,
            Self::Codex(_) => &codex::WIRE,
            Self::OpenCode(_) => &opencode::WIRE,
            Self::Pi(_) => &pi::WIRE,
        }
    }
}

/// A sessions listing's answer, which a window waits for.
type SessionsReply = mpsc::Receiver<Result<Vec<ChatSessionInfo>, String>>;

/// Everything the chat core asks of a driver, the same for every agent: each driver
/// module has one (`WIRE`). The core keeps the transcript, the queue, the thread, the
/// status and the process; a driver turns its agent's messages into `ChatEvent`s
/// through the core's `Inner` calls and Compi's requests into its agent's messages.
struct Wire {
    /// The agent's own approval mode, for an agent that does not read its setting by
    /// itself (OMP's `tools.approvalMode`), looked up before it starts on a thread of
    /// its own, no lock held; `None` when it reads its own.
    configured_approval: fn(&ChatContent) -> Option<&'static str>,
    /// The program's arguments, with the approval mode Compi chose, when it chose one.
    launch_args: fn(&mut Inner, Option<&'static str>) -> Vec<Arg>,
    /// Variables the program starts with besides Compi's shell context, asked after
    /// `launch_args` (OpenCode's server password).
    environment: fn(&Inner) -> Vec<(&'static str, String)>,
    /// Starts talking to the program once it runs.
    start: fn(&mut Inner),
    /// One message the program wrote.
    handle: fn(&Arc<Chat>, &mut Inner, Value),
    /// A line the program wrote that is no message (OpenCode says where its server
    /// listens so); it also goes with standard error to explain an exit.
    line: fn(&Arc<Chat>, &mut Inner, &str),
    /// The agent opens its session with the first prompt (Claude Code), rather than
    /// before any (`ChatState::session` set once it has).
    session_with_first_prompt: bool,
    /// Starts a turn on `prompt`, which the transcript already shows.
    prompt: fn(&mut Inner, &Prompt),
    /// Whether a prompt can go into the running turn now, and how it goes (OMP's
    /// steering); `None` for an agent that takes prompts only as turns of their own:
    /// they queue.
    steer: Option<(CanSteerFn, SteerFn)>,
    /// Stops the running turn: its open permission and question go unanswered.
    cancel: fn(&mut Inner),
    /// Asks the program to stop the running turn, nothing else.
    interrupt: fn(&mut Inner),
    /// Answers the permission `state.permission` shows, and shows the next one waiting.
    answer: fn(&mut Inner, Option<String>) -> Result<(), String>,
    /// Answers the question `state.question` shows, and shows the next one waiting.
    answer_question: fn(&mut Inner, Option<ChatAnswers>) -> Result<(), String>,
    /// Sets the session's setting to one of its choices.
    set_option: fn(&Arc<Chat>, &mut Inner, String, String) -> Result<(), String>,
    /// The sessions the running agent can discover.
    list_sessions: fn(&Chat, &mut Inner) -> Result<SessionsReply, String>,
    /// Adds what the agent's files tell of each listed session (first prompt, last
    /// reply) when its listing lacks it, from the side the program runs on.
    fill_sessions: fn(&ContentEnvironment, &mut [ChatSessionInfo]),
    /// Opens a session, or a new one, in the running program, for an agent that can
    /// switch sessions (OMP); one that can't starts again on it.
    switch_session: Option<fn(&Chat, &mut Inner, Option<String>)>,
    /// Tells the program nobody will answer its open permission or question.
    cancel_asks: fn(&mut Inner),
    /// Forgets the open permission and question, which the program no longer waits on.
    forget_asks: fn(&mut Inner),
    /// Windows waiting on the program hear it is gone; nothing it was asked is out any
    /// more.
    fail_pending: fn(&mut Inner),
    /// The transcript was replaced: entries the driver points at are gone.
    forget_transcript: fn(&mut Inner),
}

/// Hands a prompt to the running turn (`Wire::steer`), naming the harness in errors.
type SteerFn = fn(&mut Inner, &str, Prompt) -> Result<(), String>;
/// Whether a prompt can go into the running turn now (`Wire::steer`).
type CanSteerFn = fn(&Inner) -> bool;

#[derive(Default)]
struct Inner {
    /// The chat's ID, which its program status goes under.
    chat_id: String,
    opened_revision: u64,
    state: ChatState,
    /// How the harness asks before running tools, from its next start.
    approval: ChatApproval,
    /// The settings a new session starts on, from its next one.
    picks: ChatPicks,
    /// The names of the model and thinking level in effect at the session's previous
    /// prompt; `None` before its first.
    prompted_with: Option<PromptSettings>,
    /// Image bytes from the last live user entry. Saved transcripts only have names.
    retry_images: Vec<ChatImage>,
    /// How the last turn or the harness ended, until the user has seen it.
    unseen: Option<Unseen>,
    /// The program status record last published.
    published: Option<ProgramStatusRecord>,
    watchers: Vec<mpsc::Sender<ChatEvent>>,
    agent: Option<Agent>,
    /// Bumped on every start, so a stopped harness's reader changes nothing.
    generation: u64,
    closed: bool,
    /// The harness answered `initialize`.
    initialized: bool,
    driver: Driver,
    /// Prompts for after the running turn, in order, by ID; `state.queued` shows them.
    queue: VecDeque<(u64, Prompt)>,
    next_queued: u64,
    /// A new thread's first prompt, handed over while its agent cannot take it yet
    /// (`Chat::hand_off`): it goes before the queue, and never shows as queued.
    opening: Option<Prompt>,
    /// Tool call IDs to their transcript entries.
    tools: HashMap<String, usize>,
    /// Entries of the tool calls whose sub-agents ran since none did; once none of them
    /// runs, the transcript gets a summary.
    agent_wave: Vec<usize>,
    /// Calls already included in a finished wave and the card to refresh on late reports.
    agents_summarized: HashMap<usize, Arc<FinishedAgentWave>>,
    /// Bumped when the transcript resets, even without restarting the harness.
    agents_revision: u64,
    /// Parent-file bytes already consumed, retained between waves of agents.
    agents_offset: u64,
    /// The harness generation and transcript revision watched by the file reader.
    agents_watched: Option<(u64, u64)>,
    progress: metadata::Progress,
    /// When the transcript last moved (a prompt, a reply chunk, a tool report): a thought
    /// that follows began then, since the harness sends its text only once it is done.
    activity_ms: u64,
    /// The terminal whose view shows the chat, which the harness's shell context names.
    surface: Option<SurfaceId>,
    /// The chat's thread, once it has one: when it began and when its transcript last
    /// changed.
    thread: Option<ThreadTimes>,
    /// The orchestrating thread, when launched as its child.
    parent: Option<String>,
    /// Last selected settings, including saved selections while a session starts.
    model: Option<ChatChoice>,
    thinking: Option<String>,
    /// The thread changed since it was last saved.
    save_due: bool,
    /// The transcript is Compi's own, so the session's replay while it loads is left out.
    skip_replay: bool,
    /// The chat's environment and folder; a turn's end marks its project's files changed.
    folder: Option<(ContentEnvironment, String)>,
    /// The thread worktree's branch was named, or found named, in this run of the chat.
    branch_named: bool,
    /// The running program, as its launch reports it: a Windows one, and the chat's
    /// folder as it names it. Until it says, the chat's folder.
    started: Option<launch::Started>,
    /// The distribution the chat's Linux program runs in: a WSL chat's own, or the one
    /// a chat in a Windows folder falls back to.
    distribution: Option<String>,
    /// What the running program is told at start: the Linux program's note and the
    /// Windows program's (WSL chats).
    notes: (Option<String>, Option<String>),
    /// The sign-in running from the chat, if one is.
    sign_in: Option<SignIn>,
    /// Sign-ins started so far, so a stopped one's reader changes nothing.
    sign_ins: u64,
    /// The agent's providers want asking for: it started, a turn failed, or a sign-in
    /// ended.
    providers_due: bool,
    /// The user named the thread (`rename`), so the agent's own titles leave its title.
    named: bool,
    generated: bool,
}

/// A sign-in running for the chat.
struct SignIn {
    run: u64,
    way: SignInRun,
}

enum SignInRun {
    /// The agent's login program. With `key`, its answer is an API key, handed over as
    /// its whole input, which closes then.
    Program {
        child: Child,
        input: Option<ChildStdin>,
        output: Arc<Mutex<login::Output>>,
        key: bool,
        #[cfg(windows)]
        _job: Option<std::os::windows::io::OwnedHandle>,
    },
    /// OpenCode's server, waiting for what `answer` takes.
    Server(opencode::SignIn),
}

/// When a thread began, and when its transcript last changed.
#[derive(Clone, Copy)]
struct ThreadTimes {
    created_ms: u64,
    updated_ms: u64,
}

/// What the user has not seen yet of a chat that waits.
#[derive(Debug, PartialEq)]
enum Unseen {
    Done,
    /// The turn failed, or the harness did; the message the transcript or status shows.
    Error(String),
}

/// A chat's locked state. Letting go of it publishes the chat's program status, so
/// watchers see where the changes made under the lock ended, never a step on the way,
/// and hands its thread to the store when it changed.
struct Locked<'a> {
    inner: MutexGuard<'a, Inner>,
    content: &'a ChatContent,
}

impl Deref for Locked<'_> {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        &mut self.inner
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        self.inner.publish_status();
        if let Some(record) = self.inner.thread_to_save(self.content) {
            hub().threads.save(record);
        }
    }
}

enum EndReason {
    PaneClosed,
    Shutdown,
}

struct Agent {
    child: Child,
    input: ChildStdin,
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
}

fn spawn_agent(
    command: &mut std::process::Command,
    harness: ChatHarness,
) -> std::io::Result<Child> {
    if harness == ChatHarness::OpenCode {
        // The npm launcher may start the actual server as a child.
        crate::process_tree::isolate(command);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

/// How much of an answer a sign-in takes: a pasted redirect page fits.
const MAX_SIGN_IN_ANSWER_BYTES: usize = 8 * 1024;

impl Chat {
    fn start(
        content: ChatContent,
        instance: Option<String>,
        approval: ChatApproval,
        picks: ChatPicks,
        required_model: Option<String>,
        surface: Option<SurfaceId>,
        thread: Option<ThreadRecord>,
    ) -> Arc<Self> {
        let mut inner = Inner {
            chat_id: content.id.clone(),
            state: ChatState {
                harness: content.harness,
                session: content.session.clone(),
                worktree: content.worktree.clone(),
                ..ChatState::default()
            },
            approval,
            picks,
            surface,
            folder: Some((content.environment.clone(), content.folder.clone())),
            driver: Driver::new(content.harness),
            ..Inner::default()
        };
        if let Some(model) = required_model {
            inner.require_model(model);
        }
        if let Some(thread) = thread {
            inner.seed(thread);
        }
        let chat = Arc::new(Self {
            inner: Mutex::new(inner),
            content,
            instance,
        });
        chat.spawn(&mut chat.lock());
        chat
    }

    fn lock(&self) -> Locked<'_> {
        Locked {
            inner: lock(&self.inner),
            content: &self.content,
        }
    }

    /// Starts the harness as the chat's approval says. What it needs first is done on a
    /// thread of its own, no lock held, the status `Starting` meanwhile: where its
    /// programs are, Compi's shell bridge and agent shell, the notes (`launch::prepare`),
    /// and, at the same time, the agent's own approval setting when it does not read it
    /// itself (OMP).
    fn spawn(self: &Arc<Self>, inner: &mut Inner) {
        if inner.closed {
            return;
        }
        inner.generation += 1;
        inner.initialized = false;
        inner.providers_due = true;
        let generation = inner.generation;
        let chosen = self.content.harness.approval_mode(inner.approval);
        let configured = inner.driver.wire().configured_approval;
        let chat = self.clone();
        let preparing = thread::Builder::new()
            .name("compi-chat-start".into())
            .spawn(move || {
                let (prepared, mode) = thread::scope(|scope| {
                    let lookup = chosen
                        .is_none()
                        .then(|| scope.spawn(|| configured(&chat.content)));
                    let prepared = launch::prepare(&chat.content);
                    let mode = chosen.or_else(|| lookup?.join().ok().flatten());
                    (prepared, mode)
                });
                let mut inner = chat.lock();
                if !inner.closed && inner.generation == generation {
                    chat.launch(&mut inner, generation, mode, &prepared);
                }
            });
        if preparing.is_err() {
            self.launch(inner, generation, chosen, &launch::programs(&self.content));
        }
    }

    /// Runs the harness, with `approval_mode` when there is one, and starts talking to
    /// it; the rest follows its answers. It gets the shell context a terminal in its
    /// folder gets, so `compi` there acts on this workspace, and its note, when there is
    /// one, at the end of its system prompt.
    fn launch(
        self: &Arc<Self>,
        inner: &mut Inner,
        generation: u64,
        approval_mode: Option<&'static str>,
        prepared: &Prepared,
    ) {
        inner.emit(ChatEvent::ApprovalMode {
            mode: approval_mode.map(str::to_owned),
        });
        let wire = inner.driver.wire();
        let mut args = (wire.launch_args)(inner, approval_mode);
        // A bridge file only where the bridge is.
        if !prepared.bridge {
            args.retain(|arg| !matches!(arg, Arg::Bridge { .. }));
        }
        inner.notes = (prepared.linux_note.clone(), prepared.windows_note.clone());
        inner.started = None;
        inner.distribution = prepared.distribution(&self.content);
        let own = (wire.environment)(inner);
        let wsl = prepared.runs_in_wsl(&self.content);
        let mut child = match crate::shell_integration::cli_environment(
            inner.surface.as_ref().map(SurfaceId::as_str),
            self.instance.as_deref(),
            wsl,
        )
        .map_err(|error| format!("Couldn't prepare Compi's shell context: {error}"))
        .and_then(|mut environment| {
            environment.extend(own);
            launch::command(&self.content, &environment, &args, prepared)
        })
        .and_then(|(mut command, started)| {
            inner.started = started;
            spawn_agent(&mut command, self.content.harness)
                .map_err(|error| self.spawn_error(&error))
        }) {
            Ok(child) => child,
            Err(message) => {
                inner.emit(ChatEvent::Status {
                    status: ChatStatus::Failed { message },
                });
                return;
            }
        };
        #[cfg(windows)]
        let job = unsafe { crate::conpty::create_kill_on_close_job(&child) }.ok();
        let output = child.stdout.take().expect("stdout is piped");
        let errors = child.stderr.take().expect("stderr is piped");
        let input = child.stdin.take().expect("stdin is piped");
        let stderr = Arc::new(Mutex::new(String::new()));
        {
            let stderr = stderr.clone();
            let _ = thread::Builder::new()
                .name("compi-chat-stderr".into())
                .spawn(move || keep_tail(errors, &stderr));
        }
        {
            let chat = self.clone();
            let _ = thread::Builder::new()
                .name("compi-chat".into())
                .spawn(move || chat.read(output, generation, stderr));
        }
        inner.agent = Some(Agent {
            child,
            input,
            #[cfg(windows)]
            _job: job,
        });
        (wire.start)(inner);
    }

    fn spawn_error(&self, error: &std::io::Error) -> String {
        if error.kind() == std::io::ErrorKind::NotFound {
            not_installed(&self.content)
        } else {
            format!(
                "Couldn't start {} in {}: {error}",
                self.content.harness.name(),
                self.content.folder
            )
        }
    }

    /// Reads the harness's messages until its output ends, then reports why it stopped.
    /// Lines that are not messages (a launcher's own error, `wsl.exe`'s included) go to
    /// the driver (`Wire::line`) and to `tail` with its standard error, to explain an
    /// exit.
    fn read(self: Arc<Self>, output: impl Read, generation: u64, tail: Arc<Mutex<String>>) {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(started) = launch::started(line) {
                let mut inner = self.lock();
                if inner.closed || inner.generation != generation {
                    return;
                }
                inner.started = Some(started);
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(line) else {
                push_tail(&tail, line);
                let mut inner = self.lock();
                if inner.closed || inner.generation != generation {
                    return;
                }
                (inner.driver.wire().line)(&self, &mut inner, line);
                continue;
            };
            let mut inner = self.lock();
            if inner.closed || inner.generation != generation {
                return;
            }
            (inner.driver.wire().handle)(&self, &mut inner, message);
            // Once the agent waits, it is asked for its providers and accounts.
            if inner.providers_due && matches!(inner.state.status, ChatStatus::Ready) {
                inner.providers_due = false;
                drop(inner);
                self.check_providers();
            }
        }
        let Some((mut inner, code)) = self.wait_for_exit(|inner| {
            if inner.closed || inner.generation != generation {
                return None;
            }
            Some(&mut inner.agent.as_mut()?.child)
        }) else {
            return;
        };
        inner.agent.take();
        let tail = lock(&tail).trim().to_owned();
        let message = if code == Some(127) {
            not_installed(&self.content)
        } else {
            let mut message = format!("{} stopped", self.content.harness.name());
            if let Some(code) = code {
                message.push_str(&format!(" (exit code {code})"));
            }
            if !tail.is_empty() {
                message.push_str(": ");
                message.push_str(last_lines(&tail, 6));
            }
            message
        };
        inner.fail_pending();
        inner.stop_agents();
        inner.progress.finish(Outcome::Failed);
        inner.end_turn();
        inner.emit(ChatEvent::Status {
            status: ChatStatus::Failed { message },
        });
    }

    // EOF need not mean the process exited. Leave the child accessible to stop()
    // instead of holding the chat lock across wait(), including during shutdown.
    fn wait_for_exit(
        &self,
        child: impl Fn(&mut Inner) -> Option<&mut Child>,
    ) -> Option<(Locked<'_>, Option<i32>)> {
        loop {
            let mut inner = self.lock();
            match child(&mut inner)?.try_wait() {
                Ok(None) => {
                    drop(inner);
                    thread::sleep(Duration::from_millis(20));
                }
                result => return Some((inner, result.ok().flatten().and_then(|exit| exit.code()))),
            }
        }
    }

    /// Whether the harness takes a prompt now: it waits for one, and has a session to
    /// take it to when its prompts go to one.
    fn ready(&self, inner: &Inner) -> Result<(), String> {
        let harness = self.content.harness.name();
        match &inner.state.status {
            ChatStatus::Ready => {}
            ChatStatus::Starting => return Err(format!("{harness} is still starting")),
            ChatStatus::Working { .. } => return Err(format!("{harness} is still working")),
            ChatStatus::Failed { .. } => return Err(format!("{harness} isn't running")),
        }
        if !inner.has_session() {
            return Err(format!("{harness} has no session yet"));
        }
        Ok(())
    }

    /// Hands `prompt` to the harness as `delivery` says.
    fn send(self: &Arc<Self>, prompt: Prompt, delivery: ChatDelivery) -> Result<(), String> {
        self.send_locked(&mut self.lock(), prompt, delivery)
    }

    fn send_locked(
        &self,
        inner: &mut Inner,
        prompt: Prompt,
        delivery: ChatDelivery,
    ) -> Result<(), String> {
        prompt.check()?;
        let harness = self.content.harness.name();
        if inner.closed {
            return Err("The chat was closed before the message was sent.".into());
        }
        // A pick immediately followed by Send waits as a queued turn, never a steer
        // into a turn that started on another provider.
        let delivery = if inner.switching_model() {
            ChatDelivery::Queue
        } else if let Some(message) = inner.model_refusal() {
            return Err(message.to_owned());
        } else {
            delivery
        };
        let steer = delivery == ChatDelivery::Steer;
        // An agent that takes prompts only as turns of their own queues a steer.
        let steer_now = inner
            .driver
            .wire()
            .steer
            .filter(|(can, _)| can(inner))
            .map(|(_, send)| send);
        if let Some(send) = steer_now.filter(|_| steer && inner.state.working()) {
            send(inner, harness, prompt)?;
        } else if delivery == ChatDelivery::Prompt
            || (steer && matches!(inner.state.status, ChatStatus::Ready))
        {
            self.ready(inner)?;
            inner.start_prompt(prompt);
        } else {
            if let ChatStatus::Failed { .. } = inner.state.status {
                return Err(format!("{harness} isn't running"));
            }
            if inner.queue.len() >= MAX_CHAT_QUEUED {
                return Err(format!("at most {MAX_CHAT_QUEUED} prompts wait at once"));
            }
            inner.enqueue(prompt, false);
            inner.hold_queue(false);
            inner.send_queued();
        }
        Ok(())
    }

    fn remove_queued(&self, queued: u64) -> Result<(), String> {
        let mut inner = self.lock();
        let Some(index) = inner.queue.iter().position(|(id, _)| *id == queued) else {
            return Err("that prompt was already sent".into());
        };
        inner.queue.remove(index);
        inner.publish_queue();
        Ok(())
    }

    /// Sends the queue a stopped turn holds: its first prompt now, the rest after it.
    fn send_held(&self) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.queue.is_empty() {
            return Err("nothing is queued".into());
        }
        self.ready(&inner)?;
        if let Some(message) = inner.model_refusal() {
            return Err(message.to_owned());
        }
        inner.hold_queue(false);
        inner.send_queued();
        Ok(())
    }

    fn cancel(&self) {
        let mut inner = self.lock();
        if !inner.state.working() {
            return;
        }
        (inner.driver.wire().cancel)(&mut inner);
    }

    fn answer(&self, permission: u64, option: Option<String>) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.closed
            || inner
                .state
                .permission
                .as_ref()
                .is_none_or(|shown| shown.id != permission)
        {
            return Err("that permission was already answered".into());
        }
        // It shows the permission or question waiting next, if one does.
        (inner.driver.wire().answer)(&mut inner, option)
    }

    fn answer_question(&self, question: u64, answers: Option<ChatAnswers>) -> Result<(), String> {
        let mut inner = self.lock();
        if inner.closed
            || inner
                .state
                .question
                .as_ref()
                .is_none_or(|shown| shown.id != question)
        {
            return Err("that question was already answered".into());
        }
        (inner.driver.wire().answer_question)(&mut inner, answers)
    }

    fn set_option(self: &Arc<Self>, option: String, value: String) -> Result<(), String> {
        let mut inner = self.lock();
        let Some(shown) = inner.state.options.iter().find(|shown| shown.id == option) else {
            return Err(format!("the harness has no setting {option}"));
        };
        let omp_model =
            matches!(inner.driver, Driver::Acp(_)) && shown.category.as_deref() == Some("model");
        if !shown.choices.iter().any(|choice| choice.value == value) {
            let message = format!("{value} is not a choice of {}", shown.name);
            if omp_model && !inner.switching_model() {
                inner.reject_model(format!("{message}. Choose a model before sending."));
            }
            return Err(message);
        }
        if omp_model {
            let receiver = inner.switch_model(option, value)?;
            drop(inner);
            return match receiver.recv_timeout(MODEL_SWITCH_TIMEOUT) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err("The OMP session ended before confirming the model.".into())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Serialize retiring the waiter with an answer right at the deadline.
                    let _inner = self.lock();
                    let result = receiver.try_recv().unwrap_or_else(|_| {
                        Err("OMP hasn't confirmed the model change. Wait for it or restart the chat."
                            .into())
                    });
                    drop(receiver);
                    result
                }
            };
        }
        (inner.driver.wire().set_option)(self, &mut inner, option, value)
    }

    fn list_sessions(&self) -> Result<SessionsReply, String> {
        let mut inner = self.lock();
        if !inner.initialized || inner.agent.is_none() {
            return Err(format!("{} isn't running", self.content.harness.name()));
        }
        (inner.driver.wire().list_sessions)(self, &mut inner)
    }

    /// Shows `session`, its history replayed, or a new session, in the running harness
    /// when it can switch sessions (`Wire::switch_session`); a harness that isn't
    /// running, or can't, starts again on it.
    fn resume(self: &Arc<Self>, session: Option<String>) -> Result<(), String> {
        compi_protocol::chat::validate_session(session.as_deref())?;
        let mut inner = self.lock();
        if inner.state.working() {
            return Err("stop the running turn first".into());
        }
        let state = ChatState {
            harness: self.content.harness,
            session: session.clone(),
            thread: inner.thread.is_some(),
            ..ChatState::default()
        };
        let switch = inner.driver.wire().switch_session;
        match switch.filter(|_| inner.initialized && inner.agent.is_some()) {
            Some(switch) => {
                inner.cancel_requests();
                inner.emit(ChatEvent::Reset {
                    state: Box::new(state),
                });
                switch(self, &mut inner, session);
            }
            None => {
                inner.stop();
                inner.emit(ChatEvent::Reset {
                    state: Box::new(state),
                });
                self.spawn(&mut inner);
            }
        }
        Ok(())
    }

    /// Ends the harness and starts it again; a chat with a session resumes it, except a
    /// draft, which has nothing to resume and starts on a new session. The transcript
    /// stays as it is, the session's replay left out: what the harness left open ends as
    /// at a turn's end, and the queue empties. An opening prompt that never went waits
    /// for the new start.
    fn restart(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.thread.is_none() && inner.state.entries.is_empty() && inner.state.session.is_some()
        {
            inner.emit(ChatEvent::Session { session: None });
        }
        inner.stop();
        inner.stop_agents();
        inner.end_turn();
        inner.agents_summarized.clear();
        inner.agents_revision += 1;
        inner.agents_watched = None;
        inner.unseen = None;
        inner.prompted_with = None;
        inner.hold_queue(false);
        if !inner.queue.is_empty() {
            inner.queue.clear();
            inner.publish_queue();
        }
        inner.skip_replay = true;
        inner.emit(ChatEvent::Status {
            status: ChatStatus::Starting,
        });
        self.spawn(&mut inner);
    }

    /// Ends the chat for good: its harness stops and its status goes. Its thread is
    /// saved no more.
    fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.stop();
        inner.watchers.clear();
    }

    /// Signs `provider` in for the agent where the chat runs, the way `method` says or
    /// the agent's own, reporting it in `ChatState::login`; a sign-in already running
    /// stops first.
    fn sign_in(self: &Arc<Self>, provider: String, method: Option<String>) -> Result<(), String> {
        let way = login::sign_in_way(self.content.harness, &provider, method.as_deref())?;
        let mut inner = self.lock();
        inner.stop_sign_in(false);
        inner.sign_ins += 1;
        let run = inner.sign_ins;
        let (args, provider_arg, key) = match way {
            login::Way::Server => {
                return opencode::sign_in(self, &mut inner, run, provider, method);
            }
            login::Way::Program {
                args,
                provider_arg,
                key,
            } => (args, provider_arg, key),
        };
        let mut args: Vec<Arg> = args.into_iter().map(Arg::word).collect();
        if provider_arg {
            args.push(Arg::word(provider.as_str()));
        }
        let step = match &key {
            Some(prompt) => ChatLoginStep::Code {
                prompt: prompt.clone(),
            },
            None => ChatLoginStep::Waiting { note: None },
        };
        self.run_login(&mut inner, run, &args, key.is_some())?;
        inner.emit(ChatEvent::Login {
            login: Some(ChatLogin {
                provider,
                sign_out: false,
                url: None,
                step,
            }),
        });
        Ok(())
    }

    /// Signs `provider` out of the agent where the chat runs: `account`, else all its
    /// accounts. It shows in `ChatState::login` as a sign-in does.
    fn sign_out(self: &Arc<Self>, provider: String, account: Option<String>) -> Result<(), String> {
        if !compi_protocol::chat::valid_provider(&provider) {
            return Err(format!("{provider} isn't a provider name"));
        }
        let mut inner = self.lock();
        inner.stop_sign_in(false);
        inner.sign_ins += 1;
        let run = inner.sign_ins;
        if self.content.harness == ChatHarness::OpenCode {
            opencode::sign_out(self, &mut inner, run, provider.clone(), account)?;
        } else {
            let args: Vec<Arg> = login::sign_out_args(self.content.harness)?
                .iter()
                .map(|arg| Arg::word(*arg))
                .collect();
            self.run_login(&mut inner, run, &args, false)?;
        }
        inner.emit(ChatEvent::Login {
            login: Some(ChatLogin {
                provider,
                sign_out: true,
                url: None,
                step: ChatLoginStep::Waiting {
                    note: Some("Signing out…".into()),
                },
            }),
        });
        Ok(())
    }

    /// Runs the agent's program with `args` where the chat runs as sign-in `run`, its
    /// output read as a login's (`login::Output`). With `key`, its input takes an API
    /// key, and closes after it.
    fn run_login(
        self: &Arc<Self>,
        inner: &mut Inner,
        run: u64,
        args: &[Arg],
        key: bool,
    ) -> Result<(), String> {
        let (mut command, _) =
            launch::command(&self.content, &[], args, &launch::programs(&self.content))?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| self.spawn_error(&error))?;
        #[cfg(windows)]
        let job = unsafe { crate::conpty::create_kill_on_close_job(&child) }.ok();
        let output = child.stdout.take().expect("stdout is piped");
        let errors = child.stderr.take().expect("stderr is piped");
        let input = child.stdin.take();
        let stderr = Arc::new(Mutex::new(String::new()));
        {
            let stderr = stderr.clone();
            let _ = thread::Builder::new()
                .name("compi-sign-in-stderr".into())
                .spawn(move || keep_tail(errors, &stderr));
        }
        let parser = Arc::new(Mutex::new(login::Output::default()));
        inner.sign_in = Some(SignIn {
            run,
            way: SignInRun::Program {
                child,
                input,
                output: parser.clone(),
                key,
                #[cfg(windows)]
                _job: job,
            },
        });
        let chat = self.clone();
        let _ = thread::Builder::new()
            .name("compi-sign-in".into())
            .spawn(move || chat.read_sign_in(output, run, &parser, &stderr));
        Ok(())
    }

    /// Follows sign-in `run`'s output until it ends, then reports how it went.
    fn read_sign_in(
        self: Arc<Self>,
        mut output: impl Read,
        run: u64,
        parser: &Mutex<login::Output>,
        stderr: &Mutex<String>,
    ) {
        let mut buffer = [0_u8; 4096];
        loop {
            let read = match output.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            let signals = lock(parser).feed(&String::from_utf8_lossy(&buffer[..read]));
            let mut inner = self.lock();
            if inner
                .sign_in
                .as_ref()
                .is_none_or(|sign_in| sign_in.run != run)
            {
                return;
            }
            for signal in signals {
                inner.sign_in_said(signal);
            }
        }
        let Some((mut inner, code)) = self.wait_for_exit(|inner| {
            let sign_in = inner
                .sign_in
                .as_mut()
                .filter(|sign_in| sign_in.run == run)?;
            let SignInRun::Program { child, input, .. } = &mut sign_in.way else {
                return None;
            };
            input.take();
            Some(child)
        }) else {
            return;
        };
        inner.sign_in.take();
        let tail = lock(stderr).clone();
        let ended = login::ended(
            inner.state.login.as_ref().map(|login| &login.step),
            code,
            &tail,
        );
        drop(inner);
        self.sign_in_ended(None, ended.map(|()| None));
    }

    /// Sign-in `run` ended (`None`: the one whose program just ended), signed in or out
    /// as `account` when it says, or not as the error says. Once it worked, the agent's
    /// providers are asked for again and it starts again on its session to use them,
    /// unless a turn runs.
    fn sign_in_ended(self: &Arc<Self>, run: Option<u64>, result: Result<Option<String>, String>) {
        let mut inner = self.lock();
        if let Some(run) = run
            && inner
                .sign_in
                .take_if(|sign_in| sign_in.run == run)
                .is_none()
        {
            return;
        }
        match result {
            Ok(account) => inner.sign_in_said(login::Signal::Done(account)),
            Err(message) => {
                inner.sign_in_said(login::Signal::Failed(message));
                return;
            }
        }
        let restart = !inner.state.working();
        inner.providers_due = true;
        drop(inner);
        if restart {
            self.restart();
        }
    }

    /// What sign-in `run` said, unless another replaced it; whether it still runs.
    fn sign_in_signal(&self, run: u64, signal: login::Signal) -> bool {
        let mut inner = self.lock();
        let current = inner
            .sign_in
            .as_ref()
            .is_some_and(|sign_in| sign_in.run == run);
        if current {
            inner.sign_in_said(signal);
        }
        current
    }

    /// Hands the running sign-in what it asked for: a code, the page the provider sent
    /// the browser to, or an API key.
    fn answer_sign_in(self: &Arc<Self>, code: String) -> Result<(), String> {
        let code = code.trim();
        if code.is_empty() || code.len() > MAX_SIGN_IN_ANSWER_BYTES || code.contains('\n') {
            return Err("paste the code, key or the page's address on one line".into());
        }
        let mut inner = self.lock();
        let Some(sign_in) = inner.sign_in.as_mut() else {
            return Err("no sign-in is running".into());
        };
        let run = sign_in.run;
        let (server, key) = match &mut sign_in.way {
            SignInRun::Program {
                input, output, key, ..
            } => {
                let writer = input.as_mut().ok_or("the sign-in takes nothing more")?;
                writer
                    .write_all(format!("{code}\n").as_bytes())
                    .and_then(|()| writer.flush())
                    .map_err(|error| format!("couldn't hand it to the sign-in: {error}"))?;
                // A key is the program's whole input.
                if *key {
                    *input = None;
                }
                lock(output).answered();
                (None, *key)
            }
            SignInRun::Server(server) => (Some(server.clone()), server.takes_key()),
        };
        if let Some(server) = server {
            opencode::answer_sign_in(self, run, server, code.to_owned());
        }
        let note = if key {
            "Checking the key…"
        } else {
            "Checking the code…"
        };
        inner.sign_in_said(login::Signal::Note(note.into()));
        Ok(())
    }

    /// Asks the agent for its providers and the accounts it keeps, off any lock, and
    /// shows them.
    fn check_providers(self: &Arc<Self>) {
        if self.content.harness == ChatHarness::OpenCode {
            opencode::check_providers(self);
            return;
        }
        // Pi lists only the models it has credentials for.
        if self.content.harness == ChatHarness::Pi {
            let providers = login::pi_providers(&self.lock().model_providers());
            self.show_providers(providers);
            return;
        }
        let chat = self.clone();
        let _ = thread::Builder::new()
            .name("compi-chat-providers".into())
            .spawn(move || {
                let model_providers = chat.lock().model_providers();
                if let Some(providers) = login::check_providers(&chat.content, &model_providers) {
                    chat.show_providers(providers);
                }
            });
    }

    fn show_providers(&self, providers: Vec<compi_protocol::chat::ChatProvider>) {
        let mut inner = self.lock();
        let providers = Some(providers);
        if !inner.closed && inner.state.providers != providers {
            inner.emit(ChatEvent::Providers { providers });
        }
    }

    /// End a running turn and return the final transcript, if the chat has one.
    fn end(&self, reason: EndReason) -> Option<ThreadRecord> {
        let mut inner = self.lock();
        let working = inner.state.working();
        // Don't write another request to a possibly stalled agent during shutdown.
        if working && matches!(reason, EndReason::PaneClosed) {
            (inner.driver.wire().interrupt)(&mut inner);
        }
        inner.stop();
        inner.stop_sign_in(false);
        inner.stop_agents();
        if working {
            inner.end_turn();
        }
        inner.save_thread(false);
        let record = inner.thread_to_save(&self.content);
        inner.closed = true;
        inner.watchers.clear();
        record
    }
}

impl Inner {
    /// Starts the chat on its saved thread: its transcript, title and session, with the
    /// entries a crash left open ended as a turn's end would, as of the thread's last
    /// change. The session's replay is left out when it loads.
    fn seed(&mut self, thread: ThreadRecord) {
        let ended = thread.updated_ms;
        self.progress.turn = thread.last_turn();
        let (title, source) = thread.name();
        self.generated = source == TitleSource::Generated;
        let mut entries = thread.entries;
        for entry in &mut entries {
            settle_saved(entry, ended);
        }
        self.tools = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                ChatEntry::Tool(tool) => Some((tool.id.clone(), index)),
                _ => None,
            })
            .collect();
        self.retry_images.clear();
        self.state.entries = entries;
        self.state.title = title;
        self.named = thread.named;
        self.model = thread.model;
        self.thinking = thread.thinking;
        self.parent = thread.parent;
        self.state.usage = thread.usage;
        if thread.chat.session.is_some() {
            self.state.session = thread.chat.session;
        }
        if thread.chat.worktree.is_some() {
            self.state.worktree = thread.chat.worktree;
        }
        self.thread = Some(ThreadTimes {
            created_ms: thread.created_ms,
            updated_ms: thread.updated_ms,
        });
        self.state.thread = true;
        self.skip_replay = true;
    }

    fn set_title(&mut self, title: &str) {
        self.named = true;
        self.generated = false;
        self.publish(ChatEvent::Title {
            title: Some(title.to_owned()),
        });
        self.name_branch(false);
        self.save_thread(false);
    }

    fn thread_name(&self) -> (Option<String>, TitleSource) {
        names::resolve(
            self.state.title.as_deref(),
            self.named,
            self.generated,
            &self.state.entries,
        )
    }

    /// Wait until the first prompt is complete, including on a harness replay.
    fn name_if_missing(&mut self) {
        if self.named || self.generated {
            return;
        }
        let (title, source) = self.thread_name();
        if source == TitleSource::Generated {
            self.generated = true;
            self.publish(ChatEvent::Title { title });
            self.save_thread(false);
        }
    }

    /// Gives the chat its thread when it has none, its transcript changed.
    fn start_thread(&mut self) {
        if self.thread.is_none() {
            let now = now_ms();
            self.thread = Some(ThreadTimes {
                created_ms: now,
                updated_ms: now,
            });
            self.state.thread = true;
        }
        self.name_if_missing();
        self.save_thread(true);
    }

    /// Has the chat's thread, when it has one, saved once the lock is let go; `changed`
    /// says its transcript changed.
    fn save_thread(&mut self, changed: bool) {
        let Some(thread) = self.thread.as_mut() else {
            return;
        };
        if changed {
            thread.updated_ms = now_ms();
        }
        self.save_due = true;
    }

    /// The thread to save, when it changed since it was last saved and the chat goes on.
    fn thread_to_save(&mut self, content: &ChatContent) -> Option<ThreadRecord> {
        if !std::mem::take(&mut self.save_due) || self.closed {
            return None;
        }
        let times = self.thread?;
        let mut record = ThreadRecord::new(
            ChatContent {
                session: self.state.session.clone(),
                worktree: self.state.worktree.clone(),
                ..content.clone()
            },
            self.state.title.clone(),
            times.created_ms,
            times.updated_ms,
            self.state.entries.clone(),
        );
        record.named = self.named;
        record.generated = self.generated;
        record.turn.clone_from(&self.progress.turn);
        record.model.clone_from(&self.model);
        record.thinking = self.thread_thinking();
        record.parent.clone_from(&self.parent);
        record.usage.clone_from(&self.state.usage);
        Some(record)
    }

    fn selected_thinking(&self) -> Option<&str> {
        match &self.driver {
            // Pi hides the picker when the model only supports `off`.
            Driver::Pi(pi) => pi.current_level(),
            _ => self
                .state
                .option("thought_level")
                .map(|option| option.current.as_str()),
        }
        .filter(|level| !level.is_empty())
    }

    fn thread_thinking(&self) -> Option<String> {
        self.selected_thinking()
            .or(self.thinking.as_deref())
            .map(str::to_owned)
    }

    /// Notes `surface`, the terminal whose view shows the chat now, if one does.
    fn show_on(&mut self, surface: Option<SurfaceId>) {
        self.surface = surface;
    }

    /// What the chat is doing, for the threads list.
    fn activity(&self) -> ThreadActivity {
        if self.state.permission.is_some() || self.state.question.is_some() {
            ThreadActivity::Waiting
        } else if self.state.working() {
            ThreadActivity::Working
        } else {
            ThreadActivity::Idle
        }
    }

    fn publish(&mut self, event: ChatEvent) {
        self.watchers
            .retain(|watcher| watcher.send(event.clone()).is_ok());
        self.state.apply(event);
    }

    /// Applies `event` and sends it to every watcher still listening.
    fn emit(&mut self, mut event: ChatEvent) {
        // A thread the user named keeps its name: the agent's titles leave it.
        if self.named {
            match &mut event {
                ChatEvent::Title { .. } => return,
                ChatEvent::Reset { state } => state.title.clone_from(&self.state.title),
                _ => {}
            }
        }
        if let ChatEvent::Title { title } = &event {
            // An empty session_info_update is not a rename.
            if !title
                .as_deref()
                .is_some_and(|s| names::harness_title(s, &self.state.entries))
            {
                return;
            }
            self.generated = false;
            self.save_thread(false);
        }
        self.progress.event(&self.state, &event);
        // The worktree is the thread's, whatever the harness starts on.
        if let ChatEvent::Reset { state } = &mut event {
            state.worktree.clone_from(&self.state.worktree);
        }
        match &event {
            ChatEvent::Reset { .. } => {
                self.generated = false;
                self.retry_images.clear();
                self.tools.clear();
                self.agent_wave.clear();
                self.agents_summarized.clear();
                self.agents_revision += 1;
                self.agents_watched = None;
                self.agents_offset = 0;
                self.queue.clear();
                self.opening = None;
                self.unseen = None;
                self.prompted_with = None;
                self.skip_replay = false;
                (self.driver.wire().forget_transcript)(self);
            }
            ChatEvent::Status {
                status: ChatStatus::Failed { message },
            } => self.unseen = Some(Unseen::Error(message.clone())),
            ChatEvent::Usage { usage } if *usage != self.state.usage && !self.state.working() => {
                // Some harnesses report the final context after the turn was saved.
                self.save_thread(false);
            }
            ChatEvent::Entry {
                entry: ChatEntry::User { .. },
            } => self.retry_images.clear(),
            // A failed turn can be a sign-in the agent lost.
            ChatEvent::Entry {
                entry: ChatEntry::Error { .. },
            } => self.providers_due = true,
            _ => {}
        }
        let options_changed = matches!(&event, ChatEvent::Options { .. } | ChatEvent::Reset { .. });
        let titled = matches!(&event, ChatEvent::Title { title: Some(_) });
        let ready = matches!(
            &event,
            ChatEvent::Status {
                status: ChatStatus::Ready
            }
        );
        self.publish(event);
        if ready && self.thread.is_some() {
            self.name_if_missing();
        }
        if titled {
            self.name_branch(false);
        }
        if options_changed {
            let model = self.state.option("model").and_then(|option| {
                if option.current.is_empty() {
                    return None;
                }
                Some(
                    option
                        .choices
                        .iter()
                        .find(|choice| choice.value == option.current)
                        .cloned()
                        .unwrap_or_else(|| ChatChoice {
                            value: option.current.clone(),
                            name: option.current.clone(),
                            description: None,
                            group: None,
                        }),
                )
            });
            let thinking = self.selected_thinking();
            if self.model != model || self.thinking.as_deref() != thinking {
                self.thinking = thinking.map(str::to_owned);
                self.model = model;
                self.save_thread(false);
            }
        }
    }

    /// What the chat's program status shows (state, blocked kind, message): what waits
    /// on the user, else a running turn, else a result the user has not seen; nothing
    /// while the chat waits for a prompt, or once it has ended.
    fn status_shown(&self) -> Option<(ProgramState, Option<BlockedKind>, Option<&str>)> {
        if self.closed {
            return None;
        }
        let title = self.state.title.as_deref();
        if self.state.permission.is_some() {
            Some((ProgramState::Blocked, Some(BlockedKind::Permission), title))
        } else if self.state.question.is_some() {
            Some((ProgramState::Blocked, Some(BlockedKind::Question), title))
        } else if self.state.working() {
            Some((ProgramState::Working, None, title))
        } else {
            match &self.unseen {
                Some(Unseen::Done) => Some((ProgramState::Done, None, title)),
                Some(Unseen::Error(message)) => Some((ProgramState::Error, None, Some(message))),
                None => None,
            }
        }
    }

    /// Publishes the chat's program status when it differs from what was published.
    fn publish_status(&mut self) {
        let shown = self.status_shown();
        let unchanged = match (shown, &self.published) {
            (None, None) => true,
            (Some((state, kind, message)), Some(published)) => {
                published.state == state
                    && published.kind == kind
                    && published.message.as_deref() == message
            }
            _ => false,
        };
        if unchanged {
            return;
        }
        let record = shown.map(|(state, kind, message)| ProgramStatusRecord {
            id: None,
            state,
            kind,
            progress: None,
            app: Some(self.state.harness.name().to_owned()),
            title: None,
            message: message.map(str::to_owned),
        });
        hub()
            .status
            .publish(&self.chat_id, record.iter().cloned().collect());
        self.published = record;
    }

    fn retry_prompt(&self, entry: usize, sent_ms: Option<u64>) -> Result<Prompt, String> {
        if self.state.retry_target() != Some((entry, sent_ms)) {
            return Err("The failed turn has changed. Check the latest message.".into());
        }
        let ChatEntry::User {
            text,
            files,
            images,
            ..
        } = &self.state.entries[entry]
        else {
            unreachable!("retry_target selects a user entry");
        };
        if !images
            .iter()
            .eq(self.retry_images.iter().map(|image| &image.name))
        {
            return Err(
                "The original images are unavailable. Reattach them and send the prompt again."
                    .into(),
            );
        }
        Ok(Prompt {
            text: text.clone(),
            files: files.clone(),
            images: self.retry_images.clone(),
        })
    }

    /// Shows a prompt the harness has, after a `Switch` when the model or thinking level
    /// changed since the session's previous prompt.
    fn push_prompt(&mut self, prompt: &Prompt) {
        let name = |category| {
            self.state
                .option(category)
                .map(|option| option.current_name().to_owned())
        };
        let settings = PromptSettings {
            model: name("model"),
            thought_level: name("thought_level"),
        };
        if let Some(previous) = self.prompted_with.replace(settings.clone()) {
            let change = |from: Option<String>, to: Option<String>| match (from, to) {
                (Some(from), Some(to)) if from != to => Some(ChatChange { from, to }),
                _ => None,
            };
            let model = change(previous.model, settings.model);
            let thought_level = change(previous.thought_level, settings.thought_level);
            if model.is_some() || thought_level.is_some() {
                self.emit(ChatEvent::Entry {
                    entry: ChatEntry::Switch {
                        model,
                        thought_level,
                    },
                });
            }
        }
        self.emit(ChatEvent::Entry {
            entry: prompt.entry(now_ms()),
        });
        self.retry_images.clone_from(&prompt.images);
        self.start_thread();
    }

    /// Whether prompts have a session to go to: the session the agent opened, or, for
    /// an agent that opens it with the first prompt (Claude Code), any.
    fn has_session(&self) -> bool {
        self.state.session.is_some() || self.driver.wire().session_with_first_prompt
    }

    /// The chat's folder as the running program names it: a Windows program in a WSL
    /// chat names it by its `\\wsl.localhost` path, a Linux one in a Windows folder by
    /// its mount.
    fn agent_folder(&self) -> &str {
        match (&self.started, &self.folder) {
            (Some(started), _) => &started.folder,
            (None, Some((_, folder))) => folder,
            (None, None) => "",
        }
    }

    /// Where the running program keeps its own files: Windows for a Windows program,
    /// else the distribution its Linux program runs in. A chat in a Windows folder can
    /// run the Linux program, and a WSL chat the Windows one.
    fn agent_environment(&self) -> ContentEnvironment {
        match &self.distribution {
            Some(distribution) if !self.started.as_ref().is_some_and(|started| started.windows) => {
                ContentEnvironment::Wsl {
                    distribution: distribution.clone(),
                }
            }
            _ => ContentEnvironment::Host,
        }
    }

    /// What the running program is told at start, when it is told anything: the note
    /// of its side.
    fn note(&self) -> Option<&str> {
        let windows = self.started.as_ref().is_some_and(|started| started.windows);
        let (linux, windows_note) = &self.notes;
        if windows { windows_note } else { linux }.as_deref()
    }

    /// Starts a turn on `prompt`, the harness having a session for it (`has_session`).
    fn start_prompt(&mut self, prompt: Prompt) {
        self.unseen = None;
        self.push_prompt(&prompt);
        let since_ms = now_ms();
        self.activity_ms = since_ms;
        self.hold_queue(false);
        self.emit(ChatEvent::Status {
            status: ChatStatus::Working { since_ms },
        });
        (self.driver.wire().prompt)(self, &prompt);
    }

    /// The running turn ended with `result`. How it ended stays unseen until the user
    /// looks, unless it was cancelled; a turn that did not end on its own holds the queue,
    /// one that did goes on to the next prompt.
    fn prompt_ended(&mut self, result: Result<Value, String>) {
        let stop = match &result {
            Ok(result) => result["stopReason"]
                .as_str()
                .unwrap_or("end_turn")
                .to_owned(),
            Err(_) => "error".to_owned(),
        };
        self.progress.finish(match stop.as_str() {
            "end_turn" => Outcome::Ended,
            "cancelled" => Outcome::Cancelled,
            _ => Outcome::Failed,
        });
        self.end_turn();
        let unseen = match (stop.as_str(), result) {
            ("end_turn", _) => Some(Unseen::Done),
            ("cancelled", _) => {
                self.emit(ChatEvent::Entry {
                    entry: ChatEntry::Cancelled,
                });
                None
            }
            (_, Err(message)) => Some(Unseen::Error(message)),
            (reason, Ok(_)) => Some(Unseen::Error(match reason {
                "max_tokens" => "The reply reached the model's token limit.".into(),
                "max_turn_requests" => "The turn reached its request limit.".into(),
                "refusal" => "The model refused to go on.".into(),
                other => format!("The turn ended: {other}."),
            })),
        };
        if let Some(Unseen::Error(message)) = &unseen {
            self.emit(ChatEvent::Entry {
                entry: ChatEntry::Error {
                    message: message.clone(),
                },
            });
        }
        self.unseen = unseen;
        if !matches!(self.state.status, ChatStatus::Failed { .. }) {
            self.emit(ChatEvent::Status {
                status: ChatStatus::Ready,
            });
        }
        self.hold_queue(stop != "end_turn");
        self.name_branch(true);
        self.send_queued();
    }

    /// Names the thread worktree's branch once, in the background: from the title, else,
    /// once a turn ended, from the first prompt (`git::rename_worktree_branch`).
    fn name_branch(&mut self, turn_ended: bool) {
        let Some(BranchNaming {
            environment,
            folder,
            branch,
            slug,
        }) = self.branch_naming(turn_ended)
        else {
            return;
        };
        let id = self.chat_id.clone();
        let naming = thread::Builder::new()
            .name("compi-chat-branch".into())
            .spawn(move || {
                match crate::git::rename_worktree_branch(&environment, &folder, &branch, &slug) {
                    Ok(Some(renamed)) => hub().branch_renamed(&id, &branch, renamed),
                    Ok(None) => {}
                    Err((_, error)) => {
                        eprintln!(
                            "compi-daemon: could not rename worktree branch {branch}: {error}"
                        );
                    }
                }
            });
        if naming.is_err() {
            self.branch_named = false;
        }
    }

    /// The worktree branch to name and its slug, once: `None` until the thread has a title
    /// or `turn_ended`, and once the branch was named or found named.
    fn branch_naming(&mut self, turn_ended: bool) -> Option<BranchNaming> {
        if self.branch_named {
            return None;
        }
        let (Some(worktree), Some((environment, folder))) = (&self.state.worktree, &self.folder)
        else {
            return None;
        };
        if !compi_protocol::chat::unnamed_worktree_branch(folder, &worktree.branch) {
            self.branch_named = true;
            return None;
        }
        let prompt = || {
            self.state
                .entries
                .iter()
                .find_map(|entry| match entry {
                    ChatEntry::User { text, .. } => Some(text),
                    _ => None,
                })
                .and_then(|text| crate::git::branch_slug(text, crate::git::PROMPT_SLUG_WORDS))
        };
        let slug = match &self.state.title {
            Some(title) => {
                crate::git::branch_slug(title, crate::git::TITLE_SLUG_WORDS).or_else(prompt)
            }
            None if turn_ended => prompt(),
            None => return None,
        };
        let naming = slug.map(|slug| BranchNaming {
            environment: environment.clone(),
            folder: folder.clone(),
            branch: worktree.branch.clone(),
            slug,
        });
        self.branch_named = true;
        naming
    }

    /// The worktree branch `from` was renamed `to`: the state shows it, watchers hear it
    /// and the thread keeps it; unless the branch is no longer `from`.
    fn branch_renamed(&mut self, from: &str, to: String) {
        let Some(worktree) = self
            .state
            .worktree
            .as_ref()
            .filter(|worktree| worktree.branch == from)
        else {
            return;
        };
        let worktree = ChatWorktree {
            branch: to,
            ..worktree.clone()
        };
        self.emit(ChatEvent::Worktree {
            worktree: Some(worktree),
        });
        self.save_thread(false);
    }

    /// Puts `prompt` at the end of the queue, or first in it.
    fn enqueue(&mut self, prompt: Prompt, first: bool) {
        self.next_queued += 1;
        let queued = (self.next_queued, prompt);
        if first {
            self.queue.push_front(queued);
        } else {
            self.queue.push_back(queued);
        }
        self.publish_queue();
    }

    /// Replaces the text of queued prompt `queued`, which keeps its place.
    fn edit_queued(&mut self, queued: u64, text: String) -> Result<(), String> {
        let Some((_, prompt)) = self.queue.iter_mut().find(|(id, _)| *id == queued) else {
            return Err("that prompt was already sent".into());
        };
        let was = std::mem::replace(&mut prompt.text, text);
        if let Err(error) = prompt.check() {
            prompt.text = was;
            return Err(error);
        }
        self.publish_queue();
        Ok(())
    }

    fn publish_queue(&mut self) {
        let queued = self
            .queue
            .iter()
            .map(|(id, prompt)| ChatQueued {
                id: *id,
                text: prompt.text.clone(),
                files: prompt.files.clone(),
                images: prompt.image_names(),
            })
            .collect();
        self.emit(ChatEvent::Queued { queued });
    }

    /// Holds the queue, or lets it go; watchers see which (`ChatState::queue_held`).
    fn hold_queue(&mut self, held: bool) {
        if self.state.queue_held != held {
            self.emit(ChatEvent::QueueHeld { held });
        }
    }

    /// Drops every queued prompt; nothing is left to hold.
    fn clear_queued(&mut self) {
        self.hold_queue(false);
        if !self.queue.is_empty() {
            self.queue.clear();
            self.publish_queue();
        }
    }

    /// Sends the opening prompt, else the first queued one, when the chat waits for one
    /// and the queue is not held.
    fn send_queued(&mut self) {
        if self.state.queue_held || !matches!(self.state.status, ChatStatus::Ready) {
            return;
        }
        if !self.has_session() || self.model_refusal().is_some() {
            return;
        }
        let prompt = match self.opening.take() {
            Some(prompt) => prompt,
            None => {
                let Some((_, prompt)) = self.queue.pop_front() else {
                    return;
                };
                self.publish_queue();
                prompt
            }
        };
        self.start_prompt(prompt);
    }

    fn write(&mut self, message: &Value) {
        let Some(agent) = self.agent.as_mut() else {
            return;
        };
        let mut line = message.to_string();
        line.push('\n');
        // A write that fails means the harness ended; its reader reports that.
        let _ = agent
            .input
            .write_all(line.as_bytes())
            .and_then(|()| agent.input.flush());
    }

    /// Tells the harness nobody will answer its open permission or question.
    fn cancel_requests(&mut self) {
        (self.driver.wire().cancel_asks)(self);
        if self.state.permission.is_some() {
            self.emit(ChatEvent::Permission { permission: None });
        }
        if self.state.question.is_some() {
            self.emit(ChatEvent::Question { question: None });
        }
    }

    /// The harness's open permission and question need no answer any more.
    fn forget_requests(&mut self) {
        (self.driver.wire().forget_asks)(self);
    }

    /// Windows waiting on the harness hear it is gone; nothing it was asked is out any
    /// more.
    fn fail_pending(&mut self) {
        (self.driver.wire().fail_pending)(self);
    }

    /// A turn ended: tool calls still open will not report again, unless sub-agents they
    /// started still run (they outlive the turn), and nobody needs to answer its
    /// permission or question any more.
    fn end_turn(&mut self) {
        // A shutdown, pane close or lost harness can end a turn without a result.
        self.progress.finish(Outcome::Interrupted);
        self.end_thought();
        if let Some((environment, folder)) = &self.folder {
            crate::project::files_changed(environment, folder);
        }
        let now = now_ms();
        let open: Vec<usize> = self
            .state
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                ChatEntry::Tool(tool)
                    if tool.status.is_open()
                        && !tool.agents.iter().any(|agent| agent.status.is_open()) =>
                {
                    Some(index)
                }
                _ => None,
            })
            .collect();
        for index in open {
            if let Some(ChatEntry::Tool(tool)) = self.state.entries.get(index) {
                let mut tool = tool.clone();
                tool.status = ChatToolStatus::Stopped;
                tool.ended_ms = Some(now);
                self.emit(ChatEvent::Replace {
                    index,
                    entry: ChatEntry::Tool(tool),
                });
            }
        }
        // The prompts that went into the turn end with it.
        let timed: Vec<usize> = self
            .state
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry {
                ChatEntry::User {
                    sent_ms: Some(_),
                    ended_ms: None,
                    ..
                } => Some(index),
                _ => None,
            })
            .collect();
        for index in timed {
            if let Some(ChatEntry::User {
                text,
                files,
                images,
                sent_ms,
                ..
            }) = self.state.entries.get(index)
            {
                let entry = ChatEntry::User {
                    text: text.clone(),
                    files: files.clone(),
                    images: images.clone(),
                    sent_ms: *sent_ms,
                    ended_ms: Some(now),
                };
                self.emit(ChatEvent::Replace { index, entry });
            }
        }
        self.forget_requests();
        if self.state.permission.is_some() {
            self.emit(ChatEvent::Permission { permission: None });
        }
        if self.state.question.is_some() {
            self.emit(ChatEvent::Question { question: None });
        }
        self.save_thread(true);
    }

    /// The harness ended: sub-agents still open will not report again. They get no
    /// summary.
    fn stop_agents(&mut self) {
        self.agent_wave.clear();
        let now = now_ms();
        for index in 0..self.state.entries.len() {
            let Some(ChatEntry::Tool(tool)) = self.state.entries.get(index) else {
                continue;
            };
            if !tool.agents.iter().any(|agent| agent.status.is_open()) {
                continue;
            }
            let mut tool = tool.clone();
            for agent in tool
                .agents
                .iter_mut()
                .filter(|agent| agent.status.is_open())
            {
                agent.status = ChatToolStatus::Stopped;
            }
            tool.status = ChatToolStatus::Stopped;
            tool.ended_ms = Some(now);
            self.emit(ChatEvent::Replace {
                index,
                entry: ChatEntry::Tool(tool),
            });
        }
    }

    /// Marks a thought still streaming as finished.
    fn end_thought(&mut self) {
        let Some(index) = self.state.entries.len().checked_sub(1) else {
            return;
        };
        if let Some(ChatEntry::Thought {
            text,
            started_ms,
            ended_ms: None,
        }) = self.state.entries.get(index)
        {
            let entry = ChatEntry::Thought {
                text: text.clone(),
                started_ms: *started_ms,
                ended_ms: Some(now_ms()),
            };
            self.emit(ChatEvent::Replace { index, entry });
        }
    }

    /// Ends the running sign-in, if one is; with `clear`, the chat stops showing it.
    fn stop_sign_in(&mut self, clear: bool) {
        if let Some(sign_in) = self.sign_in.take() {
            match sign_in.way {
                SignInRun::Program { mut child, .. } => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                SignInRun::Server(server) => server.cancel(),
            }
        }
        if clear && self.state.login.is_some() {
            self.emit(ChatEvent::Login { login: None });
        }
    }

    /// The providers the agent's models come from, in their order.
    fn model_providers(&self) -> Vec<String> {
        let mut providers: Vec<String> = Vec::new();
        let choices = self
            .state
            .option("model")
            .into_iter()
            .flat_map(|option| &option.choices);
        for choice in choices {
            if let Some(provider) = compi_protocol::chat::model_provider(&choice.value)
                && !providers.iter().any(|known| known == provider)
            {
                providers.push(provider.to_owned());
            }
        }
        providers
    }

    /// Shows what the running sign-in said.
    fn sign_in_said(&mut self, signal: login::Signal) {
        let Some(mut shown) = self.state.login.clone() else {
            return;
        };
        match signal {
            login::Signal::Url(url) => {
                shown.url = Some(url);
                shown.step = ChatLoginStep::Waiting { note: None };
            }
            login::Signal::Note(note) => {
                if matches!(shown.step, ChatLoginStep::Waiting { .. }) {
                    shown.step = ChatLoginStep::Waiting { note: Some(note) };
                }
            }
            login::Signal::Prompt(prompt) => shown.step = ChatLoginStep::Code { prompt },
            login::Signal::Done(account) => shown.step = ChatLoginStep::Done { account },
            login::Signal::Failed(message) => {
                if !matches!(shown.step, ChatLoginStep::Done { .. }) {
                    shown.step = ChatLoginStep::Failed { message };
                }
            }
        }
        if self.state.login.as_ref() != Some(&shown) {
            self.emit(ChatEvent::Login { login: Some(shown) });
        }
    }

    /// Stops the harness: its input closes, which ends it, and it is killed if it takes
    /// longer than `STOP_GRACE`.
    fn stop(&mut self) {
        self.generation += 1;
        self.initialized = false;
        self.fail_pending();
        self.forget_requests();
        if let Some(Agent {
            mut child,
            input,
            #[cfg(windows)]
            _job,
            ..
        }) = self.agent.take()
        {
            drop(input);
            // `opencode serve` does not exit on stdin EOF. A detached grace timer
            // dies with the daemon, including for a pane closed just before exit.
            #[cfg(unix)]
            if matches!(self.driver, Driver::OpenCode(_)) {
                crate::process_tree::Tree::of(&child).kill(&mut child);
                let _ = child.wait();
                return;
            }
            let _ = thread::Builder::new()
                .name("compi-chat-stop".into())
                .spawn(move || {
                    let deadline = std::time::Instant::now() + STOP_GRACE;
                    while std::time::Instant::now() < deadline {
                        if let Ok(Some(_)) = child.try_wait() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    #[cfg(windows)]
                    drop(_job);
                });
        }
    }

    /// Adds streamed text to the last entry when `same` says it continues it, else starts
    /// one.
    fn append(
        &mut self,
        text: String,
        entry: impl FnOnce(String) -> ChatEntry,
        same: impl Fn(&ChatEntry) -> bool,
    ) {
        match self.state.entries.last() {
            Some(last) if same(last) => {
                let index = self.state.entries.len() - 1;
                self.emit(ChatEvent::Text { index, text });
            }
            _ => self.emit(ChatEvent::Entry { entry: entry(text) }),
        }
    }

    /// Tool call `id` as the transcript shows it, else a new one, pending since now.
    fn tool_call(&self, id: &str) -> ChatTool {
        match self
            .tools
            .get(id)
            .and_then(|index| self.state.entries.get(*index))
        {
            Some(ChatEntry::Tool(tool)) => (**tool).clone(),
            _ => ChatTool {
                id: id.to_owned(),
                name: None,
                title: String::new(),
                kind: "other".into(),
                status: ChatToolStatus::Pending,
                input: None,
                output: None,
                diffs: Vec::new(),
                locations: Vec::new(),
                started_ms: now_ms(),
                ended_ms: None,
                agents: Vec::new(),
                waits_on_agents: false,
            },
        }
    }

    /// Shows `tool`: the entry of its call changes, when it differs, or the call gets one.
    fn put_tool(&mut self, tool: ChatTool) {
        let known = self.tools.get(&tool.id).copied();
        let id = tool.id.clone();
        let entry = ChatEntry::Tool(Box::new(tool));
        match known {
            Some(index) => {
                if self.state.entries.get(index) != Some(&entry) {
                    self.emit(ChatEvent::Replace { index, entry });
                    self.note_agents(index);
                }
            }
            None => {
                let index = self.state.entries.len();
                self.tools.insert(id, index);
                self.emit(ChatEvent::Entry { entry });
                self.note_agents(index);
            }
        }
    }

    /// Recomputes one wave from reported agent times, not the time a late update arrived.
    fn agent_summary(&self, tools: &[usize]) -> Option<ChatAgentsFinished> {
        let mut count = 0;
        let mut started_ms: Option<u64> = None;
        let mut ended_ms = 0;
        let mut duration_ms = 0;
        let mut cost = None;
        for &index in tools {
            let Some(ChatEntry::Tool(tool)) = self.state.entries.get(index) else {
                continue;
            };
            for agent in &tool.agents {
                if agent.status.is_open() {
                    return None;
                }
                count += 1;
                duration_ms = duration_ms.max(agent.duration_ms);
                if let Some(started) = agent.started_ms {
                    started_ms = Some(started_ms.map_or(started, |first| first.min(started)));
                    let ended = if agent.duration_ms == 0 {
                        tool.ended_ms.unwrap_or(started)
                    } else {
                        started.saturating_add(agent.duration_ms)
                    };
                    ended_ms = ended_ms.max(ended);
                }
                if let Some(reported) = agent.cost {
                    cost = Some(cost.unwrap_or(0.0) + reported);
                }
            }
        }
        (count > 0).then(|| ChatAgentsFinished {
            tool: tools.iter().copied().max().unwrap_or(0),
            count,
            duration_ms: duration_ms
                .max(started_ms.map_or(0, |started| ended_ms.saturating_sub(started))),
            cost,
        })
    }

    /// Refreshes an existing card in place, or ends the current wave with one new card.
    fn note_agents(&mut self, index: usize) {
        let Some(ChatEntry::Tool(tool)) = self.state.entries.get(index) else {
            return;
        };
        if let Some(wave) = self.agents_summarized.get(&index) {
            let Some(summary) = self.agent_summary(&wave.tools) else {
                return;
            };
            let index = wave.entry;
            let entry = ChatEntry::AgentsFinished(summary);
            if self.state.entries.get(index) != Some(&entry) {
                self.emit(ChatEvent::Replace { index, entry });
            }
            return;
        }
        if !tool.agents.is_empty() && !self.agent_wave.contains(&index) {
            self.agent_wave.push(index);
        }
        let Some(summary) = self.agent_summary(&self.agent_wave) else {
            return;
        };
        let wave = Arc::new(FinishedAgentWave {
            entry: self.state.entries.len(),
            tools: std::mem::take(&mut self.agent_wave),
        });
        for &tool in &wave.tools {
            self.agents_summarized.insert(tool, Arc::clone(&wave));
        }
        self.emit(ChatEvent::Entry {
            entry: ChatEntry::AgentsFinished(summary),
        });
    }

    /// The sub-agents still running or waiting for the saved answer after a final progress report.
    fn open_agents(&self) -> Vec<String> {
        self.state
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ChatEntry::Tool(tool) => Some(&tool.agents),
                _ => None,
            })
            .flatten()
            .filter(|agent| {
                agent.status.is_open()
                    || (agent.status == ChatToolStatus::Completed && agent.result.is_none())
            })
            .map(|agent| agent.id.clone())
            .collect()
    }
}

/// An entry of a saved thread whose harness ended before it did: a running tool call
/// and its sub-agents stop, an unanswered prompt's turn and an unfinished thought end, at
/// `ended`.
fn settle_saved(entry: &mut ChatEntry, ended: u64) {
    match entry {
        ChatEntry::Tool(tool) => {
            for agent in tool
                .agents
                .iter_mut()
                .filter(|agent| agent.status.is_open())
            {
                agent.status = ChatToolStatus::Stopped;
            }
            if tool.status.is_open() {
                tool.status = ChatToolStatus::Stopped;
                tool.ended_ms.get_or_insert(ended);
            }
        }
        ChatEntry::User {
            sent_ms: Some(_),
            ended_ms: ended_ms @ None,
            ..
        }
        | ChatEntry::Thought {
            ended_ms: ended_ms @ None,
            ..
        } => *ended_ms = Some(ended),
        _ => {}
    }
}

/// A call with sub-agents runs while one of them does: its own report of done once it
/// started them, or of running after they finished, does not change that. A call that
/// failed ends those still open.
fn settle(tool: &mut ChatTool, was: ChatToolStatus, now: u64) {
    if tool.agents.is_empty() {
        return;
    }
    if tool.status == ChatToolStatus::Failed {
        for agent in tool
            .agents
            .iter_mut()
            .filter(|agent| agent.status.is_open())
        {
            agent.status = ChatToolStatus::Failed;
        }
    }
    if tool.agents.iter().any(|agent| agent.status.is_open()) {
        tool.status = ChatToolStatus::Running;
        tool.ended_ms = None;
    } else {
        if tool.status.is_open() {
            tool.status = if was.is_open() {
                ChatToolStatus::Completed
            } else {
                was
            };
        }
        tool.ended_ms.get_or_insert(now);
    }
}

fn new_agent(id: &str) -> ChatAgent {
    ChatAgent {
        id: id.to_owned(),
        agent: String::new(),
        status: ChatToolStatus::Pending,
        activity: None,
        tool_count: 0,
        started_ms: None,
        duration_ms: 0,
        cost: None,
        model: None,
        assignment: None,
        result: None,
        steps: Vec::new(),
    }
}

/// `text` on one line, at most `AGENT_ACTIVITY_CHARS`; nothing of a blank one.
fn short_line(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    Some(match line.char_indices().nth(AGENT_ACTIVITY_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    })
}

/// The first `limit` bytes of `text`, on a character boundary.
fn head(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        let mut cut = limit;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('…');
    }
    text
}

/// The last `limit` bytes of `text`, on a character boundary.
fn tail(text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    let mut cut = text.len() - limit;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    format!("…{}", &text[cut..])
}

fn not_installed(content: &ChatContent) -> String {
    let place = match &content.environment {
        ContentEnvironment::Host if cfg!(windows) => "on Windows or in WSL".to_owned(),
        ContentEnvironment::Host => "here".to_owned(),
        ContentEnvironment::Wsl { distribution } => {
            format!("in WSL ({distribution}) or on Windows")
        }
    };
    format!(
        "{} isn't installed {place}. Install it, then Retry.",
        content.harness.name()
    )
}

/// Keeps the last `STDERR_TAIL_BYTES` of what the harness writes to standard error.
fn keep_tail(errors: impl Read, tail: &Mutex<String>) {
    let mut reader = BufReader::new(errors);
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        push_tail(tail, &line);
        line.clear();
    }
}

/// Adds `text` to the end of `tail`, keeping its last `STDERR_TAIL_BYTES`. NULs go:
/// `wsl.exe` reports its own failures in UTF-16.
fn push_tail(tail: &Mutex<String>, text: &str) {
    let mut tail = lock(tail);
    tail.extend(text.chars().filter(|c| *c != '\0'));
    if !tail.ends_with('\n') {
        tail.push('\n');
    }
    if tail.len() > STDERR_TAIL_BYTES {
        let mut cut = tail.len() - STDERR_TAIL_BYTES;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail.drain(..cut);
    }
}

fn last_lines(text: &str, count: usize) -> &str {
    let start = text
        .rmatch_indices('\n')
        .nth(count - 1)
        .map_or(0, |(index, _)| index + 1);
    &text[start..]
}

/// What an agent running in `distribution` is told at start; `None` when the Windows
/// home folder has no Linux path there (a failure is logged).
#[cfg(windows)]
fn wsl_note(distribution: &str) -> Option<String> {
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|home| !home.is_empty())?;
    match linux_home(distribution, &home) {
        Ok(linux) => Some(format!(
            "You are running in WSL ({distribution}) on a Windows PC, inside Compi. \
             The Windows user folder is {home}, which is {linux} here. \
             Windows programs run from this shell by their .exe names, such as cmd.exe, \
             powershell.exe, tasklist.exe and winget.exe. To see an open Windows app window, \
             such as a dialog you caused: `compi screenshot` lists the windows, and \
             `compi screenshot NAME` saves one as a PNG and prints its path for you to read. \
             The user keeps working while you do: never take over their mouse, keyboard or \
             window focus. Don't script SendKeys, SendInput, SetCursorPos, mouse_event or \
             SetForegroundWindow, and don't use tools that move the real cursor or bring a \
             window to the front. To act in a Windows app, use Cua Driver's background tools \
             (the `cua-driver` MCP server) if you have them, never its foreground delivery; \
             when it says background input is unavailable, or you have no such tools, ask the \
             user to do it."
        )),
        Err(error) => {
            eprintln!("compi-daemon: no WSL note for {distribution}: {error}");
            None
        }
    }
}

/// The one thing a Windows agent in a WSL chat is told beyond `wsl_note`: its shell is
/// that WSL's, but its own file tools take Windows paths, which Compi cannot translate.
#[cfg(windows)]
fn windows_paths_note(distribution: &str) -> String {
    format!(
        r"Your file tools take Windows paths: the Linux path /a/b is \\wsl.localhost\{distribution}\a\b, and /mnt/c/a/b is C:\a\b."
    )
}

/// `home`'s Linux path in `distribution`, asked once per distribution and kept.
#[cfg(windows)]
fn linux_home(distribution: &str, home: &str) -> compi_protocol::Result<String> {
    static HOMES: LazyLock<Mutex<HashMap<(String, String), String>>> =
        LazyLock::new(Mutex::default);
    let key = (distribution.to_owned(), home.to_owned());
    if let Some(linux) = lock(&HOMES).get(&key) {
        return Ok(linux.clone());
    }
    let linux = compi_protocol::wsl::wsl_path_for_windows(home, distribution)?;
    lock(&HOMES).insert(key, linux.clone());
    Ok(linux)
}

#[cfg(test)]
mod tests {
    mod metadata;

    use super::*;
    use acp::{Pending, activity, file_uri, form_content, form_fields, path_of_uri, task_output};
    use compi_protocol::chat::{ChatAnswer, ChatDiff};
    use serde_json::json;

    fn tool_entry(inner: &Inner, index: usize) -> &ChatTool {
        match &inner.state.entries[index] {
            ChatEntry::Tool(tool) => tool,
            other => panic!("entry {index} is {other:?}"),
        }
    }

    #[test]
    fn a_thread_the_user_named_keeps_its_name_over_the_agents_titles() {
        let mut inner = Inner::default();
        inner.emit(ChatEvent::Title {
            title: Some("Fix login".into()),
        });
        inner.named = true;
        inner.emit(ChatEvent::Title {
            title: Some("Agent's own title".into()),
        });
        assert_eq!(inner.state.title.as_deref(), Some("Fix login"));
        // Starting the agent again replaces the whole state but not the name.
        inner.emit(ChatEvent::Reset {
            state: Box::new(ChatState {
                title: Some("Fresh title".into()),
                ..ChatState::default()
            }),
        });
        assert_eq!(inner.state.title.as_deref(), Some("Fix login"));
    }

    #[test]
    fn a_worktree_branch_is_named_once_from_the_title_else_the_first_prompt_and_kept() {
        let folder = "/home/me/.compi/worktrees/compi/a1b2c3";
        let worktree = ChatWorktree {
            repo: "/work".into(),
            branch: "compi/a1b2c3".into(),
        };
        let worktree_inner = || {
            let mut inner = Inner::default();
            inner.state.worktree = Some(worktree.clone());
            inner.folder = Some((ContentEnvironment::Host, folder.into()));
            inner.thread = Some(ThreadTimes {
                created_ms: 1,
                updated_ms: 1,
            });
            inner.state.entries.push(ChatEntry::User {
                text: "can you fix the sidebar crash please".into(),
                files: Vec::new(),
                images: Vec::new(),
                sent_ms: None,
                ended_ms: None,
            });
            inner
        };
        let naming = |slug: &str| BranchNaming {
            environment: ContentEnvironment::Host,
            folder: folder.into(),
            branch: "compi/a1b2c3".into(),
            slug: slug.into(),
        };

        // The agent's title names it.
        let mut titled = worktree_inner();
        assert_eq!(titled.branch_naming(false), None);
        titled.state.title = Some("Fix the login redirect".into());
        assert_eq!(
            titled.branch_naming(false),
            Some(naming("fix-login-redirect"))
        );
        assert_eq!(titled.branch_naming(true), None);

        // Without a title, the first prompt names it once the turn ended.
        let mut untitled = worktree_inner();
        assert_eq!(
            untitled.branch_naming(true),
            Some(naming("fix-sidebar-crash"))
        );

        // The renamed branch is the state's and the saved thread's, through a restart;
        // a rename of a branch it no longer has is ignored.
        untitled.branch_renamed("compi/a1b2c3", "compi/fix-sidebar-crash".into());
        untitled.branch_renamed("compi/a1b2c3", "compi/other".into());
        let renamed = Some(ChatWorktree {
            repo: "/work".into(),
            branch: "compi/fix-sidebar-crash".into(),
        });
        assert_eq!(untitled.state.worktree, renamed);
        untitled.emit(ChatEvent::Reset {
            state: Box::default(),
        });
        assert_eq!(untitled.state.worktree, renamed);
        let content = ChatContent {
            worktree: Some(worktree.clone()),
            ..thread_chat("t1")
        };
        let record = untitled.thread_to_save(&content).unwrap();
        assert_eq!(record.chat.worktree, renamed);
        // A renamed branch is not named again.
        let mut restarted = Inner::default();
        restarted.state.worktree = renamed.clone();
        restarted.folder = Some((ContentEnvironment::Host, folder.into()));
        restarted.state.title = Some("Another title".into());
        assert_eq!(restarted.branch_naming(true), None);
    }

    #[test]
    fn a_chat_has_the_surface_of_the_terminal_carrying_it_and_none_in_a_content_pane() {
        use compi_protocol::{PaneContent, PaneId, PaneSide, PaneView, SplitAxis};
        let chat = |id: &str| {
            PaneContent::Chat(ChatContent {
                id: id.into(),
                harness: ChatHarness::Omp,
                environment: ContentEnvironment::Host,
                folder: "/work".into(),
                prefer: None,
                session: None,
                worktree: None,
                draft_location: None,
            })
        };
        let layout = LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(LayoutNode::Pane {
                pane_id: PaneId::new("pane-1"),
                surface_id: SurfaceId::new("surface-1"),
                view: Some(PaneView {
                    content: chat("in-terminal"),
                    side: PaneSide::View,
                }),
            }),
            second: Box::new(LayoutNode::Content {
                pane_id: PaneId::new("pane-2"),
                content: chat("beside"),
            }),
        };
        let mut held = HashMap::new();
        chat_leaves(&layout, &mut held);
        assert_eq!(
            held,
            HashMap::from([
                ("in-terminal".to_owned(), Some(SurfaceId::new("surface-1"))),
                ("beside".to_owned(), None),
            ])
        );
    }

    #[test]
    fn streamed_chunks_join_one_entry_per_speaker_and_tool_calls_update_in_place() {
        let mut inner = Inner::default();
        let chunk = |kind: &str, text: &str| json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } });
        inner.update(&chunk("agent_thought_chunk", "Plan"));
        inner.update(&chunk("agent_message_chunk", "Hel"));
        inner.update(&chunk("agent_message_chunk", "lo"));
        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "$ ls", "name": "bash",
            "kind": "execute", "status": "pending", "rawInput": { "command": "ls" },
        }));
        inner.update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress",
            "content": [{ "type": "content", "content": { "type": "text", "text": "$ ls" } }],
            "rawOutput": { "content": [{ "type": "text", "text": "a.txt\n" }] },
        }));
        inner.update(&chunk("agent_message_chunk", "Done"));
        assert_eq!(inner.state.entries.len(), 4);
        // The reply that followed ended the thought.
        assert!(matches!(
            inner.state.entries[0],
            ChatEntry::Thought {
                ended_ms: Some(_),
                ..
            }
        ));
        assert_eq!(
            inner.state.entries[1],
            ChatEntry::Agent {
                text: "Hello".into()
            }
        );
        let tool = tool_entry(&inner, 2);
        assert_eq!(
            (tool.title.as_str(), tool.status),
            ("$ ls", ChatToolStatus::Running)
        );
        // The tool's own output wins over the harness's display text; the title stays.
        assert_eq!(tool.output.as_deref(), Some("a.txt\n"));
        assert!(
            tool.input
                .as_deref()
                .is_some_and(|input| input.contains("\"ls\""))
        );
        // A turn that ends leaves no tool call running.
        inner.end_turn();
        let tool = tool_entry(&inner, 2);
        assert_eq!(tool.status, ChatToolStatus::Stopped);
        assert!(tool.ended_ms.is_some());
    }

    #[test]
    fn an_edit_keeps_its_diff_and_a_permission_creates_its_tool_call() {
        let mut inner = Inner::default();
        inner.permission(
            json!(7),
            &json!({
                "toolCall": { "toolCallId": "t2", "title": "python3 x.py", "kind": "execute" },
                "options": [{ "optionId": "a", "name": "Allow once", "kind": "allow_once" }],
            }),
        );
        let permission = inner.state.permission.clone().unwrap();
        assert_eq!(permission.tool.as_deref(), Some("t2"));
        assert_eq!(tool_entry(&inner, 0).title, "python3 x.py");
        // The tool call the harness reports afterwards is the same entry.
        inner.update(
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "status": "pending" }),
        );
        assert_eq!(inner.state.entries.len(), 1);

        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "e1", "title": "Edit", "kind": "edit",
            "status": "completed",
            "content": [{ "type": "diff", "path": "/w/a.txt", "oldText": "a\n", "newText": "b\n" }],
        }));
        // A later update without a diff keeps it.
        inner.update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "e1",
            "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }],
        }));
        let tool = tool_entry(&inner, 1);
        assert_eq!(
            tool.diffs,
            [ChatDiff {
                path: "/w/a.txt".into(),
                old_text: Some("a\n".into()),
                new_text: Some("b\n".into()),
            }]
        );
        assert!(tool.ended_ms.is_some());
    }

    #[test]
    fn concurrent_permissions_each_wait_their_turn_and_get_their_own_answer() {
        let mut inner = Inner::default();
        let ask = |inner: &mut Inner, id: u64, call: &str| {
            inner.permission(
                json!(id),
                &json!({
                    "toolCall": { "toolCallId": call, "title": call, "kind": "execute" },
                    "options": [
                        { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
                        { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
                    ],
                }),
            );
        };
        let shown = |inner: &Inner| {
            inner
                .state
                .permission
                .as_ref()
                .and_then(|permission| permission.tool.clone())
        };
        let reply = |id: u64, outcome: Value| json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
        ask(&mut inner, 1, "first");
        ask(&mut inner, 2, "second");
        // The second waits behind the first, and neither is answered for the user.
        assert_eq!(shown(&inner).as_deref(), Some("first"));
        assert!(inner.acp().sent.is_empty());
        acp::answer(&mut inner, Some("allow".into())).unwrap();
        assert_eq!(shown(&inner).as_deref(), Some("second"));
        acp::answer(&mut inner, Some("reject".into())).unwrap();
        assert_eq!(shown(&inner), None);
        assert_eq!(
            std::mem::take(&mut inner.acp().sent),
            [
                reply(1, json!({ "outcome": "selected", "optionId": "allow" })),
                reply(2, json!({ "outcome": "selected", "optionId": "reject" })),
            ]
        );
        assert!(acp::answer(&mut inner, None).is_err());

        // Stopping turns down every one still waiting.
        ask(&mut inner, 3, "third");
        ask(&mut inner, 4, "fourth");
        inner.cancel_requests();
        assert_eq!(shown(&inner), None);
        assert_eq!(
            inner.acp().sent,
            [
                reply(3, json!({ "outcome": "cancelled" })),
                reply(4, json!({ "outcome": "cancelled" })),
            ]
        );
    }

    #[test]
    fn a_form_becomes_fields_and_answers_go_back_in_their_types() {
        let schema = json!({
            "type": "object",
            "properties": {
                "q10": { "type": "string", "title": "Tenth" },
                "q2": { "type": "array", "title": "Pick", "items": { "enum": ["a", "b"] } },
                "q0": { "type": "string", "title": "Colour?",
                        "oneOf": [{ "const": "Red", "title": "Red" }, { "const": "Blue", "title": "Blue" }] },
                "q0__other": { "type": "string", "title": "Other" },
                "ok": { "type": "boolean" },
            },
            "required": ["q0"],
        });
        let (fields, shapes) = form_fields(&schema);
        let keys: Vec<&str> = fields.iter().map(|field| field.key.as_str()).collect();
        assert_eq!(keys, ["q10", "q2", "q0", "ok"]);
        let colour = &fields[2];
        assert!(colour.other && colour.required && !colour.multi);
        assert_eq!(colour.choices.len(), 2);
        assert!(fields[1].multi);

        let answers = ChatAnswers::from([
            (
                "q0".into(),
                ChatAnswer::Text {
                    text: "green".into(),
                },
            ),
            (
                "q2".into(),
                ChatAnswer::Choices {
                    values: vec!["a".into(), "b".into()],
                },
            ),
            (
                "ok".into(),
                ChatAnswer::Choices {
                    values: vec!["true".into()],
                },
            ),
            ("q10".into(), ChatAnswer::Text { text: "x".into() }),
        ]);
        assert_eq!(
            form_content(&shapes, answers),
            json!({ "q0__other": "green", "q2": ["a", "b"], "ok": true, "q10": "x" })
        );
    }

    #[test]
    fn an_html_form_keeps_its_order_and_its_other_field_joins_its_choices() {
        // OMP's HTML form: a radio group with an Other field, then a textarea.
        let schema = json!({
            "type": "object",
            "properties": {
                "store": { "type": "string", "title": "Session store",
                           "oneOf": [{ "const": "redis", "title": "Redis" }, { "const": "sql", "title": "SQL" }] },
                "store_other": { "type": "string", "title": "Session store — Other" },
                "notes": { "type": "string", "title": "Notes" },
            },
        });
        let (fields, shapes) = form_fields(&schema);
        let keys: Vec<&str> = fields.iter().map(|field| field.key.as_str()).collect();
        assert_eq!(keys, ["store", "notes"]);
        assert!(fields[0].other && fields[1].choices.is_empty());
        let answers = ChatAnswers::from([(
            "store".into(),
            ChatAnswer::Text {
                text: "files".into(),
            },
        )]);
        assert_eq!(
            form_content(&shapes, answers),
            json!({ "store_other": "files" })
        );
    }

    #[test]
    fn attached_paths_round_trip_through_file_uris() {
        for path in ["/home/me/a b.rs", r"C:\Users\me\x.txt"] {
            assert_eq!(path_of_uri(&file_uri(path)), path);
        }
        assert_eq!(file_uri(r"C:\x y"), "file:///C:/x%20y");
    }

    #[test]
    fn watchers_see_the_same_state_the_chat_keeps() {
        let mut inner = Inner::default();
        let (sender, receiver) = mpsc::channel();
        let mut seen = inner.state.clone();
        inner.watchers.push(sender);
        inner.update(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "a" } }));
        inner.options(&json!([{ "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": "x/y", "options": [{ "group": "x", "name": "X", "options": [{ "value": "x/y", "name": "Model Y" }] }] }]));
        inner.update(&json!({ "sessionUpdate": "usage_update", "used": 10, "size": 100, "cost": { "amount": 0.5, "currency": "USD" } }));
        for event in receiver.try_iter() {
            seen.apply(event);
        }
        assert_eq!(seen, inner.state);
        let model = seen.option("model").unwrap();
        assert_eq!(model.current_name(), "Model Y");
        assert_eq!(model.choices[0].group.as_deref(), Some("X"));
    }

    #[test]
    fn a_long_session_fits_one_watch_frame() {
        let mut state = ChatState::default();
        for index in 0..4 {
            state.entries.push(ChatEntry::Tool(Box::new(ChatTool {
                id: index.to_string(),
                name: None,
                title: "t".into(),
                kind: "read".into(),
                status: ChatToolStatus::Completed,
                input: None,
                output: Some("x".repeat(1000)),
                diffs: Vec::new(),
                locations: Vec::new(),
                started_ms: 0,
                ended_ms: None,
                agents: Vec::new(),
                waits_on_agents: false,
            })));
        }
        let fitted = fit(state, 2500);
        assert!(serde_json::to_vec(&fitted).unwrap().len() <= 2500);
        // The newest call keeps its output.
        assert!(matches!(&fitted.entries[3], ChatEntry::Tool(tool) if tool.output.is_some()));
    }

    /// A `task` call's update, its agents' progress as OMP reports it.
    fn task_update(status: &str, progress: Value) -> Value {
        json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "task1", "status": status,
            "rawOutput": {
                "content": [{ "type": "text", "text": "Started 2 agents." }],
                "details": { "progress": progress },
            },
        })
    }

    fn agent_progress_item(id: &str, status: &str, cost: f64) -> Value {
        json!({
            "id": id, "agent": "sonic", "status": status, "assignment": format!("Do {id}"),
            "recentTools": [
                { "tool": "read", "args": "src/lib.rs", "intent": "Reading the library", "isError": false, "endMs": 5 },
                { "tool": "grep", "args": "x", "isError": false, "endMs": 2 },
            ],
            "toolCount": 3, "requests": 2, "tokens": 900, "cost": cost, "durationMs": 4000,
            "resolvedModel": "anthropic/claude-haiku",
        })
    }

    fn start_task(inner: &mut Inner) {
        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "task1", "name": "task", "title": "task",
            "kind": "other", "status": "pending",
            "rawInput": { "tasks": [
                { "name": "TaskA", "agent": "sonic", "task": "Do TaskA" },
                { "name": "TaskB", "agent": "sonic", "task": "Do TaskB" },
            ] },
        }));
    }

    fn summaries(inner: &Inner) -> Vec<&ChatAgentsFinished> {
        inner
            .state
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ChatEntry::AgentsFinished(summary) => Some(summary),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn task_progress_and_wait_jobs_fill_the_sub_agents() {
        let mut inner = Inner::default();
        start_task(&mut inner);
        assert!(tool_entry(&inner, 0).agents.is_empty());
        // Done once it started them, yet the call runs while they do.
        inner.update(&task_update(
            "completed",
            json!([
                agent_progress_item("TaskA", "running", 0.05),
                agent_progress_item("TaskB", "pending", 0.0),
            ]),
        ));
        let tool = tool_entry(&inner, 0);
        assert_eq!(
            (tool.status, tool.ended_ms),
            (ChatToolStatus::Running, None)
        );
        assert_eq!(tool.output.as_deref(), Some("Started 2 agents."));
        let [a, b] = tool.agents.as_slice() else {
            panic!("{:?}", tool.agents);
        };
        assert_eq!(
            (a.id.as_str(), a.agent.as_str(), a.status),
            ("TaskA", "sonic", ChatToolStatus::Running)
        );
        // The latest tool comes first.
        assert_eq!(a.activity.as_deref(), Some("Reading the library"));
        assert_eq!((a.tool_count, a.duration_ms), (3, 4000));
        assert_eq!(a.cost, Some(0.05));
        assert_eq!(a.model.as_deref(), Some("anthropic/claude-haiku"));
        assert_eq!(a.assignment.as_deref(), Some("Do TaskA"));
        assert!(a.started_ms.is_some());
        assert_eq!((b.status, b.started_ms), (ChatToolStatus::Pending, None));

        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "w1", "name": "wait", "title": "wait",
            "kind": "other", "status": "completed",
            "rawOutput": { "details": { "jobs": [
                { "id": "TaskA", "type": "task", "status": "completed", "durationMs": 6000,
                  "resultText": "<task-result id=\"TaskA\" agent=\"sonic\" status=\"completed\" duration=\"6s\">\n<output>\nAll done.\n</output>\n</task-result>" },
                { "id": "TaskB", "type": "task", "status": "running", "durationMs": 3000, "cost": 0.01 },
            ] } },
        }));
        assert_eq!(inner.state.entries.len(), 2);
        let tool = tool_entry(&inner, 0);
        assert_eq!(tool.status, ChatToolStatus::Running);
        let a = &tool.agents[0];
        assert_eq!(
            (a.status, a.duration_ms, a.result.as_deref()),
            (ChatToolStatus::Completed, 6000, Some("All done."))
        );
        assert_eq!(tool.agents[1].status, ChatToolStatus::Pending);
        assert!(summaries(&inner).is_empty());
        // A wait on agents only folds into their call; the task call itself does not.
        assert!(tool_entry(&inner, 1).waits_on_agents);
        assert!(!tool.waits_on_agents);
    }

    #[test]
    fn an_agents_activity_is_one_short_line() {
        assert_eq!(
            activity(&json!({ "recentTools": [{ "tool": "bash", "args": "cargo\n  test" }] }))
                .as_deref(),
            Some("bash cargo test")
        );
        // The tool running now wins over the latest finished one.
        assert_eq!(
            activity(&json!({
                "currentTool": "edit", "currentToolIntent": "Fixing the parser",
                "recentTools": [{ "tool": "read", "intent": "Reading" }],
            }))
            .as_deref(),
            Some("Fixing the parser")
        );
        assert_eq!(activity(&json!({ "recentTools": [] })), None);
        let long = activity(&json!({ "lastIntent": "x".repeat(400) })).unwrap();
        assert_eq!(long.chars().count(), AGENT_ACTIVITY_CHARS + 1);
        assert_eq!(
            task_output("<task-result id=\"a\"><preview>Short</preview></task-result>"),
            "Short"
        );
        assert_eq!(task_output("plain"), "plain");
    }

    #[test]
    fn the_last_agent_to_finish_ends_the_transcript_with_one_summary() {
        let mut inner = Inner::default();
        let (sender, receiver) = mpsc::channel();
        let mut seen = inner.state.clone();
        inner.watchers.push(sender);
        start_task(&mut inner);
        inner.update(&task_update(
            "completed",
            json!([
                agent_progress_item("TaskA", "running", 0.05),
                agent_progress_item("TaskB", "running", 0.1),
            ]),
        ));
        // The agents outlive the turn.
        inner.end_turn();
        assert_eq!(tool_entry(&inner, 0).status, ChatToolStatus::Running);
        inner.update(&task_update(
            "in_progress",
            json!([
                agent_progress_item("TaskA", "completed", 0.05),
                agent_progress_item("TaskB", "running", 0.1),
            ]),
        ));
        // A stale report of TaskA running does not bring it back.
        inner.update(&task_update(
            "in_progress",
            json!([
                agent_progress_item("TaskA", "running", 0.05),
                agent_progress_item("TaskB", "running", 0.15),
            ]),
        ));
        assert_eq!(
            tool_entry(&inner, 0).agents[0].status,
            ChatToolStatus::Completed
        );
        assert!(summaries(&inner).is_empty());
        inner.update(&task_update(
            "completed",
            json!([
                agent_progress_item("TaskA", "completed", 0.05),
                agent_progress_item("TaskB", "completed", 0.15),
            ]),
        ));
        let tool = tool_entry(&inner, 0);
        assert_eq!(tool.status, ChatToolStatus::Completed);
        assert!(tool.ended_ms.is_some());
        let [summary] = summaries(&inner)[..] else {
            panic!("{:?}", inner.state.entries);
        };
        assert_eq!((summary.tool, summary.count), (0, 2));
        assert!(summary.duration_ms >= 4000);
        assert!((summary.cost.unwrap() - 0.2).abs() < 1e-9);
        assert!(matches!(
            inner.state.entries.last(),
            Some(ChatEntry::AgentsFinished(_))
        ));
        // OMP flips the call to running and done again; neither reopens it or repeats the
        // summary.
        inner.update(&task_update(
            "in_progress",
            json!([agent_progress_item("TaskB", "running", 0.15)]),
        ));
        inner.update(&task_update(
            "completed",
            json!([agent_progress_item("TaskB", "completed", 0.15)]),
        ));
        assert_eq!(tool_entry(&inner, 0).status, ChatToolStatus::Completed);
        assert_eq!(summaries(&inner).len(), 1);
        for event in receiver.try_iter() {
            seen.apply(event);
        }
        assert_eq!(seen, inner.state);
    }

    #[test]
    fn saved_completions_finish_replayed_agents_after_a_cancelled_parent_turn() {
        let folder =
            std::env::temp_dir().join(format!("compi-replay-agents-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("parent.jsonl");
        // The completion already exists when ACP replays the last running progress.
        let completion = json!({
            "type": "custom_message", "customType": "async-result",
            "content": "<task-result id=\"TaskA\"><output>Reviewed the sample.</output></task-result>",
            "details": { "jobs": [{
                "agentId": "TaskA", "jobId": "TaskA", "type": "task",
                "status": "completed", "durationMs": 9000,
            }] },
        });
        std::fs::write(&path, format!("{completion}\n")).unwrap();
        let steps_path = folder.join("TaskA.jsonl");
        std::fs::write(
            &steps_path,
            format!(
                "{}\n{}\n",
                json!({ "type": "custom", "customType": "tool_execution_start", "data": {
                "toolCallId": "read1", "toolName": "read", "intent": "Reading the sample",
            } }),
                json!({ "type": "message", "message": {
                "role": "toolResult", "toolCallId": "read1", "isError": false,
            } }),
            ),
        )
        .unwrap();
        let mut inner = Inner::default();
        let mut seen = inner.state.clone();
        let (sender, receiver) = mpsc::channel();
        inner.watchers.push(sender);
        start_task(&mut inner);
        inner.update(&task_update(
            "completed",
            json!([agent_progress_item("TaskA", "running", 0.05),]),
        ));
        inner.prompt_ended(Ok(json!({ "stopReason": "cancelled" })));
        assert_eq!(
            tool_entry(&inner, 0).agents[0].status,
            ChatToolStatus::Running
        );

        let mut steps = saved::AgentSteps::default();
        assert!(steps.read(&steps_path));
        inner.agent_steps("TaskA", &steps);
        let mut offset = 0;
        let jobs = saved::finished_agents(&path, &mut offset);
        inner.fill_results(&jobs, now_ms());
        let tool = tool_entry(&inner, 0);
        assert_eq!(tool.status, ChatToolStatus::Completed);
        let agent = &tool.agents[0];
        assert_eq!(agent.status, ChatToolStatus::Completed);
        assert_eq!(agent.result.as_deref(), Some("Reviewed the sample."));
        assert_eq!(agent.steps[0].status, ChatToolStatus::Completed);
        assert!(inner.open_agents().is_empty());
        assert_eq!(summaries(&inner).len(), 1);
        assert!(summaries(&inner)[0].duration_ms >= 9000);
        inner.fill_results(&jobs, now_ms());
        assert_eq!(summaries(&inner).len(), 1);
        for event in receiver.try_iter() {
            seen.apply(event);
        }
        assert_eq!(seen, inner.state);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn late_agent_updates_refresh_their_wave_without_moving_other_cards() {
        let mut inner = Inner::default();
        let mut seen = inner.state.clone();
        let (sender, receiver) = mpsc::channel();
        inner.watchers.push(sender);
        let report = |call: &str, id: &str, status: &str, cost: f64| {
            let mut update =
                task_update("completed", json!([agent_progress_item(id, status, cost)]));
            update["toolCallId"] = json!(call);
            update
        };
        let call = |id| {
            json!({
                "sessionUpdate": "tool_call", "toolCallId": id, "name": "task",
                "kind": "other", "status": "pending",
            })
        };
        start_task(&mut inner);
        inner.update(&report("task1", "TaskA", "running", 0.05));
        inner.update(&call("task2"));
        inner.update(&report("task2", "TaskB", "running", 0.10));
        inner.update(&report("task1", "TaskA", "completed", 0.05));
        inner.update(&report("task2", "TaskB", "completed", 0.10));
        let first_card = inner.state.entries.len() - 1;
        assert_eq!(summaries(&inner)[0].count, 2);

        inner.update(&call("task3"));
        inner.update(&report("task3", "TaskC", "completed", 0.20));
        let second_card = inner.state.entries.len() - 1;
        let second = summaries(&inner)[1].clone();
        let entries = inner.state.entries.len();
        let mut late = task_update(
            "completed",
            json!([
                agent_progress_item("TaskA", "completed", 0.08),
                agent_progress_item("TaskD", "completed", 0.02),
            ]),
        );
        late["rawOutput"]["details"]["progress"][0]["durationMs"] = json!(8000);
        late["rawOutput"]["details"]["progress"][1]["durationMs"] = json!(7000);
        inner.update(&late);
        // Repeated reports do not append another card or change a later wave's card.
        inner.update(&late);
        assert_eq!(inner.state.entries.len(), entries);
        let ChatEntry::AgentsFinished(first) = &inner.state.entries[first_card] else {
            panic!("the original ending card moved");
        };
        assert_eq!((first.tool, first.count), (1, 3));
        assert!(first.duration_ms >= 8000);
        assert!((first.cost.unwrap() - 0.20).abs() < 1e-9);
        assert_eq!(
            inner.state.entries[second_card],
            ChatEntry::AgentsFinished(second)
        );
        assert_eq!(summaries(&inner).len(), 2);
        for event in receiver.try_iter() {
            seen.apply(event);
        }
        assert_eq!(seen, inner.state);
    }

    #[test]
    fn late_final_results_refresh_time_and_zero_cost_without_elapsed_time_drift() {
        let mut inner = Inner::default();
        start_task(&mut inner);
        inner.update(&task_update(
            "in_progress",
            json!([agent_progress_item("TaskA", "running", 0.05),]),
        ));
        // A fixed start makes using the late report's wall clock visibly incorrect.
        let ChatEntry::Tool(tool) = &mut inner.state.entries[0] else {
            unreachable!();
        };
        tool.started_ms = 1000;
        tool.agents[0].started_ms = Some(1000);
        inner.update(&task_update(
            "completed",
            json!([agent_progress_item("TaskA", "completed", 0.10),]),
        ));
        assert_eq!(summaries(&inner)[0].duration_ms, 4000);
        inner.update(&task_update(
            "completed",
            json!([agent_progress_item("TaskA", "completed", 0.20),]),
        ));
        assert_eq!(summaries(&inner)[0].duration_ms, 4000);
        assert_eq!(summaries(&inner)[0].cost, Some(0.20));
        inner.update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "task1", "status": "completed",
            "rawOutput": { "details": { "results": [{
                "id": "TaskA", "exitCode": 0, "durationMs": 7000,
                "usage": { "cost": { "total": 0.0 } }, "output": "Final review.",
            }] } },
        }));
        assert_eq!(summaries(&inner)[0].duration_ms, 7000);
        assert_eq!(summaries(&inner)[0].cost, Some(0.0));
        let jobs = [json!({
            "id": "TaskA", "type": "task", "status": "completed",
            "durationMs": 9000, "resultText": "Final timing.",
        })];
        inner.fill_results(&jobs, now_ms());
        inner.fill_results(&jobs, now_ms());
        assert_eq!(summaries(&inner).len(), 1);
        assert_eq!(summaries(&inner)[0].duration_ms, 9000);
        assert_eq!(summaries(&inner)[0].cost, Some(0.0));
    }

    #[test]
    fn agents_the_harness_left_running_stop_with_it() {
        let mut inner = Inner::default();
        start_task(&mut inner);
        inner.update(&task_update(
            "completed",
            json!([agent_progress_item("TaskA", "running", 0.05)]),
        ));
        inner.stop_agents();
        inner.end_turn();
        let tool = tool_entry(&inner, 0);
        assert_eq!(
            (tool.status, tool.agents[0].status),
            (ChatToolStatus::Stopped, ChatToolStatus::Stopped)
        );
        assert!(summaries(&inner).is_empty());
    }

    #[test]
    fn an_exit_message_keeps_the_last_lines() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a", 3), "a");
    }

    #[test]
    fn queued_prompts_wait_for_a_ready_chat_in_order_and_a_held_queue_for_the_next_prompt() {
        let prompt = |text: &str| Prompt {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
        };
        let last_user = |inner: &Inner| {
            inner
                .state
                .entries
                .iter()
                .rev()
                .find_map(|entry| match entry {
                    ChatEntry::User { text, .. } => Some(text.clone()),
                    _ => None,
                })
        };
        let ready = |inner: &mut Inner| {
            inner.emit(ChatEvent::Status {
                status: ChatStatus::Ready,
            });
        };
        let mut inner = Inner {
            state: ChatState {
                session: Some("s".into()),
                status: ChatStatus::Working { since_ms: 1 },
                ..ChatState::default()
            },
            ..Inner::default()
        };
        inner.enqueue(prompt("one"), false);
        inner.enqueue(prompt("two"), false);
        inner.send_queued();
        assert_eq!(
            inner.state.queued.len(),
            2,
            "nothing goes while a turn runs"
        );

        // A stopped turn holds the queue.
        ready(&mut inner);
        inner.hold_queue(true);
        inner.send_queued();
        assert_eq!(inner.state.queued.len(), 2);

        // The next prompt goes first; the queue follows it, oldest first.
        inner.start_prompt(prompt("next"));
        assert_eq!(last_user(&inner).as_deref(), Some("next"));
        assert!(!inner.state.queue_held, "the next prompt lets the queue go");
        ready(&mut inner);
        inner.send_queued();
        assert_eq!(last_user(&inner).as_deref(), Some("one"));
        assert!(inner.state.working());
        let left: Vec<&str> = inner
            .state
            .queued
            .iter()
            .map(|queued| queued.text.as_str())
            .collect();
        assert_eq!(left, ["two"]);

        // A declined steer waits first in line.
        inner.enqueue(prompt("steer"), true);
        assert_eq!(inner.state.queued[0].text, "steer");

        // An edit keeps the prompt's place; an empty one, or one already sent, is refused.
        let steer = inner.state.queued[0].id;
        inner.edit_queued(steer, "steer harder".into()).unwrap();
        assert_eq!(inner.state.queued[0].text, "steer harder");
        assert_eq!(inner.state.queued[1].text, "two");
        assert!(inner.edit_queued(steer, " ".into()).is_err());
        assert!(inner.edit_queued(steer + 100, "gone".into()).is_err());
    }

    #[test]
    fn program_status_shows_what_waits_then_an_unseen_result_until_a_prompt_or_acknowledge() {
        let prompt = || Prompt {
            text: "go".into(),
            files: Vec::new(),
            images: Vec::new(),
        };
        let shown = |inner: &Inner| {
            inner
                .status_shown()
                .map(|(state, kind, message)| (state, kind, message.map(str::to_owned)))
        };
        let title = Some("Fix it".to_owned());
        let mut inner = Inner {
            chat_id: "chat-status-test".into(),
            state: ChatState {
                session: Some("s".into()),
                title: title.clone(),
                status: ChatStatus::Ready,
                ..ChatState::default()
            },
            ..Inner::default()
        };
        assert_eq!(shown(&inner), None, "an idle chat reports nothing");

        inner.start_prompt(prompt());
        assert_eq!(
            shown(&inner),
            Some((ProgramState::Working, None, title.clone()))
        );
        inner.permission(
            json!(1),
            &json!({
                "toolCall": { "toolCallId": "t1", "title": "rm x", "kind": "execute" },
                "options": [{ "optionId": "a", "name": "Allow once", "kind": "allow_once" }],
            }),
        );
        inner.question(
            json!(2),
            &json!({ "message": "Which?", "requestedSchema": { "type": "object", "properties": {} } }),
        );
        assert_eq!(
            shown(&inner),
            Some((
                ProgramState::Blocked,
                Some(BlockedKind::Permission),
                title.clone()
            )),
            "a permission shows before a later question and beats a running turn"
        );
        acp::answer(&mut inner, Some("a".into())).unwrap();
        assert_eq!(
            shown(&inner),
            Some((
                ProgramState::Blocked,
                Some(BlockedKind::Question),
                title.clone()
            ))
        );

        inner.prompt_ended(Ok(json!({ "stopReason": "end_turn" })));
        assert_eq!(
            shown(&inner),
            Some((ProgramState::Done, None, title.clone()))
        );
        inner.publish_status();
        assert_eq!(
            inner
                .published
                .as_ref()
                .map(|record| (record.state, record.app.as_deref())),
            Some((ProgramState::Done, Some("OMP")))
        );
        // Sending clears it.
        inner.start_prompt(prompt());
        inner.prompt_ended(Ok(json!({ "stopReason": "cancelled" })));
        assert_eq!(shown(&inner), None, "a cancelled turn leaves no result");

        inner.start_prompt(prompt());
        inner.prompt_ended(Ok(json!({ "stopReason": "end_turn" })));
        inner.unseen = None;
        assert_eq!(shown(&inner), None, "acknowledged");

        inner.start_prompt(prompt());
        inner.prompt_ended(Err("boom".into()));
        assert_eq!(
            shown(&inner),
            Some((ProgramState::Error, None, Some("boom".into())))
        );
        inner.emit(ChatEvent::Reset {
            state: Box::default(),
        });
        assert_eq!(shown(&inner), None, "a restart clears it");

        inner.emit(ChatEvent::Status {
            status: ChatStatus::Failed {
                message: "OMP stopped".into(),
            },
        });
        assert_eq!(
            shown(&inner),
            Some((ProgramState::Error, None, Some("OMP stopped".into())))
        );
        inner.closed = true;
        inner.publish_status();
        assert_eq!(inner.published, None, "a closed chat reports nothing");
    }

    fn text_prompt(text: &str) -> Prompt {
        Prompt {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
        }
    }

    /// A session's `configOptions`: a model and a thinking level.
    fn config_options(model: &str, thinking: &str) -> Value {
        json!([
            { "type": "select", "id": "model", "name": "Model", "category": "model",
              "currentValue": model,
              "options": [{ "value": "sonnet", "name": "Claude Sonnet 5" },
                          { "value": "opus", "name": "Claude Opus 5.5" }] },
            { "type": "select", "id": "effort", "name": "Thinking", "category": "thought_level",
              "currentValue": thinking,
              "options": [{ "value": "low", "name": "low" }, { "value": "high", "name": "high" }] },
        ])
    }

    #[test]
    fn a_new_session_starts_on_the_listed_picks_before_any_prompt_and_a_resumed_one_keeps_its_own()
    {
        let picks_sent = |inner: &Inner| -> Vec<(String, String)> {
            inner
                .acp_state()
                .pending
                .values()
                .filter_map(|pending| match pending {
                    Pending::Pick { option, value, .. } => Some((option.clone(), value.clone())),
                    _ => None,
                })
                .collect()
        };
        let chat = Arc::new(Chat {
            content: ChatContent {
                id: "picks-test".into(),
                harness: ChatHarness::Omp,
                environment: ContentEnvironment::Host,
                folder: "/w".into(),
                prefer: None,
                session: None,
                worktree: None,
                draft_location: None,
            },
            instance: None,
            inner: Mutex::new(Inner {
                chat_id: "picks-test".into(),
                picks: ChatPicks {
                    model: Some("opus".into()),
                    thought_level: Some("max".into()),
                },
                ..Inner::default()
            }),
        });
        {
            let mut inner = chat.lock();
            chat.answered(
                &mut inner,
                Pending::NewSession,
                Ok(json!({ "sessionId": "s1", "configOptions": config_options("sonnet", "low") })),
            );
            assert_eq!(picks_sent(&inner), [("model".into(), "opus".into())]);
            assert_eq!(inner.state.status, ChatStatus::Starting);
        }
        // A prompt waits for the picks.
        assert!(chat.send(text_prompt("hi"), ChatDelivery::Prompt).is_err());
        chat.send(text_prompt("hi"), ChatDelivery::Queue).unwrap();
        let mut inner = chat.lock();
        assert!(inner.state.entries.is_empty());
        let id = *inner
            .acp()
            .pending
            .iter()
            .find(|(_, pending)| matches!(pending, Pending::Pick { .. }))
            .unwrap()
            .0;
        let pick = inner.acp().pending.remove(&id).unwrap();
        chat.answered(
            &mut inner,
            pick,
            Ok(json!({ "configOptions": config_options("opus", "low") })),
        );
        // The session lists no thinking level "max": it keeps its own.
        assert!(picks_sent(&inner).is_empty());
        let current = |inner: &Inner, category| {
            inner
                .state
                .option(category)
                .map(|option| option.current.clone())
        };
        assert_eq!(current(&inner, "model").as_deref(), Some("opus"));
        assert_eq!(current(&inner, "thought_level").as_deref(), Some("low"));
        assert!(inner.state.working(), "the queued prompt went once set");
        assert!(
            matches!(inner.state.entries.as_slice(), [ChatEntry::User { text, .. }] if text == "hi")
        );

        // A resumed session keeps its settings.
        inner.emit(ChatEvent::Reset {
            state: Box::new(ChatState {
                session: Some("s0".into()),
                ..ChatState::default()
            }),
        });
        inner.acp().pending.clear();
        chat.answered(
            &mut inner,
            Pending::LoadSession,
            Ok(json!({ "sessionId": "s0", "configOptions": config_options("sonnet", "low") })),
        );
        assert!(picks_sent(&inner).is_empty());
        assert_eq!(current(&inner, "model").as_deref(), Some("sonnet"));
        assert_eq!(inner.state.status, ChatStatus::Ready);
    }

    /// Two providers advertise the same model name; only their ACP values distinguish them.
    fn provider_options(provider: &str) -> Value {
        json!([{
            "type": "select", "id": "active_model", "name": "Model", "category": "model",
            "currentValue": format!("{provider}/gemini"),
            "options": [
                { "value": "google/gemini", "name": "Gemini" },
                { "value": "openrouter/gemini", "name": "Gemini" }
            ]
        }])
    }

    fn provider_chat(id: &str) -> Arc<Chat> {
        let chat = Arc::new(Chat {
            content: thread_chat(id),
            instance: None,
            inner: Mutex::new(Inner::default()),
        });
        chat.answered(
            &mut chat.lock(),
            Pending::NewSession,
            Ok(json!({ "sessionId": "s1", "configOptions": provider_options("google") })),
        );
        chat
    }

    #[test]
    fn a_large_session_listing_keeps_resume_locations_before_previews() {
        let mut rows: Vec<ChatSessionInfo> = serde_json::from_value(json!([
            {"id": "new", "folder": "/repo", "last_reply": "new reply"},
            {"id": "old", "folder": "/other", "first_prompt": "previous question"}
        ]))
        .unwrap();
        let budget = serde_json::to_vec(&rows).unwrap().len();
        rows[1].last_reply = Some("\"\\\n".repeat(512));
        fit_sessions(&mut rows, budget);
        assert!(serde_json::to_vec(&rows).unwrap().len() <= budget);
        assert_eq!(rows[0].last_reply.as_deref(), Some("new reply"));
        assert_eq!(rows[1].first_prompt.as_deref(), Some("previous question"));
        assert_eq!(rows[1].folder.as_deref(), Some("/other"));
        assert_eq!(rows[1].id, "old");
    }

    #[test]
    fn omp_resume_keeps_an_untitled_session_with_a_zero_prefix_count() {
        let chat = provider_chat("omp-resume");
        chat.answered(
            &mut chat.lock(),
            Pending::Initialize,
            Ok(json!({
                "agentCapabilities": {
                    "loadSession": true,
                    "sessionCapabilities": { "list": {} }
                }
            })),
        );
        chat.lock().acp().pending.clear();
        let (reply, received) = mpsc::channel();
        chat.answered(
            &mut chat.lock(),
            Pending::List {
                reply,
                listed: Vec::new(),
                pages: 1,
            },
            Ok(json!({ "sessions": [
                { "sessionId": "previous", "cwd": "/work",
                  "_meta": { "messageCount": 0, "size": 32768 } },
                { "sessionId": "older", "cwd": "/other" }
            ] })),
        );
        let listed = received.try_recv().unwrap().unwrap();
        let ids: Vec<_> = listed.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, ["previous", "older"]);
        assert_eq!(listed[1].folder.as_deref(), Some("/other"));
        chat.open_session(&mut chat.lock(), Some("older".into()));
        assert!(chat.lock().acp().pending.values().any(
            |pending| matches!(pending, Pending::Locate { session, .. } if session == "older")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn retry_sends_the_original_image_blocks_to_the_agent_once() {
        // Capture the actual ACP requests written to the agent's stdin.
        let mut child = std::process::Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let id = "retry-images";
        let chat = provider_chat(id);
        chat.lock().agent = Some(Agent {
            input: child.stdin.take().unwrap(),
            child,
        });
        let hub = ChatHub::default();
        lock(&hub.chats).insert(id.into(), chat.clone());
        let images = ["AQ==", "Ag=="].map(|data| ChatImage {
            name: "screenshot.png".into(),
            mime: "image/png".into(),
            data: data.into(),
        });
        let prompt = Prompt {
            text: "compare these".into(),
            files: vec!["/project/notes.txt".into()],
            images: images.to_vec(),
        };
        let expected = prompt.blocks();
        chat.send(prompt, ChatDelivery::Prompt).unwrap();
        chat.lock().prompt_ended(Err("turn failed".into()));
        let (entry, sent_ms) = chat.lock().state.retry_target().unwrap();
        hub.retry(id, entry, sent_ms).unwrap();
        assert!(hub.retry(id, entry, sent_ms).is_err());

        let agent = chat.lock().agent.take().unwrap();
        drop(agent.input);
        let output = agent.child.wait_with_output().unwrap();
        let requests: Vec<_> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|message| message["method"] == "session/prompt")
            .collect();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert_eq!(request["params"]["prompt"], json!(expected));
        }
    }

    #[test]
    fn retry_from_saved_history_needs_image_bytes_but_text_can_be_resent() {
        let mut inner = Inner::default();
        let mut prompt = text_prompt("look");
        prompt.images.push(ChatImage {
            name: "screen.png".into(),
            mime: "image/png".into(),
            data: "AQ==".into(),
        });
        inner.push_prompt(&prompt);
        let saved = |prompt: &Prompt| {
            ThreadRecord::new(
                thread_chat("saved"),
                None,
                1,
                2,
                vec![
                    prompt.entry(1),
                    ChatEntry::Error {
                        message: "failed".into(),
                    },
                ],
            )
        };
        inner.seed(saved(&prompt));
        assert!(
            matches!(inner.retry_prompt(0, Some(1)), Err(message) if message.contains("Reattach"))
        );
        let plain = text_prompt("again");
        inner.seed(saved(&plain));
        assert_eq!(
            inner.retry_prompt(0, Some(1)).unwrap().blocks(),
            plain.blocks()
        );
    }

    fn finish_model_switch(chat: &Chat, result: Result<Value, String>) {
        let mut inner = chat.lock();
        let id = *inner
            .acp_state()
            .pending
            .iter()
            .find(|(_, request)| matches!(request, Pending::SwitchModel { .. }))
            .unwrap()
            .0;
        let request = inner.acp().pending.remove(&id).unwrap();
        chat.answered(&mut inner, request, result);
    }

    #[test]
    fn immediate_send_waits_for_the_provider_qualified_model_on_the_same_session() {
        let chat = provider_chat("provider-switch");
        chat.send(text_prompt("first"), ChatDelivery::Prompt)
            .unwrap();
        let reply = chat
            .lock()
            .switch_model("active_model".into(), "openrouter/gemini".into())
            .unwrap();
        chat.send(text_prompt("second"), ChatDelivery::Steer)
            .unwrap();
        {
            let mut inner = chat.lock();
            inner.prompt_ended(Ok(json!({})));
            assert!(!inner.state.working());
            assert_eq!(inner.state.queued[0].text, "second");
        }

        finish_model_switch(
            &chat,
            Ok(json!({ "configOptions": provider_options("openrouter") })),
        );
        assert_eq!(reply.try_recv().unwrap(), Ok(()));
        let inner = chat.lock();
        assert!(inner.state.working());
        assert!(inner.state.queued.is_empty());
        assert_eq!(inner.state.session.as_deref(), Some("s1"));
        assert_eq!(
            inner.state.option("model").unwrap().current,
            "openrouter/gemini"
        );
        let users: Vec<_> = inner
            .state
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ChatEntry::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(users, ["first", "second"]);
    }

    #[test]
    fn a_stopped_turn_holds_the_queue_until_send_now_or_clear() {
        let chat = provider_chat("held-queue");
        let stop = |chat: &Chat| {
            chat.lock()
                .prompt_ended(Ok(json!({ "stopReason": "cancelled" })));
        };
        let queued = |chat: &Chat| -> Vec<String> {
            let inner = chat.lock();
            inner
                .state
                .queued
                .iter()
                .map(|queued| queued.text.clone())
                .collect()
        };
        chat.send(text_prompt("first"), ChatDelivery::Prompt)
            .unwrap();
        assert!(chat.send_held().is_err(), "nothing is queued yet");
        chat.send(text_prompt("a"), ChatDelivery::Queue).unwrap();
        chat.send(text_prompt("b"), ChatDelivery::Queue).unwrap();
        assert!(
            chat.send_held().is_err(),
            "a running turn takes no queued prompt"
        );

        // Stopped: the queue waits, and watchers see that it does.
        stop(&chat);
        {
            let inner = chat.lock();
            assert!(!inner.state.working());
            assert!(inner.state.queue_held);
        }
        assert_eq!(queued(&chat), ["a", "b"]);

        // Send now: the first goes, the rest follow it.
        chat.send_held().unwrap();
        {
            let inner = chat.lock();
            assert!(inner.state.working());
            assert!(!inner.state.queue_held);
            assert!(matches!(
                inner.state.entries.last(),
                Some(ChatEntry::User { text, .. }) if text == "a"
            ));
        }
        assert_eq!(queued(&chat), ["b"]);

        // Clear: nothing is left, nothing is held, and the next end sends nothing.
        stop(&chat);
        assert!(chat.lock().state.queue_held);
        chat.lock().clear_queued();
        let inner = chat.lock();
        assert!(inner.state.queued.is_empty());
        assert!(!inner.state.queue_held);
        assert!(!inner.state.working());
    }

    #[test]
    fn rejected_or_unconfirmed_model_holds_the_queue_and_refuses_new_prompts() {
        for (result, reason) in [
            (Err("provider signed out".into()), "provider signed out"),
            (
                Ok(json!({ "configOptions": provider_options("google") })),
                "didn't confirm",
            ),
            (Ok(json!({})), "didn't confirm"),
        ] {
            let chat = provider_chat("provider-rejected");
            let reply = chat
                .lock()
                .switch_model("active_model".into(), "openrouter/gemini".into())
                .unwrap();
            chat.send(text_prompt("wait for the switch"), ChatDelivery::Prompt)
                .unwrap();
            finish_model_switch(&chat, result);
            let error = reply.try_recv().unwrap().unwrap_err();
            assert!(error.contains(reason) && error.contains("openrouter/gemini"));
            assert_eq!(
                chat.send(text_prompt("new"), ChatDelivery::Queue),
                Err(error.clone())
            );
            let inner = chat.lock();
            assert_eq!(inner.state.queued[0].text, "wait for the switch");
            assert!(
                matches!(inner.state.entries.as_slice(), [ChatEntry::Error { message }] if *message == error)
            );
            assert!(
                !inner
                    .acp_state()
                    .pending
                    .values()
                    .any(|p| matches!(p, Pending::Prompt | Pending::Steer(_)))
            );
        }
    }

    #[test]
    fn moved_draft_does_not_send_on_a_worktrees_fallback_model() {
        let chat = provider_chat("moved-draft");
        let mut inner = chat.lock();
        inner.require_model("custom/gemini".into());
        inner.enqueue(text_prompt("first message in the worktree"), false);
        chat.answered(
            &mut inner,
            Pending::NewSession,
            Ok(json!({ "sessionId": "worktree", "configOptions": provider_options("google") })),
        );
        assert_eq!(inner.state.queued[0].text, "first message in the worktree");
        assert!(matches!(
            inner.state.entries.as_slice(),
            [ChatEntry::Error { message }] if message.contains("custom/gemini")
        ));
        assert!(!inner.state.working());
    }

    #[test]
    fn a_prompt_after_a_model_change_follows_a_switch_naming_only_that_change() {
        let user = |text: &str| ChatEntry::User {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: None,
            ended_ms: None,
        };
        // Sent prompts are timed from sending to their turn's end; replayed ones are not.
        // The times are checked, then left out of the comparison.
        let untimed = |inner: &Inner| -> Vec<ChatEntry> {
            inner
                .state
                .entries
                .iter()
                .map(|entry| match entry {
                    ChatEntry::User {
                        text,
                        sent_ms,
                        ended_ms,
                        ..
                    } => {
                        if let Some(sent) = sent_ms {
                            assert!(ended_ms.is_some_and(|ended| ended >= *sent));
                        }
                        user(text)
                    }
                    entry => entry.clone(),
                })
                .collect()
        };
        let turn = |inner: &mut Inner, text: &str| {
            inner.start_prompt(text_prompt(text));
            inner.prompt_ended(Ok(json!({ "stopReason": "end_turn" })));
        };
        let mut inner = Inner::default();
        inner.session_opened(
            &json!({ "sessionId": "s", "configOptions": config_options("sonnet", "high") }),
        );
        turn(&mut inner, "one");
        inner.options(&config_options("opus", "high"));
        turn(&mut inner, "two");
        turn(&mut inner, "three");
        let switch = ChatEntry::Switch {
            model: Some(ChatChange {
                from: "Claude Sonnet 5".into(),
                to: "Claude Opus 5.5".into(),
            }),
            thought_level: None,
        };
        assert_eq!(
            untimed(&inner),
            [user("one"), switch, user("two"), user("three")]
        );
        assert!(matches!(
            inner.state.entries[0],
            ChatEntry::User {
                sent_ms: Some(_),
                ended_ms: Some(_),
                ..
            }
        ));

        // A resumed session's replayed prompts and its first prompt show none.
        inner.emit(ChatEvent::Reset {
            state: Box::new(ChatState {
                session: Some("s".into()),
                ..ChatState::default()
            }),
        });
        inner.update(&json!({
            "sessionUpdate": "user_message_chunk",
            "content": { "type": "text", "text": "earlier" },
        }));
        inner.session_opened(
            &json!({ "sessionId": "s", "configOptions": config_options("opus", "low") }),
        );
        turn(&mut inner, "four");
        assert_eq!(untimed(&inner), [user("earlier"), user("four")]);
        assert!(matches!(
            inner.state.entries[0],
            ChatEntry::User { sent_ms: None, .. }
        ));
    }

    fn thread_chat(id: &str) -> ChatContent {
        ChatContent {
            id: id.into(),
            harness: ChatHarness::Omp,
            environment: ContentEnvironment::Host,
            folder: "/work".into(),
            prefer: None,
            session: Some("s1".into()),
            worktree: None,
            draft_location: None,
        }
    }

    fn running_tool(id: &str) -> ChatEntry {
        ChatEntry::Tool(Box::new(ChatTool {
            id: id.into(),
            name: Some("bash".into()),
            title: "$ make".into(),
            kind: "execute".into(),
            status: ChatToolStatus::Running,
            input: None,
            output: None,
            diffs: Vec::new(),
            locations: Vec::new(),
            started_ms: 5,
            ended_ms: None,
            agents: Vec::new(),
            waits_on_agents: false,
        }))
    }

    #[test]
    fn shutdown_flushes_the_live_turn_and_pending_deletes_without_saving_drafts() {
        let folder =
            std::env::temp_dir().join(format!("compi-threads-shutdown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let hub = ChatHub {
            threads: Arc::new(ThreadStore::at(folder.clone())),
            ..ChatHub::default()
        };
        let live = provider_chat("chat-live");
        let draft = provider_chat("chat-draft");
        {
            let mut inner = lock(&live.inner);
            inner.start_prompt(text_prompt("start"));
            inner.state.entries.push(ChatEntry::Agent {
                text: "still streaming".into(),
            });
            inner.state.entries.push(running_tool("unanswered"));
        }
        lock(&hub.chats).insert(live.content.id.clone(), live);
        lock(&hub.chats).insert(draft.content.id.clone(), draft.clone());
        hub.threads.save(ThreadRecord::new(
            thread_chat("chat-deleted"),
            None,
            10,
            20,
            Vec::new(),
        ));
        hub.threads.flush();
        hub.threads.delete("chat-deleted");
        hub.shutdown();

        // Read the files independently, never the writer's in-memory queue.
        let reopened = ThreadStore::at(folder.clone());
        let saved = reopened.load("chat-live").unwrap();
        assert!(matches!(
            saved.entries.as_slice(),
            [
                ChatEntry::User { ended_ms: Some(_), .. },
                ChatEntry::Agent { text },
                ChatEntry::Tool(tool),
            ] if text == "still streaming" && tool.status == ChatToolStatus::Stopped
        ));
        assert!(reopened.load("chat-draft").is_none());
        assert!(reopened.load("chat-deleted").is_none());
        let watched = hub.watch(
            &draft.content,
            ChatApproval::Harness,
            ChatPicks::default(),
            None,
        );
        assert!(watched.is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_reaps_opencode_and_stops_the_server_beneath_its_launcher() {
        use std::os::fd::AsRawFd;
        // Like an npm launcher and its server, neither exits on stdin EOF. The
        // descendant keeps stdout open until the entire group has been stopped.
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 15 & echo ready; wait"]);
        let mut child = spawn_agent(&mut command, ChatHarness::OpenCode).unwrap();
        let pid = child.id() as libc::pid_t;
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        output.read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        let content = ChatContent {
            harness: ChatHarness::OpenCode,
            ..thread_chat("chat-server")
        };
        let hub = ChatHub::default();
        let chat = Arc::new(Chat {
            inner: Mutex::new(Inner {
                driver: Driver::new(content.harness),
                agent: Some(Agent {
                    input: child.stdin.take().unwrap(),
                    child,
                }),
                ..Inner::default()
            }),
            instance: None,
            content,
        });
        lock(&hub.chats).insert(chat.content.id.clone(), chat);
        hub.shutdown();

        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        let mut pipe = libc::pollfd {
            fd: output.get_ref().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut pipe, 1, 2_000) }, 1);
        assert_eq!(output.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn a_legacy_thread_round_trips_and_lists_with_a_local_name() {
        let folder = std::env::temp_dir().join(format!("compi-threads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = Arc::new(ThreadStore::at(folder.clone()));
        let mut record = ThreadRecord::new(
            thread_chat("chat-1"),
            None,
            10,
            20,
            vec![
                ChatEntry::User {
                    text: "\n  Fix the build\nthen test".into(),
                    files: Vec::new(),
                    images: Vec::new(),
                    sent_ms: Some(10),
                    ended_ms: Some(20),
                },
                ChatEntry::Agent {
                    text: "Done".into(),
                },
            ],
        );
        record.model = Some(ChatChoice {
            value: "provider/model".into(),
            name: "Model".into(),
            description: None,
            group: Some("Provider".into()),
        });
        let mut legacy = serde_json::to_value(&record).unwrap();
        legacy.as_object_mut().unwrap().remove("model");
        assert_eq!(
            serde_json::from_value::<ThreadRecord>(legacy)
                .unwrap()
                .model,
            None
        );
        store.save(record.clone());
        store.flush();
        assert!(folder.join("chat-1.json").is_file());
        assert!(!folder.join("chat-1.json.tmp").exists());

        let reopened = Arc::new(ThreadStore::at(folder.clone()));
        assert_eq!(reopened.load("chat-1"), Some(record.clone()));
        let status = reopened.status("chat-1").unwrap();
        assert_eq!(status.status, "completed");
        assert_eq!(status.progress.turns, 1);
        assert_eq!(status.progress.completed_turns, 1);
        assert!(status.usage.is_none());
        let listed = reopened.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title.as_deref(), Some("Fix build tests"));
        assert_eq!(listed[0].title_source, TitleSource::Generated);
        assert_eq!((listed[0].created_ms, listed[0].updated_ms), (10, 20));
        assert_eq!(listed[0].chat.session.as_deref(), Some("s1"));
        assert_eq!(listed[0].model, record.model);

        // The latest save wins, and the index follows it before the disk does.
        let mut renamed = record.clone();
        renamed.title = Some("Build fix".into());
        renamed.updated_ms = 30;
        renamed.model = None;
        reopened.save(renamed.clone());
        assert_eq!(reopened.list()[0].title.as_deref(), Some("Build fix"));
        assert_eq!(reopened.list()[0].model, None);
        reopened.flush();
        assert_eq!(
            ThreadStore::at(folder.clone()).load("chat-1"),
            Some(renamed)
        );

        reopened.delete("chat-1");
        assert!(reopened.list().is_empty());
        reopened.flush();
        assert_eq!(ThreadStore::at(folder.clone()).load("chat-1"), None);
        assert!(!ThreadStore::at(folder.clone()).contains("chat-1"));
        // A name that is not a chat ID never becomes a path.
        assert_eq!(reopened.load("../chat-1"), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_unreadable_or_newer_thread_file_survives_a_new_save() {
        let folder =
            std::env::temp_dir().join(format!("compi-threads-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let damaged = b"{\"format\": 1, \"chat\": {\"id\": \"chat-1\"".to_vec();
        let mut newer = serde_json::to_value(ThreadRecord::new(
            thread_chat("chat-2"),
            None,
            10,
            20,
            Vec::new(),
        ))
        .unwrap();
        newer["format"] = json!(2);
        let newer = serde_json::to_vec(&newer).unwrap();
        std::fs::write(folder.join("chat-1.json"), &damaged).unwrap();
        std::fs::write(folder.join("chat-2.json"), &newer).unwrap();

        let store = Arc::new(ThreadStore::at(folder.clone()));
        assert!(store.status("chat-1").is_none());
        assert_eq!(std::fs::read(folder.join("chat-1.json")).unwrap(), damaged);
        // One is found as the chat opens, the other as the list is read.
        assert_eq!(store.load("chat-1"), None);
        assert!(!store.contains("chat-2"));
        for id in ["chat-1", "chat-2"] {
            store.save(ThreadRecord::new(thread_chat(id), None, 30, 40, Vec::new()));
        }
        store.delete("chat-2");
        store.flush();

        // The damaged file is set aside; the newer one stays where a newer Compi looks.
        let kept: Vec<Vec<u8>> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains(".json.unreadable-"))
            })
            .map(|path| std::fs::read(path).unwrap())
            .collect();
        assert_eq!(kept, vec![damaged]);
        assert_eq!(std::fs::read(folder.join("chat-2.json")).unwrap(), newer);
        assert_eq!(
            ThreadStore::at(folder.clone())
                .load("chat-1")
                .map(|record| record.updated_ms),
            Some(40)
        );
        assert_eq!(ThreadStore::at(folder.clone()).load("chat-2"), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn thread_status_keeps_the_turn_outcome_and_settings_when_closed() {
        let folder =
            std::env::temp_dir().join(format!("compi-status-{}", crate::chat::metadata::next_id()));
        let open = || ChatHub {
            threads: Arc::new(ThreadStore::at(folder.clone())),
            ..ChatHub::default()
        };
        let hub = open();
        for (id, result) in [
            ("completed", Ok(json!({"stopReason":"end_turn"}))),
            ("cancelled", Ok(json!({"stopReason":"cancelled"}))),
            ("failed", Err("turn error".into())),
        ] {
            let chat = provider_chat(id);
            {
                let mut inner = lock(&chat.inner);
                inner.parent = Some("parent".into());
                inner.options(&config_options("opus", "high"));
                inner.start_prompt(text_prompt("Fix the build"));
                inner.prompt_ended(result);
                inner.update(&json!({"sessionUpdate":"usage_update", "used":42, "size":1024}));
                inner.unseen = None;
            }
            lock(&hub.chats).insert(id.into(), chat);
        }
        let live = ["completed", "cancelled", "failed"].map(|id| hub.thread_status(id).unwrap());
        hub.shutdown();

        let reopened = open();
        for status in live {
            assert_eq!(status.status, status.chat);
            assert_eq!(status.parent.as_deref(), Some("parent"));
            assert_eq!(status.model.as_deref(), Some("opus"));
            assert_eq!(status.thinking.as_deref(), Some("high"));
            assert_eq!(status.usage.as_ref().unwrap().used, 42);
            assert_eq!(status.progress.turns, 1);
            assert_eq!(
                status.progress.completed_turns,
                usize::from(status.chat == "completed")
            );
            assert_eq!(reopened.thread_status(&status.chat).unwrap(), status);

            let record = reopened.threads.load(&status.chat).unwrap();
            let content = record.chat.clone();
            let mut restored = Inner::default();
            restored.seed(record);
            restored.emit(ChatEvent::Status {
                status: ChatStatus::Ready,
            });
            assert_eq!(restored.thread_status(&content), status);
        }
        assert!(lock(&reopened.chats).is_empty());
        assert!(reopened.thread_status("missing").is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn thread_status_counts_turns_not_steers_and_only_the_latest_tools() {
        let chat = provider_chat("chat-progress");
        let mut inner = lock(&chat.inner);
        inner.start_prompt(text_prompt("Check the build"));
        inner.state.entries.push(running_tool("old"));
        inner.prompt_ended(Ok(json!({"stopReason":"end_turn"})));
        inner.start_prompt(text_prompt("Fix it"));
        inner.update(&json!({
            "sessionUpdate":"tool_call", "toolCallId":"done", "title":"$ ls", "status":"completed"
        }));
        inner.push_prompt(&text_prompt("Also check tests"));
        inner.state.entries.push(running_tool("open"));
        inner.enqueue(text_prompt("Review changes"), false);
        let status = inner.thread_status(&chat.content);
        assert_eq!(status.status, "working");
        assert!(status.usage.is_none());
        assert_eq!(status.progress.turns, 2);
        assert_eq!(status.progress.completed_turns, 1);
        assert_eq!(status.progress.tools, 2);
        assert_eq!(status.progress.completed_tools, 1);
        assert_eq!(status.progress.queued, 1);

        inner.question(json!(1), &json!({"message":"What next?"}));
        let waiting = inner.thread_status(&chat.content);
        assert_eq!(waiting.status, "waiting");
        assert_eq!(waiting.progress.waiting_for.as_deref(), Some("question"));
        inner.prompt_ended(Ok(json!({"stopReason":"cancelled"})));
        let saved = inner.thread_to_save(&chat.content).unwrap();
        let status = saved.thread_status();
        assert_eq!(status.status, "cancelled");
        assert_eq!(status.progress.tools, 2);
        assert_eq!(status.progress.completed_tools, 1);
        assert_eq!(status.progress.turns, 2);
        assert_eq!(status.progress.completed_turns, 1);
        assert_eq!(status.progress.queued, 0);
        assert!(status.progress.waiting_for.is_none());
    }

    #[test]
    fn selected_model_changes_are_saved_without_changing_transcript_time() {
        let chat = thread_chat("chat-model");
        let mut inner = Inner::default();
        inner.seed(ThreadRecord::new(chat.clone(), None, 10, 20, Vec::new()));
        inner.options(&config_options("sonnet", "low"));
        let first = inner.thread_to_save(&chat).unwrap();
        assert_eq!(first.model.as_ref().unwrap().name, "Claude Sonnet 5");
        assert_eq!(first.updated_ms, 20);

        inner.options(&config_options("sonnet", "high"));
        let thinking = inner.thread_to_save(&chat).unwrap();
        assert_eq!(thinking.thinking.as_deref(), Some("high"));
        assert_eq!(thinking.updated_ms, 20);

        inner.options(&config_options("opus", "high"));
        let second = inner.thread_to_save(&chat).unwrap();
        assert_eq!(second.model.as_ref().unwrap().value, "opus");
        assert_eq!(second.updated_ms, 20);
        let mut resumed = Inner::default();
        resumed.seed(second);
        assert_eq!(resumed.model, inner.model);

        // The final usage can arrive after the turn's transcript has been saved.
        inner.update(&json!({"sessionUpdate":"usage_update", "used":0, "size":1024}));
        let latest = inner.thread_to_save(&chat).unwrap();
        assert_eq!(latest.updated_ms, 20);
        assert_eq!(latest.thread_status().usage.unwrap().size, 1024);

        inner.options(&config_options("unknown", "high"));
        assert_eq!(
            inner.thread_to_save(&chat).unwrap().model.unwrap().name,
            "unknown"
        );
    }

    #[test]
    fn a_seeded_chat_settles_what_a_crash_left_open_and_skips_the_sessions_replay() {
        let mut inner = Inner::default();
        inner.seed(ThreadRecord::new(
            thread_chat("chat-seed"),
            Some("Make it".into()),
            5,
            50,
            vec![
                ChatEntry::User {
                    text: "make".into(),
                    files: Vec::new(),
                    images: Vec::new(),
                    sent_ms: Some(5),
                    ended_ms: None,
                },
                running_tool("t1"),
            ],
        ));
        assert_eq!(inner.state.session.as_deref(), Some("s1"));
        assert_eq!(inner.state.title.as_deref(), Some("Make it"));
        assert!(matches!(
            inner.state.entries[0],
            ChatEntry::User {
                ended_ms: Some(50),
                ..
            }
        ));
        let tool = tool_entry(&inner, 1);
        assert_eq!(
            (tool.status, tool.ended_ms),
            (ChatToolStatus::Stopped, Some(50))
        );
        assert_eq!(inner.tools.get("t1"), Some(&1));

        let seeded = inner.state.entries.clone();
        inner.acp().pending.insert(1, Pending::LoadSession);
        inner.update(&json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "make" } }));
        inner.update(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "ok" } }));
        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "$ make", "status": "completed",
        }));
        inner.update(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "in_progress" }));
        assert_eq!(inner.state.entries, seeded, "the replay adds nothing");
        inner.update(&json!({ "sessionUpdate": "session_info_update", "title": "Made it" }));
        inner.update(&json!({ "sessionUpdate": "usage_update", "used": 10, "size": 100 }));
        assert_eq!(inner.state.title.as_deref(), Some("Made it"));
        assert!(inner.state.usage.is_some());

        // Once the session has loaded, what the harness reports is new.
        inner.acp().pending.clear();
        inner.update(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "next" } }));
        assert_eq!(inner.state.entries.len(), seeded.len() + 1);

        // A session resumed in its place shows its replay.
        inner.emit(ChatEvent::Reset {
            state: Box::default(),
        });
        inner.acp().pending.insert(2, Pending::LoadSession);
        inner.update(&json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "other" } }));
        assert_eq!(inner.state.entries.len(), 1);
    }

    #[test]
    fn a_chat_no_pane_holds_ends_at_once_and_saves_its_thread() {
        use compi_protocol::{PaneContent, PaneId, ServerGeneration, ServerId, TabId};
        use compi_protocol::{WorkspaceSession, WorkspaceTab};
        let folder = std::env::temp_dir().join(format!("compi-threads-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let hub = ChatHub {
            threads: Arc::new(ThreadStore::at(folder.clone())),
            ..ChatHub::default()
        };
        let chat = |id: &str| {
            let content = thread_chat(id);
            let mut inner = Inner {
                chat_id: content.id.clone(),
                state: ChatState {
                    session: content.session.clone(),
                    status: ChatStatus::Ready,
                    ..ChatState::default()
                },
                ..Inner::default()
            };
            inner.start_prompt(text_prompt("go"));
            let chat = Arc::new(Chat {
                content,
                instance: None,
                inner: Mutex::new(inner),
            });
            lock(&hub.chats).insert(id.to_owned(), chat.clone());
            chat
        };
        let held = chat("chat-held");
        let closed = chat("chat-closed");
        let workspace = WorkspaceSnapshot {
            server_id: ServerId::new("server"),
            server_generation: ServerGeneration::new("1"),
            revision: 1,
            initialized: true,
            sessions: vec![WorkspaceSession {
                id: compi_protocol::SessionId::new("session-1"),
                label: "Default".into(),
                tabs: vec![WorkspaceTab {
                    id: TabId::new("tab-1"),
                    label: "Chat".into(),
                    layout: LayoutNode::Content {
                        pane_id: PaneId::new("pane-1"),
                        content: PaneContent::Chat(thread_chat("chat-held")),
                    },
                    previous_layout: None,
                    merge: None,
                    group: None,
                    project: None,
                }],
                groups: Vec::new(),
            }],
            surfaces: Vec::new(),
            recovery_message: None,
        };
        hub.retain(&workspace);

        assert!(lock(&hub.chats).contains_key("chat-held"));
        let kept = lock(&held.inner);
        assert!(!kept.closed);
        assert!(kept.state.working(), "a held chat's turn goes on");
        drop(kept);

        assert!(!lock(&hub.chats).contains_key("chat-closed"));
        let ended = lock(&closed.inner);
        assert!(ended.closed);
        assert!(ended.agent.is_none());
        assert!(ended.status_shown().is_none(), "its status goes");
        assert!(matches!(
            ended.state.entries[0],
            ChatEntry::User {
                ended_ms: Some(_),
                ..
            }
        ));
        drop(ended);
        hub.threads.flush();
        let saved = hub
            .threads
            .load("chat-closed")
            .expect("its thread is saved");
        assert!(matches!(
            saved.entries[0],
            ChatEntry::User {
                ended_ms: Some(_),
                ..
            }
        ));
        assert_eq!(saved.chat.session.as_deref(), Some("s1"));
        assert_eq!(
            hub.thread_status("chat-closed").unwrap().status,
            "interrupted"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A workspace whose one tab holds a content pane for each chat of `ids`.
    fn holding(ids: &[&str]) -> WorkspaceSnapshot {
        use compi_protocol::{PaneContent, PaneId, ServerGeneration, ServerId, TabId};
        use compi_protocol::{WorkspaceSession, WorkspaceTab};
        let tabs = ids
            .iter()
            .enumerate()
            .map(|(index, id)| WorkspaceTab {
                id: TabId::new(format!("tab-{index}")),
                label: "Chat".into(),
                layout: LayoutNode::Content {
                    pane_id: PaneId::new(format!("pane-{index}")),
                    content: PaneContent::Chat(thread_chat(id)),
                },
                previous_layout: None,
                merge: None,
                group: None,
                project: None,
            })
            .collect();
        WorkspaceSnapshot {
            server_id: ServerId::new("server"),
            server_generation: ServerGeneration::new("1"),
            revision: 1,
            initialized: true,
            sessions: vec![WorkspaceSession {
                id: compi_protocol::SessionId::new("session-1"),
                label: "Default".into(),
                tabs,
                groups: Vec::new(),
            }],
            surfaces: Vec::new(),
            recovery_message: None,
        }
    }

    #[test]
    fn a_draft_is_no_thread_until_its_first_prompt_and_closing_it_leaves_nothing() {
        let folder =
            std::env::temp_dir().join(format!("compi-threads-draft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let hub = ChatHub {
            threads: Arc::new(ThreadStore::at(folder.clone())),
            ..ChatHub::default()
        };
        let draft = |id: &str| {
            let content = thread_chat(id);
            let inner = Inner {
                chat_id: content.id.clone(),
                state: ChatState {
                    session: content.session.clone(),
                    status: ChatStatus::Ready,
                    ..ChatState::default()
                },
                ..Inner::default()
            };
            let chat = Arc::new(Chat {
                content,
                instance: None,
                inner: Mutex::new(inner),
            });
            lock(&hub.chats).insert(id.to_owned(), chat.clone());
            chat
        };
        let sent = draft("chat-sent");
        let untouched = draft("chat-untouched");
        let workspace = holding(&["chat-sent", "chat-untouched"]);
        assert!(
            hub.threads(&workspace).is_empty(),
            "an open draft is not listed"
        );
        assert!(!lock(&untouched.inner).state.thread);

        // Closing an untouched draft ends its chat and saves nothing.
        hub.retain(&holding(&["chat-sent"]));
        hub.threads.flush();
        assert!(lock(&untouched.inner).closed);
        assert!(hub.threads.load("chat-untouched").is_none());
        assert!(hub.threads(&workspace).is_empty());

        // The first prompt makes the draft a thread, which whole states then say.
        lock(&sent.inner).start_prompt(text_prompt("go"));
        assert!(lock(&sent.inner).state.thread);
        hub.retain(&holding(&[]));
        hub.threads.flush();
        let listed = hub.threads(&holding(&[]));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].chat.id, "chat-sent");
        assert_eq!(listed[0].title.as_deref(), Some("Agent request"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_missing_worktree_keeps_its_saved_branch_project_and_export() {
        let folder = std::env::temp_dir().join(format!("compi-gone-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let hub = ChatHub {
            threads: Arc::new(ThreadStore::at(folder.join("threads"))),
            ..ChatHub::default()
        };
        let mut chat = thread_chat("chat-gone");
        chat.folder = folder.join("gone").display().to_string();
        chat.worktree = Some(ChatWorktree {
            repo: folder.join("repo").display().to_string(),
            branch: "compi/old-branch".into(),
        });
        hub.threads.save(ThreadRecord::new(
            chat.clone(),
            None,
            1,
            2,
            vec![ChatEntry::Agent {
                text: "saved reply".into(),
            }],
        ));
        hub.threads.flush();
        let threads = hub.threads(&holding(&[]));
        assert_eq!(threads[0].chat, chat);
        let checkout = threads[0].checkout.as_ref().unwrap();
        assert!(checkout.missing && checkout.linked);
        assert_eq!(checkout.project.root, chat.project_folder());
        assert_eq!(checkout.branch.as_deref(), Some("compi/old-branch"));
        assert!(
            hub.export_thread(&chat.id)
                .unwrap()
                .markdown
                .contains("saved reply")
        );
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn the_agent_keeps_its_files_on_the_side_its_program_runs() {
        let started = |windows| {
            Some(launch::Started {
                windows,
                folder: String::new(),
            })
        };
        let wsl = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        // A chat in a Windows folder running the Linux program, before and after its
        // launch says so; a WSL chat likewise.
        for started in [None, started(false)] {
            let inner = Inner {
                distribution: Some("Ubuntu".into()),
                started,
                ..Inner::default()
            };
            assert_eq!(inner.agent_environment(), wsl);
        }
        // The Windows program, in a WSL chat or a Windows folder.
        let inner = Inner {
            distribution: Some("Ubuntu".into()),
            started: started(true),
            ..Inner::default()
        };
        assert_eq!(inner.agent_environment(), ContentEnvironment::Host);
        // No distribution: the program runs where the daemon does.
        let inner = Inner {
            started: started(false),
            ..Inner::default()
        };
        assert_eq!(inner.agent_environment(), ContentEnvironment::Host);
    }
}
