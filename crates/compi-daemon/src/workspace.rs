use crate::workspace_store::{PendingRemoval, RemovalTarget, StoredWorkspace, WorkspaceStore};
use compi_protocol::review::ReviewContent;
use compi_protocol::{
    ContentEnvironment, ErrorCode, LaunchRequest, LayoutNode, MAX_MUTATION_RECEIPTS, MAX_TAB_PANES,
    MergedTab, MutationId, MutationReceipt, MutationRequest, PaneContent, PaneId, PaneReplacement,
    PaneSide, PaneView, PlannedLayoutNode, ProcessLifetimeId, Project, ServerGeneration, SessionId,
    SplitAxis, SurfaceId, SurfaceInfo, SurfaceStatus, TabGroup, TabGroupId, TabId, TabMerge,
    TabPlacement, WorkspaceMutation, WorkspaceSession, WorkspaceSnapshot, WorkspaceTab,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ACTOR_QUEUE: usize = 64;
const EFFECT_QUEUE: usize = 64;
const SUBSCRIBER_QUEUE: usize = 64;
/// How long a failed save waits before the workspace is saved again.
const SAVE_RETRY: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct WorkspaceActor {
    sender: SyncSender<ActorCommand>,
    generation: ServerGeneration,
}

#[derive(Debug, Clone)]
pub enum WorkspaceEffect {
    Launch(Box<SurfaceInfo>, Option<Box<compi_protocol::LaunchContext>>),
    /// One transaction's effects occupy one bounded queue slot. The worker
    /// processes them in order while the actor remains available for feedback.
    Batch(Vec<WorkspaceEffect>),
    End {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
    },
}

#[derive(Debug, Clone)]
pub enum RuntimeObservation {
    Running {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        working_directory: Option<compi_protocol::WorkingDirectory>,
        distribution: Option<String>,
    },
    Resized {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        cols: i16,
        rows: i16,
    },
    Exited {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        exit_code: u32,
    },
    Failed {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        error: String,
    },
    EndFailed {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        error: String,
    },
    /// The shell reported a new current directory (OSC 7).
    Directory {
        surface_id: SurfaceId,
        process_lifetime_id: ProcessLifetimeId,
        directory: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceEvent {
    Revision(u64),
}

#[derive(Debug, Clone)]
pub struct ActorError {
    pub code: ErrorCode,
    pub message: String,
    pub current_revision: Option<u64>,
}

impl ActorError {
    fn new(code: ErrorCode, message: impl Into<String>, revision: Option<u64>) -> Self {
        Self {
            code,
            message: message.into(),
            current_revision: revision,
        }
    }
}

impl fmt::Display for ActorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ActorError {}

enum ActorCommand {
    Snapshot(SyncSender<WorkspaceSnapshot>),
    ConditionalStop(
        compi_protocol::LifecycleConsent,
        Arc<AtomicBool>,
        SyncSender<std::result::Result<(), ActorError>>,
    ),
    Mutate(
        Box<MutationRequest>,
        SyncSender<std::result::Result<MutationReceipt, ActorError>>,
    ),
    Outcome(
        MutationId,
        SyncSender<std::result::Result<Option<MutationReceipt>, ActorError>>,
    ),
    Observe(RuntimeObservation),
    Subscribe(SyncSender<WorkspaceEvent>),
}

struct PersistJob {
    candidate: StoredWorkspace,
}

struct PersistResult {
    result: crate::Result<()>,
}

struct PendingCommit {
    candidate: StoredWorkspace,
    receipt: Option<MutationReceipt>,
    effects: Vec<WorkspaceEffect>,
    prelaunched: Vec<(SurfaceId, ProcessLifetimeId)>,
    reply: Option<SyncSender<std::result::Result<MutationReceipt, ActorError>>>,
}

/// A tab whose project is to be found: the project it has, and the folders its panes show
/// now, in reading order, each in its environment.
struct ProjectRequest {
    tab: TabId,
    current: Option<Project>,
    folders: Vec<(ContentEnvironment, String)>,
}

/// What finding a tab's project concluded.
enum ProjectFound {
    /// The tab's project is a Git repository, so it keeps it.
    Settled(TabId),
    /// The tab's project becomes `project`, unless it changed from `replaces` meanwhile.
    Assign {
        tab: TabId,
        replaces: Option<Project>,
        project: Project,
    },
}

/// Why the workspace refuses client changes.
enum ReadOnly {
    /// The last save failed. The workspace is saved again at `retry_at`, and the first
    /// save that succeeds ends this.
    SaveFailed { message: String, retry_at: Instant },
    /// A worker stopped; nothing is saved again in this run.
    Stopped(&'static str),
}

impl ReadOnly {
    fn message(&self) -> &str {
        match self {
            Self::SaveFailed { message, .. } => message,
            Self::Stopped(message) => message,
        }
    }
}

struct ActorState {
    workspace: StoredWorkspace,
    generation: ServerGeneration,
    effect_sender: SyncSender<WorkspaceEffect>,
    subscribers: Vec<SyncSender<WorkspaceEvent>>,
    queued: VecDeque<ActorCommand>,
    pending: Option<PendingCommit>,
    deferred_effect: Option<WorkspaceEffect>,
    read_only: Option<ReadOnly>,
    next_ordinal: u64,
    stopping: bool,
    /// The folders each tab's project was last asked for in this run, so a tab is looked
    /// up again only when they change.
    projects_asked: HashMap<TabId, Vec<(ContentEnvironment, String)>>,
    /// Tabs whose project is a Git repository: theirs for good.
    projects_settled: HashSet<TabId>,
    project_requests: mpsc::Sender<ProjectRequest>,
}

impl WorkspaceActor {
    pub fn memory() -> (Self, Receiver<WorkspaceEffect>) {
        let (store, workspace) = WorkspaceStore::memory();
        Self::start(store, workspace)
    }

    pub fn persistent(instance: Option<&str>) -> crate::Result<(Self, Receiver<WorkspaceEffect>)> {
        let (store, workspace) = WorkspaceStore::open(instance)?;
        Ok(Self::start(store, workspace))
    }

    fn start(
        store: WorkspaceStore,
        workspace: StoredWorkspace,
    ) -> (Self, Receiver<WorkspaceEffect>) {
        let generation = ServerGeneration::new(new_id("generation", 0));
        let (sender, receiver) = mpsc::sync_channel(ACTOR_QUEUE);
        let (effect_sender, effect_receiver) = mpsc::sync_channel(EFFECT_QUEUE);
        let actor = Self {
            sender,
            generation: generation.clone(),
        };
        thread::spawn(move || run_actor(receiver, store, workspace, generation, effect_sender));
        (actor, effect_receiver)
    }

    pub fn generation(&self) -> &ServerGeneration {
        &self.generation
    }

    pub fn snapshot(&self) -> std::result::Result<WorkspaceSnapshot, ActorError> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .try_send(ActorCommand::Snapshot(reply))
            .map_err(queue_error)?;
        receive.recv().map_err(disconnected)
    }

    pub fn mutate(
        &self,
        mutation: MutationRequest,
    ) -> std::result::Result<MutationReceipt, ActorError> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .try_send(ActorCommand::Mutate(Box::new(mutation), reply))
            .map_err(queue_error)?;
        receive.recv().map_err(disconnected)?
    }

    pub fn conditional_stop(
        &self,
        consent: compi_protocol::LifecycleConsent,
        stopping: Arc<AtomicBool>,
    ) -> std::result::Result<(), ActorError> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .try_send(ActorCommand::ConditionalStop(consent, stopping, reply))
            .map_err(queue_error)?;
        receive.recv().map_err(disconnected)?
    }

    pub fn outcome(
        &self,
        mutation_id: MutationId,
    ) -> std::result::Result<Option<MutationReceipt>, ActorError> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .try_send(ActorCommand::Outcome(mutation_id, reply))
            .map_err(queue_error)?;
        receive.recv().map_err(disconnected)?
    }

    pub fn observe(&self, observation: RuntimeObservation) {
        let _ = self.sender.send(ActorCommand::Observe(observation));
    }

    pub fn subscribe(&self) -> Receiver<WorkspaceEvent> {
        let (sender, receiver) = mpsc::sync_channel(SUBSCRIBER_QUEUE);
        let _ = self.sender.send(ActorCommand::Subscribe(sender));
        receiver
    }
}

fn run_actor(
    receiver: Receiver<ActorCommand>,
    store: WorkspaceStore,
    workspace: StoredWorkspace,
    generation: ServerGeneration,
    effect_sender: SyncSender<WorkspaceEffect>,
) {
    let (persist_sender, persist_receiver) = mpsc::sync_channel::<PersistJob>(1);
    let (completion_sender, completion_receiver) = mpsc::sync_channel::<PersistResult>(1);
    let persistence = store.clone();
    thread::spawn(move || {
        while let Ok(job) = persist_receiver.recv() {
            let result = persistence.commit(&job.candidate);
            if completion_sender.send(PersistResult { result }).is_err() {
                return;
            }
        }
    });
    // Finding a folder's Git top level reads the filesystem, which can be slow (a WSL share,
    // a network drive), so it runs off the actor, which applies what it finds.
    let (project_requests, requested) = mpsc::channel::<ProjectRequest>();
    let (found_sender, found_projects) = mpsc::channel::<Vec<ProjectFound>>();
    thread::spawn(move || find_projects(requested, found_sender));

    let mut state = ActorState {
        workspace,
        generation,
        effect_sender,
        subscribers: Vec::new(),
        queued: VecDeque::new(),
        pending: None,
        deferred_effect: None,
        read_only: None,
        next_ordinal: 1,
        stopping: false,
        projects_asked: HashMap::new(),
        projects_settled: HashSet::new(),
        project_requests,
    };
    // Tabs saved without a project, or outside Git, look for one where their panes are.
    ask_projects(&mut state);

    loop {
        flush_deferred_effect(&mut state);
        match completion_receiver.try_recv() {
            Ok(completion) => finish_commit(&mut state, completion),
            Err(TryRecvError::Disconnected) => {
                state.read_only = Some(ReadOnly::Stopped("workspace persistence worker stopped"))
            }
            Err(TryRecvError::Empty) => {}
        }
        if state.pending.is_none() {
            retry_save(&mut state, &persist_sender);
        }
        if state.pending.is_none() {
            while let Some(command) = state.queued.pop_front() {
                if process_command(&mut state, command, &persist_sender) {
                    return;
                }
                if state.pending.is_some() {
                    break;
                }
            }
            if state.pending.is_none()
                && let Ok(found) = found_projects.try_recv()
            {
                assign_projects(&mut state, found, &persist_sender);
            }
        }

        match receiver.recv_timeout(Duration::from_millis(5)) {
            Ok(command) if state.pending.is_some() && is_commit_command(&command) => {
                hold(&mut state.queued, command, state.workspace.revision);
            }
            Ok(command) => {
                if process_command(&mut state, command, &persist_sender) {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn is_commit_command(command: &ActorCommand) -> bool {
    matches!(
        command,
        ActorCommand::Mutate(..) | ActorCommand::Observe(_) | ActorCommand::ConditionalStop(..)
    )
}

/// Holds `command`, which changes the workspace, until the pending commit finishes. A full
/// queue refuses a client's request as Busy, but a runtime observation is always held:
/// dropping one (an Exited) would leave a dead pane Running and its removal awaiting
/// cleanup for good. A newer size of a shell replaces one already held, so a burst of
/// resizes holds one.
fn hold(queued: &mut VecDeque<ActorCommand>, command: ActorCommand, revision: u64) {
    match command {
        ActorCommand::Observe(observation) => {
            let held = queued.iter_mut().find_map(|held| match held {
                ActorCommand::Observe(held) if supersedes(&observation, held) => Some(held),
                _ => None,
            });
            match held {
                Some(held) => *held = observation,
                None => queued.push_back(ActorCommand::Observe(observation)),
            }
        }
        command if queued.len() >= ACTOR_QUEUE => reject_busy(command, revision),
        command => queued.push_back(command),
    }
}

/// Whether `newer` makes `older` pointless: a later size of the same shell.
fn supersedes(newer: &RuntimeObservation, older: &RuntimeObservation) -> bool {
    matches!(
        (newer, older),
        (
            RuntimeObservation::Resized {
                surface_id,
                process_lifetime_id,
                ..
            },
            RuntimeObservation::Resized {
                surface_id: older_surface,
                process_lifetime_id: older_lifetime,
                ..
            },
        ) if surface_id == older_surface && process_lifetime_id == older_lifetime
    )
}

fn reject_busy(command: ActorCommand, revision: u64) {
    let error = ActorError::new(
        ErrorCode::Busy,
        "workspace mutation queue is full",
        Some(revision),
    );
    match command {
        ActorCommand::Mutate(_, reply) => {
            let _ = reply.send(Err(error));
        }
        ActorCommand::ConditionalStop(_, _, reply) => {
            let _ = reply.send(Err(error));
        }
        _ => {}
    }
}

fn process_command(
    state: &mut ActorState,
    command: ActorCommand,
    persist_sender: &SyncSender<PersistJob>,
) -> bool {
    match command {
        ActorCommand::ConditionalStop(consent, stopping, reply) => {
            let snapshot = state.workspace.snapshot(state.generation.clone());
            let result = if consent.server_id != snapshot.server_id
                || consent.server_generation != snapshot.server_generation
            {
                Err(ActorError::new(
                    ErrorCode::StaleGeneration,
                    "daemon generation changed; review live work again",
                    Some(snapshot.revision),
                ))
            } else if consent.workspace_revision != snapshot.revision
                || consent.live_surfaces != compi_protocol::live_surface_inventory(&snapshot)
            {
                Err(ActorError::new(
                    ErrorCode::RevisionConflict,
                    "live work changed; review shutdown consent again",
                    Some(snapshot.revision),
                ))
            } else if state.deferred_effect.is_some() {
                Err(ActorError::new(
                    ErrorCode::Busy,
                    "workspace runtime effects are awaiting dispatch",
                    Some(snapshot.revision),
                ))
            } else if state.stopping {
                Err(ActorError::new(
                    ErrorCode::Busy,
                    "daemon is already stopping",
                    Some(snapshot.revision),
                ))
            } else {
                // Serialized with all mutations and pending commits. No later command
                // can create work after the inventory has been accepted.
                state.stopping = true;
                stopping.store(true, Ordering::Release);
                Ok(())
            };
            let _ = reply.send(result);
        }
        ActorCommand::Snapshot(reply) => {
            let _ = reply.send(state.workspace.snapshot(state.generation.clone()));
        }
        ActorCommand::Outcome(mutation_id, reply) => {
            let receipt = state
                .workspace
                .receipts
                .iter()
                .find(|receipt| receipt.mutation_id == mutation_id)
                .cloned();
            let _ = reply.send(Ok(receipt));
        }
        ActorCommand::Subscribe(subscriber) => state.subscribers.push(subscriber),
        ActorCommand::Mutate(request, reply) => {
            let request = *request;
            if state.stopping {
                let _ = reply.send(Err(ActorError::new(
                    ErrorCode::Busy,
                    "daemon is stopping",
                    Some(state.workspace.revision),
                )));
                return false;
            }
            if let Some(read_only) = state.read_only.as_ref() {
                let _ = reply.send(Err(ActorError::new(
                    ErrorCode::PersistenceUnavailable,
                    read_only.message().to_owned(),
                    Some(state.workspace.revision),
                )));
                return false;
            }
            let fingerprint = match fingerprint(&request) {
                Ok(fingerprint) => fingerprint,
                Err(error) => {
                    let _ = reply.send(Err(ActorError::new(
                        ErrorCode::InvalidRequest,
                        format!("could not fingerprint mutation: {error}"),
                        Some(state.workspace.revision),
                    )));
                    return false;
                }
            };
            if let Some(receipt) = state
                .workspace
                .receipts
                .iter()
                .find(|receipt| receipt.mutation_id == request.mutation_id)
            {
                let result = if receipt.fingerprint == fingerprint {
                    Ok(receipt.clone())
                } else {
                    Err(ActorError::new(
                        ErrorCode::MutationIdReused,
                        "mutation ID was already used for different content",
                        Some(state.workspace.revision),
                    ))
                };
                let _ = reply.send(result);
                return false;
            }
            if state.deferred_effect.is_some() {
                let _ = reply.send(Err(ActorError::new(
                    ErrorCode::Busy,
                    "workspace runtime effects are awaiting dispatch",
                    Some(state.workspace.revision),
                )));
                return false;
            }
            let next_ordinal = state.next_ordinal;
            match prepare_mutation(state, &request, fingerprint) {
                Ok(mut pending) => {
                    pending.reply = Some(reply);
                    let mut launches = Vec::new();
                    for effect in std::mem::take(&mut pending.effects) {
                        let WorkspaceEffect::Launch(info, _) = &effect else {
                            pending.effects.push(effect);
                            continue;
                        };
                        pending
                            .prelaunched
                            .push((info.id.clone(), info.process_lifetime_id.clone()));
                        launches.push(effect);
                    }
                    if let Some(effect) = effect_batch(launches)
                        && let Err(error) = state.effect_sender.try_send(effect)
                    {
                        // An atomic queue handoff failed; none of these launches can run.
                        state.next_ordinal = next_ordinal;
                        pending.prelaunched.clear();
                        let (code, message) = match error {
                            TrySendError::Full(_) => {
                                (ErrorCode::Busy, "workspace runtime effect queue is full")
                            }
                            TrySendError::Disconnected(_) => {
                                state.read_only = Some(ReadOnly::Stopped(
                                    "workspace runtime effect worker stopped",
                                ));
                                (
                                    ErrorCode::PersistenceUnavailable,
                                    "workspace runtime effect worker stopped",
                                )
                            }
                        };
                        let _ = pending.reply.take().unwrap().send(Err(ActorError::new(
                            code,
                            message,
                            Some(state.workspace.revision),
                        )));
                    } else if persist_sender
                        .send(PersistJob {
                            candidate: pending.candidate.clone(),
                        })
                        .is_err()
                    {
                        let cleanup = pending
                            .prelaunched
                            .into_iter()
                            .map(|(surface_id, process_lifetime_id)| WorkspaceEffect::End {
                                surface_id,
                                process_lifetime_id,
                            })
                            .collect();
                        defer_effects(state, cleanup);
                        let _ = pending.reply.take().unwrap().send(Err(ActorError::new(
                            ErrorCode::PersistenceUnavailable,
                            "workspace persistence worker stopped",
                            Some(state.workspace.revision),
                        )));
                        state.read_only =
                            Some(ReadOnly::Stopped("workspace persistence worker stopped"));
                    } else {
                        state.pending = Some(pending);
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            }
        }
        ActorCommand::Observe(observation) => {
            if let Some(candidate) = apply_observation(&state.workspace, observation) {
                commit_observed(state, candidate, persist_sender);
            }
        }
    }
    false
}

/// Saves `candidate`, a change the daemon observed rather than one a client asked for.
/// While the workspace is read-only it is not saved but still made current: it is what
/// happened, and the save that ends read-only mode saves it too.
fn commit_observed(
    state: &mut ActorState,
    candidate: StoredWorkspace,
    persist_sender: &SyncSender<PersistJob>,
) {
    if state.read_only.is_some() {
        adopt(state, candidate);
    } else {
        send_commit(state, candidate, persist_sender);
    }
}

/// Hands `candidate`, which has no client waiting on it, to the persistence worker.
fn send_commit(
    state: &mut ActorState,
    candidate: StoredWorkspace,
    persist_sender: &SyncSender<PersistJob>,
) {
    let pending = PendingCommit {
        candidate,
        receipt: None,
        effects: Vec::new(),
        prelaunched: Vec::new(),
        reply: None,
    };
    if persist_sender
        .send(PersistJob {
            candidate: pending.candidate.clone(),
        })
        .is_ok()
    {
        state.pending = Some(pending);
    } else {
        state.read_only = Some(ReadOnly::Stopped("workspace persistence worker stopped"));
    }
}

/// Saves the workspace again once a failed save's retry is due, so persistence that
/// recovers (a full disk freed, a locked file released) ends read-only mode.
fn retry_save(state: &mut ActorState, persist_sender: &SyncSender<PersistJob>) {
    if let Some(ReadOnly::SaveFailed { retry_at, .. }) = &state.read_only
        && Instant::now() >= *retry_at
    {
        let candidate = state.workspace.clone();
        send_commit(state, candidate, persist_sender);
    }
}

/// Asks for the project of every tab not settled in a Git repository whose folders are
/// known and changed since it was last asked.
fn ask_projects(state: &mut ActorState) {
    for tab in state
        .workspace
        .sessions
        .iter()
        .flat_map(|session| &session.tabs)
    {
        if state.projects_settled.contains(&tab.id)
            || state.workspace.chosen_projects.contains(&tab.id)
        {
            continue;
        }
        let folders = tab_folders(&state.workspace, tab);
        if folders.is_empty() || state.projects_asked.get(&tab.id) == Some(&folders) {
            continue;
        }
        state.projects_asked.insert(tab.id.clone(), folders.clone());
        let _ = state.project_requests.send(ProjectRequest {
            tab: tab.id.clone(),
            current: tab.project.clone(),
            folders,
        });
    }
}

/// Applies what was found: settled tabs are not asked again, and a tab whose project is
/// unchanged since it was asked takes the one found.
fn assign_projects(
    state: &mut ActorState,
    found: Vec<ProjectFound>,
    persist_sender: &SyncSender<PersistJob>,
) {
    let mut candidate = state.workspace.clone();
    let mut changed = false;
    for found in found {
        match found {
            ProjectFound::Settled(tab_id) => {
                state.projects_settled.insert(tab_id);
            }
            ProjectFound::Assign {
                tab,
                replaces,
                project,
            } => {
                if !candidate.chosen_projects.contains(&tab)
                    && let Some(tab) = find_tab_mut(&mut candidate.sessions, &tab)
                    && tab.project == replaces
                {
                    tab.project = Some(project);
                    changed = true;
                }
            }
        }
    }
    if changed {
        candidate.revision = candidate.revision.saturating_add(1);
        commit_observed(state, candidate, persist_sender);
    }
}

/// Finds the project of each tab asked for, batching the requests that queued meanwhile.
fn find_projects(requests: Receiver<ProjectRequest>, found: mpsc::Sender<Vec<ProjectFound>>) {
    while let Ok(first) = requests.recv() {
        let batch: Vec<_> = std::iter::once(first)
            .chain(requests.try_iter())
            .filter_map(find_project)
            .collect();
        if !batch.is_empty() && found.send(batch).is_err() {
            return;
        }
    }
}

/// A tab keeps a Git repository once it has one, named as it is named now. Until then it
/// takes the first repository one of its folders is in, so a shell started in a home
/// folder joins the repository it enters. A tab without a project, its panes outside
/// Git, takes its first folder.
fn find_project(request: ProjectRequest) -> Option<ProjectFound> {
    let ProjectRequest {
        tab,
        current,
        folders,
    } = request;
    let assign = |project: Project, replaces: Option<Project>| {
        (replaces.as_ref() != Some(&project)).then_some(ProjectFound::Assign {
            tab: tab.clone(),
            replaces,
            project,
        })
    };
    if let Some(project) = &current {
        // A folder no longer reachable keeps its tab until it is again.
        let found = crate::project::project_of(&project.environment, &project.root)?;
        if found.in_git {
            return assign(found.project, current).or(Some(ProjectFound::Settled(tab.clone())));
        }
    }
    let mut first = None;
    for (environment, folder) in &folders {
        let Some(found) = crate::project::project_of(environment, folder) else {
            continue;
        };
        if found.in_git {
            return assign(found.project, current);
        }
        first.get_or_insert(found.project);
    }
    match current {
        None => assign(first?, None),
        Some(_) => None,
    }
}

fn finish_commit(state: &mut ActorState, completion: PersistResult) {
    let Some(pending) = state.pending.take() else {
        return;
    };
    match completion.result {
        Ok(()) => {
            if matches!(state.read_only, Some(ReadOnly::SaveFailed { .. })) {
                state.read_only = None;
            }
            adopt(state, pending.candidate);
            defer_effects(state, pending.effects);
            if let (Some(reply), Some(receipt)) = (pending.reply, pending.receipt) {
                let _ = reply.send(Ok(receipt));
            }
        }
        Err(error) => {
            let cleanup = pending
                .prelaunched
                .into_iter()
                .map(|(surface_id, process_lifetime_id)| WorkspaceEffect::End {
                    surface_id,
                    process_lifetime_id,
                })
                .collect();
            defer_effects(state, cleanup);
            let message = format!("workspace persistence is unavailable: {error}");
            if !matches!(state.read_only, Some(ReadOnly::Stopped(_))) {
                state.read_only = Some(ReadOnly::SaveFailed {
                    message: message.clone(),
                    retry_at: Instant::now() + SAVE_RETRY,
                });
            }
            match pending.reply {
                Some(reply) => {
                    let _ = reply.send(Err(ActorError::new(
                        ErrorCode::PersistenceUnavailable,
                        message,
                        Some(state.workspace.revision),
                    )));
                }
                // What the daemon observed happened all the same; the retry saves it.
                None if pending.candidate != state.workspace => adopt(state, pending.candidate),
                None => {}
            }
        }
    }
}

/// Makes `workspace` the current one and tells subscribers its revision.
fn adopt(state: &mut ActorState, workspace: StoredWorkspace) {
    state.workspace = workspace;
    ask_projects(state);
    let revision = state.workspace.revision;
    state.subscribers.retain(|subscriber| {
        subscriber
            .try_send(WorkspaceEvent::Revision(revision))
            .is_ok()
    });
}

fn effect_batch(mut effects: Vec<WorkspaceEffect>) -> Option<WorkspaceEffect> {
    match effects.len() {
        0 => None,
        1 => effects.pop(),
        _ => Some(WorkspaceEffect::Batch(effects)),
    }
}

fn defer_effects(state: &mut ActorState, effects: Vec<WorkspaceEffect>) {
    let Some(effect) = effect_batch(effects) else {
        return;
    };
    match state.effect_sender.try_send(effect) {
        Ok(()) => {}
        Err(TrySendError::Full(effect)) => {
            debug_assert!(state.deferred_effect.is_none());
            state.deferred_effect = Some(effect);
        }
        Err(TrySendError::Disconnected(_)) => {
            state.read_only = Some(ReadOnly::Stopped("workspace runtime effect worker stopped"));
        }
    }
}

fn flush_deferred_effect(state: &mut ActorState) {
    let Some(effect) = state.deferred_effect.take() else {
        return;
    };
    match state.effect_sender.try_send(effect) {
        Ok(()) => {}
        Err(TrySendError::Full(effect)) => state.deferred_effect = Some(effect),
        Err(TrySendError::Disconnected(_)) => {
            state.read_only = Some(ReadOnly::Stopped("workspace runtime effect worker stopped"));
        }
    }
}

fn prepare_mutation(
    state: &mut ActorState,
    request: &MutationRequest,
    fingerprint: String,
) -> std::result::Result<PendingCommit, ActorError> {
    if request.server_id != state.workspace.server_id {
        return Err(ActorError::new(
            ErrorCode::InvalidRequest,
            "mutation targets a different server workspace",
            Some(state.workspace.revision),
        ));
    }
    if request.expected_generation != state.generation {
        return Err(ActorError::new(
            ErrorCode::StaleGeneration,
            "mutation targets an obsolete server generation",
            Some(state.workspace.revision),
        ));
    }
    if request.expected_revision != state.workspace.revision {
        return Err(ActorError::new(
            ErrorCode::RevisionConflict,
            format!(
                "workspace revision {} is stale; current revision is {}",
                request.expected_revision, state.workspace.revision
            ),
            Some(state.workspace.revision),
        ));
    }
    if !state.workspace.pending_removals.is_empty()
        && !matches!(request.operation, WorkspaceMutation::EndSurface { .. })
    {
        return Err(ActorError::new(
            ErrorCode::Busy,
            "a workspace removal is awaiting process cleanup",
            Some(state.workspace.revision),
        ));
    }

    let mut candidate = state.workspace.clone();
    let mut affected_sessions = Vec::new();
    let mut affected_tabs = Vec::new();
    let mut affected_panes = Vec::new();
    let mut affected_surfaces = Vec::new();
    let mut effects = Vec::new();
    let mut next_ordinal = state.next_ordinal;
    if let Some(context) = &request.launch {
        validate_launch_context(context).map_err(|message| {
            ActorError::new(
                ErrorCode::InvalidRequest,
                message,
                Some(state.workspace.revision),
            )
        })?;
        if !request.operation.launches() {
            return Err(ActorError::new(
                ErrorCode::InvalidRequest,
                "launch context requires a launch operation",
                Some(state.workspace.revision),
            ));
        }
    }
    let operation_state = apply_mutation(
        &mut candidate,
        &request.operation,
        &mut next_ordinal,
        &mut affected_sessions,
        &mut affected_tabs,
        &mut affected_panes,
        &mut affected_surfaces,
        &mut effects,
    )?;
    for session in &mut candidate.sessions {
        settle_groups(session);
    }
    for effect in &mut effects {
        if let WorkspaceEffect::Launch(info, context) = effect {
            *context = request.launch.clone();
            if let Some(context) = context {
                // A restarted shell keeps its kind; only new shells follow the current setting.
                if let Some(previous) = &info.launch.profile {
                    context.profile.windows_shell = previous.windows_shell;
                }
                // An automatic shell is settled here, so the surface says which it runs.
                if cfg!(windows) {
                    context.profile.windows_shell = context.profile.windows_shell.for_directory(
                        info.launch
                            .working_directory
                            .as_deref()
                            .or(context.profile.working_directory.as_deref()),
                    );
                }
                info.launch.profile = Some(Box::new(context.profile.clone()));
            }
            if let Some(surface) = candidate
                .surfaces
                .iter_mut()
                .find(|surface| surface.id == info.id)
            {
                surface.launch = info.launch.clone();
            }
        }
    }
    candidate.revision = candidate.revision.saturating_add(1);
    let receipt = MutationReceipt {
        mutation_id: request.mutation_id.clone(),
        fingerprint,
        revision: candidate.revision,
        affected_sessions,
        affected_tabs,
        affected_panes,
        affected_surfaces,
        operation_state,
    };
    candidate.receipts.push(receipt.clone());
    if candidate.receipts.len() > MAX_MUTATION_RECEIPTS {
        let remove = candidate.receipts.len() - MAX_MUTATION_RECEIPTS;
        candidate.receipts.drain(..remove);
    }
    crate::workspace_store::validate(&candidate).map_err(|error| {
        ActorError::new(
            ErrorCode::InvalidRequest,
            format!("invalid workspace mutation: {error}"),
            Some(state.workspace.revision),
        )
    })?;
    state.next_ordinal = next_ordinal;
    Ok(PendingCommit {
        candidate,
        receipt: Some(receipt),
        effects,
        prelaunched: Vec::new(),
        reply: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_mutation(
    workspace: &mut StoredWorkspace,
    operation: &WorkspaceMutation,
    ordinal: &mut u64,
    affected_sessions: &mut Vec<SessionId>,
    affected_tabs: &mut Vec<TabId>,
    affected_panes: &mut Vec<PaneId>,
    affected_surfaces: &mut Vec<SurfaceId>,
    effects: &mut Vec<WorkspaceEffect>,
) -> std::result::Result<String, ActorError> {
    let invalid = |message: String| {
        ActorError::new(ErrorCode::InvalidRequest, message, Some(workspace.revision))
    };
    match operation {
        WorkspaceMutation::Initialize {
            cols,
            rows,
            working_directory,
        } => {
            if workspace.initialized {
                return Err(invalid("workspace is already initialized".into()));
            }
            dimensions(*cols, *rows).map_err(invalid)?;
            let session_id = SessionId::new(allocate("session", ordinal));
            let tab_id = TabId::new(allocate("tab", ordinal));
            let pane_id = PaneId::new(allocate("pane", ordinal));
            let surface = new_surface(*cols, *rows, working_directory.clone(), ordinal);
            workspace.sessions.push(WorkspaceSession {
                id: session_id.clone(),
                label: "Default".into(),
                tabs: vec![WorkspaceTab {
                    id: tab_id.clone(),
                    label: String::new(),
                    layout: LayoutNode::terminal(pane_id.clone(), surface.id.clone()),
                    previous_layout: None,
                    merge: None,
                    group: None,
                    project: None,
                }],
                groups: Vec::new(),
            });
            workspace.initialized = true;
            affected_sessions.push(session_id);
            affected_tabs.push(tab_id);
            affected_panes.push(pane_id);
            affected_surfaces.push(surface.id.clone());
            effects.push(WorkspaceEffect::Launch(Box::new(surface.clone()), None));
            workspace.surfaces.push(surface);
            Ok("starting".into())
        }
        WorkspaceMutation::CreateSession { label } => {
            validate_label(label, true).map_err(invalid)?;
            let id = SessionId::new(allocate("session", ordinal));
            workspace.sessions.push(WorkspaceSession {
                id: id.clone(),
                label: label.clone(),
                tabs: Vec::new(),
                groups: Vec::new(),
            });
            workspace.initialized = true;
            affected_sessions.push(id);
            Ok("committed".into())
        }
        WorkspaceMutation::RenameSession { session_id, label } => {
            validate_label(label, true).map_err(invalid)?;
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| &session.id == session_id)
                .ok_or_else(|| invalid(format!("session {session_id} was not found")))?;
            session.label = label.clone();
            affected_sessions.push(session_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::CreateTab {
            session_id,
            label,
            cols,
            rows,
            working_directory,
        } => {
            validate_label(label, false).map_err(invalid)?;
            dimensions(*cols, *rows).map_err(invalid)?;
            let tab_id = TabId::new(allocate("tab", ordinal));
            let pane_id = PaneId::new(allocate("pane", ordinal));
            let surface = new_surface(*cols, *rows, working_directory.clone(), ordinal);
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| &session.id == session_id)
                .ok_or_else(|| invalid(format!("session {session_id} was not found")))?;
            session.tabs.push(WorkspaceTab {
                id: tab_id.clone(),
                label: label.clone(),
                layout: LayoutNode::terminal(pane_id.clone(), surface.id.clone()),
                previous_layout: None,
                merge: None,
                group: None,
                project: None,
            });
            affected_sessions.push(session_id.clone());
            affected_tabs.push(tab_id);
            affected_panes.push(pane_id);
            affected_surfaces.push(surface.id.clone());
            effects.push(WorkspaceEffect::Launch(Box::new(surface.clone()), None));
            workspace.surfaces.push(surface);
            Ok("starting".into())
        }
        WorkspaceMutation::CreateContentTab {
            session_id,
            label,
            content,
        } => {
            validate_label(label, false).map_err(invalid)?;
            validate_content(content).map_err(invalid)?;
            let tab_id = TabId::new(allocate("tab", ordinal));
            let pane_id = PaneId::new(allocate("pane", ordinal));
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| &session.id == session_id)
                .ok_or_else(|| invalid(format!("session {session_id} was not found")))?;
            session.tabs.push(WorkspaceTab {
                id: tab_id.clone(),
                label: label.clone(),
                layout: LayoutNode::Content {
                    pane_id: pane_id.clone(),
                    content: content.clone(),
                },
                previous_layout: None,
                merge: None,
                group: None,
                project: None,
            });
            affected_sessions.push(session_id.clone());
            affected_tabs.push(tab_id);
            affected_panes.push(pane_id);
            Ok("committed".into())
        }
        WorkspaceMutation::OpenThread { session_id, chat } => {
            let content = PaneContent::Chat(chat.clone());
            validate_content(&content).map_err(invalid)?;
            let tab_id = TabId::new(allocate("tab", ordinal));
            let pane_id = PaneId::new(allocate("pane", ordinal));
            let layout = LayoutNode::Content {
                pane_id: pane_id.clone(),
                content,
            };
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| &session.id == session_id)
                .ok_or_else(|| invalid(format!("session {session_id} was not found")))?;
            session.tabs.push(WorkspaceTab {
                id: tab_id.clone(),
                label: thread_label(chat.project_folder()),
                layout,
                previous_layout: None,
                merge: None,
                group: None,
                project: None,
            });
            affected_sessions.push(session_id.clone());
            affected_tabs.push(tab_id);
            affected_panes.push(pane_id);
            Ok("committed".into())
        }
        WorkspaceMutation::SetTabProject { tab_id, project } => {
            if project
                .as_ref()
                .is_some_and(|project| project.root.is_empty())
            {
                return Err(invalid("a project needs a folder".into()));
            }
            let tab = find_tab_mut(&mut workspace.sessions, tab_id)
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            tab.project = project.clone();
            workspace.chosen_projects.insert(tab_id.clone());
            affected_tabs.push(tab_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::RenameTab { tab_id, label } => {
            validate_label(label, false).map_err(invalid)?;
            let tab = find_tab_mut(&mut workspace.sessions, tab_id)
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            tab.label = label.clone();
            affected_tabs.push(tab_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::MoveTab {
            session_id,
            tab_id,
            index,
            group,
        } => {
            let target = workspace
                .sessions
                .iter()
                .position(|session| &session.id == session_id)
                .ok_or_else(|| invalid(format!("session {session_id} was not found")))?;
            let source = workspace
                .sessions
                .iter()
                .position(|session| session.tabs.iter().any(|tab| &tab.id == tab_id))
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            if let TabPlacement::Join { group_id } = group
                && workspace.sessions[target].group(group_id).is_none()
            {
                return Err(invalid(format!(
                    "group {group_id} is not in workspace {session_id}"
                )));
            }
            let before = group_order(&workspace.sessions[target]);
            // A tab leaving its workspace leaves its group there.
            let tab = {
                let from = &mut workspace.sessions[source];
                let source_before = group_order(from);
                let old = from
                    .tabs
                    .iter()
                    .position(|tab| &tab.id == tab_id)
                    .expect("the session contains the tab");
                let mut tab = from.tabs.remove(old);
                if source != target {
                    tab.group = None;
                    settle_groups(from);
                    affected_sessions.push(from.id.clone());
                    regrouped(&source_before, from, affected_tabs);
                }
                tab
            };
            let session = &mut workspace.sessions[target];
            let index = (*index).min(session.tabs.len());
            session.tabs.insert(index, tab);
            let group_of = |index: Option<usize>| {
                index
                    .and_then(|index| session.tabs.get(index))
                    .and_then(|tab| tab.group.clone())
            };
            let (left, right) = (group_of(index.checked_sub(1)), group_of(Some(index + 1)));
            let own = session.tabs[index].group.clone();
            session.tabs[index].group = match group {
                TabPlacement::Infer if left.is_some() && left == right => left,
                TabPlacement::Infer if own.is_some() && (left == own || right == own) => own,
                TabPlacement::Infer | TabPlacement::Leave => None,
                TabPlacement::Join { group_id } => Some(group_id.clone()),
            };
            settle_groups(session);
            affected_sessions.push(session_id.clone());
            affected_tabs.push(tab_id.clone());
            regrouped(&before, session, affected_tabs);
            Ok("committed".into())
        }
        WorkspaceMutation::CreateTabGroup {
            tab_ids,
            name,
            color,
        } => {
            validate_label(name, false).map_err(invalid)?;
            let mut unique = HashSet::new();
            let Some(first) = tab_ids.first() else {
                return Err(invalid("a tab group needs at least one tab".into()));
            };
            if tab_ids.iter().any(|tab_id| !unique.insert(tab_id)) {
                return Err(invalid("a tab group lists a tab twice".into()));
            }
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| session.tabs.iter().any(|tab| &tab.id == first))
                .ok_or_else(|| invalid(format!("tab {first} was not found")))?;
            if let Some(missing) = tab_ids
                .iter()
                .find(|tab_id| !session.tabs.iter().any(|tab| &tab.id == *tab_id))
            {
                return Err(invalid(format!(
                    "tab {missing} is not in the workspace of tab {first}"
                )));
            }
            let group_id = TabGroupId::new(allocate("group", ordinal));
            let before = group_order(session);
            for tab in &mut session.tabs {
                if unique.contains(&tab.id) {
                    tab.group = Some(group_id.clone());
                }
            }
            session.groups.push(TabGroup {
                id: group_id,
                name: name.clone(),
                color: *color,
                folded: false,
            });
            // Gathers the new group at its earliest tab and closes the gaps it left.
            settle_groups(session);
            affected_sessions.push(session.id.clone());
            regrouped(&before, session, affected_tabs);
            Ok("committed".into())
        }
        WorkspaceMutation::SetTabGroup { tab_id, group_id } => {
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| session.tabs.iter().any(|tab| &tab.id == tab_id))
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            if let Some(group_id) = group_id
                && session.group(group_id).is_none()
            {
                return Err(invalid(format!(
                    "group {group_id} is not in the tab's workspace"
                )));
            }
            let old = session
                .tabs
                .iter()
                .position(|tab| &tab.id == tab_id)
                .expect("the session contains the tab");
            let current = session.tabs[old].group.clone();
            if &current == group_id {
                affected_tabs.push(tab_id.clone());
                return Ok("unchanged".into());
            }
            let before = group_order(session);
            let mut tab = session.tabs.remove(old);
            // Joining lands after the group's last tab; leaving, just past its old group.
            let anchor = group_id.as_ref().or(current.as_ref());
            let index = session
                .tabs
                .iter()
                .rposition(|tab| tab.group.as_ref() == anchor)
                .map_or(old, |last| last + 1);
            tab.group = group_id.clone();
            session.tabs.insert(index, tab);
            settle_groups(session);
            affected_sessions.push(session.id.clone());
            affected_tabs.push(tab_id.clone());
            regrouped(&before, session, affected_tabs);
            Ok("committed".into())
        }
        WorkspaceMutation::UpdateTabGroup {
            group_id,
            name,
            color,
            folded,
        } => {
            if name.is_none() && color.is_none() && folded.is_none() {
                return Err(invalid(
                    "a group update needs a name, colour or folding".into(),
                ));
            }
            if let Some(name) = name {
                validate_label(name, false).map_err(invalid)?;
            }
            let (session, index) = find_group_mut(&mut workspace.sessions, group_id)
                .ok_or_else(|| invalid(format!("group {group_id} was not found")))?;
            let group = &mut session.groups[index];
            if let Some(name) = name {
                group.name = name.clone();
            }
            if let Some(color) = color {
                group.color = *color;
            }
            if let Some(folded) = folded {
                group.folded = *folded;
            }
            affected_sessions.push(session.id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::MoveTabGroup { group_id, index } => {
            let (session, _) = find_group_mut(&mut workspace.sessions, group_id)
                .ok_or_else(|| invalid(format!("group {group_id} was not found")))?;
            let before = group_order(session);
            let (members, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut session.tabs)
                .into_iter()
                .partition(|tab| tab.group.as_ref() == Some(group_id));
            let mut index = (*index).min(rest.len());
            // Inside another group's run, land after that group.
            if let (Some(left), Some(right)) = (
                index
                    .checked_sub(1)
                    .and_then(|left| rest[left].group.as_ref()),
                rest.get(index).and_then(|tab| tab.group.as_ref()),
            ) && left == right
            {
                let inside = left.clone();
                index = rest
                    .iter()
                    .rposition(|tab| tab.group.as_ref() == Some(&inside))
                    .map_or(index, |last| last + 1);
            }
            rest.splice(index..index, members);
            session.tabs = rest;
            affected_sessions.push(session.id.clone());
            regrouped(&before, session, affected_tabs);
            Ok("committed".into())
        }
        WorkspaceMutation::Ungroup { group_id } => {
            let (session, index) = find_group_mut(&mut workspace.sessions, group_id)
                .ok_or_else(|| invalid(format!("group {group_id} was not found")))?;
            session.groups.remove(index);
            for tab in &mut session.tabs {
                if tab.group.as_ref() == Some(group_id) {
                    tab.group = None;
                    affected_tabs.push(tab.id.clone());
                }
            }
            affected_sessions.push(session.id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::RemoveTabGroup { group_id } => {
            let (session, _) = find_group_mut(&mut workspace.sessions, group_id)
                .ok_or_else(|| invalid(format!("group {group_id} was not found")))?;
            let tabs: Vec<TabId> = session
                .tabs
                .iter()
                .filter(|tab| tab.group.as_ref() == Some(group_id))
                .map(|tab| tab.id.clone())
                .collect();
            affected_sessions.push(session.id.clone());
            let mut state = "removed";
            for tab_id in &tabs {
                let removal = prepare_removal(
                    workspace,
                    RemovalTarget::Tab {
                        tab_id: tab_id.clone(),
                    },
                    affected_surfaces,
                    effects,
                )?;
                if removal != "removed" {
                    state = "ending";
                }
            }
            affected_tabs.extend(tabs);
            Ok(state.into())
        }
        WorkspaceMutation::SplitPane {
            pane_id,
            axis,
            cols,
            rows,
            working_directory,
            geometry,
        } => {
            dimensions(*cols, *rows).map_err(invalid)?;
            validate_split_geometry(geometry, *axis).map_err(invalid)?;
            let new_pane = PaneId::new(allocate("pane", ordinal));
            let surface = new_surface(*cols, *rows, working_directory.clone(), ordinal);
            let (session_id, tab_id) = split_leaf(
                &mut workspace.sessions,
                pane_id,
                *axis,
                LayoutNode::terminal(new_pane.clone(), surface.id.clone()),
            )
            .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            affected_sessions.push(session_id);
            affected_tabs.push(tab_id);
            affected_panes.extend([pane_id.clone(), new_pane]);
            affected_surfaces.push(surface.id.clone());
            effects.push(WorkspaceEffect::Launch(Box::new(surface.clone()), None));
            workspace.surfaces.push(surface);
            Ok("starting".into())
        }
        WorkspaceMutation::OpenContent {
            pane_id,
            axis,
            geometry,
            content,
        } => {
            validate_split_geometry(geometry, *axis).map_err(invalid)?;
            validate_content(content).map_err(invalid)?;
            let new_pane = PaneId::new(allocate("pane", ordinal));
            let (session_id, tab_id) = split_leaf(
                &mut workspace.sessions,
                pane_id,
                *axis,
                LayoutNode::Content {
                    pane_id: new_pane.clone(),
                    content: content.clone(),
                },
            )
            .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            affected_sessions.push(session_id);
            affected_tabs.push(tab_id);
            affected_panes.extend([pane_id.clone(), new_pane]);
            Ok("committed".into())
        }
        WorkspaceMutation::UpdateContent { pane_id, content } => {
            validate_content(content).map_err(invalid)?;
            let (tab, mut leaf) = pane_leaf(&mut workspace.sessions, pane_id)
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            let current = match &mut leaf {
                LayoutNode::Content { content, .. } => content,
                LayoutNode::Pane {
                    view: Some(view), ..
                } => &mut view.content,
                LayoutNode::Pane { view: None, .. } | LayoutNode::Split { .. } => {
                    return Err(invalid(format!(
                        "pane {pane_id} is a terminal without a view; it has no content to update"
                    )));
                }
            };
            if !current.same_kind(content) {
                return Err(invalid(format!(
                    "pane {pane_id} shows {}; an update cannot change what kind of content it shows",
                    content_kind(current)
                )));
            }
            if let (Some(before), Some(after)) = (current.chat(), content.chat())
                && before.id == after.id
                && before.worktree.is_some()
                && (before.worktree != after.worktree || before.folder != after.folder)
                && !worktree_branch_named(before, after)
            {
                return Err(invalid("The chat's worktree has changed.".into()));
            }
            affected_tabs.push(tab.id.clone());
            if current == content {
                return Ok("unchanged".into());
            }
            *current = content.clone();
            replace_leaf(tab, leaf);
            affected_panes.push(pane_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::ShowView { pane_id, content } => {
            validate_content(content).map_err(invalid)?;
            let (tab, mut leaf) = pane_leaf(&mut workspace.sessions, pane_id)
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            let view = terminal_view(&mut leaf).map_err(invalid)?;
            let shown = PaneView {
                content: content.clone(),
                side: PaneSide::View,
            };
            affected_tabs.push(tab.id.clone());
            if view.as_ref() == Some(&shown) {
                return Ok("unchanged".into());
            }
            *view = Some(shown);
            replace_leaf(tab, leaf);
            affected_panes.push(pane_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::SetPaneSide { pane_id, side } => {
            let (tab, mut leaf) = pane_leaf(&mut workspace.sessions, pane_id)
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            let view = terminal_view(&mut leaf)
                .map_err(invalid)?
                .as_mut()
                .ok_or_else(|| invalid(format!("pane {pane_id} carries no view")))?;
            affected_tabs.push(tab.id.clone());
            if view.side == *side {
                return Ok("unchanged".into());
            }
            view.side = *side;
            replace_leaf(tab, leaf);
            affected_panes.push(pane_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::CloseView { pane_id } => {
            let (tab, mut leaf) = pane_leaf(&mut workspace.sessions, pane_id)
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            terminal_view(&mut leaf)
                .map_err(invalid)?
                .take()
                .ok_or_else(|| invalid(format!("pane {pane_id} carries no view")))?;
            affected_tabs.push(tab.id.clone());
            replace_leaf(tab, leaf);
            affected_panes.push(pane_id.clone());
            Ok("committed".into())
        }
        WorkspaceMutation::MoveViewToPane {
            pane_id,
            axis,
            geometry,
        } => {
            validate_split_geometry(geometry, *axis).map_err(invalid)?;
            let (tab, mut leaf) = pane_leaf(&mut workspace.sessions, pane_id)
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            let view = terminal_view(&mut leaf)
                .map_err(invalid)?
                .take()
                .ok_or_else(|| invalid(format!("pane {pane_id} carries no view")))?;
            validate_content(&view.content).map_err(invalid)?;
            replace_leaf(tab, leaf);
            let new_pane = PaneId::new(allocate("pane", ordinal));
            let (session_id, tab_id) = split_leaf(
                &mut workspace.sessions,
                pane_id,
                *axis,
                LayoutNode::Content {
                    pane_id: new_pane.clone(),
                    content: view.content,
                },
            )
            .expect("the terminal pane was found");
            affected_sessions.push(session_id);
            affected_tabs.push(tab_id);
            affected_panes.extend([pane_id.clone(), new_pane]);
            Ok("committed".into())
        }
        WorkspaceMutation::ReplacePane { pane_id, with } => {
            let (session_id, tab) = workspace
                .sessions
                .iter_mut()
                .find_map(|session| {
                    let id = session.id.clone();
                    session
                        .tabs
                        .iter_mut()
                        .find(|tab| contains_pane(&tab.layout, pane_id))
                        .map(|tab| (id, tab))
                })
                .ok_or_else(|| invalid(format!("pane {pane_id} was not found")))?;
            if !matches!(
                leaf_mut(&mut tab.layout, pane_id),
                Some(LayoutNode::Content { .. })
            ) {
                return Err(invalid(format!(
                    "pane {pane_id} is a terminal; only a content pane is replaced"
                )));
            }
            let new_pane = PaneId::new(allocate("pane", ordinal));
            let (leaf, surface) = match with {
                PaneReplacement::Terminal {
                    cols,
                    rows,
                    working_directory,
                } => {
                    dimensions(*cols, *rows).map_err(invalid)?;
                    let surface = new_surface(*cols, *rows, working_directory.clone(), ordinal);
                    (
                        LayoutNode::terminal(new_pane.clone(), surface.id.clone()),
                        Some(surface),
                    )
                }
                PaneReplacement::Content { content } => {
                    validate_content(content).map_err(invalid)?;
                    let leaf = LayoutNode::Content {
                        pane_id: new_pane.clone(),
                        content: content.clone(),
                    };
                    (leaf, None)
                }
            };
            swap_leaf(tab, pane_id, &leaf);
            affected_sessions.push(session_id);
            affected_tabs.push(tab.id.clone());
            affected_panes.push(new_pane);
            match surface {
                Some(surface) => {
                    affected_surfaces.push(surface.id.clone());
                    effects.push(WorkspaceEffect::Launch(Box::new(surface.clone()), None));
                    workspace.surfaces.push(surface);
                    Ok("starting".into())
                }
                None => Ok("committed".into()),
            }
        }
        WorkspaceMutation::GrowTab {
            tab_id,
            layout,
            working_directory,
        } => {
            let (session_index, tab_index) = workspace
                .sessions
                .iter()
                .enumerate()
                .find_map(|(session_index, session)| {
                    session
                        .tabs
                        .iter()
                        .position(|tab| &tab.id == tab_id)
                        .map(|tab_index| (session_index, tab_index))
                })
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            let tab = &workspace.sessions[session_index].tabs[tab_index];
            if tab.layout.has_content() {
                return Err(invalid(format!(
                    "tab {tab_id} holds a content pane; growing a tab sizes panes in terminal cells, so close or move the content pane first"
                )));
            }
            let mut leaves = Vec::new();
            collect_leaves(&tab.layout, &mut leaves);
            let existing: std::collections::HashMap<_, _> = leaves
                .into_iter()
                .filter_map(|leaf| Some((leaf.leaf_pane()?, leaf)))
                .collect();
            let extent = tab_cell_extent(&tab.layout, &workspace.surfaces).map_err(invalid)?;
            let mut seen = HashSet::new();
            let mut count = 0;
            validate_growth_plan(layout, extent, &existing, &mut seen, &mut count, 0)
                .map_err(invalid)?;
            if seen.len() != existing.len() {
                return Err(invalid(
                    "split never deletes existing panes; include every pane exactly once".into(),
                ));
            }
            let mut created = Vec::with_capacity(count - existing.len());
            let proposed = materialize_growth_plan(
                layout,
                extent,
                &existing,
                working_directory,
                ordinal,
                &mut created,
            );
            affected_sessions.push(workspace.sessions[session_index].id.clone());
            affected_tabs.push(tab_id.clone());
            affected_panes.extend(pane_ids(&proposed));
            collect_surfaces(&proposed, affected_surfaces);
            let tab = &mut workspace.sessions[session_index].tabs[tab_index];
            if tab.layout != proposed {
                tab.previous_layout = Some(Box::new(std::mem::replace(&mut tab.layout, proposed)));
            }
            let starting = !created.is_empty();
            for surface in created {
                effects.push(WorkspaceEffect::Launch(Box::new(surface.clone()), None));
                workspace.surfaces.push(surface);
            }
            Ok(if starting { "starting" } else { "committed" }.into())
        }
        WorkspaceMutation::DetachPane { pane_id } => {
            for session in &mut workspace.sessions {
                let Some(index) = session
                    .tabs
                    .iter()
                    .position(|tab| contains_pane(&tab.layout, pane_id))
                else {
                    continue;
                };
                let tab = &mut session.tabs[index];
                if tab.layout.leaf_pane().is_some() {
                    return Err(invalid(format!(
                        "pane {pane_id} is the only pane in its tab"
                    )));
                }
                let detached =
                    extract_pane(&mut tab.layout, pane_id).expect("pane was found in a split tab");
                forget_pane_history(tab, pane_id);
                let surface_id = detached.surface_id().cloned();
                let old_tab_id = tab.id.clone();
                let group = tab.group.clone();
                // The pane leaves with the project of the tab it was in.
                let project = tab.project.clone();
                let new_tab_id = TabId::new(allocate("tab", ordinal));
                session.tabs.insert(
                    index + 1,
                    WorkspaceTab {
                        id: new_tab_id.clone(),
                        label: String::new(),
                        layout: detached,
                        previous_layout: None,
                        merge: None,
                        group,
                        project,
                    },
                );
                affected_sessions.push(session.id.clone());
                affected_tabs.extend([new_tab_id, old_tab_id]);
                affected_panes.push(pane_id.clone());
                affected_surfaces.extend(surface_id);
                return Ok("committed".into());
            }
            Err(invalid(format!("pane {pane_id} was not found")))
        }
        WorkspaceMutation::SetSplitRatio {
            tab_id,
            path,
            ratio,
        } => {
            if !ratio.is_finite() || *ratio <= 0.0 || *ratio >= 1.0 {
                return Err(invalid(
                    "split ratio must be finite and strictly between zero and one".into(),
                ));
            }
            let tab = find_tab_mut(&mut workspace.sessions, tab_id)
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            if !set_split_ratio(&mut tab.layout, path, *ratio) {
                return Err(invalid(format!(
                    "split path does not identify a divider in tab {tab_id}"
                )));
            }
            affected_tabs.push(tab_id.clone());
            // Paths are revision-scoped structural addresses, not pane identities.
            Ok("committed".into())
        }
        WorkspaceMutation::ArrangeTab { tab_id, layout } => {
            let tab = find_tab_mut(&mut workspace.sessions, tab_id)
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            if !same_leaves(&[&tab.layout], layout) {
                return Err(invalid(format!(
                    "arrangement must contain exactly the panes of tab {tab_id}"
                )));
            }
            if &tab.layout == layout {
                affected_tabs.push(tab_id.clone());
                return Ok("unchanged".into());
            }
            // Ratios are validated with the whole candidate before commit.
            let previous = std::mem::replace(&mut tab.layout, layout.clone());
            tab.previous_layout = Some(Box::new(previous));
            affected_tabs.push(tab_id.clone());
            affected_panes.extend(pane_ids(layout));
            Ok("committed".into())
        }
        WorkspaceMutation::MergeTabs {
            tab_id,
            sources,
            layout,
        } => {
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| session.tabs.iter().any(|tab| &tab.id == tab_id))
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            let mut unique = std::collections::HashSet::new();
            if sources.is_empty()
                || sources
                    .iter()
                    .any(|source| source == tab_id || !unique.insert(source))
            {
                return Err(invalid(
                    "merge needs one or more distinct tabs other than the receiving tab".into(),
                ));
            }
            let mut source_indices = Vec::with_capacity(sources.len());
            for source in sources {
                source_indices.push(
                    session
                        .tabs
                        .iter()
                        .position(|tab| &tab.id == source)
                        .ok_or_else(|| {
                            invalid(format!(
                                "tab {source} is not in the receiving tab's workspace"
                            ))
                        })?,
                );
            }
            source_indices.sort_unstable();
            let target_index = session
                .tabs
                .iter()
                .position(|tab| &tab.id == tab_id)
                .expect("the session contains the receiving tab");
            let expected: Vec<_> = std::iter::once(target_index)
                .chain(source_indices.iter().copied())
                .map(|index| &session.tabs[index].layout)
                .collect();
            if !same_leaves(&expected, layout) {
                return Err(invalid(
                    "merged arrangement must contain exactly the panes of the merged tabs".into(),
                ));
            }
            let target = &session.tabs[target_index];
            let mut merge = target
                .merge
                .as_deref()
                .cloned()
                .unwrap_or_else(|| TabMerge {
                    own_layout: Some(target.layout.clone()),
                    tabs: Vec::new(),
                });
            // A source that was itself a merge contributes its own original
            // tree and every tab merged into it, so one split restores them all.
            for &index in &source_indices {
                let source = &session.tabs[index];
                let own = match source.merge.as_deref() {
                    Some(nested) => nested.own_layout.clone(),
                    None => Some(source.layout.clone()),
                };
                if let Some(own) = own {
                    merge.tabs.push(MergedTab {
                        id: source.id.clone(),
                        label: source.label.clone(),
                        layout: own,
                        index,
                        group: source.group.clone(),
                    });
                }
                if let Some(nested) = source.merge.as_deref() {
                    merge.tabs.extend(nested.tabs.iter().cloned());
                }
            }
            let source_ids: Vec<TabId> = source_indices
                .iter()
                .map(|&index| session.tabs[index].id.clone())
                .collect();
            let target = &mut session.tabs[target_index];
            target.layout = layout.clone();
            target.previous_layout = None;
            target.merge = Some(Box::new(merge));
            session.tabs.retain(|tab| !source_ids.contains(&tab.id));
            affected_sessions.push(session.id.clone());
            affected_tabs.push(tab_id.clone());
            affected_tabs.extend(source_ids);
            affected_panes.extend(pane_ids(layout));
            Ok("committed".into())
        }
        WorkspaceMutation::SplitMergedTabs { tab_id } => {
            let session = workspace
                .sessions
                .iter_mut()
                .find(|session| session.tabs.iter().any(|tab| &tab.id == tab_id))
                .ok_or_else(|| invalid(format!("tab {tab_id} was not found")))?;
            let target_index = session
                .tabs
                .iter()
                .position(|tab| &tab.id == tab_id)
                .expect("the session contains the receiving tab");
            let target = &mut session.tabs[target_index];
            let Some(merge) = target.merge.take() else {
                return Err(invalid(format!("tab {tab_id} has no merged tabs to split")));
            };
            let TabMerge {
                own_layout,
                mut tabs,
            } = *merge;
            // The split-out tabs belong to the merged tab's project.
            let project = target.project.clone();
            // Records hold only panes still in this tab, so every recorded pane moves.
            let mut remaining = Some(target.layout.clone());
            for record in &tabs {
                for pane in pane_ids(&record.layout) {
                    affected_panes.push(pane.clone());
                    remaining = remaining.and_then(|tree| remove_pane(tree, &pane));
                }
            }
            match remaining {
                Some(remaining) => {
                    // Without panes added since the merge, return to the original tree.
                    target.layout = match own_layout {
                        Some(own) if same_leaves(&[&own], &remaining) => own,
                        _ => remaining,
                    };
                    target.previous_layout = None;
                }
                None => {
                    session.tabs.remove(target_index);
                }
            }
            tabs.sort_by_key(|record| record.index);
            affected_sessions.push(session.id.clone());
            affected_tabs.push(tab_id.clone());
            for record in tabs {
                let index = record.index.min(session.tabs.len());
                let group = record.group.filter(|group| session.group(group).is_some());
                affected_tabs.push(record.id.clone());
                session.tabs.insert(
                    index,
                    WorkspaceTab {
                        id: record.id,
                        label: record.label,
                        layout: record.layout,
                        previous_layout: None,
                        merge: None,
                        group,
                        project: project.clone(),
                    },
                );
            }
            Ok("committed".into())
        }
        WorkspaceMutation::EndSurface {
            surface_id,
            expected_lifetime,
        } => {
            let surface = workspace
                .surfaces
                .iter_mut()
                .find(|surface| &surface.id == surface_id)
                .ok_or_else(|| invalid(format!("surface {surface_id} was not found")))?;
            verify_lifetime(surface, expected_lifetime, workspace.revision)?;
            if !matches!(
                surface.status,
                SurfaceStatus::Starting | SurfaceStatus::Running | SurfaceStatus::Ending
            ) {
                return Err(ActorError::new(
                    ErrorCode::SurfaceUnavailable,
                    format!("surface {surface_id} is not running or awaiting cleanup"),
                    Some(workspace.revision),
                ));
            }
            surface.status = SurfaceStatus::Ending;
            surface.error = None;
            effects.push(WorkspaceEffect::End {
                surface_id: surface_id.clone(),
                process_lifetime_id: expected_lifetime.clone(),
            });
            affected_surfaces.push(surface_id.clone());
            Ok("ending".into())
        }
        WorkspaceMutation::RestartSurface {
            surface_id,
            expected_lifetime,
            cols,
            rows,
        } => {
            dimensions(*cols, *rows).map_err(invalid)?;
            let surface = workspace
                .surfaces
                .iter_mut()
                .find(|surface| &surface.id == surface_id)
                .ok_or_else(|| invalid(format!("surface {surface_id} was not found")))?;
            verify_lifetime(surface, expected_lifetime, workspace.revision)?;
            if !matches!(
                surface.status,
                SurfaceStatus::Exited | SurfaceStatus::Failed | SurfaceStatus::Lost
            ) {
                return Err(ActorError::new(
                    ErrorCode::SurfaceUnavailable,
                    format!(
                        "surface {surface_id} cannot restart from {:?}",
                        surface.status
                    ),
                    Some(workspace.revision),
                ));
            }
            // A shell lost to a daemon restart resumes where the user last was, if that
            // directory still exists; ended or failed shells restart from their recorded
            // launch.
            let resume = (surface.status == SurfaceStatus::Lost)
                .then(|| workspace.last_directories.get(surface_id).cloned())
                .flatten()
                .filter(|directory| resume_directory_exists(surface, directory));
            surface.process_lifetime_id = ProcessLifetimeId::new(allocate("lifetime", ordinal));
            surface.status = SurfaceStatus::Starting;
            surface.attached = false;
            surface.cols = *cols;
            surface.rows = *rows;
            surface.exit_code = None;
            surface.error = None;
            let mut launch = surface.clone();
            if resume.is_some() {
                launch.launch.working_directory = resume;
            }
            effects.push(WorkspaceEffect::Launch(Box::new(launch), None));
            affected_surfaces.push(surface_id.clone());
            Ok("starting".into())
        }
        WorkspaceMutation::RemovePane { pane_id } => prepare_removal(
            workspace,
            RemovalTarget::Pane {
                pane_id: pane_id.clone(),
            },
            affected_surfaces,
            effects,
        ),
        WorkspaceMutation::RemoveTab { tab_id } => prepare_removal(
            workspace,
            RemovalTarget::Tab {
                tab_id: tab_id.clone(),
            },
            affected_surfaces,
            effects,
        ),
        WorkspaceMutation::RemoveSession { session_id } => prepare_removal(
            workspace,
            RemovalTarget::Session {
                session_id: session_id.clone(),
            },
            affected_surfaces,
            effects,
        ),
    }
}

/// Whether a shell's last reported directory still exists where it ran. A WSL shell's
/// path is checked through its distribution's share and a PowerShell shell's on Windows;
/// a WSL shell without a recorded distribution cannot be checked, and the launch itself
/// reports a missing directory.
fn resume_directory_exists(surface: &SurfaceInfo, directory: &str) -> bool {
    #[cfg(windows)]
    {
        if surface.runs_powershell() {
            return crate::launch::windows_directory(directory)
                .is_some_and(|folder| std::path::Path::new(&folder).is_dir());
        }
        let Some(distribution) = surface.wsl_distribution() else {
            return true;
        };
        let share = format!(
            r"\\wsl.localhost\{distribution}{}",
            directory.replace('/', "\\")
        );
        std::fs::metadata(share).is_ok_and(|metadata| metadata.is_dir())
    }
    #[cfg(unix)]
    {
        let _ = surface;
        std::path::Path::new(directory).is_dir()
    }
}

fn prepare_removal(
    workspace: &mut StoredWorkspace,
    target: RemovalTarget,
    affected_surfaces: &mut Vec<SurfaceId>,
    effects: &mut Vec<WorkspaceEffect>,
) -> std::result::Result<String, ActorError> {
    if let RemovalTarget::Pane { pane_id } = &target {
        let removable = workspace
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .any(|tab| {
                contains_pane(&tab.layout, pane_id)
                    && matches!(tab.layout, LayoutNode::Split { .. })
            });
        if !removable {
            return Err(ActorError::new(
                ErrorCode::InvalidRequest,
                format!("pane {pane_id} is not removable from its tab"),
                Some(workspace.revision),
            ));
        }
    }
    let leaves = target_leaves(workspace, &target).ok_or_else(|| {
        ActorError::new(
            ErrorCode::InvalidRequest,
            "removal target was not found",
            Some(workspace.revision),
        )
    })?;
    let ids: Vec<SurfaceId> = leaves
        .into_iter()
        .filter_map(|leaf| leaf.surface_id().cloned())
        .collect();
    let mut pending = Vec::new();
    for id in &ids {
        let Some(surface) = workspace
            .surfaces
            .iter_mut()
            .find(|surface| &surface.id == id)
        else {
            continue;
        };
        affected_surfaces.push(id.clone());
        if matches!(
            surface.status,
            SurfaceStatus::Starting | SurfaceStatus::Running | SurfaceStatus::Ending
        ) {
            if surface.status != SurfaceStatus::Ending {
                surface.status = SurfaceStatus::Ending;
                effects.push(WorkspaceEffect::End {
                    surface_id: id.clone(),
                    process_lifetime_id: surface.process_lifetime_id.clone(),
                });
            }
            pending.push((id.clone(), surface.process_lifetime_id.clone()));
        }
    }
    if pending.is_empty() {
        apply_removal(workspace, &target);
        Ok("removed".into())
    } else {
        workspace.pending_removals.push(PendingRemoval {
            target,
            surfaces: pending,
        });
        Ok("ending".into())
    }
}

/// The folders `tab`'s panes show, in reading order, each in its environment, as its
/// project is found from: a files pane's folder, a thread's folder (a terminal showing
/// a thread belongs to the thread's), or a terminal's folders, where its shell is now
/// first. Stops at a terminal whose environment or folder is not known yet, so a tab's
/// first pane names its project.
fn tab_folders(
    workspace: &StoredWorkspace,
    tab: &WorkspaceTab,
) -> Vec<(ContentEnvironment, String)> {
    let mut leaves = Vec::new();
    collect_leaves(&tab.layout, &mut leaves);
    let mut folders: Vec<(ContentEnvironment, String)> = Vec::new();
    let mut add = |environment: &ContentEnvironment, folder: &str| {
        if !folders
            .iter()
            .any(|(known, path)| known == environment && path == folder)
        {
            folders.push((environment.clone(), folder.to_owned()));
        }
    };
    for leaf in leaves {
        match leaf {
            LayoutNode::Content { content, .. } => match content {
                PaneContent::Files(folder) => add(&folder.environment, &folder.root),
                PaneContent::Chat(chat) => add(&chat.environment, chat.project_folder()),
                PaneContent::Settings(_)
                | PaneContent::Monitor(_)
                | PaneContent::Browser(_)
                | PaneContent::Review(_) => {}
            },
            LayoutNode::Pane {
                surface_id, view, ..
            } => {
                if let Some(PaneView {
                    content: PaneContent::Chat(chat),
                    ..
                }) = view
                {
                    add(&chat.environment, chat.project_folder());
                    continue;
                }
                let Some(surface) = workspace
                    .surfaces
                    .iter()
                    .find(|surface| &surface.id == surface_id)
                else {
                    break;
                };
                let Some((environment, candidates)) =
                    terminal_folders(surface, workspace.last_directories.get(surface_id))
                        .filter(|(_, candidates)| candidates.iter().any(Option::is_some))
                else {
                    break;
                };
                for folder in candidates.into_iter().flatten() {
                    add(&environment, folder);
                }
            }
            LayoutNode::Split { .. } => {}
        }
    }
    folders
}

/// A terminal's environment and the folders its shell is known by: the one it last
/// reported (`last`), then where it was asked to start. `None` until its environment is
/// known: the daemon learns whether a Windows shell runs in WSL once it runs, unless its
/// launch profile says.
fn terminal_folders<'a>(
    surface: &'a SurfaceInfo,
    last: Option<&'a String>,
) -> Option<(ContentEnvironment, [Option<&'a str>; 4])> {
    if surface.status == SurfaceStatus::Starting
        && !surface.runs_powershell()
        && surface.wsl_distribution().is_none()
    {
        return None;
    }
    let environment = ContentEnvironment::of_surface(surface);
    let launched = surface.launch.working_directory.as_deref();
    let resolved = surface
        .working_directory
        .as_ref()
        .map(|directory| directory.resolved_wsl_path.as_str());
    let profile = surface
        .launch
        .profile
        .as_deref()
        .and_then(|profile| profile.working_directory.as_deref());
    let last = last.map(String::as_str);
    let candidates = match environment {
        ContentEnvironment::Host => [last, launched, profile, None],
        ContentEnvironment::Wsl { .. } => [last, resolved, launched, profile],
    };
    Some((environment, candidates))
}

/// A thread's tab label: the last component of its folder, or "Chat" when it has none.
fn thread_label(folder: &str) -> String {
    folder
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .filter(|name| !name.ends_with(':') && validate_label(name, true).is_ok())
        .unwrap_or("Chat")
        .to_owned()
}

fn apply_observation(
    workspace: &StoredWorkspace,
    observation: RuntimeObservation,
) -> Option<StoredWorkspace> {
    let mut candidate = workspace.clone();
    let (surface_id, lifetime) = match &observation {
        RuntimeObservation::Running {
            surface_id,
            process_lifetime_id,
            ..
        }
        | RuntimeObservation::Resized {
            surface_id,
            process_lifetime_id,
            ..
        }
        | RuntimeObservation::Exited {
            surface_id,
            process_lifetime_id,
            ..
        }
        | RuntimeObservation::Failed {
            surface_id,
            process_lifetime_id,
            ..
        }
        | RuntimeObservation::EndFailed {
            surface_id,
            process_lifetime_id,
            ..
        }
        | RuntimeObservation::Directory {
            surface_id,
            process_lifetime_id,
            ..
        } => (surface_id, process_lifetime_id),
    };
    let surface = candidate
        .surfaces
        .iter_mut()
        .find(|surface| &surface.id == surface_id)?;
    if &surface.process_lifetime_id != lifetime {
        return None;
    }
    match observation {
        RuntimeObservation::Running {
            working_directory,
            distribution,
            ..
        } => {
            if surface.status != SurfaceStatus::Starting {
                return None;
            }
            surface.status = SurfaceStatus::Running;
            surface.working_directory = working_directory;
            surface.distribution = distribution;
            surface.error = None;
        }
        RuntimeObservation::Resized { cols, rows, .. } => {
            surface.cols = cols;
            surface.rows = rows;
        }
        RuntimeObservation::Exited { exit_code, .. } => {
            surface.status = SurfaceStatus::Exited;
            surface.attached = false;
            surface.exit_code = Some(exit_code);
            surface.error = None;
        }
        RuntimeObservation::Failed { error, .. } => {
            surface.status = SurfaceStatus::Failed;
            surface.attached = false;
            surface.exit_code = None;
            surface.error = Some(error);
        }
        RuntimeObservation::EndFailed { error, .. } => {
            surface.status = SurfaceStatus::Ending;
            surface.error = Some(error);
        }
        RuntimeObservation::Directory { directory, .. } => {
            // Clients never see this, so no revision bump and no refresh for them.
            let id = surface.id.clone();
            if candidate.last_directories.get(&id) == Some(&directory) {
                return None;
            }
            candidate.last_directories.insert(id, directory);
            return Some(candidate);
        }
    }
    let completed: Vec<PendingRemoval> = candidate
        .pending_removals
        .iter()
        .filter(|removal| {
            removal.surfaces.iter().all(|(id, lifetime)| {
                candidate.surfaces.iter().any(|surface| {
                    &surface.id == id
                        && &surface.process_lifetime_id == lifetime
                        && matches!(
                            surface.status,
                            SurfaceStatus::Exited | SurfaceStatus::Failed | SurfaceStatus::Lost
                        )
                })
            })
        })
        .cloned()
        .collect();
    if !completed.is_empty() {
        candidate
            .pending_removals
            .retain(|removal| !completed.iter().any(|done| done.target == removal.target));
        for removal in completed {
            apply_removal(&mut candidate, &removal.target);
        }
    }
    candidate.revision = candidate.revision.saturating_add(1);
    Some(candidate)
}

fn new_surface(
    cols: i16,
    rows: i16,
    working_directory: Option<String>,
    ordinal: &mut u64,
) -> SurfaceInfo {
    SurfaceInfo {
        id: SurfaceId::new(allocate("surface", ordinal)),
        process_lifetime_id: ProcessLifetimeId::new(allocate("lifetime", ordinal)),
        status: SurfaceStatus::Starting,
        attached: false,
        cols,
        rows,
        created_at_ms: now_ms(),
        exit_code: None,
        error: None,
        launch: LaunchRequest {
            working_directory,
            profile: None,
        },
        working_directory: None,
        distribution: None,
    }
}

fn find_group_mut<'a>(
    sessions: &'a mut [WorkspaceSession],
    group_id: &TabGroupId,
) -> Option<(&'a mut WorkspaceSession, usize)> {
    sessions.iter_mut().find_map(|session| {
        let index = session
            .groups
            .iter()
            .position(|group| &group.id == group_id)?;
        Some((session, index))
    })
}

/// Restores the group invariants after tabs moved, closed or changed group: a tab's
/// group exists, no group is empty, and a group's tabs sit together, gathered at its
/// first tab in their order.
fn settle_groups(session: &mut WorkspaceSession) {
    let WorkspaceSession { tabs, groups, .. } = session;
    for tab in tabs.iter_mut() {
        if tab
            .group
            .as_ref()
            .is_some_and(|id| !groups.iter().any(|group| &group.id == id))
        {
            tab.group = None;
        }
    }
    groups.retain(|group| tabs.iter().any(|tab| tab.group.as_ref() == Some(&group.id)));
    if crate::workspace_store::groups_contiguous(tabs) {
        return;
    }
    let mut pending = VecDeque::from(std::mem::take(tabs));
    while let Some(tab) = pending.pop_front() {
        let group = tab.group.clone();
        tabs.push(tab);
        let Some(group) = group else {
            continue;
        };
        let mut index = 0;
        while index < pending.len() {
            if pending[index].group.as_ref() == Some(&group) {
                tabs.extend(pending.remove(index));
            } else {
                index += 1;
            }
        }
    }
}

/// Each tab of `session` in order with its group, to compare after a change.
fn group_order(session: &WorkspaceSession) -> Vec<(TabId, Option<TabGroupId>)> {
    session
        .tabs
        .iter()
        .map(|tab| (tab.id.clone(), tab.group.clone()))
        .collect()
}

/// Adds to `affected` each tab whose position or group differs from `before`.
fn regrouped(
    before: &[(TabId, Option<TabGroupId>)],
    session: &WorkspaceSession,
    affected: &mut Vec<TabId>,
) {
    for (index, tab) in session.tabs.iter().enumerate() {
        let unchanged = before
            .get(index)
            .is_some_and(|(id, group)| id == &tab.id && group == &tab.group);
        if !unchanged && !affected.contains(&tab.id) {
            affected.push(tab.id.clone());
        }
    }
}

fn find_tab_mut<'a>(
    sessions: &'a mut [WorkspaceSession],
    tab_id: &TabId,
) -> Option<&'a mut WorkspaceTab> {
    sessions
        .iter_mut()
        .flat_map(|session| &mut session.tabs)
        .find(|tab| &tab.id == tab_id)
}

/// Split leaf `target`, keeping it first and putting `new_leaf` second. Returns the
/// session and tab that hold it.
fn split_leaf(
    sessions: &mut [WorkspaceSession],
    target: &PaneId,
    axis: SplitAxis,
    new_leaf: LayoutNode,
) -> Option<(SessionId, TabId)> {
    for session in sessions {
        for tab in &mut session.tabs {
            if let Some(leaf) = leaf_mut(&mut tab.layout, target) {
                *leaf = LayoutNode::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(leaf.clone()),
                    second: Box::new(new_leaf),
                };
                return Some((session.id.clone(), tab.id.clone()));
            }
        }
    }
    None
}

fn leaf_mut<'a>(node: &'a mut LayoutNode, target: &PaneId) -> Option<&'a mut LayoutNode> {
    match node {
        LayoutNode::Split { first, second, .. } => {
            leaf_mut(first, target).or_else(|| leaf_mut(second, target))
        }
        leaf => (leaf.leaf_pane() == Some(target)).then_some(leaf),
    }
}

/// The tab holding pane `pane_id` and a copy of its leaf, to change and put back with
/// `replace_leaf`.
fn pane_leaf<'a>(
    sessions: &'a mut [WorkspaceSession],
    pane_id: &PaneId,
) -> Option<(&'a mut WorkspaceTab, LayoutNode)> {
    sessions
        .iter_mut()
        .flat_map(|session| &mut session.tabs)
        .find_map(|tab| {
            let leaf = leaf_mut(&mut tab.layout, pane_id)?.clone();
            Some((tab, leaf))
        })
}

/// The view slot of a terminal leaf; content leaves have none.
fn terminal_view(leaf: &mut LayoutNode) -> Result<&mut Option<PaneView>, String> {
    match leaf {
        LayoutNode::Pane { view, .. } => Ok(view),
        LayoutNode::Content { pane_id, .. } => {
            Err(format!("pane {pane_id} is a content pane, not a terminal"))
        }
        LayoutNode::Split { .. } => unreachable!("a leaf is never a split"),
    }
}

/// Put `leaf` in place of the leaf with its pane in `tab`. Restorable and split-back
/// trees hold that same leaf, so it changes there too: they must not bring back what
/// the pane showed before.
fn replace_leaf(tab: &mut WorkspaceTab, leaf: LayoutNode) {
    let pane_id = leaf.leaf_pane().expect("a leaf has a pane").clone();
    swap_leaf(tab, &pane_id, &leaf);
}

/// Put `leaf` in place of pane `pane_id`'s leaf in `tab`, its restorable and split-back
/// trees included, so they keep the new leaf where the old one was.
fn swap_leaf(tab: &mut WorkspaceTab, pane_id: &PaneId, leaf: &LayoutNode) {
    let merge = tab.merge.as_deref_mut().into_iter().flat_map(|merge| {
        merge
            .own_layout
            .iter_mut()
            .chain(merge.tabs.iter_mut().map(|record| &mut record.layout))
    });
    for tree in std::iter::once(&mut tab.layout)
        .chain(tab.previous_layout.as_deref_mut())
        .chain(merge)
    {
        if let Some(recorded) = leaf_mut(tree, pane_id) {
            *recorded = leaf.clone();
        }
    }
}

fn set_split_ratio(mut node: &mut LayoutNode, path: &[bool], ratio: f32) -> bool {
    for second_child in path {
        let LayoutNode::Split { first, second, .. } = node else {
            return false;
        };
        node = if *second_child { second } else { first };
    }
    if let LayoutNode::Split { ratio: current, .. } = node {
        *current = ratio;
        true
    } else {
        false
    }
}

/// Infer a conservative tab rectangle from current measured terminal cell sizes.
/// Cap split-axis sums by both children's ratio-implied extents: a child awaiting
/// resize after an earlier split must not overstate the tab's available space.
fn tab_cell_extent(node: &LayoutNode, surfaces: &[SurfaceInfo]) -> Result<(i32, i32), String> {
    match node {
        LayoutNode::Pane { surface_id, .. } => {
            let surface = surfaces
                .iter()
                .find(|surface| &surface.id == surface_id)
                .ok_or_else(|| format!("pane surface {surface_id} was not found"))?;
            Ok((i32::from(surface.cols), i32::from(surface.rows)))
        }
        LayoutNode::Content { pane_id, .. } => Err(format!(
            "pane {pane_id} shows content and has no terminal cell size"
        )),
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (a_cols, a_rows) = tab_cell_extent(first, surfaces)?;
            let (b_cols, b_rows) = tab_cell_extent(second, surfaces)?;
            // For N usable cells, a=floor(N*r) and b=ceil(N*(1-r)).
            // Their inverse upper bounds must include the fractional cell lost
            // by the first child; otherwise valid layouts shrink on every reuse.
            let combined = |a: i32, b: i32| {
                (a + b + 1)
                    .min((f64::from(a + 1) / f64::from(*ratio)).ceil() as i32)
                    .min(
                        ((f64::from(b) / (1.0 - f64::from(*ratio))).floor() as i32)
                            .saturating_add(1),
                    )
            };
            Ok(match axis {
                SplitAxis::Horizontal => (combined(a_cols, b_cols), a_rows.min(b_rows)),
                SplitAxis::Vertical => (a_cols.min(b_cols), combined(a_rows, b_rows)),
            })
        }
    }
}

fn split_cell_extent(extent: (i32, i32), axis: SplitAxis, ratio: f32) -> ((i32, i32), (i32, i32)) {
    let (cols, rows) = extent;
    match axis {
        SplitAxis::Horizontal => {
            let first = ((cols - 1) as f64 * f64::from(ratio)).floor() as i32;
            ((first, rows), (cols - 1 - first, rows))
        }
        SplitAxis::Vertical => {
            let first = ((rows - 1) as f64 * f64::from(ratio)).floor() as i32;
            ((cols, first), (cols, rows - 1 - first))
        }
    }
}

fn validate_growth_plan<'a>(
    plan: &'a PlannedLayoutNode,
    extent: (i32, i32),
    existing: &std::collections::HashMap<&PaneId, &LayoutNode>,
    seen: &mut HashSet<&'a PaneId>,
    count: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if depth >= MAX_TAB_PANES {
        return Err("tab layout exceeds the pane count/depth limit".into());
    }
    match plan {
        PlannedLayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            if !ratio.is_finite() || *ratio <= 0.0 || *ratio >= 1.0 {
                return Err("split ratios must be finite and strictly between zero and one".into());
            }
            let (a, b) = split_cell_extent(extent, *axis, *ratio);
            validate_growth_plan(first, a, existing, seen, count, depth + 1)?;
            validate_growth_plan(second, b, existing, seen, count, depth + 1)
        }
        PlannedLayoutNode::ExistingPane { .. } | PlannedLayoutNode::NewPane => {
            *count += 1;
            if *count > MAX_TAB_PANES {
                return Err(format!("a tab can hold at most {MAX_TAB_PANES} panes"));
            }
            if let PlannedLayoutNode::ExistingPane { pane_id } = plan
                && (!existing.contains_key(pane_id) || !seen.insert(pane_id))
            {
                return Err("growth layout must include each existing pane exactly once".into());
            }
            if !(20..=1_000).contains(&extent.0) || !(4..=1_000).contains(&extent.1) {
                return Err(
                    "layout cannot fit minimum 20-column by 4-row panes; enlarge the tab first"
                        .into(),
                );
            }
            Ok(())
        }
    }
}

fn materialize_growth_plan(
    plan: &PlannedLayoutNode,
    extent: (i32, i32),
    existing: &std::collections::HashMap<&PaneId, &LayoutNode>,
    working_directory: &Option<String>,
    ordinal: &mut u64,
    created: &mut Vec<SurfaceInfo>,
) -> LayoutNode {
    match plan {
        PlannedLayoutNode::ExistingPane { pane_id } => (*existing[pane_id]).clone(),
        PlannedLayoutNode::NewPane => {
            let pane_id = PaneId::new(allocate("pane", ordinal));
            let surface = new_surface(
                extent.0 as i16,
                extent.1 as i16,
                working_directory.clone(),
                ordinal,
            );
            let surface_id = surface.id.clone();
            created.push(surface);
            LayoutNode::terminal(pane_id, surface_id)
        }
        PlannedLayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (a, b) = split_cell_extent(extent, *axis, *ratio);
            LayoutNode::Split {
                axis: *axis,
                ratio: *ratio,
                first: Box::new(materialize_growth_plan(
                    first,
                    a,
                    existing,
                    working_directory,
                    ordinal,
                    created,
                )),
                second: Box::new(materialize_growth_plan(
                    second,
                    b,
                    existing,
                    working_directory,
                    ordinal,
                    created,
                )),
            }
        }
    }
}

fn validate_split_geometry(
    geometry: &compi_protocol::SplitGeometry,
    axis: SplitAxis,
) -> Result<(), String> {
    let values = [
        geometry.width,
        geometry.height,
        geometry.min_width,
        geometry.min_height,
        geometry.divider,
    ];
    if values
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0 || *value > 1_000_000.0)
    {
        return Err("split geometry must contain finite positive dimensions".into());
    }
    let (width, height) = match axis {
        SplitAxis::Horizontal => (
            2.0 * geometry.min_width + geometry.divider,
            geometry.min_height,
        ),
        SplitAxis::Vertical => (
            geometry.min_width,
            2.0 * geometry.min_height + geometry.divider,
        ),
    };
    if geometry.width < width || geometry.height < height {
        return Err("focused pane cannot contain two minimum-sized children".into());
    }
    Ok(())
}

/// Content paths must be absolute where they live: on this host, or inside a WSL
/// distribution, which only a Windows host can reach. Settings, Monitor and Browser carry
/// no paths; Review carries its project's folder when it shows one project.
fn validate_content(content: &PaneContent) -> Result<(), String> {
    content.validate()?;
    let (environment, mut paths): (_, Box<dyn Iterator<Item = &str>>) = match content {
        PaneContent::Files(folder) => (
            &folder.environment,
            Box::new(std::iter::once(folder.root.as_str()).chain(folder.files())),
        ),
        PaneContent::Chat(chat) => (
            &chat.environment,
            Box::new(std::iter::once(chat.folder.as_str())),
        ),
        PaneContent::Review(ReviewContent {
            project: Some(project),
        }) => (
            &project.environment,
            Box::new(std::iter::once(project.root.as_str())),
        ),
        PaneContent::Settings(_)
        | PaneContent::Monitor(_)
        | PaneContent::Browser(_)
        | PaneContent::Review(ReviewContent { project: None }) => {
            return Ok(());
        }
    };
    match environment {
        ContentEnvironment::Host => {
            if let Some(path) = paths.find(|path| !std::path::Path::new(path).is_absolute()) {
                return Err(format!("content path {path} is not absolute on this host"));
            }
        }
        ContentEnvironment::Wsl { .. } => {
            if !cfg!(windows) {
                return Err("WSL content is only available on Windows hosts".into());
            }
            if let Some(path) = paths.find(|path| !path.starts_with('/')) {
                return Err(format!("WSL content path {path} must start with '/'"));
            }
        }
    }
    Ok(())
}

/// The wire name of what `content` shows, for messages.
fn content_kind(content: &PaneContent) -> &'static str {
    match content {
        PaneContent::Files(_) => "files",
        PaneContent::Settings(_) => "settings",
        PaneContent::Monitor(_) => "monitor",
        PaneContent::Browser(_) => "browser",
        PaneContent::Review(_) => "review",
        PaneContent::Chat(_) => "chat",
    }
}

/// Whether `after` only carries the one rename of `before`'s thread worktree branch, from
/// `compi/<id>` to its title's name, which the chat's window mirrors into the pane.
fn worktree_branch_named(
    before: &compi_protocol::chat::ChatContent,
    after: &compi_protocol::chat::ChatContent,
) -> bool {
    let (Some(old), Some(new)) = (&before.worktree, &after.worktree) else {
        return false;
    };
    before.folder == after.folder
        && old.repo == new.repo
        && compi_protocol::chat::unnamed_worktree_branch(&before.folder, &old.branch)
        && !compi_protocol::chat::unnamed_worktree_branch(&after.folder, &new.branch)
}

fn validate_launch_context(context: &compi_protocol::LaunchContext) -> Result<(), String> {
    if context.scrollback_lines > 100_000
        || context.graphics_bytes > compi_protocol::MAX_GRAPHICS_BYTES
    {
        return Err("launch resource limits exceed supported bounds".into());
    }
    let profile = &context.profile;
    if profile
        .executable
        .as_ref()
        .is_some_and(|value| value.trim().is_empty() || value.contains('\0'))
        || profile
            .working_directory
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.contains('\0'))
        || profile
            .distribution
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.contains('\0'))
        || profile.args.len() > 256
        || profile.args.iter().any(|value| value.contains('\0'))
        || context.env.len() > 256
        || context
            .env
            .iter()
            .any(|(key, value)| key.is_empty() || key.contains(['=', '\0']) || value.contains('\0'))
    {
        return Err("invalid launch profile or environment entry".into());
    }
    Ok(())
}

fn contains_pane(node: &LayoutNode, target: &PaneId) -> bool {
    match node {
        LayoutNode::Split { first, second, .. } => {
            contains_pane(first, target) || contains_pane(second, target)
        }
        leaf => leaf.leaf_pane() == Some(target),
    }
}

// Remove a leaf by promoting its sibling without rebuilding ancestor splits.
fn extract_pane(node: &mut LayoutNode, target: &PaneId) -> Option<LayoutNode> {
    let LayoutNode::Split { first, second, .. } = node else {
        return None;
    };
    let placeholder = if first.leaf_pane() == Some(target) {
        (**first).clone()
    } else if second.leaf_pane() == Some(target) {
        (**second).clone()
    } else {
        return extract_pane(first, target).or_else(|| extract_pane(second, target));
    };
    let LayoutNode::Split { first, second, .. } = std::mem::replace(node, placeholder) else {
        unreachable!("the node was a split");
    };
    if first.leaf_pane() == Some(target) {
        *node = *second;
        Some(*first)
    } else {
        *node = *first;
        Some(*second)
    }
}

fn collect_surfaces(node: &LayoutNode, output: &mut Vec<SurfaceId>) {
    match node {
        LayoutNode::Pane { surface_id, .. } => output.push(surface_id.clone()),
        LayoutNode::Content { .. } => {}
        LayoutNode::Split { first, second, .. } => {
            collect_surfaces(first, output);
            collect_surfaces(second, output);
        }
    }
}

fn collect_leaves<'a>(node: &'a LayoutNode, output: &mut Vec<&'a LayoutNode>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            collect_leaves(first, output);
            collect_leaves(second, output);
        }
        leaf => output.push(leaf),
    }
}

fn pane_ids(node: &LayoutNode) -> Vec<PaneId> {
    let mut leaves = Vec::new();
    collect_leaves(node, &mut leaves);
    leaves
        .into_iter()
        .filter_map(LayoutNode::leaf_pane)
        .cloned()
        .collect()
}

/// Whether `proposed` holds each leaf of `expected` exactly once and nothing else,
/// so committing it can only move existing panes, never change what one shows.
fn same_leaves(expected: &[&LayoutNode], proposed: &LayoutNode) -> bool {
    let mut current = Vec::new();
    for tree in expected {
        collect_leaves(tree, &mut current);
    }
    let mut candidate = Vec::new();
    collect_leaves(proposed, &mut candidate);
    let expected: std::collections::HashMap<_, _> = current
        .iter()
        .filter_map(|leaf| Some((leaf.leaf_pane()?, *leaf)))
        .collect();
    let mut seen = HashSet::new();
    candidate.len() == current.len()
        && candidate.iter().all(|leaf| {
            leaf.leaf_pane()
                .is_some_and(|pane| expected.get(pane) == Some(leaf) && seen.insert(pane))
        })
}

/// Keep restore and split-back records limited to panes that remain in the tab.
/// A restorable tree without any split no longer describes an arrangement.
fn forget_pane_history(tab: &mut WorkspaceTab, pane_id: &PaneId) {
    tab.previous_layout = tab
        .previous_layout
        .take()
        .and_then(|previous| remove_pane(*previous, pane_id))
        .filter(|previous| matches!(previous, LayoutNode::Split { .. }))
        .map(Box::new);
    tab.merge = tab.merge.take().and_then(|merge| {
        let TabMerge { own_layout, tabs } = *merge;
        let own_layout = own_layout.and_then(|own| remove_pane(own, pane_id));
        let tabs: Vec<_> = tabs
            .into_iter()
            .filter_map(|record| {
                Some(MergedTab {
                    layout: remove_pane(record.layout, pane_id)?,
                    ..record
                })
            })
            .collect();
        (!tabs.is_empty()).then(|| Box::new(TabMerge { own_layout, tabs }))
    });
}

/// The leaves removing `target` takes away, or `None` when it is not in the workspace.
fn target_leaves<'a>(
    workspace: &'a StoredWorkspace,
    target: &RemovalTarget,
) -> Option<Vec<&'a LayoutNode>> {
    let mut leaves = Vec::new();
    match target {
        RemovalTarget::Pane { pane_id } => {
            let tab = workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| contains_pane(&tab.layout, pane_id))?;
            collect_leaves(&tab.layout, &mut leaves);
            leaves.retain(|leaf| leaf.leaf_pane() == Some(pane_id));
        }
        RemovalTarget::Tab { tab_id } => {
            let tab = workspace
                .sessions
                .iter()
                .flat_map(|session| &session.tabs)
                .find(|tab| &tab.id == tab_id)?;
            collect_leaves(&tab.layout, &mut leaves);
        }
        RemovalTarget::Session { session_id } => {
            let session = workspace
                .sessions
                .iter()
                .find(|session| &session.id == session_id)?;
            for tab in &session.tabs {
                collect_leaves(&tab.layout, &mut leaves);
            }
        }
    }
    Some(leaves)
}

fn apply_removal(workspace: &mut StoredWorkspace, target: &RemovalTarget) {
    match target {
        RemovalTarget::Pane { pane_id } => {
            for tab in workspace
                .sessions
                .iter_mut()
                .flat_map(|session| &mut session.tabs)
            {
                if contains_pane(&tab.layout, pane_id)
                    && let Some(replacement) = remove_pane(tab.layout.clone(), pane_id)
                {
                    tab.layout = replacement;
                    forget_pane_history(tab, pane_id);
                    break;
                }
            }
        }
        RemovalTarget::Tab { tab_id } => {
            for session in &mut workspace.sessions {
                session.tabs.retain(|tab| &tab.id != tab_id);
            }
        }
        RemovalTarget::Session { session_id } => {
            workspace
                .sessions
                .retain(|session| &session.id != session_id);
        }
    }
    prune_unreferenced_surfaces(workspace);
    // Pending tab removals finish later, so their groups settle here too.
    for session in &mut workspace.sessions {
        settle_groups(session);
    }
}

fn remove_pane(node: LayoutNode, target: &PaneId) -> Option<LayoutNode> {
    match node {
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match (remove_pane(*first, target), remove_pane(*second, target)) {
            (Some(first), Some(second)) => Some(LayoutNode::Split {
                axis,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (Some(survivor), None) | (None, Some(survivor)) => Some(survivor),
            (None, None) => None,
        },
        leaf if leaf.leaf_pane() == Some(target) => None,
        leaf => Some(leaf),
    }
}

/// Drops the surfaces no tab holds.
fn prune_unreferenced_surfaces(workspace: &mut StoredWorkspace) {
    let held = crate::workspace_store::tab_surfaces(workspace);
    workspace
        .surfaces
        .retain(|surface| held.contains(&surface.id));
    workspace
        .last_directories
        .retain(|surface, _| held.contains(surface));
}

fn verify_lifetime(
    surface: &SurfaceInfo,
    expected: &ProcessLifetimeId,
    revision: u64,
) -> std::result::Result<(), ActorError> {
    if &surface.process_lifetime_id == expected {
        Ok(())
    } else {
        Err(ActorError::new(
            ErrorCode::StaleLifetime,
            format!("surface {} has a different process lifetime", surface.id),
            Some(revision),
        ))
    }
}

fn validate_label(label: &str, required: bool) -> std::result::Result<(), String> {
    if required && label.trim().is_empty() {
        Err("workspace labels must not be empty".into())
    } else if label.len() > 256 {
        Err("workspace labels must not exceed 256 bytes".into())
    } else {
        Ok(())
    }
}

fn dimensions(cols: i16, rows: i16) -> std::result::Result<(), String> {
    if !(1..=1_000).contains(&cols) || !(1..=1_000).contains(&rows) {
        Err("terminal dimensions must be between 1 and 1000".into())
    } else {
        Ok(())
    }
}

fn fingerprint(request: &MutationRequest) -> serde_json::Result<String> {
    let bytes = serde_json::to_vec(request)?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn allocate(prefix: &str, ordinal: &mut u64) -> String {
    let current = *ordinal;
    *ordinal = ordinal.saturating_add(1);
    new_id(prefix, current)
}

fn new_id(prefix: &str, ordinal: u64) -> String {
    format!(
        "{prefix}-{:x}-{:x}-{ordinal:x}",
        now_ms(),
        std::process::id()
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn queue_error<T>(error: TrySendError<T>) -> ActorError {
    match error {
        TrySendError::Full(_) => ActorError::new(ErrorCode::Busy, "workspace actor is busy", None),
        TrySendError::Disconnected(_) => disconnected(mpsc::RecvError),
    }
}

fn disconnected(_: mpsc::RecvError) -> ActorError {
    ActorError::new(ErrorCode::Internal, "workspace actor stopped", None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::{ContentTab, FolderContent, SettingsContent, SettingsSection};
    use std::time::Instant;

    fn lifecycle_consent(actor: &WorkspaceActor) -> compi_protocol::LifecycleConsent {
        let snapshot = actor.snapshot().unwrap();
        compi_protocol::LifecycleConsent {
            live_surfaces: compi_protocol::live_surface_inventory(&snapshot),
            server_id: snapshot.server_id,
            server_generation: snapshot.server_generation,
            workspace_revision: snapshot.revision,
            connected_clients: Vec::new(),
        }
    }

    #[test]
    fn shutdown_consent_rejects_new_work_and_freezes_mutations_only_after_acceptance() {
        let (actor, _effects) = WorkspaceActor::memory();
        let stopping = Arc::new(AtomicBool::new(false));
        let stale = lifecycle_consent(&actor);
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        assert_eq!(
            actor
                .conditional_stop(stale, stopping.clone())
                .unwrap_err()
                .code,
            ErrorCode::RevisionConflict
        );
        assert!(!stopping.load(Ordering::Acquire));
        let current = lifecycle_consent(&actor);
        let mut omitted_work = current.clone();
        omitted_work.live_surfaces.clear();
        assert_eq!(
            actor
                .conditional_stop(omitted_work, stopping.clone())
                .unwrap_err()
                .code,
            ErrorCode::RevisionConflict
        );
        let mut old_generation = current.clone();
        old_generation.server_generation = ServerGeneration::from("old-generation");
        assert_eq!(
            actor
                .conditional_stop(old_generation, stopping.clone())
                .unwrap_err()
                .code,
            ErrorCode::StaleGeneration
        );
        assert!(!stopping.load(Ordering::Acquire));
        actor.conditional_stop(current, stopping.clone()).unwrap();
        assert!(stopping.load(Ordering::Acquire));
        let revision = actor.snapshot().unwrap().revision;
        let error = actor
            .mutate(request(
                &actor,
                "after-stop",
                revision,
                WorkspaceMutation::CreateSession {
                    label: "Must not be created".into(),
                },
            ))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Busy);
        assert_eq!(actor.snapshot().unwrap().revision, revision);
    }

    #[test]
    fn a_flood_of_requests_never_crowds_out_an_exit() {
        let mut queued = VecDeque::new();
        let mut replies = Vec::new();
        // While a commit is pending, client requests fill the queue and overflow it.
        for index in 0..ACTOR_QUEUE + 8 {
            let (reply, receive) = mpsc::sync_channel(1);
            let mutation = MutationRequest {
                server_id: compi_protocol::ServerId::new("server"),
                expected_generation: ServerGeneration::from("generation"),
                mutation_id: MutationId::new(format!("flood-{index}")),
                expected_revision: 7,
                operation: WorkspaceMutation::CreateSession {
                    label: "Flood".into(),
                },
                launch: None,
            };
            hold(
                &mut queued,
                ActorCommand::Mutate(Box::new(mutation), reply),
                7,
            );
            replies.push(receive);
        }
        for receive in &replies[..ACTOR_QUEUE] {
            assert!(matches!(receive.try_recv(), Err(TryRecvError::Empty)));
        }
        for receive in &replies[ACTOR_QUEUE..] {
            assert_eq!(
                receive.try_recv().unwrap().unwrap_err().code,
                ErrorCode::Busy
            );
        }

        // Observations are held all the same; a later size replaces the one held.
        let surface_id = SurfaceId::new("surface-1");
        let lifetime = ProcessLifetimeId::new("lifetime-1");
        let resized = |cols| {
            ActorCommand::Observe(RuntimeObservation::Resized {
                surface_id: surface_id.clone(),
                process_lifetime_id: lifetime.clone(),
                cols,
                rows: 24,
            })
        };
        hold(&mut queued, resized(100), 7);
        hold(
            &mut queued,
            ActorCommand::Observe(RuntimeObservation::Exited {
                surface_id: surface_id.clone(),
                process_lifetime_id: lifetime.clone(),
                exit_code: 3,
            }),
            7,
        );
        hold(&mut queued, resized(120), 7);
        assert_eq!(queued.len(), ACTOR_QUEUE + 2);
        let observations: Vec<_> = queued
            .iter()
            .filter_map(|command| match command {
                ActorCommand::Observe(observation) => Some(observation),
                _ => None,
            })
            .collect();
        assert!(matches!(
            observations[..],
            [
                RuntimeObservation::Resized { cols: 120, .. },
                RuntimeObservation::Exited { exit_code: 3, .. },
            ]
        ));
    }

    #[test]
    fn a_failed_save_ends_read_only_mode_once_saving_works_again() {
        let path = std::env::temp_dir().join(format!(
            "compi-save-retry-{}-{}.json",
            std::process::id(),
            now_ms()
        ));
        let (store, workspace) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        let (actor, effects) = WorkspaceActor::start(store, workspace);
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        let create = |id: &str| {
            actor.mutate(request(
                &actor,
                id,
                actor.snapshot().unwrap().revision,
                WorkspaceMutation::CreateSession {
                    label: "Second".into(),
                },
            ))
        };

        // A folder where the save writes its temporary file makes saving fail.
        let blocker = path.with_extension("json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        assert_eq!(
            create("while-failing").unwrap_err().code,
            ErrorCode::PersistenceUnavailable
        );
        // The shell exits meanwhile: the workspace shows it, though it cannot save it.
        actor.observe(RuntimeObservation::Exited {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            exit_code: 3,
        });
        wait_for(&actor, "the exit", |workspace| {
            workspace
                .surface(&surface.id)
                .is_some_and(|shown| shown.status == SurfaceStatus::Exited)
        });

        // Once saving works again, a retry saves the workspace and requests are accepted.
        std::fs::remove_dir(&blocker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Err(error) = create("after-recovery") {
            assert_eq!(error.code, ErrorCode::PersistenceUnavailable);
            assert!(Instant::now() < deadline, "the workspace stayed read-only");
            thread::sleep(Duration::from_millis(20));
        }
        drop(actor);
        drop(effects);

        let (_, reopened) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        assert_eq!(reopened.sessions.len(), 2);
        let exited = reopened
            .surfaces
            .iter()
            .find(|shown| shown.id == surface.id)
            .unwrap();
        assert_eq!(exited.status, SurfaceStatus::Exited);
        assert_eq!(exited.exit_code, Some(3));
        let _ = std::fs::remove_file(path);
    }

    fn request(
        actor: &WorkspaceActor,
        id: &str,
        revision: u64,
        operation: WorkspaceMutation,
    ) -> MutationRequest {
        let snapshot = actor.snapshot().unwrap();
        MutationRequest {
            server_id: snapshot.server_id,
            expected_generation: snapshot.server_generation,
            mutation_id: MutationId::new(id),
            expected_revision: revision,
            operation,
            launch: None,
        }
    }

    fn wait_revision(actor: &WorkspaceActor, expected: u64) -> WorkspaceSnapshot {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let workspace = actor.snapshot().unwrap();
            if workspace.revision >= expected {
                return workspace;
            }
            assert!(
                Instant::now() < deadline,
                "workspace did not reach revision {expected}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for(
        actor: &WorkspaceActor,
        what: &str,
        done: impl Fn(&WorkspaceSnapshot) -> bool,
    ) -> WorkspaceSnapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let workspace = actor.snapshot().unwrap();
            if done(&workspace) {
                return workspace;
            }
            assert!(Instant::now() < deadline, "{what} never happened");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn tab_project(workspace: &WorkspaceSnapshot, tab_id: &TabId) -> Option<Project> {
        workspace
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find(|tab| &tab.id == tab_id)
            .and_then(|tab| tab.project.clone())
    }

    #[test]
    fn tabs_keep_the_project_they_started_in() {
        let folder = std::env::temp_dir().join(format!(
            "compi-tab-project-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let repo = folder.join("repo");
        let src = repo.join("src");
        let other = folder.join("other");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
        let in_repo = Project {
            environment: ContentEnvironment::Host,
            root: text(&repo),
        };

        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        effects.recv().unwrap();
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let created = mutate_current(
            &actor,
            "create",
            WorkspaceMutation::CreateTab {
                session_id,
                label: String::new(),
                cols: 80,
                rows: 24,
                working_directory: Some(text(&src)),
            },
        )
        .unwrap();
        let tab_id = created.affected_tabs[0].clone();
        let WorkspaceEffect::Launch(shell, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        let running = |surface: &SurfaceInfo| RuntimeObservation::Running {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        };
        actor.observe(running(&shell));
        // The tab belongs to the repository its shell started in, not to that folder.
        let started = wait_for(&actor, "the tab's project", |workspace| {
            tab_project(workspace, &tab_id).is_some()
        });
        assert_eq!(tab_project(&started, &tab_id), Some(in_repo.clone()));
        // The first tab's shell never told its folder: it has no project yet.
        assert_eq!(started.sessions[0].tabs[0].project, None);

        // A split beside it starts elsewhere; moving it to its own tab keeps the project.
        let split = mutate_current(
            &actor,
            "split",
            WorkspaceMutation::SplitPane {
                pane_id: created.affected_panes[0].clone(),
                axis: SplitAxis::Horizontal,
                cols: 80,
                rows: 24,
                working_directory: Some(text(&other)),
                geometry: split_geometry(),
            },
        )
        .unwrap();
        let WorkspaceEffect::Launch(beside, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(running(&beside));
        wait_for(&actor, "the split shell running", |workspace| {
            workspace.surface(&beside.id).unwrap().status == SurfaceStatus::Running
        });
        let detached = mutate_current(
            &actor,
            "detach",
            WorkspaceMutation::DetachPane {
                pane_id: split.affected_panes[1].clone(),
            },
        )
        .unwrap();
        let detached_tab = detached.affected_tabs[0].clone();
        assert_eq!(
            tab_project(&actor.snapshot().unwrap(), &detached_tab),
            Some(in_repo.clone())
        );

        // Changing directory never moves a tab to another project.
        actor.observe(RuntimeObservation::Directory {
            surface_id: shell.id.clone(),
            process_lifetime_id: shell.process_lifetime_id.clone(),
            directory: text(&other),
        });
        thread::sleep(Duration::from_millis(100));
        let after = actor.snapshot().unwrap();
        assert_eq!(tab_project(&after, &tab_id), Some(in_repo.clone()));
        assert_eq!(tab_project(&after, &detached_tab), Some(in_repo));
        drop(actor);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_tab_outside_git_joins_the_repository_its_shell_enters() {
        let folder = std::env::temp_dir().join(format!(
            "compi-tab-joins-{}-{}",
            std::process::id(),
            now_ms()
        ));
        if folder
            .ancestors()
            .any(|ancestor| ancestor.join(".git").exists())
        {
            return;
        }
        let repo = folder.join("repo");
        let src = repo.join("src");
        let home = folder.join("home");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
        let host = |path: &std::path::Path| Project {
            environment: ContentEnvironment::Host,
            root: text(path),
        };

        let (actor, effects) = WorkspaceActor::memory();
        let session_id = mutate_current(
            &actor,
            "workspace",
            WorkspaceMutation::CreateSession {
                label: "Work".into(),
            },
        )
        .unwrap()
        .affected_sessions[0]
            .clone();
        let created = mutate_current(
            &actor,
            "create",
            WorkspaceMutation::CreateTab {
                session_id: session_id.clone(),
                label: String::new(),
                cols: 80,
                rows: 24,
                working_directory: Some(text(&home)),
            },
        )
        .unwrap();
        let tab_id = created.affected_tabs[0].clone();
        let WorkspaceEffect::Launch(shell, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(RuntimeObservation::Running {
            surface_id: shell.id.clone(),
            process_lifetime_id: shell.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        });
        let tab = &tab_id;
        let project_is = |expected: Project| {
            move |workspace: &WorkspaceSnapshot| {
                tab_project(workspace, tab) == Some(expected.clone())
            }
        };
        let cd = |path: &std::path::Path| {
            actor.observe(RuntimeObservation::Directory {
                surface_id: shell.id.clone(),
                process_lifetime_id: shell.process_lifetime_id.clone(),
                directory: text(path),
            })
        };
        // Outside Git, the tab's folder stands in until the shell enters a repository.
        wait_for(&actor, "the home folder", project_is(host(&home)));
        cd(&src);
        wait_for(&actor, "the repository", project_is(host(&repo)));
        // Once in a repository, the tab stays there wherever its shell goes.
        cd(&home);
        thread::sleep(Duration::from_millis(100));
        assert!(project_is(host(&repo))(&actor.snapshot().unwrap()));
        // A chosen project stays, none included, wherever the shell goes.
        let other = mutate_current(
            &actor,
            "create-other",
            WorkspaceMutation::CreateTab {
                session_id,
                label: String::new(),
                cols: 80,
                rows: 24,
                working_directory: Some(text(&home)),
            },
        )
        .unwrap()
        .affected_tabs[0]
            .clone();
        let WorkspaceEffect::Launch(other_shell, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(RuntimeObservation::Running {
            surface_id: other_shell.id.clone(),
            process_lifetime_id: other_shell.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        });
        wait_for(&actor, "the other tab's home folder", |workspace| {
            tab_project(workspace, &other) == Some(host(&home))
        });
        mutate_current(
            &actor,
            "choose",
            WorkspaceMutation::SetTabProject {
                tab_id: other.clone(),
                project: None,
            },
        )
        .unwrap();
        actor.observe(RuntimeObservation::Directory {
            surface_id: other_shell.id.clone(),
            process_lifetime_id: other_shell.process_lifetime_id.clone(),
            directory: text(&src),
        });
        thread::sleep(Duration::from_millis(100));
        assert_eq!(tab_project(&actor.snapshot().unwrap(), &other), None);
        drop(actor);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn exact_retry_returns_receipt_but_changed_reuse_fails() {
        let (actor, _effects) = WorkspaceActor::memory();
        let mutation = request(
            &actor,
            "mutation-1",
            0,
            WorkspaceMutation::CreateSession {
                label: "Work".into(),
            },
        );
        let first = actor.mutate(mutation.clone()).unwrap();
        assert_eq!(actor.mutate(mutation).unwrap(), first);
        let changed = request(
            &actor,
            "mutation-1",
            1,
            WorkspaceMutation::CreateSession {
                label: "Other".into(),
            },
        );
        assert_eq!(
            actor.mutate(changed).unwrap_err().code,
            ErrorCode::MutationIdReused
        );
    }

    #[test]
    fn stale_revision_changes_nothing() {
        let (actor, _effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "mutation-1",
                0,
                WorkspaceMutation::CreateSession {
                    label: "Work".into(),
                },
            ))
            .unwrap();
        let stale = request(
            &actor,
            "mutation-2",
            0,
            WorkspaceMutation::CreateSession {
                label: "Stale".into(),
            },
        );
        assert_eq!(
            actor.mutate(stale).unwrap_err().code,
            ErrorCode::RevisionConflict
        );
        assert_eq!(actor.snapshot().unwrap().sessions.len(), 1);
    }

    fn growth_fixture(
        cols: i16,
        rows: i16,
    ) -> (WorkspaceActor, Receiver<WorkspaceEffect>, WorkspaceSnapshot) {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "growth-init",
                0,
                WorkspaceMutation::Initialize {
                    cols,
                    rows,
                    working_directory: None,
                },
            ))
            .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
        let snapshot = actor.snapshot().unwrap();
        (actor, effects, snapshot)
    }

    fn receive_launches(effects: &Receiver<WorkspaceEffect>, expected: usize) -> Vec<SurfaceInfo> {
        let mut pending = VecDeque::new();
        let mut launched = Vec::with_capacity(expected);
        while launched.len() < expected {
            match pending
                .pop_front()
                .unwrap_or_else(|| effects.recv().unwrap())
            {
                WorkspaceEffect::Batch(batch) => pending.extend(batch),
                WorkspaceEffect::Launch(surface, _) => launched.push(*surface),
                WorkspaceEffect::End { .. } => panic!("growth must only launch missing panes"),
            }
        }
        assert!(
            pending.is_empty(),
            "growth launched more shells than requested"
        );
        launched
    }

    fn balanced_growth_plan(
        count: usize,
        axis: SplitAxis,
        existing: &mut impl Iterator<Item = PaneId>,
    ) -> PlannedLayoutNode {
        if count == 1 {
            return existing
                .next()
                .map_or(PlannedLayoutNode::NewPane, |pane_id| {
                    PlannedLayoutNode::ExistingPane { pane_id }
                });
        }
        let first_count = count / 2;
        let next_axis = match axis {
            SplitAxis::Horizontal => SplitAxis::Vertical,
            SplitAxis::Vertical => SplitAxis::Horizontal,
        };
        PlannedLayoutNode::Split {
            axis,
            ratio: first_count as f32 / count as f32,
            first: Box::new(balanced_growth_plan(first_count, next_axis, existing)),
            second: Box::new(balanced_growth_plan(
                count - first_count,
                next_axis,
                existing,
            )),
        }
    }

    fn growth_operation(snapshot: &WorkspaceSnapshot, count: usize) -> WorkspaceMutation {
        let tab = &snapshot.sessions[0].tabs[0];
        WorkspaceMutation::GrowTab {
            tab_id: tab.id.clone(),
            layout: balanced_growth_plan(
                count,
                SplitAxis::Vertical,
                &mut pane_ids(&tab.layout).into_iter(),
            ),
            working_directory: Some("/preserved-launch-directory".into()),
        }
    }

    fn columns(count: usize, panes: &mut impl Iterator<Item = PaneId>) -> PlannedLayoutNode {
        let first = panes.next().map_or(PlannedLayoutNode::NewPane, |pane_id| {
            PlannedLayoutNode::ExistingPane { pane_id }
        });
        if count == 1 {
            return first;
        }
        PlannedLayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 1.0 / count as f32,
            first: Box::new(first),
            second: Box::new(columns(count - 1, panes)),
        }
    }

    #[test]
    fn atomic_growth_full_effect_queue_returns_busy_without_partial_workspace_or_launches() {
        let (actor, effects, initial) = growth_fixture(1000, 1000);
        for index in 0..EFFECT_QUEUE {
            let snapshot = actor.snapshot().unwrap();
            actor
                .mutate(request(
                    &actor,
                    &format!("fill-effect-queue-{index}"),
                    snapshot.revision,
                    WorkspaceMutation::CreateTab {
                        session_id: initial.sessions[0].id.clone(),
                        label: String::new(),
                        cols: 1000,
                        rows: 1000,
                        working_directory: None,
                    },
                ))
                .unwrap();
        }
        let before = actor.snapshot().unwrap();
        let mutation = request(
            &actor,
            "grow-queue-full",
            before.revision,
            growth_operation(&before, 100),
        );
        assert_eq!(
            actor.mutate(mutation.clone()).unwrap_err().code,
            ErrorCode::Busy
        );
        assert_eq!(actor.snapshot().unwrap(), before);
        assert!(
            actor
                .outcome(mutation.mutation_id.clone())
                .unwrap()
                .is_none()
        );
        let queued = receive_launches(&effects, EFFECT_QUEUE);
        assert!(
            queued
                .iter()
                .all(|surface| before.surface(&surface.id) == Some(surface))
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        let receipt = actor.mutate(mutation).unwrap();
        let created = receive_launches(&effects, 99);
        assert_eq!(receipt.revision, before.revision + 1);
        assert_eq!(receipt.affected_panes.len(), 100);
        assert!(created.iter().all(|surface| {
            before.surface(&surface.id).is_none() && receipt.affected_surfaces.contains(&surface.id)
        }));
    }

    #[test]
    fn atomic_growth_above_effect_queue_capacity_keeps_runtime_feedback_live() {
        let (actor, effects, initial) = growth_fixture(1000, 1000);
        let worker_actor = actor.clone();
        let worker = thread::spawn(move || {
            let mut pending = VecDeque::new();
            let mut launched = Vec::new();
            for _ in 0..99 {
                let surface = loop {
                    let effect = pending.pop_front().unwrap_or_else(|| {
                        effects
                            .recv_timeout(Duration::from_secs(5))
                            .expect("growth dispatch stalled")
                    });
                    match effect {
                        WorkspaceEffect::Batch(batch) => pending.extend(batch),
                        WorkspaceEffect::Launch(surface, _) => break surface,
                        WorkspaceEffect::End { .. } => panic!("unexpected cleanup"),
                    }
                };
                // Surface::spawn asks for a snapshot and reports Running. Both
                // callbacks must work while the transaction dispatches its batch.
                worker_actor.snapshot().unwrap();
                worker_actor.observe(RuntimeObservation::Running {
                    surface_id: surface.id.clone(),
                    process_lifetime_id: surface.process_lifetime_id.clone(),
                    working_directory: None,
                    distribution: None,
                });
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let snapshot = worker_actor.snapshot().unwrap();
                    if snapshot
                        .surface(&surface.id)
                        .is_some_and(|info| info.status == SurfaceStatus::Running)
                    {
                        break;
                    }
                    assert!(Instant::now() < deadline, "runtime observation stalled");
                    thread::sleep(Duration::from_millis(1));
                }
                launched.push(surface.id);
            }
            launched
        });
        let mutation = request(
            &actor,
            "grow-hundred",
            initial.revision,
            growth_operation(&initial, 100),
        );
        let mutation_actor = actor.clone();
        let (reply, receive) = mpsc::sync_channel(1);
        let mutation_worker = thread::spawn(move || {
            reply.send(mutation_actor.mutate(mutation)).unwrap();
        });
        let receipt = receive
            .recv_timeout(Duration::from_secs(5))
            .expect("growth blocked the actor on runtime feedback")
            .unwrap();
        mutation_worker.join().unwrap();
        let launched = worker.join().unwrap();
        let final_snapshot = actor.snapshot().unwrap();
        assert_eq!(receipt.revision, initial.revision + 1);
        assert_eq!(receipt.affected_panes.len(), 100);
        assert_eq!(receipt.affected_surfaces.len(), 100);
        assert_eq!(final_snapshot.surfaces.len(), 100);
        assert!(launched.into_iter().all(|id| {
            receipt.affected_surfaces.contains(&id)
                && final_snapshot
                    .surface(&id)
                    .is_some_and(|surface| surface.status == SurfaceStatus::Running)
        }));
        assert_eq!(
            final_snapshot.surface(&initial.surfaces[0].id),
            Some(&initial.surfaces[0])
        );
    }

    #[test]
    fn atomic_growth_reports_all_ids_in_one_revision_and_preserves_existing_processes() {
        let (actor, effects, initial) = growth_fixture(80, 24);
        let receipt = actor
            .mutate(request(
                &actor,
                "grow-four",
                initial.revision,
                growth_operation(&initial, 4),
            ))
            .unwrap();
        let four = actor.snapshot().unwrap();
        assert_eq!(receipt.revision, initial.revision + 1);
        assert_eq!(four.revision, receipt.revision);
        assert_eq!(
            receipt.affected_sessions,
            vec![initial.sessions[0].id.clone()]
        );
        assert_eq!(
            receipt.affected_tabs,
            vec![initial.sessions[0].tabs[0].id.clone()]
        );
        assert_eq!(
            receipt.affected_panes,
            pane_ids(&four.sessions[0].tabs[0].layout)
        );
        assert_eq!(receipt.affected_panes.len(), 4);
        assert_eq!(four.surfaces.len(), 4);
        assert_eq!(
            four.surface(&initial.surfaces[0].id),
            Some(&initial.surfaces[0])
        );
        let mut launched = HashSet::new();
        for surface in receive_launches(&effects, 3) {
            assert_eq!(
                surface.launch.working_directory.as_deref(),
                Some("/preserved-launch-directory")
            );
            assert!(receipt.affected_surfaces.contains(&surface.id));
            assert_eq!(four.surface(&surface.id), Some(&surface));
            assert!(launched.insert(surface.id));
        }
        assert_eq!(
            receipt.affected_surfaces.iter().collect::<HashSet<_>>(),
            four.surfaces.iter().map(|surface| &surface.id).collect()
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        let next = actor
            .mutate(request(
                &actor,
                "grow-six",
                four.revision,
                growth_operation(&four, 6),
            ))
            .unwrap();
        let six = actor.snapshot().unwrap();
        assert_eq!(six.revision, four.revision + 1);
        assert_eq!(next.affected_panes.len(), 6);
        for surface in &four.surfaces {
            assert_eq!(six.surface(&surface.id), Some(surface));
        }
        let mut old_leaves = Vec::new();
        let mut new_leaves = Vec::new();
        collect_leaves(&four.sessions[0].tabs[0].layout, &mut old_leaves);
        collect_leaves(&six.sessions[0].tabs[0].layout, &mut new_leaves);
        assert!(
            old_leaves
                .into_iter()
                .all(|leaf| new_leaves.contains(&leaf))
        );
        for surface in receive_launches(&effects, 2) {
            assert!(four.surface(&surface.id).is_none());
        }
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn atomic_growth_preflights_late_layout_and_geometry_errors_without_launching() {
        let (actor, effects, initial) = growth_fixture(80, 24);
        let mut invalid = growth_operation(&initial, 4);
        let WorkspaceMutation::GrowTab {
            layout: PlannedLayoutNode::Split { second, .. },
            ..
        } = &mut invalid
        else {
            unreachable!();
        };
        let PlannedLayoutNode::Split { ratio, .. } = &mut **second else {
            unreachable!();
        };
        *ratio = 0.0;
        assert_eq!(
            actor
                .mutate(request(&actor, "grow-bad-ratio", initial.revision, invalid))
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(actor.snapshot().unwrap(), initial);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        assert!(
            actor
                .outcome(MutationId::from("grow-bad-ratio"))
                .unwrap()
                .is_none()
        );

        let too_small = WorkspaceMutation::GrowTab {
            tab_id: initial.sessions[0].tabs[0].id.clone(),
            layout: PlannedLayoutNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.1,
                first: Box::new(PlannedLayoutNode::NewPane),
                second: Box::new(PlannedLayoutNode::ExistingPane {
                    pane_id: pane_ids(&initial.sessions[0].tabs[0].layout)[0].clone(),
                }),
            },
            working_directory: None,
        };
        assert_eq!(
            actor
                .mutate(request(
                    &actor,
                    "grow-too-small",
                    initial.revision,
                    too_small
                ))
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(actor.snapshot().unwrap(), initial);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn atomic_growth_refuses_excess_and_never_removes_existing_panes() {
        let (actor, effects, initial) = growth_fixture(1000, 1000);
        let error = actor
            .mutate(request(
                &actor,
                "grow-excess",
                initial.revision,
                growth_operation(&initial, MAX_TAB_PANES * 2),
            ))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("at most"));
        assert_eq!(actor.snapshot().unwrap(), initial);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        let remove_existing = WorkspaceMutation::GrowTab {
            tab_id: initial.sessions[0].tabs[0].id.clone(),
            layout: PlannedLayoutNode::NewPane,
            working_directory: None,
        };
        assert_eq!(
            actor
                .mutate(request(
                    &actor,
                    "grow-omits-existing",
                    initial.revision,
                    remove_existing
                ))
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(actor.snapshot().unwrap(), initial);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn atomic_growth_does_not_treat_unresized_original_pane_as_extra_tab_space() {
        let (actor, effects, initial) = growth_fixture(80, 24);
        let operation = |snapshot: &WorkspaceSnapshot, count| WorkspaceMutation::GrowTab {
            tab_id: snapshot.sessions[0].tabs[0].id.clone(),
            layout: columns(
                count,
                &mut pane_ids(&snapshot.sessions[0].tabs[0].layout).into_iter(),
            ),
            working_directory: None,
        };
        actor
            .mutate(request(
                &actor,
                "grow-two-unresized",
                initial.revision,
                operation(&initial, 2),
            ))
            .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
        let before = actor.snapshot().unwrap();
        // No resize observation has arrived for the original 80-column pane.
        assert_eq!(before.surface(&initial.surfaces[0].id).unwrap().cols, 80);
        assert_eq!(
            actor
                .mutate(request(
                    &actor,
                    "grow-four-unresized",
                    before.revision,
                    operation(&before, 4),
                ))
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(actor.snapshot().unwrap(), before);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn atomic_growth_retains_valid_rounded_three_column_layout_after_measured_resizes() {
        let (actor, effects, initial) = growth_fixture(63, 24);
        let operation = |snapshot: &WorkspaceSnapshot| WorkspaceMutation::GrowTab {
            tab_id: snapshot.sessions[0].tabs[0].id.clone(),
            layout: columns(
                3,
                &mut pane_ids(&snapshot.sessions[0].tabs[0].layout).into_iter(),
            ),
            working_directory: None,
        };
        actor
            .mutate(request(
                &actor,
                "rounded-columns",
                initial.revision,
                operation(&initial),
            ))
            .unwrap();
        let launched = receive_launches(&effects, 2);
        assert_eq!(
            launched
                .iter()
                .map(|surface| surface.cols)
                .collect::<Vec<_>>(),
            vec![20, 21]
        );
        let created = actor.snapshot().unwrap();
        actor.observe(RuntimeObservation::Resized {
            surface_id: initial.surfaces[0].id.clone(),
            process_lifetime_id: initial.surfaces[0].process_lifetime_id.clone(),
            cols: 20,
            rows: 24,
        });
        let measured = wait_revision(&actor, created.revision + 1);
        let receipt = actor
            .mutate(request(
                &actor,
                "rounded-columns-again",
                measured.revision,
                operation(&measured),
            ))
            .unwrap();
        let repeated = actor.snapshot().unwrap();
        assert_eq!(receipt.revision, measured.revision + 1);
        assert_eq!(repeated.sessions, measured.sessions);
        assert_eq!(repeated.surfaces, measured.surfaces);
        assert_eq!(
            receipt.affected_panes,
            pane_ids(&measured.sessions[0].tabs[0].layout)
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn atomic_growth_stale_revision_has_no_shell_or_workspace_effects() {
        let (actor, effects, initial) = growth_fixture(80, 24);
        assert_eq!(
            actor
                .mutate(request(
                    &actor,
                    "grow-stale",
                    initial.revision - 1,
                    growth_operation(&initial, 4),
                ))
                .unwrap_err()
                .code,
            ErrorCode::RevisionConflict
        );
        assert_eq!(actor.snapshot().unwrap(), initial);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        assert!(
            actor
                .outcome(MutationId::from("grow-stale"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn split_creates_complete_tree_before_launch_effect() {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let _ = effects.recv().unwrap();
        let workspace = actor.snapshot().unwrap();
        let pane_id = match &workspace.sessions[0].tabs[0].layout {
            LayoutNode::Pane { pane_id, .. } => pane_id.clone(),
            _ => unreachable!(),
        };
        actor
            .mutate(request(
                &actor,
                "split",
                workspace.revision,
                WorkspaceMutation::SplitPane {
                    pane_id,
                    axis: SplitAxis::Horizontal,
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                    geometry: compi_protocol::SplitGeometry {
                        width: 800.0,
                        height: 480.0,
                        min_width: 160.0,
                        min_height: 80.0,
                        divider: 4.0,
                    },
                },
            ))
            .unwrap();
        assert!(matches!(
            actor.snapshot().unwrap().sessions[0].tabs[0].layout,
            LayoutNode::Split { .. }
        ));
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
    }

    #[test]
    fn detach_preserves_nested_survivors_and_running_surface_in_durable_shape() {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "detach-init",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let initial = actor.snapshot().unwrap();
        let LayoutNode::Pane { pane_id: a, .. } = &initial.sessions[0].tabs[0].layout else {
            panic!("expected initial leaf");
        };
        let a = a.clone();
        let split = |id: &str, pane_id: PaneId| {
            actor
                .mutate(request(
                    &actor,
                    id,
                    actor.snapshot().unwrap().revision,
                    WorkspaceMutation::SplitPane {
                        pane_id,
                        axis: SplitAxis::Horizontal,
                        cols: 80,
                        rows: 24,
                        working_directory: None,
                        geometry: compi_protocol::SplitGeometry {
                            width: 800.0,
                            height: 480.0,
                            min_width: 160.0,
                            min_height: 80.0,
                            divider: 4.0,
                        },
                    },
                ))
                .unwrap()
                .affected_panes[1]
                .clone()
        };
        let b = split("detach-root", a.clone());
        let c = split("detach-left", a.clone());
        let d = split("detach-right", b.clone());
        for (id, path, ratio) in [
            ("detach-ratio-root", vec![], 0.63),
            ("detach-ratio-left", vec![false], 0.27),
            ("detach-ratio-right", vec![true], 0.71),
        ] {
            actor
                .mutate(request(
                    &actor,
                    id,
                    actor.snapshot().unwrap().revision,
                    WorkspaceMutation::SetSplitRatio {
                        tab_id: initial.sessions[0].tabs[0].id.clone(),
                        path,
                        ratio,
                    },
                ))
                .unwrap();
        }
        for _ in 0..3 {
            assert!(matches!(
                effects.recv().unwrap(),
                WorkspaceEffect::Launch(_, _)
            ));
        }
        let WorkspaceEffect::Launch(detached_surface, _) = effects.recv().unwrap() else {
            panic!("expected detached pane launch");
        };
        let revision = actor.snapshot().unwrap().revision;
        actor.observe(RuntimeObservation::Running {
            surface_id: detached_surface.id.clone(),
            process_lifetime_id: detached_surface.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        });
        let before = wait_revision(&actor, revision + 1);
        let receipt = actor
            .mutate(request(
                &actor,
                "detach-leaf",
                before.revision,
                WorkspaceMutation::DetachPane { pane_id: d.clone() },
            ))
            .unwrap();
        let after = actor.snapshot().unwrap();
        let session = &after.sessions[0];
        assert_eq!(after.revision, before.revision + 1);
        assert_eq!(session.tabs.len(), 2);
        assert_eq!(receipt.revision, after.revision);
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_sessions, vec![session.id.clone()]);
        assert_eq!(
            receipt.affected_tabs,
            vec![session.tabs[1].id.clone(), session.tabs[0].id.clone()]
        );
        assert_eq!(receipt.affected_panes, vec![d.clone()]);
        assert_eq!(receipt.affected_surfaces, vec![detached_surface.id.clone()]);
        assert_eq!(session.tabs[0].id, before.sessions[0].tabs[0].id);
        assert!(session.tabs[1].label.is_empty());
        assert!(matches!(
            &session.tabs[1].layout,
            LayoutNode::Pane { pane_id, surface_id, view: None }
                if pane_id == &d && surface_id == &detached_surface.id
        ));
        let LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: root_ratio,
            first,
            second,
        } = &session.tabs[0].layout
        else {
            panic!("expected surviving root split");
        };
        assert_eq!(*root_ratio, 0.63);
        assert!(matches!(&**second, LayoutNode::Pane { pane_id, .. } if pane_id == &b));
        let LayoutNode::Split {
            ratio: left_ratio,
            first: left_first,
            second: left_second,
            ..
        } = &**first
        else {
            panic!("expected surviving nested split");
        };
        assert_eq!(*left_ratio, 0.27);
        assert!(matches!(&**left_first, LayoutNode::Pane { pane_id, .. } if pane_id == &a));
        assert!(matches!(&**left_second, LayoutNode::Pane { pane_id, .. } if pane_id == &c));
        assert_eq!(after.surfaces, before.surfaces);
        assert_eq!(
            after.surface(&detached_surface.id).unwrap().status,
            SurfaceStatus::Running
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        let stored = StoredWorkspace {
            server_id: after.server_id.clone(),
            revision: after.revision,
            initialized: after.initialized,
            sessions: after.sessions.clone(),
            surfaces: after.surfaces.clone(),
            receipts: vec![receipt],
            pending_removals: vec![],
            recovery_message: after.recovery_message.clone(),
            last_directories: Default::default(),
            chosen_projects: Default::default(),
        };
        let path = std::env::temp_dir().join(format!(
            "compi-detach-{}-{}.json",
            std::process::id(),
            now_ms()
        ));
        let (store, _) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        store.commit(&stored).unwrap();
        let (_, reopened) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        assert_eq!(reopened.sessions, stored.sessions);
        assert_eq!(reopened.receipts, stored.receipts);
        assert_eq!(reopened.server_id, stored.server_id);
        assert_eq!(reopened.surfaces.len(), stored.surfaces.len());
        for (restored, original) in reopened.surfaces.iter().zip(&stored.surfaces) {
            assert_eq!(restored.id, original.id);
            assert_eq!(restored.process_lifetime_id, original.process_lifetime_id);
            assert_eq!(restored.status, SurfaceStatus::Lost);
        }
        std::fs::remove_file(path).unwrap();

        let survivor = actor
            .mutate(request(
                &actor,
                "detach-survivor",
                after.revision,
                WorkspaceMutation::DetachPane { pane_id: b.clone() },
            ))
            .unwrap();
        let collapsed = actor.snapshot().unwrap();
        assert_eq!(survivor.revision, collapsed.revision);
        assert_eq!(collapsed.sessions[0].tabs.len(), 3);
        assert!(matches!(
            &collapsed.sessions[0].tabs[0].layout,
            LayoutNode::Split { ratio, .. } if *ratio == 0.27
        ));
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        let refused = actor
            .mutate(request(
                &actor,
                "detach-single",
                collapsed.revision,
                WorkspaceMutation::DetachPane { pane_id: d },
            ))
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(actor.snapshot().unwrap(), collapsed);
    }

    #[test]
    fn arrange_only_permutes_existing_panes_and_keeps_a_restorable_tree() {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "arrange-init",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let initial = actor.snapshot().unwrap();
        let tab_id = initial.sessions[0].tabs[0].id.clone();
        let LayoutNode::Pane { pane_id: a, .. } = &initial.sessions[0].tabs[0].layout else {
            panic!("expected initial leaf");
        };
        let split = |id: &str, pane_id: PaneId| {
            actor
                .mutate(request(
                    &actor,
                    id,
                    actor.snapshot().unwrap().revision,
                    WorkspaceMutation::SplitPane {
                        pane_id,
                        axis: SplitAxis::Horizontal,
                        cols: 80,
                        rows: 24,
                        working_directory: None,
                        geometry: compi_protocol::SplitGeometry {
                            width: 800.0,
                            height: 480.0,
                            min_width: 160.0,
                            min_height: 80.0,
                            divider: 4.0,
                        },
                    },
                ))
                .unwrap()
                .affected_panes[1]
                .clone()
        };
        let b = split("arrange-split-b", a.clone());
        let c = split("arrange-split-c", b.clone());
        let mut launched = Vec::new();
        for _ in 0..3 {
            let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
                panic!("expected launch");
            };
            launched.push(surface);
        }
        let before = actor.snapshot().unwrap();
        let tree = before.sessions[0].tabs[0].layout.clone();
        let leaf = |pane: &PaneId| leaf_node(&tree, pane);
        let node = |axis, ratio, first: LayoutNode, second: LayoutNode| LayoutNode::Split {
            axis,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        };
        let arrange = |id: &str, revision: u64, layout: LayoutNode| {
            actor.mutate(request(
                &actor,
                id,
                revision,
                WorkspaceMutation::ArrangeTab {
                    tab_id: tab_id.clone(),
                    layout,
                },
            ))
        };

        // Missing, duplicated, foreign, and mismatched leaves are all refused.
        let foreign_surface = LayoutNode::terminal(c.clone(), launched[0].id.clone());
        let unknown = LayoutNode::terminal(PaneId::new("pane-unknown"), launched[2].id.clone());
        for (id, layout) in [
            (
                "arrange-missing",
                node(SplitAxis::Vertical, 0.5, leaf(a), leaf(&b)),
            ),
            (
                "arrange-duplicate",
                node(
                    SplitAxis::Vertical,
                    0.5,
                    leaf(a),
                    node(SplitAxis::Vertical, 0.5, leaf(&b), leaf(&b)),
                ),
            ),
            (
                "arrange-foreign",
                node(
                    SplitAxis::Vertical,
                    0.5,
                    leaf(a),
                    node(SplitAxis::Vertical, 0.5, leaf(&b), foreign_surface),
                ),
            ),
            (
                "arrange-unknown",
                node(
                    SplitAxis::Vertical,
                    0.5,
                    leaf(a),
                    node(SplitAxis::Vertical, 0.5, leaf(&b), unknown),
                ),
            ),
            (
                "arrange-ratio",
                node(
                    SplitAxis::Vertical,
                    1.0,
                    leaf(&c),
                    node(SplitAxis::Horizontal, 0.5, leaf(a), leaf(&b)),
                ),
            ),
        ] {
            let error = arrange(id, before.revision, layout).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}");
            assert_eq!(actor.snapshot().unwrap(), before, "{id}");
        }

        let arranged = node(
            SplitAxis::Vertical,
            0.4,
            leaf(&c),
            node(SplitAxis::Horizontal, 0.5, leaf(a), leaf(&b)),
        );
        let receipt = arrange("arrange-apply", before.revision, arranged.clone()).unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_tabs, vec![tab_id.clone()]);
        assert_eq!(
            receipt.affected_panes,
            vec![c.clone(), a.clone(), b.clone()]
        );
        let after = actor.snapshot().unwrap();
        assert_eq!(after.sessions[0].tabs[0].layout, arranged);
        assert_eq!(
            after.sessions[0].tabs[0].previous_layout.as_deref(),
            Some(&tree)
        );
        // Same surfaces and lifetimes; no process was launched or ended.
        assert_eq!(after.surfaces, before.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        // Re-applying the current tree keeps the restorable one.
        let unchanged = arrange("arrange-same", after.revision, arranged.clone()).unwrap();
        assert_eq!(unchanged.operation_state, "unchanged");
        assert_eq!(
            actor.snapshot().unwrap().sessions[0].tabs[0]
                .previous_layout
                .as_deref(),
            Some(&tree)
        );

        // Detaching a pane drops it from the restorable tree too.
        actor
            .mutate(request(
                &actor,
                "arrange-detach",
                actor.snapshot().unwrap().revision,
                WorkspaceMutation::DetachPane { pane_id: b.clone() },
            ))
            .unwrap();
        let detached = actor.snapshot().unwrap();
        let previous = detached.sessions[0].tabs[0]
            .previous_layout
            .as_deref()
            .unwrap();
        assert_eq!(pane_ids(previous), vec![a.clone(), c.clone()]);
        assert!(detached.sessions[0].tabs[1].previous_layout.is_none());
        crate::workspace_store::validate(&StoredWorkspace {
            server_id: detached.server_id.clone(),
            revision: detached.revision,
            initialized: detached.initialized,
            sessions: detached.sessions.clone(),
            surfaces: detached.surfaces.clone(),
            receipts: vec![],
            pending_removals: vec![],
            recovery_message: None,
            last_directories: Default::default(),
            chosen_projects: Default::default(),
        })
        .unwrap();

        // Removing a live pane holds every mutation, arrangements included,
        // until cleanup, then forgets a restorable tree that no longer splits.
        let a_surface = &launched[0];
        actor
            .mutate(request(
                &actor,
                "arrange-remove",
                detached.revision,
                WorkspaceMutation::RemovePane { pane_id: a.clone() },
            ))
            .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::End { .. }
        ));
        let ending = actor.snapshot().unwrap();
        let busy = arrange(
            "arrange-busy",
            ending.revision,
            ending.sessions[0].tabs[0].layout.clone(),
        )
        .unwrap_err();
        assert_eq!(busy.code, ErrorCode::Busy);
        actor.observe(RuntimeObservation::Exited {
            surface_id: a_surface.id.clone(),
            process_lifetime_id: a_surface.process_lifetime_id.clone(),
            exit_code: 0,
        });
        let removed = wait_revision(&actor, ending.revision + 1);
        assert!(matches!(
            &removed.sessions[0].tabs[0].layout,
            LayoutNode::Pane { pane_id, .. } if pane_id == &c
        ));
        assert!(removed.sessions[0].tabs[0].previous_layout.is_none());
    }

    #[test]
    fn merged_tabs_keep_their_shells_and_split_back_into_the_original_tabs() {
        let (actor, effects) = WorkspaceActor::memory();
        let mutate = |id: &str, operation: WorkspaceMutation| {
            actor.mutate(request(
                &actor,
                id,
                actor.snapshot().unwrap().revision,
                operation,
            ))
        };
        mutate(
            "merge-init",
            WorkspaceMutation::Initialize {
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        )
        .unwrap();
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let create = |id: &str, label: &str| {
            mutate(
                id,
                WorkspaceMutation::CreateTab {
                    session_id: session_id.clone(),
                    label: label.into(),
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            )
            .unwrap()
        };
        let b_receipt = create("merge-tab-b", "build");
        let b_split = mutate(
            "merge-split-b",
            WorkspaceMutation::SplitPane {
                pane_id: b_receipt.affected_panes[0].clone(),
                axis: SplitAxis::Vertical,
                cols: 80,
                rows: 24,
                working_directory: None,
                geometry: compi_protocol::SplitGeometry {
                    width: 800.0,
                    height: 480.0,
                    min_width: 160.0,
                    min_height: 80.0,
                    divider: 4.0,
                },
            },
        )
        .unwrap();
        let c_receipt = create("merge-tab-c", "logs");
        for _ in 0..4 {
            assert!(matches!(
                effects.recv().unwrap(),
                WorkspaceEffect::Launch(_, _)
            ));
        }
        let before = actor.snapshot().unwrap();
        let tabs = before.sessions[0].tabs.clone();
        let (a_tab, b_tab, c_tab) = (&tabs[0], &tabs[1], &tabs[2]);
        let (b, b2, c) = (
            b_receipt.affected_panes[0].clone(),
            b_split.affected_panes[1].clone(),
            c_receipt.affected_panes[0].clone(),
        );
        let leaf = |pane: &PaneId| {
            let tree = tabs
                .iter()
                .map(|tab| &tab.layout)
                .find(|tree| contains_pane(tree, pane))
                .unwrap();
            leaf_node(tree, pane)
        };
        let node = |axis, first: LayoutNode, second: LayoutNode| LayoutNode::Split {
            axis,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        let a = pane_ids(&a_tab.layout)[0].clone();
        let merged = node(
            SplitAxis::Horizontal,
            leaf(&a),
            node(
                SplitAxis::Vertical,
                leaf(&c),
                node(SplitAxis::Horizontal, leaf(&b), leaf(&b2)),
            ),
        );
        let merge = |id: &str, sources: Vec<TabId>, layout: LayoutNode| {
            mutate(
                id,
                WorkspaceMutation::MergeTabs {
                    tab_id: a_tab.id.clone(),
                    sources,
                    layout,
                },
            )
        };

        // Empty, self, duplicate, cross-workspace, and incomplete merges change nothing.
        mutate(
            "merge-other-session",
            WorkspaceMutation::CreateSession {
                label: "Other".into(),
            },
        )
        .unwrap();
        let other_session = actor.snapshot().unwrap().sessions[1].id.clone();
        let foreign = mutate(
            "merge-foreign-tab",
            WorkspaceMutation::CreateTab {
                session_id: other_session,
                label: "elsewhere".into(),
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        )
        .unwrap()
        .affected_tabs[0]
            .clone();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
        let ready = actor.snapshot().unwrap();
        for (id, sources, layout) in [
            ("merge-none", vec![], merged.clone()),
            ("merge-self", vec![a_tab.id.clone()], merged.clone()),
            (
                "merge-duplicate",
                vec![b_tab.id.clone(), b_tab.id.clone(), c_tab.id.clone()],
                merged.clone(),
            ),
            (
                "merge-foreign",
                vec![b_tab.id.clone(), c_tab.id.clone(), foreign.clone()],
                merged.clone(),
            ),
            (
                "merge-incomplete",
                vec![b_tab.id.clone(), c_tab.id.clone()],
                node(SplitAxis::Horizontal, leaf(&a), leaf(&c)),
            ),
        ] {
            let error = merge(id, sources, layout).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}");
            assert_eq!(actor.snapshot().unwrap(), ready, "{id}");
        }

        let receipt = merge(
            "merge-apply",
            vec![c_tab.id.clone(), b_tab.id.clone()],
            merged.clone(),
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        let after = actor.snapshot().unwrap();
        let tab = &after.sessions[0].tabs;
        assert_eq!(tab.len(), 1);
        assert_eq!(tab[0].id, a_tab.id);
        assert_eq!(tab[0].layout, merged);
        assert!(tab[0].previous_layout.is_none());
        let record = tab[0].merge.as_deref().unwrap();
        assert_eq!(record.own_layout.as_ref(), Some(&a_tab.layout));
        assert_eq!(
            record
                .tabs
                .iter()
                .map(|tab| (tab.id.clone(), tab.label.as_str(), tab.index))
                .collect::<Vec<_>>(),
            vec![
                (b_tab.id.clone(), "build", 1),
                (c_tab.id.clone(), "logs", 2)
            ]
        );
        assert_eq!(after.surfaces, ready.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        // Arranging the merged tab keeps the split-back record; detaching a
        // pane removes it from the recorded original tab.
        mutate(
            "merge-arrange",
            WorkspaceMutation::ArrangeTab {
                tab_id: a_tab.id.clone(),
                layout: node(
                    SplitAxis::Vertical,
                    leaf(&b),
                    node(
                        SplitAxis::Vertical,
                        leaf(&b2),
                        node(SplitAxis::Vertical, leaf(&c), leaf(&a)),
                    ),
                ),
            },
        )
        .unwrap();
        let detached_tab = mutate(
            "merge-detach",
            WorkspaceMutation::DetachPane {
                pane_id: b2.clone(),
            },
        )
        .unwrap()
        .affected_tabs[0]
            .clone();
        let detached = actor.snapshot().unwrap();
        let record = detached.sessions[0].tabs[0].merge.as_deref().unwrap();
        assert_eq!(record.tabs[0].layout, leaf(&b));

        mutate(
            "merge-split",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: a_tab.id.clone(),
            },
        )
        .unwrap();
        let split = actor.snapshot().unwrap();
        let restored: Vec<_> = split.sessions[0]
            .tabs
            .iter()
            .map(|tab| (tab.id.clone(), tab.label.clone(), tab.layout.clone()))
            .collect();
        assert_eq!(
            restored,
            vec![
                (a_tab.id.clone(), a_tab.label.clone(), a_tab.layout.clone()),
                (b_tab.id.clone(), "build".into(), leaf(&b)),
                (c_tab.id.clone(), "logs".into(), c_tab.layout.clone()),
                (detached_tab, String::new(), leaf(&b2)),
            ]
        );
        assert!(split.sessions[0].tabs.iter().all(|tab| tab.merge.is_none()));
        assert_eq!(split.surfaces, ready.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        let refused = mutate(
            "merge-split-again",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: a_tab.id.clone(),
            },
        )
        .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);

        // Merging a merged tab flattens both records, so one split restores all.
        mutate(
            "merge-nested-inner",
            WorkspaceMutation::MergeTabs {
                tab_id: c_tab.id.clone(),
                sources: vec![b_tab.id.clone()],
                layout: node(SplitAxis::Horizontal, leaf(&c), leaf(&b)),
            },
        )
        .unwrap();
        merge(
            "merge-nested-outer",
            vec![c_tab.id.clone()],
            node(
                SplitAxis::Vertical,
                leaf(&a),
                node(SplitAxis::Horizontal, leaf(&c), leaf(&b)),
            ),
        )
        .unwrap();
        mutate(
            "merge-nested-split",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: a_tab.id.clone(),
            },
        )
        .unwrap();
        let nested = actor.snapshot().unwrap();
        let ids: Vec<_> = nested.sessions[0]
            .tabs
            .iter()
            .map(|tab| tab.id.clone())
            .collect();
        assert!(ids.contains(&b_tab.id) && ids.contains(&c_tab.id));
        let stored = StoredWorkspace {
            server_id: nested.server_id.clone(),
            revision: nested.revision,
            initialized: nested.initialized,
            sessions: nested.sessions.clone(),
            surfaces: nested.surfaces.clone(),
            receipts: vec![],
            pending_removals: vec![],
            recovery_message: None,
            last_directories: Default::default(),
            chosen_projects: Default::default(),
        };
        crate::workspace_store::validate(&stored).unwrap();
    }

    #[test]
    fn old_lifetime_observation_is_ignored_after_restart() {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(RuntimeObservation::Failed {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            error: "launch failed".into(),
        });
        thread::sleep(Duration::from_millis(30));
        let failed = actor.snapshot().unwrap();
        actor
            .mutate(request(
                &actor,
                "restart",
                failed.revision,
                WorkspaceMutation::RestartSurface {
                    surface_id: surface.id.clone(),
                    expected_lifetime: surface.process_lifetime_id.clone(),
                    cols: 80,
                    rows: 24,
                },
            ))
            .unwrap();
        let restarted = actor
            .snapshot()
            .unwrap()
            .surface(&surface.id)
            .unwrap()
            .clone();
        actor.observe(RuntimeObservation::Exited {
            surface_id: surface.id,
            process_lifetime_id: surface.process_lifetime_id,
            exit_code: 0,
        });
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            actor
                .snapshot()
                .unwrap()
                .surface(&restarted.id)
                .unwrap()
                .status,
            SurfaceStatus::Starting
        );
    }

    #[test]
    fn lost_shell_restarts_in_its_last_reported_directory() {
        let path = std::env::temp_dir().join(format!(
            "compi-last-directory-{}-{}.json",
            std::process::id(),
            now_ms()
        ));
        let (store, workspace) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        let (actor, effects) = WorkspaceActor::start(store, workspace);
        let initialize = request(
            &actor,
            "initialize",
            0,
            WorkspaceMutation::Initialize {
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        );
        let initialized = actor.mutate(initialize.clone()).unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        let observe_directory = |directory: &str| {
            actor.observe(RuntimeObservation::Directory {
                surface_id: surface.id.clone(),
                process_lifetime_id: surface.process_lifetime_id.clone(),
                directory: directory.into(),
            });
        };
        // An existing directory, so the resume check passes on every platform.
        let project = std::env::temp_dir().to_string_lossy().into_owned();
        observe_directory("/home/me/first");
        observe_directory(&project);
        // A mutation waits behind both observation commits. Replaying the same request
        // returns its receipt without writing the manifest or advancing the revision.
        assert_eq!(actor.mutate(initialize).unwrap(), initialized);
        assert_eq!(actor.snapshot().unwrap().revision, initialized.revision);
        drop(actor);
        drop(effects);

        // Reopen the real manifest, independently of the actor that saved it.
        let (store, reopened) = WorkspaceStore::open_path(path.clone(), &[]).unwrap();
        assert_eq!(reopened.last_directories.get(&surface.id), Some(&project));
        assert_eq!(reopened.surfaces[0].status, SurfaceStatus::Lost);
        let (actor, effects) = WorkspaceActor::start(store, reopened);
        // The tab saved without a project gets one from the shell's last directory.
        let lost = wait_for(&actor, "the restored tab's project", |workspace| {
            workspace.sessions[0].tabs[0].project.is_some()
        });
        actor
            .mutate(request(
                &actor,
                "restart-lost",
                lost.revision,
                WorkspaceMutation::RestartSurface {
                    surface_id: surface.id.clone(),
                    expected_lifetime: surface.process_lifetime_id.clone(),
                    cols: 80,
                    rows: 24,
                },
            ))
            .unwrap();
        let WorkspaceEffect::Launch(launched, _) = effects.recv().unwrap() else {
            panic!("restarting the lost shell must launch only that shell");
        };
        assert_eq!(launched.id, surface.id);
        assert_ne!(launched.process_lifetime_id, surface.process_lifetime_id);
        assert_eq!(
            launched.launch.working_directory.as_deref(),
            Some(project.as_str())
        );
        // The recorded launch is where this shell now started.
        assert_eq!(
            actor
                .snapshot()
                .unwrap()
                .surface(&surface.id)
                .unwrap()
                .launch
                .working_directory
                .as_deref(),
            Some(project.as_str())
        );
        drop(actor);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_missing_last_directory_is_not_resumed() {
        let mut surface = SurfaceInfo {
            id: SurfaceId::new("surface-1"),
            process_lifetime_id: ProcessLifetimeId::new("lifetime-1"),
            status: SurfaceStatus::Lost,
            attached: false,
            cols: 80,
            rows: 24,
            created_at_ms: 1,
            exit_code: None,
            error: None,
            launch: LaunchRequest {
                working_directory: None,
                profile: None,
            },
            working_directory: None,
            distribution: None,
        };
        let missing = format!("/compi-missing-{}-{}", std::process::id(), now_ms());
        if cfg!(windows) {
            // Windows checks a WSL shell's path through its distribution's share.
            surface.distribution =
                Some(format!("compi-no-such-distribution-{}", std::process::id()));
        }
        assert!(!resume_directory_exists(&surface, &missing));
    }

    #[test]
    fn structural_removal_waits_for_cleanup_and_retains_failures() {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "initialize",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(RuntimeObservation::Running {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        });
        let running = wait_revision(&actor, 2);
        let tab_id = running.sessions[0].tabs[0].id.clone();

        actor
            .mutate(request(
                &actor,
                "remove-tab",
                running.revision,
                WorkspaceMutation::RemoveTab {
                    tab_id: tab_id.clone(),
                },
            ))
            .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::End { .. }
        ));
        let ending = actor.snapshot().unwrap();
        assert_eq!(
            ending.surface(&surface.id).unwrap().status,
            SurfaceStatus::Ending
        );
        assert_eq!(ending.sessions[0].tabs[0].id, tab_id);

        actor.observe(RuntimeObservation::EndFailed {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            error: "descendant cleanup failed".into(),
        });
        let retained = wait_revision(&actor, ending.revision + 1);
        let retained_surface = retained.surface(&surface.id).unwrap();
        assert_eq!(retained_surface.status, SurfaceStatus::Ending);
        assert_eq!(
            retained_surface.error.as_deref(),
            Some("descendant cleanup failed")
        );
        assert_eq!(retained.sessions[0].tabs[0].id, tab_id);

        actor.observe(RuntimeObservation::Exited {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id,
            exit_code: 137,
        });
        let removed = wait_revision(&actor, retained.revision + 1);
        assert!(removed.sessions[0].tabs.is_empty());
        assert!(removed.surface(&surface.id).is_none());
    }
    #[test]
    fn nested_divider_paths_and_rejected_geometry_preserve_other_work() {
        let (actor, _effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "init-paths",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let geometry = compi_protocol::SplitGeometry {
            width: 800.0,
            height: 480.0,
            min_width: 160.0,
            min_height: 80.0,
            divider: 4.0,
        };
        for index in 0..3 {
            let before = actor.snapshot().unwrap();
            let tab = &before.sessions[0].tabs[0];
            let panes = pane_ids(&tab.layout);
            let pane_id = if index == 2 {
                panes.last().unwrap().clone()
            } else {
                panes[0].clone()
            };
            let operation = WorkspaceMutation::SplitPane {
                pane_id,
                axis: if index == 0 {
                    SplitAxis::Horizontal
                } else {
                    SplitAxis::Vertical
                },
                cols: 40,
                rows: 12,
                working_directory: None,
                geometry,
            };
            actor
                .mutate(request(
                    &actor,
                    &format!("nested-{index}"),
                    before.revision,
                    operation,
                ))
                .unwrap();
        }
        let before = actor.snapshot().unwrap();
        let tab_id = before.sessions[0].tabs[0].id.clone();
        let operation = WorkspaceMutation::SetSplitRatio {
            tab_id,
            path: vec![],
            ratio: 0.7,
        };
        actor
            .mutate(request(
                &actor,
                "outer-path",
                before.revision,
                operation.clone(),
            ))
            .unwrap();
        let committed = actor.snapshot().unwrap();
        assert!(matches!(&committed.sessions[0].tabs[0].layout,
            LayoutNode::Split { ratio, first, second, .. } if *ratio == 0.7
                && matches!(**first, LayoutNode::Split { ratio: 0.5, .. })
                && matches!(**second, LayoutNode::Split { ratio: 0.5, .. })));
        assert_eq!(committed.surfaces, before.surfaces);
        let stale = actor
            .mutate(request(&actor, "stale-path", before.revision, operation))
            .unwrap_err();
        assert_eq!(stale.code, ErrorCode::RevisionConflict);
        let pane = match &committed.sessions[0].tabs[0].layout {
            LayoutNode::Split { first, .. } => match &**first {
                LayoutNode::Split { first, .. } => match &**first {
                    LayoutNode::Pane { pane_id, .. } => pane_id.clone(),
                    _ => unreachable!(),
                },
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        let rejected = actor.mutate(request(
            &actor,
            "too-small",
            committed.revision,
            WorkspaceMutation::SplitPane {
                pane_id: pane,
                axis: SplitAxis::Horizontal,
                cols: 20,
                rows: 4,
                working_directory: None,
                geometry: compi_protocol::SplitGeometry {
                    width: 160.0,
                    ..geometry
                },
            },
        ));
        assert_eq!(rejected.unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(actor.snapshot().unwrap(), committed);
    }

    #[test]
    fn terminal_tabs_allow_automatic_titles_but_workspaces_require_names() {
        let (actor, _effects) = WorkspaceActor::memory();
        let receipt = actor
            .mutate(request(
                &actor,
                "named-workspace",
                0,
                WorkspaceMutation::CreateSession {
                    label: "Project".into(),
                },
            ))
            .unwrap();
        let session_id = receipt.affected_sessions[0].clone();
        let before = actor.snapshot().unwrap();
        let created = actor
            .mutate(request(
                &actor,
                "automatic-title",
                before.revision,
                WorkspaceMutation::CreateTab {
                    session_id,
                    label: String::new(),
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let snapshot = actor.snapshot().unwrap();
        assert!(snapshot.sessions[0].tabs[0].label.is_empty());
        let surface_id = created.affected_surfaces[0].clone();
        actor
            .mutate(request(
                &actor,
                "explicit-title",
                snapshot.revision,
                WorkspaceMutation::RenameTab {
                    tab_id: created.affected_tabs[0].clone(),
                    label: "Editor".into(),
                },
            ))
            .unwrap();
        let renamed = actor.snapshot().unwrap();
        actor
            .mutate(request(
                &actor,
                "restore-automatic-title",
                renamed.revision,
                WorkspaceMutation::RenameTab {
                    tab_id: created.affected_tabs[0].clone(),
                    label: String::new(),
                },
            ))
            .unwrap();
        let restored = actor.snapshot().unwrap();
        assert!(restored.sessions[0].tabs[0].label.is_empty());
        assert_eq!(restored.surface(&surface_id), snapshot.surface(&surface_id));
        let error = actor
            .mutate(request(
                &actor,
                "blank-workspace",
                restored.revision,
                WorkspaceMutation::CreateSession {
                    label: String::new(),
                },
            ))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(actor.snapshot().unwrap(), restored);
    }

    #[test]
    fn launch_environment_is_ephemeral_and_ending_can_retry() {
        let (actor, effects) = WorkspaceActor::memory();
        let mut context = compi_protocol::LaunchContext::default();
        context.profile.executable = Some("/bin/sh".into());
        context
            .env
            .insert("SECRET_TOKEN".into(), "not-persisted".into());
        let mut mutation = request(
            &actor,
            "ephemeral",
            0,
            WorkspaceMutation::Initialize {
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        );
        mutation.launch = Some(Box::new(context));
        actor.mutate(mutation).unwrap();
        let WorkspaceEffect::Launch(surface, Some(context)) = effects.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(context.env["SECRET_TOKEN"], "not-persisted");
        let snapshot = actor.snapshot().unwrap();
        assert_eq!(
            snapshot.surfaces[0]
                .launch
                .profile
                .as_ref()
                .unwrap()
                .executable
                .as_deref(),
            Some("/bin/sh")
        );
        let published = serde_json::to_string(&snapshot).unwrap();
        assert!(!published.contains("SECRET_TOKEN") && !published.contains("not-persisted"));
        actor.observe(RuntimeObservation::EndFailed {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            error: "cleanup failed".into(),
        });
        let failed = wait_revision(&actor, snapshot.revision + 1);
        actor
            .mutate(request(
                &actor,
                "retry-end",
                failed.revision,
                WorkspaceMutation::EndSurface {
                    surface_id: surface.id,
                    expected_lifetime: surface.process_lifetime_id,
                },
            ))
            .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::End { .. }
        ));
    }

    #[test]
    fn a_restarted_shell_keeps_its_kind_and_new_shells_follow_the_setting() {
        use compi_protocol::WindowsShell;
        let (actor, effects) = WorkspaceActor::memory();
        let launch = |shell| {
            let mut context = compi_protocol::LaunchContext::default();
            context.profile.windows_shell = shell;
            Some(Box::new(context))
        };
        let mut initialize = request(
            &actor,
            "initialize",
            0,
            WorkspaceMutation::Initialize {
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        );
        initialize.launch = launch(WindowsShell::Wsl);
        actor.mutate(initialize).unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        let launched = actor.snapshot().unwrap().revision;
        actor.observe(RuntimeObservation::Failed {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            error: "launch failed".into(),
        });
        let failed = wait_revision(&actor, launched + 1);

        // The setting changed to PowerShell before the WSL shell restarts.
        let mut restart = request(
            &actor,
            "restart",
            failed.revision,
            WorkspaceMutation::RestartSurface {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
                cols: 80,
                rows: 24,
            },
        );
        restart.launch = launch(WindowsShell::PowerShell);
        actor.mutate(restart).unwrap();
        let WorkspaceEffect::Launch(restarted, Some(context)) = effects.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(context.profile.windows_shell, WindowsShell::Wsl);
        assert_eq!(
            restarted.launch.profile.unwrap().windows_shell,
            WindowsShell::Wsl
        );

        let snapshot = actor.snapshot().unwrap();
        let mut tab = request(
            &actor,
            "new-tab",
            snapshot.revision,
            WorkspaceMutation::CreateTab {
                session_id: snapshot.sessions[0].id.clone(),
                label: String::new(),
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        );
        tab.launch = launch(WindowsShell::PowerShell);
        actor.mutate(tab).unwrap();
        let WorkspaceEffect::Launch(created, Some(context)) = effects.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(context.profile.windows_shell, WindowsShell::PowerShell);
        assert_eq!(
            created.launch.profile.unwrap().windows_shell,
            WindowsShell::PowerShell
        );
    }

    fn leaf_node(tree: &LayoutNode, pane: &PaneId) -> LayoutNode {
        let mut found = Vec::new();
        collect_leaves(tree, &mut found);
        found
            .into_iter()
            .find(|leaf| leaf.leaf_pane() == Some(pane))
            .unwrap()
            .clone()
    }

    fn split_geometry() -> compi_protocol::SplitGeometry {
        compi_protocol::SplitGeometry {
            width: 800.0,
            height: 480.0,
            min_width: 160.0,
            min_height: 80.0,
            divider: 4.0,
        }
    }

    /// A folder and files whose paths are absolute on every test host.
    fn host_folder(files: &[&str]) -> FolderContent {
        let root = std::env::temp_dir().join("compi-content-project");
        let file = |name: &str| ContentTab::edit(root.join(name).to_string_lossy());
        FolderContent {
            environment: ContentEnvironment::Host,
            root: root.to_string_lossy().into_owned(),
            tabs: files.iter().map(|name| file(name)).collect(),
            active: files.first().map(|name| file(name)),
        }
    }

    fn host_content(files: &[&str]) -> PaneContent {
        PaneContent::Files(host_folder(files))
    }

    fn settings_content(section: SettingsSection) -> PaneContent {
        PaneContent::Settings(SettingsContent { section })
    }

    fn open_content(pane_id: &PaneId, content: PaneContent) -> WorkspaceMutation {
        WorkspaceMutation::OpenContent {
            pane_id: pane_id.clone(),
            axis: SplitAxis::Horizontal,
            geometry: split_geometry(),
            content,
        }
    }

    /// Submits `operation` at the current revision, retrying it at the new one, as
    /// `DaemonClient::mutate` does, when a change the daemon observed meanwhile (a tab's
    /// project found) moved the revision on.
    fn mutate_current(
        actor: &WorkspaceActor,
        id: &str,
        operation: WorkspaceMutation,
    ) -> std::result::Result<MutationReceipt, ActorError> {
        for _ in 0..50 {
            let revision = actor.snapshot().unwrap().revision;
            match actor.mutate(request(actor, id, revision, operation.clone())) {
                Err(error) if error.code == ErrorCode::RevisionConflict => {
                    thread::sleep(Duration::from_millis(5));
                }
                result => return result,
            }
        }
        panic!("the workspace kept changing under mutation {id}");
    }

    /// One tab holding one running terminal.
    fn running_terminal() -> (
        WorkspaceActor,
        Receiver<WorkspaceEffect>,
        SurfaceInfo,
        PaneId,
    ) {
        let (actor, effects) = WorkspaceActor::memory();
        actor
            .mutate(request(
                &actor,
                "content-init",
                0,
                WorkspaceMutation::Initialize {
                    cols: 80,
                    rows: 24,
                    working_directory: None,
                },
            ))
            .unwrap();
        let WorkspaceEffect::Launch(surface, _) = effects.recv().unwrap() else {
            unreachable!()
        };
        actor.observe(RuntimeObservation::Running {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            working_directory: None,
            distribution: None,
        });
        let running = wait_revision(&actor, 2);
        let terminal = pane_ids(&running.sessions[0].tabs[0].layout)[0].clone();
        (actor, effects, *surface, terminal)
    }

    #[test]
    fn content_opens_beside_a_running_terminal_without_a_process() {
        let (actor, effects, surface, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let content = host_content(&["src/main.rs", "README.md"]);
        let receipt = actor
            .mutate(request(
                &actor,
                "open-content",
                before.revision,
                open_content(&terminal, content.clone()),
            ))
            .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.revision, before.revision + 1);
        assert_eq!(
            receipt.affected_tabs,
            vec![before.sessions[0].tabs[0].id.clone()]
        );
        assert!(receipt.affected_surfaces.is_empty());
        assert_eq!(receipt.affected_panes[0], terminal);
        let content_pane = receipt.affected_panes[1].clone();
        let content_leaf = LayoutNode::Content {
            pane_id: content_pane.clone(),
            content,
        };
        let opened = actor.snapshot().unwrap();
        assert_eq!(opened.revision, receipt.revision);
        assert_eq!(
            opened.sessions[0].tabs[0].layout,
            LayoutNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(before.sessions[0].tabs[0].layout.clone()),
                second: Box::new(content_leaf.clone()),
            }
        );
        assert_eq!(opened.surfaces, before.surfaces);
        assert_eq!(
            opened.surface(&surface.id).unwrap().status,
            SurfaceStatus::Running
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        // A content pane splits like a terminal: the new shell goes second.
        let split = mutate_current(
            &actor,
            "split-content",
            WorkspaceMutation::SplitPane {
                pane_id: content_pane,
                axis: SplitAxis::Vertical,
                cols: 80,
                rows: 24,
                working_directory: None,
                geometry: split_geometry(),
            },
        )
        .unwrap();
        let WorkspaceEffect::Launch(shell, _) = effects.recv().unwrap() else {
            panic!("a split launches its shell");
        };
        let LayoutNode::Split { second, .. } =
            &actor.snapshot().unwrap().sessions[0].tabs[0].layout
        else {
            unreachable!()
        };
        assert_eq!(
            **second,
            LayoutNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(content_leaf),
                second: Box::new(LayoutNode::terminal(
                    split.affected_panes[1].clone(),
                    shell.id,
                )),
            }
        );
    }

    #[test]
    fn a_content_pane_is_replaced_in_its_place_by_content_or_a_terminal() {
        let (actor, effects, _, terminal) = running_terminal();
        let opened = mutate_current(
            &actor,
            "open-draft",
            open_content(&terminal, host_content(&[])),
        )
        .unwrap();
        let draft = opened.affected_panes[1].clone();
        let before = actor.snapshot().unwrap();
        let tab_id = before.sessions[0].tabs[0].id.clone();
        let LayoutNode::Split { first: shell, .. } = &before.sessions[0].tabs[0].layout else {
            unreachable!()
        };
        let shell = (**shell).clone();
        let split = |second: LayoutNode| LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(shell.clone()),
            second: Box::new(second),
        };

        // Content replaces content under a new pane ID, in the same place; nothing starts.
        let browser = PaneContent::Browser(compi_protocol::BrowserContent {
            url: compi_protocol::BrowserContent::BLANK.into(),
        });
        let receipt = mutate_current(
            &actor,
            "replace-with-browser",
            WorkspaceMutation::ReplacePane {
                pane_id: draft.clone(),
                with: PaneReplacement::Content {
                    content: browser.clone(),
                },
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_tabs, vec![tab_id.clone()]);
        assert!(receipt.affected_surfaces.is_empty());
        let [browser_pane] = receipt.affected_panes.as_slice() else {
            panic!(
                "the receipt names the new pane: {:?}",
                receipt.affected_panes
            );
        };
        assert_ne!(*browser_pane, draft);
        assert_eq!(
            actor.snapshot().unwrap().sessions[0].tabs[0].layout,
            split(LayoutNode::Content {
                pane_id: browser_pane.clone(),
                content: browser,
            })
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        // A terminal takes its place with a shell started in the folder given.
        let folder = std::env::temp_dir().to_string_lossy().into_owned();
        let receipt = mutate_current(
            &actor,
            "replace-with-terminal",
            WorkspaceMutation::ReplacePane {
                pane_id: browser_pane.clone(),
                with: PaneReplacement::Terminal {
                    cols: 80,
                    rows: 24,
                    working_directory: Some(folder.clone()),
                },
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "starting");
        let WorkspaceEffect::Launch(launched, _) = effects.recv().unwrap() else {
            panic!("a terminal replacement launches its shell");
        };
        assert_eq!(
            launched.launch.working_directory.as_deref(),
            Some(folder.as_str())
        );
        assert_eq!(receipt.affected_surfaces, vec![launched.id.clone()]);
        let [terminal_pane] = receipt.affected_panes.as_slice() else {
            panic!(
                "the receipt names the new pane: {:?}",
                receipt.affected_panes
            );
        };
        let replaced = actor.snapshot().unwrap();
        assert_eq!(
            replaced.sessions[0].tabs[0].layout,
            split(LayoutNode::terminal(
                terminal_pane.clone(),
                launched.id.clone()
            ))
        );
        assert!(replaced.surface(&launched.id).is_some());

        // A terminal pane is never replaced: its process would end unasked.
        let error = mutate_current(
            &actor,
            "replace-a-terminal",
            WorkspaceMutation::ReplacePane {
                pane_id: terminal.clone(),
                with: PaneReplacement::Content {
                    content: host_content(&[]),
                },
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("only a content pane"), "{error}");
    }

    #[test]
    fn invalid_content_requests_change_nothing() {
        let (actor, effects, _, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let reject = |mutation: MutationRequest| {
            let id = mutation.mutation_id.clone();
            let error = actor.mutate(mutation).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}: {error}");
            assert_eq!(actor.snapshot().unwrap(), before, "{id}");
            assert!(actor.outcome(id).unwrap().is_none());
            error.message
        };
        let open = |id: &str, operation: WorkspaceMutation| {
            request(&actor, id, before.revision, operation)
        };

        let mut cramped = split_geometry();
        cramped.width = 200.0;
        let message = reject(open(
            "content-cramped",
            WorkspaceMutation::OpenContent {
                pane_id: terminal.clone(),
                axis: SplitAxis::Horizontal,
                geometry: cramped,
                content: host_content(&[]),
            },
        ));
        assert!(message.contains("minimum-sized"), "{message}");

        let relative_root = PaneContent::Files(FolderContent {
            root: "relative/project".into(),
            ..host_folder(&[])
        });
        let message = reject(open(
            "content-relative-root",
            open_content(&terminal, relative_root),
        ));
        assert!(message.contains("not absolute"), "{message}");

        let relative_file = PaneContent::Files(FolderContent {
            tabs: vec![ContentTab::edit("notes.txt")],
            ..host_folder(&[])
        });
        let message = reject(open(
            "content-relative-file",
            open_content(&terminal, relative_file),
        ));
        assert!(message.contains("notes.txt"), "{message}");

        let unopened_active = PaneContent::Files(FolderContent {
            active: host_folder(&["b.rs"]).active,
            ..host_folder(&["a.rs"])
        });
        let message = reject(open(
            "content-unopened-active",
            open_content(&terminal, unopened_active),
        ));
        assert!(message.contains("active tab"), "{message}");

        let wsl = FolderContent {
            environment: ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            root: "/home/user/project".into(),
            tabs: Vec::new(),
            active: None,
        };
        if cfg!(windows) {
            let relative = PaneContent::Files(FolderContent {
                root: "home/user/project".into(),
                ..wsl
            });
            let message = reject(open("content-wsl", open_content(&terminal, relative)));
            assert!(message.contains("must start with '/'"), "{message}");
        } else {
            let message = reject(open(
                "content-wsl",
                open_content(&terminal, PaneContent::Files(wsl)),
            ));
            assert_eq!(message, "WSL content is only available on Windows hosts");
        }

        let mut launching = open("content-launch", open_content(&terminal, host_content(&[])));
        launching.launch = Some(Box::new(compi_protocol::LaunchContext::default()));
        assert_eq!(
            reject(launching),
            "launch context requires a launch operation"
        );

        let message = reject(open(
            "content-missing-pane",
            open_content(&PaneId::new("missing-pane"), host_content(&[])),
        ));
        assert!(message.contains("was not found"), "{message}");
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn content_updates_reach_restore_and_split_back_records() {
        let (actor, effects, _, terminal) = running_terminal();
        let content_pane = mutate_current(
            &actor,
            "open",
            open_content(&terminal, host_content(&["a.rs"])),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let tab_a = actor.snapshot().unwrap().sessions[0].tabs[0].clone();
        let LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } = tab_a.layout.clone()
        else {
            unreachable!()
        };
        // Swapping leaves a restorable tree that holds the content leaf too.
        mutate_current(
            &actor,
            "swap",
            WorkspaceMutation::ArrangeTab {
                tab_id: tab_a.id.clone(),
                layout: LayoutNode::Split {
                    axis,
                    ratio,
                    first: second,
                    second: first,
                },
            },
        )
        .unwrap();
        let update = |id: &str, pane_id: &PaneId, content: &PaneContent| {
            mutate_current(
                &actor,
                id,
                WorkspaceMutation::UpdateContent {
                    pane_id: pane_id.clone(),
                    content: content.clone(),
                },
            )
        };
        let shown = |content: &PaneContent| LayoutNode::Content {
            pane_id: content_pane.clone(),
            content: content.clone(),
        };

        let two_files = host_content(&["a.rs", "b.rs"]);
        let receipt = update("update", &content_pane, &two_files).unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_tabs, vec![tab_a.id.clone()]);
        assert_eq!(receipt.affected_panes, vec![content_pane.clone()]);
        assert!(receipt.affected_surfaces.is_empty());
        let updated = actor.snapshot().unwrap();
        let tab = &updated.sessions[0].tabs[0];
        assert_eq!(leaf_node(&tab.layout, &content_pane), shown(&two_files));
        assert_eq!(
            leaf_node(tab.previous_layout.as_deref().unwrap(), &content_pane),
            shown(&two_files)
        );
        assert_eq!(
            update("update-same", &content_pane, &two_files)
                .unwrap()
                .operation_state,
            "unchanged"
        );
        let error = update("update-terminal", &terminal, &two_files).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.message,
            format!("pane {terminal} is a terminal without a view; it has no content to update")
        );
        let error = update("update-missing", &PaneId::new("missing-pane"), &two_files).unwrap_err();
        assert!(error.message.contains("was not found"), "{error}");
        let error = update(
            "update-invalid",
            &content_pane,
            &PaneContent::Files(FolderContent {
                root: "relative".into(),
                ..host_folder(&["a.rs", "b.rs"])
            }),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);

        // Merge the content pane's tab into another, then change what it shows.
        let session_id = updated.sessions[0].id.clone();
        mutate_current(
            &actor,
            "tab-b",
            WorkspaceMutation::CreateTab {
                session_id,
                label: "build".into(),
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        )
        .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
        let tabs = actor.snapshot().unwrap().sessions[0].tabs.clone();
        let (a_tab, b_tab) = (&tabs[0], &tabs[1]);
        let merged = LayoutNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(b_tab.layout.clone()),
            second: Box::new(a_tab.layout.clone()),
        };
        let merge = |id: &str, layout: LayoutNode| {
            mutate_current(
                &actor,
                id,
                WorkspaceMutation::MergeTabs {
                    tab_id: b_tab.id.clone(),
                    sources: vec![a_tab.id.clone()],
                    layout,
                },
            )
        };
        // Merging moves panes; it never changes what a content pane shows.
        let mut altered = merged.clone();
        *leaf_mut(&mut altered, &content_pane).unwrap() = shown(&host_content(&["a.rs"]));
        assert_eq!(
            merge("merge-altered", altered).unwrap_err().code,
            ErrorCode::InvalidRequest
        );
        merge("merge", merged).unwrap();
        let one_file = host_content(&["c.rs"]);
        update("update-merged", &content_pane, &one_file).unwrap();
        mutate_current(
            &actor,
            "split-back",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: b_tab.id.clone(),
            },
        )
        .unwrap();
        let restored = actor.snapshot().unwrap();
        let restored_a = restored.sessions[0]
            .tabs
            .iter()
            .find(|tab| tab.id == a_tab.id)
            .unwrap();
        let restored_b = restored.sessions[0]
            .tabs
            .iter()
            .find(|tab| tab.id == b_tab.id)
            .unwrap();
        assert_eq!(
            pane_ids(&restored_a.layout),
            vec![content_pane.clone(), terminal]
        );
        assert_eq!(
            leaf_node(&restored_a.layout, &content_pane),
            shown(&one_file)
        );
        assert_eq!(restored_b.layout, b_tab.layout);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn closing_content_is_immediate_and_leaves_the_terminal_running() {
        let (actor, effects, surface, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let content_pane = mutate_current(
            &actor,
            "open",
            open_content(&terminal, host_content(&["a.rs"])),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let receipt = mutate_current(
            &actor,
            "remove-content",
            WorkspaceMutation::RemovePane {
                pane_id: content_pane,
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "removed");
        assert!(receipt.affected_surfaces.is_empty());
        let removed = actor.snapshot().unwrap();
        assert_eq!(removed.sessions, before.sessions);
        assert_eq!(
            removed.surface(&surface.id).unwrap().status,
            SurfaceStatus::Running
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));

        // Closing a tab that also holds content waits only for its terminal.
        mutate_current(&actor, "reopen", open_content(&terminal, host_content(&[]))).unwrap();
        let closing = mutate_current(
            &actor,
            "remove-tab",
            WorkspaceMutation::RemoveTab {
                tab_id: before.sessions[0].tabs[0].id.clone(),
            },
        )
        .unwrap();
        assert_eq!(closing.operation_state, "ending");
        assert_eq!(closing.affected_surfaces, vec![surface.id.clone()]);
        let WorkspaceEffect::End { surface_id, .. } = effects.recv().unwrap() else {
            panic!("closing the tab ends its terminal");
        };
        assert_eq!(surface_id, surface.id);
        let ending = actor.snapshot().unwrap();
        actor.observe(RuntimeObservation::Exited {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            exit_code: 0,
        });
        let closed = wait_revision(&actor, ending.revision + 1);
        assert!(closed.sessions[0].tabs.is_empty());
        assert!(closed.surfaces.is_empty());
    }

    #[test]
    fn arrange_ratio_and_detach_move_content_panes_unchanged() {
        let (actor, effects, _, terminal) = running_terminal();
        let content = host_content(&["a.rs"]);
        let content_pane = mutate_current(&actor, "open", open_content(&terminal, content.clone()))
            .unwrap()
            .affected_panes[1]
            .clone();
        let tab = actor.snapshot().unwrap().sessions[0].tabs[0].clone();
        let content_leaf = LayoutNode::Content {
            pane_id: content_pane.clone(),
            content,
        };
        let terminal_leaf = leaf_node(&tab.layout, &terminal);
        let column = |first: &LayoutNode, second: &LayoutNode| LayoutNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(first.clone()),
            second: Box::new(second.clone()),
        };
        let arrange = |id: &str, layout: LayoutNode| {
            mutate_current(
                &actor,
                id,
                WorkspaceMutation::ArrangeTab {
                    tab_id: tab.id.clone(),
                    layout,
                },
            )
        };
        // An arrangement may move a content pane, not drop it or change what it shows.
        let altered = LayoutNode::Content {
            pane_id: content_pane.clone(),
            content: host_content(&["b.rs"]),
        };
        for (id, layout) in [
            ("arrange-altered", column(&altered, &terminal_leaf)),
            ("arrange-dropped", terminal_leaf.clone()),
        ] {
            assert_eq!(
                arrange(id, layout).unwrap_err().code,
                ErrorCode::InvalidRequest
            );
        }
        let swapped = column(&content_leaf, &terminal_leaf);
        assert_eq!(
            arrange("arrange-swap", swapped.clone())
                .unwrap()
                .operation_state,
            "committed"
        );
        let arranged = actor.snapshot().unwrap();
        assert_eq!(arranged.sessions[0].tabs[0].layout, swapped);
        assert_eq!(
            arranged.sessions[0].tabs[0].previous_layout.as_deref(),
            Some(&tab.layout)
        );
        mutate_current(
            &actor,
            "ratio",
            WorkspaceMutation::SetSplitRatio {
                tab_id: tab.id.clone(),
                path: Vec::new(),
                ratio: 0.3,
            },
        )
        .unwrap();

        // Detaching content gives it a tab of its own; no surface moves.
        let detached = mutate_current(
            &actor,
            "detach",
            WorkspaceMutation::DetachPane {
                pane_id: content_pane.clone(),
            },
        )
        .unwrap();
        assert!(detached.affected_surfaces.is_empty());
        let after = actor.snapshot().unwrap();
        assert_eq!(after.sessions[0].tabs[0].layout, terminal_leaf);
        assert_eq!(after.sessions[0].tabs[1].layout, content_leaf);
        let error = mutate_current(
            &actor,
            "detach-again",
            WorkspaceMutation::DetachPane {
                pane_id: content_pane,
            },
        )
        .unwrap_err();
        assert!(error.message.contains("only pane"), "{error}");
        let closed = mutate_current(
            &actor,
            "close-content-tab",
            WorkspaceMutation::RemoveTab {
                tab_id: after.sessions[0].tabs[1].id.clone(),
            },
        )
        .unwrap();
        assert_eq!(closed.operation_state, "removed");
        assert_eq!(actor.snapshot().unwrap().sessions[0].tabs.len(), 1);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn growing_a_tab_with_content_is_refused() {
        let (actor, effects, _, terminal) = running_terminal();
        let content_pane =
            mutate_current(&actor, "open", open_content(&terminal, host_content(&[])))
                .unwrap()
                .affected_panes[1]
                .clone();
        let before = actor.snapshot().unwrap();
        let tab_id = before.sessions[0].tabs[0].id.clone();
        let error = actor
            .mutate(request(
                &actor,
                "grow-content",
                before.revision,
                WorkspaceMutation::GrowTab {
                    tab_id: tab_id.clone(),
                    layout: PlannedLayoutNode::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.5,
                        first: Box::new(PlannedLayoutNode::ExistingPane { pane_id: terminal }),
                        second: Box::new(PlannedLayoutNode::Split {
                            axis: SplitAxis::Vertical,
                            ratio: 0.5,
                            first: Box::new(PlannedLayoutNode::ExistingPane {
                                pane_id: content_pane,
                            }),
                            second: Box::new(PlannedLayoutNode::NewPane),
                        }),
                    },
                    working_directory: None,
                },
            ))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.message,
            format!(
                "tab {tab_id} holds a content pane; growing a tab sizes panes in terminal cells, so close or move the content pane first"
            )
        );
        assert_eq!(actor.snapshot().unwrap(), before);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn settings_opens_as_a_content_pane_and_changes_section() {
        let (actor, effects, surface, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let terminal_leaf = before.sessions[0].tabs[0].layout.clone();
        let appearance = settings_content(SettingsSection::Appearance);
        let receipt = mutate_current(
            &actor,
            "open-settings",
            open_content(&terminal, appearance.clone()),
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert!(receipt.affected_surfaces.is_empty());
        let settings_pane = receipt.affected_panes[1].clone();
        let shown = |content: &PaneContent| LayoutNode::Content {
            pane_id: settings_pane.clone(),
            content: content.clone(),
        };
        let opened = actor.snapshot().unwrap();
        assert_eq!(
            opened.sessions[0].tabs[0].layout,
            LayoutNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(terminal_leaf),
                second: Box::new(shown(&appearance)),
            }
        );
        assert_eq!(opened.surfaces, before.surfaces);
        assert_eq!(
            opened.surface(&surface.id).unwrap().status,
            SurfaceStatus::Running
        );

        let terminal_section = settings_content(SettingsSection::Terminal);
        let receipt = mutate_current(
            &actor,
            "settings-section",
            WorkspaceMutation::UpdateContent {
                pane_id: settings_pane.clone(),
                content: terminal_section.clone(),
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_panes, vec![settings_pane.clone()]);
        assert_eq!(
            leaf_node(
                &actor.snapshot().unwrap().sessions[0].tabs[0].layout,
                &settings_pane
            ),
            shown(&terminal_section)
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn a_content_tab_holds_one_content_pane_and_starts_no_shell() {
        let (actor, effects, _, _) = running_terminal();
        let before = actor.snapshot().unwrap();
        let session_id = before.sessions[0].id.clone();
        let content = settings_content(SettingsSection::Notifications);
        let receipt = mutate_current(
            &actor,
            "settings-tab",
            WorkspaceMutation::CreateContentTab {
                session_id,
                label: String::new(),
                content: content.clone(),
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert!(receipt.affected_surfaces.is_empty());
        let after = actor.snapshot().unwrap();
        let tab = after.sessions[0].tabs.last().unwrap();
        assert_eq!(receipt.affected_tabs, vec![tab.id.clone()]);
        assert_eq!(
            tab.layout,
            LayoutNode::Content {
                pane_id: receipt.affected_panes[0].clone(),
                content,
            }
        );
        assert_eq!(after.surfaces, before.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn updates_cannot_change_what_kind_of_content_a_pane_shows() {
        let (actor, effects, _, terminal) = running_terminal();
        let files_pane = mutate_current(
            &actor,
            "open-files",
            open_content(&terminal, host_content(&["a.rs"])),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let settings_pane = mutate_current(
            &actor,
            "open-settings",
            open_content(&terminal, settings_content(SettingsSection::Keyboard)),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let before = actor.snapshot().unwrap();
        for (id, pane_id, content, shows) in [
            (
                "files-to-settings",
                &files_pane,
                settings_content(SettingsSection::Appearance),
                "files",
            ),
            (
                "settings-to-files",
                &settings_pane,
                host_content(&["a.rs"]),
                "settings",
            ),
        ] {
            let error = actor
                .mutate(request(
                    &actor,
                    id,
                    before.revision,
                    WorkspaceMutation::UpdateContent {
                        pane_id: pane_id.clone(),
                        content,
                    },
                ))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}");
            assert_eq!(
                error.message,
                format!(
                    "pane {pane_id} shows {shows}; an update cannot change what kind of content it shows"
                )
            );
            assert_eq!(actor.snapshot().unwrap(), before, "{id}");
        }
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn growing_a_tab_with_settings_is_refused() {
        let (actor, effects, _, terminal) = running_terminal();
        mutate_current(
            &actor,
            "open-settings",
            open_content(&terminal, settings_content(SettingsSection::Appearance)),
        )
        .unwrap();
        let before = actor.snapshot().unwrap();
        let tab_id = before.sessions[0].tabs[0].id.clone();
        let error = actor
            .mutate(request(
                &actor,
                "grow-settings",
                before.revision,
                WorkspaceMutation::GrowTab {
                    tab_id: tab_id.clone(),
                    layout: PlannedLayoutNode::NewPane,
                    working_directory: None,
                },
            ))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("holds a content pane"), "{error}");
        assert_eq!(actor.snapshot().unwrap(), before);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    fn show_view(pane_id: &PaneId, content: PaneContent) -> WorkspaceMutation {
        WorkspaceMutation::ShowView {
            pane_id: pane_id.clone(),
            content,
        }
    }

    /// The terminal leaf of `pane_id` and `surface` carrying `content` on `side`.
    fn viewing(
        pane_id: &PaneId,
        surface: &SurfaceInfo,
        content: &PaneContent,
        side: PaneSide,
    ) -> LayoutNode {
        LayoutNode::Pane {
            pane_id: pane_id.clone(),
            surface_id: surface.id.clone(),
            view: Some(PaneView {
                content: content.clone(),
                side,
            }),
        }
    }

    #[test]
    fn a_view_shows_flips_updates_and_closes_over_a_running_shell() {
        let (actor, effects, surface, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let tab_id = before.sessions[0].tabs[0].id.clone();
        let mutate = |id: &str, operation: WorkspaceMutation| {
            let receipt = mutate_current(&actor, id, operation).unwrap();
            let after = actor.snapshot().unwrap();
            // The shell keeps running at its size; nothing launches, ends or resizes.
            assert_eq!(after.surfaces, before.surfaces, "{id}");
            assert!(
                matches!(effects.try_recv(), Err(TryRecvError::Empty)),
                "{id}"
            );
            assert!(receipt.affected_surfaces.is_empty(), "{id}");
            assert_eq!(receipt.affected_tabs, vec![tab_id.clone()], "{id}");
            (receipt, after.sessions[0].tabs[0].layout.clone())
        };
        let committed = |receipt: &MutationReceipt| {
            assert_eq!(receipt.operation_state, "committed");
            assert_eq!(receipt.affected_panes, vec![terminal.clone()]);
        };
        let unchanged = |receipt: &MutationReceipt| {
            assert_eq!(receipt.operation_state, "unchanged");
            assert!(receipt.affected_panes.is_empty());
        };

        let files = host_content(&["a.rs"]);
        let (receipt, layout) = mutate("show", show_view(&terminal, files.clone()));
        committed(&receipt);
        assert_eq!(layout, viewing(&terminal, &surface, &files, PaneSide::View));
        unchanged(&mutate("show-same", show_view(&terminal, files.clone())).0);

        let flip = |side| WorkspaceMutation::SetPaneSide {
            pane_id: terminal.clone(),
            side,
        };
        let (receipt, layout) = mutate("flip", flip(PaneSide::Terminal));
        committed(&receipt);
        assert_eq!(
            layout,
            viewing(&terminal, &surface, &files, PaneSide::Terminal)
        );
        unchanged(&mutate("flip-same", flip(PaneSide::Terminal)).0);

        // An update changes what the view shows and keeps the side it is on.
        let two_files = host_content(&["a.rs", "b.rs"]);
        let update = |content: &PaneContent| WorkspaceMutation::UpdateContent {
            pane_id: terminal.clone(),
            content: content.clone(),
        };
        let (receipt, layout) = mutate("update", update(&two_files));
        committed(&receipt);
        assert_eq!(
            layout,
            viewing(&terminal, &surface, &two_files, PaneSide::Terminal)
        );
        unchanged(&mutate("update-same", update(&two_files)).0);

        // Showing another kind replaces the view and shows it.
        let settings = settings_content(SettingsSection::Terminal);
        let (receipt, layout) = mutate("show-settings", show_view(&terminal, settings.clone()));
        committed(&receipt);
        assert_eq!(
            layout,
            viewing(&terminal, &surface, &settings, PaneSide::View)
        );

        let (receipt, layout) = mutate(
            "close",
            WorkspaceMutation::CloseView {
                pane_id: terminal.clone(),
            },
        );
        committed(&receipt);
        assert_eq!(layout, before.sessions[0].tabs[0].layout);
        assert_eq!(
            actor
                .snapshot()
                .unwrap()
                .surface(&surface.id)
                .unwrap()
                .status,
            SurfaceStatus::Running
        );
    }

    #[test]
    fn view_requests_that_cannot_apply_change_nothing() {
        let (actor, effects, _, terminal) = running_terminal();
        let content_pane = mutate_current(
            &actor,
            "open",
            open_content(&terminal, host_content(&["a.rs"])),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let reject = |id: &str, operation: WorkspaceMutation| {
            let before = actor.snapshot().unwrap();
            let error = actor
                .mutate(request(&actor, id, before.revision, operation))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}: {error}");
            assert_eq!(actor.snapshot().unwrap(), before, "{id}");
            assert!(
                actor.outcome(MutationId::new(id)).unwrap().is_none(),
                "{id}"
            );
            error.message
        };
        let flip = |pane_id: &PaneId| WorkspaceMutation::SetPaneSide {
            pane_id: pane_id.clone(),
            side: PaneSide::Terminal,
        };
        let close = |pane_id: &PaneId| WorkspaceMutation::CloseView {
            pane_id: pane_id.clone(),
        };
        let move_out = |pane_id: &PaneId, geometry| WorkspaceMutation::MoveViewToPane {
            pane_id: pane_id.clone(),
            axis: SplitAxis::Horizontal,
            geometry,
        };
        let update = |pane_id: &PaneId, content| WorkspaceMutation::UpdateContent {
            pane_id: pane_id.clone(),
            content,
        };

        // Only a terminal carries a view.
        for (id, operation) in [
            ("show-content", show_view(&content_pane, host_content(&[]))),
            ("flip-content", flip(&content_pane)),
            ("close-content", close(&content_pane)),
            ("move-content", move_out(&content_pane, split_geometry())),
        ] {
            assert_eq!(
                reject(id, operation),
                format!("pane {content_pane} is a content pane, not a terminal")
            );
        }
        // A terminal without a view has none to flip, close, move or update.
        for (id, operation) in [
            ("flip-viewless", flip(&terminal)),
            ("close-viewless", close(&terminal)),
            ("move-viewless", move_out(&terminal, split_geometry())),
        ] {
            assert_eq!(
                reject(id, operation),
                format!("pane {terminal} carries no view")
            );
        }
        let message = reject("update-viewless", update(&terminal, host_content(&[])));
        assert!(message.contains("without a view"), "{message}");
        // An invalid URL reaches the workspace neither as a view nor as a pane.
        let browser =
            |url: &str| PaneContent::Browser(compi_protocol::BrowserContent { url: url.into() });
        for (id, operation) in [
            (
                "show-script",
                show_view(&terminal, browser("javascript:alert(1)")),
            ),
            (
                "open-script",
                open_content(&terminal, browser("javascript:alert(1)")),
            ),
        ] {
            let message = reject(id, operation);
            assert!(message.contains("scheme"), "{id}: {message}");
        }
        let missing = PaneId::new("missing-pane");
        for (id, operation) in [
            ("show-missing", show_view(&missing, host_content(&[]))),
            ("flip-missing", flip(&missing)),
            ("close-missing", close(&missing)),
            ("move-missing", move_out(&missing, split_geometry())),
        ] {
            let message = reject(id, operation);
            assert!(message.contains("was not found"), "{id}: {message}");
        }
        let relative = PaneContent::Files(FolderContent {
            root: "relative/project".into(),
            ..host_folder(&[])
        });
        let message = reject("show-relative", show_view(&terminal, relative.clone()));
        assert!(message.contains("not absolute"), "{message}");

        mutate_current(
            &actor,
            "show",
            show_view(&terminal, host_content(&["a.rs"])),
        )
        .unwrap();
        assert_eq!(
            reject(
                "update-kind",
                update(&terminal, settings_content(SettingsSection::Appearance))
            ),
            format!(
                "pane {terminal} shows files; an update cannot change what kind of content it shows"
            )
        );
        let message = reject("update-relative", update(&terminal, relative));
        assert!(message.contains("not absolute"), "{message}");
        let mut cramped = split_geometry();
        cramped.width = 200.0;
        let message = reject("move-cramped", move_out(&terminal, cramped));
        assert!(message.contains("minimum-sized"), "{message}");
        let revision = actor.snapshot().unwrap().revision;
        let mut launching = request(
            &actor,
            "show-launch",
            revision,
            show_view(&terminal, host_content(&[])),
        );
        launching.launch = Some(Box::new(compi_protocol::LaunchContext::default()));
        assert_eq!(
            actor.mutate(launching).unwrap_err().message,
            "launch context requires a launch operation"
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn moving_a_view_to_its_own_pane_puts_it_beside_the_shell() {
        let (actor, effects, surface, terminal) = running_terminal();
        let content = host_content(&["a.rs", "b.rs"]);
        mutate_current(&actor, "show", show_view(&terminal, content.clone())).unwrap();
        let before = actor.snapshot().unwrap();
        let receipt = mutate_current(
            &actor,
            "move",
            WorkspaceMutation::MoveViewToPane {
                pane_id: terminal.clone(),
                axis: SplitAxis::Vertical,
                geometry: split_geometry(),
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(
            receipt.affected_sessions,
            vec![before.sessions[0].id.clone()]
        );
        assert_eq!(
            receipt.affected_tabs,
            vec![before.sessions[0].tabs[0].id.clone()]
        );
        assert!(receipt.affected_surfaces.is_empty());
        assert_eq!(receipt.affected_panes.len(), 2);
        assert_eq!(receipt.affected_panes[0], terminal);
        let moved = actor.snapshot().unwrap();
        assert_eq!(
            moved.sessions[0].tabs[0].layout,
            LayoutNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(LayoutNode::terminal(terminal.clone(), surface.id.clone())),
                second: Box::new(LayoutNode::Content {
                    pane_id: receipt.affected_panes[1].clone(),
                    content,
                }),
            }
        );
        assert_eq!(moved.surfaces, before.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn a_browser_view_shows_flips_follows_its_page_closes_and_moves_out() {
        let (actor, effects, surface, terminal) = running_terminal();
        let before = actor.snapshot().unwrap();
        let browser =
            |url: &str| PaneContent::Browser(compi_protocol::BrowserContent { url: url.into() });
        let layout = || actor.snapshot().unwrap().sessions[0].tabs[0].layout.clone();
        let home = browser("http://localhost:5173/");
        let about = browser("http://localhost:5173/about");

        let receipt = mutate_current(&actor, "show", show_view(&terminal, home.clone())).unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(
            layout(),
            viewing(&terminal, &surface, &home, PaneSide::View)
        );
        // The shell shows again and the view keeps its page.
        mutate_current(
            &actor,
            "flip",
            WorkspaceMutation::SetPaneSide {
                pane_id: terminal.clone(),
                side: PaneSide::Terminal,
            },
        )
        .unwrap();
        assert_eq!(
            layout(),
            viewing(&terminal, &surface, &home, PaneSide::Terminal)
        );
        // The page going elsewhere updates the view's URL on the side it is on.
        mutate_current(
            &actor,
            "navigate",
            WorkspaceMutation::UpdateContent {
                pane_id: terminal.clone(),
                content: about.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            layout(),
            viewing(&terminal, &surface, &about, PaneSide::Terminal)
        );
        // Showing an address again shows the view at it.
        mutate_current(&actor, "show-again", show_view(&terminal, home.clone())).unwrap();
        assert_eq!(
            layout(),
            viewing(&terminal, &surface, &home, PaneSide::View)
        );
        mutate_current(
            &actor,
            "close",
            WorkspaceMutation::CloseView {
                pane_id: terminal.clone(),
            },
        )
        .unwrap();
        assert_eq!(layout(), before.sessions[0].tabs[0].layout);

        mutate_current(&actor, "show-about", show_view(&terminal, about.clone())).unwrap();
        let receipt = mutate_current(
            &actor,
            "move",
            WorkspaceMutation::MoveViewToPane {
                pane_id: terminal.clone(),
                axis: SplitAxis::Vertical,
                geometry: split_geometry(),
            },
        )
        .unwrap();
        assert_eq!(
            layout(),
            LayoutNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(LayoutNode::terminal(terminal.clone(), surface.id.clone())),
                second: Box::new(LayoutNode::Content {
                    pane_id: receipt.affected_panes[1].clone(),
                    content: about,
                }),
            }
        );
        // The shell ran through all of it at its size.
        assert_eq!(actor.snapshot().unwrap().surfaces, before.surfaces);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn view_changes_reach_restore_and_split_back_records() {
        let (actor, effects, surface, terminal) = running_terminal();
        let files = host_content(&["a.rs"]);
        mutate_current(&actor, "show", show_view(&terminal, files.clone())).unwrap();
        let settings_pane = mutate_current(
            &actor,
            "open-settings",
            open_content(&terminal, settings_content(SettingsSection::Terminal)),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let tab_a = actor.snapshot().unwrap().sessions[0].tabs[0].clone();
        let LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } = tab_a.layout.clone()
        else {
            unreachable!()
        };
        let arrange = |id: &str, layout: LayoutNode| {
            mutate_current(
                &actor,
                id,
                WorkspaceMutation::ArrangeTab {
                    tab_id: tab_a.id.clone(),
                    layout,
                },
            )
        };
        // Swapping leaves a restorable tree that holds the terminal and its view.
        arrange(
            "swap",
            LayoutNode::Split {
                axis,
                ratio,
                first: second,
                second: first,
            },
        )
        .unwrap();
        mutate_current(
            &actor,
            "flip",
            WorkspaceMutation::SetPaneSide {
                pane_id: terminal.clone(),
                side: PaneSide::Terminal,
            },
        )
        .unwrap();
        let flipped = viewing(&terminal, &surface, &files, PaneSide::Terminal);
        let swapped = actor.snapshot().unwrap().sessions[0].tabs[0].clone();
        let previous = swapped.previous_layout.as_deref().unwrap().clone();
        assert_eq!(leaf_node(&previous, &terminal), flipped);
        // Going back to the earlier arrangement moves panes only; the view stays flipped.
        arrange("restore", previous).unwrap();
        assert_eq!(
            leaf_node(
                &actor.snapshot().unwrap().sessions[0].tabs[0].layout,
                &terminal
            ),
            flipped
        );

        // Merge the terminal's tab into another, then drop its view.
        mutate_current(
            &actor,
            "tab-b",
            WorkspaceMutation::CreateTab {
                session_id: actor.snapshot().unwrap().sessions[0].id.clone(),
                label: "build".into(),
                cols: 80,
                rows: 24,
                working_directory: None,
            },
        )
        .unwrap();
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::Launch(_, _)
        ));
        let tabs = actor.snapshot().unwrap().sessions[0].tabs.clone();
        let (a_tab, b_tab) = (&tabs[0], &tabs[1]);
        let merged = LayoutNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(b_tab.layout.clone()),
            second: Box::new(a_tab.layout.clone()),
        };
        let merge = |id: &str, layout: LayoutNode| {
            mutate_current(
                &actor,
                id,
                WorkspaceMutation::MergeTabs {
                    tab_id: b_tab.id.clone(),
                    sources: vec![a_tab.id.clone()],
                    layout,
                },
            )
        };
        // Merging moves panes; it never changes what a terminal's view shows.
        let mut altered = merged.clone();
        *leaf_mut(&mut altered, &terminal).unwrap() =
            viewing(&terminal, &surface, &files, PaneSide::View);
        assert_eq!(
            merge("merge-altered", altered).unwrap_err().code,
            ErrorCode::InvalidRequest
        );
        merge("merge", merged).unwrap();
        mutate_current(
            &actor,
            "close-view",
            WorkspaceMutation::CloseView {
                pane_id: terminal.clone(),
            },
        )
        .unwrap();
        mutate_current(
            &actor,
            "split-back",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: b_tab.id.clone(),
            },
        )
        .unwrap();
        let restored = actor.snapshot().unwrap();
        let restored_a = restored.sessions[0]
            .tabs
            .iter()
            .find(|tab| tab.id == a_tab.id)
            .unwrap();
        assert_eq!(
            pane_ids(&restored_a.layout),
            vec![terminal.clone(), settings_pane]
        );
        assert_eq!(
            leaf_node(&restored_a.layout, &terminal),
            LayoutNode::terminal(terminal, surface.id)
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn detaching_a_terminal_carries_its_view() {
        let (actor, effects, surface, terminal) = running_terminal();
        let files = host_content(&["a.rs"]);
        mutate_current(&actor, "show", show_view(&terminal, files.clone())).unwrap();
        let content_pane = mutate_current(
            &actor,
            "open",
            open_content(&terminal, settings_content(SettingsSection::Terminal)),
        )
        .unwrap()
        .affected_panes[1]
            .clone();
        let detached = mutate_current(
            &actor,
            "detach",
            WorkspaceMutation::DetachPane {
                pane_id: terminal.clone(),
            },
        )
        .unwrap();
        assert_eq!(detached.affected_surfaces, vec![surface.id.clone()]);
        let after = actor.snapshot().unwrap();
        assert_eq!(
            pane_ids(&after.sessions[0].tabs[0].layout),
            vec![content_pane]
        );
        assert_eq!(
            after.sessions[0].tabs[1].layout,
            viewing(&terminal, &surface, &files, PaneSide::View)
        );
        assert_eq!(
            after.surface(&surface.id).unwrap().status,
            SurfaceStatus::Running
        );
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    /// A running terminal's tab followed by `count` content tabs, and every tab's ID in
    /// order.
    fn tabs_fixture(
        count: usize,
    ) -> (
        WorkspaceActor,
        Receiver<WorkspaceEffect>,
        SurfaceInfo,
        Vec<TabId>,
    ) {
        let (actor, effects, surface, _) = running_terminal();
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        for index in 1..=count {
            mutate_current(
                &actor,
                &format!("content-tab-{index}"),
                WorkspaceMutation::CreateContentTab {
                    session_id: session_id.clone(),
                    label: format!("t{index}"),
                    content: settings_content(SettingsSection::Notifications),
                },
            )
            .unwrap();
        }
        let tabs = actor.snapshot().unwrap().sessions[0]
            .tabs
            .iter()
            .map(|tab| tab.id.clone())
            .collect();
        (actor, effects, surface, tabs)
    }

    /// The first workspace's tabs in order, each as its fixture index followed by its
    /// group's name: `["0", "1A", "2A"]`.
    fn shape(actor: &WorkspaceActor, tabs: &[TabId]) -> Vec<String> {
        let snapshot = actor.snapshot().unwrap();
        let session = &snapshot.sessions[0];
        session
            .tabs
            .iter()
            .map(|tab| {
                let index = tabs.iter().position(|id| id == &tab.id).unwrap();
                let group = tab.group.as_ref().map_or("", |id| {
                    session.group(id).map(|group| group.name.as_str()).unwrap()
                });
                format!("{index}{group}")
            })
            .collect()
    }

    fn create_group(actor: &WorkspaceActor, tabs: &[&TabId], name: &str) -> TabGroupId {
        mutate_current(
            actor,
            &format!("group-{name}"),
            WorkspaceMutation::CreateTabGroup {
                tab_ids: tabs.iter().map(|tab| (*tab).clone()).collect(),
                name: name.into(),
                color: compi_protocol::TabGroupColor::Blue,
            },
        )
        .unwrap();
        actor
            .snapshot()
            .unwrap()
            .sessions
            .iter()
            .flat_map(|session| &session.groups)
            .find(|group| group.name == name)
            .unwrap()
            .id
            .clone()
    }

    fn set_group(actor: &WorkspaceActor, tab: &TabId, group: Option<&TabGroupId>) -> String {
        mutate_current(
            actor,
            &format!(
                "set-group-{tab}-{group:?}-{}",
                actor.snapshot().unwrap().revision
            ),
            WorkspaceMutation::SetTabGroup {
                tab_id: tab.clone(),
                group_id: group.cloned(),
            },
        )
        .unwrap()
        .operation_state
    }

    fn move_tab(actor: &WorkspaceActor, tab: &TabId, index: usize, group: TabPlacement) {
        let snapshot = actor.snapshot().unwrap();
        mutate_current(
            actor,
            &format!("move-{tab}-{}", snapshot.revision),
            WorkspaceMutation::MoveTab {
                session_id: snapshot.sessions[0].id.clone(),
                tab_id: tab.clone(),
                index,
                group,
            },
        )
        .unwrap();
    }

    fn move_group(actor: &WorkspaceActor, group: &TabGroupId, index: usize) {
        mutate_current(
            actor,
            &format!("move-{group}-{}", actor.snapshot().unwrap().revision),
            WorkspaceMutation::MoveTabGroup {
                group_id: group.clone(),
                index,
            },
        )
        .unwrap();
    }

    #[test]
    fn new_groups_gather_their_tabs_and_take_them_from_older_groups() {
        let (actor, _effects, _, tabs) = tabs_fixture(4);
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let receipt = mutate_current(
            &actor,
            "group-a",
            WorkspaceMutation::CreateTabGroup {
                tab_ids: vec![tabs[3].clone(), tabs[1].clone()],
                name: "A".into(),
                color: compi_protocol::TabGroupColor::Green,
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "committed");
        assert_eq!(receipt.affected_sessions, vec![session_id.clone()]);
        // Grouped tabs and the tab they moved past; the tabs before stay put.
        assert_eq!(
            receipt.affected_tabs,
            vec![tabs[1].clone(), tabs[3].clone(), tabs[2].clone()]
        );
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "3A", "2", "4"]);
        let group = &actor.snapshot().unwrap().sessions[0].groups[0];
        assert_eq!(
            (group.color, group.folded),
            (compi_protocol::TabGroupColor::Green, false)
        );

        create_group(&actor, &[&tabs[3], &tabs[4]], "B");
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "3B", "4B", "2"]);
        // Taking a group's last tab ends it.
        create_group(&actor, &[&tabs[1]], "C");
        assert_eq!(shape(&actor, &tabs), ["0", "1C", "3B", "4B", "2"]);
        let names: Vec<String> = actor.snapshot().unwrap().sessions[0]
            .groups
            .iter()
            .map(|group| group.name.clone())
            .collect();
        assert_eq!(names, ["B", "C"]);

        mutate_current(
            &actor,
            "other-session",
            WorkspaceMutation::CreateSession {
                label: "Other".into(),
            },
        )
        .unwrap();
        let other_session = actor.snapshot().unwrap().sessions[1].id.clone();
        let foreign = mutate_current(
            &actor,
            "other-tab",
            WorkspaceMutation::CreateContentTab {
                session_id: other_session,
                label: String::new(),
                content: settings_content(SettingsSection::Notifications),
            },
        )
        .unwrap()
        .affected_tabs[0]
            .clone();
        let ready = actor.snapshot().unwrap();
        for (id, tab_ids, name) in [
            ("group-none", vec![], String::new()),
            (
                "group-twice",
                vec![tabs[0].clone(), tabs[0].clone()],
                String::new(),
            ),
            (
                "group-foreign",
                vec![tabs[0].clone(), foreign],
                String::new(),
            ),
            (
                "group-missing",
                vec![TabId::new("tab-missing")],
                String::new(),
            ),
            ("group-long", vec![tabs[0].clone()], "x".repeat(257)),
        ] {
            let error = mutate_current(
                &actor,
                id,
                WorkspaceMutation::CreateTabGroup {
                    tab_ids,
                    name,
                    color: compi_protocol::TabGroupColor::Grey,
                },
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}");
            assert_eq!(actor.snapshot().unwrap(), ready, "{id}");
        }
    }

    #[test]
    fn tabs_join_after_a_groups_last_tab_and_leave_just_past_it() {
        let (actor, _effects, _, tabs) = tabs_fixture(4);
        let a = create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "2A", "3", "4"]);
        assert_eq!(set_group(&actor, &tabs[4], Some(&a)), "committed");
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "2A", "4A", "3"]);
        assert_eq!(set_group(&actor, &tabs[1], None), "committed");
        assert_eq!(shape(&actor, &tabs), ["0", "2A", "4A", "1", "3"]);
        assert_eq!(set_group(&actor, &tabs[1], None), "unchanged");
        assert_eq!(set_group(&actor, &tabs[2], Some(&a)), "unchanged");
        assert_eq!(set_group(&actor, &tabs[0], Some(&a)), "committed");
        assert_eq!(shape(&actor, &tabs), ["2A", "4A", "0A", "1", "3"]);

        // A group's only tab leaving ends the group where the tab is.
        let b = create_group(&actor, &[&tabs[3]], "B");
        set_group(&actor, &tabs[3], None);
        assert_eq!(shape(&actor, &tabs), ["2A", "4A", "0A", "1", "3"]);
        let after = actor.snapshot().unwrap();
        assert!(after.sessions[0].group(&b).is_none());

        // A group of another workspace cannot be joined.
        mutate_current(
            &actor,
            "other-session",
            WorkspaceMutation::CreateSession {
                label: "Other".into(),
            },
        )
        .unwrap();
        let other_session = actor.snapshot().unwrap().sessions[1].id.clone();
        let foreign = mutate_current(
            &actor,
            "other-tab",
            WorkspaceMutation::CreateContentTab {
                session_id: other_session,
                label: String::new(),
                content: settings_content(SettingsSection::Notifications),
            },
        )
        .unwrap()
        .affected_tabs[0]
            .clone();
        let error = mutate_current(
            &actor,
            "join-foreign",
            WorkspaceMutation::SetTabGroup {
                tab_id: foreign,
                group_id: Some(a),
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn moved_tabs_join_the_group_they_land_inside_and_keep_their_own_at_its_edge() {
        let (actor, _effects, _, tabs) = tabs_fixture(5);
        create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        let b = create_group(&actor, &[&tabs[4], &tabs[5]], "B");
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "2A", "3", "4B", "5B"]);
        // Inside A.
        move_tab(&actor, &tabs[3], 2, TabPlacement::Infer);
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "3A", "2A", "4B", "5B"]);
        // Past B, away from A: it leaves A.
        move_tab(&actor, &tabs[3], 5, TabPlacement::Infer);
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "2A", "4B", "5B", "3"]);
        // Between two groups is in neither.
        move_tab(&actor, &tabs[0], 2, TabPlacement::Infer);
        assert_eq!(shape(&actor, &tabs), ["1A", "2A", "0", "4B", "5B", "3"]);
        // At its own group's edge, a tab stays in it.
        move_tab(&actor, &tabs[2], 0, TabPlacement::Infer);
        assert_eq!(shape(&actor, &tabs), ["2A", "1A", "0", "4B", "5B", "3"]);
        // Inside another group, a tab joins it.
        move_tab(&actor, &tabs[1], 3, TabPlacement::Infer);
        assert_eq!(shape(&actor, &tabs), ["2A", "0", "4B", "1B", "5B", "3"]);
        // Leaving inside a group puts the tab after it, keeping the group whole.
        move_tab(&actor, &tabs[3], 3, TabPlacement::Leave);
        assert_eq!(shape(&actor, &tabs), ["2A", "0", "4B", "1B", "5B", "3"]);
        move_tab(&actor, &tabs[1], 1, TabPlacement::Leave);
        assert_eq!(shape(&actor, &tabs), ["2A", "1", "0", "4B", "5B", "3"]);
        // Joining away from a group gathers the group at the tab.
        move_tab(
            &actor,
            &tabs[3],
            0,
            TabPlacement::Join {
                group_id: b.clone(),
            },
        );
        assert_eq!(shape(&actor, &tabs), ["3B", "4B", "5B", "2A", "1", "0"]);

        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let error = mutate_current(
            &actor,
            "join-missing",
            WorkspaceMutation::MoveTab {
                session_id,
                tab_id: tabs[0].clone(),
                index: 0,
                group: TabPlacement::Join {
                    group_id: TabGroupId::new("group-missing"),
                },
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn tabs_move_to_another_workspace_leaving_their_group_behind() {
        let (actor, _effects, _, tabs) = tabs_fixture(3);
        let a = create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        mutate_current(
            &actor,
            "other-session",
            WorkspaceMutation::CreateSession {
                label: "Other".into(),
            },
        )
        .unwrap();
        let source = actor.snapshot().unwrap().sessions[0].id.clone();
        let other = actor.snapshot().unwrap().sessions[1].id.clone();
        let mut foreign = Vec::new();
        for index in 0..2 {
            foreign.push(
                mutate_current(
                    &actor,
                    &format!("other-tab-{index}"),
                    WorkspaceMutation::CreateContentTab {
                        session_id: other.clone(),
                        label: format!("o{index}"),
                        content: settings_content(SettingsSection::Notifications),
                    },
                )
                .unwrap()
                .affected_tabs[0]
                    .clone(),
            );
        }
        let b = create_group(&actor, &[&foreign[0]], "B");
        let other_shape = || -> Vec<(TabId, Option<TabGroupId>)> {
            actor.snapshot().unwrap().sessions[1]
                .tabs
                .iter()
                .map(|tab| (tab.id.clone(), tab.group.clone()))
                .collect()
        };
        let move_to_other = |tab: &TabId, index: usize, group: TabPlacement| {
            mutate_current(
                &actor,
                &format!("move-away-{tab}"),
                WorkspaceMutation::MoveTab {
                    session_id: other.clone(),
                    tab_id: tab.clone(),
                    index,
                    group,
                },
            )
            .unwrap()
        };

        // Appended past the end, it leaves group A, which keeps its other tab.
        let receipt = move_to_other(&tabs[2], usize::MAX, TabPlacement::Infer);
        assert_eq!(receipt.affected_sessions, [source.clone(), other.clone()]);
        assert!(receipt.affected_tabs.contains(&tabs[2]));
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "3"]);
        assert_eq!(
            other_shape(),
            [
                (foreign[0].clone(), Some(b.clone())),
                (foreign[1].clone(), None),
                (tabs[2].clone(), None),
            ]
        );

        // Joining a group of the target; group A goes with its last tab.
        move_to_other(
            &tabs[1],
            0,
            TabPlacement::Join {
                group_id: b.clone(),
            },
        );
        assert_eq!(shape(&actor, &tabs), ["0", "3"]);
        assert!(actor.snapshot().unwrap().sessions[0].group(&a).is_none());
        assert_eq!(
            other_shape(),
            [
                (tabs[1].clone(), Some(b.clone())),
                (foreign[0].clone(), Some(b.clone())),
                (foreign[1].clone(), None),
                (tabs[2].clone(), None),
            ]
        );

        // A group of the source workspace cannot be joined from the target.
        let c = create_group(&actor, &[&tabs[3]], "C");
        let error = mutate_current(
            &actor,
            "join-source-group",
            WorkspaceMutation::MoveTab {
                session_id: other.clone(),
                tab_id: tabs[0].clone(),
                index: 0,
                group: TabPlacement::Join { group_id: c },
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn moved_groups_keep_their_tabs_together_and_skip_past_other_groups() {
        let (actor, _effects, _, tabs) = tabs_fixture(5);
        let a = create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        let b = create_group(&actor, &[&tabs[4], &tabs[5]], "B");
        move_group(&actor, &a, 0);
        assert_eq!(shape(&actor, &tabs), ["1A", "2A", "0", "3", "4B", "5B"]);
        // Index 3 among [0, 3, 4B, 5B] is inside B.
        move_group(&actor, &a, 3);
        assert_eq!(shape(&actor, &tabs), ["0", "3", "4B", "5B", "1A", "2A"]);
        move_group(&actor, &b, 1);
        assert_eq!(shape(&actor, &tabs), ["0", "4B", "5B", "3", "1A", "2A"]);
        move_group(&actor, &b, 99);
        assert_eq!(shape(&actor, &tabs), ["0", "3", "1A", "2A", "4B", "5B"]);
        let error = mutate_current(
            &actor,
            "move-missing",
            WorkspaceMutation::MoveTabGroup {
                group_id: TabGroupId::new("group-missing"),
                index: 0,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn groups_update_what_is_given_and_ungroup_in_place() {
        let (actor, _effects, _, tabs) = tabs_fixture(3);
        let a = create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        mutate_current(
            &actor,
            "update-all",
            WorkspaceMutation::UpdateTabGroup {
                group_id: a.clone(),
                name: Some("Build".into()),
                color: Some(compi_protocol::TabGroupColor::Red),
                folded: Some(true),
            },
        )
        .unwrap();
        mutate_current(
            &actor,
            "update-color",
            WorkspaceMutation::UpdateTabGroup {
                group_id: a.clone(),
                name: None,
                color: Some(compi_protocol::TabGroupColor::Cyan),
                folded: None,
            },
        )
        .unwrap();
        let group = actor.snapshot().unwrap().sessions[0].groups[0].clone();
        assert_eq!(
            group,
            TabGroup {
                id: a.clone(),
                name: "Build".into(),
                color: compi_protocol::TabGroupColor::Cyan,
                folded: true,
            }
        );
        for (id, name) in [
            ("update-nothing", None),
            ("update-long", Some("x".repeat(257))),
        ] {
            let error = mutate_current(
                &actor,
                id,
                WorkspaceMutation::UpdateTabGroup {
                    group_id: a.clone(),
                    name,
                    color: None,
                    folded: None,
                },
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}");
        }

        let receipt = mutate_current(
            &actor,
            "ungroup",
            WorkspaceMutation::Ungroup {
                group_id: a.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            receipt.affected_tabs,
            vec![tabs[1].clone(), tabs[2].clone()]
        );
        assert_eq!(shape(&actor, &tabs), ["0", "1", "2", "3"]);
        assert!(actor.snapshot().unwrap().sessions[0].groups.is_empty());
    }

    #[test]
    fn closing_a_group_ends_its_shells_and_drops_it_once_they_exit() {
        let (actor, effects, surface, tabs) = tabs_fixture(3);
        // Without a process to end, the group's tabs close at once.
        let b = create_group(&actor, &[&tabs[3]], "B");
        let receipt = mutate_current(
            &actor,
            "close-b",
            WorkspaceMutation::RemoveTabGroup { group_id: b },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "removed");
        assert_eq!(shape(&actor, &tabs), ["0", "1", "2"]);
        assert!(actor.snapshot().unwrap().sessions[0].groups.is_empty());

        // The running shell holds its tab, and the group, until it exits.
        let a = create_group(&actor, &[&tabs[0], &tabs[2]], "A");
        let receipt = mutate_current(
            &actor,
            "close-a",
            WorkspaceMutation::RemoveTabGroup { group_id: a },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "ending");
        assert_eq!(receipt.affected_surfaces, vec![surface.id.clone()]);
        assert!(matches!(
            effects.recv().unwrap(),
            WorkspaceEffect::End { .. }
        ));
        let ending = actor.snapshot().unwrap();
        assert_eq!(shape(&actor, &tabs), ["0A", "1"]);
        actor.observe(RuntimeObservation::Exited {
            surface_id: surface.id.clone(),
            process_lifetime_id: surface.process_lifetime_id.clone(),
            exit_code: 0,
        });
        let removed = wait_revision(&actor, ending.revision + 1);
        assert_eq!(shape(&actor, &tabs), ["1"]);
        assert!(removed.sessions[0].groups.is_empty());
    }

    #[test]
    fn merged_and_detached_tabs_keep_their_groups() {
        let (actor, _effects, _, tabs) = tabs_fixture(3);
        create_group(&actor, &[&tabs[1], &tabs[2]], "A");
        let b = create_group(&actor, &[&tabs[3]], "B");
        let before = actor.snapshot().unwrap();
        let layout = |index: usize| before.sessions[0].tabs[index].layout.clone();
        let split = |first: LayoutNode, second: LayoutNode| LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        // Merging A's second tab and B's only one into the ungrouped tab ends B.
        mutate_current(
            &actor,
            "merge",
            WorkspaceMutation::MergeTabs {
                tab_id: tabs[0].clone(),
                sources: vec![tabs[2].clone(), tabs[3].clone()],
                layout: split(layout(0), split(layout(2), layout(3))),
            },
        )
        .unwrap();
        assert_eq!(shape(&actor, &tabs), ["0", "1A"]);
        assert!(actor.snapshot().unwrap().sessions[0].group(&b).is_none());
        // Splitting rejoins A, which still exists, but not the ended B.
        mutate_current(
            &actor,
            "unmerge",
            WorkspaceMutation::SplitMergedTabs {
                tab_id: tabs[0].clone(),
            },
        )
        .unwrap();
        assert_eq!(shape(&actor, &tabs), ["0", "1A", "2A", "3"]);

        // A pane detached from a grouped tab opens beside it in the group.
        let grouped = actor.snapshot().unwrap();
        mutate_current(
            &actor,
            "merge-into-group",
            WorkspaceMutation::MergeTabs {
                tab_id: tabs[1].clone(),
                sources: vec![tabs[3].clone()],
                layout: split(
                    grouped.sessions[0].tabs[1].layout.clone(),
                    grouped.sessions[0].tabs[3].layout.clone(),
                ),
            },
        )
        .unwrap();
        let pane_id = pane_ids(&grouped.sessions[0].tabs[3].layout)[0].clone();
        let receipt =
            mutate_current(&actor, "detach", WorkspaceMutation::DetachPane { pane_id }).unwrap();
        let after = actor.snapshot().unwrap();
        let detached = &after.sessions[0].tabs[2];
        assert_eq!(detached.id, receipt.affected_tabs[0]);
        assert_eq!(detached.group, after.sessions[0].tabs[1].group);
        assert!(detached.group.is_some());
        assert_eq!(after.sessions[0].tabs[3].id, tabs[2]);
    }

    /// Thread `id`'s chat, working in the host folder of `host_folder`.
    fn thread(id: &str) -> compi_protocol::chat::ChatContent {
        compi_protocol::chat::ChatContent {
            id: id.into(),
            harness: Default::default(),
            environment: ContentEnvironment::Host,
            folder: host_folder(&[]).root,
            prefer: None,
            session: None,
            worktree: None,
            draft_location: None,
        }
    }

    #[test]
    fn closing_a_chat_pane_ends_its_terminal_like_any_other() {
        let (actor, effects, surface, terminal) = running_terminal();
        mutate_current(
            &actor,
            "split",
            WorkspaceMutation::SplitPane {
                pane_id: terminal.clone(),
                axis: SplitAxis::Horizontal,
                cols: 80,
                rows: 24,
                working_directory: None,
                geometry: split_geometry(),
            },
        )
        .unwrap();
        let WorkspaceEffect::Launch(plain, _) = effects.recv().unwrap() else {
            panic!("splitting launches a terminal");
        };
        mutate_current(
            &actor,
            "show",
            show_view(&terminal, PaneContent::Chat(thread("chat-1"))),
        )
        .unwrap();
        let receipt = mutate_current(
            &actor,
            "close-chat",
            WorkspaceMutation::RemovePane {
                pane_id: terminal.clone(),
            },
        )
        .unwrap();
        assert_eq!(receipt.operation_state, "ending");
        let WorkspaceEffect::End {
            surface_id,
            process_lifetime_id,
        } = effects.recv().unwrap()
        else {
            panic!("closing the chat's pane ends its terminal");
        };
        assert_eq!(surface_id, surface.id);
        assert_eq!(process_lifetime_id, surface.process_lifetime_id);
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
        let ending = actor.snapshot().unwrap();
        assert_eq!(
            ending.surface(&surface.id).unwrap().status,
            SurfaceStatus::Ending
        );
        actor.observe(RuntimeObservation::Exited {
            surface_id,
            process_lifetime_id,
            exit_code: 0,
        });
        // Project discovery can also advance the revision; only removal proves exit cleanup.
        let closed = wait_for(&actor, "the chat terminal's removal", |workspace| {
            workspace.surface(&surface.id).is_none()
        });
        assert_eq!(closed.surfaces.len(), 1);
        assert_eq!(closed.surfaces[0].id, plain.id);
        assert_eq!(
            closed.surfaces[0].process_lifetime_id,
            plain.process_lifetime_id
        );
        assert!(matches!(
            &closed.sessions[0].tabs[0].layout,
            LayoutNode::Pane { surface_id, view: None, .. } if *surface_id == plain.id
        ));
    }

    #[test]
    fn a_thread_opens_as_a_content_tab() {
        let (actor, effects, _surface, _terminal) = running_terminal();
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let chat = thread("chat-1");
        let opened = mutate_current(
            &actor,
            "open-thread",
            WorkspaceMutation::OpenThread {
                session_id,
                chat: chat.clone(),
            },
        )
        .unwrap();
        let tab = actor.snapshot().unwrap().sessions[0].tabs[1].clone();
        assert_eq!(opened.affected_tabs, vec![tab.id]);
        assert_eq!(tab.label, "compi-content-project");
        assert_eq!(
            tab.layout,
            LayoutNode::Content {
                pane_id: opened.affected_panes[0].clone(),
                content: PaneContent::Chat(chat),
            }
        );
        assert!(opened.affected_surfaces.is_empty());
        assert!(matches!(effects.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn a_thread_worktree_takes_its_branch_rename_once_and_nothing_else() {
        let (actor, _effects, _surface, _terminal) = running_terminal();
        let session_id = actor.snapshot().unwrap().sessions[0].id.clone();
        let mut chat = thread("chat-1");
        let repo = chat.folder.clone();
        chat.folder = format!("{repo}/827e1e");
        chat.worktree = Some(compi_protocol::chat::ChatWorktree {
            repo: repo.clone(),
            branch: "compi/827e1e".into(),
        });
        let pane_id = mutate_current(
            &actor,
            "open-thread",
            WorkspaceMutation::OpenThread {
                session_id,
                chat: chat.clone(),
            },
        )
        .unwrap()
        .affected_panes[0]
            .clone();
        let update = |chat: &compi_protocol::chat::ChatContent| WorkspaceMutation::UpdateContent {
            pane_id: pane_id.clone(),
            content: PaneContent::Chat(chat.clone()),
        };
        let with_branch = |branch: &str| {
            let mut chat = chat.clone();
            chat.worktree.as_mut().unwrap().branch = branch.into();
            chat
        };
        let rejected = |id: &str, chat: &compi_protocol::chat::ChatContent| {
            let error = mutate_current(&actor, id, update(chat)).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{id}: {error}");
        };

        // Another folder, repository, or a second rename is refused.
        let mut moved = chat.clone();
        moved.folder = format!("{repo}/abc123");
        rejected("other-folder", &moved);
        let mut other_repo = with_branch("compi/fix-sizes");
        other_repo.worktree.as_mut().unwrap().repo = format!("{repo}-other");
        rejected("other-repo", &other_repo);

        // The daemon's one rename from `compi/<id>` is taken.
        let named = with_branch("compi/fix-sizes");
        let receipt = mutate_current(&actor, "rename", update(&named)).unwrap();
        assert_eq!(receipt.operation_state, "committed");
        // Once named, the branch never changes again.
        let mut renamed_again = named.clone();
        renamed_again.worktree.as_mut().unwrap().branch = "compi/other".into();
        rejected("rename-again", &renamed_again);
    }
}
