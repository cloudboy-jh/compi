//! The palette: a drop-down list of commands. [`choices`] matches and groups them; the
//! window fills it from the command registry and the commands run last. Commands only
//! useful as keys are left out, and families (Arrange, Git, …) are one › row that opens
//! their commands; a search finds those commands directly.
//!
//! Open file…, Find file in project, Jump to project and Threads open the palette scoped
//! to Files, Project files, Projects or Threads, and a family row to its family: a chip
//! beside the query that its × or Backspace in an empty query removes. A thread row's ×
//! or Delete (with nothing typed) deletes the thread. Project files searches every file
//! of the selected tab's project in the daemon and, with nothing typed, lists the
//! project's files opened last. The folder's files and the threads are listed off the
//! UI thread.

use super::*;
use crate::chat::{age_label, thread_status, thread_title};
use crate::project_history::ProjectHistory;
use commands::{CommandCategory, CommandFamily, PaletteRole};
use compi_protocol::chat::ThreadInfo;
use compi_protocol::{ContentEnvironment, Project};

const SCOPED_PROJECTS: usize = 50;
const SCOPED_FILES: usize = 50;
const SCOPED_THREADS: usize = 100;
/// How long to wait before asking again while the daemon still reads a project's files.
const INDEXING_RETRY: Duration = Duration::from_millis(700);
/// How long typing must pause before the folder is searched.
const FILE_SEARCH_DELAY: Duration = Duration::from_millis(120);

static NEXT_FILE_SEARCH: AtomicU64 = AtomicU64::new(1);
static NEXT_THREAD_LISTING: AtomicU64 = AtomicU64::new(1);
static NEXT_PROJECT_SEARCH: AtomicU64 = AtomicU64::new(1);

/// The daemon's threads, listed over a connection of their own. It blocks, so it runs
/// off the UI thread.
pub(super) fn fetch_threads(target: &ConnectionTarget) -> Result<Vec<ThreadInfo>, String> {
    (|| -> crate::Result<_> { target.connect()?.list_threads() })()
        .map_err(|error| error.to_string())
}

/// What the palette lists: commands, or only one kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Projects,
    Files,
    /// Every file of the selected tab's project.
    ProjectFiles,
    Threads,
    /// The commands behind a family's › row.
    Family(CommandFamily),
}

impl Scope {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Files => "Files",
            Self::ProjectFiles => "Project files",
            Self::Threads => "Threads",
            Self::Family(family) => family.label(),
        }
    }
}

/// What a row does when chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Command(Command),
    /// A family's › row: the palette lists its commands.
    Family(CommandFamily),
    /// A visited directory, opened in a new tab.
    Project(String),
    /// An absolute path in the searched folder's environment, opened in the editor.
    File(String),
    /// A thread, by its chat's id: opened in a pane, or its pane focused.
    Thread(String),
}

pub(super) struct CommandEntry {
    pub command: Command,
    pub title: String,
    pub shortcut: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileHit {
    /// Absolute, in the folder's environment.
    pub path: String,
    /// Relative to the searched folder.
    pub relative: String,
}

/// Where the file search for the current query stands.
#[derive(Clone, Copy)]
pub(super) enum Files<'a> {
    /// The focused pane has no searchable folder.
    Unavailable,
    /// Nothing to search for yet.
    Idle,
    Searching,
    Found(&'a [FileHit]),
    Failed(&'a str),
}

/// Where the daemon's threads list stands.
#[derive(Clone, Copy)]
pub(super) enum Threads<'a> {
    Listing,
    Listed(&'a [ThreadInfo]),
    Failed(&'a str),
}

/// Where the project's file search for the current query stands.
#[derive(Clone, Copy)]
pub(super) enum ProjectFiles<'a> {
    /// The selected tab has no project.
    NoProject,
    /// Nothing typed: the project's files opened last, most recent first.
    Recent(&'a [FileHit]),
    Searching,
    /// `indexing`: the daemon is still reading the project's files, so more may match.
    Found {
        hits: &'a [FileHit],
        indexing: bool,
    },
    Failed(&'a str),
}

pub(super) struct Sources<'a> {
    /// Every command, in registry order.
    pub commands: &'a [CommandEntry],
    /// The commands run last from the palette, most recent first.
    pub recent: &'a [Command],
    pub projects: &'a ProjectHistory,
    /// Why a new tab cannot open now, which disables project rows.
    pub project_reason: Option<&'a str>,
    /// What Settings → Projects set for a visited folder taken as a project.
    pub project_look: &'a dyn Fn(&str) -> ProjectLook,
    pub files: Files<'a>,
    /// The Project files scope's rows.
    pub project_files: ProjectFiles<'a>,
    /// Newest first, as the daemon lists them.
    pub threads: Threads<'a>,
    /// Now, in milliseconds since the epoch, for the threads' ages.
    pub now_ms: u64,
}

/// What Settings → Projects set for a project the palette lists: the name it goes by,
/// else its folder's, whether it is pinned, which lists it first, and whether it is
/// archived, which leaves it out.
#[derive(Default)]
pub(super) struct ProjectLook {
    pub name: Option<String>,
    pub pinned: bool,
    pub archived: bool,
}

#[derive(Debug)]
pub(super) struct Row {
    pub title: String,
    pub detail: String,
    pub reason: Option<String>,
    pub target: Target,
}

pub(super) struct Group {
    pub label: &'static str,
    pub rows: Vec<Row>,
    /// A line in place of rows still to come, or why there are none.
    pub note: Option<String>,
}

/// The palette's groups for `query`. Unscoped it lists commands: with nothing typed, the
/// commands run last, then each category's commands that can run now with its families'
/// › rows; typed, every listed command and family member that matches, and the families
/// whose name does. A scope lists its one kind, with a note when it has no rows.
pub(super) fn choices(query: &str, scope: Option<Scope>, sources: &Sources) -> Vec<Group> {
    let query = query.trim();
    let mut groups = Vec::new();
    let listed = || {
        sources
            .commands
            .iter()
            .filter(|entry| entry.command.palette_role() != PaletteRole::ShortcutOnly)
    };
    match scope {
        None if query.is_empty() => {
            let recent = sources
                .recent
                .iter()
                .filter_map(|command| listed().find(|entry| entry.command == *command))
                .filter(|entry| entry.reason.is_none())
                .map(command_row)
                .collect();
            push_group(&mut groups, "Recent", recent, None);
            for category in CommandCategory::ALL {
                let rows = listed()
                    .filter(|entry| {
                        entry.command.category() == category
                            && entry.command.palette_role() == PaletteRole::Top
                            && entry.reason.is_none()
                    })
                    .map(command_row)
                    .chain(
                        CommandFamily::ALL
                            .into_iter()
                            .filter(|family| family.category() == category)
                            .map(family_row),
                    )
                    .collect();
                push_group(&mut groups, category.label(), rows, None);
            }
        }
        None => {
            let rows: Vec<Row> = CommandFamily::ALL
                .into_iter()
                .filter(|family| family.matches_query(query))
                .map(family_row)
                .chain(
                    listed()
                        .filter(|entry| entry.command.spec().matches_query(query))
                        .map(command_row),
                )
                .collect();
            let note = rows
                .is_empty()
                .then(|| format!("No command matches “{query}”"));
            push_group(&mut groups, "Commands", rows, note);
        }
        Some(Scope::Family(family)) => {
            let rows: Vec<Row> = listed()
                .filter(|entry| {
                    entry.command.palette_role() == PaletteRole::Member(family)
                        && entry.command.spec().matches_query(query)
                })
                .map(command_row)
                .collect();
            let note = rows
                .is_empty()
                .then(|| format!("No command matches “{query}”"));
            push_group(&mut groups, family.label(), rows, note);
        }
        Some(Scope::Threads) => {
            let (rows, note) = thread_rows(query, sources);
            push_group(&mut groups, "Threads", rows, note);
        }
        Some(Scope::Projects) => {
            // An empty query ranks by frecency alone; only typed text is fuzzy-matched,
            // to the folder or the name its project goes by. Pinned projects come
            // first, before the limit; archived ones are left out.
            let mut found: Vec<(&str, ProjectLook)> = sources
                .projects
                .search_named(query, |path| (sources.project_look)(path).name)
                .into_iter()
                .map(|path| (path, (sources.project_look)(path)))
                .filter(|(_, look)| !look.archived)
                .collect();
            found.sort_by_key(|(_, look)| !look.pinned);
            let rows: Vec<Row> = found
                .into_iter()
                .take(SCOPED_PROJECTS)
                .map(|(path, look)| Row {
                    title: look.name.unwrap_or_else(|| concise_path_title(path)),
                    detail: path.to_owned(),
                    reason: sources.project_reason.map(str::to_owned),
                    target: Target::Project(path.to_owned()),
                })
                .collect();
            let note = rows.is_empty().then(|| {
                if query.is_empty() {
                    "No visited folders yet; Compi lists the folders your shells visit".to_owned()
                } else {
                    format!("No visited folder matches “{query}”")
                }
            });
            push_group(&mut groups, "Projects", rows, note);
        }
        Some(Scope::Files) => {
            let (rows, note) = match sources.files {
                Files::Unavailable => (
                    Vec::new(),
                    Some("This pane has no folder to search".to_owned()),
                ),
                Files::Idle => (
                    Vec::new(),
                    Some("Type to search this folder's files".to_owned()),
                ),
                Files::Searching => (Vec::new(), Some("Searching files…".to_owned())),
                Files::Failed(error) => {
                    (Vec::new(), Some(format!("Could not search files: {error}")))
                }
                Files::Found(hits) => {
                    let rows: Vec<Row> = hits
                        .iter()
                        .take(SCOPED_FILES)
                        .map(|hit| Row {
                            title: content::file_name(&hit.path).to_owned(),
                            detail: hit.relative.clone(),
                            reason: None,
                            target: Target::File(hit.path.clone()),
                        })
                        .collect();
                    let note = rows
                        .is_empty()
                        .then(|| format!("No file matches “{query}”"));
                    (rows, note)
                }
            };
            push_group(&mut groups, "Files", rows, note);
        }
        Some(Scope::ProjectFiles) => {
            let (rows, note) = project_file_rows(query, sources.project_files);
            push_group(&mut groups, "Project files", rows, note);
        }
    }
    groups
}

/// A command's row: its name, and its shortcut for the right end.
fn command_row(entry: &CommandEntry) -> Row {
    Row {
        title: entry.title.clone(),
        detail: entry.shortcut.clone(),
        reason: entry.reason.clone(),
        target: Target::Command(entry.command),
    }
}

fn family_row(family: CommandFamily) -> Row {
    Row {
        title: family.label().to_owned(),
        detail: String::new(),
        reason: None,
        target: Target::Family(family),
    }
}

/// The Project files group's rows: the file's name, then its folder within the project;
/// and the note in place of rows still to come or none matching, or while the daemon
/// still reads the project's files.
fn project_file_rows(query: &str, files: ProjectFiles) -> (Vec<Row>, Option<String>) {
    let rows = |hits: &[FileHit]| -> Vec<Row> {
        hits.iter()
            .take(SCOPED_FILES)
            .map(|hit| Row {
                title: content::file_name(&hit.path).to_owned(),
                detail: hit
                    .relative
                    .rsplit_once(['/', '\\'])
                    .map_or("", |(folder, _)| folder)
                    .to_owned(),
                reason: None,
                target: Target::File(hit.path.clone()),
            })
            .collect()
    };
    match files {
        ProjectFiles::NoProject => (Vec::new(), Some("This tab has no project yet".to_owned())),
        ProjectFiles::Recent(hits) => {
            let rows = rows(hits);
            let note = rows
                .is_empty()
                .then(|| "No files opened in this project yet; type to search it".to_owned());
            (rows, note)
        }
        ProjectFiles::Searching => (Vec::new(), Some("Searching files…".to_owned())),
        ProjectFiles::Failed(error) => {
            (Vec::new(), Some(format!("Could not search files: {error}")))
        }
        ProjectFiles::Found { hits, indexing } => {
            let rows = rows(hits);
            let note = if indexing {
                Some("Still reading this project's files; more may match".to_owned())
            } else {
                rows.is_empty()
                    .then(|| format!("No file matches “{query}”"))
            };
            (rows, note)
        }
    }
}

/// The Threads scope's rows for `query`, and the note in place of rows still to come or
/// none matching.
fn thread_rows(query: &str, sources: &Sources) -> (Vec<Row>, Option<String>) {
    let threads = match sources.threads {
        Threads::Listing => return (Vec::new(), Some("Listing threads…".to_owned())),
        Threads::Failed(error) => {
            return (Vec::new(), Some(format!("Could not list threads: {error}")));
        }
        Threads::Listed(threads) => threads,
    };
    let rows: Vec<Row> = threads
        .iter()
        .filter(|thread| {
            query.is_empty()
                || words_match(
                    &format!("{} {}", thread_title(thread), thread.chat.folder),
                    query,
                )
        })
        .take(SCOPED_THREADS)
        .map(|thread| Row {
            title: thread_title(thread).to_owned(),
            detail: format!(
                "{} · {} · {}",
                super::chat::folder_label(&thread.chat.folder),
                age_label(thread.updated_ms, sources.now_ms),
                thread_status(thread)
            ),
            reason: None,
            target: Target::Thread(thread.chat.id.clone()),
        })
        .collect();
    let note = rows.is_empty().then(|| {
        if query.is_empty() {
            "No threads yet; New chat starts one".to_owned()
        } else {
            format!("No thread matches “{query}”")
        }
    });
    (rows, note)
}

fn push_group(groups: &mut Vec<Group>, label: &'static str, rows: Vec<Row>, note: Option<String>) {
    if !rows.is_empty() || note.is_some() {
        groups.push(Group { label, rows, note });
    }
}

/// Every query word occurs in `haystack`, ignoring case.
fn words_match(haystack: &str, query: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// `path` relative to `folder` when inside it, with `/` or Windows `\` separators.
fn relative_path(path: &str, folder: &str) -> String {
    const SEPARATORS: [char; 2] = ['/', '\\'];
    path.strip_prefix(folder.trim_end_matches(SEPARATORS))
        .filter(|rest| rest.starts_with(SEPARATORS))
        .map_or(path, |rest| rest.trim_start_matches(SEPARATORS))
        .to_owned()
}

/// The palette's state beyond its query: the scope chip, the file searches and the
/// threads.
#[derive(Default)]
pub(in crate::gui) struct PaletteState {
    scope: Option<Scope>,
    /// The focused pane's folder when the palette opened, if it can be searched.
    files: Option<FileSearch>,
    /// The selected tab's project when the palette opened, if it has one.
    project: Option<ProjectSearch>,
    threads: ThreadList,
    /// The listing a reply must answer to be shown; earlier ones are stale.
    threads_request: u64,
}

#[derive(Default)]
enum ThreadList {
    #[default]
    Listing,
    Listed(Vec<ThreadInfo>),
    Failed(String),
}

struct FileSearch {
    pane_id: PaneId,
    environment: ContentEnvironment,
    folder: String,
    surface_id: SurfaceId,
    /// The query `state` answers.
    query: String,
    /// The search a reply must carry to be shown; earlier ones are stale.
    request: Arc<AtomicU64>,
    state: FileState,
}

enum FileState {
    Idle,
    Searching,
    Found(Vec<FileHit>),
    Failed(String),
}

struct ProjectSearch {
    project: Project,
    /// The pane files open beside: the selected tab's focused pane.
    pane_id: Option<PaneId>,
    /// The query `state` answers.
    query: String,
    /// The search a reply must carry to be shown; earlier ones are stale.
    request: Arc<AtomicU64>,
    state: ProjectFileState,
}

enum ProjectFileState {
    Idle,
    Searching,
    Found { hits: Vec<FileHit>, indexing: bool },
    Failed(String),
}

impl CompiApp {
    /// Opens the palette, scoped to one kind or listing commands; the Threads scope
    /// lists the daemon's threads.
    pub(super) fn open_palette(&mut self, scope: Option<Scope>, cx: &mut Context<Self>) {
        self.open_overlay(Overlay::Palette, "");
        let files = self.file_scope().ok().and_then(|scope| {
            Some(FileSearch {
                surface_id: scope.search.ok()?,
                pane_id: scope.pane_id,
                environment: scope.environment,
                folder: scope.folder,
                query: String::new(),
                request: Arc::new(AtomicU64::new(0)),
                state: FileState::Idle,
            })
        });
        let project = self
            .selected_tab()
            .and_then(|tab| tab.project.clone())
            .map(|project| ProjectSearch {
                project,
                pane_id: self.focused_pane().cloned(),
                query: String::new(),
                request: Arc::new(AtomicU64::new(0)),
                state: ProjectFileState::Idle,
            });
        self.palette = PaletteState {
            scope,
            files,
            project,
            ..PaletteState::default()
        };
        if scope == Some(Scope::Threads) {
            self.list_palette_threads(cx);
        }
    }

    /// Lists the daemon's threads off the UI thread; what is listed stays shown until
    /// the reply replaces it, and a reply to an older listing is dropped. The sidebar
    /// takes the listing too.
    fn list_palette_threads(&mut self, cx: &mut Context<Self>) {
        let request = NEXT_THREAD_LISTING.fetch_add(1, Ordering::Relaxed);
        self.palette.threads_request = request;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { fetch_threads(&target) })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(threads) = &listed {
                    this.sidebar_threads_listed(threads.clone());
                }
                if !matches!(this.overlay, Some(Overlay::Palette))
                    || this.palette.threads_request != request
                {
                    cx.notify();
                    return;
                }
                this.palette.threads = match listed {
                    Ok(threads) => ThreadList::Listed(threads),
                    Err(error) => ThreadList::Failed(error),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The listed thread whose chat is `chat`.
    pub(super) fn palette_thread(&self, chat: &str) -> Option<&ThreadInfo> {
        match &self.palette.threads {
            ThreadList::Listed(threads) => threads.iter().find(|thread| thread.chat.id == chat),
            _ => None,
        }
    }

    /// The thread of the palette's selected row, with nothing typed: what Delete deletes.
    pub(super) fn selected_palette_thread(&self, cx: &App) -> Option<String> {
        if !matches!(self.overlay, Some(Overlay::Palette)) || !self.ime_text.is_empty() {
            return None;
        }
        match self
            .palette_choices(cx)
            .0
            .into_iter()
            .nth(self.overlay_index)?
            .action
        {
            ChoiceAction::Thread(chat) => Some(chat),
            _ => None,
        }
    }

    /// Deletes thread `chat` off the UI thread, then lists the threads again. The daemon
    /// refuses while a pane or view holds the thread; its reason shows.
    pub(super) fn delete_thread(&mut self, chat: String, cx: &mut Context<Self>) {
        let worktree_chat = self
            .palette_thread(&chat)
            .filter(|thread| thread.chat.worktree.is_some())
            .map(|thread| thread.chat.clone());
        if let Some(chat_content) = worktree_chat {
            self.remove_worktree_flow(chat_content, None, false, cx);
            return;
        }
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let asked = chat.clone();
            let deleted = cx
                .background_executor()
                .spawn(async move {
                    (|| -> crate::Result<()> { target.connect()?.delete_thread(&asked) })()
                        .map_err(|error| error.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match deleted {
                    Ok(()) => this.finish_thread_deleted(&chat, cx),
                    Err(error) => {
                        this.global_error = Some(format!("Could not delete the thread: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Updates palette and sidebar thread lists after thread `chat` is deleted.
    pub(super) fn finish_thread_deleted(&mut self, chat: &str, cx: &mut Context<Self>) {
        if let ThreadList::Listed(threads) = &mut self.palette.threads {
            threads.retain(|thread| thread.chat.id != chat);
        }
        self.sidebar.workspace_changed();
        if matches!(self.overlay, Some(Overlay::Palette)) {
            let count = self.palette_choices(cx).0.len();
            self.overlay_index = self.overlay_index.min(count.saturating_sub(1));
            self.list_palette_threads(cx);
        }
    }

    pub(super) fn palette_scope(&self) -> Option<Scope> {
        self.palette.scope
    }

    /// Removes the scope chip: the palette lists commands again.
    pub(super) fn clear_palette_scope(&mut self) {
        if self.palette.scope.take().is_some() {
            self.overlay_index = 0;
            self.overlay_scroll.set_offset(point(px(0.0), px(0.0)));
            self.palette_query_changed();
        }
    }

    /// A family's › row was chosen: the palette lists its commands, with nothing typed.
    pub(super) fn open_palette_family(&mut self, family: commands::CommandFamily) {
        self.palette.scope = Some(Scope::Family(family));
        self.ime_text.clear();
        self.ime_marked_range = None;
        self.ime_selected_range = 0..0;
        self.overlay_index = 0;
        self.overlay_scroll.set_offset(point(px(0.0), px(0.0)));
    }

    /// Searches the folder, or in the Project files scope the project, for the new query
    /// once typing pauses; a reply to an older query is dropped.
    pub(super) fn palette_query_changed(&mut self) {
        self.search_palette_project();
        let wants_files = self.palette.scope == Some(Scope::Files);
        let query = self.ime_text.trim().to_owned();
        let Some(search) = self.palette.files.as_mut() else {
            return;
        };
        if query.is_empty() || !wants_files {
            search.request.store(0, Ordering::Relaxed);
            search.query.clear();
            search.state = FileState::Idle;
            return;
        }
        if search.query == query && !matches!(search.state, FileState::Idle) {
            return;
        }
        let request = NEXT_FILE_SEARCH.fetch_add(1, Ordering::Relaxed);
        search.request.store(request, Ordering::Relaxed);
        search.query = query.clone();
        search.state = FileState::Searching;
        let latest = search.request.clone();
        let (surface_id, folder) = (search.surface_id.clone(), search.folder.clone());
        let target = self.target.clone();
        let sender = self.event_tx.clone();
        thread::spawn(move || {
            thread::sleep(FILE_SEARCH_DELAY);
            if latest.load(Ordering::Relaxed) != request {
                return;
            }
            let result = (|| -> crate::Result<_> {
                target
                    .connect()?
                    .search_directory(surface_id, folder, query)
            })()
            .map_err(|error| error.to_string());
            sender.send(UiEvent::PaletteFilesSearched { request, result });
        });
    }

    /// The Project files scope's search: once typing pauses, then again every
    /// [`INDEXING_RETRY`] while the daemon still reads the project's files, until the
    /// query changes or the palette closes.
    fn search_palette_project(&mut self) {
        let wanted = self.palette.scope == Some(Scope::ProjectFiles);
        let query = self.ime_text.trim().to_owned();
        let Some(search) = self.palette.project.as_mut() else {
            return;
        };
        if query.is_empty() || !wanted {
            search.request.store(0, Ordering::Relaxed);
            search.query.clear();
            search.state = ProjectFileState::Idle;
            return;
        }
        if search.query == query && !matches!(search.state, ProjectFileState::Idle) {
            return;
        }
        let request = NEXT_PROJECT_SEARCH.fetch_add(1, Ordering::Relaxed);
        search.request.store(request, Ordering::Relaxed);
        search.query = query.clone();
        search.state = ProjectFileState::Searching;
        let latest = search.request.clone();
        let project = search.project.clone();
        let target = self.target.clone();
        let sender = self.event_tx.clone();
        thread::spawn(move || {
            thread::sleep(FILE_SEARCH_DELAY);
            // Only the palette still holding this search wants its answers.
            while latest.load(Ordering::Relaxed) == request && Arc::strong_count(&latest) > 1 {
                let result = (|| -> crate::Result<_> {
                    target
                        .connect()?
                        .search_project_files(project.clone(), query.clone())
                })()
                .map_err(|error| error.to_string());
                let indexing = matches!(result, Ok((_, true)));
                if !sender.send(UiEvent::PaletteProjectFilesSearched { request, result })
                    || !indexing
                {
                    return;
                }
                thread::sleep(INDEXING_RETRY);
            }
        });
    }

    pub(super) fn palette_project_files_searched(
        &mut self,
        request: u64,
        result: Result<(Vec<String>, bool), String>,
    ) {
        let open = matches!(self.overlay, Some(Overlay::Palette));
        let Some(search) = self
            .palette
            .project
            .as_mut()
            .filter(|search| search.request.load(Ordering::Relaxed) == request)
        else {
            return;
        };
        if !open {
            // Stops asking again while the daemon reads the project.
            search.request.store(0, Ordering::Relaxed);
            return;
        }
        search.state = match result {
            Ok((paths, indexing)) => ProjectFileState::Found {
                hits: paths
                    .into_iter()
                    .map(|path| FileHit {
                        relative: relative_path(&path, &search.project.root),
                        path,
                    })
                    .collect(),
                indexing,
            },
            Err(error) => ProjectFileState::Failed(error),
        };
    }

    pub(super) fn palette_files_searched(
        &mut self,
        request: u64,
        result: Result<Vec<compi_protocol::SearchEntry>, String>,
    ) {
        if !matches!(self.overlay, Some(Overlay::Palette)) {
            return;
        }
        let Some(search) = self
            .palette
            .files
            .as_mut()
            .filter(|search| search.request.load(Ordering::Relaxed) == request)
        else {
            return;
        };
        search.state = match result {
            Ok(entries) => FileState::Found(
                entries
                    .into_iter()
                    .filter(|entry| !entry.is_directory)
                    .map(|entry| FileHit {
                        relative: relative_path(&entry.path, &search.folder),
                        path: entry.path,
                    })
                    .collect(),
            ),
            Err(error) => FileState::Failed(error),
        };
    }

    /// The palette's rows as overlay choices, and the note under the last group: only
    /// the last group has one (a scope's only group, or Files).
    pub(super) fn palette_choices(
        &self,
        cx: &App,
    ) -> (Vec<Choice>, Option<(&'static str, String)>) {
        let mut groups = self.palette_groups(cx);
        let note = groups
            .last_mut()
            .and_then(|group| Some((group.label, group.note.take()?)));
        let choices = groups
            .into_iter()
            .flat_map(|group| {
                let label = group.label;
                group.rows.into_iter().map(move |row| Choice {
                    title: row.title,
                    detail: row.detail,
                    group: Some(label),
                    reason: row.reason,
                    action: match row.target {
                        Target::Family(family) => ChoiceAction::Family(family),
                        Target::Command(command) => ChoiceAction::Command(command),
                        Target::Project(path) => ChoiceAction::Project(path),
                        Target::File(path) => ChoiceAction::File(path),
                        Target::Thread(chat) => ChoiceAction::Thread(chat),
                    },
                })
            })
            .collect();
        (choices, note)
    }

    /// The palette's groups for the current query.
    fn palette_groups(&self, cx: &App) -> Vec<Group> {
        let context = self.command_context(cx);
        let commands: Vec<CommandEntry> = commands::REGISTRY
            .iter()
            .filter(|spec| spec.command.palette_role() != PaletteRole::ShortcutOnly)
            .map(|spec| CommandEntry {
                command: spec.command,
                title: self.command_label(spec.command).into(),
                shortcut: self.configured_shortcut(spec.command).unwrap_or("").into(),
                reason: spec.command.disabled_reason(&context).map(str::to_owned),
            })
            .collect();
        let recent_commands: Vec<Command> = self
            .state
            .recent_commands
            .iter()
            .filter_map(|id| commands::REGISTRY.iter().find(|spec| spec.id == id))
            .map(|spec| spec.command)
            .collect();
        let files = match self.palette.files.as_ref().map(|search| &search.state) {
            None => Files::Unavailable,
            Some(FileState::Idle) => Files::Idle,
            Some(FileState::Searching) => Files::Searching,
            Some(FileState::Found(hits)) => Files::Found(hits),
            Some(FileState::Failed(error)) => Files::Failed(error),
        };
        let threads = match &self.palette.threads {
            ThreadList::Listing => Threads::Listing,
            ThreadList::Listed(threads) => Threads::Listed(threads),
            ThreadList::Failed(error) => Threads::Failed(error),
        };
        let recent: Vec<FileHit> = match &self.palette.project {
            Some(search) if matches!(search.state, ProjectFileState::Idle) => self
                .state
                .recent_project_files(&search.project)
                .iter()
                .map(|path| FileHit {
                    relative: relative_path(path, &search.project.root),
                    path: path.clone(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let project_files = match self.palette.project.as_ref().map(|search| &search.state) {
            None => ProjectFiles::NoProject,
            Some(ProjectFileState::Idle) => ProjectFiles::Recent(&recent),
            Some(ProjectFileState::Searching) => ProjectFiles::Searching,
            Some(ProjectFileState::Found { hits, indexing }) => ProjectFiles::Found {
                hits,
                indexing: *indexing,
            },
            Some(ProjectFileState::Failed(error)) => ProjectFiles::Failed(error),
        };
        choices(
            &self.ime_text,
            self.palette.scope,
            &Sources {
                commands: &commands,
                recent: &recent_commands,
                projects: &self.state.project_history,
                project_reason: Command::NewTab.disabled_reason(&context),
                project_look: &|path| {
                    let project = self.visited_project(path);
                    let settings = self.project_settings(&project);
                    ProjectLook {
                        name: settings.and_then(|settings| settings.name.clone()),
                        pinned: self.config.project_pinned(&project),
                        archived: settings.is_some_and(|settings| settings.archived),
                    }
                },
                files,
                project_files,
                threads,
                now_ms: crate::chat::now_ms(),
            },
        )
    }

    /// Ctrl+Enter on an editable command row opens Settings → Keyboard on its shortcut.
    pub(super) fn change_palette_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ChoiceAction::Command(command)) = self
            .palette_choices(cx)
            .0
            .into_iter()
            .nth(self.overlay_index)
            .map(|choice| choice.action)
        else {
            return;
        };
        if let Some(index) = commands::REGISTRY
            .iter()
            .position(|spec| spec.command == command && spec.shortcut_editable())
        {
            self.open_shortcut_setting(index, window, cx);
        }
    }

    /// Opens a found file in the editor beside the pane the palette searched from; a
    /// project's file beside the selected tab's focused pane, rooted at the project.
    pub(super) fn open_palette_file(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.scope == Some(Scope::ProjectFiles) {
            let Some(search) = self.palette.project.as_ref() else {
                return;
            };
            let Some(pane_id) = search.pane_id.clone() else {
                self.global_error = Some("Select a pane first".into());
                return;
            };
            let project = search.project.clone();
            self.open_content_file(
                &pane_id,
                project.environment,
                Some(project.root),
                Some(path),
                None,
                false,
                window,
                cx,
            );
            return;
        }
        let Some(search) = self.palette.files.as_ref() else {
            return;
        };
        let (pane_id, environment, folder) = (
            search.pane_id.clone(),
            search.environment.clone(),
            search.folder.clone(),
        );
        self.open_content_file(
            &pane_id,
            environment,
            Some(folder),
            Some(path),
            None,
            false,
            window,
            cx,
        );
    }

    /// The project a palette row stands for, whose icon leads it: a visited folder taken
    /// as a project's root. `None` for every other row.
    pub(super) fn palette_row_project(&self, action: &ChoiceAction) -> Option<Project> {
        match action {
            ChoiceAction::Project(path) => Some(self.visited_project(path)),
            _ => None,
        }
    }

    /// A visited folder as a project: the tabs' project rooted there, else one in the
    /// environment the folder's syntax names. A Linux folder on a local Windows host is
    /// in WSL, in the distribution of the window's WSL terminals.
    fn visited_project(&self, path: &str) -> Project {
        let workspace = self.workspace.as_ref();
        if let Some(project) = workspace
            .into_iter()
            .flat_map(|workspace| &workspace.sessions)
            .flat_map(|session| &session.tabs)
            .filter_map(|tab| tab.project.as_ref())
            .find(|project| project.root == path)
        {
            return project.clone();
        }
        let distribution = (path.starts_with('/') && self.windows_paths(&ContentEnvironment::Host))
            .then(|| {
                workspace?
                    .surfaces
                    .iter()
                    .find_map(|surface| surface.wsl_distribution())
            })
            .flatten();
        Project {
            environment: distribution.map_or(ContentEnvironment::Host, |distribution| {
                ContentEnvironment::Wsl {
                    distribution: distribution.to_owned(),
                }
            }),
            root: path.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<CommandEntry> {
        commands::REGISTRY
            .iter()
            .map(|spec| CommandEntry {
                command: spec.command,
                title: spec.label.into(),
                shortcut: String::new(),
                reason: None,
            })
            .collect()
    }

    fn history(paths: &[&str]) -> ProjectHistory {
        let mut history = ProjectHistory::default();
        for path in paths {
            history.record(path);
        }
        history
    }

    fn labels(groups: &[Group]) -> Vec<&'static str> {
        groups.iter().map(|group| group.label).collect()
    }

    fn targets(groups: &[Group]) -> Vec<Target> {
        groups
            .iter()
            .flat_map(|group| group.rows.iter().map(|row| row.target.clone()))
            .collect()
    }

    fn sources<'a>(
        commands: &'a [CommandEntry],
        recent: &'a [Command],
        projects: &'a ProjectHistory,
    ) -> Sources<'a> {
        Sources {
            commands,
            recent,
            projects,
            project_reason: None,
            project_look: &|_| ProjectLook::default(),
            files: Files::Unavailable,
            threads: Threads::Listing,
            project_files: ProjectFiles::NoProject,
            now_ms: 0,
        }
    }

    #[test]
    fn nothing_typed_lists_recent_then_each_categorys_commands_and_families() {
        let mut commands = commands();
        for entry in &mut commands {
            if entry.command == Command::RenameTab {
                entry.reason = Some("No tab is selected".into());
            }
        }
        let projects = ProjectHistory::default();
        // A shortcut-only command and one that can't run now are left out of Recent; a
        // family member run last is there.
        let recent = [
            Command::Quit,
            Command::Copy,
            Command::RenameTab,
            Command::LayoutGrid,
        ];
        let groups = choices(" ", None, &sources(&commands, &recent, &projects));
        assert_eq!(groups[0].label, "Recent");
        assert_eq!(
            targets(&groups[..1]),
            [
                Target::Command(Command::Quit),
                Target::Command(Command::LayoutGrid)
            ]
        );
        assert_eq!(
            labels(&groups[1..]),
            CommandCategory::ALL.map(CommandCategory::label)
        );
        let listed = targets(&groups[1..]);
        for family in CommandFamily::ALL {
            assert!(listed.contains(&Target::Family(family)), "{family:?}");
        }
        // Under the categories: only top-level commands that can run now.
        for target in &listed {
            if let Target::Command(command) = target {
                assert_eq!(command.palette_role(), PaletteRole::Top, "{command:?}");
            }
        }
        assert!(!listed.contains(&Target::Command(Command::RenameTab)));
        assert!(listed.contains(&Target::Command(Command::NewTab)));
        let panes = groups.iter().find(|group| group.label == "Panes").unwrap();
        assert!(panes.rows.iter().any(|row| {
            row.target == Target::Family(CommandFamily::Arrange) && row.title == "Arrange"
        }));
    }

    #[test]
    fn a_query_finds_family_members_and_families_but_never_shortcut_only_commands() {
        let mut commands = commands();
        for entry in &mut commands {
            if entry.command == Command::GitPush {
                entry.reason = Some("This folder is not a Git repository".into());
            }
        }
        let projects = ProjectHistory::default();
        let search = |query| choices(query, None, &sources(&commands, &[], &projects));

        let groups = search("grid");
        assert_eq!(labels(&groups), ["Commands"]);
        assert!(targets(&groups).contains(&Target::Command(Command::LayoutGrid)));
        assert_eq!(
            targets(&search("arrange"))[0],
            Target::Family(CommandFamily::Arrange)
        );
        // Found while it can't run, with why.
        let groups = search("git push");
        let push = groups[0]
            .rows
            .iter()
            .find(|row| row.target == Target::Command(Command::GitPush))
            .unwrap();
        assert_eq!(
            push.reason.as_deref(),
            Some("This folder is not a Git repository")
        );
        for query in [
            "focus pane left",
            "go to sidebar card",
            "copy selection",
            "open command palette",
        ] {
            let shortcut_only = targets(&search(query)).into_iter().any(|target| {
                matches!(
                    target,
                    Target::Command(command) if command.palette_role() == PaletteRole::ShortcutOnly
                )
            });
            assert!(!shortcut_only, "{query}");
        }
        let groups = search("zzzz");
        assert!(groups[0].rows.is_empty());
        assert_eq!(groups[0].note.as_deref(), Some("No command matches “zzzz”"));
    }

    #[test]
    fn a_family_scope_lists_its_commands() {
        let commands = commands();
        let projects = ProjectHistory::default();
        let scoped = |query| {
            choices(
                query,
                Some(Scope::Family(CommandFamily::Git)),
                &sources(&commands, &[], &projects),
            )
        };
        let groups = scoped("");
        assert_eq!(labels(&groups), ["Git"]);
        assert_eq!(
            targets(&groups),
            [
                Command::GitFetch,
                Command::GitPull,
                Command::GitPush,
                Command::SwitchBranch,
                Command::CreateBranch
            ]
            .map(Target::Command)
        );
        assert_eq!(
            targets(&scoped("push")),
            [Target::Command(Command::GitPush)]
        );
        assert!(scoped("zzzz")[0].note.is_some());
    }

    #[test]
    fn pinned_projects_lead_the_list_under_the_name_they_go_by_and_archived_ones_go() {
        let projects = history(&["/a", "/b", "/c", "/d", "/e", "/f", "/g"]);
        let look = |path: &str| ProjectLook {
            name: (path == "/a").then(|| "Alpha".to_owned()),
            pinned: path == "/a" || path == "/c",
            archived: path == "/f",
        };
        let list = |query: &str| -> Vec<(String, String)> {
            let groups = choices(
                query,
                Some(Scope::Projects),
                &Sources {
                    project_look: &look,
                    ..sources(&[], &[], &projects)
                },
            );
            groups[0]
                .rows
                .iter()
                .map(|row| (row.title.clone(), row.detail.clone()))
                .take(3)
                .collect()
        };
        let row = |title: &str, path: &str| (title.to_owned(), path.to_owned());
        // The pinned first, the least recent one too, in the search's order.
        assert_eq!(
            list(""),
            [row("c", "/c"), row("Alpha", "/a"), row("g", "/g")]
        );
        // A renamed project matches by its name as well as its folder.
        assert_eq!(list("alph"), [row("Alpha", "/a")]);
        assert_eq!(list("/a"), [row("Alpha", "/a")]);
        assert!(list("/f").is_empty());
    }

    #[test]
    fn project_and_file_scopes_list_one_kind_with_notes() {
        let projects = history(&["/work/compi", "/work/other"]);
        let hits = [FileHit {
            path: "/work/compi/src/main.rs".into(),
            relative: "src/main.rs".into(),
        }];
        let with = |files| Sources {
            files,
            project_reason: Some("Select a workspace first"),
            ..sources(&[], &[], &projects)
        };
        // `fuzzy_score` panics on an empty query; reaching these rows proves blank
        // queries never call it.
        for query in ["", " ", "\t  "] {
            let groups = choices(query, Some(Scope::Projects), &with(Files::Idle));
            assert_eq!(labels(&groups), ["Projects"]);
            assert_eq!(groups[0].rows.len(), 2, "{query:?}");
        }
        let groups = choices("", Some(Scope::Projects), &with(Files::Idle));
        assert_eq!(
            groups[0].rows[0].reason.as_deref(),
            Some("Select a workspace first")
        );
        let groups = choices("zzz", Some(Scope::Projects), &with(Files::Idle));
        assert!(groups[0].rows.is_empty());
        assert!(groups[0].note.is_some());

        let note = |query, files| {
            choices(query, Some(Scope::Files), &with(files))[0]
                .note
                .clone()
        };
        assert_eq!(
            note("", Files::Idle).as_deref(),
            Some("Type to search this folder's files")
        );
        assert_eq!(
            note("main", Files::Unavailable).as_deref(),
            Some("This pane has no folder to search")
        );
        assert_eq!(
            note("main", Files::Searching).as_deref(),
            Some("Searching files…")
        );
        assert!(note("main", Files::Found(&[])).is_some());
        let groups = choices("main", Some(Scope::Files), &with(Files::Found(&hits)));
        assert_eq!(labels(&groups), ["Files"]);
        assert_eq!(
            groups[0].rows[0].target,
            Target::File("/work/compi/src/main.rs".into())
        );
        assert_eq!(groups[0].rows[0].title, "main.rs");
        assert_eq!(groups[0].rows[0].detail, "src/main.rs");
    }

    #[test]
    fn found_paths_are_shown_relative_to_the_folder() {
        assert_eq!(
            relative_path("/work/compi/src/a.rs", "/work/compi"),
            "src/a.rs"
        );
        assert_eq!(
            relative_path("/work/compi/src/a.rs", "/work/compi/"),
            "src/a.rs"
        );
        assert_eq!(
            relative_path("/work/compiler/a.rs", "/work/compi"),
            "/work/compiler/a.rs"
        );
        assert_eq!(relative_path("/a.rs", "/"), "a.rs");
    }

    fn thread(
        id: &str,
        title: Option<&str>,
        folder: &str,
        updated_ms: u64,
        activity: compi_protocol::chat::ThreadActivity,
        open: bool,
    ) -> ThreadInfo {
        let mut chat = crate::chat::new_chat(
            compi_protocol::chat::ChatHarness::Omp,
            ContentEnvironment::Host,
            folder.into(),
            None,
        );
        chat.id = id.into();
        ThreadInfo {
            chat,
            title: title.map(str::to_owned),
            title_source: None,
            model: None,
            created_ms: 0,
            updated_ms,
            activity,
            project: None,
            open,
        }
    }

    #[test]
    fn the_threads_scope_lists_threads_newest_first_with_notes() {
        use compi_protocol::chat::ThreadActivity;
        let now = 100 * 3_600_000;
        let threads = [
            thread(
                "c1",
                Some("Fix the build"),
                "/home/me/proj/compi",
                now - 5 * 60_000,
                ThreadActivity::Working,
                true,
            ),
            thread(
                "c2",
                None,
                "/work/api",
                now - 2 * 3_600_000,
                ThreadActivity::Idle,
                false,
            ),
        ];
        let projects = ProjectHistory::default();
        let with = |threads| Sources {
            threads,
            now_ms: now,
            ..sources(&[], &[], &projects)
        };
        let listed = with(Threads::Listed(&threads));
        // Unscoped, the palette lists commands only.
        assert!(
            targets(&choices("build", None, &listed))
                .iter()
                .all(|target| !matches!(target, Target::Thread(_)))
        );
        let groups = choices("", Some(Scope::Threads), &listed);
        assert_eq!(labels(&groups), ["Threads"]);
        assert_eq!(
            groups[0]
                .rows
                .iter()
                .map(|row| (row.title.as_str(), row.detail.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Fix the build", "…/proj/compi · 5m · Working"),
                ("New thread", "/work/api · 2h · Ended"),
            ]
        );
        assert!(groups[0].note.is_none());
        let groups = choices("build", Some(Scope::Threads), &listed);
        assert_eq!(targets(&groups), [Target::Thread("c1".into())]);
        let note = |query, threads| {
            let groups = choices(query, Some(Scope::Threads), &with(threads));
            assert!(groups[0].rows.is_empty());
            groups[0].note.clone().unwrap()
        };
        assert_eq!(
            note("zzz", Threads::Listed(&threads)),
            "No thread matches “zzz”"
        );
        assert_eq!(
            note("", Threads::Listed(&[])),
            "No threads yet; New chat starts one"
        );
        assert_eq!(note("", Threads::Listing), "Listing threads…");
        assert_eq!(
            note("", Threads::Failed("daemon gone")),
            "Could not list threads: daemon gone"
        );
    }

    #[test]
    fn project_files_list_recent_files_then_matches_with_notes() {
        let projects = history(&["/work/compi"]);
        let scoped = |query, project_files| {
            let groups = choices(
                query,
                Some(Scope::ProjectFiles),
                &Sources {
                    project_files,
                    ..sources(&[], &[], &projects)
                },
            );
            assert_eq!(labels(&groups), ["Project files"]);
            let rows = groups[0]
                .rows
                .iter()
                .map(|row| (row.title.clone(), row.detail.clone()))
                .collect::<Vec<_>>();
            (rows, groups[0].note.clone())
        };
        let recent = [
            FileHit {
                path: "/work/compi/crates/client/src/gui.rs".into(),
                relative: "crates/client/src/gui.rs".into(),
            },
            FileHit {
                path: "/work/compi/README.md".into(),
                relative: "README.md".into(),
            },
        ];
        // Nothing typed: the project's files opened last, by name then folder.
        assert_eq!(
            scoped("", ProjectFiles::Recent(&recent)),
            (
                vec![
                    ("gui.rs".to_owned(), "crates/client/src".to_owned()),
                    ("README.md".to_owned(), String::new()),
                ],
                None
            )
        );
        assert_eq!(
            scoped("", ProjectFiles::Recent(&[])).1.as_deref(),
            Some("No files opened in this project yet; type to search it")
        );
        assert_eq!(
            scoped("", ProjectFiles::NoProject),
            (Vec::new(), Some("This tab has no project yet".to_owned()))
        );
        assert_eq!(
            scoped("gui", ProjectFiles::Searching).1.as_deref(),
            Some("Searching files…")
        );
        // While the daemon still reads the project, matches so far show with a note.
        let (rows, note) = scoped(
            "gui",
            ProjectFiles::Found {
                hits: &recent[..1],
                indexing: true,
            },
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            note.as_deref(),
            Some("Still reading this project's files; more may match")
        );
        assert_eq!(
            scoped(
                "zzz",
                ProjectFiles::Found {
                    hits: &[],
                    indexing: false
                }
            )
            .1
            .as_deref(),
            Some("No file matches “zzz”")
        );
        assert_eq!(
            scoped("gui", ProjectFiles::Failed("gone")).1.as_deref(),
            Some("Could not search files: gone")
        );
    }
}
