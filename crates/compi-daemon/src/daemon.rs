use crate::Result;
use crate::content_files;
use crate::file_tree;
use crate::launch;
use crate::program_status::ProgramStatusWatch;
use crate::surface::{ConnectionSink, Surface, SurfaceError, SurfaceManager};
use crate::system_metrics::{
    Source, SystemMetricsWatch, SystemTotalsHub, SystemTotalsWatch, app_icon, monitor_sources,
};
use compi_protocol::frame;
#[cfg(windows)]
use compi_protocol::identity::PipeSecurity;
use compi_protocol::identity::{self, InstanceNames};
use compi_protocol::pipe;
use compi_protocol::{
    CONTROL_FRAME, ClientMessage, DirectoryEntry, ErrorCode, IMAGE_UPLOAD_CHUNK_BYTES,
    MAX_DIRECTORY_PATH_BYTES, MAX_DIRECTORY_QUERY_BYTES, MAX_IMAGE_UPLOAD_BYTES, PROTOCOL_VERSION,
    RuntimeMetrics, SearchEntry, ServerControl, ServerMessage, SurfaceId, SurfaceStatus,
    TerminalTarget, UploadId, decode_client,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
#[cfg(windows)]
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::iter::once;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, OwnedHandle};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS,
    SetHandleInformation,
};
#[cfg(windows)]
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CreateMutexW, DETACHED_PROCESS, ReleaseMutex,
};
#[cfg(windows)]
use windows::core::PCWSTR;

const MAX_CONNECTION_UPLOADS: usize = 4;
const REMOTE_IMAGE_STORE_BYTES: u64 = 512 * 1024 * 1024;
const REMOTE_IMAGE_STORE_FILES: usize = 4096;
const ACCEPT_RETRY_FIRST: Duration = Duration::from_millis(10);
const ACCEPT_RETRY_MAX: Duration = Duration::from_secs(1);
const HANDLER_GRACE: Duration = Duration::from_secs(2);
static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(1);

struct ImageUpload {
    temporary: PathBuf,
    file: Option<File>,
    extension: String,
    expected_bytes: u64,
    expected_sha256: [u8; 32],
    written: u64,
    hasher: Sha256,
}

impl Drop for ImageUpload {
    fn drop(&mut self) {
        let _ = self.file.take();
        let _ = std::fs::remove_file(&self.temporary);
    }
}

pub fn relay_stdio(instance: Option<&str>) -> Result<()> {
    relay_stdio_mode(instance, false)
}

pub fn relay_stdio_existing(instance: Option<&str>) -> Result<()> {
    relay_stdio_mode(instance, true)
}

fn relay_stdio_mode(instance: Option<&str>, existing_only: bool) -> Result<()> {
    #[cfg(windows)]
    prevent_stdio_inheritance()?;
    if !existing_only {
        ensure_daemon(instance)?;
    }
    let names = identity::instance_names(instance)?;
    let connection = Arc::new(pipe::connect(&names.pipe, Duration::from_secs(2))?);
    let writer = connection.clone();
    let (finished_tx, finished_rx) = mpsc::channel();

    let input_finished = finished_tx.clone();
    thread::spawn(move || {
        let result = io::copy(&mut io::stdin().lock(), &mut &*writer).map(|_| ());
        let _ = input_finished.send(result);
    });
    thread::spawn(move || {
        let mut output = io::stdout().lock();
        let mut buffer = [0_u8; 32 * 1024];
        let result = loop {
            match pipe::read_available(&connection, &mut buffer) {
                Ok(Some(count)) => {
                    if let Err(error) = output
                        .write_all(&buffer[..count])
                        .and_then(|()| output.flush())
                    {
                        break Err(error);
                    }
                }
                Ok(None) => thread::sleep(Duration::from_millis(2)),
                Err(error) => {
                    let kind = error
                        .downcast_ref::<io::Error>()
                        .map_or(io::ErrorKind::Other, io::Error::kind);
                    break Err(io::Error::new(kind, error.to_string()));
                }
            }
        };
        let _ = finished_tx.send(result);
    });

    match finished_rx.recv()? {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
fn prevent_stdio_inheritance() -> Result<()> {
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let handle = unsafe { GetStdHandle(stream)? };
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))?;
        }
    }
    Ok(())
}

fn ensure_daemon(instance: Option<&str>) -> Result<()> {
    if compi_protocol::DaemonClient::endpoint_available(instance, Duration::from_millis(100))? {
        return Ok(());
    }

    let directory = compi_protocol::paths::data_dir()?;
    std::fs::create_dir_all(&directory)?;
    let suffix = instance.map(|name| format!("-{name}")).unwrap_or_default();
    let log_path = directory.join(format!("daemon{suffix}.log"));
    let log = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&log_path)?;
    let log_error = log.try_clone()?;
    let mut command = Command::new(std::env::current_exe()?);
    if let Some(instance) = instance {
        command.arg("--instance").arg(instance);
    }
    command
        .env_remove("COMPI_SUPERVISOR_PID")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_error));
    #[cfg(windows)]
    command.creation_flags(DETACHED_PROCESS.0 | CREATE_NEW_PROCESS_GROUP.0);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if compi_protocol::DaemonClient::endpoint_available(instance, Duration::from_millis(100))? {
            #[cfg(unix)]
            thread::spawn(move || {
                let _ = child.wait();
            });
            #[cfg(windows)]
            drop(child);
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            return Err(format!(
                "daemon exited with {status}; inspect {}",
                log_path.display()
            )
            .into());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("daemon did not start; inspect {}", log_path.display()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn begin_image_upload(
    name: &str,
    expected_bytes: u64,
    expected_sha256: [u8; 32],
) -> Result<(UploadId, ImageUpload)> {
    if expected_bytes == 0 || expected_bytes > MAX_IMAGE_UPLOAD_BYTES as u64 {
        return Err(
            format!("image upload must contain 1 through {MAX_IMAGE_UPLOAD_BYTES} bytes").into(),
        );
    }
    let extension = upload_extension(name)?;
    let root = upload_directory()?;
    for _ in 0..16 {
        let nonce = NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed);
        let upload_id = UploadId::new(format!("upload-{:x}-{nonce:x}", std::process::id()));
        let temporary = root.join(format!(".{}.part", upload_id.as_str()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temporary) {
            Ok(file) => {
                return Ok((
                    upload_id,
                    ImageUpload {
                        temporary,
                        file: Some(file),
                        extension,
                        expected_bytes,
                        expected_sha256,
                        written: 0,
                        hasher: Sha256::new(),
                    },
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err("could not allocate a unique image upload".into())
}

fn append_image_upload(upload: &mut ImageUpload, offset: u64, data: &[u8]) -> Result<u64> {
    if data.is_empty() || data.len() > IMAGE_UPLOAD_CHUNK_BYTES {
        return Err(format!(
            "image upload chunks must contain 1 through {IMAGE_UPLOAD_CHUNK_BYTES} bytes"
        )
        .into());
    }
    if offset != upload.written {
        return Err(format!(
            "image upload offset mismatch: expected {}, got {offset}",
            upload.written
        )
        .into());
    }
    let next = upload
        .written
        .checked_add(u64::try_from(data.len())?)
        .filter(|next| *next <= upload.expected_bytes)
        .ok_or("image upload exceeds its declared length")?;
    upload
        .file
        .as_mut()
        .ok_or("image upload is already finished")?
        .write_all(data)?;
    upload.hasher.update(data);
    upload.written = next;
    Ok(next)
}

fn finish_image_upload(mut upload: ImageUpload) -> Result<String> {
    if upload.written != upload.expected_bytes {
        return Err(format!(
            "image upload is incomplete: expected {} bytes, received {}",
            upload.expected_bytes, upload.written
        )
        .into());
    }
    upload
        .file
        .as_mut()
        .ok_or("image upload is already finished")?
        .sync_all()?;
    upload.file.take();
    let actual: [u8; 32] = std::mem::take(&mut upload.hasher).finalize().into();
    if actual != upload.expected_sha256 {
        return Err("image upload checksum does not match".into());
    }
    let root = upload
        .temporary
        .parent()
        .ok_or("image upload has no storage directory")?;
    let destination = root.join(format!("{}.{}", digest_hex(&actual), upload.extension));
    // Named daemons can share the same data directory.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".store-lock"))?;
    lock.lock()?;
    match std::fs::symlink_metadata(&destination) {
        Ok(_) => verify_image_file(&destination, upload.expected_bytes, &actual)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure_upload_capacity(
                root,
                upload.expected_bytes,
                REMOTE_IMAGE_STORE_FILES,
                REMOTE_IMAGE_STORE_BYTES,
            )?;
            match std::fs::hard_link(&upload.temporary, &destination) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    verify_image_file(&destination, upload.expected_bytes, &actual)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    File::open(root)?.sync_all()?;
    destination
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "remote image path is not valid UTF-8".into())
}

fn upload_directory() -> Result<PathBuf> {
    let data = compi_protocol::paths::data_dir()?;
    std::fs::create_dir_all(&data)?;
    let root = data.join("uploaded-images");
    match std::fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err("remote image storage is not a directory".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir(&root)?;
            #[cfg(unix)]
            std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(&root)?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(
                "remote image storage must be owned by the daemon user with mode 0700".into(),
            );
        }
    }
    Ok(root)
}

fn ensure_upload_capacity(
    root: &Path,
    incoming: u64,
    max_files: usize,
    max_bytes: u64,
) -> Result<()> {
    let mut used = 0_u64;
    let mut files = 0_usize;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if !metadata.is_file() {
            return Err("remote image storage contains an unexpected entry".into());
        }
        files = files.saturating_add(1);
        used = used.saturating_add(metadata.len());
    }
    if files < max_files && used.saturating_add(incoming) <= max_bytes {
        return Ok(());
    }

    // Only under pressure, evict the least recently uploaded content first.
    // Count unrelated files against the limit but never remove them or active parts.
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((digest, extension)) = name.split_once('.') else {
            continue;
        };
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || !supported_image_extension(extension)
        {
            continue;
        }
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            candidates.push((metadata.modified()?, entry.path(), metadata.len()));
        }
    }
    candidates.sort_unstable();
    for (index, (_, _, bytes)) in candidates.iter().enumerate() {
        files = files.saturating_sub(1);
        used = used.saturating_sub(*bytes);
        if files < max_files && used.saturating_add(incoming) <= max_bytes {
            for (_, path, _) in &candidates[..=index] {
                std::fs::remove_file(path)?;
            }
            return Ok(());
        }
    }
    Err(format!("remote image storage is full ({max_bytes} bytes or {max_files} files)").into())
}

fn supported_image_extension(extension: &str) -> bool {
    matches!(extension, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
}

fn upload_extension(name: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > 255
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\'])
    {
        return Err("image upload name must be a plain file name of at most 255 bytes".into());
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or("image upload name requires a supported extension")?;
    if !supported_image_extension(&extension) {
        return Err("supported image upload formats are PNG, JPEG, WebP, GIF and BMP".into());
    }
    Ok(extension)
}

fn verify_image_file(path: &Path, expected_bytes: u64, expected_sha256: &[u8; 32]) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() != expected_bytes {
        return Err("existing remote image does not match the uploaded content".into());
    }
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual != expected_sha256 {
        return Err("existing remote image checksum does not match".into());
    }
    file.set_modified(std::time::SystemTime::now())?;
    Ok(())
}

fn digest_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

/// Does in the background what the first terminal or chat would otherwise wait for:
/// reading Windows PowerShell from disk, and for each WSL distribution the workspace's
/// terminals, folders and chats use, starting WSL and installing Compi's shell bridge.
#[cfg(windows)]
fn warm_launches(manager: &SurfaceManager) {
    use compi_protocol::{ContentEnvironment, LayoutNode, PaneContent};
    use std::collections::BTreeSet;
    fn wsl_content(node: &LayoutNode, distributions: &mut BTreeSet<String>) {
        match node {
            LayoutNode::Pane { .. } => {}
            LayoutNode::Content { content, .. } => {
                let environment = match content {
                    PaneContent::Chat(chat) => Some(&chat.environment),
                    other => other.folder().map(|folder| &folder.environment),
                };
                if let Some(ContentEnvironment::Wsl { distribution }) = environment {
                    distributions.insert(distribution.clone());
                }
            }
            LayoutNode::Split { first, second, .. } => {
                wsl_content(first, distributions);
                wsl_content(second, distributions);
            }
        }
    }
    let mut distributions = BTreeSet::new();
    let mut default_distribution = false;
    if let Ok(workspace) = manager.snapshot() {
        for surface in &workspace.surfaces {
            match surface.wsl_distribution() {
                Some(distribution) => {
                    distributions.insert(distribution.to_owned());
                }
                None => default_distribution |= !surface.runs_powershell(),
            }
        }
        for tab in workspace.sessions.iter().flat_map(|session| &session.tabs) {
            wsl_content(&tab.layout, &mut distributions);
        }
    }
    let _ = thread::Builder::new()
        .name("compi-warm-launches".into())
        .spawn(move || {
            let powershell = thread::spawn(crate::shell_integration::warm_powershell);
            if default_distribution
                && let Ok(name) = compi_protocol::wsl::directory_distribution(None)
            {
                distributions.insert(name);
            }
            for distribution in distributions {
                if let Err(error) = crate::shell_integration::warm_wsl(&distribution) {
                    eprintln!("compi-daemon: could not prepare WSL {distribution}: {error}");
                }
            }
            let _ = powershell.join();
        });
}

#[derive(Default)]
struct Connections {
    active: Mutex<HashMap<u64, ConnectionSink>>,
    drained: Condvar,
}

impl Connections {
    fn remove(&self, id: u64) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        active.remove(&id);
        if active.is_empty() {
            self.drained.notify_one();
        }
    }

    // Disconnecting wakes pipe readers, but a request can still be blocked in a PTY
    // write or an external command. Those must not hold up stopping the very processes
    // they are waiting for. Give all handlers one shared grace period.
    fn shutdown(&self, grace: Duration) {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for connection in active.values() {
            connection.disconnect();
        }
        let (remaining, _) = self
            .drained
            .wait_timeout_while(active, grace, |active| !active.is_empty())
            .unwrap_or_else(|error| error.into_inner());
        if !remaining.is_empty() {
            eprintln!(
                "compi-daemon: {} requests still running at shutdown",
                remaining.len()
            );
        }
    }
}

pub fn run(instance: Option<&str>) -> Result<()> {
    let started_at = Instant::now();
    let names = identity::instance_names(instance)?;
    let _singleton = DaemonSingleton::acquire(&names.mutex)?;
    #[cfg(target_os = "macos")]
    raise_open_file_limit();
    compi_protocol::perf::log_startup_metric("daemon_singleton_ready_ms", started_at.elapsed());
    let manager = Arc::new(SurfaceManager::persistent(instance)?);
    crate::chat::hub().set_instance(instance);
    crate::review::store().open(instance);
    #[cfg(windows)]
    warm_launches(&manager);
    compi_protocol::perf::log_startup_metric("daemon_store_ready_ms", started_at.elapsed());
    launch::check_system()?;
    compi_protocol::perf::log_startup_metric("daemon_host_ready_ms", started_at.elapsed());
    #[cfg(windows)]
    let security = PipeSecurity::for_current_user()?;
    compi_protocol::perf::log_startup_metric("daemon_security_ready_ms", started_at.elapsed());
    let stopping = Arc::new(AtomicBool::new(false));
    SystemTotalsHub::shared().start(stopping.clone());
    if compi_protocol::perf::enabled() {
        let sampler_manager = manager.clone();
        let sampler_stopping = stopping.clone();
        thread::spawn(move || {
            while !sampler_stopping.load(Ordering::Acquire) {
                thread::sleep(Duration::from_secs(6));
                if sampler_stopping.load(Ordering::Acquire) {
                    break;
                }
                compi_protocol::perf::log_resource_sample(
                    "daemon",
                    "server",
                    sampler_manager.surface_count(),
                );
            }
        });
    }
    let connections = Arc::new(Connections::default());
    compi_protocol::perf::log_startup_metric("daemon_ready_ms", started_at.elapsed());
    let connection_ids = AtomicU64::new(1);

    let result = serve(
        &names,
        #[cfg(windows)]
        &security,
        manager.clone(),
        stopping.clone(),
        connections.clone(),
        &connection_ids,
    );

    stopping.store(true, Ordering::Release);
    connections.shutdown(HANDLER_GRACE);
    crate::chat::hub().shutdown();
    let shutdown_reason = match &result {
        Ok(()) => "surface ended because the daemon stopped intentionally".to_owned(),
        Err(error) => format!("surface ended because the daemon failed: {error}"),
    };
    manager.shutdown_all(&shutdown_reason);
    result
}

fn serve(
    names: &InstanceNames,
    #[cfg(windows)] security: &PipeSecurity,
    manager: Arc<SurfaceManager>,
    stopping: Arc<AtomicBool>,
    connections: Arc<Connections>,
    connection_ids: &AtomicU64,
) -> Result<()> {
    #[cfg(windows)]
    let mut pending = Some(pipe::create_server(&names.pipe, security, true)?);
    #[cfg(windows)]
    let accept = || -> Result<File> {
        let server = match pending.take() {
            Some(server) => server,
            None => pipe::create_server(&names.pipe, security, false)?,
        };
        if let Err(error) = pipe::accept(&server) {
            // A client that hung up before the connect completed leaves the
            // instance needing a disconnect before it can listen again.
            pipe::disconnect(&server);
            pending = Some(server);
            return Err(error);
        }
        Ok(server)
    };
    #[cfg(unix)]
    let listener = pipe::Listener::bind(&names.pipe)?;
    #[cfg(unix)]
    let accept = || listener.accept();

    accept_connections(&stopping, accept, |server| {
        let connection = Arc::new(server);
        let connection_id = connection_ids.fetch_add(1, Ordering::Relaxed);
        let sink = match ConnectionSink::new(connection_id, connection.clone()) {
            Ok(sink) => sink,
            Err(error) => {
                eprintln!("compi-daemon: connection {connection_id}: {error}");
                pipe::disconnect(&connection);
                return Ok(());
            }
        };
        connections
            .active
            .lock()
            .map_err(|_| "connection registry lock was poisoned")?
            .insert(connection_id, sink.clone());

        let handler_manager = manager.clone();
        let handler_stopping = stopping.clone();
        let handler_connections = connections.clone();
        let wake_pipe = names.pipe.clone();
        thread::spawn(move || {
            if let Err(error) = handle_connection(
                connection,
                sink.clone(),
                handler_manager.clone(),
                handler_stopping,
                &wake_pipe,
            ) {
                eprintln!("compi-daemon: connection {connection_id}: {error}");
            }
            handler_manager.unregister_client(connection_id);
            sink.disconnect();
            handler_connections.remove(connection_id);
        });
        Ok(())
    })
}

/// Serves accepted connections until `stopping` is set. Accept failures are
/// transient (an exhausted handle table or pipe instance limit, a client that
/// hung up mid-connect, a refused peer) and cost at most that one connection:
/// they are retried with backoff rather than ending the daemon and every
/// terminal it hosts.
fn accept_connections<C>(
    stopping: &AtomicBool,
    mut accept: impl FnMut() -> Result<C>,
    mut serve: impl FnMut(C) -> Result<()>,
) -> Result<()> {
    let mut failures = 0_u32;
    let mut retry = ACCEPT_RETRY_FIRST;
    while !stopping.load(Ordering::Acquire) {
        let connection = match accept() {
            Ok(connection) => connection,
            Err(error) => {
                if failures == 0 {
                    eprintln!("compi-daemon: accepting a connection failed, retrying: {error}");
                }
                failures += 1;
                thread::sleep(retry);
                retry = (retry * 2).min(ACCEPT_RETRY_MAX);
                continue;
            }
        };
        if failures > 0 {
            eprintln!("compi-daemon: accepting connections again after {failures} failed attempts");
            failures = 0;
            retry = ACCEPT_RETRY_FIRST;
        }
        if stopping.load(Ordering::Acquire) {
            break;
        }
        serve(connection)?;
    }
    Ok(())
}

fn handle_connection(
    connection: Arc<File>,
    sink: ConnectionSink,
    manager: Arc<SurfaceManager>,
    stopping: Arc<AtomicBool>,
    wake_pipe: &str,
) -> Result<()> {
    let mut reader = pipe::PipeReader::default();
    let hello = loop {
        let Some(first) = read_next(&mut reader, &connection, &stopping)? else {
            return Ok(());
        };
        if first.kind != CONTROL_FRAME {
            send_error_sync(
                &sink,
                None,
                ErrorCode::InvalidRequest,
                "first frame must be lifecycle or hello control",
            );
            return Ok(());
        }
        let request = match decode_client(&first.payload) {
            Ok(request) => request,
            Err(error) => {
                send_error_sync(
                    &sink,
                    None,
                    ErrorCode::InvalidRequest,
                    &format!("invalid control payload: {error}"),
                );
                return Ok(());
            }
        };
        if process_lifecycle(
            &request.message,
            request.request_id,
            &sink,
            &manager,
            &stopping,
            wake_pipe,
        )? {
            if stopping.load(Ordering::Acquire) {
                return Ok(());
            }
            continue;
        }
        if matches!(request.message, ClientMessage::Hello { .. }) {
            break request;
        }
        send_error_sync(
            &sink,
            Some(request.request_id),
            ErrorCode::InvalidRequest,
            "full workspace requests require hello",
        );
        return Ok(());
    };
    let ClientMessage::Hello { protocol_version } = hello.message else {
        unreachable!()
    };
    // 50 can read metadata, 51 adds checked follow-ups, 52 adds thread orchestration.
    let compatible = protocol_version == PROTOCOL_VERSION
        || (matches!(protocol_version, 50..=52) && PROTOCOL_VERSION == 53);
    if !compatible {
        send_error_sync(
            &sink,
            Some(hello.request_id),
            ErrorCode::IncompatibleProtocol,
            &format!(
                "client protocol {protocol_version} is incompatible with daemon protocol {PROTOCOL_VERSION}"
            ),
        );
        return Ok(());
    }
    manager.register_client(sink.id(), &stopping)?;
    sink.send_control(&ServerControl {
        request_id: Some(hello.request_id),
        message: ServerMessage::Hello { protocol_version },
    })?;

    let mut attached: Option<Arc<Surface>> = None;
    let mut workspace_events = manager.subscribe();
    let mut program_status_watch: Option<ProgramStatusWatch> = None;
    let mut system_metrics_watch: Option<SystemMetricsWatch> = None;
    let mut system_totals_watch: Option<SystemTotalsWatch> = None;
    // Set while a totals watch waits for its source to describe itself before answering.
    let mut system_totals_request: Option<u64> = None;
    let mut workspace_changed = false;
    // The chat this connection watches, while it does.
    let mut chat_watch: Option<std::sync::mpsc::Receiver<compi_protocol::chat::ChatEvent>> = None;
    let mut uploads = HashMap::<UploadId, ImageUpload>::new();
    let result = (|| -> Result<()> {
        while !stopping.load(Ordering::Acquire) && sink.is_alive() {
            let changed = send_workspace_events(&sink, &mut workspace_events, &manager)?;
            if changed {
                // Chats note which panes hold them; one no pane holds stops its harness
                // once nothing runs in it.
                if let Ok(workspace) = manager.snapshot() {
                    crate::chat::hub().retain(&workspace);
                }
            }
            workspace_changed |= changed;
            send_chat_events(&sink, &mut chat_watch)?;
            if let Some(watch) = program_status_watch.as_mut() {
                if std::mem::take(&mut workspace_changed) {
                    // Retires the runtimes of closed panes, which removes their status.
                    let _ = manager.snapshot();
                }
                send_program_status(&sink, watch, &manager)?;
            }
            if let Some(watch) = system_metrics_watch.as_mut() {
                send_system_metrics(&sink, watch)?;
            }
            send_system_totals(&sink, &mut system_totals_watch, &mut system_totals_request)?;
            let Some(incoming) = reader.poll(&connection)? else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            if incoming.kind != CONTROL_FRAME {
                send_error(
                    &sink,
                    None,
                    ErrorCode::InvalidRequest,
                    "clients may only send control frames",
                );
                continue;
            }
            let request = match decode_client(&incoming.payload) {
                Ok(request) => request,
                Err(error) => {
                    send_error(
                        &sink,
                        None,
                        ErrorCode::InvalidRequest,
                        &format!("invalid control payload: {error}"),
                    );
                    continue;
                }
            };
            if matches!(request.message, ClientMessage::Hello { .. }) {
                send_error(
                    &sink,
                    Some(request.request_id),
                    ErrorCode::InvalidRequest,
                    "hello may only be sent once",
                );
                continue;
            }

            if process_lifecycle(
                &request.message,
                request.request_id,
                &sink,
                &manager,
                &stopping,
                wake_pipe,
            )? {
                continue;
            }
            let request_id = request.request_id;
            let target = request.target;
            let console_attach = matches!(&request.message, ClientMessage::AttachConsole { .. });
            match request.message {
                ClientMessage::GetWorkspace => match manager.snapshot() {
                    Ok(workspace) => sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::Workspace { workspace },
                    })?,
                    Err(error) => send_actor_error(&sink, request_id, &error),
                },
                ClientMessage::ObserveSurface {
                    surface_id,
                    expected_lifetime,
                    scrollback,
                } => {
                    let Some(surface) = manager.get(&surface_id) else {
                        send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        continue;
                    };
                    if let Err(error) =
                        surface.observe(&sink, request_id, &expected_lifetime, scrollback)
                    {
                        send_surface_error(&sink, request_id, &error);
                    }
                }
                ClientMessage::SendSurfaceInput {
                    surface_id,
                    expected_lifetime,
                    data,
                } => {
                    let Some(surface) = manager.get(&surface_id) else {
                        send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        continue;
                    };
                    match surface.send_explicit_input(&expected_lifetime, &data) {
                        Ok(()) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::InputAccepted,
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::DetachSurface {
                    surface_id,
                    expected_lifetime,
                } => {
                    let Some(surface) = manager.get(&surface_id) else {
                        send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        continue;
                    };
                    match surface.detach_console(&expected_lifetime) {
                        Ok(()) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::Detached { surface_id },
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::WatchProgramStatus => {
                    let watch = program_status_watch.insert(ProgramStatusWatch::default());
                    send_program_status(&sink, watch, &manager)?;
                    sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ProgramStatusWatching,
                    })?;
                }
                ClientMessage::WatchSystemMetrics { source } => match Source::resolve(&source) {
                    Ok(source) => {
                        // Answered first, so every sample follows the answer.
                        sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::SystemMetricsWatching,
                        })?;
                        system_metrics_watch = Some(source.watch_processes());
                    }
                    Err(message) => {
                        send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                    }
                },
                ClientMessage::GetAppIcon { group_id } => {
                    let png_base64 = app_icon(&group_id).map(|icon| icon.to_string());
                    sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::AppIcon {
                            group_id,
                            png_base64,
                        },
                    })?;
                }
                ClientMessage::WatchChat {
                    chat,
                    approval,
                    picks,
                } => match chat.validate() {
                    Ok(()) => {
                        let surface = manager
                            .snapshot()
                            .ok()
                            .and_then(|workspace| crate::chat::chat_surface(&workspace, &chat.id));
                        let (state, events) =
                            crate::chat::hub().watch(&chat, approval, picks, surface)?;
                        sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ChatWatching {
                                state: Box::new(state),
                            },
                        })?;
                        chat_watch = Some(events);
                    }
                    Err(message) => {
                        send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                    }
                },
                request @ (ClientMessage::LaunchChat { .. }
                | ClientMessage::ReadThreadStatus { .. }) => {
                    if protocol_version < 52 {
                        send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::IncompatibleProtocol,
                            "thread orchestration requires protocol 52",
                        );
                        continue;
                    }
                    let result = match request {
                        ClientMessage::LaunchChat { launch } => {
                            crate::chat::hub().launch_chat(&manager, *launch)
                        }
                        ClientMessage::ReadThreadStatus { chat } => {
                            crate::chat::hub().thread_status(&chat)
                        }
                        _ => unreachable!(),
                    };
                    match result {
                        Ok(status) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ThreadStatus {
                                status: Box::new(status),
                            },
                        })?,
                        Err(message) => {
                            send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                        }
                    }
                }
                ClientMessage::HandoffChat {
                    chat,
                    text,
                    files,
                    images,
                    worktree,
                    approval,
                    picks,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().handoff(
                        &manager, chat, text, files, images, worktree, approval, picks,
                    ),
                )?,
                ClientMessage::SendChat {
                    chat,
                    text,
                    files,
                    images,
                    delivery,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().send(&chat, text, files, images, delivery),
                )?,
                ClientMessage::SendThreadFollowUp {
                    version,
                    thread_id,
                    session_id,
                    reply_id,
                    text,
                } => {
                    if protocol_version < 51 || version != compi_protocol::thread_metadata::VERSION
                    {
                        send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::IncompatibleProtocol,
                            "unsupported thread follow-up version",
                        );
                        continue;
                    }
                    answer_chat(
                        &sink,
                        request_id,
                        crate::chat::hub().send_thread_follow_up(
                            &thread_id,
                            &session_id,
                            &reply_id,
                            text,
                        ),
                    )?;
                }
                ClientMessage::RetryChat {
                    chat,
                    entry,
                    sent_ms,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().retry(&chat, entry, sent_ms),
                )?,
                ClientMessage::RemoveQueuedChat { chat, queued } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().remove_queued(&chat, queued),
                )?,
                ClientMessage::EditQueuedChat { chat, queued, text } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().edit_queued(&chat, queued, text),
                )?,
                ClientMessage::SendQueuedChat { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().send_queued(&chat))?
                }
                ClientMessage::ClearQueuedChat { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().clear_queued(&chat))?
                }
                ClientMessage::CancelChat { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().cancel(&chat))?
                }
                ClientMessage::AnswerChatPermission {
                    chat,
                    permission,
                    option,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().answer(&chat, permission, option),
                )?,
                ClientMessage::AnswerChatQuestion {
                    chat,
                    question,
                    answers,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().answer_question(&chat, question, answers),
                )?,
                ClientMessage::SetChatOption {
                    chat,
                    option,
                    value,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().set_option(&chat, option, value),
                )?,
                // Waits for the harness, at most a few seconds; this connection is the
                // asking window's own.
                ClientMessage::ListChatSessions { chat } => {
                    match crate::chat::hub().sessions(&chat) {
                        Ok(sessions) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ChatSessions { sessions },
                        })?,
                        Err(message) => {
                            send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                        }
                    }
                }
                // Looks for each harness in the environment, a few seconds at most.
                ClientMessage::ListChatAgents { environment } => {
                    sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ChatAgents {
                            agents: crate::chat::installed_agents(&environment),
                        },
                    })?
                }
                // Looks for each agent's programs and versions, a few seconds at most.
                ClientMessage::ListAgentInstalls => sink.send_control(&ServerControl {
                    request_id: Some(request_id),
                    message: ServerMessage::AgentInstalls {
                        installs: crate::chat::agent_installs(),
                    },
                })?,
                ClientMessage::ListThreads => match manager.snapshot() {
                    Ok(workspace) => sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::Threads {
                            threads: crate::chat::hub().threads(&workspace),
                        },
                    })?,
                    Err(error) => send_actor_error(&sink, request_id, &error),
                },
                ClientMessage::ReadThreadMetadata { version } => {
                    if version != compi_protocol::thread_metadata::VERSION {
                        send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::IncompatibleProtocol,
                            "unsupported thread metadata version",
                        );
                        continue;
                    }
                    sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ThreadMetadata {
                            version,
                            threads: crate::chat::hub().thread_metadata(),
                        },
                    })?;
                }
                ClientMessage::DeleteThread { chat } => match manager.snapshot() {
                    Ok(workspace) => answer_chat(
                        &sink,
                        request_id,
                        crate::chat::hub().delete_thread(&chat, &workspace),
                    )?,
                    Err(error) => send_actor_error(&sink, request_id, &error),
                },
                request @ (ClientMessage::ExportThread { .. }
                | ClientMessage::ExportChatSession { .. }) => {
                    let result = match request {
                        ClientMessage::ExportThread { chat } => {
                            crate::chat::hub().export_thread(&chat)
                        }
                        ClientMessage::ExportChatSession { chat, session } => {
                            if protocol_version < 53 {
                                send_error(
                                    &sink,
                                    Some(request_id),
                                    ErrorCode::IncompatibleProtocol,
                                    "agent session export requires protocol 53",
                                );
                                continue;
                            }
                            crate::chat::hub().export_session(&chat, session)
                        }
                        _ => unreachable!(),
                    };
                    match result {
                        Ok(export) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ThreadExported { export },
                        })?,
                        Err(message) => {
                            send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                        }
                    }
                }
                ClientMessage::ResumeChat {
                    chat,
                    session,
                    approval,
                    picks,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().resume(&chat, session, approval, picks),
                )?,
                ClientMessage::RestartChat {
                    chat,
                    approval,
                    picks,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().restart(&chat, approval, picks),
                )?,
                ClientMessage::SignInChat {
                    chat,
                    provider,
                    method,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().sign_in(&chat, provider, method),
                )?,
                ClientMessage::AnswerChatSignIn { chat, code } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().answer_sign_in(&chat, code),
                )?,
                ClientMessage::CancelChatSignIn { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().cancel_sign_in(&chat))?
                }
                ClientMessage::SignOutChat {
                    chat,
                    provider,
                    account,
                } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().sign_out(&chat, provider, account),
                )?,
                ClientMessage::CheckChatProviders { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().check_providers(&chat))?
                }
                ClientMessage::UpdateChatAgent { chat } => {
                    answer_chat(&sink, request_id, crate::chat::hub().update_chat(&chat))?
                }
                ClientMessage::RenameThread { chat, title } => answer_chat(
                    &sink,
                    request_id,
                    crate::chat::hub().rename_thread(&chat, title),
                )?,
                // The updater can take minutes: it answers from a thread of its own.
                ClientMessage::UpdateAgent { harness, side } => {
                    let sink = sink.clone();
                    crate::chat::hub().update_agent(harness, side, move |result| {
                        let _ = match result {
                            Ok(updated) => sink.send_control(&ServerControl {
                                request_id: Some(request_id),
                                message: ServerMessage::AgentUpdated { updated },
                            }),
                            Err(message) => {
                                send_error(
                                    &sink,
                                    Some(request_id),
                                    ErrorCode::InvalidRequest,
                                    &message,
                                );
                                Ok(())
                            }
                        };
                    });
                }
                ClientMessage::WatchSystemTotals { source } => match Source::resolve(&source) {
                    Ok(source) => {
                        system_totals_watch = Some(source.watch_totals());
                        system_totals_request = Some(request_id);
                        send_system_totals(
                            &sink,
                            &mut system_totals_watch,
                            &mut system_totals_request,
                        )?;
                    }
                    Err(message) => {
                        send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                    }
                },
                ClientMessage::ListMonitorSources => sink.send_control(&ServerControl {
                    request_id: Some(request_id),
                    message: ServerMessage::MonitorSourcesListed {
                        sources: monitor_sources(),
                    },
                })?,
                ClientMessage::InspectProcess {
                    source,
                    pid,
                    start_time,
                } => match Source::resolve(&source) {
                    Ok(source) => match source.inspect(pid, start_time) {
                        Ok(inspection) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProcessInspected { inspection },
                        })?,
                        Err(message) => {
                            send_error(&sink, Some(request_id), ErrorCode::Internal, &message)
                        }
                    },
                    Err(message) => {
                        send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                    }
                },
                ClientMessage::QuitProcess {
                    source,
                    pid,
                    start_time,
                    force,
                } => match Source::resolve(&source) {
                    Ok(source) => match source.quit(pid, start_time, force) {
                        Ok(outcome) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProcessQuitAnswered { outcome },
                        })?,
                        Err(message) => {
                            send_error(&sink, Some(request_id), ErrorCode::Internal, &message)
                        }
                    },
                    Err(message) => {
                        send_error(&sink, Some(request_id), ErrorCode::InvalidRequest, &message)
                    }
                },
                ClientMessage::AcknowledgeProgramStatus {
                    surface_id,
                    expected_lifetime,
                } => {
                    let Some(surface) = manager.get(&surface_id) else {
                        send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        continue;
                    };
                    match surface.acknowledge_program_status(&expected_lifetime) {
                        Ok(()) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProgramStatusAcknowledged,
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::AcknowledgeChatProgramStatus { chat } => {
                    crate::chat::hub().acknowledge(&chat);
                    sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ProgramStatusAcknowledged,
                    })?;
                }
                ClientMessage::GetSurfaceMetadata {
                    surface_id,
                    expected_lifetime,
                } => {
                    let Some(surface) = manager.get(&surface_id) else {
                        let workspace = manager.snapshot()?;
                        if let Some(recorded) = workspace
                            .surfaces
                            .iter()
                            .find(|surface| surface.id == surface_id)
                        {
                            if recorded.process_lifetime_id != expected_lifetime {
                                send_surface_error(&sink, request_id, &SurfaceError::StaleLifetime);
                            } else {
                                sink.send_control(&ServerControl {
                                    request_id: Some(request_id),
                                    message: ServerMessage::SurfaceMetadata {
                                        metadata: Box::new(crate::metadata::unavailable(recorded)),
                                    },
                                })?;
                            }
                        } else {
                            send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        }
                        continue;
                    };
                    match surface.metadata(&expected_lifetime) {
                        Ok(metadata) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::SurfaceMetadata {
                                metadata: Box::new(metadata),
                            },
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::GetRuntimeMetrics => match manager.snapshot() {
                    Ok(workspace) => {
                        let live_surfaces = workspace
                            .surfaces
                            .iter()
                            .filter(|surface| {
                                matches!(
                                    surface.status,
                                    SurfaceStatus::Starting
                                        | SurfaceStatus::Running
                                        | SurfaceStatus::Ending
                                )
                            })
                            .count();
                        let attached_surfaces = workspace
                            .surfaces
                            .iter()
                            .filter(|surface| surface.attached)
                            .count();
                        sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::RuntimeMetrics {
                                metrics: RuntimeMetrics {
                                    process: compi_protocol::perf::process_metrics(),
                                    surfaces: workspace.surfaces.len().min(u32::MAX as usize)
                                        as u32,
                                    live_surfaces: live_surfaces.min(u32::MAX as usize) as u32,
                                    attached_surfaces: attached_surfaces.min(u32::MAX as usize)
                                        as u32,
                                },
                            },
                        })?;
                    }
                    Err(error) => send_actor_error(&sink, request_id, &error),
                },
                ClientMessage::ListDirectory { surface_id, path } => {
                    match directory_place(&manager, &surface_id, target.as_ref()).and_then(
                        |place| {
                            place.validate(&path)?;
                            Ok(place)
                        },
                    ) {
                        Ok(place) => match place.list(&path) {
                            Ok(entries) => sink.send_control(&ServerControl {
                                request_id: Some(request_id),
                                message: ServerMessage::DirectoryListed {
                                    entries: entries
                                        .into_iter()
                                        .map(|entry| DirectoryEntry {
                                            name: entry.name,
                                            is_directory: entry.is_directory,
                                            online_only: entry.online_only,
                                        })
                                        .collect(),
                                },
                            })?,
                            Err(error) => send_error(
                                &sink,
                                Some(request_id),
                                ErrorCode::Internal,
                                &format!("could not list directory: {error}"),
                            ),
                        },
                        Err((code, message)) => send_error(&sink, Some(request_id), code, message),
                    }
                }
                ClientMessage::SearchDirectory {
                    surface_id,
                    root,
                    query,
                } => {
                    match directory_place(&manager, &surface_id, target.as_ref()).and_then(
                        |place| {
                            place.validate(&root)?;
                            if query.is_empty()
                                || query.len() > MAX_DIRECTORY_QUERY_BYTES
                                || query.contains('\0')
                            {
                                return Err((
                                    ErrorCode::InvalidRequest,
                                    "search query must contain 1 through 256 bytes and no NUL",
                                ));
                            }
                            Ok(place)
                        },
                    ) {
                        Ok(place) => match place.search(&root, &query) {
                            Ok(entries) => sink.send_control(&ServerControl {
                                request_id: Some(request_id),
                                message: ServerMessage::DirectorySearched {
                                    entries: entries
                                        .into_iter()
                                        .map(|entry| SearchEntry {
                                            path: entry.path,
                                            is_directory: entry.is_directory,
                                        })
                                        .collect(),
                                },
                            })?,
                            Err(error) => send_error(
                                &sink,
                                Some(request_id),
                                ErrorCode::Internal,
                                &format!("could not search directory: {error}"),
                            ),
                        },
                        Err((code, message)) => send_error(&sink, Some(request_id), code, message),
                    }
                }
                ClientMessage::ProjectEnvironments => match without_target(target.as_ref()) {
                    Ok(()) => sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ProjectEnvironments {
                            environments: crate::project::environments(),
                        },
                    })?,
                    Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                },
                ClientMessage::ResolveProjectFolder { environment, path } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::project::resolve_folder(&environment, &path))
                    {
                        Ok(project) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProjectResolved { project },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::CloneProject {
                    environment,
                    url,
                    destination,
                } => {
                    match without_target(target.as_ref()).and_then(|()| {
                        crate::project::clone_repository(environment, &url, &destination)
                    }) {
                        Ok(project) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProjectResolved { project },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ProjectIcon { project } => match without_target(target.as_ref()) {
                    Ok(()) => sink.send_control(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::ProjectIconFound {
                            icon: crate::project::icon(&project),
                        },
                    })?,
                    Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                },
                ClientMessage::SearchProjectFiles { project, query } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::project::search_files(&project, &query))
                    {
                        Ok((paths, indexing)) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ProjectFilesSearched { paths, indexing },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ListContentDirectory { environment, path } => {
                    match without_target(target.as_ref())
                        .and_then(|()| content_files::list_directory(&environment, &path))
                    {
                        Ok(entries) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ContentDirectoryListed { entries },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadContentFile { environment, path } => {
                    match without_target(target.as_ref())
                        .and_then(|()| content_files::read_file(&environment, &path))
                    {
                        Ok(content) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ContentFileRead { content },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadContentRange {
                    environment,
                    path,
                    offset,
                    len,
                } => {
                    match without_target(target.as_ref())
                        .and_then(|()| content_files::read_range(&environment, &path, offset, len))
                    {
                        Ok(range) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ContentRangeRead { range },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::CheckContentFile {
                    environment,
                    path,
                    known,
                } => {
                    match without_target(target.as_ref())
                        .and_then(|()| content_files::check_file(&environment, &path, &known))
                    {
                        Ok(state) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ContentFileChecked { state },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::WriteContentFile {
                    environment,
                    path,
                    expected,
                    text,
                } => {
                    match without_target(target.as_ref()).and_then(|()| {
                        content_files::write_file(&environment, &path, expected.as_ref(), &text)
                    }) {
                        Ok(version) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ContentFileWritten { version },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadGitChanges { environment, path } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::git::read_changes(&environment, &path))
                    {
                        Ok(changes) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::GitChangesRead { changes },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadGitCommit {
                    environment,
                    path,
                    commit,
                } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::git::read_commit(&environment, &path, &commit))
                    {
                        Ok(lookup) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::GitCommitRead { lookup },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadGitFile {
                    environment,
                    repo,
                    path,
                    revision,
                } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::git::read_file(&environment, &repo, &path, &revision))
                    {
                        Ok(content) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::GitFileRead { content },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadGitBranches { environment, repo } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::git::read_branches(&environment, &repo))
                    {
                        Ok(listing) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::GitBranchesRead { listing },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::GitWrite {
                    environment,
                    repo,
                    action,
                } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::git::write(&environment, &repo, action))
                    {
                        Ok(result) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::GitWritten { result },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::ReadReview { projects } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::review::read(&projects))
                    {
                        Ok(projects) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ReviewRead { projects },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::MarkReviewed { project, commit } => {
                    match without_target(target.as_ref())
                        .and_then(|()| crate::review::mark_reviewed(&project, commit))
                    {
                        Ok(review) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ReviewRead {
                                projects: vec![review],
                            },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::Prompt { place, request } => {
                    let result = if target.is_some() {
                        Err((
                            ErrorCode::InvalidRequest,
                            "prompt settings do not accept an attachment target".to_owned(),
                        ))
                    } else {
                        crate::prompt::handle(place, *request)
                    };
                    match result {
                        Ok(response) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::Prompt {
                                response: Box::new(response),
                            },
                        })?,
                        Err((code, message)) => send_error(&sink, Some(request_id), code, &message),
                    }
                }
                ClientMessage::Mutate { mutation } => match manager.mutate(mutation) {
                    Ok(receipt) => {
                        workspace_changed |=
                            send_workspace_events(&sink, &mut workspace_events, &manager)?;
                        sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::MutationCommitted { receipt },
                        })?;
                    }
                    Err(error) => send_actor_error(&sink, request_id, &error),
                },
                ClientMessage::MutationOutcome { mutation_id } => {
                    match manager.outcome(mutation_id) {
                        Ok(receipt) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::MutationOutcome { receipt },
                        })?,
                        Err(error) => send_actor_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::Attach {
                    surface_id,
                    expected_lifetime,
                    cols,
                    rows,
                }
                | ClientMessage::AttachConsole {
                    surface_id,
                    expected_lifetime,
                    cols,
                    rows,
                } => {
                    if attached.is_some() {
                        send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::AlreadyAttached,
                            "connection is already attached to a surface",
                        );
                        continue;
                    }
                    let Some(surface) = manager.get(&surface_id) else {
                        send_unavailable_surface(&sink, request_id, &manager, &surface_id);
                        continue;
                    };
                    match surface.attach(
                        sink.clone(),
                        request_id,
                        &expected_lifetime,
                        cols,
                        rows,
                        console_attach,
                    ) {
                        Ok(()) => attached = Some(surface),
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::Detach => {
                    let Some((surface, target)) =
                        attached_target(&attached, target.as_ref(), &sink, request_id)
                    else {
                        continue;
                    };
                    match surface.detach(target, request_id) {
                        Ok(()) => attached = None,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::Input {
                    data,
                    latency_id,
                    alternate_scroll,
                } => {
                    let Some((surface, target)) =
                        attached_target(&attached, target.as_ref(), &sink, request_id)
                    else {
                        continue;
                    };
                    match surface.write_input(target, &data, latency_id, alternate_scroll) {
                        Ok(()) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::InputAccepted,
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::Resize { cols, rows } => {
                    let Some((surface, target)) =
                        attached_target(&attached, target.as_ref(), &sink, request_id)
                    else {
                        continue;
                    };
                    match surface.resize(target, cols, rows) {
                        Ok(()) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::Resized { cols, rows },
                        })?,
                        Err(error) => send_surface_error(&sink, request_id, &error),
                    }
                }
                ClientMessage::RequestSnapshot => {
                    let Some((surface, target)) =
                        attached_target(&attached, target.as_ref(), &sink, request_id)
                    else {
                        continue;
                    };
                    if let Err(error) = surface.request_snapshot(target, request_id) {
                        send_surface_error(&sink, request_id, &error);
                    }
                }
                ClientMessage::ClearScrollback => {
                    let Some((surface, target)) =
                        attached_target(&attached, target.as_ref(), &sink, request_id)
                    else {
                        continue;
                    };
                    if let Err(error) = surface.clear_scrollback(target, request_id) {
                        send_surface_error(&sink, request_id, &error);
                    }
                }
                ClientMessage::BeginImageUpload {
                    name,
                    byte_len,
                    sha256,
                } => {
                    if uploads.len() >= MAX_CONNECTION_UPLOADS {
                        send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::Busy,
                            "too many image uploads are active on this connection",
                        );
                        continue;
                    }
                    match begin_image_upload(&name, byte_len, sha256) {
                        Ok((upload_id, upload)) => {
                            uploads.insert(upload_id.clone(), upload);
                            sink.send_control(&ServerControl {
                                request_id: Some(request_id),
                                message: ServerMessage::ImageUploadStarted { upload_id },
                            })?;
                        }
                        Err(error) => send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::InvalidRequest,
                            &error.to_string(),
                        ),
                    }
                }
                ClientMessage::UploadImageChunk {
                    upload_id,
                    offset,
                    data,
                } => {
                    let result = uploads
                        .get_mut(&upload_id)
                        .ok_or_else(|| "image upload does not exist".into())
                        .and_then(|upload| append_image_upload(upload, offset, &data));
                    match result {
                        Ok(next_offset) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ImageUploadProgress {
                                upload_id,
                                next_offset,
                            },
                        })?,
                        Err(error) => {
                            uploads.remove(&upload_id);
                            send_error(
                                &sink,
                                Some(request_id),
                                ErrorCode::InvalidRequest,
                                &error.to_string(),
                            );
                        }
                    }
                }
                ClientMessage::FinishImageUpload { upload_id } => {
                    let result = uploads
                        .remove(&upload_id)
                        .ok_or_else(|| "image upload does not exist".into())
                        .and_then(finish_image_upload);
                    match result {
                        Ok(path) => sink.send_control(&ServerControl {
                            request_id: Some(request_id),
                            message: ServerMessage::ImageUploaded { path },
                        })?,
                        Err(error) => send_error(
                            &sink,
                            Some(request_id),
                            ErrorCode::InvalidRequest,
                            &error.to_string(),
                        ),
                    }
                }
                ClientMessage::ShutdownDaemon => {
                    sink.send_control_sync(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::DaemonStopping,
                    })?;
                    stopping.store(true, Ordering::Release);
                    let _ = pipe::connect(wake_pipe, Duration::from_millis(250));
                    break;
                }
                ClientMessage::GetLifecycleStatus { .. }
                | ClientMessage::ConditionalStop { .. } => unreachable!(),
                ClientMessage::Hello { .. } => unreachable!(),
            }
        }
        Ok(())
    })();

    manager.unregister_client(sink.id());
    if let Some(session) = attached {
        session.detach_connection(sink.id());
    }
    result
}

fn process_lifecycle(
    message: &ClientMessage,
    request_id: u64,
    sink: &ConnectionSink,
    manager: &SurfaceManager,
    stopping: &Arc<AtomicBool>,
    wake_pipe: &str,
) -> Result<bool> {
    let version = match message {
        ClientMessage::GetLifecycleStatus { lifecycle_version }
        | ClientMessage::ConditionalStop {
            lifecycle_version, ..
        } => *lifecycle_version,
        _ => return Ok(false),
    };
    if version != compi_protocol::LIFECYCLE_VERSION {
        send_error_sync(
            sink,
            Some(request_id),
            ErrorCode::IncompatibleProtocol,
            "unsupported lifecycle contract version",
        );
        return Ok(true);
    }
    match message {
        ClientMessage::GetLifecycleStatus { .. } => {
            sink.send_control_sync(&ServerControl {
                request_id: Some(request_id),
                message: ServerMessage::LifecycleStatus {
                    status: manager.lifecycle_status()?,
                },
            })?;
        }
        ClientMessage::ConditionalStop { consent, .. } => {
            match manager.conditional_stop(consent.clone(), stopping.clone()) {
                Ok(()) => {
                    let acknowledgement = sink.send_control_sync(&ServerControl {
                        request_id: Some(request_id),
                        message: ServerMessage::DaemonStopping,
                    });
                    // Wake the accept loop even if the consenting client vanished.
                    let _ = pipe::connect(wake_pipe, Duration::from_millis(250));
                    acknowledgement?;
                }
                Err(error) => {
                    if let Some(error) = error.downcast_ref::<crate::workspace::ActorError>() {
                        send_error_sync(sink, Some(request_id), error.code, &error.message);
                    } else {
                        send_error_sync(
                            sink,
                            Some(request_id),
                            ErrorCode::Internal,
                            &error.to_string(),
                        );
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(true)
}

/// Where a terminal's paths live: a Unix host or a WSL distribution (`None`, the default
/// one, on Windows), both with `/` paths, or for PowerShell the Windows host itself.
enum DirectoryPlace {
    Shell(Option<String>),
    #[cfg(windows)]
    WindowsHost,
}

impl DirectoryPlace {
    fn validate(&self, path: &str) -> std::result::Result<(), (ErrorCode, &'static str)> {
        match self {
            Self::Shell(_) => validate_directory_path(path),
            // `resolve_host_root` checks a Windows path itself.
            #[cfg(windows)]
            Self::WindowsHost => Ok(()),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<file_tree::DirectoryEntry>> {
        match self {
            Self::Shell(distribution) => file_tree::list_directory(path, distribution.as_deref()),
            #[cfg(windows)]
            Self::WindowsHost => file_tree::list_host_directory(path),
        }
    }

    fn search(&self, root: &str, query: &str) -> Result<Vec<file_tree::SearchEntry>> {
        match self {
            Self::Shell(distribution) => {
                file_tree::search_files(root, distribution.as_deref(), query)
            }
            #[cfg(windows)]
            Self::WindowsHost => file_tree::search_host_files(root, query),
        }
    }
}

fn directory_place(
    manager: &SurfaceManager,
    surface_id: &SurfaceId,
    target: Option<&TerminalTarget>,
) -> std::result::Result<DirectoryPlace, (ErrorCode, &'static str)> {
    if target.is_some() {
        return Err((
            ErrorCode::InvalidRequest,
            "directory operations do not accept an attachment target",
        ));
    }
    let surface = manager
        .get_info(surface_id)
        .ok_or((ErrorCode::SurfaceNotFound, "surface was not found"))?;
    #[cfg(windows)]
    {
        if surface.runs_powershell() {
            return Ok(DirectoryPlace::WindowsHost);
        }
        Ok(DirectoryPlace::Shell(
            surface.wsl_distribution().map(str::to_owned),
        ))
    }
    #[cfg(unix)]
    {
        let _ = surface;
        Ok(DirectoryPlace::Shell(None))
    }
}

fn validate_directory_path(path: &str) -> std::result::Result<(), (ErrorCode, &'static str)> {
    if !path.starts_with('/') || path.len() > MAX_DIRECTORY_PATH_BYTES || path.contains('\0') {
        return Err((
            ErrorCode::InvalidRequest,
            "directory path must be an absolute Unix path of at most 4096 bytes without NUL",
        ));
    }
    Ok(())
}

fn without_target(
    target: Option<&TerminalTarget>,
) -> std::result::Result<(), content_files::Failure> {
    match target {
        Some(_) => Err((
            ErrorCode::InvalidRequest,
            "content file operations do not accept an attachment target".to_owned(),
        )),
        None => Ok(()),
    }
}

fn read_next(
    reader: &mut pipe::PipeReader,
    connection: &File,
    stopping: &AtomicBool,
) -> Result<Option<frame::Frame>> {
    while !stopping.load(Ordering::Acquire) {
        match reader.poll(connection)? {
            Some(message) => return Ok(Some(message)),
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    Ok(None)
}

/// Forwards workspace revisions; returns whether there were any.
fn send_workspace_events(
    sink: &ConnectionSink,
    events: &mut std::sync::mpsc::Receiver<crate::workspace::WorkspaceEvent>,
    manager: &SurfaceManager,
) -> Result<bool> {
    let mut changed = false;
    loop {
        match events.try_recv() {
            Ok(crate::workspace::WorkspaceEvent::Revision(revision)) => {
                sink.send_control(&ServerControl {
                    request_id: None,
                    message: ServerMessage::WorkspaceChanged { revision },
                })?;
                changed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(changed),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let revision = manager.snapshot()?.revision;
                sink.send_control(&ServerControl {
                    request_id: None,
                    message: ServerMessage::WorkspaceChanged { revision },
                })?;
                *events = manager.subscribe();
                return Ok(true);
            }
        }
    }
}

/// Sends the program status this connection has not been sent yet. A client that is
/// behind on reading gets it in a later round.
fn send_program_status(
    sink: &ConnectionSink,
    watch: &mut ProgramStatusWatch,
    manager: &SurfaceManager,
) -> Result<()> {
    let pending = watch.pending(
        manager.program_status(),
        crate::chat::hub().program_status(),
        Instant::now(),
    );
    for pending in pending {
        let sent = sink.send_control_if_room(&ServerControl {
            request_id: None,
            message: pending.message(),
        })?;
        if !sent {
            watch.retry();
            break;
        }
        watch.delivered(&pending);
    }
    Ok(())
}

/// Sends the newest sample of the watched source if this connection has room for it; a
/// client behind on reading skips to a later one.
fn send_system_metrics(sink: &ConnectionSink, watch: &mut SystemMetricsWatch) -> Result<()> {
    let Some((generation, collected)) = watch.pending() else {
        return Ok(());
    };
    let sent = sink.send_control_if_room(&ServerControl {
        request_id: None,
        message: ServerMessage::SystemSampled {
            sample: watch.message(&collected),
        },
    })?;
    if sent {
        watch.delivered(generation, &collected);
    }
    Ok(())
}

/// Answers `request` once the watched source has described itself (at once for the host),
/// or drops the watch with an error when it cannot be sampled; then sends the totals
/// samples this connection has not had, in order, while it has room.
fn send_system_totals(
    sink: &ConnectionSink,
    watch: &mut Option<SystemTotalsWatch>,
    request: &mut Option<u64>,
) -> Result<()> {
    let Some(opened) = watch.as_mut() else {
        return Ok(());
    };
    if let Some(request_id) = *request {
        match opened.open() {
            None => return Ok(()),
            Some(Ok((host, history))) => {
                *request = None;
                sink.send_control(&ServerControl {
                    request_id: Some(request_id),
                    message: ServerMessage::SystemTotalsWatching { host, history },
                })?;
            }
            Some(Err(message)) => {
                *request = None;
                *watch = None;
                send_error(sink, Some(request_id), ErrorCode::Internal, &message);
                return Ok(());
            }
        }
    }
    for sample in opened.pending() {
        let sequence = sample.sequence;
        let sent = sink.send_control_if_room(&ServerControl {
            request_id: None,
            message: ServerMessage::SystemTotalsSampled { sample },
        })?;
        if !sent {
            break;
        }
        opened.delivered(sequence);
    }
    Ok(())
}

/// Sends the watched chat's changes, in order; a chat that ended stops the watch.
fn send_chat_events(
    sink: &ConnectionSink,
    watch: &mut Option<std::sync::mpsc::Receiver<compi_protocol::chat::ChatEvent>>,
) -> Result<()> {
    let Some(events) = watch.as_ref() else {
        return Ok(());
    };
    loop {
        match events.try_recv() {
            Ok(event) => sink.send_control(&ServerControl {
                request_id: None,
                message: ServerMessage::ChatChanged { event },
            })?,
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *watch = None;
                return Ok(());
            }
        }
    }
}

fn answer_chat(
    sink: &ConnectionSink,
    request_id: u64,
    result: std::result::Result<(), String>,
) -> Result<()> {
    match result {
        Ok(()) => sink.send_control(&ServerControl {
            request_id: Some(request_id),
            message: ServerMessage::ChatAccepted,
        })?,
        Err(message) => send_error(sink, Some(request_id), ErrorCode::InvalidRequest, &message),
    }
    Ok(())
}

fn attached_target<'a>(
    attached: &'a Option<Arc<Surface>>,
    target: Option<&'a TerminalTarget>,
    sink: &ConnectionSink,
    request_id: u64,
) -> Option<(&'a Arc<Surface>, &'a TerminalTarget)> {
    let Some(surface) = attached.as_ref() else {
        send_error(
            sink,
            Some(request_id),
            ErrorCode::NotAttached,
            "connection is not attached",
        );
        return None;
    };
    let Some(target) = target else {
        send_error(
            sink,
            Some(request_id),
            ErrorCode::InvalidRequest,
            "terminal operation requires an attachment and process-lifetime target",
        );
        return None;
    };
    Some((surface, target))
}

fn send_unavailable_surface(
    sink: &ConnectionSink,
    request_id: u64,
    manager: &SurfaceManager,
    surface_id: &SurfaceId,
) {
    if let Some(surface) = manager.get_info(surface_id) {
        let message = surface
            .error
            .unwrap_or_else(|| format!("surface is {:?}", surface.status).to_lowercase());
        send_error(
            sink,
            Some(request_id),
            ErrorCode::SurfaceUnavailable,
            &message,
        );
    } else {
        send_error(
            sink,
            Some(request_id),
            ErrorCode::SurfaceNotFound,
            "surface was not found",
        );
    }
}

fn send_surface_error(sink: &ConnectionSink, request_id: u64, error: &SurfaceError) {
    send_error(sink, Some(request_id), error.code(), &error.to_string());
}

fn send_actor_error(sink: &ConnectionSink, request_id: u64, error: &crate::workspace::ActorError) {
    let _ = sink.send_control(&ServerControl {
        request_id: Some(request_id),
        message: ServerMessage::Error {
            code: error.code,
            message: error.message.clone(),
            current_revision: error.current_revision,
        },
    });
}

fn send_error_sync(sink: &ConnectionSink, request_id: Option<u64>, code: ErrorCode, message: &str) {
    let _ = sink.send_control_sync(&ServerControl {
        request_id,
        message: ServerMessage::Error {
            code,
            message: message.into(),
            current_revision: None,
        },
    });
}

fn send_error(sink: &ConnectionSink, request_id: Option<u64>, code: ErrorCode, message: &str) {
    let _ = sink.send_control(&ServerControl {
        request_id,
        message: ServerMessage::Error {
            code,
            message: message.into(),
            current_revision: None,
        },
    });
}

#[cfg(windows)]
struct DaemonSingleton {
    handle: OwnedHandle,
}

#[cfg(windows)]
impl DaemonSingleton {
    fn acquire(name: &str) -> Result<Self> {
        let name = wide(name);
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr()))? };
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err("a Compi daemon instance is already running".into());
        }
        Ok(Self { handle })
    }
}

#[cfg(windows)]
impl Drop for DaemonSingleton {
    fn drop(&mut self) {
        let _ = unsafe { ReleaseMutex(HANDLE(self.handle.as_raw_handle())) };
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(once(0)).collect()
}

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

#[cfg(unix)]
struct DaemonSingleton {
    _file: File,
}

#[cfg(unix)]
impl DaemonSingleton {
    fn acquire(name: &str) -> Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(name)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err("unsafe daemon lock file ownership or permissions".into());
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(format!(
                "cannot acquire daemon instance lock: {}",
                std::io::Error::last_os_error()
            )
            .into());
        }
        // Do not unlink: contenders must always lock the same inode.
        Ok(Self { _file: file })
    }
}

/// A daemon launched from the GUI inherits launchd's 256 descriptor soft
/// limit, which a few dozen terminals with their pipes and connections use up.
#[cfg(target_os = "macos")]
fn raise_open_file_limit() {
    // <sys/syslimits.h> OPEN_MAX: macOS refuses an unlimited soft limit, and
    // this is ample for the daemon yet ordinary for the shells it spawns.
    const OPEN_MAX: libc::rlim_t = 10240;
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        eprintln!(
            "compi-daemon: could not read the open file limit: {}",
            io::Error::last_os_error()
        );
        return;
    }
    let wanted = limit.rlim_max.min(OPEN_MAX);
    if limit.rlim_cur >= wanted {
        return;
    }
    limit.rlim_cur = wanted;
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        eprintln!(
            "compi-daemon: could not raise the open file limit: {}",
            io::Error::last_os_error()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_uploads_evict_oldest_managed_images_only_when_needed() {
        let root = std::env::temp_dir().join(format!("compi-upload-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let old = root.join(format!("{}.png", "a".repeat(64)));
        let new = root.join(format!("{}.jpeg", "b".repeat(64)));
        let other = root.join("keep.png");
        let part = root.join(".upload-a-b.part");
        for path in [&old, &new, &other, &part] {
            std::fs::write(path, b"1234").unwrap();
        }
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        ensure_upload_capacity(&root, 4, 4, 16).unwrap();
        assert!(old.exists());
        ensure_upload_capacity(&root, 4, 3, 16).unwrap();
        assert!(!old.exists() && new.exists());
        ensure_upload_capacity(&root, 9, 3, 16).unwrap();
        assert!(!new.exists());
        assert!(ensure_upload_capacity(&root, 13, 3, 16).is_err());
        assert!(other.exists() && part.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_disconnects_a_client_even_if_its_request_cannot_finish() {
        let (mut client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let file = File::from(std::os::fd::OwnedFd::from(server));
        let sink = ConnectionSink::new(1, Arc::new(file)).unwrap();
        let connections = Connections::default();
        connections.active.lock().unwrap().insert(1, sink.clone());
        connections.shutdown(Duration::ZERO);
        assert!(!sink.is_alive());
        client.set_nonblocking(true).unwrap();
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn accept_failures_are_retried_until_a_deliberate_stop() {
        let stopping = AtomicBool::new(false);
        let mut attempts = 0;
        let mut served = Vec::new();
        accept_connections(
            &stopping,
            || {
                attempts += 1;
                match attempts {
                    1 | 2 | 4 => Err("too many open files".into()),
                    attempt => Ok(attempt),
                }
            },
            |connection| {
                served.push(connection);
                if connection == 5 {
                    stopping.store(true, Ordering::Release);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(served, [3, 5]);
        assert_eq!(attempts, 5);
    }
}
