//! Saved projects and open tabs. The sidebar shows a project even with no tabs.
//! Tabs whose projects aren't saved or are archived stay reachable under Loose tabs.
//! Workspace and tab layouts are independent of this presentation.
//!
//! Search matches project names, folders and tab titles. Ctrl+1–9 (Cmd+1–9 on
//! macOS) open the first nine cards shown, skipping folded sections.
use super::regions::{Debugged, Stamp, stamp_of};
use super::*;
use crate::chat::{age_label, now_ms, thread_title};
use crate::gui::controls::{IconName, MenuEntry, menu_item};
use compi_protocol::chat::{ChatChoice, ChatContent, ChatHarness, ThreadInfo};
use compi_protocol::program_status::ProgramState;
use compi_protocol::{MutationReceipt, PaneContent, Project, TabPlacement, WorkspaceSession};
use gpui::{Entity, img, svg};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

mod drag;
pub(in crate::gui) use drag::CardDrag;
use drag::{CardDrop, ProjectDrag, ProjectDrop, ProjectLine};
use gpui::DragMoveEvent;

/// The cards Go to sidebar card 1–9 reach.
const SHORTCUT_CARDS: usize = 9;
/// The commands the sidebar's buttons run; its stamp follows whether each can run and
/// its shortcut.
const SIDEBAR_COMMANDS: [Command; 7] = [
    Command::NewTerminalTab,
    Command::OpenChat,
    Command::OpenSettings,
    Command::OpenPalette,
    Command::OpenQuickAppearance,
    Command::ShowChanges,
    Command::OpenMonitor,
];
/// How far cards sit in from the list's edge, under their project's heading.
const CARD_INDENT: f32 = 32.0;
/// Where the line joining a project's cards runs: under the middle of its icon.
const CARD_GUIDE_X: f32 = 26.0;
/// Room above a group or project heading that follows another row; the list's first
/// heading sits `LIST_TOP` under the search.
const SECTION_GAP: f32 = 16.0;
const LIST_TOP: f32 = 4.0;
/// The sidebar's surface under glass: a functional translucency, not a dim.
const GLASS_SURFACE_OPACITY: f32 = 0.9;

/// The sidebar's own state: its search, the threads last listed, a label being
/// renamed in place and a card or project heading being dragged. What is folded lives
/// in the window's state.
pub(in crate::gui) struct SidebarUi {
    search: Entity<InputState>,
    _search_events: Subscription,
    /// The search, trimmed and lowercased.
    query: String,
    /// The shown card Up and Down moved to while the search has the keyboard.
    highlight: Option<usize>,
    scroll: ScrollHandle,
    glide: super::motion::WheelGlide,
    /// The daemon's threads as last listed: the titles of chats this window does not
    /// watch.
    threads: Vec<ThreadInfo>,
    /// How many thread listings arrived; a new one can change any card's title.
    threads_listed: u64,
    /// A listing is under way.
    listing: bool,
    /// The workspace changed since the last listing began.
    listing_due: bool,
    /// Saved WSL projects were checked for a newer name this run.
    projects_renamed: bool,
    /// Where a dragged card would land.
    drop: Option<CardDrop>,
    /// Where a dragged project heading would land.
    project_drop: Option<ProjectDrop>,
    /// The workspace label being renamed in place.
    rename: Option<LabelRename>,
    /// The workspace New workspace asked for, until the daemon answers.
    creating: Option<NewWorkspace>,
    /// The sections as last built, and the key they were built for.
    sections: RefCell<Option<(SectionsKey, Rc<Vec<ProjectSection>>)>>,
    /// Each project's and group's room under its heading: how far open it is and its
    /// height as last drawn open, so a fold closes and opens it over `LAYOUT`.
    folds: RefCell<HashMap<u64, FoldRoom>>,
    /// Newly opened and recently closed tab cards expanding and collapsing in place.
    cards: RefCell<CardRooms>,
}

/// Open and close room motion for individual sidebar cards; see `SidebarUi::cards`.
#[derive(Default)]
struct CardRooms {
    initialized: bool,
    seen: HashMap<Project, Vec<TabId>>,
    heights: HashMap<TabId, Rc<std::cell::Cell<Option<Pixels>>>>,
    entering: HashMap<TabId, motion::Tween>,
    /// Closed cards collapsing in their section: `(after_tab, full_height, tween)`.
    leaving: HashMap<Project, Vec<(Option<TabId>, Pixels, motion::Tween)>>,
}

/// The room under a project or group heading; see `SidebarUi::folds`.
struct FoldRoom {
    /// 0 folded to 1 open.
    open: motion::Tween,
    height: Rc<std::cell::Cell<Option<Pixels>>>,
}

impl FoldRoom {
    fn at(open: f32) -> Self {
        Self {
            open: motion::Tween::new(open, motion::layout(), motion::ease_out_cubic),
            height: Rc::default(),
        }
    }
}

/// The room's height `open` (0 to 1) of the way open, from its height when last
/// drawn open; unmeasured, it opens from nothing.
fn room_height(height: Option<Pixels>, open: f32) -> Pixels {
    height.unwrap_or_default() * open.clamp(0.0, 1.0)
}

fn project_room(project: Option<&Project>) -> u64 {
    stamp_of(("project", project))
}

fn group_room(group: &str) -> u64 {
    stamp_of(("group", group))
}

impl SidebarUi {
    pub(in crate::gui) fn new(window: &mut Window, cx: &mut Context<CompiApp>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let events = cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let query = search.read(cx).value().trim().to_lowercase();
                this.sidebar.highlight = (!query.is_empty()).then_some(0);
                this.sidebar.query = query;
                this.sidebar.scroll.set_offset(point(px(0.0), px(0.0)));
                this.regions.touch_sidebar();
                cx.notify();
            }
        });
        Self {
            search,
            _search_events: events,
            query: String::new(),
            highlight: None,
            scroll: ScrollHandle::new(),
            glide: super::motion::WheelGlide::default(),
            threads: Vec::new(),
            threads_listed: 0,
            listing: false,
            listing_due: true,
            projects_renamed: false,
            drop: None,
            project_drop: None,
            rename: None,
            creating: None,
            sections: RefCell::new(None),
            folds: RefCell::default(),
            cards: RefCell::default(),
        }
    }

    /// The workspace changed: the threads are listed again.
    pub(in crate::gui) fn workspace_changed(&mut self) {
        self.listing_due = true;
    }

    /// The search field, drawn inside the sidebar.
    pub(in crate::gui) fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }
}

/// A workspace label being renamed in place.
struct LabelRename {
    /// The workspace; `None` while New workspace waits for it.
    session: Option<SessionId>,
    input: Entity<InputState>,
    _events: Subscription,
    /// The label before; an unchanged or empty name renames nothing.
    original: String,
    /// The name was confirmed; it is sent once the workspace is there and no other
    /// change is in flight.
    committed: bool,
}

/// A workspace New workspace asked the daemon for.
struct NewWorkspace {
    /// The tabs Move to workspace › New workspace… moves into it.
    moving: Vec<TabId>,
}

/// One card as the sidebar draws it: one tab.
pub(super) struct SidebarCard {
    pub(super) tab: TabId,
    /// The workspace whose group shows it.
    session: SessionId,
    title: String,
    /// The folder its panes show, for the tooltip and search.
    folder: Option<String>,
    /// The listed project whose section shows it: its saved project, else Home.
    project: Project,
    /// The agent of the chat in it, rather than a terminal.
    chat: Option<ChatHarness>,
    /// The selected model, for a single chat pane.
    model: Option<ChatChoice>,
    /// The branch name when this card's thread runs in a linked Git worktree.
    worktree: Option<String>,
    /// Its chat is a draft: nothing sent yet, so no thread is kept.
    draft: bool,
    /// What its programs most need the user for; nothing while idle.
    state: Option<ProgramState>,
    /// When its program status last changed, else its thread's transcript.
    changed_ms: Option<u64>,
    hidden: bool,
    pinned: bool,
    selected: bool,
    /// One structured entry per pane: its icon and summary line, for the card's hover.
    panes: Vec<PaneSummary>,
    /// How many panes the tab has, by kind, when it has more than one ("2 threads").
    count: Option<String>,
}

/// One pane inside a sidebar card's hover details.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneSummary {
    icon: controls::TooltipIcon,
    line: String,
}

/// What a pane holds, for a card's count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneKind {
    Thread,
    Terminal,
    Other,
}

/// The count a card shows for its tab's panes: none for one, "2 threads" or "2
/// terminals" when all are one kind, else "3 panes".
fn pane_count(kinds: &[PaneKind]) -> Option<String> {
    let count = kinds.len();
    if count < 2 {
        return None;
    }
    let noun = match kinds[0] {
        PaneKind::Thread if kinds.iter().all(|kind| *kind == PaneKind::Thread) => "threads",
        PaneKind::Terminal if kinds.iter().all(|kind| *kind == PaneKind::Terminal) => "terminals",
        _ => "panes",
    };
    Some(format!("{count} {noun}"))
}

impl SidebarCard {
    fn matches(&self, query: &str) -> bool {
        // Its folder's name too, when the project goes by another.
        let project = self.project.name();
        matches_query(
            query,
            &[
                &self.title,
                self.folder.as_deref().unwrap_or(""),
                self.worktree.as_deref().unwrap_or(""),
                project,
            ],
        )
    }
}

/// Where a card is drawn, for drags: its section's project, the card after it there,
/// and the drop line it shows (`Some(true)` under it, `Some(false)` over it).
struct CardPlace {
    section: Project,
    next: Option<TabId>,
    line: Option<bool>,
}

/// The quiet note at a card's top right: "Draft" for a thread not sent yet, else how
/// long before `now` it last changed.
fn card_note(card: &SidebarCard, now: u64) -> Option<String> {
    if card.draft {
        return Some("Draft".to_owned());
    }
    card.changed_ms.map(|then| age_label(then, now))
}

/// A listed project's cards.
pub(super) struct ProjectSection {
    project: Project,
    /// The sidebar group its heading stands under, when the sidebar groups projects.
    group: Option<String>,
    /// Its group is folded; the heading hides with the group's other projects.
    group_folded: bool,
    /// Its own heading or its group is folded; the cards are hidden.
    folded: bool,
    cards: Vec<SidebarCard>,
}

impl ProjectSection {
    /// What the section's programs most need the user for, shown on its folded header.
    fn state(&self) -> Option<ProgramState> {
        self.cards
            .iter()
            .filter_map(|card| card.state)
            .max_by_key(|state| crate::program_status::urgency(*state))
    }
}

/// What the sidebar's sections are built from: equal keys build equal sections. The
/// workspace revision alone misses folds, pins, hidden tabs, the search, listed
/// threads, program status, chat titles and models, terminal titles and projects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SectionsKey {
    /// `Regions::workspace`: workspaces, tabs, layouts and surfaces.
    workspace: u64,
    query: u64,
    selected: u64,
    /// Pinned and hidden tabs, folded projects and groups.
    arrangement: u64,
    /// `SidebarUi::threads_listed`.
    threads: u64,
    /// `Regions::status`, and whether cards show program status.
    status: u64,
    /// Saved projects, and what tabs and panes are called.
    names: u64,
}

impl SectionsKey {
    fn new(
        workspace: u64,
        query: &str,
        selected: Option<&TabId>,
        state: &ClientState,
        threads: u64,
        status: (u64, bool),
        names: u64,
    ) -> Self {
        let mut arrangement = Stamp::default();
        arrangement
            .add(&state.pinned_tabs)
            .add_unordered(&state.hidden_tabs)
            .add(&state.folded_projects)
            .add(&state.folded_groups);
        Self {
            workspace,
            query: stamp_of(query),
            selected: stamp_of(selected),
            arrangement: arrangement.finish(),
            threads,
            status: stamp_of(status),
            names,
        }
    }
}

/// A workspace's cards in order: pinned tabs in the order pinned, then the other tabs
/// in the workspace's order.
fn card_order(tabs: &[TabId], pinned: &[TabId]) -> Vec<TabId> {
    pinned
        .iter()
        .filter(|id| tabs.contains(id))
        .chain(tabs.iter().filter(|id| !pinned.contains(id)))
        .cloned()
        .collect()
}

/// Group cards by the listed projects (`projects`, Home among them, each with the
/// sidebar group it names), in that list's order and each card's order. Every listed
/// project has a section, with cards or not; a card whose project is not listed is in
/// `home`'s.
fn project_sections(
    projects: Vec<(Project, Option<String>)>,
    home: &Project,
    cards: impl IntoIterator<Item = SidebarCard>,
    folded: impl Fn(&Project, Option<&str>) -> (bool, bool),
) -> Vec<ProjectSection> {
    let indices: HashMap<_, _> = projects
        .iter()
        .enumerate()
        .map(|(index, (project, _))| (project, index))
        .collect();
    let home = indices.get(home).copied();
    let mut sections: Vec<_> = projects.iter().map(|_| Vec::new()).collect();
    for card in cards {
        if let Some(index) = indices.get(&card.project).copied().or(home) {
            sections[index].push(card);
        }
    }
    projects
        .into_iter()
        .zip(sections)
        .map(|((project, group), cards)| {
            let (group_folded, folded) = folded(&project, group.as_deref());
            ProjectSection {
                project,
                group,
                group_folded,
                folded: folded || group_folded,
                cards,
            }
        })
        .collect()
}

/// Whether a group heading stands before `section`: it names a group the sections
/// before it do not.
fn heads_group(section: &ProjectSection, previous: Option<&str>) -> bool {
    section
        .group
        .as_deref()
        .is_some_and(|group| Some(group) != previous)
}

/// Whether every word of `query` (lowercase) is in one of `fields`.
fn matches_query(query: &str, fields: &[&str]) -> bool {
    let fields: Vec<String> = fields.iter().map(|field| field.to_lowercase()).collect();
    query
        .split_whitespace()
        .all(|word| fields.iter().any(|field| field.contains(word)))
}

fn searching(query: &str) -> bool {
    !query.is_empty()
}

/// Search temporarily expands matching sections.
pub(super) fn shown_cards(sections: &[ProjectSection]) -> impl Iterator<Item = &SidebarCard> {
    sections
        .iter()
        .filter(|section| !section.folded)
        .flat_map(|section| &section.cards)
}

/// Every section has one header, and every group of sections one more above its
/// first; a folded group hides its projects' headers, and folded sections show no
/// cards.
fn card_row(sections: &[ProjectSection], mut shown: usize) -> Option<usize> {
    let mut row = 0;
    let mut group: Option<&str> = None;
    for section in sections {
        if heads_group(section, group) {
            group = section.group.as_deref();
            row += 1;
        }
        if section.group_folded {
            continue;
        }
        row += 1;
        if section.folded {
            continue;
        }
        if shown < section.cards.len() {
            return Some(row + shown);
        }
        row += section.cards.len();
        shown -= section.cards.len();
    }
    None
}

/// The name New workspace gives: "Workspace N", N one past the workspaces there are,
/// counting on while another workspace has that name.
fn new_workspace_label<'a>(labels: impl IntoIterator<Item = &'a str>) -> String {
    let labels: Vec<&str> = labels.into_iter().collect();
    (labels.len() + 1..)
        .map(|number| format!("Workspace {number}"))
        .find(|label| !labels.contains(&label.as_str()))
        .expect("some number is free")
}

/// Moving tab `tab` to the end of workspace `target`, out of any group; nothing when
/// it is already there or either is gone.
pub(super) fn move_to_workspace(
    sessions: &[WorkspaceSession],
    tab: &TabId,
    target: &SessionId,
) -> Option<WorkspaceMutation> {
    let source = sessions
        .iter()
        .find(|session| session.tabs.iter().any(|known| &known.id == tab))?;
    if &source.id == target {
        return None;
    }
    let target = sessions.iter().find(|session| &session.id == target)?;
    Some(WorkspaceMutation::MoveTab {
        session_id: target.id.clone(),
        tab_id: tab.clone(),
        index: target.tabs.len(),
        group: TabPlacement::Leave,
    })
}

/// Every terminal and content leaf of `node`, in reading order.
fn leaves<'a>(node: &'a LayoutNode, output: &mut Vec<&'a LayoutNode>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            leaves(first, output);
            leaves(second, output);
        }
        leaf => output.push(leaf),
    }
}

/// An entry putting `text` on the clipboard; unavailable, saying `reason`, without it.
fn copy_entry(
    label: &'static str,
    text: Option<String>,
    reason: Option<&'static str>,
) -> MenuEntry {
    menu_item(label, move |_, _, cx: &mut App| {
        if let Some(text) = &text {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        }
    })
    .icon(IconName::Copy)
    .disabled_because(reason)
    .into()
}

/// What a row of a card's menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardAction {
    Pin,
    Unpin,
    Rename,
    CopyPath,
    CopyThreadId,
    NewThreadInWorktree,
    RemoveWorktree,
    MoveToWorkspace,
    AddToTabGroup,
    RemoveFromTabGroup,
    MoveToNewWindow,
    Close,
}

impl CardAction {
    fn label(self) -> &'static str {
        match self {
            Self::Pin => "Pin",
            Self::Unpin => "Unpin",
            Self::Rename => "Rename…",
            Self::CopyPath => "Copy path",
            Self::CopyThreadId => "Copy thread ID",
            Self::NewThreadInWorktree => "New thread in this worktree",
            Self::RemoveWorktree => "Remove worktree…",
            Self::MoveToWorkspace => "Move to workspace",
            Self::AddToTabGroup => "Add to tab group",
            Self::RemoveFromTabGroup => "Remove from tab group",
            Self::MoveToNewWindow => "Move to new window",
            Self::Close => "Close",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Pin => IconName::Pin,
            Self::Unpin => IconName::PinOff,
            Self::Rename => IconName::Pencil,
            Self::CopyPath | Self::CopyThreadId => IconName::Copy,
            Self::NewThreadInWorktree => IconName::GitBranch,
            Self::RemoveWorktree => IconName::Trash,
            Self::MoveToWorkspace => IconName::MoveRight,
            Self::AddToTabGroup => IconName::Tag,
            Self::RemoveFromTabGroup | Self::Close => IconName::X,
            Self::MoveToNewWindow => IconName::Monitor,
        }
    }
}

/// What a row of a project header's menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectAction {
    NewThread,
    NewTerminal,
    Review,
    CopyPath,
    Settings,
}

impl ProjectAction {
    fn label(self) -> &'static str {
        match self {
            Self::NewThread => "New thread",
            Self::NewTerminal => "New terminal",
            Self::Review => "Review",
            Self::CopyPath => "Copy path",
            Self::Settings => "Project settings…",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::NewThread => IconName::MessageSquarePlus,
            Self::NewTerminal => IconName::SquareTerminal,
            Self::Review => IconName::GitCommitHorizontal,
            Self::CopyPath => IconName::Copy,
            Self::Settings => IconName::FolderCog,
        }
    }
}

/// A sidebar menu's rows, top to bottom: an action with why it is unavailable, or
/// `None` for a separator.
type MenuRows<A> = Vec<Option<(A, Option<&'static str>)>>;

/// A card's menu, as T3 Code's thread row has it without settling, snoozing and
/// archiving: Pin or Unpin, Rename…, Copy path, Copy thread ID (a chat's card only),
/// Move to workspace ›, Add to tab group › (and Remove from tab group for a grouped
/// tab), Move to new window and Close.
fn card_menu_rows(
    pinned: bool,
    path_known: bool,
    chat: bool,
    grouped: bool,
    worktree: bool,
) -> MenuRows<CardAction> {
    let pin = if pinned {
        CardAction::Unpin
    } else {
        CardAction::Pin
    };
    let mut rows = vec![
        Some((pin, None)),
        Some((CardAction::Rename, None)),
        None,
        Some((
            CardAction::CopyPath,
            (!path_known).then_some("Its folder is not known yet"),
        )),
    ];
    if chat {
        rows.push(Some((CardAction::CopyThreadId, None)));
    }
    if worktree {
        rows.push(Some((CardAction::NewThreadInWorktree, None)));
    }
    rows.extend([
        None,
        Some((CardAction::MoveToWorkspace, None)),
        Some((CardAction::AddToTabGroup, None)),
    ]);
    if grouped {
        rows.push(Some((CardAction::RemoveFromTabGroup, None)));
    }
    rows.extend([
        Some((CardAction::MoveToNewWindow, None)),
        None,
        Some((CardAction::Close, None)),
    ]);
    if worktree {
        rows.push(Some((CardAction::RemoveWorktree, None)));
    }
    rows
}

fn project_menu_rows(has_workspace: bool) -> MenuRows<ProjectAction> {
    let reason = (!has_workspace).then_some("Open a workspace first");
    vec![
        Some((ProjectAction::NewThread, reason)),
        Some((ProjectAction::NewTerminal, reason)),
        Some((ProjectAction::Review, reason)),
        None,
        Some((ProjectAction::CopyPath, None)),
        Some((ProjectAction::Settings, None)),
    ]
}

/// `rows` as menu entries, each action's from `entry`.
fn menu_entries<A>(
    rows: MenuRows<A>,
    mut entry: impl FnMut(A, Option<&'static str>) -> MenuEntry,
) -> Vec<MenuEntry> {
    rows.into_iter()
        .map(|row| match row {
            Some((action, reason)) => entry(action, reason),
            None => MenuEntry::Separator,
        })
        .collect()
}

impl CompiApp {
    /// The sections the sidebar shows, built again only when their key changed.
    pub(super) fn sidebar_sections(&self) -> Rc<Vec<ProjectSection>> {
        let key = self.sections_key();
        if let Some((built, sections)) = &*self.sidebar.sections.borrow()
            && *built == key
        {
            return sections.clone();
        }
        let sections = Rc::new(self.build_sidebar_sections());
        *self.sidebar.sections.borrow_mut() = Some((key, sections.clone()));
        sections
    }

    /// What `build_sidebar_sections` reads, as a key.
    fn sections_key(&self) -> SectionsKey {
        let mut names = Stamp::default();
        self.projects_stamp(&mut names);
        self.names_stamp(&mut names);
        SectionsKey::new(
            self.regions.workspace,
            &self.sidebar.query,
            self.selected_tab().map(|tab| &tab.id),
            &self.state,
            self.sidebar.threads_listed,
            (self.regions.status, self.config.program_status.sidebar),
            names.finish(),
        )
    }

    /// What the sidebar draws, as one number its view compares on each notify of the
    /// window (see `regions`); `None` while a drag or Quick Appearance over it follows
    /// the pointer, which draws it on every notify.
    ///
    /// Besides the state hashed here, `Regions::sidebar_rev` is bumped where the
    /// sidebar changes out of its sight: the search changed or was cleared, Up or Down
    /// moved the highlight (and scrolls to it), a project or group fold toggled, a
    /// label rename began, was given up, was sent or met its new workspace, New
    /// workspace scrolls the list to its end, a revealed project scrolls into view, a
    /// project's icon arrived, and the appearance or the type scale was applied
    /// during a draw.
    pub(super) fn sidebar_stamp(&self, cx: &App) -> Option<u64> {
        if !self.sidebar_open {
            return Some(0);
        }
        if cx.has_active_drag() || self.popup == Some(Popup::QuickAppearance) {
            return None;
        }
        let context = self.command_context(cx);
        let mut stamp = Stamp::default();
        stamp
            .add(self.regions.sidebar_rev)
            .add(self.sections_key())
            // Age notes move on by the minute.
            .add(now_ms() / 60_000)
            .add(Arc::as_ptr(&self.theme))
            .add(Arc::as_ptr(&self.terminal_theme))
            .add_f32(self.effective_background_opacity())
            .add((self.glass, self.comfy(), self.sidebar_drag))
            .add_f32(self.sidebar_full_extent())
            .add_f32(self.seam_width())
            .add_f32(self.ui_scale(crate::config::UiTextArea::Sidebar))
            .add_f32(f32::from(self.sidebar.scroll.offset().y))
            .add(self.sidebar.highlight)
            .add(self.sidebar.rename.as_ref().map(|rename| {
                (
                    Debugged(&rename.session),
                    rename.committed,
                    rename.input.entity_id(),
                )
            }))
            .add(self.sidebar.creating.is_some())
            .add(Debugged(&self.sidebar.drop))
            .add(self.sidebar.project_drop.is_some())
            // Tooltips wait while a menu is open.
            .add(self.context_menu.is_some())
            .add(self.tab_pick.tabs())
            .add((self.update_dot, self.whats_new_expanded))
            .add(Debugged(&self.update_card))
            .add(
                crate::release_notes::current()
                    .map(|notes| crate::release_notes::seen().shows_card(&notes.version)),
            )
            .add(self.workspace.is_none());
        for command in SIDEBAR_COMMANDS {
            stamp
                .add(command.disabled_reason(&context))
                .add(self.configured_shortcut(command));
        }
        Some(stamp.finish())
    }

    fn build_sidebar_sections(&self) -> Vec<ProjectSection> {
        let query = &self.sidebar.query;
        let searching = searching(query);
        let projects: Vec<(Project, Option<String>)> = self
            .listed_projects()
            .into_iter()
            .filter(|listed| !self.project_archived(&listed.project))
            .map(|listed| (listed.project, listed.group))
            .collect();
        let home = self.home_project();
        let selected = self.selected_tab().map(|tab| &tab.id);
        let cards = self
            .workspace
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .flat_map(|session| {
                let tabs: Vec<_> = session.tabs.iter().map(|tab| tab.id.clone()).collect();
                card_order(&tabs, &self.state.pinned_tabs)
                    .into_iter()
                    .filter_map(move |id| {
                        let tab = session.tabs.iter().find(|tab| tab.id == id)?;
                        Some(self.tab_card(&session.id, tab, selected))
                    })
            })
            .filter(|card| !searching || card.matches(query));
        let mut sections = project_sections(projects, &home, cards, |project, group| {
            let group_folded =
                !searching && group.is_some_and(|group| self.state.group_folded(group));
            (
                group_folded,
                !searching && self.state.project_folded(Some(project)),
            )
        });
        if searching {
            sections.retain(|section| {
                !section.cards.is_empty()
                    || matches_query(
                        query,
                        &[&self.project_name(&section.project), &section.project.root],
                    )
            });
        }
        sections
    }

    fn tab_card(
        &self,
        session: &SessionId,
        tab: &WorkspaceTab,
        selected_tab: Option<&TabId>,
    ) -> SidebarCard {
        let chat = self.tab_chat_content(tab);
        let listed = chat.and_then(|chat| {
            self.sidebar
                .threads
                .iter()
                .find(|thread| thread.chat.id == chat.id)
        });
        // A chat this window has not drawn is a draft when the daemon lists no thread of
        // it.
        let draft = chat.is_some_and(|chat| self.chat_draft(chat).unwrap_or(listed.is_none()));
        let title = match chat {
            Some(_) if draft => "New thread".to_owned(),
            Some(chat) => self
                .thread_name(&chat.id)
                .unwrap_or_else(|| "New thread".to_owned()),
            None => self.tab_label(tab),
        };
        let project = self.section_project(tab.project.as_ref());
        let folder = self.tab_folder(tab);
        let state = self
            .tab_program_headline(tab)
            .filter(|_| self.config.program_status.sidebar)
            .map(|headline| headline.state)
            .filter(|state| *state != ProgramState::Idle);
        let panes = self.tab_pane_lines(tab);
        let model = (panes.len() == 1)
            .then(|| chat.and_then(|chat| self.sidebar_chat_model(&chat.id)))
            .flatten();
        SidebarCard {
            tab: tab.id.clone(),
            session: session.clone(),
            title,
            folder,
            project,
            chat: chat.map(|chat| chat.harness),
            model,
            worktree: chat
                .and_then(|chat| chat.worktree.as_ref())
                .map(|wt| wt.branch.clone()),
            draft,
            state,
            changed_ms: self
                .tab_status_changed_ms(tab)
                .or_else(|| listed.map(|thread| thread.updated_ms)),
            hidden: self.state.hidden_tabs.contains(&tab.id),
            pinned: self.state.pinned_tabs.contains(&tab.id),
            selected: selected_tab == Some(&tab.id),
            count: pane_count(&panes.iter().map(|(kind, _)| *kind).collect::<Vec<_>>()),
            panes: panes.into_iter().map(|(_, summary)| summary).collect(),
        }
    }

    /// Prefer the live choice while this window watches the chat, then the daemon's list.
    fn sidebar_chat_model(&self, chat: &str) -> Option<ChatChoice> {
        self.watched_chat_model(chat).or_else(|| {
            self.sidebar
                .threads
                .iter()
                .find(|thread| thread.chat.id == chat)
                .and_then(|thread| thread.model.clone())
        })
    }

    /// Each of the tab's panes, in layout order: its kind, icon, and summary line.
    fn tab_pane_lines(&self, tab: &WorkspaceTab) -> Vec<(PaneKind, PaneSummary)> {
        crate::arrangement::leaves(&tab.layout)
            .into_iter()
            .zip(self.tab_panes(tab))
            .map(|(leaf, pane)| {
                let state = self
                    .pane_program_state(&pane.pane_id)
                    .filter(|state| *state != ProgramState::Idle)
                    .map(crate::program_status::state_label);
                // A terminal showing a chat (its view) counts as the thread it shows.
                let (kind, icon, mut line) = match leaf.shown_content() {
                    Some(PaneContent::Chat(chat)) => {
                        let title = self
                            .thread_name(&chat.id)
                            .unwrap_or_else(|| "New thread".to_owned());
                        let mut line = format!("{} · {title}", chat.harness.name());
                        let model = self.sidebar_chat_model(&chat.id);
                        let icon = model
                            .as_ref()
                            .and_then(|model| {
                                let provider = model.group.as_deref().or_else(|| {
                                    model.value.split_once('/').map(|(provider, _)| provider)
                                });
                                crate::gui::model_icons::for_model(&model.value, &model.name)
                                    .or_else(|| {
                                        provider.and_then(crate::gui::model_icons::for_provider)
                                    })
                            })
                            .or_else(|| {
                                chat.harness
                                    .entry()
                                    .own_models
                                    .then(|| crate::gui::model_icons::for_harness(chat.harness))
                                    .flatten()
                            })
                            .map(controls::TooltipIcon::Svg)
                            .unwrap_or_else(|| {
                                controls::TooltipIcon::Image(super::chat::harness_mark(
                                    chat.harness,
                                ))
                            });
                        if let Some(model) = model {
                            line.push_str(" · ");
                            line.push_str(&model.name);
                        }
                        (PaneKind::Thread, icon, line)
                    }
                    Some(content) => {
                        let label = content.label();
                        let icon = match content {
                            PaneContent::Files(_) => controls::TooltipIcon::Glyph(IconName::Folder),
                            PaneContent::Review(_) => {
                                controls::TooltipIcon::Glyph(IconName::FileDiff)
                            }
                            _ => controls::TooltipIcon::Glyph(IconName::List),
                        };
                        let line = if pane.title == label {
                            label.to_owned()
                        } else {
                            format!("{label} · {}", pane.title)
                        };
                        (PaneKind::Other, icon, line)
                    }
                    None => (
                        PaneKind::Terminal,
                        controls::TooltipIcon::Glyph(IconName::SquareTerminal),
                        format!("Terminal · {}", pane.title),
                    ),
                };
                if let Some(state) = state {
                    line.push_str(" · ");
                    line.push_str(state);
                }
                (kind, PaneSummary { icon, line })
            })
            .collect()
    }

    /// The chat the tab shows: a chat pane's, or a terminal's showing its chat view.
    pub(super) fn tab_chat_content<'a>(&self, tab: &'a WorkspaceTab) -> Option<&'a ChatContent> {
        let mut found = Vec::new();
        leaves(&tab.layout, &mut found);
        found
            .into_iter()
            .find_map(|leaf| leaf.shown_content().and_then(PaneContent::chat))
    }

    /// The folder the tab's first pane is in: its files' or chat's folder, or where its
    /// terminal started.
    fn tab_folder(&self, tab: &WorkspaceTab) -> Option<String> {
        let mut found = Vec::new();
        leaves(&tab.layout, &mut found);
        let leaf = found.first()?;
        if let Some(content) = leaf.shown_content() {
            return match content {
                PaneContent::Files(folder) => Some(folder.root.clone()),
                PaneContent::Chat(chat) => Some(chat.folder.clone()),
                _ => None,
            };
        }
        let surface = self.workspace.as_ref()?.surface(leaf.surface_id()?)?;
        surface
            .working_directory
            .as_ref()
            .map(|folder| folder.resolved_wsl_path.clone())
            .or_else(|| surface.launch.working_directory.clone())
    }

    /// The folder a tab card's Copy path copies: a terminal's current folder, as the
    /// pane menu's Copy terminal path has it, else the folder of the tab's first pane.
    fn tab_path(&self, tab: &WorkspaceTab) -> Option<String> {
        let mut found = Vec::new();
        collect_leaves(&tab.layout, &mut found);
        found
            .iter()
            .filter(|(_, surface)| surface.is_some())
            .find_map(|(pane, _)| self.shell_folder(pane).ok())
            .map(|(_, folder)| folder)
            .or_else(|| self.tab_folder(tab))
    }

    /// How many cards Go to sidebar card 1–9 reach.
    pub(super) fn sidebar_card_count(&self) -> usize {
        shown_cards(&self.sidebar_sections())
            .take(SHORTCUT_CARDS)
            .count()
    }

    /// Go to sidebar card `number` (1-based), counted among the cards shown.
    pub(super) fn open_sidebar_card(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sections = self.sidebar_sections();
        let tab = shown_cards(&sections)
            .nth(number.saturating_sub(1))
            .map(|card| card.tab.clone());
        if let Some(tab) = tab {
            self.open_card(tab, window, cx);
        }
    }

    /// Opens a card: selects its tab, then gives the panes the keyboard.
    fn open_card(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        self.select_terminal(tab, true);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Asks to rename tab `id`: a chat's thread, whose name shows wherever the thread
    /// does, else the tab's label.
    pub(super) fn rename_tab(&mut self, id: &TabId) {
        let Some(tab) = self.tab_by_id(id) else {
            return;
        };
        let (purpose, title, name) = match self.tab_chat_content(tab) {
            Some(chat) => {
                let name = self.thread_name(&chat.id).unwrap_or_default();
                (
                    TextPurpose::RenameThread(chat.id.clone()),
                    "Rename thread",
                    name,
                )
            }
            None => (
                TextPurpose::RenameTab(id.clone()),
                "Rename terminal tab",
                tab.label.clone(),
            ),
        };
        self.open_overlay(Overlay::Text { purpose, title }, &name);
    }

    /// Thread `chat`'s name: its header's while this window watches it, else the
    /// daemon's list.
    pub(super) fn thread_name(&self, chat: &str) -> Option<String> {
        self.watched_chat_title(chat).or_else(|| {
            self.sidebar
                .threads
                .iter()
                .find(|thread| thread.chat.id == chat)
                .map(|thread| thread_title(thread).to_owned())
        })
    }

    /// New workspace: makes "Workspace N" at once and renames its label in place; with
    /// `moving`, moves those tabs into it once it is there.
    pub(super) fn new_workspace(
        &mut self,
        moving: Vec<TabId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let label = new_workspace_label(
            workspace
                .sessions
                .iter()
                .map(|session| session.label.as_str()),
        );
        let operation = WorkspaceMutation::CreateSession {
            label: label.clone(),
        };
        if self.mutate_in(operation, true, None).is_none() {
            cx.notify();
            return;
        }
        self.sidebar.creating = Some(NewWorkspace { moving });
        // Keep the pending name field visible.
        self.clear_sidebar_search(window, cx);
        self.start_label_rename(None, label, window, cx);
        self.sidebar.scroll.scroll_to_bottom();
        self.regions.touch_sidebar();
    }

    /// Moves tab `tab` to the end of workspace `target`.
    fn move_tab_to_workspace(&mut self, tab: &TabId, target: &SessionId) {
        let operation = self
            .workspace
            .as_ref()
            .and_then(|workspace| move_to_workspace(&workspace.sessions, tab, target));
        if let Some(operation) = operation {
            self.mutate(operation, false);
        }
    }

    /// Renames workspace `session`'s label in place, starting from `label`; `None` is
    /// the workspace New workspace waits for. A rename already open is confirmed.
    fn start_label_rename(
        &mut self,
        session: Option<SessionId>,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_label_rename(cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(label.clone()));
        // Clicking away keeps the name typed, as Enter does.
        let events = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Blur = event
                && this
                    .sidebar
                    .rename
                    .as_ref()
                    .is_some_and(|rename| rename.input == input)
            {
                this.commit_label_rename(cx);
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.select_all(window, cx));
        // After the click that asked for it, whose menu gives the keyboard back.
        let focus = input.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.update(cx, |input, cx| input.focus(window, cx));
        });
        self.sidebar.rename = Some(LabelRename {
            session,
            input,
            _events: events,
            original: label,
            committed: false,
        });
        self.regions.touch_sidebar();
        cx.notify();
    }

    /// Confirms the label being renamed.
    fn commit_label_rename(&mut self, cx: &App) {
        if let Some(rename) = &mut self.sidebar.rename {
            rename.committed = true;
        }
        self.apply_label_rename(cx);
    }

    /// Sends a confirmed rename once its workspace is there and no other change is in
    /// flight.
    fn apply_label_rename(&mut self, cx: &App) {
        let ready = self
            .sidebar
            .rename
            .as_ref()
            .is_some_and(|rename| rename.committed && rename.session.is_some());
        if !ready || self.mutation_pending {
            return;
        }
        let Some(LabelRename {
            session: Some(session_id),
            input,
            original,
            ..
        }) = self.sidebar.rename.take()
        else {
            return;
        };
        self.regions.touch_sidebar();
        let label = input.read(cx).value().trim().to_owned();
        if !label.is_empty() && label != original {
            self.mutate(
                WorkspaceMutation::RenameSession { session_id, label },
                false,
            );
        }
    }

    /// A workspace change finished (`receipt`, or `None` when its outcome is unknown):
    /// the workspace New workspace asked for gets its label and the tab moving into it,
    /// and a confirmed rename waiting for a change in flight is sent.
    pub(super) fn sidebar_mutation_finished(
        &mut self,
        receipt: Option<&MutationReceipt>,
        cx: &App,
    ) {
        if let Some(creating) = self.sidebar.creating.take() {
            self.regions.touch_sidebar();
            let waiting = self
                .sidebar
                .rename
                .as_ref()
                .is_some_and(|rename| rename.session.is_none());
            let Some(session) = receipt.and_then(|receipt| receipt.affected_sessions.first())
            else {
                if waiting {
                    self.sidebar.rename = None;
                }
                return;
            };
            if waiting && let Some(rename) = &mut self.sidebar.rename {
                rename.session = Some(session.clone());
            }
            if !creating.moving.is_empty() {
                let session = session.clone();
                // The rename follows once the moves are done.
                for tab in &creating.moving {
                    self.move_tab_to_workspace(tab, &session);
                }
                return;
            }
        }
        self.apply_label_rename(cx);
    }

    /// Takes the daemon's thread list; a chat's title may now match the search.
    pub(super) fn sidebar_threads_listed(&mut self, threads: Vec<ThreadInfo>) {
        self.sidebar.threads = threads;
        self.sidebar.threads_listed += 1;
        self.clamp_sidebar_highlight();
    }

    fn clamp_sidebar_highlight(&mut self) {
        if let Some(highlight) = self.sidebar.highlight {
            let count = shown_cards(&self.sidebar_sections()).count();
            self.sidebar.highlight = (count > 0).then(|| highlight.min(count - 1));
        }
    }

    /// Lists the daemon's threads off the UI thread once the workspace changed; one
    /// listing at a time.
    pub(super) fn list_sidebar_threads(&mut self, cx: &mut Context<Self>) {
        let sidebar = &self.sidebar;
        if sidebar.listing
            || !sidebar.listing_due
            || self.workspace.is_none()
            || self.connection_error.is_some()
        {
            return;
        }
        self.sidebar.listing = true;
        self.sidebar.listing_due = false;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { palette::fetch_threads(&target) })
                .await;
            this.update(cx, |this, cx| {
                this.sidebar.listing = false;
                // A failed listing keeps the threads shown; the next one tries again.
                if let Ok(threads) = listed {
                    this.sidebar_threads_listed(threads);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Once a run, saved WSL projects take the name the daemon gives their folder now:
    /// a folder behind a link to a Windows drive (`~/proj/x` → `/mnt/c/…/x`) is named by
    /// the drive, so the project kept under the link's name follows, settings and all,
    /// and finds its tabs again. A folder already kept under another name stays as is.
    pub(super) fn rename_linked_projects(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.projects_renamed || self.connection_error.is_some() {
            return;
        }
        self.sidebar.projects_renamed = true;
        let linked: Vec<Project> = self
            .listed_projects()
            .into_iter()
            .map(|listed| listed.project)
            .filter(|project| {
                matches!(
                    project.environment,
                    compi_protocol::ContentEnvironment::Wsl { .. }
                ) && !project.root.starts_with("/mnt/")
            })
            .collect();
        if linked.is_empty() {
            return;
        }
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let renamed = cx
                .background_executor()
                .spawn(async move {
                    let Ok(mut client) = target.connect() else {
                        return Vec::new();
                    };
                    linked
                        .into_iter()
                        .filter_map(|old| {
                            let new = client
                                .resolve_project_folder(old.environment.clone(), old.root.clone())
                                .ok()?;
                            (new != old).then_some((old, new))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                for (old, new) in renamed {
                    if this.config.kept_project(&new).is_some() {
                        continue;
                    }
                    let Some(settings) = this.project_settings(&old).cloned() else {
                        continue;
                    };
                    if this.persist_project_settings(&new, settings, cx) {
                        this.persist_project_settings(&old, Default::default(), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The sidebar's search, or a workspace label renamed in place, has the keyboard.
    pub(super) fn sidebar_has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.sidebar_open
            && self.overlay.is_none()
            && (self.sidebar.search.focus_handle(cx).is_focused(window)
                || self.renaming_label(window, cx))
    }

    fn renaming_label(&self, window: &Window, cx: &App) -> bool {
        self.sidebar
            .rename
            .as_ref()
            .is_some_and(|rename| rename.input.focus_handle(cx).is_focused(window))
    }

    /// Keys in the sidebar's fields, before the field's own. Renaming a label, Enter
    /// keeps the name and Escape the one before. In the search, Up and Down move
    /// through the cards shown, Enter opens the highlighted one (else the first match),
    /// Escape clears the search or, when it is empty, gives the panes the keyboard, and
    /// F2 renames the highlighted tab, else the selected one.
    pub(super) fn sidebar_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.sidebar_has_keyboard(window, cx) {
            return false;
        }
        let modifiers = &key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            return false;
        }
        if self.renaming_label(window, cx) {
            return match key.key.as_str() {
                "enter" => {
                    self.commit_label_rename(cx);
                    window.focus(&self.focus_handle, cx);
                    true
                }
                "escape" => {
                    self.sidebar.rename = None;
                    self.regions.touch_sidebar();
                    window.focus(&self.focus_handle, cx);
                    true
                }
                _ => false,
            };
        }
        let searching = searching(&self.sidebar.query);
        match key.key.as_str() {
            "up" | "down" => {
                let sections = self.sidebar_sections();
                let count = shown_cards(&sections).count();
                if count == 0 {
                    return true;
                }
                let next = match (self.sidebar.highlight, key.key.as_str()) {
                    (None, "down") => 0,
                    (None, _) => count - 1,
                    (Some(at), "down") => (at + 1).min(count - 1),
                    (Some(at), _) => at.saturating_sub(1),
                };
                self.sidebar.highlight = Some(next);
                // The scroll waits for the list's next layout, which only a draw runs.
                self.regions.touch_sidebar();
                if let Some(row) = card_row(&sections, next) {
                    self.sidebar.scroll.scroll_to_item(row);
                }
                true
            }
            "enter" => {
                let sections = self.sidebar_sections();
                let tab = self
                    .sidebar
                    .highlight
                    .or(searching.then_some(0))
                    .and_then(|at| shown_cards(&sections).nth(at))
                    .map(|card| card.tab.clone());
                if let Some(tab) = tab {
                    self.clear_sidebar_search(window, cx);
                    self.open_card(tab, window, cx);
                } else if searching && sections.len() == 1 {
                    let project = sections[0].project.clone();
                    self.clear_sidebar_search(window, cx);
                    self.open_project_settings(&project, window, cx);
                }
                true
            }
            "escape" => {
                if !searching && self.sidebar.highlight.is_none() {
                    window.focus(&self.focus_handle, cx);
                } else {
                    self.clear_sidebar_search(window, cx);
                }
                true
            }
            "f2" => {
                let sections = self.sidebar_sections();
                let tab = self
                    .sidebar
                    .highlight
                    .and_then(|at| shown_cards(&sections).nth(at))
                    .map(|card| card.tab.clone())
                    .or_else(|| self.selected_tab().map(|tab| tab.id.clone()));
                if let Some(id) = tab {
                    self.rename_tab(&id);
                }
                true
            }
            _ => false,
        }
    }

    fn clear_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.query.clear();
        self.sidebar.highlight = None;
        self.regions.touch_sidebar();
        self.sidebar
            .search
            .update(cx, |search, cx| search.set_value("", window, cx));
    }

    fn toggle_project_fold(&mut self, project: Option<&Project>) {
        let open = self.state.project_folded(project);
        self.state.toggle_project_folded(project);
        self.start_fold(project_room(project), open);
        self.save_state();
        self.sidebar.highlight = None;
        self.regions.touch_sidebar();
    }

    /// Folds or unfolds a project group's heading in the sidebar.
    pub(super) fn toggle_project_group_fold(&mut self, group: &str) {
        let open = self.state.group_folded(group);
        self.state.toggle_group_folded(group);
        self.start_fold(group_room(group), open);
        self.save_state();
        self.sidebar.highlight = None;
        self.regions.touch_sidebar();
    }

    /// A heading's room starts opening (`open`) or closing from where it is drawn.
    fn start_fold(&mut self, room: u64, open: bool) {
        let to = if open { 1.0 } else { 0.0 };
        let mut folds = self.sidebar.folds.borrow_mut();
        let room = folds.entry(room).or_insert_with(|| FoldRoom::at(1.0 - to));
        if room.open.value_at(Instant::now()) == room.open.target() {
            room.open.start(1.0 - to, to);
        } else {
            room.open.retarget(to);
        }
    }

    /// How far open `room` is while it folds or unfolds; `None` at rest.
    fn fold_progress(&self, room: u64, now: Instant) -> Option<f32> {
        let folds = self.sidebar.folds.borrow();
        let open = &folds.get(&room)?.open;
        let value = open.value_at(now);
        (value != open.target()).then_some(value)
    }

    /// Some heading's or card's room is still opening or closing at `now`.
    fn folds_moving(&self, now: Instant) -> bool {
        let fold = self
            .sidebar
            .folds
            .borrow()
            .values()
            .any(|room| room.open.value_at(now) != room.open.target());
        if fold {
            return true;
        }
        let cards = self.sidebar.cards.borrow();
        cards
            .entering
            .values()
            .any(|tween| tween.value_at(now) != tween.target())
            || cards
                .leaving
                .values()
                .flat_map(|list| list.iter())
                .any(|(_, _, tween)| tween.value_at(now) != tween.target())
    }

    /// Starts open/close room motion for tab cards added to or removed from `sections`.
    fn sync_card_rooms(&self, sections: &[ProjectSection], now: Instant) {
        let mut rooms = self.sidebar.cards.borrow_mut();
        let snap = motion::reduced();
        if searching(&self.sidebar.query) || snap {
            rooms.entering.clear();
            rooms.leaving.clear();
            if snap {
                rooms.seen = sections
                    .iter()
                    .map(|s| {
                        (
                            s.project.clone(),
                            s.cards.iter().map(|c| c.tab.clone()).collect(),
                        )
                    })
                    .collect();
                rooms.initialized = true;
            }
            return;
        }
        rooms.entering.retain(|_, tween| !tween.finished(now));
        rooms.leaving.retain(|_, list| {
            list.retain(|(_, _, tween)| !tween.finished(now));
            !list.is_empty()
        });
        if !rooms.initialized {
            rooms.seen = sections
                .iter()
                .map(|s| {
                    (
                        s.project.clone(),
                        s.cards.iter().map(|c| c.tab.clone()).collect(),
                    )
                })
                .collect();
            rooms.initialized = true;
            return;
        }
        let all_now: HashSet<&TabId> = sections
            .iter()
            .flat_map(|s| s.cards.iter().map(|c| &c.tab))
            .collect();
        let prev_seen = std::mem::take(&mut rooms.seen);
        let all_prev: HashSet<&TabId> = prev_seen.values().flat_map(|ids| ids.iter()).collect();
        let mut next_seen = HashMap::with_capacity(sections.len());
        for section in sections {
            let ids: Vec<TabId> = section.cards.iter().map(|c| c.tab.clone()).collect();
            let visible = !section.folded && !section.group_folded;
            if visible {
                for id in &ids {
                    if !all_prev.contains(id) {
                        let mut tween =
                            motion::Tween::new(0.0, motion::layout(), motion::ease_out_cubic);
                        tween.start_at(0.0, 1.0, now, false);
                        rooms.entering.insert(id.clone(), tween);
                    }
                }
            }
            if let Some(prev) = prev_seen.get(&section.project) {
                let mut after: Option<TabId> = None;
                for old_id in prev {
                    if all_now.contains(old_id) {
                        if ids.contains(old_id) {
                            after = Some(old_id.clone());
                        }
                    } else {
                        let height = rooms.heights.remove(old_id).and_then(|cell| cell.get());
                        rooms.entering.remove(old_id);
                        if visible && let Some(height) = height {
                            let mut tween =
                                motion::Tween::new(1.0, motion::layout(), motion::ease_out_cubic);
                            tween.start_at(1.0, 0.0, now, false);
                            rooms
                                .leaving
                                .entry(section.project.clone())
                                .or_default()
                                .push((after.clone(), height, tween));
                        }
                    }
                }
            }
            next_seen.insert(section.project.clone(), ids);
        }
        rooms.seen = next_seen;
    }

    fn has_leaving_cards(&self, project: &Project) -> bool {
        self.sidebar
            .cards
            .borrow()
            .leaving
            .get(project)
            .is_some_and(|list| !list.is_empty())
    }

    fn leaving_card_spacers(
        &self,
        project: &Project,
        after: Option<&TabId>,
        now: Instant,
    ) -> Vec<AnyElement> {
        let rooms = self.sidebar.cards.borrow();
        let Some(list) = rooms.leaving.get(project) else {
            return Vec::new();
        };
        list.iter()
            .filter(|(slot, _, _)| slot.as_ref() == after)
            .filter_map(|(_, height, tween)| {
                let open = tween.value_at(now);
                (open > 0.0).then(|| div().flex_none().h(*height * open).into_any_element())
            })
            .collect()
    }

    fn card_slot(&self, tab: &TabId, card: AnyElement, now: Instant) -> AnyElement {
        let (height, progress) = {
            let mut rooms = self.sidebar.cards.borrow_mut();
            let height = rooms.heights.entry(tab.clone()).or_default().clone();
            let progress = rooms
                .entering
                .get(tab)
                .map(|tween| tween.value_at(now))
                .filter(|open| *open < 1.0);
            (height, progress)
        };
        let measured = height.clone();
        let slot = div().relative().flex_none().child(card).child(
            gpui::canvas(
                move |bounds, _, _| measured.set(Some(bounds.size.height)),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        match progress {
            None => slot.into_any_element(),
            Some(open) => div()
                .overflow_hidden()
                .h(room_height(height.get(), open))
                .opacity(open)
                .child(slot)
                .into_any_element(),
        }
    }

    /// `rows` in `room`, drawn `progress` of the way open while it moves; measured at
    /// their full height, which the room opens to and closes from.
    fn fold_room(&self, room: u64, progress: Option<f32>, rows: Vec<AnyElement>) -> AnyElement {
        let height = self
            .sidebar
            .folds
            .borrow_mut()
            .entry(room)
            .or_insert_with(|| FoldRoom::at(1.0))
            .height
            .clone();
        let measured = height.clone();
        let slot = div().relative().children(rows).child(
            gpui::canvas(
                move |bounds, _, _| measured.set(Some(bounds.size.height)),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        let room = div();
        match progress {
            None => room.child(slot),
            Some(open) => room
                .h(room_height(height.get(), open))
                .overflow_hidden()
                .child(slot),
        }
        .into_any_element()
    }

    /// Right-click on tab `id`'s card in workspace `session` (`card_menu_rows`), or on
    /// every picked card when it is part of a pick.
    fn open_card_menu(
        &mut self,
        id: TabId,
        session: SessionId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_pick_menu(id.clone(), session.clone(), position, window, cx) {
            return;
        }
        let tab = self.tab_by_id(&id);
        let path = tab.and_then(|tab| self.tab_path(tab));
        let chat_content = tab.and_then(|tab| self.tab_chat_content(tab)).cloned();
        let chat = chat_content.as_ref().map(|chat| chat.id.clone());
        let has_worktree = chat_content
            .as_ref()
            .is_some_and(|chat| chat.worktree.is_some());
        let rows = card_menu_rows(
            self.state.pinned_tabs.contains(&id),
            path.is_some(),
            chat.is_some(),
            self.tab_group(&id).is_some(),
            has_worktree,
        );
        let entries = menu_entries(rows, |action, reason| match action {
            CardAction::CopyPath => copy_entry(action.label(), path.clone(), reason),
            CardAction::CopyThreadId => copy_entry(action.label(), chat.clone(), reason),
            CardAction::MoveToWorkspace => controls::submenu_with_icon(
                action.icon(),
                action.label(),
                self.move_to_workspace_entries(&id, &session, cx),
            ),
            CardAction::AddToTabGroup => controls::submenu_with_icon(
                action.icon(),
                action.label(),
                self.tab_group_entries(&id, cx),
            ),
            _ => {
                let id = id.clone();
                let chat_content = chat_content.clone();
                menu_item(
                    action.label(),
                    cx.listener(move |this, _, window, cx| {
                        match action {
                            CardAction::Pin | CardAction::Unpin => {
                                this.state.set_pinned(&id, action == CardAction::Pin);
                                this.save_state();
                            }
                            CardAction::Rename => this.rename_tab(&id),
                            CardAction::RemoveFromTabGroup => this.join_group(id.clone(), None),
                            CardAction::MoveToNewWindow => {
                                this.transfer_tabs(vec![id.clone()], None, window, cx);
                            }
                            CardAction::NewThreadInWorktree => {
                                if let Some(chat) = &chat_content {
                                    this.new_thread_in_worktree(chat);
                                }
                            }
                            CardAction::RemoveWorktree => {
                                if let Some(chat) = chat_content.clone() {
                                    this.remove_worktree_flow(
                                        chat,
                                        Some(WorkspaceMutation::RemoveTab { tab_id: id.clone() }),
                                        false,
                                        cx,
                                    );
                                }
                            }
                            CardAction::Close => this.close_work(
                                WorkspaceMutation::RemoveTab { tab_id: id.clone() },
                                "Close this tab and end every process in its panes?",
                                "Close tab",
                                window,
                                cx,
                            ),
                            CardAction::CopyPath
                            | CardAction::CopyThreadId
                            | CardAction::MoveToWorkspace
                            | CardAction::AddToTabGroup => {}
                        }
                        cx.notify();
                    }),
                )
                .icon(action.icon())
                .disabled_because(reason)
                .into()
            }
        });
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// Move to workspace's rows: every other workspace, then New workspace….
    fn move_to_workspace_entries(
        &self,
        id: &TabId,
        session: &SessionId,
        cx: &Context<Self>,
    ) -> Vec<MenuEntry> {
        let mut entries: Vec<MenuEntry> = self
            .workspace
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .filter(|other| &other.id != session)
            .map(|other| {
                let (tab, target) = (id.clone(), other.id.clone());
                menu_item(
                    other.label.clone(),
                    cx.listener(move |this, _, _, cx| {
                        this.move_tab_to_workspace(&tab, &target);
                        cx.notify();
                    }),
                )
                .into()
            })
            .collect();
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        let tab = id.clone();
        entries.push(
            menu_item(
                "New workspace…",
                cx.listener(move |this, _, window, cx| {
                    this.new_workspace(vec![tab.clone()], window, cx);
                }),
            )
            .icon(IconName::Plus)
            .into(),
        );
        entries
    }

    /// The project heading menu's Group submenu: New group…, the groups to join with
    /// this project's own checked, and leaving its group.
    fn project_group_entries(&self, project: Project, cx: &Context<Self>) -> MenuEntry {
        let current = self
            .project_settings(&project)
            .and_then(|settings| settings.group.clone());
        let new_project = project.clone();
        let mut entries: Vec<MenuEntry> = vec![
            menu_item(
                "New group…",
                cx.listener(move |this, _, _, cx| {
                    this.open_overlay(
                        Overlay::Text {
                            purpose: TextPurpose::NewProjectGroup(new_project.clone()),
                            title: "New project group",
                        },
                        "",
                    );
                    cx.notify();
                }),
            )
            .icon(IconName::FolderPlus)
            .into(),
        ];
        for group in self.project_groups() {
            let join = group.clone();
            let target = project.clone();
            let checked = current.as_deref() == Some(group.as_str());
            entries.push(
                menu_item(
                    group,
                    cx.listener(move |this, _, _, cx| {
                        this.set_project_group(&target, Some(join.clone()), cx);
                        cx.notify();
                    }),
                )
                .checked(checked)
                .into(),
            );
        }
        if current.is_some() {
            let leave = project.clone();
            entries.push(MenuEntry::Separator);
            entries.push(
                menu_item(
                    "Remove from group",
                    cx.listener(move |this, _, _, cx| {
                        this.set_project_group(&leave, None, cx);
                        cx.notify();
                    }),
                )
                .icon(IconName::X)
                .into(),
            );
        }
        controls::submenu_with_icon(IconName::FolderOpen, "Group", entries)
    }

    /// Project actions keep the workspace selection separate from the project folder.
    fn open_project_menu(
        &mut self,
        project: Project,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.state.selected_session(workspace))
            .map(|session| session.id.clone());
        let rows = project_menu_rows(session.is_some());
        let mut entries = menu_entries(rows, |action, reason| {
            if action == ProjectAction::CopyPath {
                return copy_entry(action.label(), Some(project.root.clone()), reason);
            }
            let (session, project) = (session.clone(), project.clone());
            menu_item(
                action.label(),
                cx.listener(move |this, _, window, cx| {
                    match action {
                        ProjectAction::NewTerminal => {
                            if let Some(session) = &session {
                                this.new_project_terminal(session.clone(), &project);
                            }
                        }
                        ProjectAction::NewThread => {
                            if let Some(session) = &session {
                                this.new_project_thread(session.clone(), &project);
                            }
                        }
                        ProjectAction::Review => {
                            this.open_project_review(project.clone(), window, cx)
                        }
                        ProjectAction::Settings => this.open_project_settings(&project, window, cx),
                        ProjectAction::CopyPath => {}
                    }
                    cx.notify();
                }),
            )
            .icon(action.icon())
            .disabled_because(reason)
            .into()
        });
        // Tuck `Group ›` into the management group right before `Project settings…`.
        let insert_at = entries.len().saturating_sub(1);
        entries.insert(insert_at, self.project_group_entries(project, cx));
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// A new terminal tab of workspace `session` whose shell starts at `project`'s
    /// folder: in the project's WSL distribution for a WSL project, else with the shell
    /// Settings → General picks (WSL reaches a Windows folder by its drive).
    pub(super) fn new_project_terminal(&mut self, session: SessionId, project: &Project) {
        use compi_protocol::{ContentEnvironment, WindowsShell};
        let distribution = match &project.environment {
            ContentEnvironment::Wsl { distribution } => Some(distribution.clone()),
            ContentEnvironment::Host => None,
        };
        self.mutate_with_launch(
            WorkspaceMutation::CreateTab {
                session_id: session,
                label: String::new(),
                cols: self.terminal_cols,
                rows: self.terminal_rows,
                working_directory: Some(project.root.clone()),
            },
            true,
            |launch| {
                if let Some(distribution) = distribution {
                    let profile = &mut launch.profile;
                    if profile.windows_shell.for_directory(Some(&project.root)) != WindowsShell::Wsl
                    {
                        profile.executable = None;
                        profile.args.clear();
                    }
                    profile.windows_shell = WindowsShell::Wsl;
                    profile.distribution = Some(distribution);
                }
            },
        );
    }

    /// New thread here: a chat at the project's root with the agent its new threads
    /// start with, in a new tab of workspace `session`.
    pub(super) fn new_project_thread(&mut self, session: SessionId, project: &Project) {
        let harness = self.new_thread_agent(Some(project));
        let chat = crate::chat::new_chat(
            harness,
            project.environment.clone(),
            project.root.clone(),
            self.config.chat_prefer(harness),
        );
        self.mutate(
            WorkspaceMutation::CreateContentTab {
                session_id: session,
                label: String::new(),
                content: PaneContent::Chat(chat),
            },
            true,
        );
    }

    pub(super) fn render_sidebar(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let comfy = self.comfy();
        let context = self.command_context(cx);
        let rows = self.render_sidebar_rows(cx);
        // A folding heading's or card's room moves each frame; this draw is the sidebar view's.
        if self.folds_moving(Instant::now()) {
            window.request_animation_frame();
        }
        div()
            .w(px(self.sidebar_full_extent()))
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .h_full()
            .flex_none()
            .flex()
            // Comfy: an island inset by the gutter on the canvas behind the panes.
            .when(comfy, |sidebar| {
                sidebar
                    .relative()
                    .pl(px(PANE_GUTTER))
                    .py(px(PANE_GUTTER))
                    .child(self.comfy_canvas(|bounds| {
                        let gutter = px(PANE_GUTTER);
                        vec![Bounds::new(
                            point(bounds.left() + gutter, bounds.top() + gutter),
                            size(
                                bounds.size.width - gutter,
                                bounds.size.height - gutter * 2.0,
                            ),
                        )]
                    }))
            })
            .child(
                div()
                    .w(px(self.sidebar_full_extent()
                        - if comfy {
                            PANE_GUTTER
                        } else {
                            self.seam_width()
                        }))
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(comfy, |island| {
                        island
                            .rounded(px(PANE_RADIUS))
                            .border_1()
                            .border_color(color(colors.line_strong()).opacity(0.90))
                    })
                    .bg(color(colors.background).opacity(if self.glass {
                        GLASS_SURFACE_OPACITY
                    } else {
                        1.0
                    }))
                    .child(self.render_sidebar_search(&context, cx))
                    .child(
                        // The list scrolls inside a still frame, which its wheel glide covers.
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("workspace-sidebar-list")
                                    .flex_1()
                                    .min_h_0()
                                    .pb_2()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.sidebar.scroll)
                                    .on_drag_move(cx.listener(
                                        |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                                            this.leave_card_drop(event, cx);
                                        },
                                    ))
                                    .on_drop(cx.listener(|this, drag: &CardDrag, _, cx| {
                                        this.drop_card(drag, cx);
                                        cx.stop_propagation();
                                    }))
                                    .on_drag_move(cx.listener(
                                        |this, event: &DragMoveEvent<ProjectDrag>, _, cx| {
                                            this.leave_project_drop(event, cx);
                                        },
                                    ))
                                    .on_drop(cx.listener(|this, drag: &ProjectDrag, _, cx| {
                                        this.drop_project(drag, cx);
                                        cx.stop_propagation();
                                    }))
                                    .children(rows),
                            )
                            .child(self.sidebar.glide.element(&self.sidebar.scroll)),
                    )
                    .children(self.render_whats_new_card(cx))
                    .child(self.render_sidebar_footer(&context, window, cx)),
            )
            .when(!comfy, |sidebar| {
                sidebar.child(
                    // One device pixel of seam; the transparent grab zone extends into the
                    // sidebar's padding so the seam stays easy to drag.
                    div()
                        .w(px(self.seam_width()))
                        .h_full()
                        .relative()
                        .bg(color(colors.border))
                        .child({
                            let on_down = cx.listener(Self::on_sidebar_divider_down);
                            let rest = if self.sidebar_drag {
                                colors.muted
                            } else {
                                controls::CLEAR
                            };
                            let line = self.seam_width();
                            controls::hover_fade("sidebar-seam", move |fade, _, _| {
                                div()
                                    .id("sidebar-divider")
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w(px(SEAM_GRAB))
                                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .right_0()
                                            .w(px(line))
                                            .bg(color(fade.mix(rest, colors.muted, colors.muted))),
                                    )
                                    .on_mouse_down(MouseButton::Left, on_down)
                            })
                        }),
                )
            })
            .into_any_element()
    }

    /// The search, then New workspace, New tab and New thread.
    fn render_sidebar_search(
        &self,
        context: &commands::CommandContext,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let add_project_reason = self.workspace.is_none().then_some("Not connected");
        div()
            .flex_none()
            .px_2()
            .pt_2()
            .pb_1()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // Typing here never reaches a shell.
                    .on_key_down(|_, _, cx| cx.stop_propagation())
                    .child(
                        Input::new(&self.sidebar.search)
                            .appearance(true)
                            .cleanable(true)
                            .with_size(gpui_component::Size::Small)
                            .prefix(controls::glyph(IconName::Search, muted)),
                    ),
            )
            .child(
                self.sidebar_button_face(
                    "sidebar-add-project",
                    IconName::FolderPlus,
                    "Add project…".to_owned(),
                    add_project_reason,
                    false,
                    false,
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(add_project_reason.is_none(), |button| {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        this.open_add_project(false, window, cx);
                        cx.stop_propagation();
                    }))
                }),
            )
            .child(self.sidebar_command(
                "sidebar-new-tab",
                IconName::SquareTerminal,
                "New terminal tab",
                Command::NewTerminalTab,
                false,
                context,
                cx,
            ))
            .child(self.sidebar_command(
                "sidebar-new-thread",
                IconName::MessageSquarePlus,
                "New thread",
                Command::OpenChat,
                false,
                context,
                cx,
            ))
    }

    /// Settings, Commands, Appearance, Changes and Monitor, then the update button, as
    /// equal cells across the sidebar.
    fn render_sidebar_footer(
        &self,
        context: &commands::CommandContext,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = *self.colors();
        let appearance_open = self.popup == Some(Popup::QuickAppearance);
        div()
            .flex_none()
            .px_1()
            .py_1()
            .flex()
            .items_center()
            .gap_0p5()
            .border_t_1()
            .border_color(color(colors.border))
            .child(self.sidebar_command(
                "settings-sidebar",
                IconName::Settings,
                "Settings",
                Command::OpenSettings,
                true,
                context,
                cx,
            ))
            .child(self.sidebar_command(
                "workspace-actions",
                IconName::Command,
                "Commands",
                Command::OpenPalette,
                true,
                context,
                cx,
            ))
            .child(
                div().flex_1().min_w_0().flex().flex_col().child(
                    self.render_quick_appearance(
                        "quick-appearance",
                        self.sidebar_button_face(
                            "appearance-sidebar",
                            IconName::Palette,
                            self.command_title("Appearance", Command::OpenQuickAppearance),
                            None,
                            appearance_open,
                            true,
                        )
                        .into_any_element(),
                        Anchor::BottomLeft,
                        true,
                        window,
                        cx,
                    ),
                ),
            )
            .child(self.sidebar_command(
                "changes-sidebar",
                IconName::FileDiff,
                "Changes",
                Command::ShowChanges,
                true,
                context,
                cx,
            ))
            .child(self.sidebar_command(
                "monitor-sidebar",
                IconName::Gauge,
                "Monitor",
                Command::OpenMonitor,
                true,
                context,
                cx,
            ))
            .children(self.render_update_button(cx).map(|button| {
                div()
                    .flex_1()
                    .min_w_0()
                    .h(ui_rems(HEIGHT_TOOLBAR))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(button)
            }))
    }

    /// `label`, with `command`'s shortcut when it has one.
    fn command_title(&self, label: &str, command: Command) -> String {
        match self.configured_shortcut(command) {
            Some(shortcut) => format!("{label} · {}", controls::key_label(shortcut)),
            None => label.to_owned(),
        }
    }

    /// An icon button of the sidebar, without its click: also a popover's trigger. A
    /// `cell` is one of the bottom row's equal buttons, with a larger icon.
    fn sidebar_button_face(
        &self,
        id: &'static str,
        icon: IconName,
        title: String,
        reason: Option<&'static str>,
        active: bool,
        cell: bool,
    ) -> Stateful<Div> {
        let colors = *self.colors();
        let disabled = reason.is_some();
        // Open (its popover showing): filled `selected`, its icon in the text color.
        let tint = if active {
            colors.foreground
        } else {
            modal_text_color(colors.muted, &colors)
        };
        // The bottom row's cells carry a mark-sized icon; the top row's buttons a glyph.
        let glyph = if cell {
            gpui_component::Icon::new(icon)
                .size(ui_rems(ICON_MARK))
                .text_color(color(tint))
        } else {
            controls::glyph(icon, color(tint))
        };
        let (rest, hover) = if active {
            (colors.selected, colors.selected)
        } else {
            (controls::CLEAR, colors.surface_hover)
        };
        div()
            .id(id)
            .relative()
            .when(cell, |button| {
                button
                    .flex_1()
                    .min_w_0()
                    .w_full()
                    .h(ui_rems(HEIGHT_TOOLBAR))
            })
            .when(!cell, |button| {
                button.flex_none().size(ui_rems(HEIGHT_CONTROL))
            })
            .rounded(ui_rems(RADIUS_CONTROL))
            .flex()
            .items_center()
            .justify_center()
            .child(
                controls::hover_fill("hover", rest, hover, colors.pressed)
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .inert(disabled),
            )
            .when(disabled, |button| button.opacity(OPACITY_DISABLED))
            .when(!disabled, |button| button.cursor_pointer())
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(title, reason.map(Into::into), None))
            .child(glyph)
    }

    /// An icon button running `command`, named `label` in its tooltip with its shortcut,
    /// or why it cannot run; a `cell` of the bottom row or a button of the top one.
    #[allow(clippy::too_many_arguments)]
    fn sidebar_command(
        &self,
        id: &'static str,
        icon: IconName,
        label: &str,
        command: Command,
        cell: bool,
        context: &commands::CommandContext,
        cx: &Context<Self>,
    ) -> AnyElement {
        let reason = command.disabled_reason(context);
        self.sidebar_button_face(
            id,
            icon,
            self.command_title(label, command),
            reason,
            false,
            cell,
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(reason.is_none(), |button| {
            button.on_click(cx.listener(move |this, _, window, cx| {
                this.execute(command, window, cx);
                cx.stop_propagation();
            }))
        })
        .into_any_element()
    }

    /// Bring the added (or already saved) project into view without starting work.
    pub(super) fn reveal_sidebar_project(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_sidebar_search(window, cx);
        let sections = self.sidebar_sections();
        if let Some(group) = sections
            .iter()
            .find(|section| section.project == *project)
            .and_then(|section| section.group.clone())
            && self.state.group_folded(&group)
        {
            self.toggle_project_group_fold(&group);
        }
        if self.state.project_folded(Some(project)) {
            self.toggle_project_fold(Some(project));
        }
        // A second read: the rows are counted as they will show, unfolded.
        let sections = self.sidebar_sections();
        let mut row = 0;
        let mut group: Option<&str> = None;
        for section in sections.iter() {
            if heads_group(section, group) {
                group = section.group.as_deref();
                row += 1;
            }
            if section.project == *project {
                let scroll = self.sidebar.scroll.clone();
                // Once the unfolded rows are laid out; the sidebar's view draws the
                // scroll, as no notify of the window reaches it then.
                let view = self.regions.sidebar.entity_id();
                window.on_next_frame(move |_, cx| {
                    scroll.scroll_to_item(row);
                    cx.notify(view);
                });
                break;
            }
            if section.group_folded {
                continue;
            }
            row += 1 + if section.folded {
                0
            } else {
                section.cards.len()
            };
        }
        cx.notify();
    }

    fn render_sidebar_rows(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let colors = *self.colors();
        let sections = self.sidebar_sections();
        let now = now_ms();
        let mut rows = Vec::new();
        let mut shown = 0;
        if sections.is_empty() {
            rows.push(
                controls::empty_state(
                    if searching(&self.sidebar.query) {
                        "No matches"
                    } else {
                        "No projects or open tabs"
                    },
                    None,
                    cx,
                )
                .h_auto()
                .py_2()
                .into_any_element(),
            );
        }
        let drop = self.card_drop(cx).cloned();
        let project_line = self.project_drop_line(cx).cloned();
        let onto = self.project_drop_onto(cx).cloned();
        let count = sections.len();
        // How many projects each group holds, for its heading's count while folded.
        let mut group_projects: HashMap<String, usize> = HashMap::new();
        for section in sections.iter() {
            if let Some(group) = section.group.as_deref() {
                *group_projects.entry(group.to_owned()).or_default() += 1;
            }
        }
        let instant = Instant::now();
        self.sync_card_rooms(&sections, instant);
        // Ids for the rows, which rooms hold apart from `rows`.
        let mut ids = rows.len();
        // Ids for cards drawn only while a fold plays, apart from the shown cards'.
        let mut folding = 1usize << 20;
        let mut group: Option<String> = None;
        // The current group's room under its heading: its group, key, fold progress
        // and rows.
        let mut room: Option<(String, u64, Option<f32>, Vec<AnyElement>)> = None;
        for (at, section) in sections.iter().enumerate() {
            if room
                .as_ref()
                .is_some_and(|(name, ..)| section.group.as_ref() != Some(name))
                && let Some((_, key, progress, inner)) = room.take()
            {
                rows.push(self.fold_room(key, progress, inner));
            }
            if heads_group(section, group.as_deref()) {
                let name = section.group.clone().unwrap_or_default();
                group = Some(name.clone());
                let projects = group_projects.get(name.as_str()).copied().unwrap_or(1);
                rows.push(
                    self.render_group_header(ids, &name, projects, section.group_folded, cx)
                        .into_any_element(),
                );
                ids += 1;
                let key = group_room(&name);
                room = Some((name, key, self.fold_progress(key, instant), Vec::new()));
            }
            let group_progress = room.as_ref().and_then(|(_, _, progress, _)| *progress);
            // A folded group's projects are drawn only while its room closes or opens.
            if section.group_folded && group_progress.is_none() {
                continue;
            }
            let out = match &mut room {
                Some((_, _, _, inner)) => inner,
                None => &mut rows,
            };
            let target = drop.as_ref().filter(|drop| drop.project == section.project);
            // A dragged heading's line sits on the heading its project lands before, or
            // under the list's last row.
            let last = at + 1 == count && project_line == Some(ProjectLine::Last);
            let cards_shown = !section.folded && !section.cards.is_empty();
            let header_line = match &project_line {
                Some(ProjectLine::Before(project)) if *project == section.project => Some(false),
                _ => (last && !cards_shown).then_some(true),
            };
            out.push(
                self.render_project_header(
                    ids,
                    section,
                    target.is_some_and(|drop| drop.joins)
                        || onto.as_ref() == Some(&section.project),
                    header_line,
                    cx,
                )
                .into_any_element(),
            );
            ids += 1;
            // In a folding group, the cards stand as the project's own fold leaves them.
            let folded = if section.group_folded {
                self.state.project_folded(Some(&section.project))
            } else {
                section.folded
            };
            let key = project_room(Some(&section.project));
            let progress = self.fold_progress(key, instant);
            let has_leaving = self.has_leaving_cards(&section.project);
            if (section.cards.is_empty() && !has_leaving) || (folded && progress.is_none()) {
                continue;
            }
            // Only cards shown at rest count for the list's keys and numbers.
            let counted = !section.folded;
            let order: Vec<TabId> = section.cards.iter().map(|card| card.tab.clone()).collect();
            let mut cards = Vec::with_capacity(section.cards.len());
            cards.extend(self.leaving_card_spacers(&section.project, None, instant));
            for (index, card) in section.cards.iter().enumerate() {
                let highlighted = counted && self.sidebar.highlight == Some(shown);
                let next = order.get(index + 1).cloned();
                // The line sits on the card a drop lands before, or under the last one.
                let line = target
                    .and_then(|drop| match &drop.before {
                        Some(before) if *before == card.tab => Some(false),
                        None if next.is_none() => Some(true),
                        _ => None,
                    })
                    .or((last && next.is_none()).then_some(true));
                let place = CardPlace {
                    section: section.project.clone(),
                    next,
                    line,
                };
                let id = if counted {
                    shown += 1;
                    shown - 1
                } else {
                    folding += 1;
                    folding
                };
                let rendered = self.render_card(id, card, highlighted, place, now, cx);
                cards.push(self.card_slot(&card.tab, rendered, instant));
                cards.extend(self.leaving_card_spacers(&section.project, Some(&card.tab), instant));
            }
            out.push(self.fold_room(key, progress, cards));
        }
        if let Some((_, key, progress, inner)) = room.take() {
            rows.push(self.fold_room(key, progress, inner));
        }
        if let Some(rename) = &self.sidebar.rename {
            rows.push(
                div()
                    .id("sidebar-new-workspace-label")
                    .mx_2()
                    .mt_2()
                    .px_1()
                    .py_1()
                    .flex()
                    .items_center()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(colors.foreground))
                    .child(self.render_label_input(rename, cx))
                    .into_any_element(),
            );
        }
        rows
    }

    /// The field renaming a workspace's label, or once confirmed, the name it is
    /// getting.
    fn render_label_input(&self, rename: &LabelRename, cx: &Context<Self>) -> AnyElement {
        if rename.committed {
            return div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(rename.input.read(cx).value())
                .into_any_element();
        }
        // The window keeps typing here from the shell (`sidebar_has_keyboard`); a key
        // listener stopping keys would keep them from the field too.
        div()
            .flex_1()
            .min_w_0()
            .child(
                Input::new(&rename.input)
                    .appearance(true)
                    .with_size(gpui_component::Size::Small),
            )
            .into_any_element()
    }

    /// The heading over a group's project headings: its name, how many projects it
    /// holds, and a chevron. Click folds or unfolds the group; right-click opens its
    /// menu.
    fn render_group_header(
        &self,
        row: usize,
        group: &str,
        projects: usize,
        folded: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let colors = *self.colors();
        let muted = modal_text_color(colors.muted, &colors);
        let fold = group.to_owned();
        let menu = group.to_owned();
        let sidebar_right = self.sidebar_full_extent();
        let tooltip = controls::tooltip_card_beside_x(
            sidebar_right,
            controls::TooltipCard {
                leading: Some(controls::TooltipIcon::Glyph(IconName::ListTree)),
                title: group.to_owned().into(),
                badge: None,
                rows: vec![controls::TooltipRow::new(
                    None,
                    if folded {
                        "Click to unfold this group"
                    } else {
                        "Click to fold this group"
                    },
                )],
            },
        );
        div()
            .id(("sidebar-group", row))
            .relative()
            .mx_2()
            // Room between one group and the heading before it.
            .mt(ui_rems(if row == 0 { LIST_TOP } else { SECTION_GAP }))
            .px_2p5()
            .h(ui_rems(HEIGHT_ROW))
            .rounded(ui_rems(RADIUS_CARD))
            .flex()
            .items_center()
            .gap_2()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(if folded { muted } else { colors.foreground }))
            .cursor_pointer()
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(ui_rems(RADIUS_CARD)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_project_group_fold(&fold);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_project_group_menu(menu.clone(), event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .when(self.context_menu.is_none(), |header| {
                header
                    .tooltip_show_delay(controls::tooltip_delay())
                    .tooltip(tooltip)
            })
            .child(controls::glyph(IconName::ListTree, color(muted)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(group.to_owned()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(color(muted))
                    .child(projects.to_string()),
            )
            .child(controls::glyph(
                if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                },
                color(muted),
            ))
    }

    /// A group heading's menu: rename the group, or turn its projects loose.
    fn open_project_group_menu(
        &mut self,
        group: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rename = group.clone();
        let ungroup = group.clone();
        let entries: Vec<MenuEntry> = vec![
            menu_item(
                "Rename group…",
                cx.listener(move |this, _, _, cx| {
                    this.open_overlay(
                        Overlay::Text {
                            purpose: TextPurpose::RenameProjectGroup(rename.clone()),
                            title: "Rename project group",
                        },
                        &rename,
                    );
                    cx.notify();
                }),
            )
            .into(),
            menu_item(
                "Ungroup projects",
                cx.listener(move |this, _, _, cx| {
                    this.rename_project_group(&ungroup, "", cx);
                    cx.notify();
                }),
            )
            .into(),
        ];
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// A saved project (even before a tab is open), or the Loose tabs section. While a
    /// card from another section is dragged over it, `drop_target` lights it; while a
    /// heading is dragged, `line` marks a dragged project landing over it (`false`) or
    /// under it (`true`).
    fn render_project_header(
        &self,
        row: usize,
        section: &ProjectSection,
        drop_target: bool,
        line: Option<bool>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = modal_text_color(colors.muted, &colors);
        let icon = self.project_icon(Some(&section.project), ICON_MARK);
        let name = self.project_name(&section.project);
        let sidebar_right = self.sidebar_full_extent();
        let tooltip = controls::tooltip_card_beside_x(
            sidebar_right,
            controls::TooltipCard {
                leading: Some(controls::TooltipIcon::Glyph(IconName::Folder)),
                title: name.clone().into(),
                badge: section.state().filter(|_| section.folded).map(|state| {
                    (
                        crate::program_status::state_label(state).into(),
                        self.program_state_color(state),
                    )
                }),
                rows: vec![controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(IconName::Folder)),
                    super::chat::folder_label(&section.project.root),
                )],
            },
        );
        let dot = section.state().filter(|_| section.folded).map(|state| {
            let state_rgb = self.program_state_color(state);
            let active_rows: Vec<controls::TooltipRow> = section
                .cards
                .iter()
                .filter_map(|card| {
                    let card_state = card.state?;
                    let card_rgb = self.program_state_color(card_state);
                    Some(controls::TooltipRow::new(
                        Some(controls::TooltipIcon::Dot(card_rgb)),
                        format!(
                            "{} · {}",
                            card.title,
                            crate::program_status::state_label(card_state)
                        ),
                    ))
                })
                .take(4)
                .collect();
            let status_card = controls::TooltipCard {
                leading: Some(controls::TooltipIcon::Dot(state_rgb)),
                title: crate::program_status::state_label(state).into(),
                badge: None,
                rows: active_rows,
            };
            div()
                .id(("sidebar-project-status", row))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(controls::status_indicator(state, color(state_rgb)))
                .tooltip_show_delay(controls::tooltip_delay())
                .tooltip(controls::tooltip_card_beside_x(sidebar_right, status_card))
        });
        let fold_project = section.project.clone();
        let menu_project = section.project.clone();
        let drop_project = section.project.clone();
        let over_project = section.project.clone();
        let dragged = self.project_drag(&section.project);
        let active_session = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.state.selected_session(workspace))
            .map(|session| session.id.clone());
        let no_workspace = active_session
            .is_none()
            .then_some("Open a workspace first");
        let thread_project = section.project.clone();
        let thread_session = active_session.clone();
        let quick_thread = controls::icon_button(
            ("sidebar-project-new-thread", row),
            IconName::MessageSquarePlus,
            "New thread here",
        )
        .disabled_because(no_workspace)
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(session) = &thread_session {
                this.new_project_thread(session.clone(), &thread_project);
                cx.notify();
            }
            cx.stop_propagation();
        }));
        let term_project = section.project.clone();
        let term_session = active_session;
        let quick_terminal = controls::icon_button(
            ("sidebar-project-new-terminal", row),
            IconName::SquareTerminal,
            "New terminal here",
        )
        .disabled_because(no_workspace)
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(session) = &term_session {
                this.new_project_terminal(session.clone(), &term_project);
                cx.notify();
            }
            cx.stop_propagation();
        }));
        let actions_project = section.project.clone();
        let actions_button = controls::icon_button(
            ("sidebar-project-actions", row),
            IconName::Ellipsis,
            "Project actions",
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // Open beside the sidebar seam so the menu never covers the header or cards.
            let y = (event.position().y - px(10.0)).max(px(CHROME_HEIGHT + 6.0));
            let pos = Point::new(px(sidebar_right + 6.0), y);
            this.open_project_menu(actions_project.clone(), pos, window, cx);
            cx.stop_propagation();
        }));
        let has_cards = !section.cards.is_empty();
        let folded = section.folded;
        let count_text = (folded && has_cards).then(|| section.cards.len().to_string());
        let hover_bg = color(colors.surface_hover);
        let row_shell = div()
            .id(("sidebar-project", row))
            .relative()
            .mx_2()
            // Room between one project's cards and the next heading.
            .mt(ui_rems(if row == 0 { LIST_TOP } else { SECTION_GAP }))
            .px_2p5()
            .h(ui_rems(HEIGHT_ROW))
            .rounded(ui_rems(RADIUS_CARD))
            .flex()
            .items_center()
            .gap_2()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(if folded { muted } else { colors.foreground }))
            .when(has_cards, |header| {
                header
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_project_fold(Some(&fold_project));
                        cx.notify();
                    }))
            })
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(ui_rems(RADIUS_CARD)),
            )
            // A card dragged over the heading lands in its project: the drop target.
            .when(drop_target, |header| {
                header.border_1().border_color(color(colors.accent))
            })
            // A card dropped on the heading joins the section at its end.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    this.hover_card_drop(event, drop_project.clone(), None, cx);
                }),
            )
            // Dragging the heading moves the project among the others.
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<ProjectDrag>, _, cx| {
                    this.hover_project_drop(event, &over_project, cx);
                }),
            )
            .children(line.map(|bottom| self.card_drop_line(bottom)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_project_menu(menu_project.clone(), event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .when(self.context_menu.is_none(), |header| {
                header
                    .tooltip_show_delay(controls::tooltip_delay())
                    .tooltip(tooltip)
            })
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(name),
            )
            .children(dot)
            .children(count_text.map(|count| {
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(color(muted))
                    .child(count)
            }))
            .when(has_cards, |header| {
                header.child(controls::glyph(
                    if folded {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    },
                    color(muted),
                ))
            });
        controls::hover_fade(("sidebar-project-fade", row), move |fade, _, _| {
            row_shell
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(28.0))
                        .flex()
                        .items_center()
                        .opacity(fade.hover)
                        .when(fade.hover == 0.0, |strip| strip.invisible())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .pl_1()
                                .rounded(ui_rems(RADIUS_CONTROL))
                                .bg(hover_bg)
                                .child(quick_thread)
                                .child(quick_terminal),
                        ),
                )
                .child(actions_button)
        })
        .into_any_element()
    }

    fn render_card(
        &self,
        index: usize,
        card: &SidebarCard,
        highlighted: bool,
        place: CardPlace,
        now: u64,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let (open, rename) = (card.tab.clone(), card.tab.clone());
        let (menu_tab, menu_session) = (card.tab.clone(), card.session.clone());
        let dragged = self.card_drag(card);
        let CardPlace {
            section,
            next,
            line,
        } = place;
        let this_card = card.tab.clone();
        // Its kind leads the line: the agent's mark for a thread, else a terminal.
        let kind = if let Some(harness) = card.chat {
            img(super::chat::harness_mark(harness))
                .flex_none()
                .size(ui_rems(ICON_MARK))
                .into_any_element()
        } else {
            controls::glyph(IconName::SquareTerminal, muted).into_any_element()
        };
        let sidebar_right = self.sidebar_full_extent();
        let dot = card.state.map(|state| {
            let state_rgb = self.program_state_color(state);
            let label = crate::program_status::state_label(state);
            let detail_rows: Vec<controls::TooltipRow> = self
                .tab_by_id(&card.tab)
                .map(|tab| self.tab_program_detail(tab))
                .unwrap_or_default()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case(label))
                .take(4)
                .map(|line| {
                    controls::TooltipRow::new(
                        Some(controls::TooltipIcon::Dot(state_rgb)),
                        line.to_owned(),
                    )
                })
                .collect();
            let status_card = controls::TooltipCard {
                leading: Some(controls::TooltipIcon::Dot(state_rgb)),
                title: label.into(),
                badge: None,
                rows: detail_rows,
            };
            div()
                .id(("sidebar-card-status", index))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(controls::status_indicator(state, color(state_rgb)))
                .tooltip_show_delay(controls::tooltip_delay())
                .tooltip(controls::tooltip_card_beside_x(sidebar_right, status_card))
        });
        let hover_badge = card
            .state
            .map(|state| {
                (
                    crate::program_status::state_label(state),
                    self.program_state_color(state),
                )
            })
            .or_else(|| card.draft.then_some(("Draft", colors.muted)));
        let hover_leading = card
            .chat
            .map(|harness| controls::TooltipIcon::Image(super::chat::harness_mark(harness)))
            .unwrap_or(controls::TooltipIcon::Glyph(IconName::SquareTerminal));
        let hover_card = sidebar_card_tooltip_card(
            hover_leading,
            &card.title,
            hover_badge,
            &card.panes,
            &self.project_name(&card.project),
            &card.project.root,
            card.folder.as_deref(),
            card.worktree.as_deref(),
            card.pinned,
            card.hidden,
        );
        let tooltip = self
            .context_menu
            .is_none()
            .then(|| controls::tooltip_card_beside_x(sidebar_right, hover_card));
        // The title has the card's whole width on its own line; the model, worktree,
        // count, note and status follow, muted, on the line under it. A card with only
        // a count, note or status keeps them beside its title on one line.
        let model = card.model.as_ref().map(|model| {
            let provider = model
                .group
                .as_deref()
                .or_else(|| model.value.split_once('/').map(|(provider, _)| provider));
            let mark =
                crate::gui::model_icons::for_model(&model.value, &model.name).or_else(|| {
                    match provider {
                        Some(provider) => crate::gui::model_icons::for_provider(provider),
                        None => card
                            .chat
                            .filter(|harness| harness.entry().own_models)
                            .and_then(crate::gui::model_icons::for_harness),
                    }
                });
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .children(mark.map(|path| svg().path(path).flex_none().size(ui_rems(ICON_GLYPH))))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(model.name.clone()),
                )
                .into_any_element()
        });
        let worktree = card.worktree.as_ref().map(|branch| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(controls::glyph(IconName::GitBranch, muted))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(branch.clone()),
                )
                .into_any_element()
        });
        let meta: Vec<AnyElement> = model.into_iter().chain(worktree).collect();
        let trailing: Vec<AnyElement> = card
            .count
            .clone()
            .map(|count| div().child(count).into_any_element())
            .into_iter()
            .chain(card_note(card, now).map(|note| {
                div()
                    .when(card.draft, |shown| shown.italic())
                    .child(note)
                    .into_any_element()
            }))
            .chain(dot.map(IntoElement::into_any_element))
            .collect();
        let trailing = (!trailing.is_empty()).then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(muted)
                .children(trailing)
        });
        let (title_trailing, meta_trailing) = if meta.is_empty() {
            (trailing, None)
        } else {
            (None, trailing)
        };
        // A mark-wide column, so the second line starts under the title.
        let lead = |child: Option<AnyElement>| {
            div()
                .flex_none()
                .w(ui_rems(ICON_MARK))
                .flex()
                .justify_center()
                .children(child)
        };
        // Selected and picked (Shift or Ctrl click) cards are filled; the card the
        // keyboard is on is edged in the accent. The edge is always drawn so the
        // highlight does not move the card's content.
        let selected = card.selected || self.tab_pick.contains(&card.tab);
        let row = div()
            .id(("sidebar-card", index))
            .relative()
            .px_2()
            .py_2()
            .rounded(ui_rems(RADIUS_CARD))
            .flex()
            .flex_col()
            .gap_0p5()
            .text_color(color(if card.hidden {
                modal_text_color(colors.muted, &colors)
            } else {
                colors.foreground
            }))
            .border_1()
            .border_color(if highlighted {
                color(colors.accent)
            } else if selected {
                color(colors.line())
            } else {
                gpui::transparent_black()
            })
            .when(selected, |row| {
                row.shadow(controls::selected_shadow(colors.is_dark()))
            })
            .child({
                let rest = if selected {
                    colors.raised()
                } else {
                    controls::CLEAR
                };
                let hover = if selected {
                    colors.raised()
                } else {
                    colors.surface_hover
                };
                // Inside the edge, which is always drawn.
                controls::hover_fill("hover", rest, hover, colors.pressed)
                    .rounded(ui_rems(RADIUS_CARD - 1.0))
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let modifiers = event.modifiers();
                let (shift, toggle) = (modifiers.shift, modifiers.control || modifiers.platform);
                if shift || toggle {
                    // Picking only: the card is not opened.
                    let order = this.sidebar_tab_order();
                    this.pick_click(&order, &open, shift, toggle);
                    cx.notify();
                    return;
                }
                this.open_card(open.clone(), window, cx);
                this.pick_click(&[], &open, false, false);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_card_menu(
                        menu_tab.clone(),
                        menu_session.clone(),
                        event.position,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            // Over its upper half a card lands before this one, over its lower half
            // before the next.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    let lower = event.event.position.y > event.bounds.center().y;
                    let before = if lower {
                        next.clone()
                    } else {
                        Some(this_card.clone())
                    };
                    this.hover_card_drop(event, section.clone(), before, cx);
                }),
            )
            .children(line.map(|bottom| self.card_drop_line(bottom)))
            .when_some(tooltip, |card, tooltip| {
                card.tooltip_show_delay(controls::tooltip_delay())
                    .tooltip(tooltip)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(lead(Some(kind)))
                    .child(
                        div()
                            .id(("sidebar-card-title", index))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .child(card.title.clone())
                            // A double click on the title renames the tab.
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                if event.click_count() >= 2 {
                                    this.rename_tab(&rename);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            })),
                    )
                    .children(title_trailing),
            )
            .when(!meta.is_empty(), |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child(lead(None))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap_2()
                                .children(meta),
                        )
                        .children(meta_trailing),
                )
            });
        // Indented under its project's heading, along a faint line from its icon: the
        // selected fill's tone, fainter than an edge.
        div()
            .relative()
            .pl(ui_rems(CARD_INDENT))
            .pr_2()
            .pb_0p5()
            .child(
                div()
                    .absolute()
                    .left(ui_rems(CARD_GUIDE_X))
                    .top_0()
                    .bottom_0()
                    .w(px(1.0))
                    .bg(color(colors.selected)),
            )
            .child(row)
            .into_any_element()
    }
}

/// Compact, icon-aligned hover card for a sidebar tab/thread:
/// strips any pane segment repeating `title` or the header status badge, pairs each pane
/// with its real model/terminal icon, shows worktree branch with a branch glyph, and
/// shortens filesystem paths.
#[allow(clippy::too_many_arguments)]
fn sidebar_card_tooltip_card(
    leading: controls::TooltipIcon,
    title: &str,
    badge: Option<(&'static str, u32)>,
    panes: &[PaneSummary],
    project_name: &str,
    project_root: &str,
    folder: Option<&str>,
    worktree: Option<&str>,
    pinned: bool,
    hidden: bool,
) -> controls::TooltipCard {
    let trimmed_title = title.trim();
    let badge_label = badge.map(|(label, _)| label);
    let mut rows: Vec<controls::TooltipRow> = Vec::new();
    let max_panes = 4;
    for pane in panes.iter().take(max_panes) {
        let cleaned: Vec<&str> = pane
            .line
            .split(" · ")
            .map(str::trim)
            .filter(|part| {
                !part.is_empty()
                    && !part.eq_ignore_ascii_case(trimmed_title)
                    && !(panes.len() == 1
                        && badge_label
                            .is_some_and(|label| part.eq_ignore_ascii_case(label)))
            })
            .collect();
        if !cleaned.is_empty() {
            rows.push(controls::TooltipRow::new(
                Some(pane.icon),
                cleaned.join(" · "),
            ));
        }
    }
    if panes.len() > max_panes {
        rows.push(controls::TooltipRow::new(
            None,
            format!("+{} more panes", panes.len() - max_panes),
        ));
    }
    if let Some(branch) = worktree.map(str::trim).filter(|branch| !branch.is_empty()) {
        rows.push(controls::TooltipRow::new(
            Some(controls::TooltipIcon::Glyph(IconName::GitBranch)),
            branch.to_owned(),
        ));
    }
    let mut meta: Vec<String> = Vec::new();
    if !project_name.trim().is_empty() {
        meta.push(project_name.trim().to_owned());
    }
    let location = folder.unwrap_or(project_root).trim();
    if !location.is_empty() {
        let short = super::chat::folder_label(location);
        if !short.is_empty() && !short.eq_ignore_ascii_case(project_name.trim()) {
            meta.push(short.to_string());
        }
    }
    if pinned {
        meta.push("Pinned".to_owned());
    }
    if hidden {
        meta.push("Hidden".to_owned());
    }
    if !meta.is_empty() {
        rows.push(controls::TooltipRow::new(
            Some(controls::TooltipIcon::Glyph(IconName::Folder)),
            meta.join(" · "),
        ));
    }
    controls::TooltipCard {
        leading: Some(leading),
        title: title.to_owned().into(),
        badge: badge.map(|(label, rgb)| (label.into(), rgb)),
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::ContentEnvironment;

    fn project(root: &str) -> Project {
        Project {
            environment: ContentEnvironment::Host,
            root: root.into(),
        }
    }

    #[test]
    fn a_folding_room_closes_from_its_measured_height() {
        let start = Instant::now();
        let mut room = FoldRoom::at(1.0);
        room.open.start_at(1.0, 0.0, start, false);
        let full = px(120.0);
        let at = |when| room_height(Some(full), room.open.value_at(when));
        assert_eq!(at(start), full);
        let mid = at(start + motion::layout() / 2);
        assert!(mid > px(0.0) && mid < px(60.0), "eases out: {mid:?}");
        assert_eq!(at(start + motion::layout()), px(0.0));
        // Never measured, it opens from nothing rather than a guess.
        assert_eq!(room_height(None, 0.5), px(0.0));
        // Snapped (reduced motion), it is folded at once.
        room.open.start_at(1.0, 0.0, start, true);
        assert_eq!(room.open.value_at(start), 0.0);
    }

    /// Home, in these tests.
    fn home() -> Project {
        project("/home/me")
    }

    fn tab_card(id: &str, project: &Project) -> SidebarCard {
        SidebarCard {
            tab: TabId::from(id),
            session: SessionId::new("s"),
            title: String::new(),
            folder: None,
            project: project.clone(),
            chat: None,
            model: None,
            worktree: None,
            draft: false,
            state: None,
            changed_ms: None,
            hidden: false,
            pinned: false,
            selected: false,
            panes: Vec::new(),
            count: None,
        }
    }

    #[test]
    fn a_card_counts_its_panes_by_kind_when_it_has_several() {
        use PaneKind::{Other, Terminal, Thread};
        assert_eq!(pane_count(&[Thread]), None);
        assert_eq!(pane_count(&[Thread, Thread]).as_deref(), Some("2 threads"));
        assert_eq!(
            pane_count(&[Terminal, Terminal]).as_deref(),
            Some("2 terminals")
        );
        assert_eq!(
            pane_count(&[Thread, Terminal, Other]).as_deref(),
            Some("3 panes")
        );
    }

    #[test]
    fn a_draft_card_says_draft_where_a_thread_says_its_age() {
        let now = 10 * 3_600_000;
        let mut card = SidebarCard {
            chat: Some(ChatHarness::Omp),
            changed_ms: Some(now - 2 * 3_600_000),
            ..tab_card("t1", &home())
        };
        assert_eq!(card_note(&card, now).as_deref(), Some("2h"));
        card.draft = true;
        assert_eq!(card_note(&card, now).as_deref(), Some("Draft"));
        card.changed_ms = None;
        assert_eq!(card_note(&card, now).as_deref(), Some("Draft"));
        card.draft = false;
        assert_eq!(card_note(&card, now), None);
    }

    fn targets<'a>(cards: impl Iterator<Item = &'a SidebarCard>) -> Vec<TabId> {
        cards.map(|card| card.tab.clone()).collect()
    }

    fn tab_targets(ids: &[&str]) -> Vec<TabId> {
        ids.iter().map(|id| TabId::from(*id)).collect()
    }

    fn session(id: &str, tabs: &[&str]) -> WorkspaceSession {
        WorkspaceSession {
            id: SessionId::from(id),
            label: id.into(),
            tabs: tabs
                .iter()
                .map(|tab| WorkspaceTab {
                    id: TabId::from(*tab),
                    label: (*tab).into(),
                    layout: LayoutNode::terminal(
                        PaneId::from(format!("{tab}-pane")),
                        compi_protocol::SurfaceId::from(format!("{tab}-surface")),
                    ),
                    previous_layout: None,
                    merge: None,
                    group: None,
                    project: None,
                })
                .collect(),
            groups: Vec::new(),
        }
    }

    #[test]
    fn cards_are_the_open_tabs_with_pins_first() {
        let order = card_order(
            &tab_targets(&["a", "b", "c", "d"]),
            &tab_targets(&["c", "gone", "a"]),
        );
        assert_eq!(order, tab_targets(&["c", "a", "b", "d"]));
    }

    /// What `SectionsKey::new` takes, to change one at a time.
    #[derive(Clone)]
    struct KeyInputs {
        workspace: u64,
        query: &'static str,
        selected: Option<TabId>,
        state: ClientState,
        threads: u64,
        status: (u64, bool),
        names: u64,
    }

    impl KeyInputs {
        fn key(&self) -> SectionsKey {
            SectionsKey::new(
                self.workspace,
                self.query,
                self.selected.as_ref(),
                &self.state,
                self.threads,
                self.status,
                self.names,
            )
        }
    }

    /// One input of `KeyInputs` changed.
    type KeyChange = fn(&mut KeyInputs);

    #[test]
    fn the_sections_are_built_again_when_anything_their_cards_show_changes() {
        let base = KeyInputs {
            workspace: 3,
            query: "",
            selected: None,
            state: ClientState::default(),
            threads: 0,
            status: (0, true),
            names: 7,
        };
        let changes: [(&str, KeyChange); 11] = [
            ("a project folded", |inputs| {
                inputs.state.toggle_project_folded(None)
            }),
            ("a group folded", |inputs| {
                inputs.state.toggle_group_folded("Work")
            }),
            ("a tab pinned", |inputs| {
                inputs.state.pinned_tabs.push(TabId::from("t1"))
            }),
            ("a tab hidden", |inputs| {
                inputs.state.hidden_tabs.insert(TabId::from("t1"));
            }),
            ("the search", |inputs| inputs.query = "api"),
            ("the selected tab", |inputs| {
                inputs.selected = Some(TabId::from("t1"))
            }),
            ("the workspace", |inputs| inputs.workspace += 1),
            ("a thread listing", |inputs| inputs.threads += 1),
            ("a program status", |inputs| inputs.status.0 += 1),
            ("program status on cards turned off", |inputs| {
                inputs.status.1 = false
            }),
            ("a chat's title", |inputs| inputs.names += 1),
        ];
        for (what, change) in changes {
            let mut inputs = base.clone();
            change(&mut inputs);
            assert_ne!(inputs.key(), base.key(), "{what}");
        }
        let mut unrelated = base.clone();
        unrelated.state.show_fps = true;
        unrelated.state.sidebar_width += 40.0;
        unrelated.state.recent_commands.push("open-settings".into());
        assert_eq!(unrelated.key(), base.key(), "window state no card shows");
    }

    #[test]
    fn a_cards_menu_follows_t3s_thread_row() {
        let labels = |rows: MenuRows<CardAction>| -> Vec<&'static str> {
            rows.iter()
                .map(|row| row.map_or("-", |(action, _)| action.label()))
                .collect()
        };
        assert_eq!(
            labels(card_menu_rows(false, true, false, false, false)),
            [
                "Pin",
                "Rename…",
                "-",
                "Copy path",
                "-",
                "Move to workspace",
                "Add to tab group",
                "Move to new window",
                "-",
                "Close",
            ]
        );
        // A pinned, grouped chat's card copies its thread's ID and leaves its group.
        assert_eq!(
            labels(card_menu_rows(true, true, true, true, false)),
            [
                "Unpin",
                "Rename…",
                "-",
                "Copy path",
                "Copy thread ID",
                "-",
                "Move to workspace",
                "Add to tab group",
                "Remove from tab group",
                "Move to new window",
                "-",
                "Close",
            ]
        );
        // Only Copy path waits for a folder.
        let disabled: Vec<CardAction> = card_menu_rows(false, false, true, false, false)
            .into_iter()
            .flatten()
            .filter(|(_, reason)| reason.is_some())
            .map(|(action, _)| action)
            .collect();
        assert_eq!(disabled, [CardAction::CopyPath]);
        // A worktree card adds New thread in this worktree and Remove worktree….
        let wt_labels = labels(card_menu_rows(false, true, true, false, true));
        assert!(wt_labels.contains(&"New thread in this worktree"));
        assert!(wt_labels.contains(&"Remove worktree…"));
        // Sidebar search matches a card's worktree branch name.
        let mut wt_card = tab_card("t-wt", &home());
        wt_card.title = "Fix auth".into();
        wt_card.worktree = Some("compi/oauth-refresh-12ab34".into());
        assert!(wt_card.matches("oauth-refresh"));
    }

    #[test]
    fn a_project_headers_menu_starts_work_at_its_root() {
        let rows = project_menu_rows(true);
        assert_eq!(
            rows,
            [
                Some((ProjectAction::NewThread, None)),
                Some((ProjectAction::NewTerminal, None)),
                Some((ProjectAction::Review, None)),
                None,
                Some((ProjectAction::CopyPath, None)),
                Some((ProjectAction::Settings, None)),
            ]
        );
        assert_eq!(
            rows.iter()
                .flatten()
                .map(|(action, _)| action.label())
                .collect::<Vec<_>>(),
            [
                "New thread",
                "New terminal",
                "Review",
                "Copy path",
                "Project settings…"
            ]
        );
        let unavailable: Vec<_> = project_menu_rows(false)
            .into_iter()
            .flatten()
            .filter_map(|(action, reason)| reason.map(|_| action))
            .collect();
        assert_eq!(
            unavailable,
            [
                ProjectAction::NewThread,
                ProjectAction::NewTerminal,
                ProjectAction::Review
            ]
        );
    }

    #[test]
    fn the_search_matches_every_word_in_the_title_folder_or_project() {
        let fields = ["Fix the build", "compi", "compi-site"];
        assert!(matches_query("", &fields));
        assert!(matches_query("build", &fields));
        assert!(matches_query("fix site", &fields));
        assert!(matches_query("comp", &fields));
        assert!(!matches_query("fix deploy", &fields));
        let mut card = tab_card("a", &home());
        card.title = "Release Notes".into();
        card.folder = Some("docs".into());
        assert!(card.matches("release"));
        assert!(card.matches("notes docs"));
        assert!(!card.matches("compi"));
        card.project = project("/work/compi");
        assert!(card.matches("compi"));
    }

    #[test]
    fn saved_projects_without_tabs_stay_visible_and_unknown_tabs_are_in_home() {
        let empty = project("/work/compi");
        let saved = project("/work/site");
        let unsaved = project("/work/other");
        let sections = project_sections(
            vec![(empty.clone(), None), (saved.clone(), None), (home(), None)],
            &home(),
            [
                tab_card("home", &home()),
                tab_card("site", &saved),
                tab_card("other", &unsaved),
            ],
            |_, _| (false, false),
        );
        let headers: Vec<_> = sections.iter().map(|section| &section.project).collect();
        assert_eq!(headers, [&empty, &saved, &home()]);
        assert!(sections[0].cards.is_empty());
        assert_eq!(
            targets(sections[2].cards.iter()),
            tab_targets(&["home", "other"])
        );
        assert_eq!(
            targets(shown_cards(&sections)),
            tab_targets(&["site", "home", "other"])
        );
        assert_eq!(card_row(&sections, 0), Some(2));
        assert_eq!(card_row(&sections, 1), Some(4));
    }

    #[test]
    fn folded_project_cards_are_skipped_by_sidebar_shortcuts() {
        let compi = project("/work/compi");
        let sections = project_sections(
            vec![(compi.clone(), None), (home(), None)],
            &home(),
            [tab_card("a", &compi), tab_card("b", &home())],
            |project, _| (false, *project == compi),
        );
        assert_eq!(targets(shown_cards(&sections)), tab_targets(&["b"]));
        assert_eq!(card_row(&sections, 0), Some(2));
        assert_eq!(card_row(&sections, 1), None);
    }

    #[test]
    fn a_group_heading_takes_a_row_and_a_folded_group_hides_its_projects() {
        let compi = project("/work/compi");
        let site = project("/work/site");
        let sections_for = |group_folded: bool| {
            project_sections(
                vec![
                    (compi.clone(), Some("Work".into())),
                    (site.clone(), Some("Work".into())),
                    (home(), None),
                ],
                &home(),
                [
                    tab_card("a", &compi),
                    tab_card("b", &site),
                    tab_card("c", &home()),
                ],
                |_, group| (group_folded && group == Some("Work"), false),
            )
        };
        let sections = sections_for(false);
        // The heading, then each project's header and card, then Home's.
        assert_eq!(card_row(&sections, 0), Some(2));
        assert_eq!(card_row(&sections, 1), Some(4));
        assert_eq!(card_row(&sections, 2), Some(6));
        // Folded: the heading, then Home's header and card.
        let folded = sections_for(true);
        assert_eq!(targets(shown_cards(&folded)), tab_targets(&["c"]));
        assert_eq!(card_row(&folded, 0), Some(2));
        assert_eq!(card_row(&folded, 1), None);
    }

    #[test]
    fn a_folded_project_header_shows_its_most_urgent_card() {
        let mut cards = vec![
            tab_card("a", &home()),
            tab_card("b", &home()),
            tab_card("c", &home()),
        ];
        cards[0].state = Some(ProgramState::Done);
        cards[1].state = Some(ProgramState::Error);
        cards[2].state = Some(ProgramState::Working);
        let mut section = ProjectSection {
            project: home(),
            group: None,
            group_folded: false,
            folded: true,
            cards,
        };
        assert_eq!(section.state(), Some(ProgramState::Error));
        section.cards[0].state = Some(ProgramState::Blocked);
        assert_eq!(section.state(), Some(ProgramState::Blocked));
    }

    #[test]
    fn moving_a_tab_to_another_workspace_appends_it_there() {
        let sessions = [session("w1", &["a", "b"]), session("w2", &["c", "d", "e"])];
        assert_eq!(
            move_to_workspace(&sessions, &TabId::from("a"), &SessionId::from("w2")),
            Some(WorkspaceMutation::MoveTab {
                session_id: SessionId::from("w2"),
                tab_id: TabId::from("a"),
                index: 3,
                group: TabPlacement::Leave,
            })
        );
        // Its own workspace, or one that is gone, moves nothing.
        assert_eq!(
            move_to_workspace(&sessions, &TabId::from("a"), &SessionId::from("w1")),
            None
        );
        assert_eq!(
            move_to_workspace(&sessions, &TabId::from("a"), &SessionId::from("gone")),
            None
        );
        assert_eq!(
            move_to_workspace(&sessions, &TabId::from("gone"), &SessionId::from("w2")),
            None
        );
        // An empty workspace takes it first.
        let sessions = [session("w1", &["a"]), session("w2", &[])];
        assert!(matches!(
            move_to_workspace(&sessions, &TabId::from("a"), &SessionId::from("w2")),
            Some(WorkspaceMutation::MoveTab { index: 0, .. })
        ));
    }

    #[test]
    fn new_workspaces_are_numbered_past_the_ones_there() {
        assert_eq!(new_workspace_label(Vec::new()), "Workspace 1");
        assert_eq!(new_workspace_label(["Main", "Docs"]), "Workspace 3");
        assert_eq!(
            new_workspace_label(["Main", "Workspace 3", "Workspace 4"]),
            "Workspace 5"
        );
    }

    #[test]
    fn sidebar_hover_deduplicates_title_and_shortens_worktree_path() {
        let pane_icon = controls::TooltipIcon::Glyph(IconName::Bot);
        let card = sidebar_card_tooltip_card(
            controls::TooltipIcon::Glyph(IconName::SquareTerminal),
            "Haste Layer 2 — Windows Activity & iPhone Duo",
            Some(("Done", 0x3b82f6ff)),
            &[PaneSummary {
                icon: pane_icon,
                line: "OMP · Haste Layer 2 — Windows Activity & iPhone Duo · GPT-6.3 Astra · Done"
                    .to_owned(),
            }],
            "haste",
            r"C:\Users\johns\OneDrive\Desktop\Proj\haste",
            Some(r"C:\Users\johns\.compi\worktrees\haste\31380c"),
            Some("compi/haste-layer-2-windows-activity-iphone"),
            true,
            false,
        );
        assert_eq!(card.badge, Some(("Done".into(), 0x3b82f6ff)));
        assert_eq!(
            card.rows,
            vec![
                controls::TooltipRow::new(Some(pane_icon), "OMP · GPT-6.3 Astra"),
                controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(IconName::GitBranch)),
                    "compi/haste-layer-2-windows-activity-iphone",
                ),
                controls::TooltipRow::new(
                    Some(controls::TooltipIcon::Glyph(IconName::Folder)),
                    "haste · …/haste/31380c · Pinned",
                ),
            ]
        );
    }
}
