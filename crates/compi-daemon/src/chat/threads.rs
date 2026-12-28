//! The threads Compi keeps: each chat's transcript, saved by Compi itself so a chat
//! comes back as it was after its pane closes or the daemon restarts. A thread is one
//! file, `<data dir>/threads[-<instance>]/<chat id>.json`, replaced whole on each save
//! (written beside it first, then renamed over it). Saves go to a writer thread, the
//! latest per chat winning, so no chat waits on the disk. What the threads list shows of
//! each is read from the folder once, then kept current as threads are saved.
use super::{metadata::TurnRecord, names};
use compi_protocol::chat::{ChatChoice, ChatContent, ChatEntry, ChatUsage, ThreadStatus};
use compi_protocol::thread_metadata::{Evidence, TitleSource, Turn};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

/// The version of a thread's file.
const FORMAT: u32 = 1;

/// A thread as its file holds it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct ThreadRecord {
    pub format: u32,
    /// The chat, its session the latest one.
    pub chat: ChatContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ChatChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
    /// The user named it: the agent's own titles no longer replace `title`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub named: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnRecord>,
    pub created_ms: u64,
    /// When its transcript last changed.
    pub updated_ms: u64,
    pub entries: Vec<ChatEntry>,
}

impl ThreadRecord {
    pub fn new(
        chat: ChatContent,
        title: Option<String>,
        created_ms: u64,
        updated_ms: u64,
        entries: Vec<ChatEntry>,
    ) -> Self {
        Self {
            format: FORMAT,
            chat,
            title,
            model: None,
            thinking: None,
            parent: None,
            usage: None,
            named: false,
            generated: false,
            turn: None,
            created_ms,
            updated_ms,
            entries,
        }
    }
}

/// What the threads list shows of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ThreadSummary {
    pub chat: ChatContent,
    pub title: Option<String>,
    pub title_source: TitleSource,
    pub title_echo: bool,
    pub turn: Option<Turn>,
    pub evidence: Evidence,
    pub model: Option<ChatChoice>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

impl ThreadSummary {
    fn of(record: &ThreadRecord) -> Self {
        let (title, title_source) = record.name();
        let turn = record.last_turn();
        Self {
            chat: record.chat.clone(),
            title_echo: title
                .as_deref()
                .is_some_and(|s| names::echo(s, &record.entries)),
            title,
            title_source,
            evidence: turn
                .as_ref()
                .map(|t| t.observe(&record.entries))
                .unwrap_or_default(),
            turn: turn.map(|t| t.turn),
            model: record.model.clone(),
            created_ms: record.created_ms,
            updated_ms: record.updated_ms,
        }
    }
}

impl ThreadRecord {
    pub fn name(&self) -> (Option<String>, TitleSource) {
        names::resolve(
            self.title.as_deref(),
            self.named,
            self.generated,
            &self.entries,
        )
    }
}

/// Whether `id` can name a thread's file: a chat ID's letters, digits and dashes.
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= compi_protocol::chat::MAX_CHAT_ID_BYTES
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A change waiting for the writer.
enum Job {
    Save(Box<ThreadRecord>),
    Delete,
}

#[derive(Default)]
struct StoreState {
    /// Every thread's summary, once read from the folder.
    index: Option<HashMap<String, ThreadSummary>>,
    /// Changes not written yet, the latest per chat.
    pending: HashMap<String, Job>,
    /// A writer thread runs.
    writer: bool,
    /// The writer is writing changes it took from `pending`.
    writing: bool,
    /// Threads whose files could be neither read nor set aside: never written over.
    held: HashSet<String>,
}

/// The threads of one daemon instance.
#[derive(Default)]
pub(super) struct ThreadStore {
    /// The folder of thread files; until it is set, nothing is kept.
    folder: OnceLock<PathBuf>,
    state: Mutex<StoreState>,
    /// Signalled when the writer finishes changes it took.
    changed: Condvar,
}

impl ThreadStore {
    /// A store in `folder`.
    #[cfg(test)]
    pub fn at(folder: PathBuf) -> Self {
        let store = Self::default();
        let _ = store.folder.set(folder);
        store
    }

    /// Keeps threads in the data folder from now on, apart for each `instance`.
    pub fn open(&self, instance: Option<&str>) {
        match compi_protocol::paths::data_dir() {
            Ok(directory) => {
                let suffix = instance
                    .map(|instance| format!("-{instance}"))
                    .unwrap_or_default();
                let _ = self.folder.set(directory.join(format!("threads{suffix}")));
            }
            Err(error) => eprintln!("compi-daemon: threads will not be kept: {error}"),
        }
    }

    fn state(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(folder: &Path, id: &str) -> PathBuf {
        folder.join(format!("{id}.json"))
    }

    /// The thread of chat `id`, as last saved.
    pub fn load(&self, id: &str) -> Option<ThreadRecord> {
        self.read(id, true, |record| record.into_owned())
    }

    /// Observe without recovering a damaged file or copying a pending transcript.
    pub fn status(&self, id: &str) -> Option<ThreadStatus> {
        self.read(id, false, |record| record.thread_status())
    }

    fn read<T>(
        &self,
        id: &str,
        recover: bool,
        project: impl FnOnce(Cow<'_, ThreadRecord>) -> T,
    ) -> Option<T> {
        let folder = self.folder.get()?;
        if !valid_id(id) {
            return None;
        }
        {
            let mut state = self.state();
            loop {
                match state.pending.get(id) {
                    Some(Job::Save(record)) => return Some(project(Cow::Borrowed(record))),
                    Some(Job::Delete) => return None,
                    // A write under way may be of this thread.
                    None if state.writing => {
                        state = self
                            .changed
                            .wait(state)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    None => break,
                }
            }
        }
        match read_record(&Self::path(folder, id), recover) {
            Read::Record(record) => (record.chat.id == id).then(|| project(Cow::Owned(*record))),
            Read::Missing => {
                // A previous read-only index may have held this file. It is now
                // missing or was successfully set aside by this open.
                self.state().held.remove(id);
                None
            }
            Read::Held => {
                self.state().held.insert(id.to_owned());
                None
            }
        }
    }

    /// Saves `record` in the background, replacing what waits to be saved of it.
    pub fn save(self: &Arc<Self>, record: ThreadRecord) {
        if self.folder.get().is_none() || !valid_id(&record.chat.id) {
            return;
        }
        let id = record.chat.id.clone();
        let mut state = self.state();
        if let Some(index) = state.index.as_mut() {
            index.insert(id.clone(), ThreadSummary::of(&record));
        }
        state.pending.insert(id, Job::Save(Box::new(record)));
        self.wake_writer(state);
    }

    /// Deletes thread `id` in the background.
    pub fn delete(self: &Arc<Self>, id: &str) {
        if self.folder.get().is_none() || !valid_id(id) {
            return;
        }
        let mut state = self.state();
        if let Some(index) = state.index.as_mut() {
            index.remove(id);
        }
        state.pending.insert(id.to_owned(), Job::Delete);
        self.wake_writer(state);
    }

    /// Whether thread `id` is kept.
    pub fn contains(&self, id: &str) -> bool {
        self.indexed()
            .index
            .as_ref()
            .is_some_and(|index| index.contains_key(id))
    }

    /// Every thread kept, in no order.
    pub fn list(&self) -> Vec<ThreadSummary> {
        self.indexed()
            .index
            .as_ref()
            .map(|index| index.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Blocks until every change waiting so far is written.
    pub fn flush(&self) {
        let mut state = self.state();
        while state.writer || !state.pending.is_empty() {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The store's state with its index read from the folder, the first time once no
    /// write is under way, so each file is read whole, with the changes not written yet
    /// on top.
    fn indexed(&self) -> MutexGuard<'_, StoreState> {
        let mut state = self.state();
        while state.index.is_none() && state.writing {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.index.is_none() {
            let mut held = HashSet::new();
            let mut index = self
                .folder
                .get()
                .map(|folder| read_index(folder, &mut held))
                .unwrap_or_default();
            state.held.extend(held);
            for (id, job) in &state.pending {
                match job {
                    Job::Save(record) => {
                        index.insert(id.clone(), ThreadSummary::of(record));
                    }
                    Job::Delete => {
                        index.remove(id);
                    }
                }
            }
            state.index = Some(index);
        }
        state
    }

    /// Starts the writer unless one runs; it takes the changes waiting.
    fn wake_writer(self: &Arc<Self>, mut state: MutexGuard<'_, StoreState>) {
        if state.writer {
            return;
        }
        state.writer = true;
        drop(state);
        let store = self.clone();
        let started = thread::Builder::new()
            .name("compi-chat-threads".into())
            .spawn(move || store.write_pending());
        if started.is_err() {
            self.write_pending();
        }
    }

    /// Writes changes until none waits, then ends.
    fn write_pending(&self) {
        let Some(folder) = self.folder.get() else {
            return;
        };
        let mut state = self.state();
        loop {
            let jobs: Vec<(String, Job, bool)> = {
                let StoreState { pending, held, .. } = &mut *state;
                pending
                    .drain()
                    .map(|(id, job)| {
                        let held = held.contains(&id);
                        (id, job, held)
                    })
                    .collect()
            };
            if jobs.is_empty() {
                state.writer = false;
                self.changed.notify_all();
                return;
            }
            state.writing = true;
            drop(state);
            for (id, job, held) in jobs {
                if held {
                    eprintln!("compi-daemon: thread {id} stays as it was: its file is unreadable");
                    continue;
                }
                let path = Self::path(folder, &id);
                let result = match job {
                    Job::Save(record) => write_record(folder, &path, &record),
                    Job::Delete => remove(&path),
                };
                if let Err(error) = result {
                    eprintln!("compi-daemon: couldn't keep thread {id}: {error}");
                }
            }
            state = self.state();
            state.writing = false;
            self.changed.notify_all();
        }
    }
}

/// What a thread's file holds.
enum Read {
    Record(Box<ThreadRecord>),
    /// No file, or an unreadable one now set aside: a new thread may take its place.
    Missing,
    /// An unreadable file that stays where it is: it must not be written over.
    Held,
}

/// The thread in `path`. A file of a newer format, a newer Compi's, is held where it is
/// so that Compi finds it again; one this daemon can't read otherwise (damaged, or of an
/// older format) is moved aside to `<id>.json.unreadable-<ms>` so no save replaces it,
/// or held when it can't be moved.
fn read_record(path: &Path, recover: bool) -> Read {
    #[derive(Deserialize)]
    struct Version {
        format: u32,
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Read::Missing,
        Err(error) => {
            eprintln!(
                "compi-daemon: couldn't read thread {}: {error}",
                path.display()
            );
            return Read::Held;
        }
    };
    if let Ok(Version { format }) = serde_json::from_slice::<Version>(&bytes)
        && format > FORMAT
    {
        eprintln!(
            "compi-daemon: thread {} is format {format}, newer than {FORMAT}: it is left as it is",
            path.display()
        );
        return Read::Held;
    }
    let problem = match serde_json::from_slice::<ThreadRecord>(&bytes) {
        Ok(record) if record.format == FORMAT => return Read::Record(Box::new(record)),
        Ok(record) => format!("is format {}, not {FORMAT}", record.format),
        Err(error) => format!("couldn't be read: {error}"),
    };
    // Listing metadata is observation, never recovery. Only opening the thread
    // may move a damaged file out of the way.
    if !recover {
        return Read::Held;
    }
    let aside = path.with_extension(format!("json.unreadable-{}", super::now_ms()));
    match fs::rename(path, &aside) {
        Ok(()) => {
            eprintln!(
                "compi-daemon: thread {} {problem}; it is kept as {}",
                path.display(),
                aside.display()
            );
            Read::Missing
        }
        Err(error) => {
            eprintln!(
                "compi-daemon: thread {} {problem}, and couldn't be set aside: {error}",
                path.display()
            );
            Read::Held
        }
    }
}

/// Every thread file in `folder`, summed up; the IDs of those held go to `held`.
fn read_index(folder: &Path, held: &mut HashSet<String>) -> HashMap<String, ThreadSummary> {
    let Ok(files) = fs::read_dir(folder) else {
        return HashMap::new();
    };
    files
        .filter_map(Result::ok)
        .filter_map(|file| {
            let path = file.path();
            let id = path
                .file_name()?
                .to_str()?
                .strip_suffix(".json")
                .filter(|id| valid_id(id))?
                .to_owned();
            let record = match read_record(&path, false) {
                Read::Record(record) => record,
                Read::Missing => return None,
                Read::Held => {
                    held.insert(id);
                    return None;
                }
            };
            let record = Some(record).filter(|record| record.chat.id == id)?;
            Some((id, ThreadSummary::of(&record)))
        })
        .collect()
}

/// Writes `record` beside `path`, then puts it in its place.
fn write_record(folder: &Path, path: &Path, record: &ThreadRecord) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let bytes = serde_json::to_vec(record)?;
    let temporary = path.with_extension("json.tmp");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    replace_file(&temporary, path)
}

fn remove(path: &Path) -> std::io::Result<()> {
    let _ = fs::remove_file(path.with_extension("json.tmp"));
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Moves `temporary` over `path` in one step, through to the disk.
#[cfg(windows)]
fn replace_file(temporary: &Path, path: &Path) -> std::io::Result<()> {
    use std::iter::once;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::PCWSTR;
    let wide =
        |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain(once(0)).collect() };
    let (temporary, destination) = (wide(temporary), wide(path));
    // SAFETY: both paths are NUL-terminated wide strings that outlive the call.
    unsafe {
        MoveFileExW(
            PCWSTR(temporary.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(std::io::Error::other)
}

/// Moves `temporary` over `path` in one step, through to the disk.
#[cfg(unix)]
fn replace_file(temporary: &Path, path: &Path) -> std::io::Result<()> {
    fs::rename(temporary, path)?;
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}
