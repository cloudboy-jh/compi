//! Monitor's watching connections, per source: one for a source's totals while a
//! Monitor pane showing it is drawn, one for its processes while a drawn pane shows them
//! (and one window-wide icon fetcher). Each runs on its own thread and connection,
//! reconnects after failures, stays released while an update holds the window's
//! connections, and stops (closing its connection) [`LINGER`] after it stopped being
//! wanted, so flicking between tabs or pages does not reconnect. Chat panes watch their
//! chats the same way, through [`WatchSlot`], [`run`] and [`poll`].
use super::*;
use compi_protocol::system_metrics::{
    HostInfo, Process, ProcessTable, SystemSample, TOTALS_INTERVAL_MS, TotalsSample,
};

/// Without a sample for three sampling intervals, the values shown are stale.
const STALE_AFTER: Duration = Duration::from_millis(3 * TOTALS_INTERVAL_MS);
/// A watcher outlives its last reason to run by this much.
pub(in crate::gui::workspace) const LINGER: Duration = Duration::from_secs(2);
/// How long a watching connection that hears nothing waits before it looks again for
/// being stopped or paused; events wake it as they arrive.
const WATCH_CHECK: Duration = Duration::from_millis(200);
/// Wait before reconnecting after the connection failed or was released.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// What the processes watcher reports.
pub(in crate::gui) enum ProcessesEvent {
    /// Watching; no sample yet.
    Connecting,
    Sampled(ProcessesSample),
    /// No sample for [`STALE_AFTER`].
    Stale,
    /// The connection failed or ended; the watcher retries.
    Failed(String),
}

pub(in crate::gui) struct ProcessesSample {
    pub(super) processes: Vec<Process>,
    pub(super) logical_cpus: u32,
    pub(super) apps_known: bool,
}

/// What the totals watcher reports.
pub(in crate::gui) enum TotalsEvent {
    /// Watching: the host and the history the daemon kept, oldest first.
    Watching {
        host: HostInfo,
        history: Vec<TotalsSample>,
    },
    /// Boxed: a sample is several times the size of the other events.
    Sampled(Box<TotalsSample>),
    /// No sample for [`STALE_AFTER`].
    Stale,
    /// The connection failed or ended; the watcher retries.
    Failed(String),
}

/// The running watcher; dropping it stops the thread, which closes the connection.
struct Watcher {
    generation: u64,
    _stop: mpsc::Sender<()>,
}

/// One kind of watcher: running while wanted, and [`LINGER`] after.
#[derive(Default)]
pub(in crate::gui::workspace) struct WatchSlot {
    watcher: Option<Watcher>,
    generation: u64,
    /// When it stopped being wanted.
    unwanted_since: Option<Instant>,
}

/// What [`WatchSlot::want`] did.
pub(in crate::gui::workspace) enum SlotChange {
    Unchanged,
    /// A new watcher should start with this generation and stop signal.
    Start(u64, mpsc::Receiver<()>),
    /// It stopped being wanted: check [`WatchSlot::expire`] after [`LINGER`].
    Linger,
}

impl WatchSlot {
    /// Whether events of `generation` come from the running watcher.
    pub(in crate::gui::workspace) fn is_current(&self, generation: u64) -> bool {
        self.watcher
            .as_ref()
            .is_some_and(|watcher| watcher.generation == generation)
    }

    pub(in crate::gui::workspace) fn is_running(&self) -> bool {
        self.watcher.is_some()
    }

    pub(in crate::gui::workspace) fn want(&mut self, wanted: bool) -> SlotChange {
        if wanted {
            self.unwanted_since = None;
            if self.watcher.is_some() {
                return SlotChange::Unchanged;
            }
            self.generation += 1;
            let (stop, stopped) = mpsc::channel();
            self.watcher = Some(Watcher {
                generation: self.generation,
                _stop: stop,
            });
            SlotChange::Start(self.generation, stopped)
        } else if self.watcher.is_some() && self.unwanted_since.is_none() {
            self.unwanted_since = Some(Instant::now());
            SlotChange::Linger
        } else {
            SlotChange::Unchanged
        }
    }

    /// Stops the watcher once unwanted for [`LINGER`]; whether it stopped.
    pub(in crate::gui::workspace) fn expire(&mut self) -> bool {
        if self
            .unwanted_since
            .is_some_and(|since| since.elapsed() >= LINGER)
        {
            self.unwanted_since = None;
            self.watcher = None;
            true
        } else {
            false
        }
    }
}

/// What a watching connection needs from its window.
#[derive(Clone)]
pub(in crate::gui::workspace) struct WatchLink {
    pub(in crate::gui::workspace) target: ConnectionTarget,
    pub(in crate::gui::workspace) sender: UiEventSender,
    pub(in crate::gui::workspace) quiesced: Arc<AtomicBool>,
    pub(in crate::gui::workspace) connection_guard: Arc<Mutex<()>>,
}

/// What every Monitor watcher needs: its window's link, and the source it watches.
#[derive(Clone)]
pub(super) struct WatchContext {
    pub(super) link: WatchLink,
    pub(super) source: MonitorSource,
}

pub(in crate::gui::workspace) enum WatchEnd {
    /// The window closed or stopped the watcher.
    Stopped,
    Failed(String),
}

/// The watcher has been dropped (or the window is gone).
fn stopped(stop: &mpsc::Receiver<()>) -> bool {
    matches!(stop.try_recv(), Err(mpsc::TryRecvError::Disconnected))
}

const PAUSED_FOR_UPDATE: &str = "Paused while Compi updates";

/// Keeps a watching connection up until stopped: connects, lets `follow` run it, and
/// reports a failure through `failed` before reconnecting.
pub(in crate::gui::workspace) fn run(
    context: &WatchLink,
    stop: &mpsc::Receiver<()>,
    failed: impl Fn(String) -> bool,
    mut follow: impl FnMut(&mut DaemonClient) -> WatchEnd,
) {
    loop {
        if stopped(stop) {
            return;
        }
        let client = {
            let Ok(_guard) = context.connection_guard.lock() else {
                return;
            };
            if context.quiesced.load(Ordering::Acquire) {
                Err(PAUSED_FOR_UPDATE.to_owned())
            } else {
                context
                    .target
                    .connect()
                    .map_err(|error| format!("Could not connect to the Compi daemon: {error}"))
            }
        };
        let end = match client {
            Ok(mut client) => follow(&mut client),
            Err(error) => WatchEnd::Failed(error),
        };
        let WatchEnd::Failed(error) = end else {
            return;
        };
        if !failed(error) {
            return;
        }
        // The stop signal ends the wait at once; it never carries a value.
        if matches!(
            stop.recv_timeout(RECONNECT_DELAY),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            return;
        }
    }
}

/// Reads events as they arrive until stopped, the update pause, an error, or `event`
/// says the window is gone; reports [`STALE_AFTER`] without a sample through `stale`
/// once.
pub(in crate::gui::workspace) fn poll(
    client: &mut DaemonClient,
    context: &WatchLink,
    stop: &mpsc::Receiver<()>,
    stale: impl Fn() -> bool,
    mut sampled: impl FnMut(ServerMessage) -> Option<bool>,
) -> WatchEnd {
    let mut last_sample = Instant::now();
    let mut reported_stale = false;
    loop {
        if stopped(stop) {
            return WatchEnd::Stopped;
        }
        if context.quiesced.load(Ordering::Acquire) {
            return WatchEnd::Failed(PAUSED_FOR_UPDATE.into());
        }
        match client.wait_event(WATCH_CHECK) {
            Ok(Some(ServerEvent::Control { message, .. })) => match sampled(message) {
                Some(true) => {
                    last_sample = Instant::now();
                    reported_stale = false;
                }
                Some(false) => return WatchEnd::Stopped,
                // Not a sample: replies and workspace revisions.
                None => {}
            },
            Ok(Some(_)) => {}
            Ok(None) => {
                if !reported_stale && last_sample.elapsed() >= STALE_AFTER {
                    reported_stale = true;
                    if !stale() {
                        return WatchEnd::Stopped;
                    }
                }
            }
            Err(error) => {
                return WatchEnd::Failed(format!("Lost the connection to the daemon: {error}"));
            }
        }
    }
}

/// Starts the processes watcher. Samples go through a [`ProcessTable`] per connection,
/// since the daemon sends each process's details once per connection.
pub(super) fn watch_processes(context: WatchContext, generation: u64, stop: mpsc::Receiver<()>) {
    thread::spawn(move || {
        let send = |event| {
            context
                .link
                .sender
                .send(UiEvent::Monitor(MonitorEvent::Processes {
                    source: context.source.clone(),
                    generation,
                    event,
                }))
        };
        run(
            &context.link,
            &stop,
            |error| send(ProcessesEvent::Failed(error)),
            |client| {
                if let Err(error) = client.watch_system_metrics(context.source.clone()) {
                    return WatchEnd::Failed(format!("The daemon can't list processes: {error}"));
                }
                if !send(ProcessesEvent::Connecting) {
                    return WatchEnd::Stopped;
                }
                let mut table = ProcessTable::default();
                poll(
                    client,
                    &context.link,
                    &stop,
                    || send(ProcessesEvent::Stale),
                    |message| {
                        let ServerMessage::SystemSampled { sample } = message else {
                            return None;
                        };
                        let SystemSample {
                            logical_cpus,
                            apps_known,
                            processes,
                            ..
                        } = sample;
                        Some(send(ProcessesEvent::Sampled(ProcessesSample {
                            processes: table.apply(processes),
                            logical_cpus,
                            apps_known,
                        })))
                    },
                )
            },
        );
    });
}

/// Starts the totals watcher; each connection begins with the history the daemon kept.
pub(super) fn watch_totals(context: WatchContext, generation: u64, stop: mpsc::Receiver<()>) {
    thread::spawn(move || {
        let send = |event: TotalsEvent| {
            context
                .link
                .sender
                .send(UiEvent::Monitor(MonitorEvent::Totals {
                    source: context.source.clone(),
                    generation,
                    event: Box::new(event),
                }))
        };
        run(
            &context.link,
            &stop,
            |error| send(TotalsEvent::Failed(error)),
            |client| {
                let (host, history) = match client.watch_system_totals(context.source.clone()) {
                    Ok(watching) => watching,
                    Err(error) => {
                        return WatchEnd::Failed(format!(
                            "The daemon can't report the host's usage: {error}"
                        ));
                    }
                };
                if !send(TotalsEvent::Watching { host, history }) {
                    return WatchEnd::Stopped;
                }
                poll(
                    client,
                    &context.link,
                    &stop,
                    || send(TotalsEvent::Stale),
                    |message| {
                        let ServerMessage::SystemTotalsSampled { sample } = message else {
                            return None;
                        };
                        Some(send(TotalsEvent::Sampled(Box::new(sample))))
                    },
                )
            },
        );
    });
}

/// Starts the icon fetcher: it answers the app ids `requests` brings, one at a time, on
/// a connection of its own. An icon the daemon would not give is reported as none.
/// Icons are of the daemon host's apps (`GetAppIcon` names no source), so its context
/// names the host.
pub(super) fn watch_icons(
    context: WatchContext,
    generation: u64,
    stop: mpsc::Receiver<()>,
    requests: mpsc::Receiver<String>,
) {
    thread::spawn(move || {
        let send = |event: IconsEvent| {
            context
                .link
                .sender
                .send(UiEvent::Monitor(MonitorEvent::Icons { generation, event }))
        };
        run(
            &context.link,
            &stop,
            // Icons are not worth a message; the fetcher just reconnects.
            |_| true,
            |client| {
                if !send(IconsEvent::Connected) {
                    return WatchEnd::Stopped;
                }
                loop {
                    if stopped(&stop) {
                        return WatchEnd::Stopped;
                    }
                    if context.link.quiesced.load(Ordering::Acquire) {
                        return WatchEnd::Failed(PAUSED_FOR_UPDATE.into());
                    }
                    match requests.recv_timeout(WATCH_CHECK) {
                        Ok(id) => {
                            let answer = client.app_icon(&id);
                            let image = answer
                                .as_ref()
                                .ok()
                                .and_then(|png| png.as_deref())
                                .and_then(icons::decode_icon);
                            if !send(IconsEvent::Fetched { id, image }) {
                                return WatchEnd::Stopped;
                            }
                            // A refusal leaves the connection usable; a lost one does not.
                            if let Err(error) = answer
                                && client.poll_event().is_err()
                            {
                                return WatchEnd::Failed(error.to_string());
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Err(error) = client.poll_event() {
                                return WatchEnd::Failed(error.to_string());
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return WatchEnd::Stopped,
                    }
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::{CONTROL_FRAME, ServerControl, encode_server, frame};
    use std::fs::File;

    /// A client and the daemon's end of its connection.
    #[cfg(windows)]
    fn connection() -> (DaemonClient, File) {
        use compi_protocol::{identity::PipeSecurity, pipe};
        let security = PipeSecurity::for_current_user().unwrap();
        let name = format!(r"\\.\pipe\compi-watch-{}", std::process::id());
        let server = pipe::create_server(&name, &security, true).unwrap();
        let accepting = thread::spawn(move || {
            pipe::accept(&server).unwrap();
            server
        });
        let client = pipe::connect(&name, Duration::from_secs(2)).unwrap();
        (
            DaemonClient::from_parts(client, 1),
            accepting.join().unwrap(),
        )
    }

    #[cfg(unix)]
    fn connection() -> (DaemonClient, File) {
        use std::os::fd::OwnedFd;
        let (client, daemon) = std::os::unix::net::UnixStream::pair().unwrap();
        (
            DaemonClient::from_parts(File::from(OwnedFd::from(client)), 1),
            File::from(OwnedFd::from(daemon)),
        )
    }

    /// How much CPU `thread` has used.
    #[cfg(windows)]
    fn cpu_time<T>(thread: &thread::JoinHandle<T>) -> Duration {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{FILETIME, HANDLE};
        use windows::Win32::System::Threading::GetThreadTimes;
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        unsafe {
            GetThreadTimes(
                HANDLE(thread.as_raw_handle()),
                created,
                exited,
                kernel,
                user,
            )
        }
        .unwrap();
        let ticks = |time: &FILETIME| {
            (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
        };
        Duration::from_nanos((ticks(&times[2]) + ticks(&times[3])) * 100)
    }

    #[test]
    fn an_event_wakes_the_watcher_at_once_and_a_quiet_watcher_sleeps() {
        let (mut client, mut daemon) = connection();
        let (sender, _events) = async_channel::unbounded();
        let link = WatchLink {
            target: ConnectionTarget::Local { instance: None },
            sender: UiEventSender(sender),
            quiesced: Arc::default(),
            connection_guard: Arc::default(),
        };
        let (stop_tx, stop) = mpsc::channel::<()>();
        let (seen_tx, seen) = mpsc::channel();
        let watcher = thread::spawn(move || {
            poll(
                &mut client,
                &link,
                &stop,
                || true,
                |message| {
                    seen_tx.send((message, Instant::now())).ok();
                    Some(true)
                },
            )
        });
        // Quiet for two waits: it waits on the connection, without spending CPU.
        thread::sleep(2 * WATCH_CHECK);
        #[cfg(windows)]
        assert!(cpu_time(&watcher) < WATCH_CHECK / 2);
        // Early in its third wait an event wakes it: it never waits that wait out.
        thread::sleep(WATCH_CHECK / 20);
        let payload = encode_server(&ServerControl {
            request_id: None,
            message: ServerMessage::Hello {
                protocol_version: 1,
            },
        })
        .unwrap();
        let written = Instant::now();
        frame::write(&mut daemon, CONTROL_FRAME, &payload).unwrap();
        let (message, at) = seen.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(message, ServerMessage::Hello { .. }));
        assert!(
            at.duration_since(written) < WATCH_CHECK / 2,
            "{:?}",
            at.duration_since(written)
        );
        // Stopped, it ends within one wait.
        drop(stop_tx);
        let stopped = Instant::now();
        assert!(matches!(watcher.join().unwrap(), WatchEnd::Stopped));
        assert!(stopped.elapsed() < Duration::from_secs(5));
    }
}
