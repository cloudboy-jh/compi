use crate::Result;
use crate::frame;
use crate::program_status::{ChatProgramStatus, SurfaceProgramStatus};
use crate::{
    CONTROL_FRAME, ClientControl, ClientMessage, ContentEnvironment, ContentRange, DirectoryEntry,
    ErrorCode, FileContent, FileState, FileVersion, GitAction, GitBranches, GitChanges,
    GitCommitLookup, GitFileContent, GitRevision, GitWriteResult, IMAGE_UPLOAD_CHUNK_BYTES,
    MAX_IMAGE_UPLOAD_BYTES, MutationId, MutationReceipt, MutationRequest, PROTOCOL_VERSION,
    Project, ProjectIconImage, RuntimeMetrics, SCREEN_FRAME, SearchEntry, ServerMessage, SurfaceId,
    SurfaceInfo, SurfaceStatus, TerminalTarget, WorkspaceMutation, WorkspaceSession,
    WorkspaceSnapshot, decode_server, decode_terminal_frame, encode_client,
};
use crate::{identity, pipe};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_MUTATION: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
struct ProcessExit(std::os::windows::io::OwnedHandle);
#[cfg(unix)]
struct ProcessExit(u32);

impl ProcessExit {
    fn open(pid: u32) -> Result<Self> {
        if pid == 0 || pid == std::process::id() {
            return Err(
                "cannot wait for an invalid or current process as an external daemon".into(),
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::FromRawHandle;
            use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? };
            Ok(Self(unsafe {
                std::os::windows::io::OwnedHandle::from_raw_handle(handle.0)
            }))
        }
        #[cfg(unix)]
        {
            Ok(Self(pid))
        }
    }

    fn wait(&self, deadline: Instant) -> Result<()> {
        loop {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawHandle;
                use windows::Win32::{
                    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
                    System::Threading::WaitForSingleObject,
                };
                match unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 0) } {
                    WAIT_OBJECT_0 => return Ok(()),
                    WAIT_TIMEOUT => {}
                    _ => return Err(std::io::Error::last_os_error().into()),
                }
            }
            #[cfg(unix)]
            {
                if unsafe { libc::kill(self.0 as i32, 0) } == -1 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() == Some(libc::ESRCH) {
                        return Ok(());
                    }
                    return Err(error.into());
                }
            }
            if Instant::now() >= deadline {
                return Err("daemon or supervisor did not exit after acknowledged shutdown".into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Whether opening a process failed because no process has that ID any more.
fn process_gone(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    #[cfg(windows)]
    {
        error
            .downcast_ref::<windows::core::Error>()
            .is_some_and(|error| error.code().0 as u32 & 0xffff == 87)
    }
    #[cfg(unix)]
    {
        let _ = error;
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionFailureKind {
    Absent,
    Incompatible,
    Unauthorized,
    Transport,
}

#[derive(Debug)]
pub struct ConnectionFailure {
    pub kind: ConnectionFailureKind,
    pub message: String,
}

impl std::fmt::Display for ConnectionFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ConnectionFailure {}

impl ConnectionFailure {
    pub fn kind(error: &(dyn std::error::Error + Send + Sync + 'static)) -> ConnectionFailureKind {
        error
            .downcast_ref::<Self>()
            .map_or(ConnectionFailureKind::Transport, |error| error.kind)
    }

    fn transport(error: crate::Error) -> crate::Error {
        let mut kind = ConnectionFailureKind::Transport;
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            kind = match io.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    ConnectionFailureKind::Absent
                }
                std::io::ErrorKind::PermissionDenied => ConnectionFailureKind::Unauthorized,
                _ => ConnectionFailureKind::Transport,
            };
        }
        #[cfg(windows)]
        if let Some(win) = error.downcast_ref::<windows::core::Error>() {
            kind = match win.code().0 as u32 & 0xffff {
                2 | 3 => ConnectionFailureKind::Absent,
                5 => ConnectionFailureKind::Unauthorized,
                _ => ConnectionFailureKind::Transport,
            };
        }
        Box::new(Self {
            kind,
            message: error.to_string(),
        })
    }
}

#[derive(Debug)]
pub struct DaemonError {
    pub code: ErrorCode,
    pub message: String,
    pub current_revision: Option<u64>,
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "daemon error ({:?}): {}",
            self.code, self.message
        )
    }
}

impl std::error::Error for DaemonError {}

pub enum ServerEvent {
    Control {
        request_id: Option<u64>,
        message: ServerMessage,
    },
    Screen(crate::ScreenMessage),
}

pub struct ClientIo {
    reader: File,
    writer: Option<File>,
    child: Option<Child>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl ClientIo {
    fn local(connection: File) -> Self {
        Self {
            reader: connection,
            writer: None,
            child: None,
            stderr: Arc::new(Mutex::new(Vec::new())),
            stderr_thread: None,
        }
    }

    fn command(mut child: Child) -> Result<Self> {
        let stdin = child.stdin.take().ok_or("transport stdin was not piped")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("transport stdout was not piped")?;
        let stderr = child
            .stderr
            .take()
            .ok_or("transport stderr was not piped")?;
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let stderr_thread = Some(capture_stderr(stderr, diagnostics.clone()));
        Ok(Self {
            reader: child_stdout_file(stdout),
            writer: Some(child_stdin_file(stdin)),
            child: Some(child),
            stderr: diagnostics,
            stderr_thread,
        })
    }

    pub fn reader(&self) -> &File {
        &self.reader
    }

    pub fn writer(&self) -> &File {
        self.writer.as_ref().unwrap_or(&self.reader)
    }

    fn finish_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }

    fn diagnostics(&mut self) -> String {
        self.finish_child();
        self.stderr
            .lock()
            .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
            .unwrap_or_default()
    }
}

impl Drop for ClientIo {
    fn drop(&mut self) {
        self.finish_child();
    }
}

fn capture_stderr(mut stderr: ChildStderr, diagnostics: Arc<Mutex<Vec<u8>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        while let Ok(count) = stderr.read(&mut chunk) {
            if count == 0 {
                break;
            }
            if let Ok(mut stored) = diagnostics.lock() {
                let remaining = (64 * 1024_usize).saturating_sub(stored.len());
                stored.extend_from_slice(&chunk[..count.min(remaining)]);
            }
        }
    })
}

#[cfg(unix)]
fn child_stdout_file(stdout: ChildStdout) -> File {
    use std::os::fd::{FromRawFd, IntoRawFd};
    unsafe { File::from_raw_fd(stdout.into_raw_fd()) }
}

#[cfg(unix)]
fn child_stdin_file(stdin: ChildStdin) -> File {
    use std::os::fd::{FromRawFd, IntoRawFd};
    unsafe { File::from_raw_fd(stdin.into_raw_fd()) }
}

#[cfg(windows)]
fn child_stdout_file(stdout: ChildStdout) -> File {
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};
    unsafe { File::from_raw_handle(stdout.into_raw_handle()) }
}

#[cfg(windows)]
fn child_stdin_file(stdin: ChildStdin) -> File {
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};
    unsafe { File::from_raw_handle(stdin.into_raw_handle()) }
}

/// Waits until a connection has something to read, waking as soon as it does and using
/// no CPU meanwhile. A wait leaves nothing of itself on the connection once it returns,
/// so the client reads and writes it as before.
#[derive(Default)]
struct ReadableWait {
    #[cfg(windows)]
    waiter: Option<PipeWaiter>,
}

impl ReadableWait {
    /// Whether `file` has something to read, or ended, within `timeout`.
    #[cfg(unix)]
    fn wait(&mut self, file: &File, timeout: Duration) -> Result<bool> {
        use std::os::fd::AsRawFd;
        let mut poll = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Rounded up: a remainder under a millisecond would not wait at all.
        let milliseconds = i32::try_from(timeout.as_micros().div_ceil(1000)).unwrap_or(i32::MAX);
        loop {
            let ready = unsafe { libc::poll(&mut poll, 1, milliseconds) };
            if ready >= 0 {
                return Ok(ready > 0);
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }

    /// Whether `file` has something to read, or ended, within `timeout`.
    #[cfg(windows)]
    fn wait(&mut self, file: &File, timeout: Duration) -> Result<bool> {
        let waiter = match &mut self.waiter {
            Some(waiter) => waiter,
            None => self.waiter.insert(PipeWaiter::start(file)?),
        };
        waiter.wait(timeout)
    }
}

/// A connection's one waiting thread: asked to, it blocks in a zero-byte read of the
/// pipe, which returns once data arrives without taking any. A synchronous pipe handle
/// has no wait with a timeout, so a wait that times out cancels that read
/// (`CancelSynchronousIo`), as libuv does for such pipes.
#[cfg(windows)]
struct PipeWaiter {
    state: Arc<std::sync::atomic::AtomicU8>,
    asks: std::sync::mpsc::Sender<()>,
    answers: std::sync::mpsc::Receiver<bool>,
    /// The thread's handle as an address, for `CancelSynchronousIo`; `thread` keeps it
    /// open.
    thread_handle: usize,
    thread: Option<JoinHandle<()>>,
}

#[cfg(windows)]
impl PipeWaiter {
    /// Not asked to wait.
    const IDLE: u8 = 0;
    /// Asked; its read has not started.
    const ASKED: u8 = 1;
    /// In its read.
    const READING: u8 = 2;
    /// Asked, then called off before its read started.
    const WITHDRAWN: u8 = 3;

    fn start(file: &File) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use std::sync::{atomic::AtomicU8, mpsc};
        // An address, as `HANDLE` is not `Send`. The thread reads the pipe only during a
        // wait, which the client's `&mut self` keeps the pipe open through.
        let pipe = file.as_raw_handle() as usize;
        let state = Arc::new(AtomicU8::new(Self::IDLE));
        let (asks, asked) = mpsc::channel();
        let (answer, answers) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("compi-pipe-wait".into())
            .spawn({
                let state = state.clone();
                move || Self::run(pipe, &state, &asked, &answer)
            })?;
        Ok(Self {
            state,
            asks,
            answers,
            thread_handle: thread.as_raw_handle() as usize,
            thread: Some(thread),
        })
    }

    /// The thread: one zero-byte read per ask, answering whether data came.
    fn run(
        pipe: usize,
        state: &std::sync::atomic::AtomicU8,
        asked: &std::sync::mpsc::Receiver<()>,
        answer: &std::sync::mpsc::Sender<bool>,
    ) {
        use windows::Win32::Foundation::{ERROR_OPERATION_ABORTED, HANDLE};
        use windows::Win32::Storage::FileSystem::ReadFile;
        while asked.recv().is_ok() {
            let reading = state
                .compare_exchange(
                    Self::ASKED,
                    Self::READING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
            let arrived = reading
                && {
                    let mut nothing = [0_u8; 1];
                    let mut read = 0;
                    let result = unsafe {
                        ReadFile(
                            HANDLE(pipe as *mut _),
                            Some(&mut nothing[..0]),
                            Some(&mut read),
                            None,
                        )
                    };
                    // Data, or the pipe ending or failing, which the read that follows
                    // reports; only a cancel means nothing came.
                    !matches!(result, Err(error) if error.code() == ERROR_OPERATION_ABORTED.to_hresult())
                };
            state.store(Self::IDLE, Ordering::Release);
            if answer.send(arrived).is_err() {
                return;
            }
        }
    }

    /// Whether the pipe has something to read within `timeout`. It returns with the
    /// thread's read over, so the client is free to use the pipe.
    fn wait(&mut self, timeout: Duration) -> Result<bool> {
        use std::sync::mpsc::RecvTimeoutError;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::IO::CancelSynchronousIo;
        const STOPPED: &str = "the connection's waiting thread stopped";
        self.state.store(Self::ASKED, Ordering::Release);
        self.asks.send(()).map_err(|_| STOPPED)?;
        match self.answers.recv_timeout(timeout) {
            Ok(arrived) => return Ok(arrived),
            Err(RecvTimeoutError::Disconnected) => return Err(STOPPED.into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        // Called off before its read starts, the thread skips it. In it, the read is
        // cancelled until it returns: a cancel just before the read begins does nothing.
        if self
            .state
            .compare_exchange(
                Self::ASKED,
                Self::WITHDRAWN,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            while self.state.load(Ordering::Acquire) == Self::READING {
                let _ = unsafe { CancelSynchronousIo(HANDLE(self.thread_handle as *mut _)) };
                std::thread::yield_now();
            }
        }
        // Its answer is on its way now: data that came as the wait ended counts.
        self.answers.recv().map_err(|_| STOPPED.into())
    }
}

#[cfg(windows)]
impl Drop for PipeWaiter {
    /// The thread waits only during `wait`, so it is idle here and ends with its asks.
    fn drop(&mut self) {
        drop(std::mem::replace(
            &mut self.asks,
            std::sync::mpsc::channel().0,
        ));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A daemon endpoint found by [`DaemonClient::local_daemons`]. `status` is
/// `None` when the endpoint answers but cannot be inspected.
#[derive(Debug, Clone)]
pub struct LocalDaemon {
    pub instance: Option<String>,
    pub status: Option<crate::LifecycleStatus>,
}

pub struct DaemonClient {
    connection: ClientIo,
    next_request_id: u64,
    pending_screen: VecDeque<crate::ScreenMessage>,
    pending_screen_sizes: VecDeque<usize>,
    pending_screen_bytes: usize,
    last_screen_bytes: usize,
    poll_reader: pipe::PipeReader,
    target: Option<TerminalTarget>,
    workspace: Option<WorkspaceSnapshot>,
    /// Kept current by `ProgramStatusChanged` after `watch_program_status`.
    program_status: BTreeMap<SurfaceId, SurfaceProgramStatus>,
    /// Kept current by `ChatProgramStatusChanged` after `watch_program_status`.
    chat_program_status: BTreeMap<String, ChatProgramStatus>,
    /// Wakes `wait_event` as the connection has something to read.
    readable: ReadableWait,
}

impl DaemonClient {
    pub fn connect(instance: Option<&str>, timeout: Duration) -> Result<Self> {
        let names = identity::instance_names(instance)?;
        Self::connect_to(&names.pipe, timeout)
    }

    pub fn connect_to(pipe_name: &str, timeout: Duration) -> Result<Self> {
        let connection = pipe::connect(pipe_name, timeout).map_err(ConnectionFailure::transport)?;
        Self::handshake(Self::from_parts(connection, 1))
    }

    pub fn connect_command(command: &mut Command) -> Result<Self> {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let connection = ClientIo::command(child)?;
        Self::handshake(Self::from_io(connection, 1))
    }

    fn handshake(mut client: Self) -> Result<Self> {
        let response = client.request_bounded(
            ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
            Duration::from_secs(15),
        );
        if matches!(&response, Ok(ServerMessage::Hello { protocol_version }) if *protocol_version == PROTOCOL_VERSION)
        {
            return Ok(client);
        }
        let mut kind = match &response {
            Ok(ServerMessage::Hello { .. })
            | Ok(ServerMessage::Error {
                code: ErrorCode::IncompatibleProtocol,
                ..
            }) => ConnectionFailureKind::Incompatible,
            Err(error)
                if error
                    .downcast_ref::<DaemonError>()
                    .is_some_and(|error| error.code == ErrorCode::IncompatibleProtocol) =>
            {
                ConnectionFailureKind::Incompatible
            }
            _ => ConnectionFailureKind::Transport,
        };
        let mut message = match response {
            Ok(message) => format!("daemon rejected hello: {message:?}"),
            Err(error) => error.to_string(),
        };
        let diagnostics = client.connection.diagnostics();
        if diagnostics.contains("Permission denied")
            || diagnostics.contains("Authentication failed")
        {
            kind = ConnectionFailureKind::Unauthorized;
        }
        if !diagnostics.is_empty() {
            message.push_str(": ");
            message.push_str(&diagnostics);
        }
        Err(Box::new(ConnectionFailure { kind, message }))
    }

    pub fn endpoint_available(instance: Option<&str>, timeout: Duration) -> Result<bool> {
        let names = identity::instance_names(instance)?;
        match pipe::connect(&names.pipe, timeout).map_err(ConnectionFailure::transport) {
            Ok(_) => Ok(true),
            Err(error)
                if ConnectionFailure::kind(error.as_ref()) == ConnectionFailureKind::Absent =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Inspect an existing authenticated endpoint without Hello or daemon startup.
    pub fn lifecycle_status(instance: Option<&str>) -> Result<crate::LifecycleStatus> {
        let names = identity::instance_names(instance)?;
        let connection = pipe::connect(&names.pipe, Duration::from_secs(2))
            .map_err(ConnectionFailure::transport)?;
        Self::from_parts(connection, 1).lifecycle()
    }

    #[cfg(windows)]
    fn reject_supervisor_backoff() -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
            System::Threading::WaitForSingleObject,
        };
        let marker = crate::paths::data_dir()?.join("supervisor.pid");
        let pid = match std::fs::read_to_string(marker) {
            Ok(marker) => {
                let marker: serde_json::Value = serde_json::from_str(&marker)?;
                u32::try_from(
                    marker
                        .get("pid")
                        .and_then(serde_json::Value::as_u64)
                        .ok_or("invalid supervisor presence record; inspect or repair Compi")?,
                )?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let process = match ProcessExit::open(pid) {
            Ok(process) => process,
            Err(error) if process_gone(error.as_ref()) => return Ok(()),
            Err(error) => return Err(error),
        };
        match unsafe { WaitForSingleObject(HANDLE(process.0.as_raw_handle()), 0) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err("Compi supervisor is starting or in recovery backoff; wait for its daemon to become inspectable before updating".into()),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }

    /// Local daemons listening now, for selecting an untargeted command's
    /// instance. Instances whose endpoint is missing are skipped without
    /// waiting. A listening endpoint that cannot be inspected (an older or
    /// incompatible daemon) is still reported, with `status: None`, so it
    /// keeps the selection ambiguous instead of being silently bypassed.
    pub fn local_daemons() -> Result<Vec<LocalDaemon>> {
        Self::local_daemons_in(&crate::paths::data_dir()?)
    }

    fn local_daemons_in(directory: &std::path::Path) -> Result<Vec<LocalDaemon>> {
        let mut instances = std::collections::BTreeSet::new();
        instances.insert(None);
        match std::fs::read_dir(directory) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry?.file_name().to_string_lossy().into_owned();
                    if let Some(instance) = name
                        .strip_prefix("workspace-")
                        .and_then(|name| name.strip_suffix("-v1.json"))
                    {
                        identity::instance_names(Some(instance))?;
                        instances.insert(Some(instance.to_owned()));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let mut daemons: Vec<LocalDaemon> = Vec::new();
        for instance in instances {
            if !pipe::exists(&identity::instance_names(instance.as_deref())?.pipe) {
                continue;
            }
            let status = match Self::lifecycle_status(instance.as_deref()) {
                Ok(status) => Some(status),
                Err(error)
                    if ConnectionFailure::kind(error.as_ref()) == ConnectionFailureKind::Absent =>
                {
                    continue;
                }
                Err(_) => None,
            };
            if let Some(status) = &status
                && daemons.iter().any(|existing| {
                    existing.status.as_ref().is_some_and(|existing| {
                        existing.server_generation == status.server_generation
                    })
                })
            {
                continue;
            }
            daemons.push(LocalDaemon { instance, status });
        }
        #[cfg(windows)]
        if !daemons.iter().any(|daemon| daemon.instance.is_none()) {
            Self::reject_supervisor_backoff()?;
        }
        Ok(daemons)
    }

    pub fn local_lifecycle_statuses_for_install(
        root: &std::path::Path,
    ) -> Result<Vec<crate::LifecycleStatus>> {
        crate::lifecycle_inventory::for_install(root)
    }

    pub fn lifecycle_command(command: &mut Command) -> Result<crate::LifecycleStatus> {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        Self::from_io(ClientIo::command(child)?, 1).lifecycle()
    }

    pub fn lifecycle(&mut self) -> Result<crate::LifecycleStatus> {
        match self.request_bounded(ClientMessage::GetLifecycleStatus { lifecycle_version: crate::LIFECYCLE_VERSION }, Duration::from_secs(5))? {
            ServerMessage::LifecycleStatus { status } if status.lifecycle_version == crate::LIFECYCLE_VERSION => Ok(status),
            message => Err(format!("daemon lifecycle inspection unavailable; deliberately stop the old application before migration: {message:?}").into()),
        }
    }

    /// Consent must be the snapshot presented to the user, not a new snapshot.
    pub fn conditional_stop(
        instance: Option<&str>,
        consent: &crate::LifecycleConsent,
        timeout: Duration,
    ) -> Result<()> {
        let names = identity::instance_names(instance)?;
        let connection = pipe::connect(&names.pipe, Duration::from_secs(2))
            .map_err(ConnectionFailure::transport)?;
        let mut client = Self::from_parts(connection, 1);
        let status = client.lifecycle()?;
        if status.server_id != consent.server_id
            || status.server_generation != consent.server_generation
        {
            return Err("daemon generation changed; review shutdown consent again".into());
        }
        let daemon_exit = ProcessExit::open(status.daemon_pid)?;
        // A supervisor that already exited (its console was closed) left this daemon
        // unsupervised; there is nothing to wait for, and failing here stranded it.
        let supervisor_exit = match status.supervisor_pid.map(ProcessExit::open) {
            Some(Ok(exit)) => Some(exit),
            Some(Err(error)) if process_gone(error.as_ref()) => None,
            Some(Err(error)) => return Err(error),
            None => None,
        };
        match client.request_bounded(
            ClientMessage::ConditionalStop {
                lifecycle_version: crate::LIFECYCLE_VERSION,
                consent: consent.clone(),
            },
            timeout,
        )? {
            ServerMessage::DaemonStopping => {}
            message => return Err(unexpected_response(message)),
        }
        let exit_deadline = Instant::now() + timeout;
        daemon_exit.wait(exit_deadline)?;
        if let Some(supervisor_exit) = supervisor_exit {
            supervisor_exit.wait(exit_deadline)?;
        }
        drop(client);
        let deadline = Instant::now() + timeout;
        loop {
            match pipe::connect(&names.pipe, Duration::from_millis(25)) {
                Ok(connection) => drop(connection),
                Err(error) => {
                    let error = ConnectionFailure::transport(error);
                    if ConnectionFailure::kind(error.as_ref()) == ConnectionFailureKind::Absent {
                        return Ok(());
                    }
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                return Err("daemon acknowledged stop but its endpoint did not disappear".into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub fn workspace(&mut self) -> Result<WorkspaceSnapshot> {
        match self.request(ClientMessage::GetWorkspace)? {
            ServerMessage::Workspace { workspace } => Ok(workspace),
            message => Err(unexpected_response(message)),
        }
    }
    pub fn runtime_metrics(&mut self) -> Result<RuntimeMetrics> {
        match self.request(ClientMessage::GetRuntimeMetrics)? {
            ServerMessage::RuntimeMetrics { metrics } => Ok(metrics),
            message => Err(unexpected_response(message)),
        }
    }

    /// Read a terminal without becoming its controller or changing its dimensions.
    pub fn inspect_surface(
        &mut self,
        surface: &SurfaceInfo,
        scrollback: bool,
    ) -> Result<crate::ScreenSnapshot> {
        if self.target.is_some() {
            return Err("observation requires a separate, unattached control connection".into());
        }
        let sequence = match self.request_bounded(
            ClientMessage::ObserveSurface {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
                scrollback,
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::SurfaceObserved { identity, sequence }
                if identity.surface_id == surface.id
                    && identity.process_lifetime_id == surface.process_lifetime_id =>
            {
                sequence
            }
            message => return Err(unexpected_response(message)),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.poll_event()? {
                Some(ServerEvent::Screen(crate::ScreenMessage::Snapshot { snapshot }))
                    if snapshot.sequence == sequence =>
                {
                    return Ok(snapshot);
                }
                Some(ServerEvent::Control {
                    message:
                        ServerMessage::Error {
                            code,
                            message,
                            current_revision,
                        },
                    ..
                }) => {
                    return Err(Box::new(DaemonError {
                        code,
                        message,
                        current_revision,
                    }));
                }
                Some(_) => {}
                None if Instant::now() >= deadline => {
                    return Err("terminal observation timed out".into());
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Explicit CLI input does not acquire or disturb a GUI attachment.
    pub fn send_surface_input(&mut self, surface: &SurfaceInfo, data: Vec<u8>) -> Result<()> {
        match self.request_bounded(
            ClientMessage::SendSurfaceInput {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
                data,
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::InputAccepted => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn surface_metadata(
        &mut self,
        surface: &SurfaceInfo,
    ) -> Result<crate::metadata::PaneMetadata> {
        match self.request_bounded(
            ClientMessage::GetSurfaceMetadata {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::SurfaceMetadata { metadata } => Ok(*metadata),
            message => Err(unexpected_response(message)),
        }
    }

    /// Starts receiving program status on this connection. When this returns,
    /// `program_status` and `chat_program_status` hold every terminal's and chat's current
    /// records; later changes arrive as events and keep them current.
    pub fn watch_program_status(&mut self) -> Result<()> {
        self.program_status.clear();
        self.chat_program_status.clear();
        match self.request_bounded(ClientMessage::WatchProgramStatus, Duration::from_secs(5))? {
            ServerMessage::ProgramStatusWatching => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Program status of every terminal that reports any, by surface.
    pub fn program_status(&self) -> &BTreeMap<SurfaceId, SurfaceProgramStatus> {
        &self.program_status
    }

    /// Program status of every chat that reports any, by chat ID.
    pub fn chat_program_status(&self) -> &BTreeMap<String, ChatProgramStatus> {
        &self.chat_program_status
    }

    /// Removes the surface's `done` and `error` records once the user has seen them.
    pub fn acknowledge_program_status(&mut self, surface: &SurfaceInfo) -> Result<()> {
        match self.request_bounded(
            ClientMessage::AcknowledgeProgramStatus {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::ProgramStatusAcknowledged => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Starts receiving `SystemSampled` events of `source` on this connection. Use a
    /// connection of its own and drop it to stop: the daemon samples only while someone
    /// watches.
    pub fn watch_system_metrics(
        &mut self,
        source: crate::system_metrics::MonitorSource,
    ) -> Result<()> {
        match self.request_bounded(
            ClientMessage::WatchSystemMetrics { source },
            Duration::from_secs(10),
        )? {
            ServerMessage::SystemMetricsWatching => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Starts receiving `SystemTotalsSampled` events of `source` on this connection, after
    /// returning its host and kept totals, oldest first.
    pub fn watch_system_totals(
        &mut self,
        source: crate::system_metrics::MonitorSource,
    ) -> Result<(
        crate::system_metrics::HostInfo,
        Vec<crate::system_metrics::TotalsSample>,
    )> {
        match self.request_bounded(
            ClientMessage::WatchSystemTotals { source },
            Duration::from_secs(10),
        )? {
            ServerMessage::SystemTotalsWatching { host, history } => Ok((host, history)),
            message => Err(unexpected_response(message)),
        }
    }

    /// What Monitor can watch from this daemon: the host first, then any WSL distributions.
    pub fn monitor_sources(&mut self) -> Result<Vec<crate::system_metrics::MonitorSource>> {
        match self.request_bounded(ClientMessage::ListMonitorSources, Duration::from_secs(10))? {
            ServerMessage::MonitorSourcesListed { sources } => Ok(sources),
            message => Err(unexpected_response(message)),
        }
    }

    /// What a sample leaves out for the process `(pid, start_time)`; `None` once it is gone.
    pub fn inspect_process(
        &mut self,
        source: crate::system_metrics::MonitorSource,
        pid: u32,
        start_time: u64,
    ) -> Result<Option<crate::system_metrics::ProcessInspection>> {
        match self.request_bounded(
            ClientMessage::InspectProcess {
                source,
                pid,
                start_time,
            },
            Duration::from_secs(10),
        )? {
            ServerMessage::ProcessInspected { inspection } => Ok(inspection),
            message => Err(unexpected_response(message)),
        }
    }

    /// Asks the process `(pid, start_time)` to quit, or with `force` ends it.
    pub fn quit_process(
        &mut self,
        source: crate::system_metrics::MonitorSource,
        pid: u32,
        start_time: u64,
        force: bool,
    ) -> Result<crate::system_metrics::QuitOutcome> {
        match self.request_bounded(
            ClientMessage::QuitProcess {
                source,
                pid,
                start_time,
                force,
            },
            Duration::from_secs(10),
        )? {
            ServerMessage::ProcessQuitAnswered { outcome } => Ok(outcome),
            message => Err(unexpected_response(message)),
        }
    }

    /// The PNG icon of an application group, if the daemon can read one.
    pub fn app_icon(&mut self, group_id: &str) -> Result<Option<Vec<u8>>> {
        use base64::Engine as _;
        match self.request_bounded(
            ClientMessage::GetAppIcon {
                group_id: group_id.to_owned(),
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::AppIcon { png_base64, .. } => png_base64
                .map(|png| base64::engine::general_purpose::STANDARD.decode(png))
                .transpose()
                .map_err(|error| format!("daemon sent an unreadable icon: {error}").into()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Starts watching `chat` on this connection, starting its harness if needed, and
    /// returns its whole state; each change then arrives as `ChatChanged`. Use a connection
    /// of its own: replies to other requests on it skip those events.
    pub fn watch_chat(
        &mut self,
        chat: crate::chat::ChatContent,
        approval: crate::chat::ChatApproval,
        picks: crate::chat::ChatPicks,
    ) -> Result<crate::chat::ChatState> {
        match self.request_bounded(
            ClientMessage::WatchChat {
                chat,
                approval,
                picks,
            },
            Duration::from_secs(10),
        )? {
            ServerMessage::ChatWatching { state } => Ok(*state),
            message => Err(unexpected_response(message)),
        }
    }

    /// Sends a chat request answered by `ChatAccepted`: `SendChat`, `RetryChat`, `RemoveQueuedChat`,
    /// `EditQueuedChat`, `SendQueuedChat`, `ClearQueuedChat`, `CancelChat`,
    /// `AnswerChatPermission`, `AnswerChatQuestion`, `SetChatOption`, `ResumeChat` or
    /// `RestartChat`.
    pub fn chat_request(&mut self, message: ClientMessage) -> Result<()> {
        // A first send can run Git checkout hooks, just like an explicit GitWrite.
        let reply = if matches!(&message, ClientMessage::HandoffChat { .. }) {
            self.request(message)
        } else {
            self.request_bounded(message, Duration::from_secs(10))
        }?;
        match reply {
            ServerMessage::ChatAccepted => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// The harness's sessions in the chat's folder, newest first as the harness lists them.
    pub fn chat_sessions(&mut self, chat: &str) -> Result<Vec<crate::chat::ChatSessionInfo>> {
        match self.request_bounded(
            ClientMessage::ListChatSessions {
                chat: chat.to_owned(),
            },
            Duration::from_secs(15),
        )? {
            ServerMessage::ChatSessions { sessions } => Ok(sessions),
            message => Err(unexpected_response(message)),
        }
    }

    /// The agents installed in `environment`, in `ChatHarness::ALL` order.
    pub fn chat_agents(
        &mut self,
        environment: &crate::ContentEnvironment,
    ) -> Result<Vec<crate::chat::ChatHarness>> {
        match self.request_bounded(
            ClientMessage::ListChatAgents {
                environment: environment.clone(),
            },
            Duration::from_secs(15),
        )? {
            ServerMessage::ChatAgents { agents } => Ok(agents),
            message => Err(unexpected_response(message)),
        }
    }

    /// Where every agent is installed on this PC, with its versions.
    pub fn agent_installs(&mut self) -> Result<crate::chat::AgentInstalls> {
        match self.request_bounded(ClientMessage::ListAgentInstalls, Duration::from_secs(15))? {
            ServerMessage::AgentInstalls { installs } => Ok(installs),
            message => Err(unexpected_response(message)),
        }
    }

    /// Updates `harness`'s program on `side`, waiting for the updater to finish.
    pub fn update_agent(
        &mut self,
        harness: crate::chat::ChatHarness,
        side: crate::chat::AgentSide,
    ) -> Result<crate::chat::AgentUpdated> {
        match self.request_bounded(
            ClientMessage::UpdateAgent { harness, side },
            Duration::from_secs(20 * 60),
        )? {
            ServerMessage::AgentUpdated { updated } => Ok(updated),
            message => Err(unexpected_response(message)),
        }
    }

    /// A checkout may run Git hooks. As with HandoffChat, wait for its result.
    pub fn launch_chat(
        &mut self,
        launch: crate::chat::ChatLaunch,
    ) -> Result<crate::chat::ThreadStatus> {
        match self.request(ClientMessage::LaunchChat {
            launch: Box::new(launch),
        })? {
            ServerMessage::ThreadStatus { status } => Ok(*status),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn thread_status(&mut self, chat: String) -> Result<crate::chat::ThreadStatus> {
        match self.request_bounded(
            ClientMessage::ReadThreadStatus { chat },
            Duration::from_secs(10),
        )? {
            ServerMessage::ThreadStatus { status } => Ok(*status),
            message => Err(unexpected_response(message)),
        }
    }

    /// Every thread the daemon keeps, newest change first.
    pub fn list_threads(&mut self) -> Result<Vec<crate::chat::ThreadInfo>> {
        match self.request_bounded(ClientMessage::ListThreads, Duration::from_secs(10))? {
            ServerMessage::Threads { threads } => Ok(threads),
            message => Err(unexpected_response(message)),
        }
    }

    /// Reads a snapshot without starting an agent or subscribing to chat events.
    pub fn read_thread_metadata(&mut self) -> Result<Vec<crate::thread_metadata::ThreadMetadata>> {
        match self.request_bounded(
            ClientMessage::ReadThreadMetadata {
                version: crate::thread_metadata::VERSION,
            },
            Duration::from_secs(10),
        )? {
            ServerMessage::ThreadMetadata {
                version: crate::thread_metadata::VERSION,
                threads,
            } => Ok(threads),
            ServerMessage::ThreadMetadata { version, .. } => {
                Err(format!("unsupported thread metadata version {version}").into())
            }
            message => Err(unexpected_response(message)),
        }
    }

    /// Submit a confirmed follow-up using the three IDs from the same ready row.
    /// On error refresh the snapshot; never retry as an unguarded SendChat.
    pub fn send_thread_follow_up(
        &mut self,
        thread_id: &str,
        session_id: &str,
        reply_id: &str,
        text: String,
    ) -> Result<()> {
        self.chat_request(ClientMessage::SendThreadFollowUp {
            version: crate::thread_metadata::VERSION,
            thread_id: thread_id.to_owned(),
            session_id: session_id.to_owned(),
            reply_id: reply_id.to_owned(),
            text,
        })
    }

    /// Deletes thread `chat`; refused while a pane or view holds it.
    pub fn delete_thread(&mut self, chat: &str) -> Result<()> {
        self.chat_request(ClientMessage::DeleteThread {
            chat: chat.to_owned(),
        })
    }

    /// Thread `chat` as Markdown.
    pub fn export_thread(&mut self, chat: &str) -> Result<crate::chat::ThreadExport> {
        self.read_export(ClientMessage::ExportThread {
            chat: chat.to_owned(),
        })
    }

    /// Read the harness's own transcript without resuming it.
    pub fn export_chat_session(
        &mut self,
        chat: String,
        session: crate::chat::SessionExportSource,
    ) -> Result<crate::chat::ThreadExport> {
        self.read_export(ClientMessage::ExportChatSession { chat, session })
    }

    fn read_export(&mut self, request: ClientMessage) -> Result<crate::chat::ThreadExport> {
        match self.request_bounded(request, Duration::from_secs(15))? {
            ServerMessage::ThreadExported { export } => Ok(export),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn attach_console_surface(
        &mut self,
        surface: &SurfaceInfo,
        cols: i16,
        rows: i16,
    ) -> Result<()> {
        match self.request(ClientMessage::AttachConsole {
            surface_id: surface.id.clone(),
            expected_lifetime: surface.process_lifetime_id.clone(),
            cols,
            rows,
        })? {
            ServerMessage::Attached { .. } => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Release only an explicitly attached console, never a GUI controller.
    pub fn detach_surface(&mut self, surface: &SurfaceInfo) -> Result<()> {
        match self.request_bounded(
            ClientMessage::DetachSurface {
                surface_id: surface.id.clone(),
                expected_lifetime: surface.process_lifetime_id.clone(),
            },
            Duration::from_secs(5),
        )? {
            ServerMessage::Detached { surface_id } if surface_id == surface.id => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// List immediate children in the filesystem namespace of a workspace surface.
    /// `path` must be an absolute Unix/WSL path, even when the client runs on Windows.
    pub fn list_directory(
        &mut self,
        surface_id: SurfaceId,
        path: String,
    ) -> Result<Vec<DirectoryEntry>> {
        match self.request(ClientMessage::ListDirectory { surface_id, path })? {
            ServerMessage::DirectoryListed { entries } => Ok(entries),
            message => Err(unexpected_response(message)),
        }
    }

    /// Search descendant names beneath an absolute Unix/WSL root for one workspace surface.
    pub fn search_directory(
        &mut self,
        surface_id: SurfaceId,
        root: String,
        query: String,
    ) -> Result<Vec<SearchEntry>> {
        match self.request(ClientMessage::SearchDirectory {
            surface_id,
            root,
            query,
        })? {
            ServerMessage::DirectorySearched { entries } => Ok(entries),
            message => Err(unexpected_response(message)),
        }
    }

    /// Available environments and their absolute home folders on this daemon.
    pub fn project_environments(&mut self) -> Result<Vec<(ContentEnvironment, Option<String>)>> {
        match self.request_bounded(ClientMessage::ProjectEnvironments, Duration::from_secs(20))? {
            ServerMessage::ProjectEnvironments { environments } => Ok(environments),
            message => Err(unexpected_response(message)),
        }
    }

    /// Validate an existing absolute folder and resolve the project it belongs to.
    pub fn resolve_project_folder(
        &mut self,
        environment: ContentEnvironment,
        path: String,
    ) -> Result<Project> {
        match self.request_bounded(
            ClientMessage::ResolveProjectFolder { environment, path },
            Duration::from_secs(30),
        )? {
            ServerMessage::ProjectResolved { project } => Ok(project),
            message => Err(unexpected_response(message)),
        }
    }

    /// Clone a Git repository on this daemon. `destination` is the final absolute path,
    /// including the new directory's name; it must not exist yet.
    pub fn clone_project(
        &mut self,
        environment: ContentEnvironment,
        url: String,
        destination: String,
    ) -> Result<Project> {
        match self.request_bounded(
            ClientMessage::CloneProject {
                environment,
                url,
                destination,
            },
            Duration::from_secs(165),
        )? {
            ServerMessage::ProjectResolved { project } => Ok(project),
            message => Err(unexpected_response(message)),
        }
    }

    /// The icon image `project`'s folder holds, if it holds one.
    pub fn project_icon(&mut self, project: Project) -> Result<Option<ProjectIconImage>> {
        match self.request_bounded(
            ClientMessage::ProjectIcon { project },
            Duration::from_secs(10),
        )? {
            ServerMessage::ProjectIconFound { icon } => Ok(icon),
            message => Err(unexpected_response(message)),
        }
    }

    /// Files of `project` matching `query`, best first, and whether its file list is still
    /// being read.
    pub fn search_project_files(
        &mut self,
        project: Project,
        query: String,
    ) -> Result<(Vec<String>, bool)> {
        match self.request_bounded(
            ClientMessage::SearchProjectFiles { project, query },
            Duration::from_secs(15),
        )? {
            ServerMessage::ProjectFilesSearched { paths, indexing } => Ok((paths, indexing)),
            message => Err(unexpected_response(message)),
        }
    }

    /// List immediate children of an absolute folder in a content environment.
    pub fn list_content_directory(
        &mut self,
        environment: ContentEnvironment,
        path: String,
    ) -> Result<Vec<DirectoryEntry>> {
        match self.request(ClientMessage::ListContentDirectory { environment, path })? {
            ServerMessage::ContentDirectoryListed { entries } => Ok(entries),
            message => Err(unexpected_response(message)),
        }
    }

    /// Read a file: its text and the version a later save must match, or why it is not text.
    pub fn read_content_file(
        &mut self,
        environment: ContentEnvironment,
        path: String,
    ) -> Result<FileContent> {
        match self.request(ClientMessage::ReadContentFile { environment, path })? {
            ServerMessage::ContentFileRead { content } => Ok(content),
            message => Err(unexpected_response(message)),
        }
    }

    /// Read up to `len` bytes of a file from `offset` (at most `MAX_CONTENT_RANGE_BYTES`).
    pub fn read_content_range(
        &mut self,
        environment: ContentEnvironment,
        path: String,
        offset: u64,
        len: u64,
    ) -> Result<ContentRange> {
        match self.request(ClientMessage::ReadContentRange {
            environment,
            path,
            offset,
            len,
        })? {
            ServerMessage::ContentRangeRead { range } => Ok(range),
            message => Err(unexpected_response(message)),
        }
    }

    /// Compare the file on disk with the version the caller holds.
    pub fn check_content_file(
        &mut self,
        environment: ContentEnvironment,
        path: String,
        known: FileVersion,
    ) -> Result<FileState> {
        match self.request(ClientMessage::CheckContentFile {
            environment,
            path,
            known,
        })? {
            ServerMessage::ContentFileChecked { state } => Ok(state),
            message => Err(unexpected_response(message)),
        }
    }

    /// Save `text` if the file still matches `expected` (`None` creates a new file).
    /// A changed file fails with a `DaemonError` whose code is `ErrorCode::FileConflict`.
    pub fn write_content_file(
        &mut self,
        environment: ContentEnvironment,
        path: String,
        expected: Option<FileVersion>,
        text: String,
    ) -> Result<FileVersion> {
        match self.request(ClientMessage::WriteContentFile {
            environment,
            path,
            expected,
            text,
        })? {
            ServerMessage::ContentFileWritten { version } => Ok(version),
            message => Err(unexpected_response(message)),
        }
    }

    /// The uncommitted changes of the Git work tree holding `path`; `None` outside one.
    pub fn read_git_changes(
        &mut self,
        environment: ContentEnvironment,
        path: String,
    ) -> Result<Option<GitChanges>> {
        match self.request(ClientMessage::ReadGitChanges { environment, path })? {
            ServerMessage::GitChangesRead { changes } => Ok(changes),
            message => Err(unexpected_response(message)),
        }
    }

    /// One commit of the Git work tree holding `path`, with its changes against its first
    /// parent; `commit` is a revision (see `is_revision`).
    pub fn read_git_commit(
        &mut self,
        environment: ContentEnvironment,
        path: String,
        commit: String,
    ) -> Result<GitCommitLookup> {
        match self.request(ClientMessage::ReadGitCommit {
            environment,
            path,
            commit,
        })? {
            ServerMessage::GitCommitRead { lookup } => Ok(lookup),
            message => Err(unexpected_response(message)),
        }
    }

    /// One side of a changed file, `path` relative to the repository top level `repo`.
    pub fn read_git_file(
        &mut self,
        environment: ContentEnvironment,
        repo: String,
        path: String,
        revision: GitRevision,
    ) -> Result<GitFileContent> {
        match self.request(ClientMessage::ReadGitFile {
            environment,
            repo,
            path,
            revision,
        })? {
            ServerMessage::GitFileRead { content } => Ok(content),
            message => Err(unexpected_response(message)),
        }
    }

    /// The local and remote-tracking branches of the repository whose top level is `repo`.
    pub fn read_git_branches(
        &mut self,
        environment: ContentEnvironment,
        repo: String,
    ) -> Result<GitBranches> {
        match self.request(ClientMessage::ReadGitBranches { environment, repo })? {
            ServerMessage::GitBranchesRead { listing } => Ok(listing),
            message => Err(unexpected_response(message)),
        }
    }

    /// Each of `projects`' commits since it was last reviewed, in the same order.
    pub fn read_review(
        &mut self,
        projects: Vec<crate::Project>,
    ) -> Result<Vec<crate::review::ProjectReview>> {
        match self.request(ClientMessage::ReadReview { projects })? {
            ServerMessage::ReviewRead { projects } => Ok(projects),
            message => Err(unexpected_response(message)),
        }
    }

    /// Marks `project` reviewed up to `commit`, the HEAD its review showed, and returns
    /// its review from there.
    pub fn mark_reviewed(
        &mut self,
        project: crate::Project,
        commit: String,
    ) -> Result<Option<crate::review::ProjectReview>> {
        match self.request(ClientMessage::MarkReviewed { project, commit })? {
            ServerMessage::ReviewRead { projects } => Ok(projects.into_iter().next()),
            message => Err(unexpected_response(message)),
        }
    }

    /// A Git write in the repository whose top level is `repo`. Git's failure text is the
    /// error message.
    pub fn git_write(
        &mut self,
        environment: ContentEnvironment,
        repo: String,
        action: GitAction,
    ) -> Result<GitWriteResult> {
        match self.request(ClientMessage::GitWrite {
            environment,
            repo,
            action,
        })? {
            ServerMessage::GitWritten { result } => Ok(result),
            message => Err(unexpected_response(message)),
        }
    }

    /// Detect, preview or apply prompt settings in one of the daemon's shell environments.
    pub fn prompt(
        &mut self,
        place: crate::prompt::PromptPlace,
        request: crate::prompt::PromptRequest,
    ) -> Result<crate::prompt::PromptResponse> {
        match self.request(ClientMessage::Prompt {
            place,
            request: Box::new(request),
        })? {
            ServerMessage::Prompt { response } => Ok(*response),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn upload_image(&mut self, name: &str, bytes: &[u8]) -> Result<String> {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_UPLOAD_BYTES {
            return Err(format!(
                "image upload must contain 1 through {MAX_IMAGE_UPLOAD_BYTES} bytes"
            )
            .into());
        }
        let byte_len = u64::try_from(bytes.len())?;
        let sha256: [u8; 32] = Sha256::digest(bytes).into();
        let upload_id = match self.request(ClientMessage::BeginImageUpload {
            name: name.to_owned(),
            byte_len,
            sha256,
        })? {
            ServerMessage::ImageUploadStarted { upload_id } => upload_id,
            message => return Err(unexpected_response(message)),
        };
        let mut next_offset = 0_u64;
        for chunk in bytes.chunks(IMAGE_UPLOAD_CHUNK_BYTES) {
            let expected = next_offset + u64::try_from(chunk.len())?;
            match self.request(ClientMessage::UploadImageChunk {
                upload_id: upload_id.clone(),
                offset: next_offset,
                data: chunk.to_vec(),
            })? {
                ServerMessage::ImageUploadProgress {
                    upload_id: acknowledged,
                    next_offset: actual,
                } if acknowledged == upload_id && actual == expected => {
                    next_offset = actual;
                }
                message => return Err(unexpected_response(message)),
            }
        }
        match self.request(ClientMessage::FinishImageUpload { upload_id })? {
            ServerMessage::ImageUploaded { path } => Ok(path),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn list_surfaces(&mut self) -> Result<Vec<SurfaceInfo>> {
        Ok(self.workspace()?.surfaces)
    }

    pub fn submit_mutation(&mut self, mutation: MutationRequest) -> Result<MutationReceipt> {
        match self.request(ClientMessage::Mutate { mutation })? {
            ServerMessage::MutationCommitted { receipt } => {
                self.workspace = None;
                Ok(receipt)
            }
            message => Err(unexpected_response(message)),
        }
    }

    /// Submits `mutation`, made against `sessions`: the tabs and layouts as the caller read
    /// them. A stale revision is resubmitted under the same id (a refused mutation leaves no
    /// receipt) while tabs and layouts are still those, because the newer revision then
    /// only records shell status or size updates, or a project the daemon found for a tab.
    /// Any other change to tabs still fails, so a concurrent edit is never overwritten.
    pub fn submit_mutation_rebasing(
        &mut self,
        mut mutation: MutationRequest,
        sessions: &[WorkspaceSession],
    ) -> Result<MutationReceipt> {
        let mut attempts = 0;
        loop {
            let result = self.submit_mutation(mutation.clone());
            attempts += 1;
            if !result.as_ref().err().is_some_and(is_revision_conflict) || attempts >= 5 {
                return result;
            }
            let current = self.workspace()?;
            if current.server_generation != mutation.expected_generation
                || user_tabs(&current.sessions) != user_tabs(sessions)
            {
                return result;
            }
            mutation.expected_revision = current.revision;
        }
    }

    pub fn mutate(&mut self, operation: WorkspaceMutation) -> Result<MutationReceipt> {
        for _ in 0..8 {
            let workspace = self.workspace()?;
            let request_id = self.send(ClientMessage::Mutate {
                mutation: MutationRequest {
                    server_id: workspace.server_id,
                    expected_generation: workspace.server_generation,
                    mutation_id: MutationId::new(next_mutation_id()),
                    expected_revision: workspace.revision,
                    operation: operation.clone(),
                    launch: None,
                },
            })?;
            loop {
                match self.read_event()? {
                    Some(ServerEvent::Control {
                        request_id: Some(response_id),
                        message,
                    }) if response_id == request_id => match message {
                        ServerMessage::MutationCommitted { receipt } => {
                            self.workspace = None;
                            return Ok(receipt);
                        }
                        ServerMessage::Error {
                            code: ErrorCode::RevisionConflict,
                            ..
                        } => {
                            self.workspace = None;
                            break;
                        }
                        ServerMessage::Error { code, message, .. } => {
                            return Err(format!("daemon error ({code:?}): {message}").into());
                        }
                        message => return Err(unexpected_response(message)),
                    },
                    Some(ServerEvent::Control { .. }) => {}
                    Some(ServerEvent::Screen(message)) => self.queue_screen(message),
                    None => return Err("daemon disconnected before responding".into()),
                }
            }
        }
        Err("workspace kept changing while applying the mutation".into())
    }

    pub fn mutation_outcome(&mut self, mutation_id: MutationId) -> Result<MutationReceipt> {
        match self.request(ClientMessage::MutationOutcome { mutation_id })? {
            ServerMessage::MutationOutcome {
                receipt: Some(receipt),
            } => Ok(receipt),
            ServerMessage::MutationOutcome { receipt: None } => {
                Err("mutation outcome is unknown".into())
            }
            message => Err(unexpected_response(message)),
        }
    }

    pub fn create_surface(
        &mut self,
        cols: i16,
        rows: i16,
        working_directory: Option<String>,
    ) -> Result<SurfaceInfo> {
        let workspace = self.workspace()?;
        let receipt = if !workspace.initialized {
            self.mutate(WorkspaceMutation::Initialize {
                cols,
                rows,
                working_directory,
            })?
        } else {
            let session_id = if let Some(session) = workspace.sessions.first() {
                session.id.clone()
            } else {
                let created = self.mutate(WorkspaceMutation::CreateSession {
                    label: "Default".into(),
                })?;
                let refreshed = self.workspace()?;
                refreshed
                    .sessions
                    .iter()
                    .find(|session| created.affected_sessions.contains(&session.id))
                    .ok_or("created session missing from workspace")?
                    .id
                    .clone()
            };
            self.mutate(WorkspaceMutation::CreateTab {
                session_id,
                label: "Shell".into(),
                cols,
                rows,
                working_directory,
            })?
        };
        let surface_id = receipt
            .affected_surfaces
            .first()
            .cloned()
            .ok_or("workspace mutation did not create a surface")?;
        self.wait_for_surface(&surface_id, Duration::from_secs(30))
    }

    pub fn end_surface(&mut self, surface: &SurfaceInfo) -> Result<MutationReceipt> {
        self.mutate(WorkspaceMutation::EndSurface {
            surface_id: surface.id.clone(),
            expected_lifetime: surface.process_lifetime_id.clone(),
        })
    }

    pub fn wait_for_surface(
        &mut self,
        surface_id: &SurfaceId,
        timeout: Duration,
    ) -> Result<SurfaceInfo> {
        let deadline = Instant::now() + timeout;
        loop {
            let workspace = self.workspace()?;
            let surface = workspace
                .surface(surface_id)
                .cloned()
                .ok_or("surface disappeared from workspace")?;
            match surface.status {
                SurfaceStatus::Running
                | SurfaceStatus::Exited
                | SurfaceStatus::Failed
                | SurfaceStatus::Lost => return Ok(surface),
                SurfaceStatus::Starting | SurfaceStatus::Ending => {}
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out after {timeout:?} waiting for surface {surface_id}; last state: {surface:?}"
                ).into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn attach_surface(&mut self, surface: &SurfaceInfo, cols: i16, rows: i16) -> Result<()> {
        match self.request(ClientMessage::Attach {
            surface_id: surface.id.clone(),
            expected_lifetime: surface.process_lifetime_id.clone(),
            cols,
            rows,
        })? {
            ServerMessage::Attached { .. } => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    /// Explicit destructive CLI intent only. Installers and GUI consent flows
    /// must use conditional_stop instead.
    pub fn shutdown_daemon(&mut self) -> Result<()> {
        match self.request(ClientMessage::ShutdownDaemon)? {
            ServerMessage::DaemonStopping => Ok(()),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn request_snapshot(&mut self) -> Result<u64> {
        match self.request(ClientMessage::RequestSnapshot)? {
            ServerMessage::SnapshotReady { sequence } => Ok(sequence),
            message => Err(unexpected_response(message)),
        }
    }

    pub fn send(&mut self, message: ClientMessage) -> Result<u64> {
        let request_id = self.next_request_id;
        self.next_request_id = self
            .next_request_id
            .checked_add(1)
            .ok_or("protocol request ID overflow")?;
        let target = terminal_operation(&message)
            .then(|| self.target.clone().ok_or("terminal is not attached"))
            .transpose()?;
        let payload = encode_client(&ClientControl {
            request_id,
            target,
            message,
        })?;
        frame::write(&mut self.connection.writer(), CONTROL_FRAME, &payload)?;
        Ok(request_id)
    }

    fn request_bounded(
        &mut self,
        message: ClientMessage,
        timeout: Duration,
    ) -> Result<ServerMessage> {
        let request_id = self.send(message)?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.poll_event()? {
                Some(ServerEvent::Control {
                    request_id: Some(response_id),
                    message,
                }) if response_id == request_id => {
                    if let ServerMessage::Error {
                        code,
                        message,
                        current_revision,
                    } = message
                    {
                        return Err(Box::new(DaemonError {
                            code,
                            message,
                            current_revision,
                        }));
                    }
                    return Ok(message);
                }
                Some(ServerEvent::Screen(message)) => self.queue_screen(message),
                Some(_) => {}
                None => {
                    if Instant::now() >= deadline {
                        return Err(Box::new(ConnectionFailure {
                            kind: ConnectionFailureKind::Transport,
                            message: "daemon control response timed out".into(),
                        }));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    pub fn request(&mut self, message: ClientMessage) -> Result<ServerMessage> {
        let request_id = self.send(message)?;
        loop {
            match self.read_event()? {
                Some(ServerEvent::Control {
                    request_id: Some(response_id),
                    message,
                }) if response_id == request_id => {
                    if let ServerMessage::Error {
                        code,
                        message,
                        current_revision,
                    } = &message
                    {
                        return Err(Box::new(DaemonError {
                            code: *code,
                            message: message.clone(),
                            current_revision: *current_revision,
                        }));
                    }
                    return Ok(message);
                }
                Some(ServerEvent::Control { .. }) => {}
                Some(ServerEvent::Screen(message)) => self.queue_screen(message),
                None => return Err("daemon disconnected before responding".into()),
            }
        }
    }

    pub fn read_event(&mut self) -> Result<Option<ServerEvent>> {
        loop {
            let Some(frame) = self.poll_reader.read(self.connection.reader())? else {
                return Ok(None);
            };
            if let Some(event) = self.decode_event(frame)? {
                if let ServerEvent::Control { message, .. } = &event {
                    self.observe_control(message)?;
                }
                return Ok(Some(event));
            }
        }
    }

    pub fn poll_event(&mut self) -> Result<Option<ServerEvent>> {
        loop {
            let Some(frame) = self.poll_reader.poll(self.connection.reader())? else {
                return Ok(None);
            };
            if let Some(event) = self.decode_event(frame)? {
                if let ServerEvent::Control { message, .. } = &event {
                    self.observe_control(message)?;
                }
                return Ok(Some(event));
            }
        }
    }

    /// Waits up to `timeout` for the next event and returns it as soon as it is whole;
    /// `None` when none came in time. It wakes as data arrives and spends no CPU waiting.
    pub fn wait_event(&mut self, timeout: Duration) -> Result<Option<ServerEvent>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.poll_event()? {
                return Ok(Some(event));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !self.readable.wait(self.connection.reader(), remaining)? {
                return Ok(None);
            }
        }
    }

    pub fn take_pending_screen(&mut self) -> Option<crate::ScreenMessage> {
        if let Some(bytes) = self.pending_screen_sizes.pop_front() {
            self.pending_screen_bytes -= bytes;
        }
        self.pending_screen.pop_front()
    }

    fn queue_screen(&mut self, message: crate::ScreenMessage) {
        if self.pending_screen.len() >= 32
            || self
                .pending_screen_bytes
                .saturating_add(self.last_screen_bytes)
                > frame::MAX_SCREEN_PAYLOAD
        {
            // Keep the newest event. A discarded baseline/delta is observable as
            // a sequence gap, recovered through the existing snapshot protocol.
            self.pending_screen.clear();
            self.pending_screen_sizes.clear();
            self.pending_screen_bytes = 0;
        }
        self.pending_screen.push_back(message);
        self.pending_screen_sizes.push_back(self.last_screen_bytes);
        self.pending_screen_bytes += self.last_screen_bytes;
    }

    pub fn into_parts(
        self,
    ) -> (
        ClientIo,
        u64,
        VecDeque<crate::ScreenMessage>,
        Option<TerminalTarget>,
        Option<WorkspaceSnapshot>,
    ) {
        (
            self.connection,
            self.next_request_id,
            self.pending_screen,
            self.target,
            self.workspace,
        )
    }

    pub fn from_parts(connection: File, next_request_id: u64) -> Self {
        Self::from_io(ClientIo::local(connection), next_request_id)
    }

    fn from_io(connection: ClientIo, next_request_id: u64) -> Self {
        Self {
            connection,
            next_request_id,
            pending_screen: VecDeque::new(),
            pending_screen_sizes: VecDeque::new(),
            pending_screen_bytes: 0,
            last_screen_bytes: 0,
            poll_reader: pipe::PipeReader::default(),
            target: None,
            workspace: None,
            program_status: BTreeMap::new(),
            chat_program_status: BTreeMap::new(),
            readable: ReadableWait::default(),
        }
    }

    pub fn from_attached_parts(
        connection: ClientIo,
        next_request_id: u64,
        target: TerminalTarget,
        workspace: Option<WorkspaceSnapshot>,
    ) -> Self {
        Self {
            connection,
            next_request_id,
            pending_screen: VecDeque::new(),
            pending_screen_sizes: VecDeque::new(),
            pending_screen_bytes: 0,
            last_screen_bytes: 0,
            poll_reader: pipe::PipeReader::default(),
            target: Some(target),
            workspace,
            program_status: BTreeMap::new(),
            chat_program_status: BTreeMap::new(),
            readable: ReadableWait::default(),
        }
    }

    fn decode_event(&mut self, message: frame::Frame) -> Result<Option<ServerEvent>> {
        match message.kind {
            CONTROL_FRAME => {
                let control = decode_server(&message.payload)?;
                Ok(Some(ServerEvent::Control {
                    request_id: control.request_id,
                    message: control.message,
                }))
            }
            SCREEN_FRAME => {
                self.last_screen_bytes = message.payload.len();
                let terminal = decode_terminal_frame(&message.payload)?;
                if self
                    .target
                    .as_ref()
                    .is_some_and(|target| target.identity != terminal.identity)
                {
                    return Ok(None);
                }
                Ok(Some(ServerEvent::Screen(terminal.message)))
            }
            kind => Err(format!("unknown server frame type {kind}").into()),
        }
    }

    fn observe_control(&mut self, message: &ServerMessage) -> Result<()> {
        match message {
            ServerMessage::Workspace { workspace } => self.workspace = Some(workspace.clone()),
            ServerMessage::WorkspaceChanged { revision } => {
                if self
                    .workspace
                    .as_ref()
                    .is_some_and(|workspace| workspace.revision != *revision)
                {
                    self.workspace = None;
                }
            }
            ServerMessage::Attached {
                identity,
                surface,
                attachment_id,
                ..
            } => {
                if identity.surface_id != surface.id
                    || identity.process_lifetime_id != surface.process_lifetime_id
                {
                    return Err("daemon returned inconsistent terminal identity".into());
                }
                self.target = Some(TerminalTarget {
                    attachment_id: attachment_id.clone(),
                    identity: identity.clone(),
                });
            }
            ServerMessage::Detached { .. } => self.target = None,
            ServerMessage::ProgramStatusChanged { status } => {
                if status.records.is_empty() {
                    self.program_status.remove(&status.surface_id);
                } else {
                    self.program_status
                        .insert(status.surface_id.clone(), status.clone());
                }
            }
            ServerMessage::ChatProgramStatusChanged { status } => {
                if status.records.is_empty() {
                    self.chat_program_status.remove(&status.chat_id);
                } else {
                    self.chat_program_status
                        .insert(status.chat_id.clone(), status.clone());
                }
            }
            ServerMessage::SurfaceExited { identity, .. }
                if self
                    .target
                    .as_ref()
                    .is_some_and(|target| &target.identity == identity) =>
            {
                self.target = None;
            }
            _ => {}
        }
        Ok(())
    }
}

fn terminal_operation(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::Detach
            | ClientMessage::Input { .. }
            | ClientMessage::Resize { .. }
            | ClientMessage::RequestSnapshot
            | ClientMessage::ClearScrollback
    )
}

/// The daemon refused a mutation because the workspace moved past the revision it was
/// made against; nothing was applied.
pub fn is_revision_conflict(error: &crate::Error) -> bool {
    error
        .downcast_ref::<DaemonError>()
        .is_some_and(|daemon| daemon.code == ErrorCode::RevisionConflict)
}

/// Tabs and layouts as people change them: `sessions` without tab projects, which the
/// daemon also sets on its own as it finds where a tab works.
fn user_tabs(sessions: &[WorkspaceSession]) -> Vec<WorkspaceSession> {
    let mut sessions = sessions.to_vec();
    for tab in sessions.iter_mut().flat_map(|session| &mut session.tabs) {
        tab.project = None;
    }
    sessions
}

fn next_mutation_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let ordinal = NEXT_MUTATION.fetch_add(1, Ordering::Relaxed);
    format!("mutation-{}-{now:x}-{ordinal:x}", std::process::id())
}

fn unexpected_response(message: ServerMessage) -> crate::Error {
    match message {
        ServerMessage::Error {
            code,
            message,
            current_revision,
        } => Box::new(DaemonError {
            code,
            message,
            current_revision,
        }),
        message => format!("unexpected daemon response: {message:?}").into(),
    }
}

#[cfg(test)]
mod connection_classification_tests {
    use super::*;

    #[test]
    fn only_endpoint_absence_permits_startup() {
        for (kind, expected) in [
            (std::io::ErrorKind::NotFound, ConnectionFailureKind::Absent),
            (
                std::io::ErrorKind::ConnectionRefused,
                ConnectionFailureKind::Absent,
            ),
            (
                std::io::ErrorKind::PermissionDenied,
                ConnectionFailureKind::Unauthorized,
            ),
            (
                std::io::ErrorKind::TimedOut,
                ConnectionFailureKind::Transport,
            ),
            (
                std::io::ErrorKind::WouldBlock,
                ConnectionFailureKind::Transport,
            ),
            (
                std::io::ErrorKind::BrokenPipe,
                ConnectionFailureKind::Transport,
            ),
        ] {
            let error = ConnectionFailure::transport(std::io::Error::from(kind).into());
            assert_eq!(ConnectionFailure::kind(error.as_ref()), expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn busy_named_pipe_and_access_denied_never_mean_absent() {
        for (code, expected) in [
            (231, ConnectionFailureKind::Transport),
            (5, ConnectionFailureKind::Unauthorized),
            (2, ConnectionFailureKind::Absent),
        ] {
            let error =
                windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(code));
            assert_eq!(
                ConnectionFailure::kind(ConnectionFailure::transport(error.into()).as_ref()),
                expected
            );
        }
    }
}

#[cfg(all(test, windows))]
mod discovery_tests {
    use super::*;

    #[test]
    fn discovery_skips_missing_endpoints_and_reports_uninspectable_ones() {
        let id = std::process::id();
        let directory = std::env::temp_dir().join(format!("compi-discovery-{id}"));
        std::fs::create_dir_all(&directory).unwrap();
        let live = format!("discovery-old-{id}");
        let dead: Vec<_> = (0..3).map(|n| format!("discovery-dead-{id}-{n}")).collect();
        for instance in dead.iter().chain([&live]) {
            std::fs::write(directory.join(format!("workspace-{instance}-v1.json")), "").unwrap();
        }
        let security = identity::PipeSecurity::for_current_user().unwrap();
        let name = identity::instance_names(Some(&live)).unwrap().pipe;
        let server = pipe::create_server(&name, &security, true).unwrap();
        // An older daemon accepts, then hangs up on lifecycle inspection.
        let older = std::thread::spawn(move || {
            pipe::accept(&server).unwrap();
            pipe::disconnect(&server);
        });
        let started = std::time::Instant::now();
        let daemons = DaemonClient::local_daemons_in(&directory).unwrap();
        // Each missing endpoint used to wait two seconds for a daemon to appear.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let older_daemon = daemons
            .iter()
            .find(|daemon| daemon.instance.as_deref() == Some(live.as_str()))
            .expect("a listening endpoint is reported even when it cannot be inspected");
        assert!(older_daemon.status.is_none());
        assert!(!daemons.iter().any(|daemon| {
            daemon
                .instance
                .as_ref()
                .is_some_and(|name| dead.contains(name))
        }));
        older.join().unwrap();
        std::fs::remove_dir_all(&directory).unwrap();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn incompatible_hello_is_not_connection_absence() {
        let (receiver, mut sender) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            frame::read(&mut sender).unwrap().unwrap();
            let payload = crate::encode_server(&crate::ServerControl {
                request_id: Some(1),
                message: ServerMessage::Error {
                    code: ErrorCode::IncompatibleProtocol,
                    message: "different full-workspace protocol".into(),
                    current_revision: None,
                },
            })
            .unwrap();
            frame::write(&mut sender, CONTROL_FRAME, &payload).unwrap();
        });
        let client = DaemonClient::from_parts(File::from(OwnedFd::from(receiver)), 1);
        let error = DaemonClient::handshake(client).err().unwrap();
        assert_eq!(
            ConnectionFailure::kind(error.as_ref()),
            ConnectionFailureKind::Incompatible
        );
        server.join().unwrap();
    }

    #[test]
    fn broken_hello_connection_is_transport_failure_not_absence() {
        let (receiver, mut sender) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            frame::read(&mut sender).unwrap().unwrap();
        });
        let client = DaemonClient::from_parts(File::from(OwnedFd::from(receiver)), 1);
        let error = DaemonClient::handshake(client).err().unwrap();
        assert_eq!(
            ConnectionFailure::kind(error.as_ref()),
            ConnectionFailureKind::Transport
        );
        server.join().unwrap();
    }

    #[test]
    fn read_thread_metadata_accepts_sparse_records_and_rejects_a_newer_version() {
        let (client, mut daemon) = UnixStream::pair().unwrap();
        let mut client = DaemonClient::from_parts(File::from(OwnedFd::from(client)), 1);
        frame::write(
            &mut daemon,
            CONTROL_FRAME,
            br#"{"request_id":1,"type":"thread_metadata","version":1,"threads":[{
                "thread_id":"chat-7","title_source":"untitled","worktree":false,
                "harness":"codex","harness_name":"Codex","created_ms":42,"updated_ms":45,
                "state":"waiting","decision":"question","follow_up_available":false,"evidence":{}
            }]}"#,
        )
        .unwrap();
        let threads = client.read_thread_metadata().unwrap();
        let thread = &threads[0];
        assert_eq!(thread.thread_id, "chat-7");
        assert_eq!(
            thread.decision,
            Some(crate::thread_metadata::Decision::Question)
        );
        assert!(thread.title.is_none() && thread.evidence.tests.is_none());

        frame::write(
            &mut daemon,
            CONTROL_FRAME,
            br#"{"request_id":2,"type":"thread_metadata","version":2,"threads":[]}"#,
        )
        .unwrap();
        let error = client.read_thread_metadata().unwrap_err().to_string();
        assert!(error.contains("thread metadata version 2"), "{error}");
    }

    #[test]
    fn blocking_read_preserves_frames_buffered_by_polling() {
        let (receiver, mut sender) = UnixStream::pair().unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut bytes = Vec::new();
        for version in [7, 9] {
            let payload = crate::encode_server(&crate::ServerControl {
                request_id: None,
                message: ServerMessage::Hello {
                    protocol_version: version,
                },
            })
            .unwrap();
            frame::write(&mut bytes, CONTROL_FRAME, &payload).unwrap();
        }
        sender.write_all(&bytes).unwrap();
        drop(sender);
        let mut client = DaemonClient::from_parts(File::from(OwnedFd::from(receiver)), 1);
        assert!(matches!(
            client.poll_event().unwrap(),
            Some(ServerEvent::Control {
                message: ServerMessage::Hello {
                    protocol_version: 7
                },
                ..
            })
        ));
        assert!(matches!(
            client.read_event().unwrap(),
            Some(ServerEvent::Control {
                message: ServerMessage::Hello {
                    protocol_version: 9
                },
                ..
            })
        ));
        assert!(client.read_event().unwrap().is_none());
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc;

    /// A connected pair: the client's end, and the daemon's end that writes to it.
    #[cfg(windows)]
    fn connection() -> (File, File) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let security = identity::PipeSecurity::for_current_user().unwrap();
        let name = format!(
            r"\\.\pipe\compi-wait-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let server = pipe::create_server(&name, &security, true).unwrap();
        let accepting = std::thread::spawn(move || {
            pipe::accept(&server).unwrap();
            server
        });
        let client = pipe::connect(&name, Duration::from_secs(2)).unwrap();
        (client, accepting.join().unwrap())
    }

    #[cfg(unix)]
    fn connection() -> (File, File) {
        use std::os::fd::OwnedFd;
        let (client, daemon) = std::os::unix::net::UnixStream::pair().unwrap();
        (
            File::from(OwnedFd::from(client)),
            File::from(OwnedFd::from(daemon)),
        )
    }

    fn hello(version: u32) -> Vec<u8> {
        let payload = crate::encode_server(&crate::ServerControl {
            request_id: None,
            message: ServerMessage::Hello {
                protocol_version: version,
            },
        })
        .unwrap();
        let mut bytes = Vec::new();
        frame::write(&mut bytes, CONTROL_FRAME, &payload).unwrap();
        bytes
    }

    fn is_hello(event: Option<ServerEvent>, version: u32) -> bool {
        matches!(
            event,
            Some(ServerEvent::Control {
                message: ServerMessage::Hello { protocol_version },
                ..
            }) if protocol_version == version
        )
    }

    #[test]
    fn an_event_wakes_the_wait_as_it_arrives() {
        let (client, mut daemon) = connection();
        let mut client = DaemonClient::from_parts(client, 1);
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            daemon.write_all(&hello(7)).unwrap();
            daemon
        });
        let started = Instant::now();
        assert!(is_hello(
            client.wait_event(Duration::from_secs(60)).unwrap(),
            7
        ));
        // It woke for the event, not at its timeout.
        assert!(started.elapsed() < Duration::from_secs(10));
        writer.join().unwrap();
    }

    #[test]
    fn a_quiet_wait_sleeps_to_its_timeout_and_loses_nothing() {
        let (reader, mut daemon) = connection();
        let mut wait = ReadableWait::default();
        let started = Instant::now();
        assert!(!wait.wait(&reader, Duration::from_millis(150)).unwrap());
        assert!(started.elapsed() >= Duration::from_millis(150));

        let mut client = DaemonClient::from_parts(reader, 1);
        assert!(
            client
                .wait_event(Duration::from_millis(50))
                .unwrap()
                .is_none()
        );
        // Half a frame is not an event yet; the rest completes it.
        let bytes = hello(9);
        let (head, tail) = bytes.split_at(3);
        daemon.write_all(head).unwrap();
        assert!(
            client
                .wait_event(Duration::from_millis(50))
                .unwrap()
                .is_none()
        );
        daemon.write_all(tail).unwrap();
        daemon.write_all(&hello(10)).unwrap();
        assert!(is_hello(
            client.wait_event(Duration::from_secs(60)).unwrap(),
            9
        ));
        assert!(is_hello(
            client.wait_event(Duration::from_secs(60)).unwrap(),
            10
        ));
    }

    #[test]
    fn dropping_a_client_that_waited_closes_its_connection() {
        let (client, mut daemon) = connection();
        let mut client = DaemonClient::from_parts(client, 1);
        assert!(
            client
                .wait_event(Duration::from_millis(20))
                .unwrap()
                .is_none()
        );
        let (dropped, done) = mpsc::channel();
        std::thread::spawn(move || {
            drop(client);
            let _ = dropped.send(());
        });
        done.recv_timeout(Duration::from_secs(10))
            .expect("dropping the client returns");
        assert!(!matches!(frame::read(&mut daemon), Ok(Some(_))));
    }
}
