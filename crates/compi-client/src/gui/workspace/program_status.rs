//! Program status of every terminal (OSC 7501) and every chat (reported by the daemon
//! that runs it). One watching connection per window follows all of them, attached or
//! not, so background tabs show what needs the user.
use super::*;
use crate::gui::controls::IconName;
use crate::program_status::{self as status, Headline};
use compi_protocol::PaneContent;
use compi_protocol::program_status::{
    ChatProgramStatus, ProgramState, ProgramStatusRecord, SurfaceProgramStatus,
};
use std::sync::mpsc;

/// How often the watching connection looks for status and acknowledgements.
const WATCH_POLL: Duration = Duration::from_millis(50);
/// Wait before reconnecting after the daemon connection failed or was released.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Results the user has seen, for the watching connection to acknowledge.
enum Acknowledgement {
    Surface(SurfaceId, compi_protocol::ProcessLifetimeId),
    Chat(String),
}

pub(in crate::gui) struct ProgramStatusUi {
    statuses: HashMap<SurfaceId, SurfaceProgramStatus>,
    chats: HashMap<String, ChatProgramStatus>,
    /// When this window saw each terminal's and chat's status last change, in
    /// milliseconds since the epoch; a status that was already there when the watch
    /// began has none.
    surface_changes: HashMap<SurfaceId, u64>,
    chat_changes: HashMap<String, u64>,
    acknowledgements: mpsc::Sender<Acknowledgement>,
}

impl ProgramStatusUi {
    /// Starts the window's watching connection. It stops when the window closes, and
    /// stays released while an update holds `quiesced`.
    pub(in crate::gui) fn start(
        target: ConnectionTarget,
        sender: UiEventSender,
        quiesced: Arc<AtomicBool>,
        connection_guard: Arc<Mutex<()>>,
    ) -> Self {
        let (acknowledgements, requests) = mpsc::channel();
        thread::spawn(move || watch(target, sender, requests, quiesced, connection_guard));
        Self {
            statuses: HashMap::new(),
            chats: HashMap::new(),
            surface_changes: HashMap::new(),
            chat_changes: HashMap::new(),
            acknowledgements,
        }
    }

    pub(in crate::gui) fn replace_all(
        &mut self,
        statuses: Vec<SurfaceProgramStatus>,
        chats: Vec<ChatProgramStatus>,
    ) {
        self.statuses = statuses
            .into_iter()
            .map(|status| (status.surface_id.clone(), status))
            .collect();
        self.chats = chats
            .into_iter()
            .map(|status| (status.chat_id.clone(), status))
            .collect();
    }

    pub(in crate::gui) fn update(&mut self, status: SurfaceProgramStatus) {
        let before = self.statuses.get(&status.surface_id);
        if before.map_or(&[][..], |before| &before.records) != status.records.as_slice() {
            self.surface_changes
                .insert(status.surface_id.clone(), crate::chat::now_ms());
        }
        if status.records.is_empty() {
            self.statuses.remove(&status.surface_id);
        } else {
            self.statuses.insert(status.surface_id.clone(), status);
        }
    }

    pub(in crate::gui) fn update_chat(&mut self, status: ChatProgramStatus) {
        if self.chat_records(&status.chat_id) != status.records.as_slice() {
            self.chat_changes
                .insert(status.chat_id.clone(), crate::chat::now_ms());
        }
        if status.records.is_empty() {
            self.chats.remove(&status.chat_id);
        } else {
            self.chats.insert(status.chat_id.clone(), status);
        }
    }

    /// What `surface_id` last reported, of whichever process.
    pub(in crate::gui) fn status(&self, surface_id: &SurfaceId) -> Option<&SurfaceProgramStatus> {
        self.statuses.get(surface_id)
    }

    /// What chat `chat` last reported.
    pub(in crate::gui) fn chat_records(&self, chat: &str) -> &[ProgramStatusRecord] {
        self.chats
            .get(chat)
            .map_or(&[][..], |status| &status.records)
    }

    /// When this window saw `surface_id`'s status change last.
    pub(in crate::gui) fn surface_changed_ms(&self, surface_id: &SurfaceId) -> Option<u64> {
        self.surface_changes.get(surface_id).copied()
    }

    /// When this window saw chat `chat`'s status change last.
    pub(in crate::gui) fn chat_changed_ms(&self, chat: &str) -> Option<u64> {
        self.chat_changes.get(chat).copied()
    }
}

#[derive(PartialEq, Eq)]
enum WatchEnd {
    WindowClosed,
    Reconnect,
}

fn watch(
    target: ConnectionTarget,
    sender: UiEventSender,
    requests: mpsc::Receiver<Acknowledgement>,
    quiesced: Arc<AtomicBool>,
    connection_guard: Arc<Mutex<()>>,
) {
    let mut showing = false;
    loop {
        let client = {
            let Ok(_guard) = connection_guard.lock() else {
                return;
            };
            if quiesced.load(Ordering::Acquire) {
                None
            } else {
                target.connect().ok()
            }
        };
        if let Some(mut client) = client
            && follow(&mut client, &sender, &requests, &quiesced, &mut showing)
                == WatchEnd::WindowClosed
        {
            return;
        }
        // What a lost connection reported is no longer known.
        if std::mem::take(&mut showing)
            && !sender.send(UiEvent::ProgramStatusWatched {
                surfaces: Vec::new(),
                chats: Vec::new(),
            })
        {
            return;
        }
        thread::sleep(RECONNECT_DELAY);
        if matches!(requests.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
            return;
        }
    }
}

fn follow(
    client: &mut DaemonClient,
    sender: &UiEventSender,
    requests: &mpsc::Receiver<Acknowledgement>,
    quiesced: &AtomicBool,
    showing: &mut bool,
) -> WatchEnd {
    if client.watch_program_status().is_err() {
        return WatchEnd::Reconnect;
    }
    let surfaces = client.program_status().values().cloned().collect();
    let chats = client.chat_program_status().values().cloned().collect();
    if !sender.send(UiEvent::ProgramStatusWatched { surfaces, chats }) {
        return WatchEnd::WindowClosed;
    }
    *showing = true;
    loop {
        if quiesced.load(Ordering::Acquire) {
            return WatchEnd::Reconnect;
        }
        loop {
            match requests.try_recv() {
                Ok(acknowledgement) => {
                    let request = match acknowledgement {
                        Acknowledgement::Surface(surface_id, expected_lifetime) => {
                            ClientMessage::AcknowledgeProgramStatus {
                                surface_id,
                                expected_lifetime,
                            }
                        }
                        Acknowledgement::Chat(chat) => {
                            ClientMessage::AcknowledgeChatProgramStatus { chat }
                        }
                    };
                    if client.send(request).is_err() {
                        return WatchEnd::Reconnect;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return WatchEnd::WindowClosed,
            }
        }
        match client.poll_event() {
            Ok(Some(ServerEvent::Control { message, .. })) => {
                let event = match message {
                    ServerMessage::ProgramStatusChanged { status } => {
                        UiEvent::ProgramStatusChanged(status)
                    }
                    ServerMessage::ChatProgramStatusChanged { status } => {
                        UiEvent::ChatProgramStatusChanged(status)
                    }
                    // Acknowledgement replies and workspace revisions.
                    _ => continue,
                };
                if !sender.send(event) {
                    return WatchEnd::WindowClosed;
                }
            }
            // Screen frames and the like.
            Ok(Some(_)) => {}
            Ok(None) => thread::sleep(WATCH_POLL),
            Err(_) => return WatchEnd::Reconnect,
        }
    }
}

/// What a pane reports: its terminal's current process, then the chat it holds (a chat
/// pane, or a terminal's chat view, shown or not). Kept apart so neither's records name
/// the other's as their parent.
#[derive(Clone, Copy)]
struct PaneRecords<'a> {
    surface: &'a [ProgramStatusRecord],
    chat: &'a [ProgramStatusRecord],
}

impl PaneRecords<'_> {
    fn is_empty(self) -> bool {
        self.surface.is_empty() && self.chat.is_empty()
    }

    fn headline(self) -> Option<Headline> {
        status::combine(
            status::headline(self.surface)
                .into_iter()
                .chain(status::headline(self.chat)),
        )
    }

    fn lines(self) -> Vec<String> {
        let mut lines = status::record_lines(self.surface);
        lines.extend(status::record_lines(self.chat));
        lines
    }
}

/// Every terminal and content leaf of `node`, in reading order.
fn leaf_nodes<'a>(node: &'a LayoutNode, output: &mut Vec<&'a LayoutNode>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            leaf_nodes(first, output);
            leaf_nodes(second, output);
        }
        leaf => output.push(leaf),
    }
}

/// The workspace, tab and pane holding chat `chat`, shown or not.
pub(super) fn chat_place(
    workspace: &WorkspaceSnapshot,
    chat: &str,
) -> Option<(SessionId, TabId, PaneId)> {
    for session in &workspace.sessions {
        for tab in &session.tabs {
            let mut leaves = Vec::new();
            leaf_nodes(&tab.layout, &mut leaves);
            if let Some(pane_id) = leaves.into_iter().find_map(|leaf| {
                leaf.content()
                    .and_then(PaneContent::chat)
                    .filter(|content| content.id == chat)
                    .and(leaf.leaf_pane())
            }) {
                return Some((session.id.clone(), tab.id.clone(), pane_id.clone()));
            }
        }
    }
    None
}

impl CompiApp {
    /// The surface's records, when they belong to its current process.
    fn program_records(&self, surface_id: &SurfaceId) -> &[ProgramStatusRecord] {
        let Some(reported) = self.program_status.statuses.get(surface_id) else {
            return &[];
        };
        let current = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(surface_id))
            .is_some_and(|surface| surface.process_lifetime_id == reported.process_lifetime_id);
        if current { &reported.records } else { &[] }
    }

    fn leaf_records<'a>(&'a self, leaf: &LayoutNode) -> PaneRecords<'a> {
        let surface = match leaf {
            LayoutNode::Pane { surface_id, .. } => self.program_records(surface_id),
            _ => &[],
        };
        let chat = leaf
            .content()
            .and_then(PaneContent::chat)
            .map_or(&[][..], |chat| self.program_status.chat_records(&chat.id));
        PaneRecords { surface, chat }
    }

    fn pane_records(&self, pane_id: &PaneId) -> PaneRecords<'_> {
        let leaf = self
            .workspace
            .as_ref()
            .and_then(|workspace| content::find_leaf(workspace, pane_id));
        match leaf {
            Some(leaf) => self.leaf_records(leaf),
            None => PaneRecords {
                surface: &[],
                chat: &[],
            },
        }
    }

    /// What the program in pane `pane_id` most needs the user for, or is doing.
    pub(super) fn pane_program_state(&self, pane_id: &PaneId) -> Option<ProgramState> {
        self.pane_records(pane_id)
            .headline()
            .map(|headline| headline.state)
    }

    /// The state the tab's panes most need the user for.
    pub(super) fn tab_program_headline(&self, tab: &WorkspaceTab) -> Option<Headline> {
        let mut leaves = Vec::new();
        leaf_nodes(&tab.layout, &mut leaves);
        status::combine(
            leaves
                .into_iter()
                .filter_map(|leaf| self.leaf_records(leaf).headline()),
        )
    }

    /// When this window last saw the program status of any of the tab's panes change.
    pub(super) fn tab_status_changed_ms(&self, tab: &WorkspaceTab) -> Option<u64> {
        let mut leaves = Vec::new();
        leaf_nodes(&tab.layout, &mut leaves);
        leaves
            .into_iter()
            .flat_map(|leaf| {
                let surface = match leaf {
                    LayoutNode::Pane { surface_id, .. } => {
                        self.program_status.surface_changed_ms(surface_id)
                    }
                    _ => None,
                };
                let chat = leaf
                    .content()
                    .and_then(PaneContent::chat)
                    .and_then(|chat| self.program_status.chat_changed_ms(&chat.id));
                [surface, chat]
            })
            .flatten()
            .max()
    }

    /// Hover text for the tab's program status. A tab of one pane has its name as the
    /// tooltip title, so only its records; otherwise every reporting pane by name, then
    /// its records, so a program cannot pose as one in another pane.
    pub(super) fn tab_program_detail(&self, tab: &WorkspaceTab) -> String {
        let mut leaves = Vec::new();
        leaf_nodes(&tab.layout, &mut leaves);
        if let [leaf] = leaves.as_slice() {
            return self.leaf_records(leaf).lines().join("\n");
        }
        let titles = self.tab_panes(tab);
        let mut lines = Vec::new();
        for leaf in leaves {
            let records = self.leaf_records(leaf);
            if records.is_empty() {
                continue;
            }
            let title = titles
                .iter()
                .find(|pane| Some(&pane.pane_id) == leaf.leaf_pane())
                .map_or("Pane", |pane| pane.title.as_str());
            lines.push(status::display_text(title));
            lines.extend(records.lines().into_iter().map(|line| format!("  {line}")));
        }
        lines.join("\n")
    }

    pub(super) fn program_state_color(&self, state: ProgramState) -> u32 {
        let colors = self.colors();
        match state {
            ProgramState::Idle => colors.muted,
            ProgramState::Working => colors.accent,
            ProgramState::Done => colors.added,
            ProgramState::Blocked => colors.modified,
            ProgramState::Error => colors.error,
        }
    }

    /// The glyph for `state`, in its color.
    fn program_state_glyph(&self, state: ProgramState) -> gpui_component::Icon {
        let icon = match state {
            ProgramState::Idle => IconName::Circle,
            ProgramState::Working => IconName::LoaderCircle,
            ProgramState::Done => IconName::CircleCheck,
            ProgramState::Blocked => IconName::CircleAlert,
            ProgramState::Error => IconName::CircleX,
        };
        controls::glyph(icon, color(self.program_state_color(state)))
    }

    /// The pane's status glyph, when it reports one: a pane row in the tab menu.
    pub(super) fn program_glyph(&self, pane_id: &PaneId) -> Option<gpui_component::Icon> {
        let headline = self.pane_records(pane_id).headline()?;
        Some(self.program_state_glyph(headline.state))
    }

    /// A static glyph for the state, with its progress when `show_progress` (narrow tab
    /// chips leave it to the tooltip). Static, so status never makes the window repaint
    /// on its own.
    pub(super) fn program_status_glyph(&self, headline: Headline, show_progress: bool) -> Div {
        let colors = *self.colors();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .child(self.program_state_glyph(headline.state))
            .when_some(
                headline.progress.filter(|_| show_progress),
                |status, progress| {
                    status.child(
                        div()
                            .text_size(px(UI_MICRO_TEXT_SIZE))
                            .text_color(color(modal_text_color(colors.muted, &colors)))
                            .child(format!("{progress}%")),
                    )
                },
            )
    }

    /// `program_status_glyph` with the tooltip `title` and `detail`; the records in
    /// `detail` say the state, so the title does not repeat it.
    pub(super) fn render_program_status(
        &self,
        id: impl Into<gpui::ElementId>,
        headline: Headline,
        show_progress: bool,
        title: String,
        detail: String,
    ) -> AnyElement {
        self.program_status_glyph(headline, show_progress)
            .id(id)
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(
                title,
                (!detail.is_empty()).then(|| detail.into()),
                None,
            ))
            .into_any_element()
    }

    /// Hover for a tab chip: its full `title`, and with `show_status` the records of
    /// its panes (the chip's glyph shows the state they most need the user for).
    pub(super) fn tab_tooltip(
        &self,
        tab: &WorkspaceTab,
        title: &str,
        show_status: bool,
    ) -> (String, Option<SharedString>) {
        let title = status::display_text(title);
        if !show_status {
            return (title, None);
        }
        let detail = self.tab_program_detail(tab);
        (title, (!detail.is_empty()).then(|| detail.into()))
    }

    /// The tiled pane's status indicator for terminal panes (dropped on chat panes,
    /// which surface their own live working state in the thread and header).
    pub(super) fn render_pane_program_status(
        &self,
        index: usize,
        pane_id: &PaneId,
    ) -> Option<AnyElement> {
        if self
            .workspace
            .as_ref()
            .and_then(|workspace| content::find_pane_content(workspace, pane_id))
            .is_some_and(|shown| matches!(shown, PaneContent::Chat(_)))
        {
            return None;
        }
        let records = self.pane_records(pane_id);
        let headline = records.headline()?;
        let (title, _) = self.floating_caption(pane_id);
        let state_rgb = self.program_state_color(headline.state);
        let tint = color(state_rgb);
        let rows: Vec<controls::TooltipRow> = records
            .lines()
            .into_iter()
            .map(|line| {
                controls::TooltipRow::new(Some(controls::TooltipIcon::Dot(state_rgb)), line)
            })
            .collect();
        let card = controls::TooltipCard {
            leading: Some(controls::TooltipIcon::Glyph(IconName::SquareTerminal)),
            title: status::display_text(&title).into(),
            badge: Some((status::state_label(headline.state).into(), state_rgb)),
            rows,
        };
        Some(
            div()
                .id(("pane-program-status", index))
                .absolute()
                .top(px(6.0))
                .right(px(10.0))
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .child(controls::status_indicator(headline.state, tint))
                .tooltip_show_delay(controls::tooltip_delay())
                .tooltip(controls::tooltip_card_cursor(card))
                .into_any_element(),
        )
    }

    /// The floating pane's status for its title strip.
    pub(super) fn render_floating_program_status(
        &self,
        index: usize,
        pane_id: &PaneId,
        title: &str,
    ) -> Option<AnyElement> {
        let records = self.pane_records(pane_id);
        let headline = records.headline()?;
        Some(self.render_program_status(
            ("floating-program-status", index),
            headline,
            true,
            status::display_text(title),
            records.lines().join("\n"),
        ))
    }

    /// A keypress in a pane means the user has seen its finished results. They are
    /// removed here at once, so typing sends one acknowledgement, not one per key.
    pub(in crate::gui) fn acknowledge_program_results(
        &mut self,
        surface_id: &SurfaceId,
        lifetime: &compi_protocol::ProcessLifetimeId,
    ) {
        if !status::has_results(self.program_records(surface_id)) {
            return;
        }
        if let Some(reported) = self.program_status.statuses.get_mut(surface_id) {
            reported
                .records
                .retain(|record| !matches!(record.state, ProgramState::Done | ProgramState::Error));
        }
        let _ = self
            .program_status
            .acknowledgements
            .send(Acknowledgement::Surface(
                surface_id.clone(),
                lifetime.clone(),
            ));
    }

    /// Typing in a chat's composer, or sending from it, means the user has seen its
    /// finished results; removed at once like a terminal's.
    pub(super) fn acknowledge_chat_results(&mut self, chat: &str) {
        if !status::has_results(self.program_status.chat_records(chat)) {
            return;
        }
        if let Some(reported) = self.program_status.chats.get_mut(chat) {
            reported
                .records
                .retain(|record| !matches!(record.state, ProgramState::Done | ProgramState::Error));
        }
        let _ = self
            .program_status
            .acknowledgements
            .send(Acknowledgement::Chat(chat.to_owned()));
    }
}
