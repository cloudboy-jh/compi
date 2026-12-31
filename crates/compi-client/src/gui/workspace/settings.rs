//! Settings: a content pane, an in-place page over a chat, and the Quick Appearance
//! popover. Every setting is a row of [`ROWS`]: its section, title,
//! description, search keywords, the controls it holds and how it draws. A pane's
//! section view, its search results and the keyboard order are all derived from
//! the rows shown, so adding a setting is adding a row.
//!
//! A dedicated Settings pane's section lives in the daemon (`PaneContent::Settings`).
//! Over a chat the entire page is window-local: Back reveals the original live chat.
//!
//! A pane draws a one-line header (title, section icons in groups split by dividers,
//! search). A section's page opens with its heading: its name and a line on what it
//! covers, with the header rows (the scope switch) at its right end. Then come its
//! cards of rows, each under its group's label. The theme grid (`catalog`) leads the
//! Appearance page in a scroll of its own and fills Advanced's terminal colors page; it
//! previews on the real panes until the Apply / Cancel bar decides. Monitor uses the
//! live Monitor view below the same section strip.
use super::catalog::CatalogTarget;
use super::chat::SECONDARY_KEY;
use super::project_settings::{PROJECTS_ROW, ProjectControl, ProjectFields};
use super::*;
use crate::config::{ChatEnter, ChatOpen, ChatWorktreeMode, DevServer, NewTab, TabBarVisibility};
use crate::gui::controls::IconName;
use compi_protocol::chat::{
    AgentInstall, AgentInstalls, AgentProgram, AgentSide, AgentUpdated, ChatApproval, ChatHarness,
    newer_version,
};
use compi_protocol::{PaneContent, Project, SettingsContent, SettingsSection, WindowsShell};
use gpui::{ElementId, Entity};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// How far a Settings page rises into place as it first shows.
const SETTINGS_RISE: f32 = 8.0;

/// A page's widest, at the default size: rows stay short enough that each control sits
/// near its label.
const PAGE_MAX_WIDTH: f32 = 720.0;
/// The right-hand column every row's control sits in, so dropdowns line up down a page.
pub(super) const CONTROL_WIDTH: f32 = 200.0;
/// The least height of a setting's row, so rows with and without a description line
/// up into one rhythm.
const ROW_MIN_HEIGHT: f32 = 56.0;
/// Settings → Keyboard's rows: a long list of commands, so tighter than other pages.
const LIST_ROW_MIN_HEIGHT: f32 = 36.0;
const LIST_ROW_PADDING: f32 = 6.0;
/// The narrowest a row's name and description get beside its control.
const ROW_LABEL_MIN_WIDTH: f32 = 72.0;
/// The Appearance row of the theme grid.
pub(super) const THEME_ROW: &str = "theme";
/// Narrower than this at the default size, a pane stacks its rows: a row's control goes
/// below its title.
const STACKED_PANE_WIDTH: f32 = 520.0;
/// Space for the Settings title and its gap beside the section icons.
const HEADER_TITLE_ROOM: f32 = 84.0;
/// The room a divider between groups of section icons takes, its gap included.
const STRIP_DIVIDER_WIDTH: f32 = 9.0;
/// The size of an agent's mark on its card.
const AGENT_MARK_SIZE: f32 = 24.0;
/// The side of the square an item card's mark sits in.
pub(super) const ITEM_MARK_TILE: f32 = 40.0;
/// Quick Appearance rows omit the full page's descriptions.
const QUICK_APPEARANCE_WIDTH: f32 = 352.0;
const QUICK_ROW_HEIGHT: f32 = 43.0;
const OPACITY_TRACK: f32 = 5.0;
/// Keep the entire thumb, including its surface-colored rim, in the slider's hit area.
const OPACITY_THUMB: f32 = 15.0 + 2.0 * 2.0;
/// The row holding the shell prompt group; see `prompt`.
pub(super) const PROMPT_ROW: &str = "shell-prompt";
/// The theme list's controls, as one row of the keyboard order; see `catalog`.
pub(super) const THEME_LIST_ROW: &str = "theme-list";
/// The theme preview's Apply / Cancel bar, as one row of the keyboard order.
pub(super) const THEME_BAR_ROW: &str = "theme-bar";
/// Advanced's first group: restarting Compi, the window's connection and the server.
const RECOVERY_GROUP: &str = "Recovery";
/// Advanced's group of Compi's own performance tools.
const PERFORMANCE_GROUP: &str = "Performance";
/// Advanced's group of the configuration file and the diagnostics overlay.
const CONFIGURATION_GROUP: &str = "Configuration";
/// Compi's own resource use; while shown, the window samples it.
pub(super) const RESOURCES_ROW: &str = "compi-resources";
/// Copy diagnostics, which copies those samples; while shown, the window takes them.
pub(super) const DIAGNOSTICS_ROW: &str = "performance-diagnostics";
/// Rebuild renderer.
pub(super) const REBUILD_ROW: &str = "rebuild-renderer";
/// Settings → Keyboard: shortcuts editable in the app.
const COMMANDS_ROW: &str = "commands";
/// Settings → Agents: every agent's card. While shown, the window looks up where each
/// agent is installed.
const AGENTS_ROW: &str = "agents";

/// Focusable controls of Settings → Updates. Which ones exist depends on the update
/// state; see the Updates rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdateControl {
    Primary(crate::updates::UpdateButton),
    CheckForUpdates,
    DownloadAutomatically,
    /// More or Less of the notes.
    NotesMore,
    /// The notes' release page.
    ReleaseNotes,
    Repair,
    OpenLog,
}

/// What a Settings control does when pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsAction {
    /// Fold or unfold the focused Advanced row in its own pane.
    ToggleAdvanced,
    /// Global defaults or this window: one switch, Left and Right or Enter flip it.
    Scope,
    /// Opens the theme list for `CatalogTarget`, in the Settings pane.
    AllThemes(CatalogTarget),
    /// The appearance mode switch (System, Light, Dark): Left and Right move it, Enter
    /// steps it.
    AppearanceMode,
    /// The theme list's back control.
    ThemeBack,
    /// The theme list's search field.
    ThemeSearch,
    /// The theme list's filter: Left and Right or Enter move it.
    ThemeFilter,
    /// The theme list's More menu.
    ThemeMore,
    /// The theme list's rows: Up and Down preview the next one, Enter applies.
    ThemeList,
    /// The star of the list's selected theme.
    ThemeFavorite,
    ThemeCancel,
    /// Apply the preview, or in removal remove the selected theme.
    ThemeApply,
    ToggleTransparency,
    ToggleBlur,
    FollowTheme,
    /// Opens a select's list (a font, notification delivery).
    Select(Popup),
    /// The opacity slider; Enter raises it a step, Left and Right move it.
    Opacity,
    /// The Motion switch (Smooth, Subtle, Off): Left and Right move it, Enter steps on.
    Motion,
    ResetWindowAppearance,
    ResetSidebar,
    ResetLayout,
    FontSize(Command),
    /// Zoom in, out or reset of the file text size.
    FileTextSize(Command),
    /// Zoom in, out or reset of the chat text size.
    ChatTextSize(Command),
    /// Zoom in, out or reset of the sidebar's text size.
    SidebarTextSize(Command),
    /// Zoom in, out or reset of the interface's text size.
    InterfaceTextSize(Command),
    ToggleChatAgentsBar,
    /// Whether projects naming a group are gathered under its heading in the sidebar.
    ToggleProjectGroups,
    /// Copies how to install an agent installed nowhere.
    CopyInstallCommand(ChatHarness),
    /// Updates an agent's program on one side to its newest version.
    UpdateAgent(ChatHarness, AgentSide),
    OpenConfiguration,
    /// A command's shortcut, by its index in `commands::REGISTRY`: pressing it records
    /// the next keys pressed.
    Shortcut(usize),
    /// Gives a command its platform default shortcut again.
    ResetShortcut(usize),
    /// Starting folder: pick a folder for new tabs.
    ChooseStartingFolder,
    /// Starting folder: back to the shell's home.
    StartAtHome,
    OpenSettings,
    MonitorReadings,
    ToggleFps,
    RebuildRenderer,
    CopyPerformance,
    Reconnect,
    OpenDiagnostics,
    RestartCompi,
    RestartDaemon,
    Update(UpdateControl),
    Prompt(super::prompt::PromptAction),
    Metadata(usize),
    ToggleConfirmClose,
    ProgramStatus(usize),
    NotificationAttention,
    OtherShellCommands,
    NotificationFinished,
    OpenNotificationSystemSettings,
    TestNotification,
    /// A control of a project's row, or of its detail, on the Projects page.
    Project(ProjectControl),
    /// The Projects page's search field, once it lists enough projects.
    ProjectSearch,
    /// The Projects page's Archived heading: folds or unfolds the archived projects.
    ArchivedProjects,
}

/// Where Settings controls are drawn: a Settings pane, or Quick Appearance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SettingsHost {
    Quick,
    Pane(PaneId),
}

/// One stop of the keyboard order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    /// The pane's search field.
    Search,
    /// An entry of the pane's section list.
    Section(SettingsSection),
    /// A control of the row `row`.
    Control {
        row: &'static str,
        action: SettingsAction,
    },
}

/// The control with the keyboard highlight, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SettingsFocus {
    host: SettingsHost,
    stop: Stop,
}

/// A scrolled settings area: its handle and wheel glide, where it was last drawn, and
/// whether the focused control should be scrolled into it.
pub(super) struct SettingsScroll {
    handle: ScrollHandle,
    glide: super::motion::WheelGlide,
    bounds: Option<Bounds<Pixels>>,
    to_focus: bool,
}

impl Default for SettingsScroll {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::new(),
            glide: super::motion::WheelGlide::default(),
            bounds: None,
            to_focus: false,
        }
    }
}

/// A pane remembers which Advanced disclosures it opened, including while searching,
/// and which it opened or closed a moment ago, whose rows open or close their room.
#[derive(Default)]
struct AdvancedGroups {
    open: Vec<&'static str>,
    /// Disclosures toggled lately, with when: their rows fold over a layout's time.
    toggled: Vec<(&'static str, Instant)>,
    /// Each folding row's height when last drawn whole, by row id.
    heights: Rc<RefCell<HashMap<&'static str, Pixels>>>,
}

/// How a drawn Settings row comes and goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
    /// It is simply there.
    Still,
    /// It sits under an open disclosure, at rest: its room closes if that closes.
    Open,
    /// Its disclosure opened (`true`) or closed (`false`) a moment ago: its room opens
    /// or closes.
    Folding(bool),
}

/// A Settings group: its section and its name.
type GroupKey = (SettingsSection, Option<&'static str>);

impl AdvancedGroups {
    fn toggle(&mut self, id: &'static str) {
        self.toggle_at(id, Instant::now(), motion::reduced());
    }

    /// Opens or closes the disclosure `id` at `now`; its rows fold unless `snap`.
    fn toggle_at(&mut self, id: &'static str, now: Instant, snap: bool) {
        if let Some(index) = self.open.iter().position(|open| *open == id) {
            self.open.swap_remove(index);
        } else {
            self.open.push(id);
        }
        self.toggled
            .retain(|(toggled, at)| *toggled != id && !folded_by(*at, now));
        if !snap {
            self.toggled.push((id, now));
        }
    }

    fn rows(&self, section: SettingsSection, query: &str) -> impl Iterator<Item = &'static Row> {
        self.drawn_rows(section, query, None)
            .filter_map(|(row, fold)| (fold != Fold::Folding(false)).then_some(row))
    }

    /// The rows to draw at `now`: [`AdvancedGroups::rows`], with the rows of a
    /// disclosure closed a moment ago still there as they fold away. Without `now`
    /// nothing folds.
    fn drawn_rows(
        &self,
        section: SettingsSection,
        query: &str,
        now: Option<Instant>,
    ) -> impl Iterator<Item = (&'static Row, Fold)> {
        // The current disclosure's group and how its rows fold; `None` hides them.
        let mut group: Option<(GroupKey, Option<Fold>)> = None;
        rows_for(section, query).filter_map(move |row| {
            let key = (row.section, row.group);
            if row.disclosure {
                let open = self.open.contains(&row.id);
                let folding = now.is_some_and(|now| {
                    self.toggled
                        .iter()
                        .any(|(id, at)| *id == row.id && !folded_by(*at, now))
                });
                let fold = match (open, folding) {
                    (open, true) => Some(Fold::Folding(open)),
                    (true, false) => Some(Fold::Open),
                    (false, false) => None,
                };
                group = Some((key, fold));
                return Some((row, Fold::Still));
            }
            match group {
                Some((current, fold)) if current == key => fold.map(|fold| (row, fold)),
                _ => {
                    group = None;
                    Some((row, Fold::Still))
                }
            }
        })
    }
}

/// A disclosure toggled `at` has finished folding by `now`: a layout's time, with as
/// long again for the entrance's wait for its first frame.
fn folded_by(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) >= motion::layout() * 2
}

/// What a Settings page's row lines need to open and close their rooms.
struct RowRooms {
    /// The rows under disclosures and how each folds.
    folds: Vec<(&'static str, Fold)>,
    /// See [`AdvancedGroups::heights`].
    heights: Rc<RefCell<HashMap<&'static str, Pixels>>>,
}

/// One row line's room; see [`row_room`].
struct RowRoom {
    id: ElementId,
    row: &'static str,
    shown: bool,
    /// Already on screen: a new room starts open instead of opening.
    settled: bool,
    heights: Rc<RefCell<HashMap<&'static str, Pixels>>>,
}

impl RowRooms {
    /// The room for `row`'s line, when it has one: a row under a disclosure has one
    /// (opening, closing or at rest), and while searching (`search`) every result has
    /// one that opens as the row comes to match.
    fn room(&self, row: &'static str, search: bool) -> Option<RowRoom> {
        let fold = self
            .folds
            .iter()
            .find(|(id, _)| *id == row)
            .map(|(_, fold)| *fold);
        let (kind, shown, settled) = match fold {
            // A result that stopped matching closes the room it opened.
            Some(Fold::Folding(false)) if search => ("found", false, false),
            Some(Fold::Folding(shown)) => ("fold", shown, false),
            Some(Fold::Open) => ("fold", true, true),
            Some(Fold::Still) | None if search => ("found", true, false),
            Some(Fold::Still) | None => return None,
        };
        Some(RowRoom {
            id: ElementId::Name(format!("settings-{kind}-{row}").into()),
            row,
            shown,
            settled,
            heights: self.heights.clone(),
        })
    }
}

/// `line`, a Settings row's line, in `room`: it opens (fading in) while shown and
/// closes (fading out) once not, over a layout's time, keeping the line's whole
/// height, measured as it is drawn, to open to.
fn row_room(room: RowRoom, line: AnyElement) -> AnyElement {
    let RowRoom {
        id,
        row,
        shown,
        settled,
        heights,
    } = room;
    motion::reveal(id, shown, motion::ROOM, line, move |line, frame| {
        let measured = heights.clone();
        let whole = div().relative().flex_none().child(line).child(
            canvas(
                move |bounds, _, _| {
                    measured.borrow_mut().insert(row, bounds.size.height);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        if frame.progress >= 1.0 {
            return whole.into_any_element();
        }
        let height = heights.borrow().get(row).copied().unwrap_or_default();
        div()
            .overflow_hidden()
            .h(height * frame.progress)
            .opacity(frame.progress)
            .child(whole)
            .into_any_element()
    })
    .settled(settled)
    .into_any_element()
}

/// One Settings pane's client state.
struct SettingsPane {
    /// A window-local visit over this chat, rather than a daemon Settings pane.
    over_chat: Option<String>,
    /// Where the page was drawn in the last frame, when it was: a page that stops
    /// showing there fades out where it stood.
    drawn: Cell<Option<layout::Rect>>,
    /// Keyboard focus of the pane itself; its search field sits inside it.
    focus: FocusHandle,
    search: Entity<InputState>,
    /// The theme list's search field; its text is the theme session's query.
    theme_search: Entity<InputState>,
    /// The search, lowercased; empty shows `section`.
    query: String,
    advanced: AdvancedGroups,
    /// The section shown. It is sent to the daemon when it differs from `persisted`,
    /// the section the daemon last reported; `sent` is the one on its way.
    section: SettingsSection,
    persisted: SettingsSection,
    sent: Option<SettingsSection>,
    scroll: SettingsScroll,
    /// The theme list's own scroll, on the Appearance and terminal colors pages.
    grid: SettingsScroll,
    _events: gpui::Subscription,
    _theme_events: gpui::Subscription,
    /// The Projects page's search and name fields.
    projects: ProjectFields,
    /// Its entrance has played: a page coming back into view (a tab switch) shows at
    /// once.
    entered: Rc<Cell<bool>>,
    /// How many times the pane switched sections: each switch's page fades and rises
    /// in under its own id.
    switches: usize,
    /// The page the last section switch left, fading out under the new one.
    leaving: Option<LeavingPage>,
    /// Search results that stopped matching a moment ago, each with when: their rooms
    /// close where they stood.
    unmatched: Vec<(&'static str, Instant)>,
}

/// The page a section switch left: what it showed, scrolled how far, and when.
struct LeavingPage {
    section: SettingsSection,
    query: String,
    offset: Point<Pixels>,
    at: Instant,
}

/// A Settings page that stopped showing in its pane (Back to the chat or shell, its
/// pane or tab closed): its state, where it was drawn and when it went.
struct SettingsExit {
    pane: SettingsPane,
    rect: layout::Rect,
    at: Instant,
}

/// What a Settings page shows: `section`'s page or the results for `query`; a page
/// leaving (`leaving`, scrolled that far) or the live one.
#[derive(Clone, Copy)]
struct PageView<'a> {
    section: SettingsSection,
    query: &'a str,
    leaving: Option<Point<Pixels>>,
}

impl SettingsPane {
    fn new(
        pane_id: &PaneId,
        section: SettingsSection,
        over_chat: Option<String>,
        window: &mut Window,
        cx: &mut Context<CompiApp>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder(section)));
        let theme_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search themes"));
        Self {
            over_chat,
            focus: cx.focus_handle(),
            _events: settings_search_events(pane_id, &search, cx),
            _theme_events: theme_search_events(pane_id, &theme_search, cx),
            search,
            theme_search,
            query: String::new(),
            advanced: AdvancedGroups::default(),
            section,
            persisted: section,
            sent: None,
            scroll: SettingsScroll::default(),
            grid: SettingsScroll::default(),
            projects: ProjectFields::new(pane_id, window, cx),
            entered: Rc::default(),
            switches: 0,
            leaving: None,
            unmatched: Vec::new(),
            drawn: Cell::new(None),
        }
    }

    /// Shows `section`; the page it leaves fades out under the new one.
    fn show_section(&mut self, section: SettingsSection, window: &mut Window, cx: &mut App) {
        if self.section != section {
            self.leaving = (!motion::reduced()).then(|| LeavingPage {
                section: self.section,
                query: self.query.clone(),
                offset: self.scroll.handle.offset(),
                at: Instant::now(),
            });
            self.unmatched.clear();
            self.section = section;
            self.switches += 1;
            self.search.update(cx, |search, cx| {
                search.set_placeholder(search_placeholder(section), window, cx);
            });
        }
    }

    /// The search turns to `query`: results it no longer lists close their rooms.
    fn search_for(&mut self, query: String) {
        note_unmatched(
            &mut self.unmatched,
            self.section,
            (&self.query, &query),
            Instant::now(),
            motion::reduced(),
        );
        self.query = query;
    }
}

/// A local Settings page belongs to a particular live chat, not to whichever chat
/// might later occupy its pane. Only a daemon Settings pane persists section changes.
fn settings_owner_matches(over_chat: Option<&str>, content: Option<&PaneContent>) -> bool {
    match (over_chat, content) {
        (Some(id), Some(PaneContent::Chat(chat))) => chat.id == id,
        (None, Some(PaneContent::Settings(_))) => true,
        _ => false,
    }
}

/// An agent update asked from Settings → Agents: `None` while it runs, else its versions
/// before and after or what went wrong.
type AgentUpdateResult = Option<Result<AgentUpdated, String>>;

/// Settings in this window: each Settings pane's state, Quick Appearance's scroll
/// and the keyboard highlight, which follows whichever of them has the keyboard.
#[derive(Default)]
pub(in crate::gui) struct SettingsUi {
    focus: Option<SettingsFocus>,
    /// The section icons draw the highlight: the keyboard took it there. Opened or
    /// clicked, only the current section's icon is lit.
    section_ring: bool,
    panes: HashMap<PaneId, SettingsPane>,
    /// Pages that stopped showing in their pane a moment ago, fading out where they
    /// stood over a panel's exit.
    exits: HashMap<PaneId, SettingsExit>,
    quick: SettingsScroll,
    /// The stop the next Settings pane drawn starts on: set when a command opens one.
    pending: Option<Stop>,
    /// The theme list the next Settings pane drawn opens, for the same command.
    pending_themes: Option<CatalogTarget>,
    /// The search the next Settings pane drawn, or the one opened now, starts with: a
    /// command's name when the palette asks to change its shortcut.
    pending_query: Option<String>,
    /// The terminal Settings was last opened from; the shell prompt group configures
    /// the prompt of its environment.
    pub(super) origin: Option<PaneId>,
    /// The shell prompt group was shown in the last frame.
    prompt_shown: bool,
    /// The command (index in `commands::REGISTRY`) whose shortcut is being recorded,
    /// and the Settings pane recording it. It records only while its shortcut keeps
    /// the highlight; see `CompiApp::recording_shortcut`.
    recording: Option<(PaneId, usize)>,
    /// What the last shortcut change did, under that command: a key that was taken
    /// from another command, or why a key was refused.
    shortcut_notice: Option<(usize, String)>,
    /// The agents installed where new chats open, for Default agent: asked when
    /// Settings opens; `None` while asking, when asking failed or where is unknown, and
    /// Default agent then offers every agent.
    chat_agents: Option<Vec<ChatHarness>>,
    /// The last such question asked; a reply to an earlier one is dropped.
    chat_agents_asked: u64,
    /// Where every agent is installed, for Settings → Agents: asked each time its cards
    /// show anew; `None` while asking, else the daemon's answer or why there is none.
    agent_installs: Option<Result<AgentInstalls, String>>,
    /// The last such question asked; a reply to an earlier one is dropped.
    agent_installs_asked: u64,
    /// The agents' cards were shown in the last frame.
    agents_shown: bool,
    /// The agent whose install command was copied last, until its card is looked up
    /// again.
    install_copied: Option<ChatHarness>,
    /// Updates asked from Settings → Agents: running (`None`), else how each went.
    agent_updates: Vec<(ChatHarness, AgentSide, AgentUpdateResult)>,
    /// The Projects detail page, or `None` for the saved-project list.
    pub(super) project_selected: Option<Project>,
    /// The Projects page lists its archived projects.
    pub(super) archived_open: bool,
}

/// What a row's renderer needs: where it is drawn and how.
#[derive(Clone)]
pub(super) struct RowCx {
    pub(super) host: SettingsHost,
    pub(super) row: &'static str,
    pub(super) title: &'static str,
    pub(super) compact: bool,
    /// Drawn on the page's heading line rather than as a row.
    pub(super) header: bool,
}

/// How a row draws.
#[derive(Clone, Copy)]
enum Draw {
    /// Inside its group's card.
    Card(fn(&CompiApp, &RowCx, &Context<CompiApp>) -> AnyElement),
    /// On the page in place of a card, given the page's width: a row of cards of its own.
    Page(fn(&CompiApp, &RowCx, f32, &Context<CompiApp>) -> AnyElement),
}

/// One setting: its place, the words search matches, the controls it holds in
/// keyboard order, and how it draws.
pub(super) struct Row {
    id: &'static str,
    section: SettingsSection,
    /// The group it sits in within its section; its label heads the group's card.
    group: Option<&'static str>,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    /// Drawn at the right end of the page's heading line rather than in a card; search
    /// results show it as a row.
    header: bool,
    /// The remaining settings in this group follow this Advanced trigger.
    disclosure: bool,
    /// Whether it shows now; some rows depend on other settings.
    shown: fn(&CompiApp) -> bool,
    stops: fn(&CompiApp) -> Vec<SettingsAction>,
    draw: Draw,
}

impl Row {
    /// Whether every term of `query` is in the title, description, keywords or
    /// group, ignoring case; an Agents row's, and Default agent's, also name every
    /// agent.
    fn matches(&self, query: &str) -> bool {
        static AGENT_WORDS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            ChatHarness::ALL
                .map(|agent| format!("{} {}", agent.program(), agent.name()))
                .join(" ")
        });
        let agents = if self.section == SettingsSection::Agents || self.id == "chat-agent" {
            AGENT_WORDS.as_str()
        } else {
            ""
        };
        let fields = [
            self.title,
            self.description,
            self.keywords,
            self.group.unwrap_or(""),
            agents,
        ];
        query.split_whitespace().all(|term| {
            fields.iter().any(|field| contains_folded(field, term))
                || match self.id {
                    "ui-font" => UiFontPreset::ALL
                        .iter()
                        .any(|font| contains_folded(font.label(), term)),
                    "terminal-font" => TerminalFontPreset::ALL
                        .iter()
                        .any(|font| contains_folded(font.label(), term)),
                    _ => false,
                }
        })
    }
}

/// Whether `haystack` contains `needle`, ignoring case, without allocating.
fn contains_folded(haystack: &str, needle: &str) -> bool {
    haystack.char_indices().any(|(start, _)| {
        let mut rest = haystack[start..].chars().flat_map(char::to_lowercase);
        needle
            .chars()
            .flat_map(char::to_lowercase)
            .all(|wanted| rest.next() == Some(wanted))
    })
}

const fn row(
    id: &'static str,
    section: SettingsSection,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    stops: fn(&CompiApp) -> Vec<SettingsAction>,
    render: fn(&CompiApp, &RowCx, &Context<CompiApp>) -> AnyElement,
) -> Row {
    Row {
        id,
        section,
        group: None,
        title,
        description,
        keywords,
        header: false,
        disclosure: false,
        shown: |_| true,
        stops,
        draw: Draw::Card(render),
    }
}

const fn notification_event_row<const FINISHED: bool>(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
) -> Row {
    grouped(
        "Events",
        row(
            id,
            SettingsSection::Notifications,
            title,
            description,
            keywords,
            |_| {
                vec![
                    notification_event_action(FINISHED),
                    SettingsAction::Select(Popup::NotificationSound { finished: FINISHED }),
                ]
            },
            |app, row, cx| app.render_notification_event(row, FINISHED, cx),
        ),
    )
}

const fn notification_event_action(finished: bool) -> SettingsAction {
    if finished {
        SettingsAction::NotificationFinished
    } else {
        SettingsAction::NotificationAttention
    }
}

/// A row drawn on the page rather than in a card; `render` gets the page's width.
const fn page_row(
    id: &'static str,
    section: SettingsSection,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    stops: fn(&CompiApp) -> Vec<SettingsAction>,
    render: fn(&CompiApp, &RowCx, f32, &Context<CompiApp>) -> AnyElement,
) -> Row {
    Row {
        id,
        section,
        group: None,
        title,
        description,
        keywords,
        header: false,
        disclosure: false,
        shown: |_| true,
        stops,
        draw: Draw::Page(render),
    }
}

const fn grouped(group: &'static str, row: Row) -> Row {
    Row {
        group: Some(group),
        ..row
    }
}

const fn disclosure(id: &'static str, section: SettingsSection, group: &'static str) -> Row {
    Row {
        disclosure: true,
        group: Some(group),
        ..row(
            id,
            section,
            "Advanced",
            "Show or hide advanced settings in this group.",
            "",
            |_| vec![SettingsAction::ToggleAdvanced],
            CompiApp::render_advanced_disclosure,
        )
    }
}

const fn shown_when(shown: fn(&CompiApp) -> bool, row: Row) -> Row {
    Row { shown, ..row }
}

const fn in_header(row: Row) -> Row {
    Row {
        header: true,
        ..row
    }
}

/// A Tab details toggle; `stops` and `render` name its index.
const fn metadata_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    stops: fn(&CompiApp) -> Vec<SettingsAction>,
    render: fn(&CompiApp, &RowCx, &Context<CompiApp>) -> AnyElement,
) -> Row {
    grouped(
        "Tab details",
        row(
            id,
            SettingsSection::Appearance,
            title,
            description,
            "tab caption metadata",
            stops,
            render,
        ),
    )
}

/// A Program status toggle; `stops` and `render` name its index.
const fn status_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    stops: fn(&CompiApp) -> Vec<SettingsAction>,
    render: fn(&CompiApp, &RowCx, &Context<CompiApp>) -> AnyElement,
) -> Row {
    grouped(
        "Program status",
        row(
            id,
            SettingsSection::Notifications,
            title,
            description,
            "osc 7501 blocked failed working done idle",
            stops,
            render,
        ),
    )
}

/// Every setting, in section order and, within a section, in display order.
static ROWS: &[Row] = &[
    // General: where new work starts, then the window.
    grouped(
        "New work",
        row(
            "new-tab",
            SettingsSection::General,
            "New tabs",
            if cfg!(target_os = "macos") {
                "What + and Cmd+T open. Right-click + for the other."
            } else {
                "What + and Ctrl+T open. Right-click + for the other."
            },
            "chat first terminal first new tab plus ctrl+t thread shell default",
            |_| vec![SettingsAction::Select(Popup::NewTab)],
            |app, row, cx| app.render_new_tab_row(row, cx),
        ),
    ),
    grouped(
        "New work",
        row(
            "chat-agent",
            SettingsSection::General,
            "Default agent",
            "New threads use it unless the project picks another.",
            "default agent harness new thread chat",
            |_| vec![SettingsAction::Select(Popup::ChatAgent)],
            |app, row, cx| app.render_chat_agent_row(row, cx),
        ),
    ),
    shown_when(
        |_| cfg!(windows),
        grouped(
            "New work",
            row(
                "shell",
                SettingsSection::General,
                "Shell",
                "Automatic picks WSL in Linux folders, PowerShell elsewhere.",
                "powershell wsl linux bash windows default distribution automatic",
                |app| {
                    app.windows_shell()
                        .map(|_| SettingsAction::Select(Popup::Shell))
                        .into_iter()
                        .collect()
                },
                |app, row, cx| app.render_shell_row(row, cx),
            ),
        ),
    ),
    grouped(
        "Window",
        row(
            "tab-bar-visibility",
            SettingsSection::General,
            "Tab bar",
            "Always, on hover, or never; the sidebar still lists every tab.",
            "tabs tab bar strip always on hover sidebar only hide",
            |_| vec![SettingsAction::Select(Popup::TabBarVisibility)],
            |app, row, cx| app.render_tab_bar_visibility_row(row, cx),
        ),
    ),
    grouped(
        "Window",
        row(
            "confirm-close",
            SettingsSection::General,
            "Confirm before closing",
            "Ask before closing a tab or pane with running processes.",
            "close closing end process prompt",
            |_| vec![SettingsAction::ToggleConfirmClose],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.config.confirm_close,
                    SettingsAction::ToggleConfirmClose,
                    row_description("confirm-close"),
                    cx,
                )
            },
        ),
    ),
    // Terminal: the prompt and its preview first, then the shell and dev servers.
    grouped(
        "Prompt",
        row(
            PROMPT_ROW,
            SettingsSection::Terminal,
            "Shell prompt",
            "Choose an Oh My Posh or Starship prompt for Compi's shells.",
            "oh my posh starship ps1 theme bash zsh wsl distribution history restore",
            |app| {
                app.prompt_actions()
                    .into_iter()
                    .map(SettingsAction::Prompt)
                    .collect()
            },
            |app, row, cx| app.render_prompt_group(row, cx),
        ),
    ),
    grouped(
        "Shell",
        row(
            "starting-folder",
            SettingsSection::Terminal,
            "Starting folder",
            "Where a new tab starts when it doesn't open from another pane's folder.",
            "working directory cwd home project default folder",
            |app| {
                let mut stops = vec![SettingsAction::ChooseStartingFolder];
                if app.starting_folder().is_some() {
                    stops.push(SettingsAction::StartAtHome);
                }
                stops
            },
            |app, row, cx| app.render_starting_folder_row(row, cx),
        ),
    ),
    shown_when(
        |_| cfg!(windows),
        grouped(
            "Shell",
            row(
                "other-shell-commands",
                SettingsSection::Terminal,
                "Commands from the other shell",
                "Runs clearly PowerShell or Bash commands in the right shell on Enter. Applies to new shells.",
                "powershell bash zsh wsl commands typed paste",
                |_| vec![SettingsAction::OtherShellCommands],
                |app, row, cx| {
                    app.render_toggle_row(
                        row,
                        app.config.other_shell_commands(),
                        SettingsAction::OtherShellCommands,
                        row_description("other-shell-commands"),
                        cx,
                    )
                },
            ),
        ),
    ),
    grouped(
        "Dev servers",
        row(
            "dev-server",
            SettingsSection::Terminal,
            "When a dev server starts",
            "Choose what happens when a local server started in a terminal is ready to open.",
            "localhost browser web page preview offer to open automatically do nothing card vite npm port http",
            |_| vec![SettingsAction::Select(Popup::DevServer)],
            |app, row, cx| app.render_dev_server_row(row, cx),
        ),
    ),
    // Chat: what Enter does, then where threads open.
    grouped(
        "Messages",
        row(
            "chat-enter",
            SettingsSection::Chat,
            "Enter while the agent works",
            "Steer sends into the running turn; Queue waits for it to finish.",
            "steer queue send key ctrl cmd turn messages composer agent",
            |_| vec![SettingsAction::Select(Popup::ChatEnter)],
            |app, row, cx| app.render_chat_enter_row(row, cx),
        ),
    ),
    grouped(
        "Threads",
        row(
            "chat-open",
            SettingsSection::Chat,
            "Opening a chat",
            "Over the terminal it starts from, or in a split beside it.",
            "split pane beside in place shell view palette agent new chat compi chat",
            |_| vec![SettingsAction::Select(Popup::ChatOpen)],
            |app, row, cx| app.render_chat_open_row(row, cx),
        ),
    ),
    grouped(
        "Threads",
        row(
            "chat-worktree",
            SettingsSection::Chat,
            "New threads in Git repos",
            "The main checkout, or a worktree under ~/.compi/worktrees.",
            "worktrees branch isolate parallel checkout local git thread",
            |_| vec![SettingsAction::Select(Popup::ChatWorktree)],
            |app, row, cx| app.render_chat_worktree_row(row, cx),
        ),
    ),
    // Agents: every agent and where it is installed, then how they ask, then each one's
    // own.
    grouped(
        "Programs",
        page_row(
            AGENTS_ROW,
            SettingsSection::Agents,
            "Agents",
            "Every agent Compi chats with: where it is installed, its version, and how to install it.",
            "installed install version program windows wsl ubuntu linux distribution default not installed npm bun",
            |app| app.agent_stops(),
            |app, row, _, cx| app.render_agents_page(row, cx),
        ),
    ),
    grouped(
        "Agent behavior",
        row(
            "chat-approval",
            SettingsSection::Agents,
            "Approvals",
            "How the agent asks before it runs tools. Applies to new chats and chats that start again.",
            "approval permissions ask allow edits everything yolo tools agent",
            |_| vec![SettingsAction::Select(Popup::ChatApproval)],
            |app, row, cx| app.render_chat_approval_row(row, cx),
        ),
    ),
    grouped(
        "Agent behavior",
        row(
            "chat-agents-bar",
            SettingsSection::Agents,
            "Sub-agents in the status line",
            "While sub-agents run, count them in the status line above the message box; click it to list them.",
            "sub-agents subagents task tasks running agent omp agents bar status line",
            |_| vec![SettingsAction::ToggleChatAgentsBar],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.config.chat_agents_bar,
                    SettingsAction::ToggleChatAgentsBar,
                    row_description("chat-agents-bar"),
                    cx,
                )
            },
        ),
    ),
    // Projects.
    page_row(
        PROJECTS_ROW,
        SettingsSection::Projects,
        "Projects",
        "Add projects and manage their names, icons, pins, thread defaults, and archives.",
        "project projects add clone folder repository rename name icon emoji monogram logo favicon pin pinned group groups heading sidebar agent model new thread archive archived restore remove delete forget",
        |app| app.project_stops(),
        |app, row, _, cx| app.render_projects_page(row, cx),
    ),
    // Appearance: how Compi looks. Quick Appearance shows the scope, Window and Theme
    // rows; see `quick_rows`.
    in_header(row(
        "scope",
        SettingsSection::Appearance,
        "Scope",
        "Change the global defaults or only this window.",
        "global window override",
        |_| vec![SettingsAction::Scope],
        |app, row, cx| app.render_scope_row(row, cx),
    )),
    // The theme grid; on the Appearance page it heads the page under its own header
    // line, in a scroll of its own.
    grouped(
        "Theme",
        row(
            THEME_ROW,
            SettingsSection::Appearance,
            "Current theme",
            "The color theme of the interface and terminals.",
            "colors color scheme dark light system mode appearance catalog browse favorites",
            |app| {
                if app
                    .theme_catalog
                    .as_ref()
                    .is_some_and(|catalog| catalog.target == CatalogTarget::Both)
                {
                    let mut stops = vec![SettingsAction::AppearanceMode];
                    stops.extend(theme_grid_stops());
                    stops
                } else {
                    theme_row_stops()
                }
            },
            |app, row, cx| app.render_theme_row(row, cx),
        ),
    ),
    grouped(
        "Window",
        row(
            "transparency",
            SettingsSection::Appearance,
            "Transparent background",
            "Let the desktop show through the window.",
            "opacity translucent glass",
            |_| vec![SettingsAction::ToggleTransparency],
            |app, row, cx| {
                let switch = app.settings_switch(
                    row,
                    app.scoped_appearance().transparent_background,
                    SettingsAction::ToggleTransparency,
                    cx,
                );
                app.window_setting(row, switch)
            },
        ),
    ),
    // Opacity and blur only act on a transparent background; otherwise they show
    // greyed and the keyboard passes them by.
    grouped(
        "Window",
        row(
            "opacity",
            SettingsSection::Appearance,
            "Opacity",
            "How much of the desktop shows through a transparent background.",
            "transparency translucent",
            |app| {
                if app.scoped_appearance().transparent_background {
                    vec![SettingsAction::Opacity]
                } else {
                    Vec::new()
                }
            },
            |app, row, cx| app.render_opacity_row(row, cx),
        ),
    ),
    grouped(
        "Window",
        row(
            "blur",
            SettingsSection::Appearance,
            "Blur background",
            "Soften what's visible through a transparent background.",
            "transparency translucent glass acrylic",
            |app| {
                if app.scoped_appearance().transparent_background {
                    vec![SettingsAction::ToggleBlur]
                } else {
                    Vec::new()
                }
            },
            |app, row, cx| {
                let appearance = app.scoped_appearance();
                let blurred = appearance.background_effect == BackgroundEffect::Blurred;
                let switch = if appearance.transparent_background {
                    app.settings_switch(row, blurred, SettingsAction::ToggleBlur, cx)
                } else {
                    div()
                        .opacity(OPACITY_DISABLED)
                        .child(controls::switch((row.row, 0_usize), blurred).label(row.title))
                        .into_any_element()
                };
                app.window_setting(row, switch)
            },
        ),
    ),
    shown_when(
        |app| app.settings_scope == SettingsScope::Window,
        grouped(
            "Window",
            row(
                "window-overrides",
                SettingsSection::Appearance,
                "Window overrides",
                "Reset this window's appearance to the global defaults.",
                "reset scope",
                |_| vec![SettingsAction::ResetWindowAppearance],
                |app, row, cx| {
                    let reset = app.settings_button(
                        row,
                        0,
                        "Use global defaults",
                        SettingsAction::ResetWindowAppearance,
                        cx,
                    );
                    app.window_setting(row, reset)
                },
            ),
        ),
    ),
    grouped(
        "Fonts",
        row(
            "ui-font",
            SettingsSection::Appearance,
            "Interface font",
            "Sidebar, tabs, menus and Settings.",
            "typeface family ui text",
            |_| vec![SettingsAction::Select(Popup::UiFont)],
            |app, row, cx| {
                app.settings_row(
                    row.title,
                    row_description(row.row).into(),
                    app.render_font_select(row, Popup::UiFont, cx),
                    row.compact,
                )
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "interface-text-size",
            SettingsSection::Appearance,
            "Interface size",
            "Settings, the Files header and tabs, and dialogs, in every window.",
            "zoom scale bigger smaller larger font icons settings dialogs cards files",
            |_| {
                vec![
                    SettingsAction::InterfaceTextSize(Command::ZoomOut),
                    SettingsAction::InterfaceTextSize(Command::ZoomIn),
                    SettingsAction::InterfaceTextSize(Command::ZoomReset),
                ]
            },
            |app, row, cx| {
                app.render_size_row(
                    row,
                    app.config.ui_text_sizes.interface,
                    SettingsAction::InterfaceTextSize,
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "sidebar-text-size",
            SettingsSection::Appearance,
            "Sidebar size",
            "Text and icons in the sidebar, in every window.",
            "zoom scale bigger smaller larger font icons projects threads",
            |_| {
                vec![
                    SettingsAction::SidebarTextSize(Command::ZoomOut),
                    SettingsAction::SidebarTextSize(Command::ZoomIn),
                    SettingsAction::SidebarTextSize(Command::ZoomReset),
                ]
            },
            |app, row, cx| {
                app.render_size_row(
                    row,
                    app.config.ui_text_sizes.sidebar,
                    SettingsAction::SidebarTextSize,
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "terminal-font",
            SettingsSection::Appearance,
            "Terminal font",
            "Typeface for terminals and file editors in every window.",
            "typeface family monospace",
            |_| vec![SettingsAction::Select(Popup::TerminalFont)],
            |app, row, cx| {
                app.settings_row(
                    row.title,
                    row_description(row.row).into(),
                    app.render_font_select(row, Popup::TerminalFont, cx),
                    row.compact,
                )
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "font-size",
            SettingsSection::Appearance,
            "Terminal text size",
            "Size of terminal text in every window. Files use this size by default.",
            "font size zoom scale bigger smaller larger text line height",
            |_| {
                vec![
                    SettingsAction::FontSize(Command::ZoomOut),
                    SettingsAction::FontSize(Command::ZoomIn),
                    SettingsAction::FontSize(Command::ZoomReset),
                ]
            },
            |app, row, cx| {
                app.render_size_row(row, app.font_settings.size, SettingsAction::FontSize, cx)
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "file-text-size",
            SettingsSection::Appearance,
            "File text size",
            "Size of editors, diffs, Markdown and file lists. Reset uses the terminal text size.",
            "zoom scale bigger smaller larger font editor diff markdown files changes",
            |_| {
                vec![
                    SettingsAction::FileTextSize(Command::ZoomOut),
                    SettingsAction::FileTextSize(Command::ZoomIn),
                    SettingsAction::FileTextSize(Command::ZoomReset),
                ]
            },
            |app, row, cx| {
                app.render_size_row(row, app.file_text_size(), SettingsAction::FileTextSize, cx)
            },
        ),
    ),
    grouped(
        "Fonts",
        row(
            "chat-text-size",
            SettingsSection::Appearance,
            "Chat text size",
            "Size of chat messages, tool cards and the composer in every window.",
            "zoom scale bigger smaller larger font agent",
            |_| {
                vec![
                    SettingsAction::ChatTextSize(Command::ZoomOut),
                    SettingsAction::ChatTextSize(Command::ZoomIn),
                    SettingsAction::ChatTextSize(Command::ZoomReset),
                ]
            },
            |app, row, cx| {
                app.render_size_row(
                    row,
                    app.config.chat_text_size,
                    SettingsAction::ChatTextSize,
                    cx,
                )
            },
        ),
    ),
    disclosure("advanced-fonts", SettingsSection::Appearance, "Fonts"),
    grouped(
        "Fonts",
        row(
            "custom-typography",
            SettingsSection::Appearance,
            "Custom typography",
            "Set a custom font, line height or fallback fonts in the configuration file.",
            "toml config",
            |_| vec![SettingsAction::OpenConfiguration],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description("custom-typography").into(),
                    "Edit configuration",
                    SettingsAction::OpenConfiguration,
                    false,
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Layout",
        row(
            "density",
            SettingsSection::Appearance,
            "Pane density",
            "Rounded panes with gaps between them, or edge to edge.",
            "comfy compact gaps spacing islands",
            |_| vec![SettingsAction::Select(Popup::Density)],
            |app, row, cx| app.render_density_row(row, cx),
        ),
    ),
    grouped(
        "Layout",
        row(
            "sidebar-width",
            SettingsSection::Appearance,
            "Sidebar width",
            "Drag the sidebar's edge to resize it, or reset it to its default width.",
            "reset",
            |_| vec![SettingsAction::ResetSidebar],
            |app, row, cx| {
                app.settings_row(
                    row.title,
                    row_description(row.row).into(),
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(app.settings_value(format!("{:.0} px", app.sidebar_width)))
                        .child(app.settings_button(
                            row,
                            0,
                            "Reset width",
                            SettingsAction::ResetSidebar,
                            cx,
                        ))
                        .into_any_element(),
                    row.compact,
                )
            },
        ),
    ),
    grouped(
        "Layout",
        row(
            "sidebar-project-groups",
            SettingsSection::Appearance,
            "Project groups",
            "Gather projects that name a group under its foldable heading; a project joins a group from its heading's menu or its Project settings.",
            "sidebar project group groups folder heading fold",
            |_| vec![SettingsAction::ToggleProjectGroups],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.config.group_projects,
                    SettingsAction::ToggleProjectGroups,
                    row_description("sidebar-project-groups"),
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Layout",
        row(
            "window-layout",
            SettingsSection::Appearance,
            "Window layout",
            "Resets this window's layout without changing your tabs.",
            "reset",
            |_| vec![SettingsAction::ResetLayout],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description(row.row).into(),
                    "Reset layout",
                    SettingsAction::ResetLayout,
                    false,
                    cx,
                )
            },
        ),
    ),
    metadata_row(
        "metadata-directory",
        "Directory",
        "Show the current directory reported by the shell.",
        |_| vec![SettingsAction::Metadata(0)],
        |app, row, cx| app.render_metadata_row(row, 0, cx),
    ),
    metadata_row(
        "metadata-process",
        "Active process",
        "Show the terminal foreground process, not the launcher.",
        |_| vec![SettingsAction::Metadata(1)],
        |app, row, cx| app.render_metadata_row(row, 1, cx),
    ),
    metadata_row(
        "metadata-git",
        "Git branch and changes",
        "Show branch and change state in the terminal's environment.",
        |_| vec![SettingsAction::Metadata(2)],
        |app, row, cx| app.render_metadata_row(row, 2, cx),
    ),
    disclosure(
        "advanced-tab-details",
        SettingsSection::Appearance,
        "Tab details",
    ),
    metadata_row(
        "metadata-dimensions",
        "Dimensions",
        "Show terminal columns and rows.",
        |_| vec![SettingsAction::Metadata(3)],
        |app, row, cx| app.render_metadata_row(row, 3, cx),
    ),
    grouped(
        "Focus and motion",
        row(
            "focus-indicator",
            SettingsSection::Appearance,
            "Focus indicator",
            "How the focused pane is marked: marker, outline, dim or none.",
            "marker outline dim focused pane",
            |_| vec![SettingsAction::Select(Popup::FocusIndicator)],
            |app, row, cx| app.render_focus_indicator_row(row, cx),
        ),
    ),
    grouped(
        "Focus and motion",
        row(
            "spinner",
            SettingsSection::Appearance,
            "Spinner",
            "How running work shows in chats, tool calls and busy buttons.",
            "loading busy working animation spokes arc grid braille",
            |_| vec![SettingsAction::Select(Popup::Spinner)],
            |app, row, cx| app.render_spinner_row(row, cx),
        ),
    ),
    grouped(
        "Focus and motion",
        row(
            "motion",
            SettingsSection::Appearance,
            "Motion",
            "Smooth, Subtle or Off. Off stops transitions and smooth wheel scrolling; the system's reduce-motion setting does too.",
            "animation transition reduce reduced motion smooth subtle snappy off scroll scrolling wheel fade",
            |_| vec![SettingsAction::Motion],
            |app, row, cx| app.render_motion_row(row, cx),
        ),
    ),
    // Keyboard.
    page_row(
        COMMANDS_ROW,
        SettingsSection::Keyboard,
        "Commands",
        "Change or find a keyboard shortcut.",
        "palette shortcuts keys keybindings bindings record reset",
        // The commands the pane's search leaves; see `CompiApp::command_stops`.
        |_| Vec::new(),
        |app, row, _, cx| app.render_commands_page(row, cx),
    ),
    // Notifications: what notifies and how it sounds, then where it goes.
    notification_event_row::<false>(
        "notification-attention",
        "Needs attention",
        "A program asks for permission, a question's answer or a sign-in.",
        "notify blocked permission question sign in sound audio",
    ),
    notification_event_row::<true>(
        "notification-finished",
        "Finished",
        "A program reports its work done.",
        "notify done complete sound audio",
    ),
    grouped(
        "Delivery",
        row(
            "notification-delivery",
            SettingsSection::Notifications,
            "Show notifications",
            "Where notifications appear: in Compi, from the system, or both.",
            "notify alert toast banner system in-app automatic both",
            |_| vec![SettingsAction::Select(Popup::NotificationDelivery)],
            |app, row, cx| app.render_notification_delivery_row(row, cx),
        ),
    ),
    grouped(
        "Delivery",
        row(
            "notification-system",
            SettingsSection::Notifications,
            "System notifications",
            "Whether the system shows Compi's notifications.",
            "notify permission focus assist do not disturb windows macos",
            |_| {
                if crate::gui::os_notifications::SETTINGS_URL.is_some() {
                    vec![SettingsAction::OpenNotificationSystemSettings]
                } else {
                    Vec::new()
                }
            },
            |app, row, cx| app.render_notification_system_row(row, cx),
        ),
    ),
    grouped(
        "Delivery",
        row(
            "notification-test",
            SettingsSection::Notifications,
            "Test notification",
            "Sends one now with these settings.",
            "notify try check preview",
            |_| vec![SettingsAction::TestNotification],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    app.notifications
                        .test_result()
                        .unwrap_or(row_description("notification-test"))
                        .to_owned(),
                    "Send test",
                    SettingsAction::TestNotification,
                    false,
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Delivery",
        row(
            "notification-focused-pane",
            SettingsSection::Notifications,
            "Focused pane",
            "When the pane you're in notifies too: after you stop typing, clicking or scrolling for a while.",
            "notify idle away active focused current pane typing inactive",
            |_| vec![SettingsAction::Select(Popup::NotificationFocusedPane)],
            |app, row, cx| app.render_notification_focused_pane_row(row, cx),
        ),
    ),
    status_row(
        "status-tabs",
        "Tabs",
        "Show what programs report on each tab: blocked, failed, working, done or idle.",
        |_| vec![SettingsAction::ProgramStatus(0)],
        |app, row, cx| app.render_status_row(row, 0, cx),
    ),
    status_row(
        "status-panes",
        "Panes",
        "Show it on each pane's top edge and floating title strip.",
        |_| vec![SettingsAction::ProgramStatus(1)],
        |app, row, cx| app.render_status_row(row, 1, cx),
    ),
    status_row(
        "status-sidebar",
        "Sidebar and palette",
        "Show it as a dot on each sidebar card, and first in each palette tab's status line.",
        |_| vec![SettingsAction::ProgramStatus(2)],
        |app, row, cx| app.render_status_row(row, 2, cx),
    ),
    // A search result linking back to the inline Monitor; the section draws its view.
    row(
        "monitor-readings",
        SettingsSection::Monitor,
        "Monitor",
        "Every process on this computer and what it uses: CPU, memory, GPU, disk and network.",
        "monitor pane open processes task manager cpu memory gpu graphics disk network apps usage activity",
        |_| vec![SettingsAction::MonitorReadings],
        |app, row, cx| {
            app.render_button_row(
                row,
                row_description(row.row).into(),
                "View readings",
                SettingsAction::MonitorReadings,
                false,
                cx,
            )
        },
    ),
    // Updates: Compi's own card, the notes, the switches, then Advanced.
    grouped(
        "Version",
        page_row(
            "update-status",
            SettingsSection::Updates,
            "Compi version",
            "The installed version and what the updater is doing.",
            "update upgrade release version download install restart",
            |app| {
                app.update_view()
                    .button
                    .map(|button| SettingsAction::Update(UpdateControl::Primary(button)))
                    .into_iter()
                    .collect()
            },
            |app, row, _, cx| app.render_update_status(row, cx),
        ),
    ),
    shown_when(
        |app| app.updates.snapshot().service_lag.is_some(),
        grouped(
            "Version",
            row(
                "update-service",
                SettingsSection::Updates,
                "Background service",
                "The service that runs your shells, while it still runs an older version.",
                "daemon service server restart version update",
                |app| app.service_lag_action().into_iter().collect(),
                |app, row, cx| app.render_service_lag_row(row, cx),
            ),
        ),
    ),
    shown_when(
        |app| app.update_notes().is_some(),
        page_row(
            "update-notes",
            SettingsSection::Updates,
            "What's new",
            "Release notes of the update, or of the installed version.",
            "release notes changelog update",
            |app| app.update_notes_stops(),
            |app, row, _, cx| app.render_update_notes(row, cx),
        ),
    ),
    grouped(
        "Automatic",
        row(
            "check-for-updates",
            SettingsSection::Updates,
            "Check for updates",
            "Look for new Compi releases.",
            "update upgrade release automatic",
            |_| vec![SettingsAction::Update(UpdateControl::CheckForUpdates)],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.updates.snapshot().preferences.check_for_updates,
                    SettingsAction::Update(UpdateControl::CheckForUpdates),
                    "When Compi starts and every 6 hours while it runs.",
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Automatic",
        row(
            "download-automatically",
            SettingsSection::Updates,
            "Download updates automatically",
            "Download a new release as soon as one is found.",
            "update upgrade release automatic",
            |_| vec![SettingsAction::Update(UpdateControl::DownloadAutomatically)],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.updates
                        .snapshot()
                        .preferences
                        .download_updates_automatically,
                    SettingsAction::Update(UpdateControl::DownloadAutomatically),
                    "Installing still waits for you.",
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Advanced",
        row(
            "update-advanced",
            SettingsSection::Updates,
            "Repair and update log",
            "When updating goes wrong: repair the installation, or read what the updater did.",
            "advanced repair log troubleshoot",
            |_| {
                let mut stops = Vec::with_capacity(2);
                if cfg!(windows) {
                    stops.push(SettingsAction::Update(UpdateControl::Repair));
                }
                stops.push(SettingsAction::Update(UpdateControl::OpenLog));
                stops
            },
            |app, row, cx| app.render_update_advanced(row, cx),
        ),
    ),
    // Advanced: recovery first, so a misbehaving Compi is one click from a restart; then
    // Compi's own performance, the configuration file, and terminal colors.
    in_header(row(
        "advanced-scope",
        SettingsSection::Advanced,
        "Scope",
        "Change the global defaults or only this window.",
        "global window override",
        |_| vec![SettingsAction::Scope],
        |app, row, cx| app.render_scope_row(row, cx),
    )),
    grouped(
        RECOVERY_GROUP,
        row(
            "restart-compi",
            SettingsSection::Advanced,
            "Restart Compi",
            "Closes Compi and opens it again with the same windows. Your terminals keep running.",
            "relaunch reopen reload frozen stuck slow lag hang",
            |_| vec![SettingsAction::RestartCompi],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description(row.row).into(),
                    "Restart Compi",
                    SettingsAction::RestartCompi,
                    false,
                    cx,
                )
            },
        ),
    ),
    grouped(
        RECOVERY_GROUP,
        row(
            "connection",
            SettingsSection::Advanced,
            "Reconnect window",
            "Connects this window to the terminal server again. Nothing stops.",
            "reconnect daemon server attach retry",
            |_| vec![SettingsAction::Reconnect],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description(row.row).into(),
                    "Reconnect",
                    SettingsAction::Reconnect,
                    false,
                    cx,
                )
            },
        ),
    ),
    disclosure(
        "advanced-recovery",
        SettingsSection::Advanced,
        RECOVERY_GROUP,
    ),
    grouped(
        RECOVERY_GROUP,
        row(
            "restart-daemon",
            SettingsSection::Advanced,
            "Restart terminal server",
            "Restart the terminal server; running terminals stop.",
            "daemon server restart stop terminals",
            |_| vec![SettingsAction::RestartDaemon],
            |app, row, cx| app.render_restart_daemon_row(row, cx),
        ),
    ),
    grouped(
        PERFORMANCE_GROUP,
        row(
            RESOURCES_ROW,
            SettingsSection::Advanced,
            "Resource use",
            "CPU and memory of Compi's window and of its terminal server.",
            "cpu memory resources usage handles",
            |_| Vec::new(),
            |app, row, _| app.render_compi_resources(row.compact),
        ),
    ),
    grouped(
        PERFORMANCE_GROUP,
        row(
            "show-fps",
            SettingsSection::Advanced,
            "Show FPS",
            "Show the frame rate on screen.",
            "fps frames frame rate overlay",
            |_| vec![SettingsAction::ToggleFps],
            |app, row, cx| {
                app.render_toggle_row(
                    row,
                    app.state.show_fps,
                    SettingsAction::ToggleFps,
                    row_description("show-fps"),
                    cx,
                )
            },
        ),
    ),
    disclosure(
        "advanced-performance",
        SettingsSection::Advanced,
        PERFORMANCE_GROUP,
    ),
    grouped(
        PERFORMANCE_GROUP,
        row(
            REBUILD_ROW,
            SettingsSection::Advanced,
            "Rebuild renderer",
            "Clears rendering caches without stopping your terminals.",
            "renderer cache rebuild reset",
            |_| vec![SettingsAction::RebuildRenderer],
            |app, row, cx| {
                app.render_performance_button(
                    row,
                    "Rebuild renderer",
                    SettingsAction::RebuildRenderer,
                    cx,
                )
            },
        ),
    ),
    grouped(
        PERFORMANCE_GROUP,
        row(
            DIAGNOSTICS_ROW,
            SettingsSection::Advanced,
            "Performance diagnostics",
            "Copy Compi's frame rate, resource use and renderer caches as text.",
            "diagnostics copy clipboard fps cpu memory renderer",
            |_| vec![SettingsAction::CopyPerformance],
            |app, row, cx| {
                app.render_performance_button(
                    row,
                    "Copy diagnostics",
                    SettingsAction::CopyPerformance,
                    cx,
                )
            },
        ),
    ),
    grouped(
        CONFIGURATION_GROUP,
        row(
            "configuration",
            SettingsSection::Advanced,
            "Configuration file",
            "Settings as a TOML file, including some found only there.",
            "toml config file edit",
            |_| vec![SettingsAction::OpenConfiguration],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description("configuration").into(),
                    "Open file",
                    SettingsAction::OpenConfiguration,
                    false,
                    cx,
                )
            },
        ),
    ),
    grouped(
        CONFIGURATION_GROUP,
        row(
            "diagnostics",
            SettingsSection::Advanced,
            "Connection details",
            "The window's connection, server and rendering details, for a bug report.",
            "debug connection rendering diagnostics",
            |_| vec![SettingsAction::OpenDiagnostics],
            |app, row, cx| {
                app.render_button_row(
                    row,
                    row_description("diagnostics").into(),
                    "Show details",
                    SettingsAction::OpenDiagnostics,
                    false,
                    cx,
                )
            },
        ),
    ),
    grouped(
        "Colors",
        row(
            "terminal-colors",
            SettingsSection::Advanced,
            "Terminal colors",
            "Override the theme's terminal colors; colors set by programs stay unchanged.",
            "theme palette ansi override follow",
            |app| {
                let mut stops = Vec::with_capacity(2);
                if app.scoped_appearance().terminal_theme_override {
                    stops.push(SettingsAction::FollowTheme);
                }
                stops.push(SettingsAction::AllThemes(CatalogTarget::Terminal));
                stops
            },
            |app, row, cx| app.render_terminal_colors_row(row, cx),
        ),
    ),
];

/// The registered description of the row `id`, for rows that show it as is.
pub(super) fn row_description(id: &str) -> &'static str {
    ROWS.iter()
        .find(|row| row.id == id)
        .map_or("", |row| row.description)
}

/// The theme list's keyboard order below its title line: its search, filter, More, the
/// rows, the star.
fn theme_grid_stops() -> Vec<SettingsAction> {
    vec![
        SettingsAction::ThemeSearch,
        SettingsAction::ThemeFilter,
        SettingsAction::ThemeMore,
        SettingsAction::ThemeList,
        SettingsAction::ThemeFavorite,
    ]
}

/// The Theme row's stops where it is drawn without the list (search results, Quick
/// Appearance): the mode switch, then Change.
fn theme_row_stops() -> Vec<SettingsAction> {
    vec![
        SettingsAction::AppearanceMode,
        SettingsAction::AllThemes(CatalogTarget::Both),
    ]
}

/// The terminal colors page's keyboard order, before the preview bar's.
fn theme_list_stops() -> Vec<SettingsAction> {
    let mut stops = vec![SettingsAction::ThemeBack];
    stops.extend(theme_grid_stops());
    stops
}

/// Whether `stop` sits in the theme grid, which scrolls on its own.
fn in_theme_grid(stop: Stop) -> bool {
    matches!(
        stop,
        Stop::Control {
            action: SettingsAction::ThemeList | SettingsAction::ThemeFavorite,
            ..
        }
    )
}

fn search_placeholder(section: SettingsSection) -> &'static str {
    if section == SettingsSection::Keyboard {
        "Search by command or key"
    } else {
        "Search settings"
    }
}

/// A query searches all of Settings, except from Keyboard, which keeps search local.
fn searches_all(section: SettingsSection, query: &str) -> bool {
    section != SettingsSection::Keyboard && !query.trim().is_empty()
}

/// Whether `section`'s page, or the results for `query`, list `row`.
fn row_listed(row: &Row, section: SettingsSection, query: &str) -> bool {
    if searches_all(section, query) {
        !row.disclosure
            && (row.matches(query)
                || (row.id == COMMANDS_ROW
                    && commands::search(query).any(commands::CommandSpec::shortcut_editable)))
    } else {
        row.section == section
    }
}

/// The rows `section`'s page, or the results for `query`, list; see [`row_listed`].
fn rows_for(section: SettingsSection, query: &str) -> impl Iterator<Item = &'static Row> {
    ROWS.iter()
        .filter(move |row| row_listed(row, section, query))
}

/// The search in `section` turned from `before` to `after` at `now`: results `after`
/// no longer lists join `unmatched` (rows closing their rooms, each with when it began),
/// which keeps only rows still closing and not listed again. With `snap` none closes.
fn note_unmatched(
    unmatched: &mut Vec<(&'static str, Instant)>,
    section: SettingsSection,
    (before, after): (&str, &str),
    now: Instant,
    snap: bool,
) {
    unmatched.retain(|(id, at)| {
        !folded_by(*at, now)
            && !ROWS
                .iter()
                .any(|row| row.id == *id && row_listed(row, section, after))
    });
    if snap || !searches_all(section, before) || !searches_all(section, after) {
        return;
    }
    for row in ROWS
        .iter()
        .filter(|row| row_listed(row, section, before) && !row_listed(row, section, after))
    {
        if !unmatched.iter().any(|(id, _)| *id == row.id) {
            unmatched.push((row.id, now));
        }
    }
}

/// Whether Quick Appearance shows `row`: Appearance's scope, Window and Theme rows.
fn quick(row: &Row) -> bool {
    row.section == SettingsSection::Appearance
        && (row.header || matches!(row.group, Some("Window" | "Theme")))
}

fn matching_shortcuts<'a>(
    query: &'a str,
    platform: commands::Platform,
    bindings: &'a HashMap<String, String>,
) -> impl Iterator<Item = (usize, &'static commands::CommandSpec)> + 'a {
    let query = query.trim();
    commands::REGISTRY
        .iter()
        .enumerate()
        .filter(move |(_, spec)| {
            spec.shortcut_editable()
                && (query.is_empty()
                    || spec.matches_query(query)
                    || spec
                        .configured_shortcut(platform, bindings)
                        .is_some_and(|binding| {
                            commands::same_shortcut(binding, query)
                                || contains_folded(&controls::key_label(binding), query)
                        }))
        })
}

/// Only editable shortcuts, in the palette's category order.
fn command_groups(
    query: &str,
    platform: commands::Platform,
    bindings: &HashMap<String, String>,
) -> Vec<(commands::CommandCategory, Vec<usize>)> {
    use commands::CommandCategory;
    let mut groups = CommandCategory::ALL.map(|category| (category, Vec::new()));
    for (index, spec) in matching_shortcuts(query, platform, bindings) {
        if let Some((_, entries)) = groups
            .iter_mut()
            .find(|(category, _)| *category == spec.category())
        {
            entries.push(index);
        }
    }
    groups
        .into_iter()
        .filter(|(_, entries)| !entries.is_empty())
        .collect()
}

/// The note under a command given `keys` that terminals read themselves.
fn terminal_key_notice(keys: &str) -> Option<String> {
    commands::terminal_reads(keys).then(|| {
        format!(
            "Terminals no longer receive {} while it runs this command.",
            controls::key_label(keys)
        )
    })
}

/// Where `install` has its agent, as its Settings → Agents card says: each side with its
/// version when it reports one, the Linux side first (`Ubuntu 19.0.0`, `Windows 2.1.3`);
/// empty when it has none.
fn agent_places(distribution: Option<&str>, install: Option<&AgentInstall>) -> Vec<String> {
    let Some(install) = install else {
        return Vec::new();
    };
    [
        (side_name(distribution, AgentSide::Linux), &install.linux),
        (side_name(None, AgentSide::Windows), &install.windows),
    ]
    .into_iter()
    .filter_map(|(side, program)| {
        let program: &AgentProgram = program.as_ref()?;
        Some(match (&program.version, side.is_empty()) {
            (Some(version), true) => version.clone(),
            (Some(version), false) => format!("{side} {version}"),
            (None, _) => side.to_owned(),
        })
    })
    .collect()
}

/// What Settings → Agents calls `side`: the Linux side by the WSL `distribution` it was
/// looked for in, else for this computer.
fn side_name(distribution: Option<&str>, side: AgentSide) -> &str {
    match side {
        AgentSide::Windows => "Windows",
        // Off Windows the host's own programs are the only ones: they go unnamed.
        AgentSide::Linux if !cfg!(windows) => "",
        AgentSide::Linux => distribution.unwrap_or("Linux"),
    }
}

/// The line under `section`'s heading: what its page covers.
fn section_summary(section: SettingsSection) -> &'static str {
    match section {
        SettingsSection::General => "Where new work starts and how it closes.",
        SettingsSection::Terminal => "Your prompt, where shells start and what dev servers do.",
        SettingsSection::Chat => "Where threads open and what Enter does while an agent works.",
        SettingsSection::Agents => "Which agents are installed, and how they ask before acting.",
        SettingsSection::Projects => "Saved folders and their settings.",
        SettingsSection::Appearance => "Theme, window, fonts and pane layout.",
        SettingsSection::Keyboard => "Click a shortcut, then press the new keys.",
        SettingsSection::Notifications => "When Compi tells you a program needs you.",
        SettingsSection::Monitor => "This computer's processes and what they use.",
        SettingsSection::Updates => "Compi's version, what's new and how it updates.",
        SettingsSection::Advanced => "Recovery, performance, the configuration file and colors.",
    }
}

/// Keyboard order: the search field and section list when `pane`, then each row's
/// controls in row order.
fn focus_order(
    pane: bool,
    rows: impl IntoIterator<Item = (&'static str, Vec<SettingsAction>)>,
) -> Vec<Stop> {
    let mut order = Vec::new();
    if pane {
        order.push(Stop::Search);
        order.extend(SettingsSection::ALL.map(Stop::Section));
    }
    for (row, actions) in rows {
        order.extend(
            actions
                .into_iter()
                .map(|action| Stop::Control { row, action }),
        );
    }
    order
}

/// Shell's choices, in the order its dropdown lists them.
const WINDOWS_SHELLS: [WindowsShell; 3] = [
    WindowsShell::Automatic,
    WindowsShell::PowerShell,
    WindowsShell::Wsl,
];

/// The stop after (or before) `current` in `order`, wrapping; the first (or last)
/// when `current` is not in it.
fn step(order: &[Stop], current: Option<Stop>, forward: bool) -> Option<Stop> {
    let last = order.len().checked_sub(1)?;
    let at = current.and_then(|current| order.iter().position(|stop| *stop == current));
    Some(
        order[match (at, forward) {
            (Some(at), true) => (at + 1) % order.len(),
            (Some(0), false) => last,
            (Some(at), false) => at - 1,
            (None, true) => 0,
            (None, false) => last,
        }],
    )
}

/// The Settings panes of `node`: content panes, and terminal views on either side.
fn settings_leaves<'a>(node: &'a LayoutNode, output: &mut Vec<&'a PaneId>) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            settings_leaves(first, output);
            settings_leaves(second, output);
        }
        leaf => {
            if let (Some(pane_id), Some(PaneContent::Settings(_))) =
                (leaf.leaf_pane(), leaf.content())
            {
                output.push(pane_id);
            }
        }
    }
}

/// What typing in, entering and leaving the search field of Settings pane `pane_id` do.
fn settings_search_events(
    pane_id: &PaneId,
    search: &Entity<InputState>,
    cx: &mut Context<CompiApp>,
) -> gpui::Subscription {
    let changed = pane_id.clone();
    cx.subscribe(search, move |this, search, event: &InputEvent, cx| {
        match event {
            InputEvent::Change => {
                let query = search.read(cx).value().to_lowercase();
                if let Some(pane) = this.settings.panes.get_mut(&changed) {
                    pane.search_for(query);
                    pane.scroll.handle.set_offset(point(px(0.0), px(0.0)));
                }
            }
            // A click in the field moves the highlight there.
            InputEvent::Focus => {
                this.settings.focus = Some(SettingsFocus {
                    host: SettingsHost::Pane(changed.clone()),
                    stop: Stop::Search,
                });
            }
            // Leaving an empty field folds it back behind its icon.
            InputEvent::Blur => {
                let Some(pane) = this.settings.panes.get(&changed) else {
                    return;
                };
                let host = SettingsHost::Pane(changed.clone());
                if !pane.query.trim().is_empty()
                    || this.settings.focus.as_ref()
                        != Some(&SettingsFocus {
                            host: host.clone(),
                            stop: Stop::Search,
                        })
                {
                    return;
                }
                let section = pane.section;
                this.settings.focus = Some(SettingsFocus {
                    host,
                    stop: Stop::Section(section),
                });
            }
            InputEvent::PressEnter { .. } => return,
        }
        cx.notify();
    })
}

/// What typing in and entering the theme search field of Settings pane `pane_id` do.
fn theme_search_events(
    pane_id: &PaneId,
    theme_search: &Entity<InputState>,
    cx: &mut Context<CompiApp>,
) -> gpui::Subscription {
    let changed = pane_id.clone();
    cx.subscribe(theme_search, move |this, search, event: &InputEvent, cx| {
        match event {
            InputEvent::Change => {
                let query = search.read(cx).value().to_lowercase();
                if let Some(catalog) = &mut this.theme_catalog
                    && catalog.pane == changed
                {
                    catalog.query = query;
                }
            }
            InputEvent::Focus => {
                this.settings.focus = Some(SettingsFocus {
                    host: SettingsHost::Pane(changed.clone()),
                    stop: Stop::Control {
                        row: this.theme_stop_row(&changed),
                        action: SettingsAction::ThemeSearch,
                    },
                });
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => return,
        }
        cx.notify();
    })
}

impl CompiApp {
    /// The rows the Settings pane `pane` shows now.
    fn pane_rows(&self, pane: &SettingsPane) -> Vec<&'static Row> {
        pane.advanced
            .rows(pane.section, &pane.query)
            .filter(|row| (row.shown)(self))
            .collect()
    }

    /// What `pane` draws for `section` and `query`: [`CompiApp::pane_rows`] with the
    /// rows of a disclosure closed a moment ago, still folding away, or, while
    /// searching, the results that stopped matching a moment ago, still closing where
    /// they stood; and how each comes and goes.
    fn drawn_pane_rows(
        &self,
        pane: &SettingsPane,
        section: SettingsSection,
        query: &str,
    ) -> Vec<(&'static Row, Fold)> {
        let now = Instant::now();
        if searches_all(section, query) {
            let closing = |row: &Row| {
                pane.unmatched
                    .iter()
                    .any(|(id, at)| *id == row.id && !folded_by(*at, now))
            };
            return ROWS
                .iter()
                .filter_map(|row| {
                    if row_listed(row, section, query) {
                        Some((row, Fold::Still))
                    } else {
                        closing(row).then_some((row, Fold::Folding(false)))
                    }
                })
                .filter(|(row, _)| (row.shown)(self))
                .collect();
        }
        pane.advanced
            .drawn_rows(section, query, Some(now))
            .filter(|(row, _)| (row.shown)(self))
            .collect()
    }

    /// The Appearance rows Quick Appearance shows now, in page order: the scope (on its
    /// title line), the theme, then Window.
    fn quick_rows(&self) -> impl Iterator<Item = &'static Row> {
        rows_for(SettingsSection::Appearance, "").filter(|row| quick(row) && (row.shown)(self))
    }

    /// The keyboard order where `host` draws.
    fn settings_order(&self, host: &SettingsHost) -> Vec<Stop> {
        let pane_id = match host {
            SettingsHost::Quick => {
                // Quick Appearance draws the theme as the mode switch and the theme in
                // effect with its Change, never the list.
                let mut order = focus_order(
                    false,
                    self.quick_rows().map(|row| {
                        if row.id == THEME_ROW {
                            (row.id, theme_row_stops())
                        } else {
                            (row.id, (row.stops)(self))
                        }
                    }),
                );
                order.push(Stop::Control {
                    row: "all-settings",
                    action: SettingsAction::OpenSettings,
                });
                return order;
            }
            SettingsHost::Pane(pane_id) => pane_id,
        };
        let Some(pane) = self.settings.panes.get(pane_id) else {
            return Vec::new();
        };
        let mut order = if self.theme_list_shown(pane_id) {
            focus_order(true, [(THEME_LIST_ROW, theme_list_stops())])
        } else {
            let rows = self.pane_rows(pane);
            focus_order(
                true,
                rows.iter().map(|row| {
                    if row.id == COMMANDS_ROW {
                        (row.id, self.command_stops(pane))
                    } else {
                        (row.id, (row.stops)(self))
                    }
                }),
            )
        };
        if self.theme_bar_shown(pane_id) {
            order.extend(
                [SettingsAction::ThemeCancel, SettingsAction::ThemeApply].map(|action| {
                    Stop::Control {
                        row: THEME_BAR_ROW,
                        action,
                    }
                }),
            );
        }
        order
    }

    /// Whether the Settings pane `pane_id` shows the terminal colors page (a theme grid
    /// for the terminal colors override) in place of Advanced.
    fn theme_list_shown(&self, pane_id: &PaneId) -> bool {
        self.theme_catalog.as_ref().is_some_and(|catalog| {
            &catalog.pane == pane_id && catalog.list && catalog.target == CatalogTarget::Terminal
        }) && self
            .settings
            .panes
            .get(pane_id)
            .is_some_and(|pane| pane.query.trim().is_empty())
    }

    /// The row the theme grid's controls belong to in `pane_id`: the terminal colors
    /// page's, or Appearance's theme row.
    fn theme_stop_row(&self, pane_id: &PaneId) -> &'static str {
        if self.theme_list_shown(pane_id) {
            THEME_LIST_ROW
        } else {
            THEME_ROW
        }
    }

    /// Whether the Settings pane `pane_id` shows the theme preview's Apply / Cancel bar.
    fn theme_bar_shown(&self, pane_id: &PaneId) -> bool {
        self.theme_catalog
            .as_ref()
            .is_some_and(|catalog| &catalog.pane == pane_id && catalog.awaiting_decision())
    }

    /// The Settings pane whose control has the keyboard highlight.
    fn highlighted_pane(&self) -> Option<PaneId> {
        match &self.settings.focus.as_ref()?.host {
            SettingsHost::Pane(pane) => Some(pane.clone()),
            SettingsHost::Quick => None,
        }
    }

    /// Rows shown in any Settings pane this window draws.
    fn shown_settings_rows(&self) -> Vec<&'static Row> {
        let mut rows: Vec<&'static Row> = Vec::new();
        for pane in self.shown_content_panes() {
            if let Some(pane) = self.settings.panes.get(pane) {
                for row in self.pane_rows(pane) {
                    if !rows.iter().any(|shown| shown.id == row.id) {
                        rows.push(row);
                    }
                }
            }
        }
        rows
    }

    /// Whether a Settings pane this window draws shows the row `id`.
    pub(super) fn settings_row_shown(&self, id: &str) -> bool {
        self.shown_settings_rows().iter().any(|row| row.id == id)
    }

    /// Whether a Settings pane this window draws shows rows of `section`.
    fn settings_section_shown(&self, section: SettingsSection) -> bool {
        self.shown_settings_rows()
            .iter()
            .any(|row| row.section == section)
    }

    /// The scroll `host` keeps; with `grid`, a pane's theme grid scroll.
    fn settings_scroll_mut(
        &mut self,
        host: &SettingsHost,
        grid: bool,
    ) -> Option<&mut SettingsScroll> {
        match host {
            SettingsHost::Quick => Some(&mut self.settings.quick),
            SettingsHost::Pane(pane) => self.settings.panes.get_mut(pane).map(|pane| {
                if grid {
                    &mut pane.grid
                } else {
                    &mut pane.scroll
                }
            }),
        }
    }

    /// Moves the keyboard highlight to `stop` where `host` draws, scrolling it into view.
    /// On a section icon it shows only once a key moves it (see `settings_pane_key_down`).
    pub(super) fn set_settings_focus(&mut self, host: SettingsHost, stop: Stop) {
        if let Some(scroll) = self.settings_scroll_mut(&host, in_theme_grid(stop)) {
            scroll.to_focus = true;
        }
        self.settings.focus = Some(SettingsFocus { host, stop });
        self.settings.section_ring = false;
    }

    /// Whether `action` of `row` has the keyboard highlight.
    pub(super) fn settings_focused(&self, row: &RowCx, action: SettingsAction) -> bool {
        self.settings.focus.as_ref().is_some_and(|focus| {
            focus.host == row.host
                && focus.stop
                    == Stop::Control {
                        row: row.row,
                        action,
                    }
        })
    }

    /// The Shell prompt row in the Settings pane that has the keyboard highlight.
    pub(super) fn prompt_row_cx(&self) -> Option<RowCx> {
        let host = self
            .settings
            .focus
            .as_ref()
            .map(|focus| focus.host.clone())
            .filter(|host| matches!(host, SettingsHost::Pane(_)))?;
        Some(RowCx {
            host,
            row: PROMPT_ROW,
            title: "Shell prompt",
            compact: false,
            header: false,
        })
    }

    /// Highlights `action` of `row`, as a click on it does.
    pub(super) fn focus_settings_control(&mut self, row: &RowCx, action: SettingsAction) {
        self.set_settings_focus(
            row.host.clone(),
            Stop::Control {
                row: row.row,
                action,
            },
        );
    }

    /// A click on a control: it takes the highlight and does what it does.
    pub(super) fn settings_click(
        &self,
        row: &RowCx,
        action: SettingsAction,
        cx: &Context<Self>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let row = row.clone();
        cx.listener(move |this, _, window, cx| {
            this.focus_settings_control(&row, action);
            this.activate_settings_action(action, window, cx);
            cx.stop_propagation();
            cx.notify();
        })
    }

    /// From a chat, visit Settings in place. Otherwise reuse the window's Settings
    /// pane, show Settings over a terminal, or open beside the focused pane.
    pub(super) fn open_settings(
        &mut self,
        section: Option<SettingsSection>,
        stop: Option<Stop>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            self.dismiss_overlay();
        }
        self.reset_projects_page();
        self.popup = None;
        // Asked while the pane Settings opens from still has the keyboard.
        self.read_chat_agents(cx);
        if let Some(PaneContent::Chat(chat)) = self.focused_pane_content()
            && let Some(pane_id) = self.focused_pane().cloned()
        {
            if !self.settings_over_chat(&pane_id, &chat.id) {
                let page = SettingsPane::new(
                    &pane_id,
                    section.unwrap_or_default(),
                    Some(chat.id.clone()),
                    window,
                    cx,
                );
                self.settings.exits.remove(&pane_id);
                self.settings.panes.insert(pane_id.clone(), page);
                self.settings_scope = SettingsScope::Global;
            }
            self.focus_open_settings(pane_id.clone(), section, stop, window, cx);
            if let Some(handle) = self.settings_keyboard(&pane_id, cx) {
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
            return;
        }
        if let Some(pane) = self.focused_pane()
            && self.focused_view().is_some()
        {
            self.settings.origin = Some(pane.clone());
        }
        if let Some((session, tab, pane_id)) = self.window_settings_pane() {
            if self.selected_tab().map(|tab| &tab.id) != Some(&tab) {
                if let Some(workspace) = &self.workspace {
                    self.state.select_session(workspace, &session);
                }
                self.select_terminal(tab, false);
            }
            self.reveal_view(&pane_id);
            self.focus_pane(pane_id.clone());
            self.focus_open_settings(pane_id, section, stop, window, cx);
            return;
        }
        let content = PaneContent::Settings(SettingsContent {
            section: section.unwrap_or_default(),
        });
        let beside = self.focused_pane().cloned().or_else(|| {
            let mut leaves = Vec::new();
            collect_leaves(&self.selected_tab()?.layout, &mut leaves);
            leaves.into_iter().next().map(|(pane, _)| pane)
        });
        self.settings_scope = SettingsScope::Global;
        self.settings.pending = Some(stop.unwrap_or(Stop::Section(section.unwrap_or_default())));
        if let Some(terminal) = self.focused_terminal() {
            self.show_view(&terminal, content, window, cx);
            return;
        }
        match beside {
            Some(beside) => {
                self.open_content_beside(&beside, content);
            }
            // No tab to open beside: Settings gets a tab of its own.
            None => {
                let Some(session_id) = self
                    .state
                    .selected_session
                    .clone()
                    .or_else(|| Some(self.workspace.as_ref()?.sessions.first()?.id.clone()))
                else {
                    self.settings.pending = None;
                    self.global_error = Some("Open a workspace first".into());
                    return;
                };
                self.mutate(
                    WorkspaceMutation::CreateContentTab {
                        session_id,
                        label: String::new(),
                        content,
                    },
                    true,
                );
            }
        }
    }

    fn focus_open_settings(
        &mut self,
        pane_id: PaneId,
        section: Option<SettingsSection>,
        stop: Option<Stop>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut current = section.unwrap_or_default();
        if let Some(pane) = self.settings.panes.get_mut(&pane_id) {
            if let Some(section) = section {
                pane.show_section(section, window, cx);
                pane.query.clear();
                pane.search
                    .update(cx, |search, cx| search.set_value("", window, cx));
            }
            current = pane.section;
            pane.scroll.handle.set_offset(point(px(0.0), px(0.0)));
        }
        self.set_settings_focus(
            SettingsHost::Pane(pane_id),
            stop.unwrap_or(Stop::Section(current)),
        );
    }

    pub(super) fn settings_over_chat(&self, pane_id: &PaneId, chat: &str) -> bool {
        self.settings
            .panes
            .get(pane_id)
            .and_then(|ui| ui.over_chat.as_deref())
            == Some(chat)
    }

    /// Opens Settings on the theme grid for `target`: Appearance's, or Advanced's
    /// terminal colors page. Quick Appearance's theme and Browse themes come here.
    pub(super) fn open_theme_settings(
        &mut self,
        target: CatalogTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (section, row) = match target {
            CatalogTarget::Both => (SettingsSection::Appearance, THEME_ROW),
            CatalogTarget::Terminal => (SettingsSection::Advanced, THEME_LIST_ROW),
        };
        let stop = Stop::Control {
            row,
            action: SettingsAction::ThemeList,
        };
        self.settings.pending = None;
        self.open_settings(Some(section), Some(stop), window, cx);
        if self.settings.pending.is_some() {
            // The pane opens with the next workspace update.
            self.settings.pending_themes = Some(target);
        } else if let Some(SettingsHost::Pane(pane)) = self.settings_focus_host() {
            self.start_theme_session(pane, target, true);
        }
    }

    /// The Settings pane of this window: in the selected tab if it has one, else in
    /// another tab the window shows.
    fn window_settings_pane(&self) -> Option<(SessionId, TabId, PaneId)> {
        let workspace = self.workspace.as_ref()?;
        let selected = self.selected_tab().map(|tab| &tab.id);
        let mut found = None;
        for session in &workspace.sessions {
            for tab in self.state.visible_tabs(session) {
                let mut panes = Vec::new();
                settings_leaves(&tab.layout, &mut panes);
                let Some(pane) = panes.first() else {
                    continue;
                };
                let hit = (session.id.clone(), tab.id.clone(), (*pane).clone());
                if selected == Some(&tab.id) {
                    return Some(hit);
                }
                found.get_or_insert(hit);
            }
        }
        found
    }

    /// Settings moved from `from` to pane `to` with its view: its search, section,
    /// scroll and keyboard highlight go along.
    pub(super) fn move_settings_pane(
        &mut self,
        from: &PaneId,
        to: &PaneId,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut pane) = self.settings.panes.remove(from) {
            pane._events = settings_search_events(to, &pane.search, cx);
            pane._theme_events = theme_search_events(to, &pane.theme_search, cx);
            pane.projects.follow_pane(to, cx);
            self.settings.panes.insert(to.clone(), pane);
        }
        if let Some(focus) = &mut self.settings.focus
            && focus.host == SettingsHost::Pane(from.clone())
        {
            focus.host = SettingsHost::Pane(to.clone());
        }
        if let Some(catalog) = &mut self.theme_catalog
            && catalog.pane == *from
        {
            catalog.pane = to.clone();
        }
    }

    /// Before drawing: state for each Settings pane shown, its section sent to the
    /// daemon when it changed, the shell prompt detected when its group shows, and where
    /// the agents are installed looked up when their cards show.
    pub(super) fn prepare_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let moving = self.views.moving_from();
        // A page drawn in the last frame that this one no longer shows where it stood
        // (Back to the shell, its pane or tab closed) fades out there. One only hidden,
        // its tab in the background or another pane zoomed, keeps its state.
        let now = Instant::now();
        self.settings
            .exits
            .retain(|_, exit| now.saturating_duration_since(exit.at) < motion::panel_out());
        let reduced = motion::reduced();
        let leaving: Vec<(PaneId, layout::Rect)> = self
            .settings
            .panes
            .iter()
            .filter_map(|(pane, ui)| {
                let rect = ui.drawn.take()?;
                (!reduced && moving != Some(pane) && !self.settings_page_stays(pane, ui, workspace))
                    .then(|| (pane.clone(), rect))
            })
            .collect();
        for (pane_id, rect) in leaving {
            if let Some(pane) = self.settings.panes.remove(&pane_id) {
                let exit = SettingsExit {
                    pane,
                    rect,
                    at: now,
                };
                self.settings.exits.insert(pane_id, exit);
            }
        }
        self.settings.panes.retain(|pane, ui| {
            moving == Some(pane)
                || settings_owner_matches(
                    ui.over_chat.as_deref(),
                    content::find_pane_content(workspace, pane),
                )
        });
        let shown: Vec<(PaneId, SettingsSection)> = self
            .shown_content_panes()
            .filter_map(|pane| {
                let settings = content::find_pane_content(workspace, pane)?.settings()?;
                Some((pane.clone(), settings.section))
            })
            .collect();
        for (pane_id, daemon) in shown {
            match self.settings.panes.get_mut(&pane_id) {
                None => {
                    self.settings.exits.remove(&pane_id);
                    let pane = SettingsPane::new(&pane_id, daemon, None, window, cx);
                    self.settings.panes.insert(pane_id.clone(), pane);
                    if let Some(stop) = self.settings.pending.take() {
                        self.set_settings_focus(SettingsHost::Pane(pane_id.clone()), stop);
                    }
                    if let Some(target) = self.settings.pending_themes.take() {
                        self.start_theme_session(pane_id.clone(), target, true);
                    }
                    self.apply_pending_query(window, cx);
                    // Settings opened another way (`compi settings`, a restored pane).
                    if self.settings.chat_agents_asked == 0 {
                        self.read_chat_agents(cx);
                    }
                }
                Some(pane) => {
                    if pane.sent == Some(daemon) {
                        pane.sent = None;
                        pane.persisted = daemon;
                    } else if pane.sent.is_some() && !self.mutation_pending {
                        // The change did not apply; show what the daemon has.
                        pane.sent = None;
                        pane.persisted = daemon;
                        pane.show_section(daemon, window, cx);
                    } else if pane.sent.is_none() && daemon != pane.persisted {
                        pane.persisted = daemon;
                        pane.show_section(daemon, window, cx);
                    }
                }
            }
            let Some(pane) = self.settings.panes.get_mut(&pane_id) else {
                continue;
            };
            if pane.section != pane.persisted && pane.sent.is_none() && !self.mutation_pending {
                pane.sent = Some(pane.section);
                let content = PaneContent::Settings(SettingsContent {
                    section: pane.section,
                });
                self.mutate(
                    WorkspaceMutation::UpdateContent {
                        pane_id: pane_id.clone(),
                        content,
                    },
                    false,
                );
            }
        }
        // A highlight on the section icons stays on the section shown, however it
        // changed (`compi settings`, a restored pane).
        if let Some(focus) = &mut self.settings.focus
            && let (SettingsHost::Pane(pane), Stop::Section(section)) =
                (&focus.host, &mut focus.stop)
            && let Some(ui) = self.settings.panes.get(pane)
        {
            *section = ui.section;
        }
        if self
            .settings
            .focus
            .as_ref()
            .is_some_and(|focus| match &focus.host {
                SettingsHost::Pane(pane) => !self.settings.panes.contains_key(pane),
                SettingsHost::Quick => false,
            })
        {
            self.settings.focus = None;
        }
        // The theme session lasts while its pane shows its section and, once the pane
        // had the keyboard, while it keeps it.
        if let Some((pane_id, section)) = self
            .theme_catalog
            .as_ref()
            .map(|catalog| (catalog.pane.clone(), catalog.section()))
        {
            let focused = self.focused_pane() == Some(&pane_id);
            let shows = self
                .settings
                .panes
                .get(&pane_id)
                .is_some_and(|pane| pane.section == section && pane.query.trim().is_empty());
            let held = self.theme_catalog.as_mut().is_some_and(|catalog| {
                catalog.held |= focused;
                catalog.held
            });
            if !shows || (held && !focused) {
                self.cancel_catalog_preview();
                if self.popup == Some(Popup::CatalogMenu) {
                    self.popup = None;
                }
            }
        }
        // The Appearance page always shows the theme grid, so it always has a session.
        let appearance = self
            .shown_content_panes()
            .find(|pane| {
                self.settings.panes.get(*pane).is_some_and(|ui| {
                    ui.section == SettingsSection::Appearance && ui.query.trim().is_empty()
                })
            })
            .cloned();
        if self.theme_catalog.is_none()
            && let Some(pane_id) = appearance
        {
            self.start_theme_session(pane_id.clone(), CatalogTarget::Both, true);
            let query = self
                .settings
                .panes
                .get(&pane_id)
                .map(|ui| ui.theme_search.read(cx).value().to_lowercase());
            if let (Some(catalog), Some(query)) = (&mut self.theme_catalog, query) {
                catalog.query = query;
            }
        }
        // A control clicked while a search field had the keyboard takes it.
        if let Some(pane_id) = self.focused_pane().cloned()
            && let Some(pane) = self.settings.panes.get(&pane_id)
            && (pane.search.focus_handle(cx).is_focused(window)
                || pane.theme_search.focus_handle(cx).is_focused(window)
                || pane.projects.has_keyboard(window, cx))
            && let Some(keyboard) = self.settings_keyboard(&pane_id, cx)
            && !keyboard.is_focused(window)
        {
            window.focus(&keyboard, cx);
        }
        let prompt = self.settings_row_shown(PROMPT_ROW);
        if prompt && !self.settings.prompt_shown {
            self.enter_prompt_settings();
        }
        self.settings.prompt_shown = prompt;
        let agents = self.settings_row_shown(AGENTS_ROW);
        if agents && !self.settings.agents_shown {
            self.read_agent_installs(cx);
        }
        self.settings.agents_shown = agents;
        self.prepare_projects_page(window, cx);
    }

    /// The page drawn in `pane` last frame shows there this frame too, or is only
    /// hidden: its tab is in the background or another pane is zoomed.
    fn settings_page_stays(
        &self,
        pane: &PaneId,
        ui: &SettingsPane,
        workspace: &compi_protocol::WorkspaceSnapshot,
    ) -> bool {
        let owned = settings_owner_matches(
            ui.over_chat.as_deref(),
            content::find_pane_content(workspace, pane),
        );
        if owned && self.shown_content_panes().any(|shown| shown == pane) {
            return true;
        }
        let in_tab = |tab: &WorkspaceTab| leaf_node(&tab.layout, pane).is_some();
        let exists = workspace
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .any(in_tab);
        exists && (!self.selected_tab().is_some_and(in_tab) || self.zoom_layout.is_some())
    }

    /// The tiled pane `pane_id`, drawn at `rect`, shows its Settings page this frame.
    pub(super) fn note_settings_drawn(&self, pane_id: &PaneId, rect: layout::Rect) {
        let Some(ui) = self.settings.panes.get(pane_id) else {
            return;
        };
        let content = self
            .workspace
            .as_ref()
            .and_then(|workspace| content::find_pane_content(workspace, pane_id));
        if settings_owner_matches(ui.over_chat.as_deref(), content) {
            ui.drawn.set(Some(rect));
        }
    }

    /// A pane's Settings state, live or fading out.
    fn settings_pane(&self, pane_id: &PaneId) -> Option<&SettingsPane> {
        self.settings
            .panes
            .get(pane_id)
            .or_else(|| self.settings.exits.get(pane_id).map(|exit| &exit.pane))
    }

    /// The Settings pages fading out, with where each stood.
    pub(super) fn settings_exits(&self) -> Vec<(PaneId, layout::Rect)> {
        self.settings
            .exits
            .iter()
            .filter(|(_, exit)| exit.at.elapsed() < motion::panel_out())
            .map(|(pane, exit)| (pane.clone(), exit.rect))
            .collect()
    }

    /// How far what now shows in `pane_id` has come in over a Settings page fading out
    /// there: 0 to 1, or `None` when no page is leaving it.
    pub(super) fn settings_fade_in(&self, pane_id: &PaneId) -> Option<f32> {
        let exit = self.settings.exits.get(pane_id)?;
        let t = exit.at.elapsed().as_secs_f32() / motion::panel_out().as_secs_f32();
        (t < 1.0).then(|| motion::ease_out_cubic(t))
    }

    /// A Settings page fading out where it stood, as it was scrolled. A cover takes its
    /// pointer; the pane drawn over it takes clicks and hover.
    pub(super) fn render_settings_exit(
        &self,
        pane_id: &PaneId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let exit = self.settings.exits.get(pane_id)?;
        let (pane, width) = (&exit.pane, exit.rect.width);
        let colors = *self.colors();
        let view = PageView {
            section: pane.section,
            query: &pane.query,
            leaving: Some(pane.scroll.handle.offset()),
        };
        let root = div()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .child(self.render_settings_header(pane_id, pane, width, cx))
            .child(self.render_settings_page(pane_id, pane, view, width, cx));
        let page = self.scaled(crate::config::UiTextArea::Interface, root);
        let id = ElementId::Name(format!("settings-exit-{}", pane_id.as_str()).into());
        let exit = motion::reveal(id, false, motion::PANEL, page, |page, frame| {
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .opacity(frame.progress)
                .when(frame.progress > 0.0, |gone| {
                    gone.child(page).child(
                        div()
                            .id("settings-exit-cover")
                            .absolute()
                            .inset_0()
                            .occlude(),
                    )
                })
                .into_any_element()
        })
        .leaving();
        Some(exit.into_any_element())
    }

    /// Where the keyboard highlight is: a Settings pane, or Quick Appearance.
    pub(super) fn settings_focus_host(&self) -> Option<SettingsHost> {
        Some(self.settings.focus.as_ref()?.host.clone())
    }

    /// Whether Settings pane `pane` shows `section` (and no search).
    pub(super) fn settings_pane_shows(&self, pane: &PaneId, section: SettingsSection) -> bool {
        self.settings
            .panes
            .get(pane)
            .is_some_and(|ui| ui.section == section && ui.query.trim().is_empty())
    }

    /// The Projects page's fields of Settings pane `pane`; without one, of the pane
    /// with the highlight, else of any.
    pub(super) fn page_project_fields(&self, pane: Option<&PaneId>) -> Option<&ProjectFields> {
        let pane = pane.or_else(|| match &self.settings.focus.as_ref()?.host {
            SettingsHost::Pane(pane) => Some(pane),
            SettingsHost::Quick => None,
        });
        match pane {
            Some(pane) => self.settings.panes.get(pane),
            None => self.settings.panes.values().next(),
        }
        .map(|ui| &ui.projects)
    }

    pub(super) fn project_fields_mut(&mut self, pane: &PaneId) -> Option<&mut ProjectFields> {
        self.settings.panes.get_mut(pane).map(|ui| &mut ui.projects)
    }

    /// The Projects page's fields of every Settings pane.
    pub(super) fn project_fields_each(&mut self) -> impl Iterator<Item = &mut ProjectFields> {
        self.settings.panes.values_mut().map(|ui| &mut ui.projects)
    }

    /// Moves the highlight of Settings pane `pane_id` to the next stop (or, not
    /// `forward`, the one before), and the keyboard with it.
    pub(super) fn step_settings_focus(
        &mut self,
        pane_id: &PaneId,
        forward: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let host = SettingsHost::Pane(pane_id.clone());
        let order = self.settings_order(&host);
        let current = self
            .settings
            .focus
            .as_ref()
            .filter(|focus| focus.host == host)
            .map(|focus| focus.stop);
        if let Some(next) = step(&order, current, forward) {
            self.set_settings_focus(host, next);
            self.apply_settings_focus(pane_id, window, cx);
        }
    }

    /// Whether `pane` is a Settings pane with client state, and its focus handle.
    pub(super) fn settings_pane_focus(&self, pane: &PaneId) -> Option<&FocusHandle> {
        self.settings.panes.get(pane).map(|pane| &pane.focus)
    }

    /// Whether `focused` is inside one of this window's Settings panes.
    pub(super) fn settings_owns(&self, focused: &FocusHandle, window: &Window, cx: &App) -> bool {
        self.settings.panes.values().any(|pane| {
            *focused == pane.focus
                || pane.focus.contains_focused(window, cx)
                || pane.search.focus_handle(cx) == *focused
                || pane.theme_search.focus_handle(cx) == *focused
                || pane.projects.owns(focused, cx)
        })
    }

    /// Where the keyboard goes in the focused Settings pane `pane`: its search field
    /// unless a control has the highlight there, the theme list's search field when
    /// that has it.
    pub(super) fn settings_keyboard(&self, pane: &PaneId, cx: &App) -> Option<FocusHandle> {
        let ui = self.settings.panes.get(pane)?;
        let stop = self
            .settings
            .focus
            .as_ref()
            .filter(|focus| focus.host == SettingsHost::Pane(pane.clone()))
            .map(|focus| focus.stop);
        Some(match stop {
            None | Some(Stop::Search) => ui.search.focus_handle(cx),
            Some(Stop::Control {
                action: SettingsAction::MonitorReadings,
                ..
            }) if ui.section == SettingsSection::Monitor && ui.query.trim().is_empty() => {
                self.monitor_pane_focus(pane).unwrap_or(&ui.focus).clone()
            }
            Some(Stop::Control {
                action: SettingsAction::ThemeSearch,
                ..
            }) => ui.theme_search.focus_handle(cx),
            Some(Stop::Control {
                action: SettingsAction::ProjectSearch,
                ..
            }) => ui.projects.search_focus(cx),
            Some(Stop::Control {
                action: SettingsAction::Project(ProjectControl::Name),
                ..
            }) => ui.projects.name_focus(cx),
            Some(_) => ui.focus.clone(),
        })
    }

    /// The focused Settings pane's search field, its theme list's, or a field of the
    /// Projects page has the keyboard.
    pub(super) fn settings_search_has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focused_pane()
            .and_then(|pane| self.settings.panes.get(pane))
            .is_some_and(|pane| {
                pane.search.focus_handle(cx).is_focused(window)
                    || pane.theme_search.focus_handle(cx).is_focused(window)
                    || pane.projects.has_keyboard(window, cx)
            })
    }

    /// Keys in the focused Settings pane's search fields, before the field's own: Tab
    /// and Down move on to the controls, Escape clears the search or leaves (Settings,
    /// or the theme list). The Projects page's fields have their own
    /// (`projects_field_key`).
    pub(super) fn settings_search_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings_search_has_keyboard(window, cx) {
            return false;
        }
        let Some(pane_id) = self.focused_pane().cloned() else {
            return false;
        };
        let modifiers = &key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return false;
        }
        if self
            .settings
            .panes
            .get(&pane_id)
            .is_some_and(|pane| pane.projects.has_keyboard(window, cx))
        {
            return self.projects_field_key(&pane_id, key, window, cx);
        }
        let themes = self
            .settings
            .panes
            .get(&pane_id)
            .is_some_and(|pane| pane.theme_search.focus_handle(cx).is_focused(window));
        let host = SettingsHost::Pane(pane_id.clone());
        let field = if themes {
            Stop::Control {
                row: self.theme_stop_row(&pane_id),
                action: SettingsAction::ThemeSearch,
            }
        } else {
            Stop::Search
        };
        match key.key.as_str() {
            "tab" | "down" | "enter" => {
                let order = self.settings_order(&host);
                let forward = !(key.key == "tab" && modifiers.shift);
                let next = if key.key == "tab" {
                    step(&order, Some(field), forward)
                } else if themes {
                    // Down and Enter go to the theme rows.
                    Some(Stop::Control {
                        row: self.theme_stop_row(&pane_id),
                        action: SettingsAction::ThemeList,
                    })
                } else {
                    // Down and Enter go to the first result.
                    order
                        .iter()
                        .find(|stop| matches!(stop, Stop::Control { .. }))
                        .copied()
                };
                if let Some(next) = next {
                    self.set_settings_focus(host, next);
                    self.apply_settings_focus(&pane_id, window, cx);
                }
                true
            }
            "escape" if themes => {
                let Some(pane) = self.settings.panes.get(&pane_id) else {
                    return false;
                };
                if pane.theme_search.read(cx).value().is_empty() {
                    self.settings_escape(&pane_id, window, cx);
                } else {
                    pane.theme_search
                        .update(cx, |search, cx| search.set_value("", window, cx));
                    if let Some(catalog) = &mut self.theme_catalog {
                        catalog.query.clear();
                    }
                }
                self.apply_settings_focus(&pane_id, window, cx);
                true
            }
            "escape" => {
                let Some(pane) = self.settings.panes.get_mut(&pane_id) else {
                    return false;
                };
                if pane.query.is_empty() {
                    // An empty field folds back into the search icon.
                    self.collapse_settings_search(&pane_id, window, cx);
                } else {
                    pane.query.clear();
                    pane.search
                        .update(cx, |search, cx| search.set_value("", window, cx));
                }
                true
            }
            _ => false,
        }
    }

    /// Escape cancels a theme preview or leaves a detail page first. Otherwise it
    /// moves the highlight to the section strip, then returns to the terminal.
    pub(super) fn settings_escape(&mut self, pane_id: &PaneId, window: &mut Window, cx: &mut App) {
        let host = SettingsHost::Pane(pane_id.clone());
        if self.theme_bar_shown(pane_id) {
            self.cancel_theme_preview();
            self.settle_theme_focus(pane_id);
        } else if self.theme_list_shown(pane_id) {
            self.close_theme_list();
            self.focus_theme_origin(pane_id);
        } else if self.settings.project_selected.is_some()
            && self.settings_pane_shows(pane_id, SettingsSection::Projects)
        {
            self.back_to_projects(host);
        } else if self
            .settings
            .focus
            .as_ref()
            .is_some_and(|focus| focus.host == host && matches!(focus.stop, Stop::Section(_)))
        {
            self.leave_settings(pane_id, window, cx);
        } else if let Some(section) = self.settings.panes.get(pane_id).map(|pane| pane.section) {
            self.set_settings_focus(host, Stop::Section(section));
        }
    }

    /// After a theme decision: a highlight on a control that went away (the bar's)
    /// goes back to the control that opened the theme list.
    fn settle_theme_focus(&mut self, pane_id: &PaneId) {
        let host = SettingsHost::Pane(pane_id.clone());
        let order = self.settings_order(&host);
        if self
            .settings
            .focus
            .as_ref()
            .is_some_and(|focus| focus.host == host && !order.contains(&focus.stop))
        {
            self.focus_theme_origin(pane_id);
        }
    }

    /// The highlight back on the control that opened the terminal colors page, or on
    /// the theme grid.
    fn focus_theme_origin(&mut self, pane_id: &PaneId) {
        let section = self.settings.panes.get(pane_id).map(|pane| pane.section);
        let stop = match section {
            Some(SettingsSection::Advanced) => Stop::Control {
                row: "terminal-colors",
                action: SettingsAction::AllThemes(CatalogTarget::Terminal),
            },
            _ => Stop::Control {
                row: THEME_ROW,
                action: SettingsAction::ThemeList,
            },
        };
        self.set_settings_focus(SettingsHost::Pane(pane_id.clone()), stop);
    }

    /// Gives the keyboard to the search field or the pane, following the highlight.
    pub(super) fn apply_settings_focus(&self, pane_id: &PaneId, window: &mut Window, cx: &mut App) {
        if let Some(handle) = self.settings_keyboard(pane_id, cx)
            && !handle.is_focused(window)
        {
            window.focus(&handle, cx);
        }
    }

    /// Return to the chat underneath this page, the terminal's shell, or another
    /// terminal of the tab.
    fn leave_settings(&mut self, pane_id: &PaneId, window: &mut Window, cx: &mut App) {
        if self
            .settings
            .panes
            .get(pane_id)
            .is_some_and(|page| page.over_chat.is_some())
        {
            // The page fades out under the chat coming back in where it was drawn.
            if let Some(pane) = self.settings.panes.remove(pane_id)
                && let Some(rect) = pane.drawn.get()
                && !motion::reduced()
            {
                let exit = SettingsExit {
                    pane,
                    rect,
                    at: Instant::now(),
                };
                self.settings.exits.insert(pane_id.clone(), exit);
            }
            if let Some(handle) = self.chat_keyboard(pane_id, window, cx) {
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
            return;
        }
        if self.escape_to_shell(pane_id) {
            return;
        }
        let terminals: Vec<PaneId> = self
            .selected_tab()
            .map(|tab| {
                let mut leaves = Vec::new();
                collect_leaves(&tab.layout, &mut leaves);
                leaves
                    .into_iter()
                    .filter_map(|(pane, surface)| surface.map(|_| pane))
                    .collect()
            })
            .unwrap_or_default();
        let target = self
            .settings
            .origin
            .clone()
            .filter(|origin| terminals.contains(origin))
            .or_else(|| terminals.into_iter().next());
        if let Some(target) = target
            && target != *pane_id
        {
            self.focus_pane(target);
        }
    }

    /// Keys in a Settings pane that its search field and controls left alone.
    fn settings_pane_key_down(
        &mut self,
        pane_id: &PaneId,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.settings.panes.get(pane_id) else {
            return;
        };
        if self
            .monitor_pane_focus(pane_id)
            .is_some_and(|focus| focus.contains_focused(window, cx))
        {
            // Monitor's process search handles its own text.
            return;
        }
        if pane.search.focus_handle(cx).is_focused(window)
            || pane.theme_search.focus_handle(cx).is_focused(window)
            || pane.projects.has_keyboard(window, cx)
            || self
                .project_model_search()
                .is_some_and(|search| search.focus_handle(cx).is_focused(window))
        {
            // Text belongs to the field; Tab, Down and Escape were taken before it.
            return;
        }
        let key = &event.keystroke;
        if let Some(command) = self.recording_shortcut(pane_id) {
            // Every key goes to the recording, Compi's own shortcuts included.
            self.record_shortcut(command, key, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let host = SettingsHost::Pane(pane_id.clone());
        let plain = !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform;
        let handled = if key.key == "escape" && plain {
            if self.popup.take().is_none() && !self.close_prompt_dropdown() {
                self.settings_escape(pane_id, window, cx);
            }
            true
        } else if key.key == "f"
            && (key.modifiers.control || key.modifiers.platform)
            && !key.modifiers.alt
            && !key.modifiers.shift
        {
            // Ctrl/Cmd+F opens the search field behind its icon.
            self.set_settings_focus(host, Stop::Search);
            true
        } else if self.settings_navigation_key(key, &host, window, cx) {
            true
        } else if let Some(text) = key
            .key_char
            .as_deref()
            .filter(|text| plain && !text.is_empty() && !text.chars().any(char::is_control))
        {
            if self.type_in_project_search(pane_id, text, window, cx) {
                self.apply_settings_focus(pane_id, window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // Typing searches: the theme list's themes while it shows, else settings.
            let text = text.to_owned();
            let themes = self.theme_list_shown(pane_id);
            if let Some(pane) = self.settings.panes.get(pane_id) {
                let field = if themes {
                    &pane.theme_search
                } else {
                    &pane.search
                };
                let query = format!("{}{text}", field.read(cx).value());
                field.update(cx, |search, cx| search.set_value(query, window, cx));
                let lowered = field.read(cx).value().to_lowercase();
                if themes {
                    if let Some(catalog) = &mut self.theme_catalog {
                        catalog.query = lowered;
                    }
                } else if let Some(pane) = self.settings.panes.get_mut(pane_id) {
                    pane.search_for(lowered);
                }
            }
            self.set_settings_focus(
                host,
                if themes {
                    Stop::Control {
                        row: self.theme_stop_row(pane_id),
                        action: SettingsAction::ThemeSearch,
                    }
                } else {
                    Stop::Search
                },
            );
            true
        } else {
            self.handle_app_key(event, window, cx)
        };
        if handled {
            // A key that leaves the highlight on the section icons shows it there.
            self.settings.section_ring = self
                .settings
                .focus
                .as_ref()
                .is_some_and(|focus| matches!(focus.stop, Stop::Section(_)));
            self.apply_settings_focus(pane_id, window, cx);
        }
        // Nothing typed in Settings reaches a shell.
        cx.stop_propagation();
        cx.notify();
    }

    /// Keys in the Quick Appearance popover; Escape closes it before reaching here.
    pub(super) fn quick_appearance_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_navigation_key(key, &SettingsHost::Quick, window, cx) {
            cx.notify();
        }
    }

    /// Moves the highlight through `host`'s stops and presses the highlighted one.
    fn settings_navigation_key(
        &mut self,
        key: &Keystroke,
        host: &SettingsHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = &key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return false;
        }
        let order = self.settings_order(host);
        let current = self
            .settings
            .focus
            .as_ref()
            .filter(|focus| focus.host == *host)
            .map(|focus| focus.stop)
            .filter(|stop| order.contains(stop));
        let controls: Vec<Stop> = order
            .iter()
            .filter(|stop| matches!(stop, Stop::Control { .. }))
            .copied()
            .collect();
        let pane = match host {
            SettingsHost::Pane(pane) => Some(pane.clone()),
            SettingsHost::Quick => None,
        };
        let next = match (key.key.as_str(), current) {
            (
                "up" | "down" | "home" | "end",
                Some(Stop::Control {
                    action: SettingsAction::Prompt(super::prompt::PromptAction::Styles),
                    ..
                }),
            ) => {
                self.move_prompt_style(key.key.as_str());
                current
            }
            (
                "up" | "down" | "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::ThemeList,
                    ..
                }),
            ) => {
                // Arrows move the preview through the list, one theme at a time.
                self.move_catalog_selection(matches!(key.key.as_str(), "down" | "right"));
                current
            }
            (
                "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::ThemeFilter,
                    ..
                }),
            ) => {
                self.step_catalog_filter(key.key == "right");
                current
            }
            (
                "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::Scope,
                    ..
                }),
            ) => {
                self.set_settings_scope(if key.key == "left" {
                    SettingsScope::Global
                } else {
                    SettingsScope::Window
                });
                current
            }
            (
                "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::AppearanceMode,
                    ..
                }),
            ) => {
                self.step_appearance_mode(key.key == "right", false, window, cx);
                current
            }
            ("tab", _) => step(&order, current, !modifiers.shift),
            ("left" | "right", Some(Stop::Section(section))) => {
                let index = SettingsSection::ALL
                    .iter()
                    .position(|candidate| *candidate == section)
                    .unwrap_or(0);
                let count = SettingsSection::ALL.len();
                let next = SettingsSection::ALL[if key.key == "left" {
                    (index + count - 1) % count
                } else {
                    (index + 1) % count
                }];
                if let Some(pane) = &pane {
                    self.select_settings_section(pane, next, window, cx);
                }
                Some(Stop::Section(next))
            }
            ("down", Some(Stop::Section(_))) => controls.first().copied().or(current),
            ("up", Some(Stop::Section(_))) => Some(Stop::Search),
            ("up" | "down", _) => step(&controls, current, key.key == "down"),
            (
                "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::Opacity,
                    ..
                }),
            ) => {
                self.adjust_opacity(if key.key == "left" { -0.05 } else { 0.05 }, window, cx);
                current
            }
            (
                "left" | "right",
                Some(Stop::Control {
                    action: SettingsAction::Motion,
                    ..
                }),
            ) => {
                let current_motion = self.config.motion;
                let all = crate::theme::MotionPreference::ALL;
                let index = all
                    .iter()
                    .position(|motion| *motion == current_motion)
                    .unwrap_or_default();
                let index = if key.key == "left" {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(all.len() - 1)
                };
                self.set_motion(all[index], cx);
                current
            }
            ("left", Some(Stop::Control { .. })) if pane.is_some() => pane
                .as_ref()
                .and_then(|pane| self.settings.panes.get(pane))
                .map(|pane| Stop::Section(pane.section)),
            ("enter" | "space", Some(Stop::Section(section))) => {
                if let Some(pane) = &pane {
                    self.select_settings_section(pane, section, window, cx);
                }
                current
            }
            ("enter" | "space", Some(Stop::Control { action, .. })) => {
                self.activate_settings_action(action, window, cx);
                if matches!(
                    action,
                    SettingsAction::Project(_) | SettingsAction::MonitorReadings
                ) && self.settings.focus.as_ref().map(|focus| focus.stop) != current
                {
                    // The control moved the highlight to a different stop.
                    return true;
                }
                current
            }
            _ => return false,
        };
        if let Some(next) = next {
            self.set_settings_focus(host.clone(), next);
        }
        true
    }

    /// Shows `section` in the Settings pane `pane_id`, clearing its search.
    fn select_settings_section(
        &mut self,
        pane_id: &PaneId,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The current section again: back from the theme list, which goes at once
        // rather than fading out under the page.
        let from_list = self.theme_list_shown(pane_id);
        if from_list {
            self.close_theme_list();
        }
        self.reset_projects_page();
        let Some(pane) = self.settings.panes.get_mut(pane_id) else {
            return;
        };
        pane.show_section(section, window, cx);
        if from_list {
            pane.leaving = None;
        }
        self.settings.recording = None;
        self.settings.shortcut_notice = None;
        pane.scroll.handle.set_offset(point(px(0.0), px(0.0)));
        if !pane.query.is_empty() {
            pane.query.clear();
            pane.search
                .update(cx, |search, cx| search.set_value("", window, cx));
        }
    }

    fn reset_projects_page(&mut self) {
        self.settings.project_selected = None;
        self.settings.archived_open = false;
        self.close_project_model_picker();
    }

    pub(super) fn activate_settings_action(
        &mut self,
        action: SettingsAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SettingsAction::ToggleAdvanced => {
                if let Some(SettingsFocus {
                    host: SettingsHost::Pane(id),
                    stop: Stop::Control { row, .. },
                }) = &self.settings.focus
                    && let Some(pane) = self.settings.panes.get_mut(id)
                {
                    pane.advanced.toggle(row);
                    window.focus(&pane.focus, cx);
                }
            }
            SettingsAction::Update(control) => self.activate_update_control(control, window, cx),
            SettingsAction::Metadata(index) => {
                let mut settings = self.config.metadata.clone();
                match index {
                    0 => settings.directory = !settings.directory,
                    1 => settings.process = !settings.process,
                    2 => settings.git = !settings.git,
                    _ => settings.dimensions = !settings.dimensions,
                }
                if let Err(error) = self.config.save_metadata_settings(settings.clone()) {
                    self.global_error = Some(error);
                } else {
                    share_config_change(cx, move |config| config.metadata = settings.clone());
                }
            }
            SettingsAction::ToggleConfirmClose => {
                let confirm = !self.config.confirm_close;
                if let Err(error) = self.config.save_confirm_close(confirm) {
                    self.global_error = Some(error);
                } else {
                    share_config_change(cx, move |config| config.confirm_close = confirm);
                }
            }
            SettingsAction::CopyInstallCommand(agent) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                    agent.entry().install.to_owned(),
                ));
                self.settings.install_copied = Some(agent);
            }
            SettingsAction::UpdateAgent(agent, side) => self.update_agent(agent, side, cx),
            SettingsAction::ToggleChatAgentsBar => {
                self.set_chat_agents_bar(!self.config.chat_agents_bar, cx);
            }
            SettingsAction::ToggleProjectGroups => {
                self.set_group_projects(!self.config.group_projects, cx);
            }
            SettingsAction::OtherShellCommands => {
                let enabled = !self.config.other_shell_commands();
                if let Err(error) = self.config.save_other_shell_commands(enabled) {
                    self.global_error = Some(error);
                } else {
                    share_launch_change(cx, move |launch| {
                        launch.env.insert(
                            "COMPI_OTHER_SHELL_COMMANDS".into(),
                            if enabled { "1" } else { "0" }.into(),
                        );
                    });
                }
            }
            SettingsAction::NotificationAttention => {
                let mut settings = self.config.notifications;
                settings.attention = !settings.attention;
                self.set_notification_settings(settings, cx);
            }
            SettingsAction::NotificationFinished => {
                let mut settings = self.config.notifications;
                settings.finished = !settings.finished;
                self.set_notification_settings(settings, cx);
            }
            SettingsAction::OpenNotificationSystemSettings => {
                if let Some(url) = crate::gui::os_notifications::SETTINGS_URL {
                    cx.open_url(url);
                }
            }
            SettingsAction::TestNotification => self.test_notification(window, cx),
            SettingsAction::ProgramStatus(index) => {
                let mut settings = self.config.program_status.clone();
                match index {
                    0 => settings.tabs = !settings.tabs,
                    1 => settings.panes = !settings.panes,
                    _ => settings.sidebar = !settings.sidebar,
                }
                if let Err(error) = self.config.save_program_status_settings(settings.clone()) {
                    self.global_error = Some(error);
                } else {
                    share_config_change(cx, move |config| {
                        config.program_status = settings.clone();
                    });
                }
            }
            SettingsAction::Scope => self.set_settings_scope(match self.settings_scope {
                SettingsScope::Global => SettingsScope::Window,
                SettingsScope::Window => SettingsScope::Global,
            }),
            SettingsAction::AllThemes(target) => match self.highlighted_pane() {
                // From search results: the Appearance page and its grid.
                Some(pane) if target == CatalogTarget::Both => {
                    self.select_settings_section(&pane, SettingsSection::Appearance, window, cx);
                    self.set_settings_focus(
                        SettingsHost::Pane(pane),
                        Stop::Control {
                            row: THEME_ROW,
                            action: SettingsAction::ThemeList,
                        },
                    );
                }
                Some(pane) => {
                    self.start_theme_session(pane.clone(), target, true);
                    self.set_settings_focus(
                        SettingsHost::Pane(pane),
                        Stop::Control {
                            row: THEME_LIST_ROW,
                            action: SettingsAction::ThemeList,
                        },
                    );
                }
                // Quick Appearance goes on to the Settings pane.
                None => self.open_theme_settings(target, window, cx),
            },
            SettingsAction::AppearanceMode => self.step_appearance_mode(true, true, window, cx),
            SettingsAction::ThemeBack => {
                self.close_theme_list();
                if let Some(pane) = self.highlighted_pane() {
                    self.focus_theme_origin(&pane);
                }
            }
            SettingsAction::ThemeSearch => {
                if let Some(pane) = self.highlighted_pane() {
                    self.apply_settings_focus(&pane, window, cx);
                }
            }
            SettingsAction::ThemeFilter => self.step_catalog_filter(true),
            SettingsAction::ThemeMore => self.popup = Some(Popup::CatalogMenu),
            SettingsAction::ThemeList => {
                if self
                    .highlighted_pane()
                    .is_some_and(|pane| self.theme_bar_shown(&pane))
                {
                    self.decide_theme(window, cx);
                }
            }
            SettingsAction::ThemeFavorite => self.toggle_selected_favorite(window, cx),
            SettingsAction::ThemeCancel | SettingsAction::ThemeApply => {
                if action == SettingsAction::ThemeCancel {
                    self.cancel_theme_preview();
                } else {
                    self.decide_theme(window, cx);
                }
                if let Some(pane) = self.highlighted_pane() {
                    self.settle_theme_focus(&pane);
                }
            }
            SettingsAction::ToggleTransparency => {
                self.set_transparent_background(
                    !self.scoped_appearance().transparent_background,
                    window,
                    cx,
                );
            }
            SettingsAction::ToggleBlur => {
                self.set_blur_background(
                    self.scoped_appearance().background_effect != BackgroundEffect::Blurred,
                    window,
                    cx,
                );
            }
            SettingsAction::FollowTheme => self.follow_theme_terminal_colors(window, cx),
            SettingsAction::Select(popup) => self.popup = Some(popup),
            SettingsAction::Opacity => self.adjust_opacity(0.05, window, cx),
            SettingsAction::Motion => self.set_motion(self.config.motion.next(), cx),
            SettingsAction::ResetWindowAppearance => self.reset_window_appearance(window),
            SettingsAction::ResetSidebar => self.execute(Command::ResetSidebarWidth, window, cx),
            SettingsAction::ResetLayout => self.execute(Command::ResetClientLayout, window, cx),
            SettingsAction::FontSize(command) => self.execute(command, window, cx),
            SettingsAction::ChatTextSize(command) => self.step_chat_text_size(command, window, cx),
            SettingsAction::SidebarTextSize(command) => {
                self.step_ui_text_size(crate::config::UiTextArea::Sidebar, command, window, cx)
            }
            SettingsAction::InterfaceTextSize(command) => {
                self.step_ui_text_size(crate::config::UiTextArea::Interface, command, window, cx)
            }
            SettingsAction::FileTextSize(command) => self.step_file_text_size(command, window, cx),
            SettingsAction::OpenConfiguration => {
                self.execute(Command::OpenConfiguration, window, cx)
            }
            SettingsAction::Shortcut(command) => self.toggle_shortcut_recording(command),
            SettingsAction::ResetShortcut(command) => {
                self.change_shortcut(command, None, window, cx)
            }
            SettingsAction::MonitorReadings => {
                if let Some(pane) = self.highlighted_pane() {
                    self.select_settings_section(&pane, SettingsSection::Monitor, window, cx);
                    self.collapse_settings_search(&pane, window, cx);
                }
            }
            SettingsAction::ToggleFps => {
                self.state.show_fps = !self.state.show_fps;
                self.save_state();
            }
            SettingsAction::RebuildRenderer => self.rebuild_renderer(window),
            SettingsAction::CopyPerformance => self.copy_performance_diagnostics(cx),
            SettingsAction::Reconnect => self.execute(Command::Reconnect, window, cx),
            SettingsAction::OpenDiagnostics => self.execute(Command::OpenDiagnostics, window, cx),
            SettingsAction::RestartCompi => self.execute(Command::RestartCompi, window, cx),
            SettingsAction::RestartDaemon => self.execute(Command::RestartDaemon, window, cx),
            SettingsAction::Prompt(action) => self.activate_prompt_action(action),
            SettingsAction::ChooseStartingFolder => self.choose_starting_folder(cx),
            SettingsAction::StartAtHome => self.set_starting_folder(None, cx),
            SettingsAction::Project(control) => self.activate_project_control(control, window, cx),
            // The field takes the keyboard (`settings_keyboard`).
            SettingsAction::ProjectSearch => {}
            SettingsAction::ArchivedProjects => {
                self.settings.archived_open = !self.settings.archived_open;
            }
            SettingsAction::OpenSettings => {
                self.open_settings(Some(SettingsSection::Appearance), None, window, cx)
            }
        }
    }

    /// Global defaults or this window; a theme preview of the other scope ends.
    fn set_settings_scope(&mut self, scope: SettingsScope) {
        if self.settings_scope != scope {
            self.cancel_catalog_preview();
            self.settings_scope = scope;
        }
    }

    /// The theme list's next (or previous) filter.
    fn step_catalog_filter(&mut self, forward: bool) {
        let Some(catalog) = &self.theme_catalog else {
            return;
        };
        let filters = super::catalog::ThemeFilter::ALL;
        let index = filters
            .iter()
            .position(|filter| *filter == catalog.filter)
            .unwrap_or(0);
        let count = filters.len();
        self.set_catalog_filter(
            filters[if forward {
                (index + 1) % count
            } else {
                (index + count - 1) % count
            }],
        );
    }

    /// The appearance mode next to the one shown (`forward`: toward Dark), stopping at
    /// the ends unless `wrap`.
    fn step_appearance_mode(
        &mut self,
        forward: bool,
        wrap: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modes = crate::theme::AppearanceMode::ALL;
        let index = modes
            .iter()
            .position(|mode| *mode == self.scoped_mode())
            .unwrap_or(0);
        let last = modes.len() - 1;
        let next = match (forward, wrap) {
            (true, true) => (index + 1) % modes.len(),
            (true, false) => (index + 1).min(last),
            (false, true) => (index + last) % modes.len(),
            (false, false) => index.saturating_sub(1),
        };
        if next != index {
            self.set_appearance_mode(modes[next], window, cx);
        }
    }

    fn adjust_opacity(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.scoped_appearance();
        appearance.terminal_opacity = (appearance.terminal_opacity + delta).clamp(
            crate::config::MIN_TERMINAL_OPACITY,
            crate::config::MAX_TERMINAL_OPACITY,
        );
        self.apply_scoped_appearance(appearance, window, cx);
    }

    fn apply_ui_font(&mut self, preset: UiFontPreset, window: &Window, cx: &mut Context<Self>) {
        if self.config.ui_font == preset {
            return;
        }
        if let Err(error) = self.config.save_ui_font(preset) {
            self.global_error = Some(error);
            return;
        }
        self.ui_font = crate::font_catalog::resolve_ui_font(preset, window.text_system());
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }

    fn apply_density(
        &mut self,
        density: crate::theme::WorkspaceDensity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.density == density {
            return;
        }
        if let Err(error) = self.config.save_density(density) {
            self.global_error = Some(error);
            return;
        }
        // Geometry changes go through the ordinary resize path; shells keep running.
        self.rebuild_layout(window, true);
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }

    fn apply_terminal_font(
        &mut self,
        preset: TerminalFontPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .config
            .configured_font
            .family
            .eq_ignore_ascii_case(preset.family())
        {
            return;
        }
        if let Err(error) = self.config.save_terminal_font(preset) {
            self.global_error = Some(error);
            return;
        }
        self.font_settings = self.config.font.clone();
        self.typography_scale = 0.0;
        if self.refresh_typography(window) {
            self.rebuild_layout(window, true);
        }
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }

    /// Save the terminal font size (`None` restores the default) for every window.
    pub(super) fn apply_font_size(
        &mut self,
        size: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unchanged = match size {
            Some(size) => size == self.config.font.size,
            None => self.config.provenance.font_size == crate::config::ValueSource::Default,
        };
        if unchanged {
            return;
        }
        if let Err(error) = self.config.save_font_size(size) {
            self.global_error = Some(error);
            return;
        }
        self.font_settings = self.config.font.clone();
        self.typography_scale = 0.0;
        if self.refresh_typography(window) {
            self.rebuild_layout(window, true);
        }
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }

    pub(super) fn rebuild_renderer(&mut self, window: &mut Window) {
        for view in &mut self.surface_views {
            if let Ok(mut cache) = view.row_render_cache.lock() {
                cache.clear();
            }
            view.image_cache.clear();
            view.image_pending.clear();
            view.image_rejected.clear();
            view.image_capacity_rejected.clear();
            view.image_cache_bytes = 0;
            view.image_viewport = None;
            view.images_dirty = true;
            view.image_retry = true;
            view.image_error = None;
        }
        for (_, image) in self.rendered_images.drain() {
            let _ = window.drop_image(image);
        }
        self.rendered_image_ids.clear();
        self.typography_scale = 0.0;
        self.refresh_typography(window);
        self.rebuild_layout(window, true);
        self.performance_notice = Some((
            REBUILD_ROW,
            "Renderer rebuilt. Visual caches will repopulate as needed.",
        ));
    }

    /// A click moves the keyboard stop and acts, but only keyboard navigation rings it.
    pub(super) fn settings_control(
        &self,
        row: &RowCx,
        action: SettingsAction,
        control: controls::Control,
        cx: &Context<Self>,
    ) -> AnyElement {
        let focused = self.settings_focused(row, action);
        div()
            .relative()
            .flex_none()
            .max_w_full()
            .child(
                control
                    .keyboard_focus(focused)
                    .on_click(self.settings_click(row, action, cx)),
            )
            .child(self.settings_focus_anchor(focused, cx))
            .into_any_element()
    }

    /// An outline text button for `action` of `row`, its `index`-th control.
    pub(super) fn settings_button(
        &self,
        row: &RowCx,
        index: usize,
        label: impl Into<SharedString>,
        action: SettingsAction,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.settings_control(
            row,
            action,
            controls::text_button((row.row, index), label).header(),
            cx,
        )
    }

    /// The on/off switch of `action` in `row`, on when `enabled`.
    pub(super) fn settings_switch(
        &self,
        row: &RowCx,
        enabled: bool,
        action: SettingsAction,
        cx: &Context<Self>,
    ) -> AnyElement {
        let focused = self.settings_focused(row, action);
        let toggled = row.clone();
        div()
            .relative()
            .flex_none()
            .child(
                controls::switch((row.row, 0_usize), enabled)
                    .keyboard_focus(focused)
                    .label(row.title)
                    .on_toggle(cx.listener(move |this, _: &bool, window, cx| {
                        this.focus_settings_control(&toggled, action);
                        this.activate_settings_action(action, window, cx);
                        cx.notify();
                    })),
            )
            .child(self.settings_focus_anchor(focused, cx))
            .into_any_element()
    }

    /// The header's global search is open while focused or holding a query.
    fn settings_search_open(&self, pane_id: &PaneId, pane: &SettingsPane) -> bool {
        if pane.section == SettingsSection::Keyboard {
            return false;
        }
        !pane.query.is_empty()
            || self.settings.focus.as_ref()
                == Some(&SettingsFocus {
                    host: SettingsHost::Pane(pane_id.clone()),
                    stop: Stop::Search,
                })
    }

    /// Closes the search field of the Settings pane `pane_id`: the query goes and the
    /// highlight returns to the section shown.
    pub(super) fn collapse_settings_search(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(pane) = self.settings.panes.get_mut(pane_id) else {
            return;
        };
        if !pane.query.is_empty() {
            pane.query.clear();
            pane.search
                .update(cx, |search, cx| search.set_value("", window, cx));
        }
        let section = pane.section;
        self.set_settings_focus(SettingsHost::Pane(pane_id.clone()), Stop::Section(section));
        self.apply_settings_focus(pane_id, window, cx);
    }

    /// The header line of the Settings pane `pane_id`: the title, the section icons
    /// (the current one filled as selected) with a thin
    /// divider between their groups, and the search icon; or while searching, the title
    /// and the search field in their place. Too narrow for every icon on one line, the
    /// icons wrap onto lines of their own, without dividers.
    fn render_settings_header(
        &self,
        pane_id: &PaneId,
        pane: &SettingsPane,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        // Keep the breakpoints in the same units as the buttons, even at larger UI sizes.
        let width = width / self.ui_scale(crate::config::UiTextArea::Interface);
        let back = if pane.over_chat.is_some() {
            HEIGHT_CONTROL + 12.0
        } else {
            0.0
        };
        let strip_room = width - back - 32.0 - HEIGHT_CONTROL - 12.0;
        let dividers = SettingsSection::ALL
            .into_iter()
            .filter(|section| opens_strip_group(*section))
            .count();
        let strip_width = SettingsSection::ALL.len() as f32 * (HEIGHT_CONTROL + 4.0)
            + 4.0
            + dividers as f32 * STRIP_DIVIDER_WIDTH;
        let titled = strip_room >= strip_width + HEADER_TITLE_ROOM;
        let wrapped = strip_room < strip_width;
        let line_height = ui_rems(HEIGHT_TOOLBAR.max(HEIGHT_CONTROL + 6.0));
        let header = div()
            .flex_none()
            .min_h(line_height)
            .px_4()
            .when(wrapped, |header| header.py_1())
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(color(colors.border))
            .when(pane.over_chat.is_some(), |header| {
                let back = pane_id.clone();
                header.child(
                    controls::icon_button(
                        "settings-back-to-chat",
                        IconName::CornerDownLeft,
                        "Back to chat",
                    )
                    .header()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.leave_settings(&back, window, cx);
                        cx.notify();
                    })),
                )
            })
            .when(titled, |header| {
                header.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Settings"),
                )
            });
        if self.settings_search_open(pane_id, pane) {
            let close = pane_id.clone();
            return header
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(ui_rems(420.0))
                        .child(controls::input(Input::new(&pane.search))),
                )
                .child(
                    controls::icon_button("settings-search-close", IconName::X, "Close search")
                        .header()
                        .key("escape")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.collapse_settings_search(&close, window, cx);
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        let host = SettingsHost::Pane(pane_id.clone());
        let entries = SettingsSection::ALL
            .into_iter()
            .enumerate()
            .flat_map(|(index, section)| {
                let divider = (!wrapped && opens_strip_group(section)).then(|| {
                    div()
                        .flex_none()
                        .h(line_height)
                        .mx(ui_rems(2.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(1.0))
                                .h(ui_rems(ICON_MARK))
                                .bg(color(colors.border)),
                        )
                        .into_any_element()
                });
                let active = pane.section == section;
                let focused = self.settings.section_ring
                    && self.settings.focus.as_ref()
                        == Some(&SettingsFocus {
                            host: host.clone(),
                            stop: Stop::Section(section),
                        });
                let pane_id = pane_id.clone();
                let entry = controls::icon_button(
                    ("settings-section", index),
                    section_icon(section),
                    section.label(),
                )
                .header()
                .selected(active)
                .keyboard_focus(focused)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_settings_section(&pane_id, section, window, cx);
                    this.set_settings_focus(
                        SettingsHost::Pane(pane_id.clone()),
                        Stop::Section(section),
                    );
                    this.apply_settings_focus(&pane_id, window, cx);
                    cx.notify();
                }));
                // The entry fills its line's height: the icon centred, its ring clear of
                // the edges.
                let entry = div()
                    .relative()
                    .flex_none()
                    .h(line_height)
                    .flex()
                    .items_center()
                    .child(entry)
                    .child(self.settings_focus_anchor(focused, cx))
                    .into_any_element();
                divider.into_iter().chain([entry])
            });
        let open = pane_id.clone();
        header
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // Room for the end icons' rings.
                    .px(ui_rems(4.0))
                    .flex()
                    .flex_wrap()
                    .gap_x_1()
                    .children(entries),
            )
            .child(
                controls::icon_button(
                    "settings-search",
                    IconName::Search,
                    search_placeholder(pane.section),
                )
                .header()
                .key("secondary-f")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_settings_focus(SettingsHost::Pane(open.clone()), Stop::Search);
                    this.apply_settings_focus(&open, window, cx);
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// Scrolls the highlighted control into its settings area once, after a keyboard
    /// move. `focused` says whether this control has the highlight.
    pub(super) fn settings_focus_anchor(&self, focused: bool, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if !focused {
                    return;
                }
                entity.update(cx, |this, _| {
                    let Some((host, stop)) = this
                        .settings
                        .focus
                        .as_ref()
                        .map(|focus| (focus.host.clone(), focus.stop))
                    else {
                        return;
                    };
                    let Some(scroll) = this.settings_scroll_mut(&host, in_theme_grid(stop)) else {
                        return;
                    };
                    if !scroll.to_focus {
                        return;
                    }
                    let Some(viewport) = scroll.bounds else {
                        return;
                    };
                    scroll.to_focus = false;
                    let top = viewport.top() + px(8.0);
                    let bottom = viewport.bottom() - px(8.0);
                    let delta = if bounds.top() < top {
                        top - bounds.top()
                    } else if bounds.bottom() > bottom {
                        bottom - bounds.bottom()
                    } else {
                        px(0.0)
                    };
                    if delta != px(0.0) {
                        let offset = scroll.handle.offset();
                        scroll.handle.set_offset(point(offset.x, offset.y + delta));
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Records where `host`'s settings area (with `grid`, its theme grid) is, so
    /// keyboard moves can scroll into it.
    fn settings_scroll_viewport(
        &self,
        host: SettingsHost,
        grid: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, _, _, cx| {
                entity.update(cx, |this, _| {
                    if let Some(scroll) = this.settings_scroll_mut(&host, grid) {
                        scroll.bounds = Some(bounds);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// One setting inside its card: name and description on the left, the control on
    /// the right, every row's control ending on the card's one right edge; below them,
    /// from the card's left edge, when `compact` (a narrow pane, picture tiles).
    pub(super) fn settings_row(
        &self,
        label: &'static str,
        detail: String,
        control: AnyElement,
        compact: bool,
    ) -> AnyElement {
        let muted = self.colors().muted;
        self.tinted_settings_row(label.into(), detail, muted, control, compact)
    }

    /// A settings row whose description is in `tint` (a theme color, made legible).
    fn tinted_settings_row(
        &self,
        label: SharedString,
        detail: String,
        tint: u32,
        control: AnyElement,
        compact: bool,
    ) -> AnyElement {
        self.settings_row_of(self.settings_label(label, detail, tint), control, compact)
    }

    /// A settings row of its left side (`label`, see `settings_label`) and its control.
    fn settings_row_of(&self, label: Div, control: AnyElement, compact: bool) -> AnyElement {
        self.settings_row_sized(label, control, compact, ROW_MIN_HEIGHT, 10.0)
    }

    /// [`Self::settings_row_of`] at least `min_height` tall, `padding` above and below.
    fn settings_row_sized(
        &self,
        label: Div,
        control: AnyElement,
        compact: bool,
        min_height: f32,
        padding: f32,
    ) -> AnyElement {
        div()
            .min_w_0()
            .min_h(ui_rems(min_height))
            .py(ui_rems(padding))
            .flex()
            .when(compact, |row| {
                row.flex_col().items_start().gap(ui_rems(10.0))
            })
            .when(!compact, |row| row.items_center().justify_between().gap_6())
            .child(
                // Basis auto, not `flex_1`'s zero basis: with a zero basis Taffy sizes the
                // row as if every character wrapped, which leaves blank scroll space below
                // rows nested deeper in a column (the shell prompt group).
                label
                    .when(compact, |label| label.w_full())
                    .when(!compact, |label| {
                        label.flex_auto().min_w(ui_rems(ROW_LABEL_MIN_WIDTH))
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .when(compact, |control| control.w_full())
                    .when(!compact, |control| {
                        control
                            .min_w(ui_rems(CONTROL_WIDTH))
                            .max_w(gpui::relative(0.72))
                            .justify_end()
                    })
                    .flex()
                    .items_center()
                    .child(control),
            )
            .into_any_element()
    }

    /// The left of a setting's row: its name over a one-line description in `tint` (a
    /// theme color, made legible), which wraps when the row is narrow.
    pub(super) fn settings_label(
        &self,
        label: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        tint: u32,
    ) -> Div {
        let colors = *self.colors();
        let detail = detail.into();
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label.into()),
            )
            .when(!detail.is_empty(), |label| {
                label.child(
                    div()
                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                        .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                        .text_color(color(modal_text_color(tint, &colors)))
                        .child(detail),
                )
            })
    }

    /// A setting's current value beside its control, muted: "237 px", "80%".
    pub(super) fn settings_value(&self, value: impl Into<SharedString>) -> Div {
        let colors = *self.colors();
        div()
            .flex_none()
            .whitespace_nowrap()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
            .text_color(color(modal_text_color(colors.muted, &colors)))
            .child(value.into())
    }

    /// What a setting is now, under its description where it may be long (a folder, a
    /// theme's name): one line, cut to the row.
    fn settings_current(&self, value: impl Into<SharedString>) -> Div {
        let colors = *self.colors();
        div()
            .min_w_0()
            .truncate()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .child(value.into())
    }

    /// The head of an item card (an agent, a project, Compi itself): its `mark` in a
    /// square, its `title` line (the name, then any chips), what it says of itself
    /// (`details`) and its `action` on the card's right edge, or under the head, from
    /// the mark's left edge, when `stacked`. Each item is a card of its own, unlike the
    /// setting rows a group's card holds.
    pub(super) fn item_card_head(
        &self,
        mark: impl IntoElement,
        title: impl IntoIterator<Item = AnyElement>,
        details: impl IntoIterator<Item = AnyElement>,
        action: Option<AnyElement>,
        stacked: bool,
    ) -> Div {
        let colors = *self.colors();
        let mark = div()
            .flex_none()
            .size(ui_rems(ITEM_MARK_TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(material_color(colors.background, 1.0))
            .child(mark);
        let text = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_1p5()
                    .font_weight(FontWeight::MEDIUM)
                    .children(title),
            )
            .children(details);
        let head = div()
            .min_w_0()
            .w_full()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .child(mark)
            .child(text);
        match action {
            Some(action) if stacked => div()
                .min_w_0()
                .w_full()
                .flex()
                .flex_col()
                .child(head)
                .child(div().min_w_0().px_4().pb_3().flex().child(action)),
            Some(action) => {
                head.child(div().flex_none().ml_3().flex().items_center().child(action))
            }
            None => head,
        }
    }

    /// A line under an item card's name, in `tint` (a theme color, made legible).
    pub(super) fn item_detail(&self, text: impl Into<SharedString>, tint: u32) -> AnyElement {
        let colors = *self.colors();
        div()
            .min_w_0()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
            .text_color(color(modal_text_color(tint, &colors)))
            .child(text.into())
            .into_any_element()
    }

    fn render_notification_event(
        &self,
        row: &RowCx,
        finished: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let enabled = if finished {
            self.config.notifications.finished
        } else {
            self.config.notifications.attention
        };
        let control = div()
            .flex()
            .items_center()
            .gap_3()
            .when(row.compact, |slot| slot.w_full())
            .when(!row.compact, |slot| {
                slot.flex_none().w(ui_rems(CONTROL_WIDTH))
            })
            .child(self.settings_switch(row, enabled, notification_event_action(finished), cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(self.notification_sound_select(row, finished, cx)),
            );
        let setting = self.settings_row(
            row.title,
            row_description(row.row).into(),
            control.into_any_element(),
            row.compact,
        );
        let feedback = self
            .notifications
            .sound_notice
            .as_ref()
            .filter(|(event, _)| *event == finished);
        div()
            .child(setting)
            .when_some(feedback, |row, (_, message)| {
                row.child(
                    div()
                        .pb_3()
                        .child(self.item_detail(message.clone(), self.colors().muted)),
                )
            })
            .into_any_element()
    }

    fn render_toggle_row(
        &self,
        row: &RowCx,
        enabled: bool,
        action: SettingsAction,
        detail: &'static str,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.settings_row(
            row.title,
            detail.into(),
            self.settings_switch(row, enabled, action, cx),
            row.compact,
        )
    }

    pub(super) fn render_button_row(
        &self,
        row: &RowCx,
        detail: String,
        label: &'static str,
        action: SettingsAction,
        destructive: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let button = controls::text_button((row.row, 0_usize), label).header();
        self.settings_row(
            row.title,
            detail,
            self.settings_control(
                row,
                action,
                if destructive { button.danger() } else { button },
                cx,
            ),
            row.compact,
        )
    }

    /// Global defaults or This window: on the heading in Appearance and Quick
    /// Appearance, or as a row in search results.
    fn render_scope_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let focused = self.settings_focused(row, SettingsAction::Scope);
        let options = [
            (
                SettingsScope::Global,
                "Global",
                "Defaults for windows without an override.",
            ),
            (
                SettingsScope::Window,
                "This window",
                "Only this window; global defaults stay unchanged.",
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (scope, label, detail))| {
            let row = row.clone();
            controls::text_button((row.row, index), label)
                .selected(self.settings_scope == scope)
                .detail(detail)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.focus_settings_control(&row, SettingsAction::Scope);
                    this.set_settings_scope(scope);
                    cx.notify();
                }))
        });
        let switch = controls::highlight(
            focused,
            controls::segmented((row.row, 9_usize), options),
            cx,
        )
        .child(self.settings_focus_anchor(focused, cx))
        .into_any_element();
        if row.header {
            return switch;
        }
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            switch,
            row.compact,
        )
    }

    /// Theme outside the Appearance page (search results): the mode switch, then the
    /// theme in effect with its Change (see `render_current_theme`). The page draws the
    /// list itself; see `render_theme_section`. Quick Appearance draws the two apart.
    fn render_theme_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .pb_3()
            .child(self.settings_row(
                row.title,
                row_description(row.row).into(),
                self.render_appearance_mode(row, false, cx),
                row.compact,
            ))
            .child(self.render_current_theme(row, cx))
            .into_any_element()
    }

    /// The theme in effect for the Settings scope, drawn as its row in the theme list
    /// is (mark, dots, name, ◐ when its family has both sides), with Change › at the
    /// right: Settings → Appearance and its theme list.
    pub(super) fn render_current_theme(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let theme_row = self.theme_row_of(&self.scoped_appearance().theme);
        let theme = &theme_row.theme;
        let own = theme.colors();
        let foreground = color(own.foreground);
        let action = SettingsAction::AllThemes(CatalogTarget::Both);
        let focused = self.settings_focused(row, action);
        let click = self.settings_click(row, action, cx);
        // This sample may be the opposite appearance from the surrounding controls.
        let rest = modal_text_color(own.muted, own);
        let (lit, hover, pressed) = (own.foreground, own.surface_hover, own.pressed);
        let change = controls::hover_fade((row.row, 1_usize), move |tint, _, _| {
            let foreground = color(motion::fade_rgb(rest, lit, tint.hover));
            div()
                .id("change")
                .flex_none()
                .h(ui_rems(HEIGHT_COMPACT))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(ui_rems(RADIUS_CONTROL))
                .bg(color(tint.mix(controls::CLEAR, hover, pressed)))
                .cursor_pointer()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(foreground)
                .on_click(click)
                .child("Change")
                .child(controls::glyph(IconName::ChevronRight, foreground))
        });
        div()
            .min_w_0()
            .min_h(ui_rems(HEIGHT_COMPACT + 10.0))
            .pl_3()
            .pr_1()
            .flex()
            .items_center()
            .gap(ui_rems(10.0))
            .rounded(ui_rems(RADIUS_CONTROL))
            .border_1()
            .border_color(color(own.border))
            .bg(material_color(own.background, 1.0))
            .text_color(foreground)
            .children(super::catalog::theme_swatch(theme, row.compact))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(theme_row.label().to_owned()),
            )
            .when(theme_row.paired, |line| {
                line.child(super::catalog::half_mark(theme))
            })
            .child(
                controls::highlight(focused, change, cx)
                    .child(self.settings_focus_anchor(focused, cx)),
            )
            .into_any_element()
    }

    /// The popover uses the same controls as the page, without its descriptions
    /// or fixed-width control column. Only the slider needs to fill spare width.
    fn window_setting(&self, row: &RowCx, control: AnyElement) -> AnyElement {
        if row.host != SettingsHost::Quick {
            return self.settings_row(
                row.title,
                row_description(row.row).into(),
                control,
                row.compact,
            );
        }
        let slider = row.row == "opacity";
        div()
            .min_w_0()
            .min_h(ui_rems(QUICK_ROW_HEIGHT))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().min_w_0().child(row.title))
            .child(
                div()
                    .max_w_full()
                    .when(slider, |slot| slot.flex_1().flex_basis(ui_rems(140.0)))
                    .when(!slider, |slot| slot.flex_none())
                    .child(control),
            )
            .into_any_element()
    }

    fn render_opacity_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let mut appearance = self.scoped_appearance();
        if self.opacity_drag_origin.is_some() {
            appearance.terminal_opacity = self.terminal_opacity;
        }
        let enabled = appearance.transparent_background;
        let focused = enabled && self.settings_focused(row, SettingsAction::Opacity);
        let opacity_progress = ((appearance.terminal_opacity
            - crate::config::MIN_TERMINAL_OPACITY)
            / (crate::config::MAX_TERMINAL_OPACITY - crate::config::MIN_TERMINAL_OPACITY))
            .clamp(0.0, 1.0);
        let opacity_input = cx.entity();
        let slider_row = row.clone();
        let opacity_slider_input = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |mut bounds, hitbox, window, _| {
                // Press anywhere in the full hit area, but map x to the thumb's travel.
                let inset: gpui::AbsoluteLength = ui_rems(OPACITY_THUMB / 2.0).into();
                let inset = inset.to_pixels(window.rem_size());
                bounds.origin.x += inset;
                bounds.size.width -= inset * 2.0;
                window.on_mouse_event({
                    let input = opacity_input.clone();
                    let row = slider_row.clone();
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != gpui::DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        let opacity = opacity_at_slider_position(event.position.x, bounds);
                        input.update(cx, |this, cx| {
                            this.focus_settings_control(&row, SettingsAction::Opacity);
                            this.preview_terminal_opacity(opacity, window);
                            cx.stop_propagation();
                            cx.notify();
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture || !event.dragging() {
                        return;
                    }
                    opacity_input.update(cx, |this, cx| {
                        // A pane and Quick Appearance can both be visible.
                        if this.opacity_drag_origin.is_some()
                            && this.settings_focused(&slider_row, SettingsAction::Opacity)
                        {
                            let opacity = opacity_at_slider_position(event.position.x, bounds);
                            this.preview_terminal_opacity(opacity, window);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0();
        let fluid = row.compact || row.host == SettingsHost::Quick;
        let slider = div()
            .id((row.row, 0_usize))
            .relative()
            .w_full()
            .h(ui_rems(HEIGHT_COMPACT))
            .flex()
            .flex_col()
            .justify_center()
            .when(enabled, |slider| {
                slider.cursor(gpui::CursorStyle::ResizeLeftRight)
            })
            .child(
                div()
                    .relative()
                    .mx(ui_rems(OPACITY_THUMB / 2.0))
                    .h(ui_rems(OPACITY_TRACK))
                    .rounded_full()
                    .bg(color(colors.line_strong()))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(opacity_progress))
                            .rounded_full()
                            .bg(color(colors.accent)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(gpui::relative(opacity_progress))
                            .top(ui_rems((OPACITY_TRACK - OPACITY_THUMB) / 2.0))
                            .ml(ui_rems(-OPACITY_THUMB / 2.0))
                            .size(ui_rems(OPACITY_THUMB))
                            .rounded_full()
                            .border_2()
                            .border_color(color(colors.surface))
                            .bg(color(colors.accent))
                            .shadow(controls::selected_shadow(colors.is_dark())),
                    ),
            )
            .when(enabled, |slider| slider.child(opacity_slider_input));
        let control = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .when(fluid, |control| control.w_full())
            .when(!fluid, |control| control.w(ui_rems(CONTROL_WIDTH)))
            .when(!enabled, |control| control.opacity(OPACITY_DISABLED))
            .child(
                controls::highlight(focused, slider, cx)
                    .flex_1()
                    .min_w_0()
                    .when(row.host == SettingsHost::Quick, |slider| {
                        slider.max_w(ui_rems(146.0 + OPACITY_THUMB))
                    })
                    .child(self.settings_focus_anchor(focused, cx)),
            )
            .child(
                self.settings_value(format!("{:.0}%", appearance.terminal_opacity * 100.0))
                    .w(ui_rems(40.0))
                    .text_right(),
            )
            .into_any_element();
        self.window_setting(row, control)
    }

    /// Interface font or Terminal font: a select of the bundled presets, each shown in
    /// its own font. A custom terminal family from the configuration file shows as the
    /// value with no preset checked.
    fn render_font_select(&self, row: &RowCx, popup: Popup, cx: &Context<Self>) -> AnyElement {
        let action = SettingsAction::Select(popup);
        let focused = self.settings_focused(row, action);
        let (options, selected, value): (Vec<_>, _, SharedString) = match popup {
            Popup::UiFont => (
                UiFontPreset::ALL
                    .iter()
                    .map(|preset| {
                        controls::select_option(preset.label())
                            .detail("Aa Bb 0123")
                            .font(preset.family())
                    })
                    .collect(),
                UiFontPreset::ALL
                    .iter()
                    .position(|preset| *preset == self.config.ui_font),
                self.config.ui_font.label().into(),
            ),
            _ => (
                TerminalFontPreset::ALL
                    .iter()
                    .map(|preset| {
                        controls::select_option(preset.label())
                            .detail("0O1l {} [] $ cargo")
                            .font(preset.family())
                    })
                    .collect(),
                TerminalFontPreset::ALL.iter().position(|preset| {
                    self.config
                        .configured_font
                        .family
                        .eq_ignore_ascii_case(preset.family())
                }),
                self.config.configured_font.family.clone().into(),
            ),
        };
        let open_row = row.clone();
        let select = controls::select(
            match popup {
                Popup::UiFont => "ui-font-select",
                _ => "terminal-font-select",
            },
            options,
            selected,
            focused && self.popup == Some(popup),
        )
        .placeholder(value)
        .full_width()
        .focused(focused)
        .anchor(if row.compact {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        })
        .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
            if *open {
                this.focus_settings_control(&open_row, action);
            }
            this.set_popup(popup, *open);
            cx.notify();
        }))
        .on_pick(cx.listener(move |this, index: &usize, window, cx| {
            if popup == Popup::UiFont {
                if let Some(preset) = UiFontPreset::ALL.get(*index) {
                    this.apply_ui_font(*preset, window, cx);
                }
            } else if let Some(preset) = TerminalFontPreset::ALL.get(*index) {
                this.apply_terminal_font(*preset, window, cx);
            }
            cx.notify();
        }));
        self.settings_select_slot(row, select.into_any_element(), focused, cx)
    }

    /// A row's select, `CONTROL_WIDTH` wide so a page's dropdowns line up, or the row's
    /// width under its label when stacked.
    pub(super) fn settings_select_slot(
        &self,
        row: &RowCx,
        select: AnyElement,
        focused: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .when(row.compact, |slot| slot.w_full())
            .when(!row.compact, |slot| {
                slot.flex_none().w(ui_rems(CONTROL_WIDTH))
            })
            .child(select)
            .child(self.settings_focus_anchor(focused, cx))
            .into_any_element()
    }

    /// Shell (Windows): what new tabs and splits start. Saved to the configuration and
    /// given to every window; running shells keep theirs.
    fn render_shell_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let Some(current) = self.windows_shell() else {
            return self.settings_row(
                row.title,
                "Fix the configuration file to choose a shell.".into(),
                div().into_any_element(),
                row.compact,
            );
        };
        let tint = color(modal_text_color(self.colors().foreground, self.colors()));
        self.render_choice_row(
            row,
            Popup::Shell,
            (&WINDOWS_SHELLS, current),
            |shell| {
                let (label, detail) = match shell {
                    WindowsShell::Automatic => {
                        ("Automatic", "WSL in Linux folders, PowerShell elsewhere")
                    }
                    WindowsShell::PowerShell => ("PowerShell", "PowerShell in every folder"),
                    WindowsShell::Wsl => ("WSL", "Your default WSL distribution"),
                };
                controls::select_option(label)
                    .detail(detail)
                    .preview(move |_, _| {
                        controls::glyph(IconName::SquareTerminal, tint).into_any_element()
                    })
            },
            |app, shell, _, cx| app.set_windows_shell(shell, cx),
            cx,
        )
    }

    /// The shell new tabs start, as configured; `None` while the configuration is broken.
    fn windows_shell(&self) -> Option<WindowsShell> {
        let launch = self.config.launch.as_ref().ok()?;
        Some(launch.profile.windows_shell)
    }

    /// Saves the shell and gives it to every window.
    fn set_windows_shell(&mut self, shell: WindowsShell, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_windows_shell(shell) {
            self.global_error = Some(error);
            return;
        }
        share_launch_change(cx, move |launch| launch.profile.windows_shell = shell);
    }

    /// Approvals: a dropdown of how a chat's agent asks before it runs tools.
    fn render_chat_approval_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::ChatApproval,
            (&crate::config::CHAT_APPROVALS, self.config.chat_approval),
            |approval| {
                controls::select_option(chat_approval_label(approval))
                    .detail(chat_approval_detail(approval))
            },
            |app, approval, _, cx| app.set_chat_approval(approval, cx),
            cx,
        )
    }

    /// Saves the chat approval and gives it to every window, whose chat watchers pass
    /// it on when they next connect.
    fn set_chat_approval(&mut self, approval: ChatApproval, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_approval(approval) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_approval = approval);
    }

    fn render_chat_enter_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::ChatEnter,
            (&ChatEnter::ALL, self.config.chat_enter),
            |enter| {
                controls::select_option(enter.label()).detail(match enter {
                    ChatEnter::Steer => format!("Enter steers; {SECONDARY_KEY} queues"),
                    ChatEnter::Queue => format!("Enter queues; {SECONDARY_KEY} steers"),
                })
            },
            |app, enter, _, cx| app.set_chat_enter(enter, cx),
            cx,
        )
    }

    /// Default checkout for new threads in Git repositories: Local or Worktree.
    fn render_chat_worktree_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::ChatWorktree,
            (&ChatWorktreeMode::ALL, self.config.chat_worktree),
            |mode| {
                controls::select_option(mode.label()).detail(match mode {
                    ChatWorktreeMode::Local => "Work in the main checkout",
                    ChatWorktreeMode::Worktree => "Create a linked worktree on first send",
                })
            },
            |app, mode, _, cx| app.set_chat_worktree(mode, cx),
            cx,
        )
    }

    fn render_tab_bar_visibility_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::TabBarVisibility,
            (&TabBarVisibility::ALL, self.config.tab_bar_visibility),
            |visibility| {
                controls::select_option(visibility.label()).detail(match visibility {
                    TabBarVisibility::Always => "Always show the tab bar",
                    TabBarVisibility::OnHover => "Reveal at the top of the workspace",
                    TabBarVisibility::SidebarOnly => "Use the sidebar for tabs",
                })
            },
            |app, visibility, _, cx| app.set_tab_bar_visibility(visibility, cx),
            cx,
        )
    }

    /// New tabs: Chat first or Terminal first. Unset reads as Terminal first, what +
    /// opens until it is chosen.
    fn render_new_tab_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let tint = color(modal_text_color(self.colors().foreground, self.colors()));
        self.render_choice_row(
            row,
            Popup::NewTab,
            (&NewTab::ALL, self.config.new_tab.unwrap_or_default()),
            |new_tab| {
                let (detail, icon) = match new_tab {
                    NewTab::Chat => ("A thread with the default agent", IconName::MessageSquare),
                    NewTab::Terminal => ("A shell in the current folder", IconName::SquareTerminal),
                };
                controls::select_option(new_tab.label())
                    .detail(detail)
                    .preview(move |_, _| controls::glyph(icon, tint).into_any_element())
            },
            |app, new_tab, _, cx| app.set_new_tab(new_tab, cx),
            cx,
        )
    }

    fn render_chat_open_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::ChatOpen,
            (&ChatOpen::ALL, self.config.chat_open),
            |open| {
                controls::select_option(open.label()).detail(match open {
                    ChatOpen::InPlace => "Show the chat over the running shell",
                    ChatOpen::Beside => "Open a new pane beside the terminal",
                })
            },
            |app, open, _, cx| app.set_chat_open(open, cx),
            cx,
        )
    }

    fn render_chat_agent_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::ChatAgent,
            (&ChatHarness::ALL, self.config.chat_agent),
            |agent| {
                let option = controls::select_option(agent.name()).preview(move |_, _| {
                    gpui::img(super::chat::harness_mark(agent))
                        .size(ui_rems(ICON_MARK))
                        .into_any_element()
                });
                if self.chat_agent_installed(agent) {
                    option
                } else {
                    option.disabled_because("Not installed")
                }
            },
            |app, agent, _, cx| {
                if app.chat_agent_installed(agent) {
                    app.set_chat_agent(agent, cx);
                }
            },
            cx,
        )
    }

    /// Whether `agent` is installed where new chats open, as far as Settings knows: an
    /// agent counts as installed until the daemon says otherwise.
    fn chat_agent_installed(&self, agent: ChatHarness) -> bool {
        self.settings
            .chat_agents
            .as_ref()
            .is_none_or(|installed| installed.contains(&agent))
    }

    /// Asks the daemon, off the UI thread, which agents are installed where new chats
    /// open (the focused pane's environment), for Default agent. Nowhere known, every
    /// agent stays on offer.
    pub(super) fn read_chat_agents(&mut self, cx: &mut Context<Self>) {
        self.settings.chat_agents = None;
        self.settings.chat_agents_asked += 1;
        let Ok((environment, _)) = self.chat_scope() else {
            return;
        };
        let asked = self.settings.chat_agents_asked;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { target.connect()?.chat_agents(&environment) })
                .await;
            this.update(cx, |this, cx| {
                if this.settings.chat_agents_asked == asked {
                    this.settings.chat_agents = listed.ok();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks the daemon, off the UI thread, where every agent is installed on this PC,
    /// with its versions, for Settings → Agents.
    fn read_agent_installs(&mut self, cx: &mut Context<Self>) {
        self.settings.agent_installs = None;
        self.settings.agent_installs_asked += 1;
        self.settings.install_copied = None;
        let asked = self.settings.agent_installs_asked;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let installs = cx
                .background_executor()
                .spawn(async move { target.connect()?.agent_installs() })
                .await;
            this.update(cx, |this, cx| {
                if this.settings.agent_installs_asked == asked {
                    this.settings.agent_installs =
                        Some(installs.map_err(|error| error.to_string()));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Where `agent` is installed, as far as Settings → Agents knows: each side it has,
    /// with its version (`agent_places`); `None` while asking or when asking failed.
    fn agent_places(&self, agent: ChatHarness) -> Option<Vec<String>> {
        let Some(Ok(installs)) = &self.settings.agent_installs else {
            return None;
        };
        Some(agent_places(
            installs.distribution.as_deref(),
            installs
                .agents
                .iter()
                .find(|install| install.harness == agent),
        ))
    }

    /// The sides of `agent` with a newer version published than the one installed: each
    /// side, its name, and the newest version.
    fn agent_update_offers(&self, agent: ChatHarness) -> Vec<(AgentSide, String, String)> {
        let Some(Ok(installs)) = &self.settings.agent_installs else {
            return Vec::new();
        };
        let Some(install) = installs
            .agents
            .iter()
            .find(|install| install.harness == agent)
        else {
            return Vec::new();
        };
        let Some(latest) = &install.latest else {
            return Vec::new();
        };
        [
            (
                AgentSide::Linux,
                side_name(installs.distribution.as_deref(), AgentSide::Linux),
                &install.linux,
            ),
            (
                AgentSide::Windows,
                side_name(None, AgentSide::Windows),
                &install.windows,
            ),
        ]
        .into_iter()
        .filter(|(_, _, program)| {
            program
                .as_ref()
                .and_then(|program| program.version.as_deref())
                .is_some_and(|version| newer_version(latest, version))
        })
        .map(|(side, name, _)| (side, name.to_owned(), latest.clone()))
        .collect()
    }

    /// The Agents page's controls: Copy command on each agent installed nowhere, Update
    /// on each side with a newer version.
    fn agent_stops(&self) -> Vec<SettingsAction> {
        ChatHarness::ALL
            .into_iter()
            .flat_map(|agent| {
                let copy = self
                    .agent_places(agent)
                    .is_some_and(|places| places.is_empty())
                    .then_some(SettingsAction::CopyInstallCommand(agent));
                let side = self
                    .agent_on_both_sides(agent)
                    .then_some(SettingsAction::Select(Popup::AgentSide(agent)));
                copy.into_iter().chain(side).chain(
                    self.agent_update_offers(agent)
                        .into_iter()
                        .map(move |(side, _, _)| SettingsAction::UpdateAgent(agent, side)),
                )
            })
            .collect()
    }

    /// Whether `agent` has both a Windows and a Linux program here, so its card offers
    /// the choice of the one new chats use.
    fn agent_on_both_sides(&self, agent: ChatHarness) -> bool {
        let Some(Ok(installs)) = &self.settings.agent_installs else {
            return false;
        };
        installs.agents.iter().any(|install| {
            install.harness == agent && install.windows.is_some() && install.linux.is_some()
        })
    }

    /// New chats with `agent` use its program on `side` (`[chat.<program>] side`; Linux,
    /// the default, is written as no setting). Open chats keep theirs.
    fn set_agent_side(&mut self, agent: ChatHarness, side: AgentSide, cx: &mut Context<Self>) {
        let mut models = self
            .config
            .chat_models
            .get(&agent)
            .cloned()
            .unwrap_or_default();
        models.side = (side == AgentSide::Windows).then_some(side);
        if let Err(error) = self.config.save_chat_models(agent, models) {
            self.global_error = Some(error);
            return;
        }
        let saved = self.config.chat_models.get(&agent).cloned();
        share_config_change(cx, move |config| match &saved {
            Some(models) => {
                config.chat_models.insert(agent, models.clone());
            }
            None => {
                config.chat_models.remove(&agent);
            }
        });
    }

    /// Updates `agent` on `side` through the daemon, off the UI thread; once it worked,
    /// the cards look again.
    fn update_agent(&mut self, agent: ChatHarness, side: AgentSide, cx: &mut Context<Self>) {
        let updates = &mut self.settings.agent_updates;
        if updates
            .iter()
            .any(|(running, on, result)| (*running, *on) == (agent, side) && result.is_none())
        {
            return;
        }
        updates.retain(|(updated, on, _)| (*updated, *on) != (agent, side));
        updates.push((agent, side, None));
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { target.connect()?.update_agent(agent, side) })
                .await
                .map_err(|error| error.to_string());
            this.update(cx, |this, cx| {
                let worked = result.is_ok();
                if let Some(entry) = this
                    .settings
                    .agent_updates
                    .iter_mut()
                    .find(|(updated, on, _)| (*updated, *on) == (agent, side))
                {
                    entry.2 = Some(result);
                }
                if worked {
                    this.read_agent_installs(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Settings → Agents: a card per agent.
    fn render_agents_page(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .children(
                ChatHarness::ALL
                    .into_iter()
                    .map(|agent| self.render_agent_card(row, agent, cx)),
            )
            .into_any_element()
    }

    /// One agent's item card: its mark and name, Default when new threads start with it,
    /// and where it is installed with each side's version, or how to install it, with
    /// Copy command.
    fn render_agent_card(&self, row: &RowCx, agent: ChatHarness, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let places = self.agent_places(agent);
        let missing = places.as_ref().is_some_and(Vec::is_empty);
        let both = self.agent_on_both_sides(agent);
        let windows_used = self.config.chat_prefer(agent) == Some(AgentSide::Windows);
        let status = match (&self.settings.agent_installs, places) {
            (None, _) => "Looking for it…".to_owned(),
            (Some(Err(error)), _) => format!("Could not look for it: {error}"),
            (Some(Ok(_)), Some(_)) if both => {
                "New chats use the one picked, in every folder".to_owned()
            }
            (Some(Ok(_)), Some(places)) if !places.is_empty() => {
                let lead = if cfg!(windows) {
                    "Chats use"
                } else {
                    "Installed"
                };
                format!("{lead} {}", places.join(" · "))
                    .trim_end()
                    .to_owned()
            }
            (Some(Ok(_)), _) => {
                format!("Not installed. Install it with {}", agent.entry().install)
            }
        };
        let copy = missing.then(|| {
            let label = if self.settings.install_copied == Some(agent) {
                "Copied"
            } else {
                "Copy command"
            };
            self.settings_control(
                row,
                SettingsAction::CopyInstallCommand(agent),
                controls::text_button(("agent-install", agent as usize), label)
                    .header()
                    .detail(agent.entry().install),
                cx,
            )
        });
        let installs = match &self.settings.agent_installs {
            Some(Ok(installs)) => Some(installs),
            _ => None,
        };
        let side = |side| {
            side_name(
                installs.and_then(|installs| installs.distribution.as_deref()),
                side,
            )
        };
        // Each update asked here: running, or how it went.
        let updates = self
            .settings
            .agent_updates
            .iter()
            .filter(|(updated, ..)| *updated == agent)
            .map(|(_, on, result)| {
                // Off Windows there is one side, which goes unnamed.
                let name = side(*on);
                let named = if name.is_empty() {
                    String::new()
                } else {
                    format!(" {name}")
                };
                let (text, tint) = match result {
                    None => (format!("Updating{named}…"), colors.muted),
                    Some(Ok(AgentUpdated { from, to })) => (
                        match (from, to) {
                            (Some(from), Some(to)) if from != to => {
                                format!("Updated{named}: {from} → {to}")
                            }
                            _ if name.is_empty() => "Up to date".to_owned(),
                            _ => format!("{name} is up to date"),
                        },
                        colors.muted,
                    ),
                    Some(Err(error)) => (format!("Could not update{named}: {error}"), colors.error),
                };
                self.item_detail(text, tint)
            });
        let running = |on: AgentSide| {
            self.settings
                .agent_updates
                .iter()
                .any(|(updated, side, result)| *updated == agent && *side == on && result.is_none())
        };
        let update_buttons: Vec<AnyElement> = self
            .agent_update_offers(agent)
            .into_iter()
            .filter(|(on, ..)| !running(*on))
            .map(|(on, name, latest)| {
                self.settings_control(
                    row,
                    SettingsAction::UpdateAgent(agent, on),
                    controls::text_button(
                        ("agent-update", agent as usize * 2 + on as usize),
                        if name.is_empty() {
                            format!("Update to {latest}")
                        } else {
                            format!("Update {name} to {latest}")
                        },
                    )
                    .header(),
                    cx,
                )
            })
            .collect();
        // Which program new chats use, when there are two.
        let switch = both
            .then(|| {
                let installs = installs?;
                let install = installs
                    .agents
                    .iter()
                    .find(|install| install.harness == agent)?;
                Some(self.render_side_select(
                    row,
                    agent,
                    install,
                    installs.distribution.as_deref(),
                    windows_used,
                    cx,
                ))
            })
            .flatten();
        let update_row = (!update_buttons.is_empty()).then(|| {
            div()
                .pt_1()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(update_buttons)
                .into_any_element()
        });
        let default = (self.config.chat_agent == agent)
            .then(|| controls::chip("Default", controls::ChipTone::Neutral).into_any_element());
        settings_card(&colors)
            .child(
                self.item_card_head(
                    gpui::img(super::chat::harness_mark(agent))
                        .size(ui_rems(AGENT_MARK_SIZE))
                        .when(missing, |mark| mark.opacity(OPACITY_DISABLED)),
                    std::iter::once(div().child(agent.name()).into_any_element()).chain(default),
                    std::iter::once(self.item_detail(status, colors.muted))
                        .chain(updates)
                        .chain(update_row),
                    copy.or(switch),
                    row.compact,
                ),
            )
            .into_any_element()
    }

    /// The program new chats start when the agent is installed on both sides.
    fn render_side_select(
        &self,
        row: &RowCx,
        agent: ChatHarness,
        install: &AgentInstall,
        distribution: Option<&str>,
        windows_used: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let current = if windows_used {
            AgentSide::Windows
        } else {
            AgentSide::Linux
        };
        self.preference_select(
            row,
            Popup::AgentSide(agent),
            (&[AgentSide::Linux, AgentSide::Windows], current),
            |side| {
                let program = match side {
                    AgentSide::Linux => &install.linux,
                    AgentSide::Windows => &install.windows,
                };
                let name = side_name(distribution, side);
                let mark = match side {
                    AgentSide::Windows => Some("brands/windows.svg"),
                    AgentSide::Linux if name.starts_with("Ubuntu") => Some("brands/ubuntu.svg"),
                    AgentSide::Linux => None,
                };
                let tint = color(self.colors().foreground);
                let option =
                    controls::select_option(name.to_owned()).preview(move |_, _| match mark {
                        Some(path) => gpui::img(path).size(ui_rems(ICON_MARK)).into_any_element(),
                        None => controls::glyph(IconName::Terminal, tint).into_any_element(),
                    });
                if let Some(version) = program.as_ref().and_then(|program| program.version.clone())
                {
                    option.detail(version)
                } else {
                    option
                }
            },
            move |this, side, _, cx| this.set_agent_side(agent, side, cx),
            cx,
        )
    }

    fn render_dev_server_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        self.render_choice_row(
            row,
            Popup::DevServer,
            (&DevServer::ALL, self.config.dev_server),
            |action| {
                controls::select_option(action.label()).detail(match action {
                    DevServer::Offer => "Offer to open the page in the terminal",
                    DevServer::Open => "Open the page when the server is ready",
                    DevServer::Nothing => "Leave the terminal as it is",
                })
            },
            |app, action, _, cx| app.set_dev_server(action, cx),
            cx,
        )
    }

    /// A preference uses its registered description, independent of its current value.
    fn render_choice_row<T: Copy + PartialEq + 'static>(
        &self,
        row: &RowCx,
        popup: Popup,
        choices: (&'static [T], T),
        option: impl Fn(T) -> controls::SelectOption,
        pick: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let control = self.preference_select(row, popup, choices, option, pick, cx);
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            control,
            row.compact,
        )
    }

    pub(super) fn preference_select<T: Copy + PartialEq + 'static>(
        &self,
        row: &RowCx,
        popup: Popup,
        (choices, current): (&'static [T], T),
        option: impl Fn(T) -> controls::SelectOption,
        pick: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let action = SettingsAction::Select(popup);
        let focused = self.settings_focused(row, action);
        let owner = row.clone();
        // A project or agent page has several controls sharing one registry row.
        let id = match popup {
            Popup::AgentSide(agent) => ("agent-side", agent as usize),
            Popup::ProjectAgent => ("project-agent", 0),
            Popup::ProjectWorktree => ("project-worktree", 0),
            _ => (row.row, 0),
        };
        let select = controls::select(
            id,
            choices.iter().copied().map(option),
            choices.iter().position(|choice| *choice == current),
            focused && self.popup == Some(popup),
        )
        .full_width()
        .anchor(if row.compact {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        })
        .focused(focused)
        .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
            if *open {
                this.focus_settings_control(&owner, action);
            }
            this.set_popup(popup, *open);
            cx.notify();
        }))
        .on_pick(cx.listener(move |this, index: &usize, window, cx| {
            pick(this, choices[*index], window, cx);
            cx.notify();
        }));
        self.settings_select_slot(row, select.into_any_element(), focused, cx)
    }

    /// Saves what Enter does while the agent works and gives it to every window.
    fn set_chat_enter(&mut self, enter: ChatEnter, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_enter(enter) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_enter = enter);
    }

    /// Saves where a new chat opens and gives it to every window.
    fn set_chat_open(&mut self, open: ChatOpen, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_open(open) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_open = open);
    }

    /// Saves the default checkout mode for new threads and shares it with every window.
    fn set_chat_worktree(&mut self, mode: ChatWorktreeMode, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_worktree(mode) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_worktree = mode);
    }

    /// Saves the agent new threads start with and gives it to every window.
    fn set_chat_agent(&mut self, agent: ChatHarness, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_agent(agent) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_agent = agent);
    }

    /// Saves what a new tab opens with and gives it to every window.
    pub(super) fn set_new_tab(&mut self, new_tab: NewTab, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_new_tab(new_tab) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.new_tab = Some(new_tab));
    }

    fn set_tab_bar_visibility(&mut self, visibility: TabBarVisibility, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_tab_bar_visibility(visibility) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.tab_bar_visibility = visibility);
    }

    /// Saves what a terminal does when a dev server starts and gives it to every
    /// window, whose terminals follow it from their next check.
    fn set_dev_server(&mut self, action: DevServer, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_dev_server(action) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.dev_server = action);
    }

    /// Saves whether chats' status lines count running sub-agents and gives it to every
    /// window.
    fn set_chat_agents_bar(&mut self, shown: bool, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_chat_agents_bar(shown) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.chat_agents_bar = shown);
    }

    fn set_group_projects(&mut self, grouped: bool, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_group_projects(grouped) {
            self.global_error = Some(error);
            return;
        }
        share_config_change(cx, move |config| config.group_projects = grouped);
    }

    /// The folder new tabs start in when they open from no other pane; `None` is home.
    fn starting_folder(&self) -> Option<&str> {
        self.config
            .launch
            .as_ref()
            .ok()?
            .profile
            .working_directory
            .as_deref()
    }

    /// Starting folder: the folder under the description, with Choose… and, once one is
    /// set, Home.
    fn render_starting_folder_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let folder = self.starting_folder();
        let value = match folder {
            Some(folder) => folder,
            None if self.config.launch.is_err() => "Fix the configuration file",
            None => "Home folder",
        };
        let label = self
            .settings_label(row.title, row_description(row.row), self.colors().muted)
            .child(self.settings_current(value.to_owned()));
        let control = div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(self.settings_button(
                row,
                0,
                "Choose…",
                SettingsAction::ChooseStartingFolder,
                cx,
            ))
            .when(folder.is_some(), |buttons| {
                buttons.child(self.settings_button(row, 1, "Home", SettingsAction::StartAtHome, cx))
            })
            .into_any_element();
        self.settings_row_of(label, control, row.compact)
    }

    /// Asks for a folder on this computer. A WSL shell starts in a Windows folder's WSL path.
    fn choose_starting_folder(&mut self, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(folders))) = picker.await else {
                return;
            };
            let Some(folder) = folders.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.set_starting_folder(Some(folder.to_string_lossy().into_owned()), cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the starting folder and gives it to every window.
    fn set_starting_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_working_directory(folder.clone()) {
            self.global_error = Some(error);
            return;
        }
        share_launch_change(cx, move |launch| {
            launch.profile.working_directory = folder.clone();
        });
    }

    fn render_density_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        use crate::theme::WorkspaceDensity;
        self.render_choice_row(
            row,
            Popup::Density,
            (&WorkspaceDensity::ALL, self.config.density),
            |density| {
                controls::select_option(density.label()).detail(match density {
                    WorkspaceDensity::Comfy => "Rounded panes with space between them",
                    WorkspaceDensity::Compact => "Edge-to-edge panes",
                })
            },
            Self::apply_density,
            cx,
        )
    }

    fn render_metadata_row(&self, row: &RowCx, index: usize, cx: &Context<Self>) -> AnyElement {
        let metadata = &self.config.metadata;
        let enabled = [
            metadata.directory,
            metadata.process,
            metadata.git,
            metadata.dimensions,
        ][index.min(3)];
        self.render_toggle_row(
            row,
            enabled,
            SettingsAction::Metadata(index),
            row_description(row.row),
            cx,
        )
    }

    fn render_status_row(&self, row: &RowCx, index: usize, cx: &Context<Self>) -> AnyElement {
        let status = &self.config.program_status;
        let enabled = [status.tabs, status.panes, status.sidebar][index.min(2)];
        self.render_toggle_row(
            row,
            enabled,
            SettingsAction::ProgramStatus(index),
            row_description(row.row),
            cx,
        )
    }

    fn render_focus_indicator_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        use crate::theme::FocusIndicator;
        self.render_choice_row(
            row,
            Popup::FocusIndicator,
            (&FocusIndicator::ALL, self.config.focus_indicator),
            |indicator| {
                controls::select_option(indicator.label()).detail(match indicator {
                    FocusIndicator::Marker => "A thin accent line on the focused pane's top edge",
                    FocusIndicator::Outline => "A permanent accent outline",
                    FocusIndicator::Dim => "Dim the other panes",
                    FocusIndicator::None => "Show only the cursor",
                })
            },
            |this, indicator, _, cx| {
                if let Err(error) = this.config.save_focus_indicator(indicator) {
                    this.global_error = Some(error);
                } else {
                    share_config_change(cx, move |config| config.focus_indicator = indicator);
                }
            },
            cx,
        )
    }

    /// Show the selected animation on the closed control and preview candidates in the menu.
    fn render_spinner_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        use crate::theme::SpinnerStyle;
        let tint = color(self.colors().foreground);
        self.render_choice_row(
            row,
            Popup::Spinner,
            (&SpinnerStyle::ALL, self.config.spinner),
            |style| {
                controls::select_option(style.label()).preview(move |active, _| {
                    if active {
                        controls::spinner_at(style, tint, 14.0)
                    } else {
                        controls::spinner_still(style, tint, 14.0)
                    }
                })
            },
            |app, style, _, cx| app.set_spinner(style, cx),
            cx,
        )
    }

    /// Saves the spinner style and gives it to every window.
    fn set_spinner(&mut self, style: crate::theme::SpinnerStyle, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_spinner(style) {
            self.global_error = Some(error);
            return;
        }
        controls::set_spinner_style(style);
        share_config_change(cx, move |config| config.spinner = style);
    }

    /// Smooth, Subtle or Off: a segmented switch, as the scope switch is, described by
    /// the choice in effect.
    fn render_motion_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        use crate::theme::MotionPreference;
        let focused = self.settings_focused(row, SettingsAction::Motion);
        let options = MotionPreference::ALL
            .into_iter()
            .enumerate()
            .map(|(index, motion)| {
                let row = row.clone();
                controls::text_button((row.row, index), motion.label())
                    .selected(self.config.motion == motion)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_settings_control(&row, SettingsAction::Motion);
                        this.set_motion(motion, cx);
                        cx.notify();
                    }))
            });
        let switch = controls::highlight(
            focused,
            controls::segmented((row.row, 9_usize), options),
            cx,
        )
        .child(self.settings_focus_anchor(focused, cx))
        .into_any_element();
        self.settings_row(
            row.title,
            self.config.motion.description().into(),
            switch,
            row.compact,
        )
    }

    /// Saves the interface motion and gives it to every window.
    fn set_motion(&mut self, motion: crate::theme::MotionPreference, cx: &mut Context<Self>) {
        if let Err(error) = self.config.save_motion(motion) {
            self.global_error = Some(error);
            return;
        }
        super::motion::set_motion(motion, cx);
        share_config_change(cx, move |config| config.motion = motion);
        cx.notify();
    }

    /// A size with −, + and Reset, which send `action` with Zoom out, in and reset.
    fn render_size_row(
        &self,
        row: &RowCx,
        size: f32,
        action: fn(Command) -> SettingsAction,
        cx: &Context<Self>,
    ) -> AnyElement {
        let shown = if size.fract() == 0.0 {
            format!("{size:.0}")
        } else {
            format!("{size}")
        };
        let control = div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(self.settings_control(
                row,
                action(Command::ZoomOut),
                controls::icon_button((row.row, 0_usize), IconName::Minus, "Smaller").header(),
                cx,
            ))
            .child(div().min_w(ui_rems(32.0)).text_center().child(shown))
            .child(self.settings_control(
                row,
                action(Command::ZoomIn),
                controls::icon_button((row.row, 2_usize), IconName::Plus, "Larger").header(),
                cx,
            ))
            .child(self.settings_button(row, 1, "Reset", action(Command::ZoomReset), cx))
            .into_any_element();
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            control,
            row.compact,
        )
    }

    fn render_terminal_colors_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let appearance = self.scoped_appearance();
        let theme_locked = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        let current: SharedString = if appearance.terminal_theme_override {
            self.resolve_theme(&appearance.terminal_theme)
                .label()
                .to_owned()
                .into()
        } else {
            "Following the theme".into()
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when(appearance.terminal_theme_override, |buttons| {
                buttons.child(self.settings_button(
                    row,
                    0,
                    "Follow theme",
                    SettingsAction::FollowTheme,
                    cx,
                ))
            })
            .child(self.settings_button(
                row,
                1,
                "Choose override ›",
                SettingsAction::AllThemes(CatalogTarget::Terminal),
                cx,
            ))
            .into_any_element();
        let detail = if theme_locked {
            "Colors are fixed by --theme."
        } else {
            row_description(row.row)
        };
        let label = self
            .settings_label(row.title, detail, self.colors().muted)
            .child(self.settings_current(current));
        self.settings_row_of(label, buttons, row.compact)
    }

    fn render_restart_daemon_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let live_processes = self.command_context(cx).live_surface_count;
        let button = controls::text_button(
            (row.row, 0_usize),
            if live_processes == 0 {
                "Restart"
            } else {
                "Review restart"
            },
        )
        .header();
        self.settings_row(
            row.title,
            format!(
                "{} running terminal{}. Restarting stops all running terminals.",
                live_processes,
                if live_processes == 1 { "" } else { "s" }
            ),
            self.settings_control(
                row,
                SettingsAction::RestartDaemon,
                if live_processes > 0 {
                    button.danger()
                } else {
                    button
                },
                cx,
            ),
            row.compact,
        )
    }

    /// Restart when the service's task already starts the installed version; otherwise
    /// Repair, which moves the task first.
    fn service_lag_action(&self) -> Option<SettingsAction> {
        let lag = self.updates.snapshot().service_lag?;
        Some(if lag.task_behind {
            SettingsAction::Update(UpdateControl::Repair)
        } else {
            SettingsAction::RestartDaemon
        })
    }

    fn render_service_lag_row(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let (Some(lag), Some(action)) = (
            self.updates.snapshot().service_lag,
            self.service_lag_action(),
        ) else {
            return div().into_any_element();
        };
        let live_processes = self.command_context(cx).live_surface_count;
        let button = controls::text_button(
            (row.row, 0_usize),
            if lag.task_behind {
                "Repair Compi"
            } else {
                "Restart service"
            },
        )
        .header();
        self.settings_row(
            row.title,
            format!(
                "It still runs Compi {}. Restarting it switches to {} and stops {} running terminal{}.",
                lag.running,
                lag.selected,
                live_processes,
                if live_processes == 1 { "" } else { "s" }
            ),
            self.settings_control(
                row,
                action,
                if live_processes > 0 {
                    button.danger()
                } else {
                    button
                },
                cx,
            ),
            row.compact,
        )
    }

    /// Pane or tab label of a shell this window shows.
    fn shell_label(&self, surface: &SurfaceId) -> Option<String> {
        let workspace = self.workspace.as_ref()?;
        for tab in workspace.sessions.iter().flat_map(|session| &session.tabs) {
            let mut leaves = Vec::new();
            collect_leaves(&tab.layout, &mut leaves);
            let Some(index) = leaves
                .iter()
                .position(|(_, id)| id.as_ref() == Some(surface))
            else {
                continue;
            };
            let custom = tab.label.trim();
            if leaves.len() == 1 && !custom.is_empty() {
                return Some(custom.to_owned());
            }
            return self
                .tab_panes(tab)
                .into_iter()
                .nth(index)
                .map(|pane| pane.title);
        }
        None
    }

    /// Every 200 ms: keeps a shown Updates section, the sidebar card and the dot current.
    pub(super) fn poll_updates(&mut self, cx: &mut Context<Self>) {
        let page = self.settings_section_shown(SettingsSection::Updates);
        if page && !self.updates_page_open {
            self.updates.refresh_review();
        }
        self.updates_page_open = page;
        let snapshot = self.updates.snapshot();
        let later = crate::release_notes::seen().update_later;
        let dot = snapshot.shows_dot(later.as_deref());
        let card = snapshot.card(unix_now(), later.as_deref(), |surface| {
            self.shell_label(surface)
        });
        if page || dot != self.update_dot || card != self.update_card {
            self.update_dot = dot;
            self.update_card = card;
            cx.notify();
        }
    }

    /// What the Updates section shows for the current update state.
    fn update_view(&self) -> crate::updates::UpdateView {
        self.updates
            .snapshot()
            .view(unix_now(), |surface| self.shell_label(surface))
    }

    /// The notes the Updates page shows: the update's, else the installed version's.
    fn update_notes(&self) -> Option<crate::release_notes::ReleaseNotes> {
        match self.updates.snapshot().candidate() {
            Some(release) => Some(crate::release_notes::of_release(&release.manifest)),
            None => crate::release_notes::current().cloned(),
        }
    }

    /// More when the notes have details, then Release notes.
    fn update_notes_stops(&self) -> Vec<SettingsAction> {
        let Some(notes) = self.update_notes() else {
            return Vec::new();
        };
        let mut stops = Vec::new();
        if !notes.details.is_empty() {
            stops.push(SettingsAction::Update(UpdateControl::NotesMore));
        }
        stops.push(SettingsAction::Update(UpdateControl::ReleaseNotes));
        stops
    }

    /// An update action from Settings or the sidebar card; restarting asks about unsaved
    /// edits first and consents to end exactly the shells shown.
    pub(super) fn press_update_button(
        &mut self,
        button: crate::updates::UpdateButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::updates::UpdateButton;
        match button {
            UpdateButton::CheckNow => self.updates.check(),
            UpdateButton::Download => self.updates.download(),
            UpdateButton::Cancel => self.updates.cancel(),
            // Installing restarts Compi: unsaved edits in any window ask first.
            UpdateButton::Restart => self.guard_unsaved(
                super::unsaved::CloseScope::App,
                super::unsaved::AfterUnsaved::Install(Vec::new()),
                window,
                cx,
            ),
            // The listed shells are exactly what this click consents to end.
            UpdateButton::RestartEndShells => self.guard_unsaved(
                super::unsaved::CloseScope::App,
                super::unsaved::AfterUnsaved::Install(self.updates.snapshot().ending_shells()),
                window,
                cx,
            ),
            UpdateButton::TryAgain => self.updates.retry(),
            UpdateButton::DownloadSetup => {
                if let Err(error) = open_web_url(crate::updates::SETUP_DOWNLOAD_URL) {
                    self.global_error = Some(error);
                }
            }
        }
    }

    fn activate_update_control(
        &mut self,
        control: UpdateControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::updates::Preference;
        match control {
            UpdateControl::Primary(button) => {
                // The state moved on since this button was drawn; the next frame shows it.
                if self.update_view().button == Some(button) {
                    self.press_update_button(button, window, cx);
                }
            }
            UpdateControl::CheckForUpdates => {
                let enabled = self.updates.snapshot().preferences.check_for_updates;
                self.updates
                    .set_preference(self.config.clone(), Preference::CheckForUpdates(!enabled));
            }
            UpdateControl::DownloadAutomatically => {
                let enabled = self
                    .updates
                    .snapshot()
                    .preferences
                    .download_updates_automatically;
                self.updates.set_preference(
                    self.config.clone(),
                    Preference::DownloadAutomatically(!enabled),
                );
            }
            UpdateControl::NotesMore => {
                self.settings_update_notes_expanded = !self.settings_update_notes_expanded
            }
            UpdateControl::ReleaseNotes => {
                if let Some(notes) = self.update_notes() {
                    self.open_release_notes(&notes);
                }
            }
            UpdateControl::Repair => self.updates.repair(),
            UpdateControl::OpenLog => {
                if let Err(error) = open_update_log() {
                    self.global_error = Some(error);
                }
            }
        }
    }

    /// Compi's own item card: its mark and version, the updater's status, facts and what
    /// updating ends under it, its one primary button, and the download's progress at
    /// the foot while it runs.
    fn render_update_status(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        use crate::updates::UpdateButton;
        let colors = *self.colors();
        let view = self.update_view();
        let primary = match (view.button, view.button_label()) {
            (Some(button), Some(label)) => {
                let action = SettingsAction::Update(UpdateControl::Primary(button));
                let control = controls::text_button((row.row, 0_usize), label).header();
                Some(self.settings_control(
                    row,
                    action,
                    match button {
                        UpdateButton::RestartEndShells => control.danger(),
                        UpdateButton::Cancel => control,
                        _ => control.primary(),
                    },
                    cx,
                ))
            }
            _ => None,
        };
        let mark = brand::mark(&self.theme, AGENT_MARK_SIZE);
        let status_tint = if view.failed {
            colors.error
        } else {
            colors.foreground
        };
        let details = std::iter::once(self.item_detail(view.status, status_tint)).chain(
            [view.facts, view.consequence]
                .into_iter()
                .flatten()
                .map(|line| self.item_detail(line, colors.muted)),
        );
        settings_card(&colors)
            .child(
                self.item_card_head(
                    mark,
                    [div()
                        .child(format!("Compi {}", env!("CARGO_PKG_VERSION")))
                        .into_any_element()],
                    details,
                    primary,
                    row.compact,
                ),
            )
            .when_some(view.progress, |card, fraction| {
                card.child(
                    div().px_4().pb_3().child(
                        div()
                            .h(ui_rems(4.0))
                            .rounded_full()
                            .bg(color(colors.border))
                            .child(
                                div()
                                    .h(ui_rems(4.0))
                                    .rounded_full()
                                    .bg(color(colors.accent))
                                    .w(gpui::relative(fraction)),
                            ),
                    ),
                )
            })
            .into_any_element()
    }

    /// The update's notes, else the installed version's, under "What's new in <version>",
    /// with More/Less and the release page.
    fn render_update_notes(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let Some(notes) = self.update_notes() else {
            return div().into_any_element();
        };
        let colors = *self.colors();
        let expanded = self.settings_update_notes_expanded;
        let more = if notes.details.is_empty() {
            div().into_any_element()
        } else {
            self.settings_button(
                row,
                0,
                if expanded { "Less" } else { "More" },
                SettingsAction::Update(UpdateControl::NotesMore),
                cx,
            )
        };
        let link = self.settings_button(
            row,
            1,
            "Release notes",
            SettingsAction::Update(UpdateControl::ReleaseNotes),
            cx,
        );
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_group_label(
                format!("What's new in {}", notes.version),
                &colors,
            ))
            .child(
                settings_card(&colors).child(
                    div()
                        .min_w_0()
                        .px_4()
                        .py_3()
                        .child(self.render_release_notes_view(&notes, expanded, more, link)),
                ),
            )
            .into_any_element()
    }

    fn render_advanced_disclosure(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let open = matches!(&row.host, SettingsHost::Pane(id) if
            self.settings_pane(id).is_some_and(|pane| pane.advanced.open.contains(&row.row)));
        let chevron = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        div()
            .py_2()
            .child(
                self.settings_control(
                    row,
                    SettingsAction::ToggleAdvanced,
                    controls::text_button(row.row, row.title)
                        .ghost()
                        .header()
                        .icon(chevron)
                        .tab_stop(false),
                    cx,
                ),
            )
            .into_any_element()
    }

    /// Repair (Windows) and Open update log.
    fn render_update_advanced(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(cfg!(windows), |buttons| {
                buttons.child(self.settings_button(
                    row,
                    1,
                    "Repair Compi",
                    SettingsAction::Update(UpdateControl::Repair),
                    cx,
                ))
            })
            .child(self.settings_button(
                row,
                2,
                "Open update log",
                SettingsAction::Update(UpdateControl::OpenLog),
                cx,
            ))
            .into_any_element();
        self.settings_row(
            row.title,
            row_description(row.row).into(),
            buttons,
            row.compact,
        )
    }

    /// The command whose shortcut the Settings pane `pane_id` is recording, while that
    /// shortcut keeps the highlight there.
    fn recording_shortcut(&self, pane_id: &PaneId) -> Option<usize> {
        let (pane, command) = self.settings.recording.as_ref()?;
        let focus = self.settings.focus.as_ref()?;
        (pane == pane_id
            && focus.host == SettingsHost::Pane(pane_id.clone())
            && focus.stop
                == Stop::Control {
                    row: COMMANDS_ROW,
                    action: SettingsAction::Shortcut(*command),
                })
        .then_some(*command)
    }

    fn shortcut_groups(&self, pane: &SettingsPane) -> Vec<(commands::CommandCategory, Vec<usize>)> {
        let platform = commands::Platform::current();
        let bindings = &self.config.keybindings;
        let groups = command_groups(&pane.query, platform, bindings);
        if pane.section != SettingsSection::Keyboard && groups.is_empty() {
            // Global search found Keyboard itself, not an individual shortcut.
            command_groups("", platform, bindings)
        } else {
            groups
        }
    }

    /// The visible shortcuts and their Reset controls, in page order.
    fn command_stops(&self, pane: &SettingsPane) -> Vec<SettingsAction> {
        self.shortcut_groups(pane)
            .into_iter()
            .flat_map(|(_, group)| group)
            .flat_map(|index| {
                let custom = self
                    .config
                    .keybindings
                    .contains_key(commands::REGISTRY[index].id);
                [
                    Some(SettingsAction::Shortcut(index)),
                    custom.then_some(SettingsAction::ResetShortcut(index)),
                ]
            })
            .flatten()
            .collect()
    }

    /// Starts recording `command`'s shortcut in the highlighted Settings pane, or stops
    /// when it already records it.
    fn toggle_shortcut_recording(&mut self, command: usize) {
        let Some(pane) = self.highlighted_pane() else {
            return;
        };
        self.settings.shortcut_notice = None;
        self.settings.recording = if self.settings.recording == Some((pane.clone(), command)) {
            None
        } else {
            Some((pane, command))
        };
    }

    /// Settings → Keyboard filtered to the command at `index` in `commands::REGISTRY`,
    /// its shortcut highlighted, so Enter records new keys: the palette's Ctrl+Enter.
    pub(super) fn open_shortcut_setting(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.pending_query = Some(commands::REGISTRY[index].label.to_lowercase());
        self.open_settings(
            Some(SettingsSection::Keyboard),
            Some(Stop::Control {
                row: COMMANDS_ROW,
                action: SettingsAction::Shortcut(index),
            }),
            window,
            cx,
        );
        // A pane already open took the section now; a new one takes the query when drawn.
        self.apply_pending_query(window, cx);
    }

    /// Gives the highlighted Settings pane the pending search, once it exists.
    fn apply_pending_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(SettingsHost::Pane(pane_id)) =
            self.settings.focus.as_ref().map(|focus| focus.host.clone())
        else {
            return;
        };
        let Some(pane) = self.settings.panes.get_mut(&pane_id) else {
            return;
        };
        let Some(query) = self.settings.pending_query.take() else {
            return;
        };
        pane.search
            .update(cx, |search, cx| search.set_value(query.clone(), window, cx));
        pane.query = query;
    }

    /// A key pressed while `command`'s shortcut records: Escape stops, Backspace or
    /// Delete removes the shortcut, and a key with Ctrl, Alt or Cmd (or a function
    /// key) becomes it. A key that cannot be a shortcut says why and keeps recording.
    fn record_shortcut(
        &mut self,
        command: usize,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = &key.modifiers;
        let plain = !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.shift;
        if matches!(
            key.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function" | "capslock"
        ) {
            return;
        }
        match key.key.as_str() {
            "escape" if plain => {
                self.settings.recording = None;
                return;
            }
            "backspace" | "delete" if plain => {
                self.settings.recording = None;
                self.change_shortcut(command, Some(String::new()), window, cx);
                return;
            }
            _ => {}
        }
        match commands::recorded_binding(commands::ShortcutKey {
            key: &key.key,
            control: modifiers.control,
            shift: modifiers.shift,
            alt: modifiers.alt,
            command: modifiers.platform,
        }) {
            Ok(binding) => {
                self.settings.recording = None;
                self.change_shortcut(command, Some(binding), window, cx);
            }
            Err(reason) => {
                self.settings.shortcut_notice = Some((command, format!("{reason}.")));
            }
        }
    }

    /// Gives `command` the shortcut `binding` (`""` for none), or with `None` its
    /// platform default. Another command holding the same keys loses them, and the
    /// notice under `command` says so; Reset gives that command its own back.
    fn change_shortcut(
        &mut self,
        command: usize,
        binding: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let platform = commands::Platform::current();
        let spec = &commands::REGISTRY[command];
        let reset = binding.is_none();
        // A binding equal to the default is the default: no entry of its own. So is
        // no shortcut for a command without a default.
        let binding = binding.filter(|binding| match spec.shortcut(platform) {
            Some(default) => !commands::same_shortcut(default, binding),
            None => !binding.is_empty(),
        });
        let keys = match &binding {
            Some(binding) if binding.is_empty() => None,
            Some(binding) => Some(binding.clone()),
            None => spec.shortcut(platform).map(str::to_owned),
        };
        let taken_from = keys.as_deref().and_then(|keys| {
            commands::REGISTRY.iter().find(|other| {
                other.id != spec.id
                    && other
                        .configured_shortcut(platform, &self.config.keybindings)
                        .is_some_and(|theirs| commands::same_shortcut(theirs, keys))
            })
        });
        let mut changes = vec![(spec.id, binding)];
        let notice = match (taken_from, &keys) {
            // Reset: the default stays with the command that took it, which wins.
            (Some(other), Some(keys)) if reset => Some(format!(
                "{} is also {}'s shortcut, which takes it.",
                controls::key_label(keys),
                other.label
            )),
            (Some(other), Some(keys)) => {
                // The other command goes back to its own default, or, when the keys
                // are its default, to none.
                let default = other.shortcut(platform);
                let own = default.filter(|default| !commands::same_shortcut(default, keys));
                changes.push((
                    other.id,
                    (default.is_some() && own.is_none()).then(String::new),
                ));
                Some(match own {
                    Some(own) => format!(
                        "{} was {}'s shortcut; that command is back to {}.",
                        controls::key_label(keys),
                        other.label,
                        controls::key_label(own)
                    ),
                    None => format!(
                        "{} was {}'s shortcut; that command has none now.",
                        controls::key_label(keys),
                        other.label
                    ),
                })
            }
            _ => keys.as_deref().and_then(terminal_key_notice),
        };
        if let Err(error) = self.config.save_keybindings(&changes) {
            self.global_error = Some(error);
            return;
        }
        self.settings.shortcut_notice = notice.map(|notice| (command, notice));
        self.share_keybindings(window, cx);
    }

    /// Gives this window's keybindings to Compi's other windows, which read the
    /// configuration only when they open.
    fn share_keybindings(&self, window: &Window, cx: &mut Context<Self>) {
        let this = window.window_handle().window_id();
        for handle in cx.windows() {
            if handle.window_id() == this {
                continue;
            }
            if let Some(app) = handle.downcast::<CompiApp>() {
                let keybindings = self.config.keybindings.clone();
                let _ = app.update(cx, move |app, _, cx| {
                    app.config.keybindings = keybindings;
                    cx.notify();
                });
            }
        }
    }

    /// Settings → Keyboard: the commands the search leaves, in a card per category,
    /// each with its shortcut as a button that records new keys.
    fn render_commands_page(&self, row: &RowCx, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let SettingsHost::Pane(pane_id) = &row.host else {
            return div().into_any_element();
        };
        let Some(pane) = self.settings_pane(pane_id) else {
            return div().into_any_element();
        };
        let recording = self.recording_shortcut(pane_id);
        let platform = commands::Platform::current();
        let groups = self.shortcut_groups(pane);
        let no_matches = groups.is_empty();
        let groups = groups.into_iter().map(|(category, group)| {
            let lines = group.into_iter().enumerate().map(|(position, index)| {
                let spec = &commands::REGISTRY[index];
                let custom = self.config.keybindings.contains_key(spec.id);
                let shortcut = spec.configured_shortcut(platform, &self.config.keybindings);
                let label = if recording == Some(index) {
                    "Press keys…".to_owned()
                } else {
                    shortcut.map_or_else(|| "Add shortcut".to_owned(), controls::key_label)
                };
                let mut button = controls::text_button(("shortcut", index), label)
                    .shrink()
                    .selected(recording == Some(index))
                    .tab_stop(false);
                if shortcut.is_none() && recording != Some(index) {
                    button = button.ghost().quiet();
                }
                let reset = custom.then(|| {
                    self.settings_control(
                        row,
                        SettingsAction::ResetShortcut(index),
                        controls::text_button(("shortcut-reset", index), "Reset")
                            .ghost()
                            .quiet()
                            .tab_stop(false)
                            .detail(match spec.shortcut(platform) {
                                Some(default) => {
                                    format!("Back to {}", controls::key_label(default))
                                }
                                None => "Back to no shortcut".to_owned(),
                            }),
                        cx,
                    )
                });
                let control = div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(reset)
                    .child(self.settings_control(row, SettingsAction::Shortcut(index), button, cx))
                    .into_any_element();
                let (detail, tint) = match &self.settings.shortcut_notice {
                    Some((noticed, notice)) if *noticed == index => {
                        (notice.clone(), colors.foreground)
                    }
                    _ => (
                        spec.command.description().unwrap_or_default().to_owned(),
                        colors.muted,
                    ),
                };
                div()
                    .min_w_0()
                    .px_4()
                    .when(position > 0, |line| {
                        line.border_t_1().border_color(color(colors.border))
                    })
                    .child(self.settings_row_sized(
                        self.settings_label(spec.label, detail, tint),
                        control,
                        row.compact,
                        LIST_ROW_MIN_HEIGHT,
                        LIST_ROW_PADDING,
                    ))
            });
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .child(settings_group_label(category.label(), &colors))
                .child(settings_card(&colors).children(lines))
        });
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_6()
            .when(pane.section == SettingsSection::Keyboard, |page| {
                page.child(controls::input(Input::new(&pane.search)))
            })
            .when(no_matches, |page| {
                page.child(controls::empty_state("No shortcuts match.", None, cx))
            })
            .children(groups)
            .into_any_element()
    }

    /// `row` drawn for `host`: on its page's heading line when `header`, else as a row,
    /// stacked when `compact`; a page row gets the page's `width`.
    fn draw_settings_row(
        &self,
        host: &SettingsHost,
        row: &Row,
        header: bool,
        compact: bool,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row_cx = RowCx {
            host: host.clone(),
            row: row.id,
            title: row.title,
            compact: compact && !header,
            header,
        };
        match row.draw {
            Draw::Card(render) => render(self, &row_cx, cx),
            Draw::Page(render) => render(self, &row_cx, width, cx),
        }
    }

    /// The top of `section`'s page: its name and what it covers, with its `header` rows
    /// (the scope switch, Open as pane) at the right end, wrapping under them when the
    /// page is narrow.
    fn render_settings_heading(
        &self,
        host: &SettingsHost,
        section: SettingsSection,
        header: &[&'static Row],
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let mark = div()
            .flex_none()
            .size(ui_rems(ITEM_MARK_TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.surface))
            .child(
                controls::glyph(
                    section_icon(section),
                    color(modal_text_color(colors.muted, &colors)),
                )
                .with_size(gpui_component::Size::Medium),
            );
        div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_2()
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(mark)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(ui_rems(2.0))
                            .child(
                                div()
                                    .text_size(ui_rems(UI_TITLE_TEXT_SIZE))
                                    .line_height(ui_rems(24.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(section.label()),
                            )
                            .child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                                    .text_color(color(modal_text_color(colors.muted, &colors)))
                                    .child(section_summary(section)),
                            ),
                    ),
            )
            .when(!header.is_empty(), |heading| {
                heading.child(
                    div()
                        .ml_auto()
                        .min_w_0()
                        .max_w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .children(
                            header
                                .iter()
                                .map(|row| self.draw_settings_row(host, row, true, false, 0.0, cx)),
                        ),
                )
            })
            .into_any_element()
    }

    /// `rows` in cards: consecutive rows of one section and group share a card, with
    /// hairlines between its rows; a page row draws in place of a card, `width` wide.
    /// Search labels each group with its section so results keep their context. With
    /// `rooms`, a folding row's line opens or closes its room and, while searching, a
    /// row that comes to match opens its own.
    #[allow(clippy::too_many_arguments)]
    fn render_settings_cards(
        &self,
        host: &SettingsHost,
        rows: &[&'static Row],
        search: bool,
        compact: bool,
        width: f32,
        rooms: Option<&RowRooms>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = *self.colors();
        let draw = |row: &Row| self.draw_settings_row(host, row, false, compact, width, cx);
        let mut elements = Vec::new();
        let in_card = |row: &Row| matches!(row.draw, Draw::Card(_));
        // A page row splits its group into runs; only the first is labelled.
        let mut previous: Option<(SettingsSection, Option<&'static str>)> = None;
        for run in rows.chunk_by(|a, b| {
            a.section == b.section && a.group == b.group && in_card(a) && in_card(b)
        }) {
            let first = run[0];
            let continued = previous.replace((first.section, first.group))
                == Some((first.section, first.group));
            let label: Option<SharedString> = match (search, first.group) {
                _ if continued || first.id == PROJECTS_ROW => None,
                (true, Some(group)) => Some(format!("{} · {group}", first.section.label()).into()),
                (true, None) => Some(first.section.label().into()),
                (false, group) => group.map(SharedString::from),
            };
            let card = if in_card(first) {
                settings_card(&colors)
                    .children(run.iter().enumerate().map(|(index, row)| {
                        let line = div()
                            .min_w_0()
                            .px_4()
                            .when(index > 0, |line| {
                                line.border_t_1().border_color(color(colors.border))
                            })
                            .child(draw(row));
                        match rooms.and_then(|rooms| rooms.room(row.id, search)) {
                            Some(room) => row_room(room, line.into_any_element()),
                            None => line.into_any_element(),
                        }
                    }))
                    .into_any_element()
            } else {
                draw(first)
            };
            elements.push(match label {
                Some(label) => div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(settings_group_label(label, &colors))
                    .child(card)
                    .into_any_element(),
                None => card,
            });
        }
        elements
    }
    /// A Settings pane: the header line, then the section's page, the search results
    /// or the terminal colors page, and the theme preview's bar at the foot. The page a
    /// section switch left fades out under the new one.
    pub(super) fn render_settings_pane(
        &self,
        pane_id: &PaneId,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(pane) = self.settings.panes.get(pane_id) else {
            return div().into_any_element();
        };
        let colors = *self.colors();
        let live = PageView {
            section: pane.section,
            query: &pane.query,
            leaving: None,
        };
        let page = self.render_settings_page(pane_id, pane, live, width, cx);
        let leaving = pane
            .leaving
            .as_ref()
            .filter(|leaving| leaving.at.elapsed() < motion::panel_out())
            .map(|leaving| {
                let view = PageView {
                    section: leaving.section,
                    query: &leaving.query,
                    leaving: Some(leaving.offset),
                };
                self.render_settings_page(pane_id, pane, view, width, cx)
            });
        let key_pane = pane_id.clone();
        let click_pane = pane_id.clone();
        let root = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&pane.focus)
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.settings_pane_key_down(&key_pane, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // The search field takes focus itself; elsewhere the pane does.
                    if !window.default_prevented()
                        && let Some(pane) = this.settings.panes.get(&click_pane)
                    {
                        window.focus(&pane.focus, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(self.render_settings_header(pane_id, pane, width, cx))
            .child(Self::render_section_switch(pane.switches, page, leaving))
            .children(self.render_theme_bar(pane_id, cx));
        // A page opening fades in and rises over a panel's time; once it has, it shows at
        // once. Either way its contents sit under the same id.
        let id = gpui::ElementId::Name(format!("settings-page-{}", pane_id.as_str()).into());
        if pane.entered.get() {
            return root.id(id).into_any_element();
        }
        let entered = pane.entered.clone();
        motion::reveal(id, true, motion::PANEL, root, move |root, frame| {
            if frame.progress >= 1.0 {
                entered.set(true);
            }
            root.relative()
                .top(ui_rems(SETTINGS_RISE * (1.0 - frame.progress)))
                .opacity(frame.progress)
                .into_any_element()
        })
        .into_any_element()
    }

    /// The page of `view`: the section's page, the search results or the terminal
    /// colors page. The terminal colors page fills the pane, the grid taking the height
    /// left in its own scroll; Appearance leads with the grid, its own scroll a fixed
    /// height, and the others are a column of cards. Each page scrolls as a whole; a
    /// leaving page stays where it was scrolled, and neither scrolls nor opens rooms.
    fn render_settings_page(
        &self,
        pane_id: &PaneId,
        pane: &SettingsPane,
        view: PageView,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let PageView {
            section,
            query,
            leaving,
        } = view;
        let live = leaving.is_none();
        let host = SettingsHost::Pane(pane_id.clone());
        // The breakpoints and widths are the default size's: the pane's width is compared
        // as it would be at that size.
        let scale = self.ui_scale(crate::config::UiTextArea::Interface);
        let logical_width = width / scale;
        let stacked = logical_width < STACKED_PANE_WIDTH;
        let margin = if stacked { 16.0 } else { 24.0 };
        let page_width = (logical_width - 2.0 * margin).clamp(1.0, PAGE_MAX_WIDTH) * scale;
        let searching = section != SettingsSection::Keyboard && !query.trim().is_empty();
        let drawn = self.drawn_pane_rows(pane, section, query);
        let matched = drawn.iter().any(|(_, fold)| *fold != Fold::Folding(false));
        let rooms = RowRooms {
            folds: drawn
                .iter()
                .filter(|(_, fold)| *fold != Fold::Still)
                .map(|(row, fold)| (row.id, *fold))
                .collect(),
            heights: pane.advanced.heights.clone(),
        };
        let rooms = live.then_some(&rooms);
        // A leaving page has no rooms: rows that were closing are simply gone.
        let rows: Vec<&'static Row> = drawn
            .into_iter()
            .filter(|(_, fold)| live || *fold != Fold::Folding(false))
            .map(|(row, _)| row)
            .collect();
        let terminal_page = live && self.theme_list_shown(pane_id);
        let appearance_page = !searching
            && !terminal_page
            && section == SettingsSection::Appearance
            && self.theme_catalog.as_ref().is_some_and(|catalog| {
                &catalog.pane == pane_id && catalog.target == CatalogTarget::Both
            });
        if !searching && section == SettingsSection::Monitor {
            // The live Monitor draws once, in the page showing; a leaving page fades out
            // empty rather than drawing it a second time.
            if live {
                self.render_monitor_pane(pane_id, width, cx)
            } else {
                div().flex_1().into_any_element()
            }
        } else if terminal_page || appearance_page {
            let grid_row = RowCx {
                host: host.clone(),
                row: if terminal_page {
                    THEME_LIST_ROW
                } else {
                    THEME_ROW
                },
                title: "Theme",
                compact: stacked,
                header: false,
            };
            let grid = self.render_theme_section(
                &grid_row,
                &pane.theme_search,
                (
                    &pane.grid.handle,
                    self.settings_scroll_viewport(host.clone(), true, cx),
                ),
                terminal_page,
                cx,
            );
            let page = div().flex_1().min_w_0().flex().flex_col().gap_8();
            let page = if terminal_page {
                // No `min_h_0`: the page is at least the grid's minimum, so a short pane
                // scrolls the page instead of drawing past its bottom.
                page.child(grid)
            } else {
                // Appearance: the heading, the theme grid, then the other groups' cards.
                let (header, rows): (Vec<_>, Vec<_>) = rows
                    .into_iter()
                    .filter(|row| row.id != THEME_ROW)
                    .partition(|row| row.header);
                page.child(
                    div()
                        .flex_none()
                        .child(self.render_settings_heading(&host, section, &header, cx)),
                )
                .child(grid)
                .children(
                    self.render_settings_cards(&host, &rows, false, stacked, page_width, rooms, cx),
                )
            };
            // Appearance's page scrolls on the pane's scroll, so the keyboard brings its
            // cards into view; the terminal colors page keeps the page it came from's.
            div()
                .relative()
                .min_w_0()
                .flex()
                .min_h_0()
                .flex_1()
                .child(
                    div()
                        .id("settings-theme-page")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .when(!terminal_page && live, |scroll| {
                            scroll.track_scroll(&pane.scroll.handle)
                        })
                        .px(ui_rems(margin))
                        .py_6()
                        .child(
                            page.w_full()
                                .max_w(px(page_width))
                                .mx_auto()
                                .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                                .when_some(leaving, |page, offset| page.relative().top(offset.y)),
                        ),
                )
                .when(!terminal_page && live, |page| {
                    page.child(self.settings_scroll_viewport(host.clone(), false, cx))
                        .child(pane.scroll.glide.element(&pane.scroll.handle))
                })
                .into_any_element()
        } else {
            let body = if searching {
                // Results that stopped matching close their rooms above the note.
                let mut body =
                    self.render_settings_cards(&host, &rows, true, stacked, page_width, rooms, cx);
                if !matched {
                    let typed = if live {
                        pane.search.read(cx).value().trim().to_owned()
                    } else {
                        query.trim().to_owned()
                    };
                    body.push(
                        controls::empty_state(format!("No settings match “{typed}”."), None, cx)
                            .into_any_element(),
                    );
                }
                body
            } else {
                let (header, rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row.header);
                let mut body =
                    self.render_settings_cards(&host, &rows, false, stacked, page_width, rooms, cx);
                if section != SettingsSection::Projects {
                    let heading = self.render_settings_heading(&host, section, &header, cx);
                    body.insert(0, heading);
                    if let Some(preview) = self.render_settings_preview(section, stacked) {
                        let index = if section == SettingsSection::Notifications {
                            body.len()
                        } else {
                            1
                        };
                        body.insert(index, preview);
                    }
                }
                body
            };
            div()
                .relative()
                .min_w_0()
                .flex()
                .min_h_0()
                .flex_1()
                .child(
                    div()
                        .id("settings-scroll")
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .when(live, |scroll| scroll.track_scroll(&pane.scroll.handle))
                        .px(ui_rems(margin))
                        .py_6()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(page_width))
                                .mx_auto()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_8()
                                .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                                .when_some(leaving, |page, offset| page.relative().top(offset.y))
                                .children(body),
                        ),
                )
                .when(live, |page| {
                    page.child(self.settings_scroll_viewport(host.clone(), false, cx))
                        .child(pane.scroll.glide.element(&pane.scroll.handle))
                })
                .into_any_element()
        }
    }

    /// A section's `page` after the pane's `switches`th switch: from the first switch
    /// on, it fades in and rises a little over a panel's time under an id of its own,
    /// over the page it replaced (`leaving`), which fades out meanwhile and takes no
    /// pointer. The page first shown is the pane's entrance's to play.
    fn render_section_switch(
        switches: usize,
        page: AnyElement,
        leaving: Option<AnyElement>,
    ) -> AnyElement {
        if switches == 0 {
            return page;
        }
        let id = gpui::ElementId::NamedInteger("settings-section".into(), switches as u64);
        let entering = motion::reveal(id, true, motion::PANEL, page, |page, frame| {
            div()
                .relative()
                .top(ui_rems(SETTINGS_RISE / 2.0 * (1.0 - frame.progress)))
                .opacity(frame.progress)
                .min_w_0()
                .min_h_0()
                .flex_1()
                .flex()
                .child(page)
                .into_any_element()
        });
        let Some(leaving) = leaving else {
            return entering.into_any_element();
        };
        let id = gpui::ElementId::NamedInteger("settings-section-leaving".into(), switches as u64);
        let leaving = motion::reveal(id, false, motion::PANEL, leaving, |page, frame| {
            div()
                .relative()
                .size_full()
                .flex()
                .opacity(frame.progress)
                .when(frame.progress > 0.0, |gone| {
                    // Clicks and hover go to the new page, never to this one under it.
                    gone.child(page)
                        .child(div().id("cover").absolute().inset_0().occlude())
                })
                .into_any_element()
        })
        .leaving();
        div()
            .relative()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .child(div().absolute().inset_0().flex().child(leaving))
            .child(entering)
            .into_any_element()
    }

    /// Opens Quick Appearance on its button. The palette it may be run from is
    /// already closing.
    pub(super) fn open_quick_appearance(&mut self) {
        if self.overlay.is_some() {
            self.dismiss_overlay();
        }
        self.settings_scope = SettingsScope::Global;
        self.settings.focus = None;
        self.settings
            .quick
            .handle
            .set_offset(point(px(0.0), px(0.0)));
        self.popup = Some(Popup::QuickAppearance);
    }

    /// Quick Appearance: its title with the scope switch, the theme (the mode switch
    /// and the theme in effect with Change), the Window rows, then how to flip light and
    /// dark and a way on to all settings; a `full_width` trigger fills its slot. It holds
    /// the keyboard while open; see `quick_appearance_key`.
    pub(super) fn render_quick_appearance(
        &self,
        id: &'static str,
        trigger: AnyElement,
        anchor: Anchor,
        full_width: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.popup == Some(Popup::QuickAppearance);
        let mut popover = controls::popover(id, trigger, open)
            .anchor(anchor)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                if *open {
                    this.open_quick_appearance();
                } else {
                    this.set_popup(Popup::QuickAppearance, false);
                }
                cx.notify();
            }))
            .on_key(cx.listener(|this, key: &Keystroke, window, cx| {
                this.quick_appearance_key(key, window, cx);
            }));
        if full_width {
            popover = popover.full_width();
        }
        if !open {
            return popover.into_any_element();
        }
        let interface = crate::config::UiTextArea::Interface;
        let (viewport_width, viewport_height) = overlay_viewport_size(window);
        let scale = self.ui_scale(interface);
        let room = (viewport_width - 32.0 * scale).max(1.0);
        let compact = room < QUICK_APPEARANCE_WIDTH * scale;
        let host = SettingsHost::Quick;
        let all = RowCx {
            host: host.clone(),
            row: "all-settings",
            title: "All settings…",
            compact: false,
            header: false,
        };
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let rows = self.quick_rows().map(|row| {
            if row.header {
                return div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pb_2()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Quick appearance"),
                    )
                    .child(self.draw_settings_row(&host, row, true, false, 0.0, cx))
                    .into_any_element();
            }
            if row.id == THEME_ROW {
                let theme = RowCx {
                    host: host.clone(),
                    row: row.id,
                    title: row.title,
                    compact,
                    header: false,
                };
                return div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pb_3()
                    .mb_1()
                    .border_b_1()
                    .border_color(color(colors.border))
                    .child(
                        div()
                            .min_w_0()
                            .min_h(ui_rems(QUICK_ROW_HEIGHT))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child("Theme")
                            .child(self.render_appearance_mode(&theme, !compact, cx)),
                    )
                    .child(self.render_current_theme(&theme, cx))
                    .into_any_element();
            }
            self.draw_settings_row(&host, row, false, compact, QUICK_APPEARANCE_WIDTH, cx)
        });
        let flip = self
            .configured_shortcut(Command::ToggleThemeAppearance)
            .map(|key| format!("Light / dark  {}", controls::key_label(key)));
        let content = div()
            .w(ui_rems(QUICK_APPEARANCE_WIDTH))
            .max_w(px(room))
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .child(
                        div()
                            .id("quick-appearance-scroll")
                            .max_h(px((viewport_height - 100.0 * scale).max(1.0)))
                            .overflow_y_scroll()
                            .track_scroll(&self.settings.quick.handle)
                            .children(rows),
                    )
                    .child(self.settings_scroll_viewport(host, false, cx))
                    .child(
                        self.settings
                            .quick
                            .glide
                            .element(&self.settings.quick.handle),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .pt_2()
                    .border_t_1()
                    .border_color(color(colors.border))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.settings_control(
                            &all,
                            SettingsAction::OpenSettings,
                            controls::text_button("open-full-settings", all.title)
                                .icon(IconName::Settings)
                                .header()
                                .ghost(),
                            cx,
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .text_color(muted)
                            .children(flip),
                    ),
            );
        popover
            .content(self.scaled(interface, content))
            .into_any_element()
    }
}

/// A card of settings: one rounded, bordered surface per topic.
pub(super) fn settings_card(colors: &ThemeColors) -> Div {
    div()
        .min_w_0()
        .w_full()
        .flex()
        .flex_col()
        .rounded(ui_rems(RADIUS_CARD))
        .border_1()
        .border_color(color(colors.border))
        .bg(color(colors.surface))
}

/// What Approvals calls `approval`.
pub(super) fn chat_approval_label(approval: ChatApproval) -> &'static str {
    match approval {
        ChatApproval::Harness => "Same as the agent",
        ChatApproval::AlwaysAsk => "Always ask",
        ChatApproval::Write => "Allow edits",
        ChatApproval::Yolo => "Allow everything",
    }
}

/// What `approval` lets the agent do, as Approvals and a chat's picker describe it.
pub(super) fn chat_approval_detail(approval: ChatApproval) -> &'static str {
    match approval {
        ChatApproval::Harness => "The agent's own approval setting",
        ChatApproval::AlwaysAsk => "Ask before anything but reading",
        ChatApproval::Write => "Read and edit; ask before commands",
        ChatApproval::Yolo => "Run every tool without asking",
    }
}

/// The section bar icon of `section`.
fn section_icon(section: SettingsSection) -> IconName {
    match section {
        SettingsSection::General => IconName::Settings,
        SettingsSection::Terminal => IconName::SquareTerminal,
        SettingsSection::Chat => IconName::MessageSquare,
        SettingsSection::Agents => IconName::Bot,
        SettingsSection::Projects => IconName::FolderCog,
        SettingsSection::Appearance => IconName::Palette,
        SettingsSection::Keyboard => IconName::Keyboard,
        SettingsSection::Notifications => IconName::Bell,
        SettingsSection::Monitor => IconName::Gauge,
        SettingsSection::Updates => IconName::CircleArrowDown,
        SettingsSection::Advanced => IconName::SlidersHorizontal,
    }
}

/// Whether a divider leads `section` in the section strip, which runs General |
/// Terminal, Chat, Agents, Projects | Appearance | Keyboard, Notifications | Monitor,
/// Updates, Advanced.
fn opens_strip_group(section: SettingsSection) -> bool {
    matches!(
        section,
        SettingsSection::Terminal
            | SettingsSection::Appearance
            | SettingsSection::Keyboard
            | SettingsSection::Monitor
    )
}

/// A group's label above its card: small and quiet, so a page reads as its cards.
pub(super) fn settings_group_label(label: impl Into<SharedString>, colors: &ThemeColors) -> Div {
    div()
        .min_w_0()
        .px(ui_rems(2.0))
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .line_height(ui_rems(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(modal_text_color(colors.muted, colors)))
        .child(label.into())
}

/// Seconds since the Unix epoch, for the update views' "Checked 5 min ago".
pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn open_update_log() -> Result<(), String> {
    let path = crate::updates::update_log_path()
        .filter(|path| path.is_file())
        .ok_or("No update log yet.")?;
    #[cfg(windows)]
    let result = std::process::Command::new("notepad.exe").arg(&path).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-e")
        .arg(&path)
        .spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

/// Gives every window a launch setting this one saved, since each launches from its own
/// copy of the configuration.
fn share_launch_change(
    cx: &mut Context<CompiApp>,
    change: impl Fn(&mut compi_protocol::LaunchContext) + 'static,
) {
    cx.defer(move |cx| {
        for handle in cx.windows() {
            if let Some(typed) = handle.downcast::<CompiApp>() {
                let _ = typed.update(cx, |app, _, cx| {
                    if let Ok(launch) = &mut app.config.launch {
                        change(launch);
                    }
                    cx.notify();
                });
            }
        }
    });
}

/// Gives every window a setting this one saved, since each keeps its own copy of the
/// configuration.
pub(super) fn share_config_change(
    cx: &mut Context<CompiApp>,
    change: impl Fn(&mut crate::config::LoadedConfig) + 'static,
) {
    cx.defer(move |cx| {
        for handle in cx.windows() {
            if let Some(typed) = handle.downcast::<CompiApp>() {
                let _ = typed.update(cx, |app, _, cx| {
                    change(&mut app.config);
                    cx.notify();
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(query: &str) -> Vec<&'static str> {
        AdvancedGroups::default()
            .rows(SettingsSection::Appearance, query)
            .map(|row| row.id)
            .collect()
    }

    #[test]
    fn advanced_groups_reveal_only_their_own_controls_in_traversal_order() {
        let mut groups = AdvancedGroups::default();
        let order = |groups: &AdvancedGroups| {
            focus_order(
                false,
                groups
                    .rows(SettingsSection::Advanced, "")
                    .filter_map(|row| {
                        let action = match row.id {
                            "advanced-recovery" | "advanced-performance" => {
                                SettingsAction::ToggleAdvanced
                            }
                            "restart-daemon" => SettingsAction::RestartDaemon,
                            "show-fps" => SettingsAction::ToggleFps,
                            REBUILD_ROW => SettingsAction::RebuildRenderer,
                            DIAGNOSTICS_ROW => SettingsAction::CopyPerformance,
                            "configuration" => SettingsAction::OpenConfiguration,
                            _ => return None,
                        };
                        Some((row.id, vec![action]))
                    }),
            )
        };
        let trigger = Stop::Control {
            row: "advanced-performance",
            action: SettingsAction::ToggleAdvanced,
        };
        let next_group = Stop::Control {
            row: "configuration",
            action: SettingsAction::OpenConfiguration,
        };
        let hidden = Stop::Control {
            row: REBUILD_ROW,
            action: SettingsAction::RebuildRenderer,
        };
        let closed = order(&groups);
        assert_eq!(step(&closed, Some(trigger), true), Some(next_group));
        assert_eq!(step(&closed, Some(next_group), false), Some(trigger));
        groups.toggle("advanced-performance");
        let expanded = order(&groups);
        assert_eq!(step(&expanded, Some(trigger), true), Some(hidden));
        assert_eq!(step(&expanded, Some(hidden), false), Some(trigger));
        assert!(!expanded.iter().any(|stop| matches!(
            stop,
            Stop::Control {
                row: "restart-daemon",
                ..
            }
        )));
        assert_eq!(order(&AdvancedGroups::default()), closed);
        groups.toggle("advanced-performance");
        assert_eq!(order(&groups), closed);
    }

    #[test]
    fn search_reaches_folded_rows_without_changing_which_groups_are_open() {
        let mut groups = AdvancedGroups::default();
        groups.toggle("advanced-tab-details");
        let rows = |query: &str| {
            groups
                .rows(SettingsSection::Appearance, query)
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        let before = rows("");
        assert!(before.contains(&"metadata-dimensions"));
        assert!(!before.contains(&"custom-typography"));
        let matched = rows("fallback fonts");
        assert!(matched.contains(&"custom-typography"));
        assert!(!matched.contains(&"advanced-fonts"));
        assert_eq!(rows("   "), before);
    }

    #[test]
    fn settings_visit_stays_with_its_live_chat_not_the_pane_slot() {
        let mut chat = crate::chat::new_chat(
            ChatHarness::Omp,
            compi_protocol::ContentEnvironment::Host,
            "/work".into(),
            None,
        );
        let id = chat.id.clone();
        for session in [None, Some("thread".into())] {
            chat.session = session;
            let content = PaneContent::Chat(chat.clone());
            assert!(settings_owner_matches(Some(&id), Some(&content)));
            assert!(!settings_owner_matches(
                Some("another-chat"),
                Some(&content)
            ));
            assert!(!settings_owner_matches(None, Some(&content)));
        }
        let standalone = PaneContent::Settings(SettingsContent::default());
        assert!(!settings_owner_matches(Some(&id), Some(&standalone)));
        assert!(settings_owner_matches(None, Some(&standalone)));
        assert!(!settings_owner_matches(Some(&id), None));
    }

    #[test]
    fn row_ids_are_unique_and_rows_are_in_section_order() {
        let mut seen = std::collections::HashSet::new();
        assert!(ROWS.iter().all(|row| seen.insert(row.id)));
        assert!(ROWS.windows(2).all(|pair| {
            let order = |section| SettingsSection::ALL.iter().position(|s| *s == section);
            order(pair[0].section) <= order(pair[1].section)
        }));
        assert!(!seen.contains("all-settings"));
        // Every section has rows to show.
        assert!(
            SettingsSection::ALL
                .iter()
                .all(|section| ROWS.iter().any(|row| row.section == *section))
        );
    }

    #[test]
    fn without_a_query_a_section_shows_its_own_rows() {
        assert_eq!(
            ids(""),
            [
                "scope",
                THEME_ROW,
                "transparency",
                "opacity",
                "blur",
                "window-overrides",
                "ui-font",
                "interface-text-size",
                "sidebar-text-size",
                "terminal-font",
                "font-size",
                "file-text-size",
                "chat-text-size",
                "advanced-fonts",
                "density",
                "sidebar-width",
                "sidebar-project-groups",
                "window-layout",
                "metadata-directory",
                "metadata-process",
                "metadata-git",
                "advanced-tab-details",
                "focus-indicator",
                "spinner",
                "motion"
            ]
        );
        assert_eq!(ids("   "), ids(""));
        // Quick Appearance shows the scope, Window and Theme rows of the page.
        let shown: Vec<_> = rows_for(SettingsSection::Appearance, "")
            .filter(|row| quick(row))
            .map(|row| row.id)
            .collect();
        assert_eq!(
            shown,
            [
                "scope",
                THEME_ROW,
                "transparency",
                "opacity",
                "blur",
                "window-overrides"
            ]
        );
        let keyboard: Vec<_> = rows_for(SettingsSection::Keyboard, "")
            .map(|row| row.id)
            .collect();
        assert_eq!(keyboard, [COMMANDS_ROW]);
    }

    #[test]
    fn the_section_strip_runs_in_groups() {
        let strip: Vec<_> = SettingsSection::ALL
            .into_iter()
            .flat_map(|section| {
                opens_strip_group(section)
                    .then_some("|")
                    .into_iter()
                    .chain([section.label()])
            })
            .collect();
        assert_eq!(
            strip.join(" "),
            "General | Terminal Chat Agents Projects | Appearance | Keyboard Notifications \
             | Monitor Updates Advanced"
        );
    }

    #[test]
    fn search_matches_titles_descriptions_and_keywords_across_sections() {
        // Titles, in any section, ignoring case; command names find the command list.
        assert_eq!(
            ids("font"),
            [
                "ui-font",
                "interface-text-size",
                "sidebar-text-size",
                "terminal-font",
                "font-size",
                "file-text-size",
                "chat-text-size",
                "custom-typography",
                COMMANDS_ROW
            ]
        );
        assert_eq!(ids("FONT"), ids("font"));
        // The settings themselves, whether or not a command matches too.
        let settings = |query: &str| -> Vec<&'static str> {
            ids(query)
                .into_iter()
                .filter(|id| *id != COMMANDS_ROW)
                .collect()
        };
        // Keywords: the prompt group is one row however many controls it holds.
        assert_eq!(settings("starship"), [PROMPT_ROW]);
        assert_eq!(settings("opacity"), ["transparency", "opacity"]);
        // Descriptions.
        assert_eq!(settings("foreground process"), ["metadata-process"]);
        // Search also reaches the live Monitor section by resource name.
        assert_eq!(settings("rebuild"), [REBUILD_ROW]);
        assert_eq!(settings("fps"), ["show-fps", DIAGNOSTICS_ROW]);
        assert_eq!(settings("frozen"), ["restart-compi"]);
        assert!(ids("network").contains(&"monitor-readings"));
        // A font can be found by the name shown in its picker, even after it moves.
        for font in TerminalFontPreset::ALL.iter() {
            assert!(settings(font.label()).contains(&"terminal-font"));
        }
        for font in UiFontPreset::ALL.iter() {
            assert!(settings(font.label()).contains(&"ui-font"));
        }
        // Every agent's program and name find Default agent and the Agents page.
        for agent in ChatHarness::ALL {
            for word in [agent.program(), agent.name()] {
                assert!(settings(word).contains(&"chat-agent"), "{word}");
                assert!(settings(word).contains(&AGENTS_ROW), "{word}");
            }
        }
        // Approvals and the status line's sub-agents are found on the Agents page.
        let section = |id: &str| ROWS.iter().find(|row| row.id == id).map(|row| row.section);
        assert!(settings("approval").contains(&"chat-approval"));
        assert_eq!(settings("sub-agents"), ["chat-agents-bar"]);
        for id in [AGENTS_ROW, "chat-approval", "chat-agents-bar"] {
            assert_eq!(section(id), Some(SettingsSection::Agents), "{id}");
        }
        // A group name finds its rows; so does the group's old name.
        let tab_details = [
            "metadata-directory",
            "metadata-process",
            "metadata-git",
            "metadata-dimensions",
        ];
        assert_eq!(settings("tab details"), tab_details);
        assert_eq!(settings("tab metadata"), tab_details);
        // Every term must match.
        assert!(ids("font zebra").is_empty());
        assert!(ids("zebra").is_empty());
        // Results keep section order, so each falls under its section's heading.
        let sections: Vec<_> = rows_for(SettingsSection::Appearance, "reset")
            .map(|row| row.section)
            .collect();
        assert!(sections.windows(2).all(|pair| {
            let order = |section| SettingsSection::ALL.iter().position(|s| *s == section);
            order(pair[0]) <= order(pair[1])
        }));
        assert!(contains_folded("Größe", "größe"));
        assert!(!contains_folded("ab", "abc"));
    }

    #[test]
    fn keyboard_search_matches_current_keys_not_removed_shortcuts() {
        let platform = commands::Platform::Windows;
        let bindings = HashMap::from([
            ("sidebar_card_1".to_owned(), "ctrl-alt-1".to_owned()),
            ("switch_tab".to_owned(), "ctrl-alt-f8".to_owned()),
        ]);
        let names = |query: &str| -> Vec<&str> {
            matching_shortcuts(query, platform, &bindings)
                .map(|(_, spec)| spec.id)
                .collect()
        };
        assert_eq!(names("font size"), ["zoom_in", "zoom_out", "zoom_reset"]);
        assert_eq!(names("Ctrl+Alt+F8"), ["switch_tab"]);
        assert_eq!(names("ctrl-alt-f8"), ["switch_tab"]);
        assert!(names("ctrl-alt-1").is_empty());
        assert!(names("restart daemon").is_empty());
        assert!(ids("keybindings").contains(&COMMANDS_ROW));
        assert!(!ids("zebra").contains(&COMMANDS_ROW));
        let groups = command_groups("", platform, &bindings);
        let mut seen: Vec<_> = groups
            .iter()
            .flat_map(|(_, group)| group.iter().copied())
            .collect();
        seen.sort_unstable();
        assert_eq!(
            seen,
            matching_shortcuts("", platform, &bindings)
                .map(|(index, _)| index)
                .collect::<Vec<_>>(),
        );
        let order: Vec<_> = groups.iter().map(|(category, _)| *category).collect();
        assert!(order.windows(2).all(|pair| {
            let at = |category| {
                commands::CommandCategory::ALL
                    .iter()
                    .position(|c| *c == category)
            };
            at(pair[0]) < at(pair[1])
        }));
    }

    #[test]
    fn keyboard_order_is_search_sections_then_each_rows_controls() {
        let toggle = SettingsAction::ToggleConfirmClose;
        let zoom = [
            SettingsAction::FontSize(Command::ZoomOut),
            SettingsAction::FontSize(Command::ZoomReset),
            SettingsAction::FontSize(Command::ZoomIn),
        ];
        let order = focus_order(
            true,
            [
                ("confirm-close", vec![toggle]),
                ("zoom", zoom.to_vec()),
                ("empty", Vec::new()),
            ],
        );
        assert_eq!(order[0], Stop::Search);
        assert_eq!(
            order[1..=SettingsSection::ALL.len()],
            SettingsSection::ALL.map(Stop::Section)
        );
        let controls = &order[1 + SettingsSection::ALL.len()..];
        assert_eq!(
            controls,
            [
                Stop::Control {
                    row: "confirm-close",
                    action: toggle
                },
                Stop::Control {
                    row: "zoom",
                    action: zoom[0]
                },
                Stop::Control {
                    row: "zoom",
                    action: zoom[1]
                },
                Stop::Control {
                    row: "zoom",
                    action: zoom[2]
                },
            ]
        );
        // Tab and Shift+Tab wrap; a stop no longer shown starts over.
        let last = *order.last().unwrap();
        assert_eq!(step(&order, Some(last), true), Some(Stop::Search));
        assert_eq!(step(&order, Some(Stop::Search), false), Some(last));
        assert_eq!(step(&order, Some(order[3]), true), Some(order[4]));
        let gone = Stop::Control {
            row: "gone",
            action: toggle,
        };
        assert_eq!(step(&order, Some(gone), true), Some(Stop::Search));
        assert_eq!(step(&order, None, false), Some(last));
        assert_eq!(step(&[], None, true), None);
        // Quick Appearance has no search field or section list.
        assert_eq!(
            focus_order(false, [("confirm-close", vec![toggle])]),
            [Stop::Control {
                row: "confirm-close",
                action: toggle
            }]
        );
    }

    #[test]
    fn the_theme_list_reaches_every_control_once_and_header_rows_lead_their_section() {
        let order = focus_order(true, [(THEME_LIST_ROW, theme_list_stops())]);
        let controls = &order[1 + SettingsSection::ALL.len()..];
        assert_eq!(controls.len(), theme_list_stops().len());
        assert!(
            controls
                .iter()
                .enumerate()
                .all(|(index, stop)| !controls[..index].contains(stop))
        );
        // Back first, the rows after the search field and the filter, the star last.
        assert_eq!(
            controls.first(),
            Some(&Stop::Control {
                row: THEME_LIST_ROW,
                action: SettingsAction::ThemeBack
            })
        );
        assert_eq!(
            controls.last(),
            Some(&Stop::Control {
                row: THEME_LIST_ROW,
                action: SettingsAction::ThemeFavorite
            })
        );
        // The scope switch sits on the page's heading line, so it comes first in its
        // sections, ahead of their first group: Theme, and Recovery in Advanced.
        for (section, group) in [
            (SettingsSection::Appearance, "Theme"),
            (SettingsSection::Advanced, RECOVERY_GROUP),
        ] {
            let mut rows = rows_for(section, "");
            assert!(rows.next().unwrap().header);
            assert_eq!(rows.next().unwrap().group, Some(group));
        }
        assert_eq!(ROWS.iter().filter(|row| row.header).count(), 2);
    }

    #[test]
    fn rows_sit_under_group_labels_in_a_fixed_order() {
        // Specialized pages supply their own labels; every other row has a group.
        let ungrouped: Vec<_> = ROWS
            .iter()
            .filter(|row| !row.header && row.group.is_none())
            .map(|row| row.id)
            .collect();
        assert_eq!(
            ungrouped,
            [
                PROJECTS_ROW,
                COMMANDS_ROW,
                "monitor-readings",
                "update-notes"
            ]
        );
        // Each section's labels top to bottom; a page row stands for its own.
        let groups = |section| {
            let mut groups: Vec<&str> = Vec::new();
            for row in rows_for(section, "").filter(|row| !row.header) {
                let group = row.group.unwrap_or(row.title);
                if groups.last() != Some(&group) {
                    groups.push(group);
                }
            }
            groups
        };
        assert_eq!(
            groups(SettingsSection::Appearance),
            [
                "Theme",
                "Window",
                "Fonts",
                "Layout",
                "Tab details",
                "Focus and motion"
            ]
        );
        assert_eq!(
            groups(SettingsSection::Notifications),
            ["Events", "Delivery", "Program status"]
        );
        assert_eq!(groups(SettingsSection::General), ["New work", "Window"]);
        assert_eq!(groups(SettingsSection::Chat), ["Messages", "Threads"]);
        assert_eq!(
            groups(SettingsSection::Terminal),
            ["Prompt", "Shell", "Dev servers"]
        );
        assert_eq!(
            groups(SettingsSection::Agents),
            ["Programs", "Agent behavior"]
        );
        assert_eq!(groups(SettingsSection::Projects), ["Projects"]);
        assert_eq!(groups(SettingsSection::Keyboard), ["Commands"]);
        assert_eq!(groups(SettingsSection::Monitor), ["Monitor"]);
        assert_eq!(
            groups(SettingsSection::Updates),
            ["Version", "What's new", "Automatic", "Advanced"]
        );
        assert_eq!(
            groups(SettingsSection::Advanced),
            [
                RECOVERY_GROUP,
                PERFORMANCE_GROUP,
                CONFIGURATION_GROUP,
                "Colors"
            ]
        );
        // Every page says what it covers, and every row what it does, without
        // repeating its group's label.
        assert!(
            SettingsSection::ALL
                .iter()
                .all(|section| !section_summary(*section).is_empty())
        );
        for row in ROWS {
            assert!(!row.description.is_empty(), "{}", row.id);
            assert_ne!(row.group, Some(row.title), "{}", row.id);
        }
    }

    #[test]
    fn an_agent_card_names_each_side_it_is_installed_on_with_its_version() {
        let install = |linux: Option<&str>, windows: Option<&str>| AgentInstall {
            harness: ChatHarness::Omp,
            linux: linux.map(|version| AgentProgram {
                version: (!version.is_empty()).then(|| version.to_owned()),
            }),
            windows: windows.map(|version| AgentProgram {
                version: (!version.is_empty()).then(|| version.to_owned()),
            }),
            latest: None,
        };
        #[cfg(windows)]
        {
            assert_eq!(
                agent_places(
                    Some("Ubuntu"),
                    Some(&install(Some("19.0.0"), Some("19.0.1")))
                ),
                ["Ubuntu 19.0.0", "Windows 19.0.1"]
            );
            // A program that reports no version is named alone.
            assert_eq!(
                agent_places(Some("Ubuntu"), Some(&install(None, Some("")))),
                ["Windows"]
            );
            assert_eq!(
                agent_places(Some("Debian"), Some(&install(Some(""), None))),
                ["Debian"]
            );
        }
        // Off Windows the host's own program is the only one: its version alone.
        #[cfg(not(windows))]
        assert_eq!(
            agent_places(None, Some(&install(Some("19.0.0"), None))),
            ["19.0.0"]
        );
        assert!(agent_places(Some("Ubuntu"), Some(&install(None, None))).is_empty());
        assert!(agent_places(Some("Ubuntu"), None).is_empty());
    }

    #[test]
    fn search_results_that_stop_matching_close_until_they_match_again() {
        let section = SettingsSection::Appearance;
        let (wide, narrow) = ("theme", "theme zzqqxxzz");
        let dropped: Vec<_> = rows_for(section, wide)
            .filter(|row| !row_listed(row, section, narrow))
            .map(|row| row.id)
            .collect();
        assert!(!dropped.is_empty());
        let ids = |unmatched: &Vec<(&'static str, Instant)>| {
            unmatched.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        };
        let start = Instant::now();
        let mut unmatched = Vec::new();
        note_unmatched(&mut unmatched, section, (wide, narrow), start, false);
        assert_eq!(ids(&unmatched), dropped);
        // Narrowed further, a row already closing keeps its start.
        let later = start + Duration::from_millis(10);
        note_unmatched(
            &mut unmatched,
            section,
            (narrow, "theme zzqqxxzzz"),
            later,
            false,
        );
        assert_eq!(ids(&unmatched), dropped);
        assert!(unmatched.iter().all(|(_, at)| *at == start));
        // Matching again, they stop closing.
        note_unmatched(&mut unmatched, section, (narrow, wide), later, false);
        assert!(unmatched.is_empty());
        // Snapped, or leaving search for a page, nothing closes.
        note_unmatched(&mut unmatched, section, (wide, narrow), start, true);
        note_unmatched(&mut unmatched, section, (wide, ""), start, false);
        assert!(unmatched.is_empty());
        // Once closed they are dropped.
        note_unmatched(&mut unmatched, section, (wide, narrow), start, false);
        let closed = start + motion::layout() * 2;
        note_unmatched(&mut unmatched, section, (narrow, narrow), closed, false);
        assert!(unmatched.is_empty());
    }
}
