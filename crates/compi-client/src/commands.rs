//! One source of command metadata, enablement, and terminal-safe shortcut routing.
use compi_protocol::SurfaceStatus;
use compi_protocol::chat::ChatHarness;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandCategory {
    Tabs,
    Panes,
    Files,
    Workspaces,
    Terminal,
    Window,
    Appearance,
    System,
}

impl CommandCategory {
    pub const ALL: [Self; 8] = [
        Self::Tabs,
        Self::Panes,
        Self::Files,
        Self::Workspaces,
        Self::Terminal,
        Self::Window,
        Self::Appearance,
        Self::System,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tabs => "Tabs",
            Self::Panes => "Panes",
            Self::Files => "Files",
            Self::Workspaces => "Workspaces",
            Self::Terminal => "Terminal",
            Self::Window => "Window",
            Self::Appearance => "Appearance",
            Self::System => "System",
        }
    }
}

/// Where the palette offers a command. This does not affect shortcut editing or CLI access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteRole {
    /// A row of its own.
    Top,
    /// Only useful as a key (a direction, a numbered card, copy and paste): never listed.
    ShortcutOnly,
    /// Listed under its family's › row, and found by a search.
    Member(CommandFamily),
}

/// Commands the palette lists behind one › row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandFamily {
    Arrange,
    NewChatWith,
    Appearance,
    TabGroup,
    Git,
}

impl CommandFamily {
    pub const ALL: [Self; 5] = [
        Self::Arrange,
        Self::NewChatWith,
        Self::Appearance,
        Self::TabGroup,
        Self::Git,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Arrange => "Arrange",
            Self::NewChatWith => "New chat with",
            Self::Appearance => "Light or dark",
            Self::TabGroup => "Tab group",
            Self::Git => "Git",
        }
    }

    /// The category whose list the family's row closes.
    pub const fn category(self) -> CommandCategory {
        match self {
            Self::Arrange | Self::NewChatWith => CommandCategory::Panes,
            Self::Appearance => CommandCategory::Appearance,
            Self::TabGroup => CommandCategory::Tabs,
            Self::Git => CommandCategory::Files,
        }
    }

    /// Every query word occurs in the family's name or the words for what it holds.
    pub fn matches_query(self, query: &str) -> bool {
        let words = match self {
            Self::Arrange => "layout columns rows grid arrangement",
            Self::NewChatWith => "agent ai chat",
            Self::Appearance => "appearance theme mode system",
            Self::TabGroup => "group tabs",
            Self::Git => "branch fetch pull push",
        };
        query.split_whitespace().all(|word| {
            contains_ignore_case(self.label(), word) || contains_ignore_case(words, word)
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    pub command: Command,
    pub id: &'static str,
    pub label: &'static str,
    pub mac_shortcut: Option<&'static str>,
    pub windows_shortcut: Option<&'static str>,
}

macro_rules! registry {
    ($( $command:ident, $id:literal, $label:literal, $mac:expr, $windows:expr; )*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Command {
            $( $command, )*
            /// New chat with this agent; its commands come from `ChatHarness::ALL`, after
            /// New chat.
            OpenChatWith(ChatHarness),
        }
        /// Every command, in the stable order shortcut collisions resolve in.
        pub static REGISTRY: LazyLock<Vec<CommandSpec>> = LazyLock::new(|| {
            let mut specs = vec![
                $(CommandSpec { command: Command::$command, id: $id, label: $label, mac_shortcut: $mac, windows_shortcut: $windows },)*
            ];
            let after_open_chat = specs
                .iter()
                .position(|spec| spec.command == Command::OpenChat)
                .expect("New chat is a command")
                + 1;
            specs.splice(
                after_open_chat..after_open_chat,
                ChatHarness::ALL.map(open_chat_with_spec),
            );
            specs
        });
    };
}

/// New chat with `agent`: `open_chat_<program>`, so keybindings name the agent's command.
fn open_chat_with_spec(agent: ChatHarness) -> CommandSpec {
    CommandSpec {
        command: Command::OpenChatWith(agent),
        id: String::leak(format!("open_chat_{}", agent.program())),
        label: String::leak(format!("New chat with {}", agent.name())),
        mac_shortcut: None,
        windows_shortcut: None,
    }
}

/// Search words naming every agent, for the commands about chats: each one's program,
/// name and `AgentEntry::keywords`.
struct ChatWords {
    open_chat: &'static str,
    threads: &'static str,
    send_selection: &'static str,
    /// New chat with …'s, in `ChatHarness::ALL` order.
    open_chat_with: Vec<&'static str>,
}

static CHAT_WORDS: LazyLock<ChatWords> = LazyLock::new(|| {
    let agent_words = |agent: ChatHarness| {
        let entry = agent.entry();
        format!(
            "{} {} {}",
            entry.program,
            entry.name.to_lowercase(),
            entry.keywords
        )
    };
    let every_agent = ChatHarness::ALL.map(agent_words).join(" ");
    let words = |base: &str| -> &'static str { String::leak(format!("{base} {every_agent}")) };
    ChatWords {
        open_chat: words("new agent ai assistant chat prompt llm"),
        threads: words("chat history sessions conversations agent ai reopen resume delete"),
        send_selection: words("agent ai chat quote output prompt"),
        open_chat_with: ChatHarness::ALL
            .into_iter()
            .map(|agent| -> &'static str {
                String::leak(format!(
                    "new agent ai assistant chat with thread {}",
                    agent_words(agent)
                ))
            })
            .collect(),
    }
});

registry! {
    OpenPalette, "open_palette", "Open command palette", Some("cmd-shift-p"), Some("ctrl-shift-p");
    CreateWorkspace, "create_workspace", "New workspace", Some("cmd-alt-n"), Some("ctrl-shift-alt-n");
    SwitchWorkspace, "switch_workspace", "Switch workspace", None, None;
    RenameWorkspace, "rename_workspace", "Rename workspace", None, None;
    RemoveWorkspace, "remove_workspace", "Remove workspace", None, None;
    NewTab, "new_tab", "New tab", Some("cmd-t"), Some("ctrl-t");
    NewTerminalTab, "new_terminal_tab", "New terminal tab", None, None;
    NewThreadTab, "new_thread_tab", "New thread tab", None, None;
    SwitchTab, "switch_tab", "Switch terminal tab", None, None;
    PreviousTab, "previous_tab", "Previous terminal tab", Some("cmd-shift-left"), Some("ctrl-shift-tab");
    NextTab, "next_tab", "Next terminal tab", Some("cmd-shift-right"), Some("ctrl-tab");
    RenameTab, "rename_tab", "Rename terminal tab", None, None;
    MoveTabLeft, "move_tab_left", "Move terminal tab left", Some("cmd-alt-shift-left"), Some("ctrl-shift-alt-left");
    MoveTabRight, "move_tab_right", "Move terminal tab right", Some("cmd-alt-shift-right"), Some("ctrl-shift-alt-right");
    RemoveTab, "remove_tab", "Close terminal tab", None, None;
    DetachTab, "detach_tab", "Hide terminal tab", Some("cmd-w"), Some("ctrl-w");
    RestoreHiddenTab, "restore_hidden_tab", "Restore hidden terminal tab", Some("cmd-shift-t"), Some("ctrl-shift-t");
    SidebarCard1, "sidebar_card_1", "Go to sidebar card 1", Some("cmd-1"), Some("ctrl-1");
    SidebarCard2, "sidebar_card_2", "Go to sidebar card 2", Some("cmd-2"), Some("ctrl-2");
    SidebarCard3, "sidebar_card_3", "Go to sidebar card 3", Some("cmd-3"), Some("ctrl-3");
    SidebarCard4, "sidebar_card_4", "Go to sidebar card 4", Some("cmd-4"), Some("ctrl-4");
    SidebarCard5, "sidebar_card_5", "Go to sidebar card 5", Some("cmd-5"), Some("ctrl-5");
    SidebarCard6, "sidebar_card_6", "Go to sidebar card 6", Some("cmd-6"), Some("ctrl-6");
    SidebarCard7, "sidebar_card_7", "Go to sidebar card 7", Some("cmd-7"), Some("ctrl-7");
    SidebarCard8, "sidebar_card_8", "Go to sidebar card 8", Some("cmd-8"), Some("ctrl-8");
    SidebarCard9, "sidebar_card_9", "Go to sidebar card 9", Some("cmd-9"), Some("ctrl-9");
    GroupTab, "group_tab", "Add tab to group…", Some("cmd-shift-g"), Some("ctrl-shift-g");
    RemoveTabFromGroup, "remove_tab_from_group", "Remove tab from group", None, None;
    RenameTabGroup, "rename_tab_group", "Rename tab group…", None, None;
    ToggleTabGroupFold, "toggle_tab_group_fold", "Fold tab group", None, None;
    UngroupTabGroup, "ungroup_tab_group", "Ungroup tabs", None, None;
    CloseTabGroup, "close_tab_group", "Close tab group…", None, None;
    MoveTabGroupToNewWindow, "move_tab_group_to_new_window", "Move tab group to new window", None, None;
    NewWindow, "new_window", "New window", Some("cmd-n"), Some("ctrl-shift-n");
    MoveTabToNewWindow, "move_tab_to_new_window", "Move terminal tab to new window", None, None;
    MoveTabToWindow, "move_tab_to_window", "Move terminal tab to another window", None, None;
    SplitRight, "split_right", "Split right", Some("cmd-d"), Some("alt-shift-plus");
    SplitDown, "split_down", "Split down", Some("cmd-shift-d"), Some("alt-shift-minus");
    TogglePaneZoom, "toggle_pane_zoom", "Zoom pane", None, None;
    DetachPane, "detach_pane", "Move pane to new tab", None, None;
    TogglePaneFloat, "toggle_pane_float", "Float pane", None, None;
    ToggleFloatingFocus, "toggle_floating_focus", "Switch focus between floating and tiled panes", None, None;
    NextFloatingPane, "next_floating_pane", "Focus next floating pane", None, None;
    FocusLeft, "focus_left", "Focus pane left", Some("cmd-alt-left"), Some("alt-left");
    FocusRight, "focus_right", "Focus pane right", Some("cmd-alt-right"), Some("alt-right");
    FocusUp, "focus_up", "Focus pane above", Some("cmd-alt-up"), Some("alt-up");
    FocusDown, "focus_down", "Focus pane below", Some("cmd-alt-down"), Some("alt-down");
    ResizeSplitDecrease, "resize_split_decrease", "Move divider toward first pane", Some("cmd-alt-minus"), Some("alt-shift-left");
    ResizeSplitIncrease, "resize_split_increase", "Move divider toward second pane", Some("cmd-alt-equal"), Some("alt-shift-right");
    ResetSplitRatio, "reset_split_ratio", "Equalize focused split", None, None;
    LayoutColumns, "layout_columns", "Layout: Columns", None, None;
    LayoutRows, "layout_rows", "Layout: Rows", None, None;
    LayoutGrid, "layout_grid", "Layout: Grid", None, None;
    LayoutMainSide, "layout_main_side", "Layout: Main pane with a stack beside it", None, None;
    LayoutMainTop, "layout_main_top", "Layout: Main pane with a row below it", None, None;
    LayoutEqualize, "layout_equalize", "Layout: Equal sizes", None, None;
    MirrorArrangement, "mirror_arrangement", "Mirror pane arrangement", None, None;
    FlipArrangement, "flip_arrangement", "Flip pane arrangement", None, None;
    RestoreArrangement, "restore_arrangement", "Restore previous pane arrangement", None, None;
    SplitMergedTabs, "split_merged_tabs", "Split merged tabs back out", None, None;
    SaveArrangement, "save_arrangement", "Save pane arrangement as preset", None, None;
    SwapPaneLeft, "swap_pane_left", "Swap pane left", None, None;
    SwapPaneRight, "swap_pane_right", "Swap pane right", None, None;
    SwapPaneUp, "swap_pane_up", "Swap pane up", None, None;
    SwapPaneDown, "swap_pane_down", "Swap pane down", None, None;
    RemovePane, "remove_pane", "Close pane", None, Some("ctrl-shift-w");
    EndSurface, "end_surface", "End process…", None, None;
    RestartSurface, "restart_surface", "Restart terminal", None, None;
    ToggleSidebar, "toggle_sidebar", "Toggle workspace sidebar", Some("cmd-b"), Some("ctrl-shift-b");
    ResetSidebarWidth, "reset_sidebar_width", "Reset sidebar width", None, None;
    Copy, "copy", "Copy selection", Some("cmd-c"), Some("ctrl-shift-c");
    SendSelectionToChat, "send_selection_to_chat", "Send selection to chat", None, None;
    Paste, "paste", "Paste", Some("cmd-v"), Some("ctrl-v");
    SelectAll, "select_all", "Select all terminal text", Some("cmd-a"), Some("ctrl-shift-a");
    ClearScrollback, "clear_scrollback", "Clear scrollback", Some("cmd-k"), Some("ctrl-shift-k");
    BrowseFiles, "browse_files", "Toggle view", Some("cmd-shift-e"), Some("ctrl-shift-e");
    JumpProject, "jump_project", "Jump to project…", None, None;
    ShowFiles, "show_files", "Files", None, None;
    OpenFile, "open_file", "Open file…", None, Some("ctrl-shift-o");
    FindProjectFile, "find_project_file", "Find file in project", Some("cmd-p"), Some("ctrl-p");
    NewEditor, "new_editor", "New editor", None, None;
    ShowChanges, "show_changes", "Changes", None, None;
    OpenReview, "open_review", "Review", Some("cmd-alt-r"), Some("ctrl-shift-alt-r");
    DiffThisFile, "diff_this_file", "Diff this file", Some("ctrl-shift-d"), Some("ctrl-shift-d");
    ToggleMarkdownRead, "toggle_markdown_read", "Read Markdown", Some("cmd-e"), Some("ctrl-e");
    NextChange, "next_change", "Next change", Some("alt-f5"), Some("alt-f5");
    PreviousChange, "previous_change", "Previous change", Some("alt-shift-f5"), Some("alt-shift-f5");
    GitFetch, "git_fetch", "Fetch", None, None;
    GitPull, "git_pull", "Pull", None, None;
    GitPush, "git_push", "Push", None, None;
    SwitchBranch, "switch_branch", "Switch branch…", None, None;
    CreateBranch, "create_branch", "Create branch…", None, None;
    RecoverUnsavedEdits, "recover_unsaved_edits", "Recover unsaved edits…", None, None;
    ZoomIn, "zoom_in", "Increase font size", Some("cmd-equal"), Some("ctrl-plus");
    ZoomOut, "zoom_out", "Decrease font size", Some("cmd-minus"), Some("ctrl-minus");
    ZoomReset, "zoom_reset", "Reset font size", Some("cmd-0"), Some("ctrl-0");
    OpenQuickAppearance, "open_quick_appearance", "Open Quick Appearance", None, None;
    OpenThemeCatalog, "open_theme_catalog", "Browse theme catalog", None, None;
    ToggleThemeAppearance, "toggle_theme_appearance", "Toggle light/dark theme", Some("cmd-alt-t"), Some("ctrl-alt-t");
    AppearanceSystem, "appearance_system", "Appearance: System", None, None;
    AppearanceLight, "appearance_light", "Appearance: Light", None, None;
    AppearanceDark, "appearance_dark", "Appearance: Dark", None, None;
    OpenSettings, "open_settings", "Open Settings", Some("cmd-,"), Some("ctrl-,");
    OpenPromptSettings, "open_prompt_settings", "Prompt settings", None, None;
    OpenNotificationSettings, "open_notification_settings", "Notification settings", None, None;
    TestNotification, "test_notification", "Test notification", None, None;
    CheckForUpdates, "check_for_updates", "Check for Updates", None, None;
    OpenConfiguration, "open_configuration", "Open configuration file", None, None;
    ResetClientLayout, "reset_client_layout", "Reset window layout", None, None;
    Reconnect, "reconnect", "Reconnect window", None, None;
    RestartCompi, "restart_compi", "Restart Compi", None, None;
    RestartDaemon, "restart_daemon", "Restart daemon", None, None;
    OpenDiagnostics, "open_diagnostics", "Open diagnostics", None, None;
    OpenMonitor, "open_monitor", "Monitor", None, None;
    OpenBrowser, "open_browser", "Open browser", None, None;
    OpenChat, "open_chat", "New chat", None, None;
    Threads, "threads", "Threads", None, None;
    ExportThread, "export_thread", "Export thread as Markdown", None, None;
    BrowserBack, "browser_back", "Back", None, None;
    BrowserForward, "browser_forward", "Forward", None, None;
    BrowserReload, "browser_reload", "Reload page", None, None;
    FocusAddressBar, "focus_address_bar", "Focus address bar", None, None;
    Quit, "quit", "Quit Compi", Some("cmd-q"), Some("ctrl-shift-q");
}

impl CommandSpec {
    pub fn shortcut(&self, platform: Platform) -> Option<&'static str> {
        match platform {
            Platform::Mac => self.mac_shortcut,
            Platform::Windows | Platform::Linux => self.windows_shortcut,
        }
    }

    /// Whether Settings → Keyboard lets users edit this command's shortcut.
    pub fn shortcut_editable(&self) -> bool {
        use Command::*;
        self.command.sidebar_card().is_none()
            && (self.mac_shortcut.is_some()
                || self.windows_shortcut.is_some()
                || matches!(
                    self.command,
                    SwitchTab
                        | NewTerminalTab
                        | NewThreadTab
                        | OpenChat
                        | Threads
                        | JumpProject
                        | ShowFiles
                        | ShowChanges
                        | TogglePaneZoom
                        | TogglePaneFloat
                        | OpenBrowser
                ))
    }

    pub fn configured_shortcut<'a>(
        &'static self,
        platform: Platform,
        overrides: &'a HashMap<String, String>,
    ) -> Option<&'a str> {
        match overrides.get(self.id) {
            Some(binding) if binding.is_empty() => None,
            Some(binding) => Some(binding.as_str()),
            None => self.shortcut(platform),
        }
    }
    /// Every query word must occur in command metadata.
    pub fn matches_query(&self, query: &str) -> bool {
        query.split_whitespace().all(|word| {
            contains_ignore_case(self.label, word)
                || contains_ignore_case(self.id, word)
                || contains_ignore_case(self.category().label(), word)
                || contains_ignore_case(self.aliases(), word)
        })
    }

    pub const fn category(&self) -> CommandCategory {
        self.command.category()
    }

    pub fn aliases(&self) -> &'static str {
        self.command.aliases()
    }
    pub fn disabled_reason(&self, context: &CommandContext) -> Option<&'static str> {
        self.command.disabled_reason(context)
    }
}

fn contains_ignore_case(text: &str, needle: &str) -> bool {
    text.as_bytes()
        .windows(needle.len())
        .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
}

pub fn by_id(id: &str) -> Option<&'static CommandSpec> {
    REGISTRY.iter().find(|spec| spec.id == id)
}

pub fn search(query: &str) -> impl Iterator<Item = &'static CommandSpec> + '_ {
    REGISTRY
        .iter()
        .filter(move |spec| spec.matches_query(query))
}

const CONTENT_PANE_REASON: &str = "This pane shows files, not a terminal";

#[derive(Clone, Copy, Debug, Default)]
pub struct CommandContext {
    pub connected: bool,
    pub workspace_count: usize,
    pub tab_count: usize,
    pub hidden_tab_count: usize,
    /// Tiled panes visible in the selected tab; floating panes are excluded.
    pub pane_count: usize,
    /// Every pane in the focused pane's server tab, floating or tiled.
    pub tab_pane_count: usize,
    pub pane_floating: bool,
    pub floating_count: usize,
    pub tiled_pane_available: bool,
    pub has_workspace: bool,
    pub has_tab: bool,
    pub has_pane: bool,
    /// The focused pane shows content, not a terminal: a content pane, or a terminal
    /// pane showing its view.
    pub content_pane: bool,
    /// The focused pane is a terminal carrying a view, shown or not.
    pub pane_view: bool,
    /// The focused pane shows a web page.
    pub browser_pane: bool,
    /// The focused content pane shows a file tab in Edit mode.
    pub file_tab: bool,
    /// The focused content pane shows a file tab in Diff mode.
    pub diff_tab: bool,
    /// The focused content pane's active tab is a Markdown or SVG file, in any mode.
    pub readable_tab: bool,
    /// Why the focused pane's folder cannot open in a content pane: a terminal that
    /// has not reported its directory.
    pub files_reason: Option<&'static str>,
    /// Why a chat cannot start from the focused pane: it has no folder, or its terminal
    /// has not reported its directory.
    pub chat_reason: Option<&'static str>,
    /// Why the focused pane's folder cannot be searched for a file to open.
    pub file_search_reason: Option<&'static str>,
    /// Why Git commands cannot run from the focused pane: it is not a content pane whose
    /// folder is in a read Git repository.
    pub git_reason: Option<&'static str>,
    /// Why that repository cannot pull, or push: no branch, no upstream, no commit.
    pub pull_reason: Option<&'static str>,
    pub push_reason: Option<&'static str>,
    pub tab_index: usize,
    /// Tabs Previous and Next tab reach: the strip's, outside folded groups, and the
    /// selected one.
    pub shown_tab_count: usize,
    /// The selected tab is in a group.
    pub tab_grouped: bool,
    pub has_selection: bool,
    pub terminal_available: bool,
    pub can_paste: bool,
    pub surface_status: Option<SurfaceStatus>,
    pub live_surface_count: usize,
    pub mutation_pending: bool,
    pub transfer_in_progress: bool,
    pub daemon_restarting: bool,
    pub remote_target: bool,
    pub other_window_available: bool,
    /// Workspace hierarchy key (tabs, panes, process lifetimes) when the command's
    /// targets were captured. Size and status observations do not change it.
    pub structure: u64,
    pub current_structure: u64,
    pub split_right_reason: Option<&'static str>,
    pub split_down_reason: Option<&'static str>,
    pub pane_zoomed: bool,
    pub resize_reason: Option<&'static str>,
    pub focus_left: bool,
    pub focus_right: bool,
    pub focus_up: bool,
    pub focus_down: bool,
    /// Every pane in the selected tab's server tree, floating or tiled.
    pub arrangement_pane_count: usize,
    /// The selected tab has a layout to restore or merged tabs to split back out.
    pub has_previous_arrangement: bool,
    pub has_merged_tabs: bool,
    /// Cards the sidebar shows outside folded workspaces: what Go to sidebar card 1–9
    /// reach.
    pub sidebar_cards: usize,
    /// The focused pane shows a chat the daemon keeps as a thread: one sent a message.
    pub chat_thread: bool,
}

impl Command {
    pub const fn category(self) -> CommandCategory {
        use Command::*;
        match self {
            NewTab
            | NewTerminalTab
            | NewThreadTab
            | SwitchTab
            | PreviousTab
            | NextTab
            | RenameTab
            | MoveTabLeft
            | MoveTabRight
            | RemoveTab
            | DetachTab
            | RestoreHiddenTab
            | SidebarCard1
            | SidebarCard2
            | SidebarCard3
            | SidebarCard4
            | SidebarCard5
            | SidebarCard6
            | SidebarCard7
            | SidebarCard8
            | SidebarCard9
            | GroupTab
            | RemoveTabFromGroup
            | RenameTabGroup
            | ToggleTabGroupFold
            | UngroupTabGroup
            | CloseTabGroup
            | MoveTabGroupToNewWindow => CommandCategory::Tabs,
            SplitRight | SplitDown | TogglePaneZoom | DetachPane | TogglePaneFloat
            | ToggleFloatingFocus | NextFloatingPane | FocusLeft | FocusRight | FocusUp
            | FocusDown | ResizeSplitDecrease | ResizeSplitIncrease | ResetSplitRatio
            | LayoutColumns | LayoutRows | LayoutGrid | LayoutMainSide | LayoutMainTop
            | LayoutEqualize | MirrorArrangement | FlipArrangement | RestoreArrangement
            | SplitMergedTabs | SaveArrangement | SwapPaneLeft | SwapPaneRight | SwapPaneUp
            | SwapPaneDown | RemovePane | OpenBrowser | OpenChat | OpenChatWith(_) | Threads
            | ExportThread | BrowserBack | BrowserForward | BrowserReload | FocusAddressBar => {
                CommandCategory::Panes
            }
            ShowFiles | ShowChanges | OpenReview | DiffThisFile | ToggleMarkdownRead
            | NextChange | PreviousChange | GitFetch | GitPull | GitPush | SwitchBranch
            | CreateBranch | OpenFile | FindProjectFile | NewEditor | RecoverUnsavedEdits => {
                CommandCategory::Files
            }
            CreateWorkspace | SwitchWorkspace | RenameWorkspace | RemoveWorkspace
            | ToggleSidebar | ResetSidebarWidth => CommandCategory::Workspaces,
            Copy | SendSelectionToChat | Paste | SelectAll | ClearScrollback | ZoomIn | ZoomOut
            | ZoomReset | BrowseFiles | JumpProject | RestartSurface | EndSurface => {
                CommandCategory::Terminal
            }
            NewWindow | MoveTabToNewWindow | MoveTabToWindow | ResetClientLayout | Reconnect => {
                CommandCategory::Window
            }
            OpenQuickAppearance
            | OpenSettings
            | OpenPromptSettings
            | OpenThemeCatalog
            | ToggleThemeAppearance
            | AppearanceSystem
            | AppearanceLight
            | AppearanceDark => CommandCategory::Appearance,
            OpenPalette
            | OpenConfiguration
            | CheckForUpdates
            | RestartCompi
            | RestartDaemon
            | OpenDiagnostics
            | OpenMonitor
            | OpenNotificationSettings
            | TestNotification
            | Quit => CommandCategory::System,
        }
    }

    /// Where the palette offers the command.
    pub const fn palette_role(self) -> PaletteRole {
        use Command::*;
        match self {
            OpenPalette | SidebarCard1 | SidebarCard2 | SidebarCard3 | SidebarCard4
            | SidebarCard5 | SidebarCard6 | SidebarCard7 | SidebarCard8 | SidebarCard9
            | PreviousTab | NextTab | MoveTabLeft | MoveTabRight | FocusLeft | FocusRight
            | FocusUp | FocusDown | ResizeSplitDecrease | ResizeSplitIncrease | SwapPaneLeft
            | SwapPaneRight | SwapPaneUp | SwapPaneDown | ToggleFloatingFocus
            | NextFloatingPane | Copy | Paste | SelectAll | ZoomIn | ZoomOut | ZoomReset
            | BrowserBack | BrowserForward | BrowserReload | FocusAddressBar | NextChange
            | PreviousChange => PaletteRole::ShortcutOnly,
            LayoutColumns | LayoutRows | LayoutGrid | LayoutMainSide | LayoutMainTop
            | LayoutEqualize | MirrorArrangement | FlipArrangement | RestoreArrangement
            | SaveArrangement => PaletteRole::Member(CommandFamily::Arrange),
            OpenChatWith(_) => PaletteRole::Member(CommandFamily::NewChatWith),
            ToggleThemeAppearance | AppearanceSystem | AppearanceLight | AppearanceDark => {
                PaletteRole::Member(CommandFamily::Appearance)
            }
            GroupTab
            | RemoveTabFromGroup
            | RenameTabGroup
            | ToggleTabGroupFold
            | UngroupTabGroup
            | CloseTabGroup
            | MoveTabGroupToNewWindow => PaletteRole::Member(CommandFamily::TabGroup),
            GitFetch | GitPull | GitPush | SwitchBranch | CreateBranch => {
                PaletteRole::Member(CommandFamily::Git)
            }
            _ => PaletteRole::Top,
        }
    }

    /// The 1-based number of the sidebar card a Go to sidebar card command opens.
    pub const fn sidebar_card(self) -> Option<usize> {
        use Command::*;
        match self {
            SidebarCard1 => Some(1),
            SidebarCard2 => Some(2),
            SidebarCard3 => Some(3),
            SidebarCard4 => Some(4),
            SidebarCard5 => Some(5),
            SidebarCard6 => Some(6),
            SidebarCard7 => Some(7),
            SidebarCard8 => Some(8),
            SidebarCard9 => Some(9),
            _ => None,
        }
    }

    pub(crate) const fn description(self) -> Option<&'static str> {
        use Command::*;
        match self {
            RemoveWorkspace => Some("Stops every terminal in this workspace and removes it."),
            RemoveTab => Some("Stops every terminal in this tab and removes it."),
            DetachTab => Some("Hides this tab without stopping its terminals."),
            SidebarCard1 | SidebarCard2 | SidebarCard3 | SidebarCard4 | SidebarCard5
            | SidebarCard6 | SidebarCard7 | SidebarCard8 | SidebarCard9 => Some(
                "Opens the sidebar card with this number, counted from the top; folded workspaces are skipped.",
            ),
            NewWindow => Some("Opens another window without duplicating your terminals."),
            MoveTabToNewWindow | MoveTabToWindow => {
                Some("Moves this tab and its splits without stopping terminals.")
            }
            GroupTab => Some(
                "Puts this tab in a new or existing group: a named, coloured label in the tab strip.",
            ),
            RemoveTabFromGroup => Some("Takes this tab out of its group, next to it."),
            ToggleTabGroupFold => Some(
                "Shows only the group's label in the tab strip, or its tabs again; terminals keep running.",
            ),
            UngroupTabGroup => Some("Removes this tab's group; its tabs stay where they are."),
            CloseTabGroup => Some("Stops every terminal in this tab's group and removes its tabs."),
            MoveTabGroupToNewWindow => {
                Some("Moves this tab's group and its tabs without stopping terminals.")
            }
            TogglePaneZoom => Some("Switches between one pane and the full split layout."),
            DetachPane => Some("Moves this pane to its own tab without stopping its terminal."),
            TogglePaneFloat => Some(
                "Shows this pane above your tabs without restarting its terminal; Dock returns it to its split.",
            ),
            ToggleFloatingFocus => {
                Some("Moves keyboard input between floating panes and this tab's split.")
            }
            LayoutColumns | LayoutRows | LayoutGrid | LayoutMainSide | LayoutMainTop
            | LayoutEqualize => Some(
                "Moves and resizes this tab's panes into that layout; every terminal keeps running.",
            ),
            MirrorArrangement | FlipArrangement => {
                Some("Moves and resizes this tab's panes; every terminal keeps running.")
            }
            RestoreArrangement => Some(
                "Undoes this tab's last arrangement, or splits a fresh merge back into its tabs.",
            ),
            SplitMergedTabs => Some(
                "Moves merged panes back into their original tabs, names, and splits; terminals keep running.",
            ),
            SaveArrangement => {
                Some("Saves this tab's split shape, not its terminals, as a preset.")
            }
            SwapPaneLeft | SwapPaneRight | SwapPaneUp | SwapPaneDown => {
                Some("Exchanges places with the neighboring pane; both terminals keep running.")
            }
            RemovePane => Some("Stops this terminal and removes its pane."),
            EndSurface => Some("Stops this terminal and its child processes; keeps its contents."),
            RestartSurface => Some("Starts a new process in this terminal."),
            BrowseFiles => Some(
                "Shows this terminal's view in place of its shell, or the shell again; without a view, shows the shell's folder. The shell keeps running.",
            ),
            JumpProject => Some("Lists the folders your shells visited; one opens in a new tab."),
            ShowFiles => Some(
                "Shows this pane's folder in its place; a terminal's shell keeps running underneath.",
            ),
            OpenFile => Some(
                "Searches this pane's folder in the palette and opens a file in the editor; your terminal gets no input.",
            ),
            FindProjectFile => Some(
                "Searches every file of this tab's project, skipping ones Git ignores; with nothing typed, lists the files you opened in it last. In a terminal on Windows and Linux, Ctrl+P stays the shell's.",
            ),
            NewEditor => Some(
                "Opens this pane's folder in its place, or in a new file pane beside it when the pane already shows something.",
            ),
            ShowChanges => Some(
                "Shows this repository's uncommitted Git changes beside the folder; nothing is staged or changed.",
            ),
            OpenReview => Some("Commits since you last reviewed, and the agent that made each."),
            DiffThisFile => Some(
                "Switches the open file's tab between Edit and Diff (its uncommitted changes) at the same line; nothing is staged or changed.",
            ),
            ToggleMarkdownRead => Some(
                "Switches the open Markdown file between Edit and Read (formatted) at the same line; the file is not changed.",
            ),
            NextChange | PreviousChange => Some(
                "Moves the cursor to the next or previous change against the Git index in the open file.",
            ),
            GitFetch => Some(
                "Runs git fetch for this repository in a terminal beside the editor, opened or reused.",
            ),
            GitPull => Some(
                "Runs git pull for this repository in a terminal beside the editor, opened or reused.",
            ),
            GitPush => Some(
                "Runs git push in a terminal beside the editor; a branch without an upstream pushes with -u origin. Never forces.",
            ),
            SwitchBranch => Some(
                "Lists this repository's branches to switch to. Git refuses if uncommitted changes would be overwritten.",
            ),
            CreateBranch => {
                Some("Creates a branch at HEAD and switches to it; uncommitted changes come along.")
            }
            RecoverUnsavedEdits => Some(
                "Reopens a file whose unsaved edits were kept when Compi closed, with the edits back.",
            ),
            ResetClientLayout => Some("Resets this window's layout without changing your tabs."),
            Reconnect => Some("Reconnects this window without stopping your terminals."),
            RestartCompi => Some(
                "Closes Compi and opens it again with the same windows; your terminals keep running.",
            ),
            RestartDaemon => Some("Stops all running terminals before restarting the server."),
            Quit => Some("Closes Compi windows; your terminals keep running."),
            ToggleThemeAppearance => Some(
                "Sets Appearance to Light or Dark, whichever is opposite the side shown now, for the scope Settings → Appearance shows; each theme family shows its variant for that side.",
            ),
            AppearanceSystem => Some(
                "Shows each theme family's light or dark variant as the system's appearance is, for the scope Settings → Appearance shows.",
            ),
            AppearanceLight | AppearanceDark => Some(
                "Shows each theme family's variant for that side, the one you used there last, for the scope Settings → Appearance shows.",
            ),
            OpenMonitor => Some(
                "Shows the processes running where your terminals run, with their CPU and memory.",
            ),
            OpenBrowser => Some("Opens a web page in a pane beside the focused one."),
            OpenChat => Some(
                "Starts a chat with the default agent (Settings → General) in the focused terminal's folder, in place of its shell or beside it as Settings → Chat says; from another pane, beside it.",
            ),
            Threads => Some(
                "Lists your chats with agents, open or ended; an ended one reopens in a pane on its session, × deletes it.",
            ),
            ExportThread => Some(
                "Saves this chat as Markdown in your Downloads folder: each prompt and reply, and a line per tool call. Compi writes it from its own copy; no agent is asked.",
            ),
            SendSelectionToChat => Some(
                "Puts the selected terminal text at the end of a chat's message box: the terminal's own chat, else the tab's, else a new one.",
            ),
            TestNotification => Some(
                "Sends a notification the way your Notifications settings deliver one, with its sound.",
            ),
            _ => None,
        }
    }

    pub fn aliases(self) -> &'static str {
        use Command::*;
        match self {
            OpenPalette => "commands actions",
            OpenQuickAppearance => "theme opacity transparency clear blur",
            OpenThemeCatalog => "themes catalog colors schemes light dark favorites",
            ToggleThemeAppearance => "light dark appearance mode theme switch day night flip",
            AppearanceSystem | AppearanceLight | AppearanceDark => {
                "theme mode light dark system day night auto"
            }
            OpenSettings => "preferences configuration appearance terminal keyboard daemon",
            OpenPromptSettings => "shell prompt oh my posh starship ps1 theme bash zsh",
            OpenNotificationSettings => "notify alert toast bell sound blocked done finished",
            TestNotification => "notify alert toast bell sound try check",
            CheckForUpdates => "update upgrade release version download install",
            OpenConfiguration => "toml edit file",
            RestartCompi => "relaunch reopen reload frozen stuck slow lag hang",
            RestartDaemon => "server reboot",
            Reconnect => "server attach retry",
            DetachTab => "hide close keep running",
            RestoreHiddenTab => "reopen unhide",
            SidebarCard1 | SidebarCard2 | SidebarCard3 | SidebarCard4 | SidebarCard5
            | SidebarCard6 | SidebarCard7 | SidebarCard8 | SidebarCard9 => {
                "switch jump select tab thread card number"
            }
            GroupTab => "group tabs label colour color organize",
            RemoveTabFromGroup => "group ungroup leave out",
            RenameTabGroup => "group label name",
            ToggleTabGroupFold => "group fold unfold collapse expand hide show",
            UngroupTabGroup => "group remove dissolve",
            CloseTabGroup => "group close remove end",
            MoveTabGroupToNewWindow => "group detach tear off window",
            DetachPane => "detach split pane tab",
            TogglePaneFloat => "floating overlay popup dock undock",
            ToggleFloatingFocus | NextFloatingPane => "floating keyboard cycle",
            LayoutColumns => "layout preset columns side by side arrange",
            LayoutRows => "layout preset rows stacked arrange",
            LayoutGrid => "layout preset grid cells arrange",
            LayoutMainSide => "layout preset main focused pane large stack beside arrange",
            LayoutMainTop => "layout preset main focused pane large row below arrange",
            LayoutEqualize => "layout preset equal sizes even arrange",
            MirrorArrangement | FlipArrangement => "layout reverse horizontal vertical",
            RestoreArrangement => "layout undo previous unmerge",
            SplitMergedTabs => "unmerge separate tabs layout",
            SaveArrangement => "layout preset template",
            SwapPaneLeft | SwapPaneRight | SwapPaneUp | SwapPaneDown => "move exchange layout",
            ShowFiles => "folder browse explorer editor content",
            OpenFile => "quick open find search fuzzy goto editor",
            FindProjectFile => "quick open find search fuzzy goto project repository files recent",
            JumpProject => "recent folders directories cd z new tab",
            NewEditor => "file folder pane content split",
            ShowChanges => "git diff status staged unstaged uncommitted",
            OpenReview => "review commits agents history log since",
            DiffThisFile => "git diff compare changes review index head",
            ToggleMarkdownRead => "markdown notes render preview formatted view edit source",
            NextChange | PreviousChange => "git diff hunk gutter jump navigate",
            GitFetch => "git remote download update origin",
            GitPull => "git remote merge rebase update origin",
            GitPush => "git remote upload publish upstream origin",
            SwitchBranch => "git branch checkout switch branches",
            CreateBranch => "git branch new checkout switch",
            RecoverUnsavedEdits => "backup restore crash lost unsaved changes editor",
            RestartSurface => "exited failed lost process surface",
            Quit => "client close keep running daemon",
            OpenMonitor => {
                "task manager processes activity monitor resources top htop cpu memory threads pid kill end usage"
            }
            OpenBrowser => "web page url localhost preview site dev server http",
            OpenChat => CHAT_WORDS.open_chat,
            OpenChatWith(agent) => CHAT_WORDS.open_chat_with[agent as usize],
            Threads => CHAT_WORDS.threads,
            ExportThread => {
                "chat thread conversation transcript save download markdown md file copy"
            }
            SendSelectionToChat => CHAT_WORDS.send_selection,
            BrowserBack | BrowserForward => "browser web page history navigate",
            BrowserReload => "browser web page refresh stop",
            FocusAddressBar => "browser web page url location navigate go",
            _ => "",
        }
    }

    pub fn spec(self) -> &'static CommandSpec {
        REGISTRY
            .iter()
            .find(|spec| spec.command == self)
            .expect("all commands belong to the registry")
    }
    pub fn disabled_reason(self, c: &CommandContext) -> Option<&'static str> {
        use Command::*;
        if let Some(number) = self.sidebar_card() {
            return (c.sidebar_cards < number)
                .then_some("The sidebar has no card with that number");
        }
        if matches!(
            self,
            BrowserBack | BrowserForward | BrowserReload | FocusAddressBar
        ) {
            return (!c.browser_pane).then_some("Select a browser pane first");
        }
        let local = matches!(
            self,
            OpenPalette
                | NewWindow
                | ToggleSidebar
                | ResetSidebarWidth
                | ZoomIn
                | ZoomOut
                | ZoomReset
                | OpenQuickAppearance
                | OpenThemeCatalog
                | ToggleThemeAppearance
                | AppearanceSystem
                | AppearanceLight
                | AppearanceDark
                | OpenSettings
                | OpenPromptSettings
                | OpenNotificationSettings
                | TestNotification
                | CheckForUpdates
                | OpenConfiguration
                | ResetClientLayout
                | Reconnect
                | OpenDiagnostics
                | OpenMonitor
                | OpenReview
                | OpenBrowser
                | RestartCompi
                | Quit
        );
        if local {
            return None;
        }
        if self == RestartDaemon {
            if c.remote_target {
                return Some(
                    "Restart the remote daemon deliberately on its host; Compi never deploys or restarts it through local update controls",
                );
            }
            return c
                .daemon_restarting
                .then_some("Wait for the server to restart");
        }
        if c.structure != c.current_structure {
            return Some("Workspace changed; select the command again");
        }
        let mutation = matches!(
            self,
            CreateWorkspace
                | RenameWorkspace
                | RemoveWorkspace
                | NewTab
                | NewTerminalTab
                | NewThreadTab
                | RenameTab
                | MoveTabLeft
                | MoveTabRight
                | RemoveTab
                | GroupTab
                | RemoveTabFromGroup
                | RenameTabGroup
                | ToggleTabGroupFold
                | UngroupTabGroup
                | CloseTabGroup
                | SplitRight
                | SplitDown
                | DetachPane
                | ResizeSplitDecrease
                | ResizeSplitIncrease
                | ResetSplitRatio
                | LayoutColumns
                | LayoutRows
                | LayoutGrid
                | LayoutMainSide
                | LayoutMainTop
                | LayoutEqualize
                | MirrorArrangement
                | FlipArrangement
                | RestoreArrangement
                | SplitMergedTabs
                | SwapPaneLeft
                | SwapPaneRight
                | SwapPaneUp
                | SwapPaneDown
                | RemovePane
                | NewEditor
                | EndSurface
                | RestartSurface
                | OpenChat
                | OpenChatWith(_)
        );
        if !c.connected
            && (mutation
                || matches!(
                    self,
                    Paste
                        | ClearScrollback
                        | MoveTabToNewWindow
                        | MoveTabGroupToNewWindow
                        | MoveTabToWindow
                        | ShowFiles
                        | ShowChanges
                        | DiffThisFile
                        | OpenFile
                        | FindProjectFile
                        | RecoverUnsavedEdits
                        | GitFetch
                        | GitPull
                        | GitPush
                        | SwitchBranch
                        | CreateBranch
                        | Threads
                        | ExportThread
                ))
        {
            return Some("Reconnect to the server first");
        }
        if mutation && c.mutation_pending {
            return Some("Wait for the current workspace change to finish");
        }
        if c.transfer_in_progress && !matches!(self, Copy | SelectAll) {
            return Some("Wait for the tab to finish moving");
        }
        match self {
            CreateWorkspace => None,
            SwitchWorkspace => (c.workspace_count == 0).then_some("No workspaces are available"),
            RenameWorkspace | RemoveWorkspace | NewTab | NewTerminalTab | NewThreadTab => {
                (!c.has_workspace).then_some("Select a workspace first")
            }
            RestoreHiddenTab => {
                (c.hidden_tab_count == 0).then_some("No hidden terminal tabs are available")
            }
            SwitchTab => {
                (!c.has_workspace || c.tab_count == 0).then_some("No terminal tabs are available")
            }
            PreviousTab | NextTab => {
                (!c.has_tab || c.shown_tab_count < 2).then_some("There is no other terminal tab")
            }
            RenameTab | RemoveTab | DetachTab | MoveTabToNewWindow | GroupTab => {
                (!c.has_tab).then_some("Select a terminal tab first")
            }
            RemoveTabFromGroup
            | RenameTabGroup
            | ToggleTabGroupFold
            | UngroupTabGroup
            | CloseTabGroup
            | MoveTabGroupToNewWindow => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (!c.tab_grouped).then_some("This tab is in no group")
                }
            }
            MoveTabToWindow => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (!c.other_window_available)
                        .then_some("No other window connected to this server")
                }
            }
            MoveTabLeft => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (c.tab_index == 0 || c.tab_index >= c.tab_count)
                        .then_some("This is the first terminal tab")
                }
            }
            MoveTabRight => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (c.tab_index.saturating_add(1) >= c.tab_count)
                        .then_some("This is the last terminal tab")
                }
            }
            SplitRight | SplitDown => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else if c.pane_floating {
                    Some("Dock this pane before splitting it")
                } else if self == SplitRight {
                    c.split_right_reason
                } else {
                    c.split_down_reason
                }
            }
            FocusLeft | FocusRight | FocusUp | FocusDown => {
                let available = match self {
                    FocusLeft => c.focus_left,
                    FocusRight => c.focus_right,
                    FocusUp => c.focus_up,
                    _ => c.focus_down,
                };
                (!c.has_pane || !available).then_some("No pane in that direction")
            }
            ResizeSplitDecrease | ResizeSplitIncrease | ResetSplitRatio => {
                if c.pane_zoomed {
                    Some("Restore the split layout before resizing a divider")
                } else if c.pane_floating {
                    Some("Dock this pane before resizing its split")
                } else if !c.has_pane || c.pane_count < 2 {
                    Some("The focused pane has no split")
                } else {
                    c.resize_reason
                }
            }
            TogglePaneZoom => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else if c.pane_floating {
                    Some("Dock this pane before zooming it")
                } else if !c.pane_zoomed && c.pane_count < 2 {
                    Some("This tab has only one pane")
                } else {
                    None
                }
            }
            DetachPane => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else {
                    (c.tab_pane_count < 2).then_some("This tab has only one pane")
                }
            }
            TogglePaneFloat => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else {
                    (!c.pane_floating && c.floating_count >= crate::client_state::MAX_FLOATING)
                        .then_some("Dock a floating pane first")
                }
            }
            ToggleFloatingFocus => {
                if c.floating_count == 0 {
                    Some("No pane is floating")
                } else {
                    (c.pane_floating && !c.tiled_pane_available)
                        .then_some("This tab has no tiled pane")
                }
            }
            NextFloatingPane => {
                if c.floating_count == 0 {
                    Some("No pane is floating")
                } else {
                    (c.pane_floating && c.floating_count == 1)
                        .then_some("No other pane is floating")
                }
            }
            LayoutColumns | LayoutRows | LayoutGrid | LayoutMainSide | LayoutMainTop
            | LayoutEqualize => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (c.arrangement_pane_count < 2).then_some("This tab has only one pane")
                }
            }
            MirrorArrangement | FlipArrangement | SaveArrangement => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (c.arrangement_pane_count < 2).then_some("This tab has only one pane")
                }
            }
            RestoreArrangement => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (!c.has_previous_arrangement)
                        .then_some("This tab has no earlier arrangement to restore")
                }
            }
            SplitMergedTabs => {
                if !c.has_tab {
                    Some("Select a terminal tab first")
                } else {
                    (!c.has_merged_tabs).then_some("No tabs were merged into this tab")
                }
            }
            SwapPaneLeft | SwapPaneRight | SwapPaneUp | SwapPaneDown => {
                let available = match self {
                    SwapPaneLeft => c.focus_left,
                    SwapPaneRight => c.focus_right,
                    SwapPaneUp => c.focus_up,
                    _ => c.focus_down,
                };
                if !c.has_pane {
                    Some("Select a pane first")
                } else if c.pane_floating {
                    Some("Dock this pane before swapping it")
                } else if c.pane_zoomed {
                    Some("Restore the split layout before swapping panes")
                } else {
                    (!available).then_some("No pane in that direction")
                }
            }
            RemovePane => (!c.has_pane).then_some("Select a pane first"),
            EndSurface => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else if c.content_pane {
                    Some(CONTENT_PANE_REASON)
                } else if matches!(
                    c.surface_status,
                    Some(SurfaceStatus::Starting | SurfaceStatus::Running | SurfaceStatus::Ending)
                ) {
                    None
                } else {
                    Some("This terminal is not running")
                }
            }
            RestartSurface => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else if c.content_pane {
                    Some(CONTENT_PANE_REASON)
                } else if matches!(
                    c.surface_status,
                    Some(SurfaceStatus::Exited | SurfaceStatus::Failed | SurfaceStatus::Lost)
                ) {
                    None
                } else {
                    Some("Wait for this terminal to stop before restarting")
                }
            }
            JumpProject => None,
            BrowseFiles => {
                if !c.has_pane {
                    Some("Select a terminal pane first")
                } else {
                    (c.content_pane && !c.pane_view).then_some(CONTENT_PANE_REASON)
                }
            }
            ShowFiles | ShowChanges | NewEditor => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else {
                    c.files_reason
                }
            }
            DiffThisFile => {
                (!c.file_tab && !c.diff_tab).then_some("Open a file in the editor first")
            }
            ToggleMarkdownRead => (!c.readable_tab).then_some("Open a Markdown or SVG file first"),
            NextChange | PreviousChange => {
                (!c.file_tab).then_some("Open a file in the editor first")
            }
            OpenFile => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else {
                    c.files_reason.or(c.file_search_reason)
                }
            }
            GitFetch | SwitchBranch | CreateBranch => c.git_reason,
            GitPull => c.git_reason.or(c.pull_reason),
            GitPush => c.git_reason.or(c.push_reason),
            RecoverUnsavedEdits => (!c.has_pane).then_some("Select a pane first"),
            OpenChat | OpenChatWith(_) => {
                if !c.has_pane {
                    Some("Select a pane first")
                } else {
                    c.chat_reason
                }
            }
            ExportThread => (!c.chat_thread).then_some("Focus a chat that has a message first"),
            Copy => (!c.has_selection).then_some("Select terminal text to copy"),
            SendSelectionToChat => (!c.has_selection).then_some("Select terminal text to send"),
            Paste | SelectAll | ClearScrollback if c.content_pane => Some(CONTENT_PANE_REASON),
            Paste => {
                if !c.has_pane
                    || c.surface_status != Some(SurfaceStatus::Running)
                    || !c.terminal_available
                {
                    Some("The focused terminal is not ready for input")
                } else {
                    (!c.can_paste).then_some("Clipboard text is unavailable or paste is disabled")
                }
            }
            SelectAll | ClearScrollback => {
                (!c.has_pane || !c.terminal_available).then_some("No terminal text is available")
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ShortcutKey<'a> {
    pub key: &'a str,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub command: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputOwner {
    Terminal,
    /// A content pane itself (its folder, Changes list or diff), not a text field in it.
    Content,
    /// A content pane's code editor, or its search field.
    Editor,
    Palette,
    Menu,
    ThemePicker,
    TextField,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRoute {
    /// Forward to the existing terminal encoder/native composed-text path.
    Terminal,
    /// Leave to the focused code editor's own bindings and text input.
    Editor,
    /// The focused palette, menu, picker, or text field owns this event.
    Owned,
    Command(Command),
    /// Consume a recognized disabled shortcut; never leak it to the shell.
    Disabled(Command, &'static str),
}

fn route_command(command: Command, context: &CommandContext) -> KeyRoute {
    match command.disabled_reason(context) {
        Some(reason) => KeyRoute::Disabled(command, reason),
        None => KeyRoute::Command(command),
    }
}

/// Explicit user bindings take precedence over defaults and selection-aware Ctrl+C.
/// Empty overrides unbind commands. Resolve collisions in stable registry order,
/// never HashMap iteration order. Focused overlays own all their keyboard input.
/// A code editor keeps every Compi shortcut except its own text clipboard and
/// selection, and receives every other key.
pub fn resolve_key(
    platform: Platform,
    key: ShortcutKey<'_>,
    owner: InputOwner,
    context: &CommandContext,
    overrides: &HashMap<String, String>,
) -> KeyRoute {
    match owner {
        // Change navigation and Edit / Read / Diff are the editor's; a terminal keeps those
        // keys (Ctrl+E is the shell's end of line). On Windows and Linux it keeps Ctrl+P
        // too (the shell's previous command) unless Find file in project was rebound.
        InputOwner::Terminal => match resolve_terminal_key(platform, key, context, overrides) {
            KeyRoute::Command(
                Command::NextChange
                | Command::PreviousChange
                | Command::DiffThisFile
                | Command::ToggleMarkdownRead,
            )
            | KeyRoute::Disabled(
                Command::NextChange
                | Command::PreviousChange
                | Command::DiffThisFile
                | Command::ToggleMarkdownRead,
                _,
            ) => KeyRoute::Terminal,
            KeyRoute::Command(Command::FindProjectFile)
            | KeyRoute::Disabled(Command::FindProjectFile, _)
                if platform != Platform::Mac && !overrides.contains_key("find_project_file") =>
            {
                KeyRoute::Terminal
            }
            route => route,
        },
        InputOwner::Content => resolve_terminal_key(platform, key, context, overrides),
        InputOwner::Editor => match resolve_terminal_key(platform, key, context, overrides) {
            KeyRoute::Command(Command::Copy | Command::Paste | Command::SelectAll)
            | KeyRoute::Disabled(Command::Copy | Command::Paste | Command::SelectAll, _)
            | KeyRoute::Terminal => KeyRoute::Editor,
            route => route,
        },
        InputOwner::Palette
        | InputOwner::Menu
        | InputOwner::ThemePicker
        | InputOwner::TextField => KeyRoute::Owned,
    }
}

fn resolve_terminal_key(
    platform: Platform,
    key: ShortcutKey<'_>,
    context: &CommandContext,
    overrides: &HashMap<String, String>,
) -> KeyRoute {
    for spec in REGISTRY.iter() {
        if let Some(binding) = overrides.get(spec.id)
            && shortcut_matches(binding, key)
        {
            return route_command(spec.command, context);
        }
    }
    if platform == Platform::Windows
        && key.control
        && key.shift
        && !key.alt
        && !key.command
        && key.key.eq_ignore_ascii_case("v")
        && !overrides.contains_key("paste")
    {
        return route_command(Command::Paste, context);
    }
    if platform == Platform::Windows
        && key.shift
        && !key.control
        && !key.alt
        && !key.command
        && key.key.eq_ignore_ascii_case("insert")
        && !overrides.contains_key("paste")
    {
        return route_command(Command::Paste, context);
    }
    if platform == Platform::Windows
        && key.control
        && !key.shift
        && !key.alt
        && !key.command
        && key.key.eq_ignore_ascii_case("insert")
        && context.has_selection
        && !overrides.contains_key("copy")
    {
        return route_command(Command::Copy, context);
    }

    if platform == Platform::Windows
        && key.control
        && !key.shift
        && !key.alt
        && !key.command
        && key.key.eq_ignore_ascii_case("c")
    {
        return if context.has_selection && !overrides.contains_key("copy") {
            route_command(Command::Copy, context)
        } else {
            KeyRoute::Terminal
        };
    }
    // Ctrl+= zooms in like browsers and editors. GPUI may report the physical
    // key, with or without Shift, as equal or plus. Check overrides first
    // (above), including an unbound zoom.
    if platform == Platform::Windows
        && key.control
        && !key.alt
        && !key.command
        && !overrides.contains_key("zoom_in")
        && ["equal", "=", "plus", "+"]
            .iter()
            .any(|candidate| key.key.eq_ignore_ascii_case(candidate))
    {
        return route_command(Command::ZoomIn, context);
    }
    if platform == Platform::Windows && key.alt && !key.control && !key.command {
        let command = if key.key == "+"
            || (key.shift
                && ["plus", "equal", "="]
                    .iter()
                    .any(|candidate| key.key.eq_ignore_ascii_case(candidate)))
        {
            Some((Command::SplitRight, "split_right"))
        } else if key.key == "_"
            || (key.shift
                && ["minus", "-"]
                    .iter()
                    .any(|candidate| key.key.eq_ignore_ascii_case(candidate)))
        {
            Some((Command::SplitDown, "split_down"))
        } else if key.shift
            && (key.key.eq_ignore_ascii_case("left") || key.key.eq_ignore_ascii_case("up"))
        {
            Some((Command::ResizeSplitDecrease, "resize_split_decrease"))
        } else if key.shift
            && (key.key.eq_ignore_ascii_case("right") || key.key.eq_ignore_ascii_case("down"))
        {
            Some((Command::ResizeSplitIncrease, "resize_split_increase"))
        } else {
            None
        };
        if let Some((command, binding_id)) = command
            && !overrides.contains_key(binding_id)
        {
            return route_command(command, context);
        }
    }

    for spec in REGISTRY.iter() {
        if overrides.contains_key(spec.id) {
            continue;
        }
        if spec
            .shortcut(platform)
            .is_some_and(|binding| shortcut_matches(binding, key))
        {
            return route_command(spec.command, context);
        }
    }
    KeyRoute::Terminal
}

/// Accepts `cmd-shift-p` and `Ctrl+Shift+P`. Use `minus`, `equal`, or `plus`
/// for punctuation that is otherwise a separator. An empty binding disables it.
pub fn validate_shortcut(binding: &str) -> Result<(), &'static str> {
    if binding.trim().is_empty() {
        return Ok(());
    }
    parse_shortcut(binding).map(|_| ())
}

pub fn shortcut_matches(binding: &str, key: ShortcutKey<'_>) -> bool {
    let Ok(parsed) = parse_shortcut(binding) else {
        return false;
    };
    parsed.control == key.control
        && parsed.shift == key.shift
        && parsed.alt == key.alt
        && parsed.command == key.command
        && normalized_key(parsed.key).eq_ignore_ascii_case(normalized_key(key.key))
}

/// Whether `a` and `b` name the same keys, however each is written.
pub fn same_shortcut(a: &str, b: &str) -> bool {
    match (parse_shortcut(a), parse_shortcut(b)) {
        (Ok(a), Ok(b)) => {
            a.control == b.control
                && a.shift == b.shift
                && a.alt == b.alt
                && a.command == b.command
                && normalized_key(a.key).eq_ignore_ascii_case(normalized_key(b.key))
        }
        _ => false,
    }
}

/// Whether `binding` is Ctrl with a letter alone, a key shells and terminal programs
/// read (Ctrl+R, Ctrl+D): bound, it no longer reaches them.
pub fn terminal_reads(binding: &str) -> bool {
    parse_shortcut(binding).is_ok_and(|key| {
        key.control
            && !key.alt
            && !key.command
            && !key.shift
            && key.key.len() == 1
            && key.key.as_bytes()[0].is_ascii_alphabetic()
    })
}

/// The binding a recorded key press makes, in configuration syntax (`ctrl-shift-p`).
/// It needs Ctrl, Alt or Cmd, or a function key, so typing still reaches terminals
/// and editors.
pub fn recorded_binding(key: ShortcutKey<'_>) -> Result<String, &'static str> {
    let name = match key.key {
        "-" => "minus".to_owned(),
        "=" => "equal".to_owned(),
        "+" => "plus".to_owned(),
        " " => "space".to_owned(),
        other => other.to_ascii_lowercase(),
    };
    let function_key = name
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number));
    if !(key.control || key.alt || key.command || function_key) {
        return Err(if cfg!(target_os = "macos") {
            "Add Command, Control or Option, so typing still works"
        } else {
            "Add Ctrl or Alt, so typing still works"
        });
    }
    let mut binding = String::new();
    for (held, modifier) in [
        (key.control, "ctrl-"),
        (key.alt, "alt-"),
        (key.shift, "shift-"),
        (key.command, "cmd-"),
    ] {
        if held {
            binding.push_str(modifier);
        }
    }
    binding.push_str(&name);
    parse_shortcut(&binding).map_err(|_| "That key cannot be a shortcut")?;
    Ok(binding)
}

fn normalized_key(key: &str) -> &str {
    if key.eq_ignore_ascii_case("return") {
        return "enter";
    }
    if key.eq_ignore_ascii_case("esc") {
        return "escape";
    }
    match key {
        "-" => "minus",
        "=" => "equal",
        "+" => "plus",
        " " => "space",
        _ => key,
    }
}

fn parse_shortcut(binding: &str) -> Result<ShortcutKey<'_>, &'static str> {
    let mut parsed = ShortcutKey::default();
    let mut parts = binding.trim().split(['-', '+']).peekable();
    while let Some(part) = parts.next() {
        let part = part.trim();
        if part.is_empty() {
            return Err("Shortcut contains an empty key; use minus or plus for those keys");
        }
        if parts.peek().is_none() {
            if is_modifier(part) {
                return Err("Shortcut must end with a key, not a modifier");
            }
            if part.chars().count() != 1
                && ![
                    "enter",
                    "return",
                    "tab",
                    "space",
                    "escape",
                    "esc",
                    "backspace",
                    "delete",
                    "insert",
                    "home",
                    "end",
                    "pageup",
                    "pagedown",
                    "up",
                    "down",
                    "left",
                    "right",
                    "minus",
                    "equal",
                    "plus",
                    "f1",
                    "f2",
                    "f3",
                    "f4",
                    "f5",
                    "f6",
                    "f7",
                    "f8",
                    "f9",
                    "f10",
                    "f11",
                    "f12",
                    "f13",
                    "f14",
                    "f15",
                    "f16",
                    "f17",
                    "f18",
                    "f19",
                    "f20",
                    "f21",
                    "f22",
                    "f23",
                    "f24",
                ]
                .iter()
                .any(|name| part.eq_ignore_ascii_case(name))
            {
                return Err("Unknown shortcut key");
            }
            parsed.key = part;
            return Ok(parsed);
        }
        let field = if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
            &mut parsed.control
        } else if part.eq_ignore_ascii_case("cmd")
            || part.eq_ignore_ascii_case("command")
            || part.eq_ignore_ascii_case("super")
        {
            &mut parsed.command
        } else if part.eq_ignore_ascii_case("alt") || part.eq_ignore_ascii_case("option") {
            &mut parsed.alt
        } else if part.eq_ignore_ascii_case("shift") {
            &mut parsed.shift
        } else {
            return Err("Unknown shortcut modifier");
        };
        if *field {
            return Err("Shortcut repeats a modifier");
        }
        *field = true;
    }
    Err("Shortcut has no key")
}

fn is_modifier(part: &str) -> bool {
    [
        "ctrl", "control", "cmd", "command", "super", "alt", "option", "shift",
    ]
    .iter()
    .any(|name| part.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_catalog_has_fifty_commands_including_platform_only_defaults() {
        assert_eq!(
            REGISTRY
                .iter()
                .filter(|spec| spec.shortcut_editable())
                .count(),
            50
        );
        assert!(Command::OpenFile.spec().shortcut_editable());
    }

    #[test]
    fn configured_sidebar_shortcut_still_resolves_outside_the_editable_catalog() {
        let context = CommandContext {
            sidebar_cards: 1,
            ..ready()
        };
        let overrides = HashMap::from([("sidebar_card_1".to_owned(), "ctrl-alt-1".to_owned())]);
        assert!(!Command::SidebarCard1.spec().shortcut_editable());
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    alt: true,
                    ..ctrl("1")
                },
                InputOwner::Terminal,
                &context,
                &overrides,
            ),
            KeyRoute::Command(Command::SidebarCard1)
        );
    }

    #[test]
    fn local_restart_controls_do_not_offer_remote_shutdown() {
        let context = CommandContext {
            remote_target: true,
            ..ready()
        };
        assert!(Command::RestartDaemon.disabled_reason(&context).is_some());
        assert!(Command::Reconnect.disabled_reason(&context).is_none());
        assert!(Command::CheckForUpdates.disabled_reason(&context).is_none());
    }

    fn ready() -> CommandContext {
        CommandContext {
            connected: true,
            has_workspace: true,
            has_tab: true,
            has_pane: true,
            workspace_count: 1,
            tab_count: 2,
            shown_tab_count: 2,
            hidden_tab_count: 1,
            pane_count: 2,
            tab_pane_count: 2,
            tiled_pane_available: true,
            focus_left: true,
            focus_right: true,
            focus_up: true,
            focus_down: true,
            terminal_available: true,
            can_paste: true,
            surface_status: Some(SurfaceStatus::Running),
            structure: 3,
            current_structure: 3,
            ..CommandContext::default()
        }
    }
    fn ctrl(key: &str) -> ShortcutKey<'_> {
        ShortcutKey {
            key,
            control: true,
            ..ShortcutKey::default()
        }
    }

    #[test]
    fn windows_native_shortcuts_and_terminal_control_routing() {
        let mut context = ready();
        let bindings = HashMap::new();
        for key in ["t", "w", "a", "c", "d"] {
            assert_eq!(
                resolve_key(
                    Platform::Mac,
                    ctrl(key),
                    InputOwner::Terminal,
                    &context,
                    &bindings
                ),
                KeyRoute::Terminal
            );
        }
        for key in ["a", "c", "d"] {
            assert_eq!(
                resolve_key(
                    Platform::Windows,
                    ctrl(key),
                    InputOwner::Terminal,
                    &context,
                    &bindings
                ),
                KeyRoute::Terminal
            );
        }
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("t"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::NewTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("w"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::DetachTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("tab"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::NextTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("tab")
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::PreviousTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("t")
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::RestoreHiddenTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("v"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Paste)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("v")
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Paste)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    key: "insert",
                    shift: true,
                    ..ShortcutKey::default()
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Paste)
        );
        assert_eq!(
            resolve_key(
                Platform::Mac,
                ctrl("v"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Terminal
        );
        context.has_selection = true;
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("c"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Copy)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    key: "insert",
                    control: true,
                    ..ShortcutKey::default()
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Copy)
        );
        assert_eq!(
            resolve_key(
                Platform::Mac,
                ctrl("c"),
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Terminal
        );
        assert_eq!(
            resolve_key(
                Platform::Mac,
                ShortcutKey {
                    key: "c",
                    command: true,
                    ..ShortcutKey::default()
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Command(Command::Copy)
        );
        context.has_selection = false;
        assert!(matches!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("c")
                },
                InputOwner::Terminal,
                &context,
                &bindings
            ),
            KeyRoute::Disabled(Command::Copy, _)
        ));
    }

    #[test]
    fn windows_pane_shortcuts_follow_windows_terminal() {
        let context = ready();
        let bindings = HashMap::new();
        let route = |key| {
            resolve_key(
                Platform::Windows,
                key,
                InputOwner::Terminal,
                &context,
                &bindings,
            )
        };
        let alt = |key| ShortcutKey {
            key,
            alt: true,
            ..ShortcutKey::default()
        };
        let alt_shift = |key| ShortcutKey {
            shift: true,
            ..alt(key)
        };

        // GPUI encodes Shift into printable punctuation on Windows.
        assert_eq!(route(alt("+")), KeyRoute::Command(Command::SplitRight));
        assert_eq!(route(alt("_")), KeyRoute::Command(Command::SplitDown));
        assert_eq!(route(alt("=")), KeyRoute::Terminal);
        assert_eq!(route(alt("-")), KeyRoute::Terminal);
        assert_eq!(
            route(alt_shift("plus")),
            KeyRoute::Command(Command::SplitRight)
        );
        assert_eq!(
            route(alt_shift("minus")),
            KeyRoute::Command(Command::SplitDown)
        );
        assert_eq!(route(alt("left")), KeyRoute::Command(Command::FocusLeft));
        assert_eq!(route(alt("right")), KeyRoute::Command(Command::FocusRight));
        assert_eq!(route(alt("up")), KeyRoute::Command(Command::FocusUp));
        assert_eq!(route(alt("down")), KeyRoute::Command(Command::FocusDown));
        assert_eq!(
            route(alt_shift("left")),
            KeyRoute::Command(Command::ResizeSplitDecrease)
        );
        assert_eq!(
            route(alt_shift("up")),
            KeyRoute::Command(Command::ResizeSplitDecrease)
        );
        assert_eq!(
            route(alt_shift("right")),
            KeyRoute::Command(Command::ResizeSplitIncrease)
        );
        assert_eq!(
            route(alt_shift("down")),
            KeyRoute::Command(Command::ResizeSplitIncrease)
        );
        assert_eq!(
            route(ShortcutKey {
                key: "w",
                control: true,
                shift: true,
                ..ShortcutKey::default()
            }),
            KeyRoute::Command(Command::RemovePane)
        );
    }

    #[test]
    fn read_markdown_key_toggles_in_files_but_stays_with_the_shell() {
        let bindings = HashMap::new();
        let markdown = CommandContext {
            content_pane: true,
            file_tab: true,
            readable_tab: true,
            ..ready()
        };
        let route = |owner, context: &CommandContext| {
            resolve_key(Platform::Windows, ctrl("e"), owner, context, &bindings)
        };
        assert_eq!(route(InputOwner::Terminal, &markdown), KeyRoute::Terminal);
        for owner in [InputOwner::Editor, InputOwner::Content] {
            assert_eq!(
                route(owner, &markdown),
                KeyRoute::Command(Command::ToggleMarkdownRead)
            );
        }
        let other = CommandContext {
            readable_tab: false,
            ..markdown
        };
        assert!(matches!(
            route(InputOwner::Editor, &other),
            KeyRoute::Disabled(Command::ToggleMarkdownRead, _)
        ));
    }

    #[test]
    fn code_editor_keeps_compi_shortcuts_but_owns_text_editing_keys() {
        let mut context = CommandContext {
            content_pane: true,
            ..ready()
        };
        let bindings = HashMap::new();
        let route = |platform, key, context: &CommandContext| {
            resolve_key(platform, key, InputOwner::Editor, context, &bindings)
        };
        let ctrl_shift = |key| ShortcutKey {
            shift: true,
            ..ctrl(key)
        };
        let command = |key| ShortcutKey {
            key,
            command: true,
            ..ShortcutKey::default()
        };
        for key in ["a", "c", "v", "x", "z", "s", "f"] {
            assert_eq!(
                route(Platform::Windows, ctrl(key), &context),
                KeyRoute::Editor
            );
            assert_eq!(
                route(Platform::Mac, command(key), &context),
                KeyRoute::Editor
            );
        }
        context.has_selection = true;
        assert_eq!(
            route(Platform::Windows, ctrl("c"), &context),
            KeyRoute::Editor
        );
        assert_eq!(
            route(Platform::Windows, ctrl_shift("v"), &context),
            KeyRoute::Editor
        );
        assert_eq!(
            route(Platform::Windows, ctrl_shift("p"), &context),
            KeyRoute::Command(Command::OpenPalette)
        );
        assert_eq!(
            route(
                Platform::Windows,
                ShortcutKey {
                    key: "left",
                    alt: true,
                    shift: true,
                    ..ShortcutKey::default()
                },
                &context
            ),
            KeyRoute::Command(Command::ResizeSplitDecrease)
        );
        assert_eq!(
            route(
                Platform::Mac,
                ShortcutKey {
                    key: "up",
                    alt: true,
                    command: true,
                    ..ShortcutKey::default()
                },
                &context
            ),
            KeyRoute::Command(Command::FocusUp)
        );
    }

    #[test]
    fn overlay_and_explicit_override_precedence_is_deterministic() {
        let context = ready();
        let overrides = HashMap::from([
            ("new_tab".to_owned(), "ctrl-c".to_owned()),
            ("copy".to_owned(), "ctrl-shift-t".to_owned()),
        ]);
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("c"),
                InputOwner::Terminal,
                &context,
                &overrides
            ),
            KeyRoute::Command(Command::NewTab)
        );
        assert!(matches!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("t")
                },
                InputOwner::Terminal,
                &context,
                &overrides
            ),
            KeyRoute::Disabled(Command::Copy, _)
        ));
        for owner in [
            InputOwner::Palette,
            InputOwner::Menu,
            InputOwner::ThemePicker,
            InputOwner::TextField,
        ] {
            assert_eq!(
                resolve_key(Platform::Windows, ctrl("c"), owner, &context, &overrides),
                KeyRoute::Owned
            );
        }
        let overrides = HashMap::from([("new_tab".to_owned(), String::new())]);
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("t"),
                InputOwner::Terminal,
                &context,
                &overrides
            ),
            KeyRoute::Terminal
        );
    }

    #[test]
    fn windows_plus_zooms_while_comma_opens_settings() {
        let context = ready();
        let bindings = HashMap::new();
        let route = |key| {
            resolve_key(
                Platform::Windows,
                key,
                InputOwner::Terminal,
                &context,
                &bindings,
            )
        };

        // GPUI folds Shift into printable punctuation on Windows.
        assert_eq!(route(ctrl("+")), KeyRoute::Command(Command::ZoomIn));
        assert_eq!(route(ctrl("=")), KeyRoute::Command(Command::ZoomIn));
        assert_eq!(
            route(ShortcutKey {
                shift: true,
                ..ctrl("=")
            }),
            KeyRoute::Command(Command::ZoomIn)
        );
        assert_eq!(
            route(ShortcutKey {
                shift: true,
                ..ctrl("+")
            }),
            KeyRoute::Command(Command::ZoomIn)
        );
        assert_eq!(
            route(ShortcutKey {
                shift: true,
                ..ctrl("plus")
            }),
            KeyRoute::Command(Command::ZoomIn)
        );
        assert_eq!(route(ctrl("-")), KeyRoute::Command(Command::ZoomOut));
        assert_eq!(route(ctrl("0")), KeyRoute::Command(Command::ZoomReset));
        assert_eq!(route(ctrl(",")), KeyRoute::Command(Command::OpenSettings));
        let overrides = HashMap::from([
            ("new_tab".to_owned(), "ctrl-shift-equal".to_owned()),
            ("zoom_in".to_owned(), String::new()),
        ]);
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ShortcutKey {
                    shift: true,
                    ..ctrl("=")
                },
                InputOwner::Terminal,
                &context,
                &overrides,
            ),
            KeyRoute::Command(Command::NewTab)
        );
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("+"),
                InputOwner::Terminal,
                &context,
                &overrides,
            ),
            KeyRoute::Terminal
        );
    }
    #[test]
    fn displayed_shortcuts_follow_overrides_and_explicit_unbinding() {
        let spec = Command::SplitRight.spec();
        let mut overrides = HashMap::from([("split_right".to_owned(), "ctrl-alt-r".to_owned())]);
        assert_eq!(
            spec.configured_shortcut(Platform::Windows, &overrides),
            Some("ctrl-alt-r")
        );
        overrides.insert("split_right".to_owned(), String::new());
        assert_eq!(
            spec.configured_shortcut(Platform::Windows, &overrides),
            None
        );
        assert_eq!(
            spec.configured_shortcut(Platform::Windows, &HashMap::new()),
            spec.windows_shortcut
        );
    }

    #[test]
    fn stale_targets_and_lifecycle_prevent_unsafe_actions() {
        let mut context = ready();
        assert!(Command::EndSurface.disabled_reason(&context).is_none());
        assert!(Command::RestartSurface.disabled_reason(&context).is_some());
        context.surface_status = Some(SurfaceStatus::Lost);
        assert!(Command::EndSurface.disabled_reason(&context).is_some());
        assert!(Command::RestartSurface.disabled_reason(&context).is_none());
        context.current_structure += 1;
        assert!(Command::RestartSurface.disabled_reason(&context).is_some());
        assert!(Command::DetachTab.disabled_reason(&context).is_some());
        assert!(Command::OpenDiagnostics.disabled_reason(&context).is_none());
        context.structure = context.current_structure;
        context.split_right_reason = Some("Workspace overflow");
        assert!(Command::SplitRight.disabled_reason(&context).is_some());
        assert!(Command::SplitDown.disabled_reason(&context).is_none());
        context.has_pane = false;
        assert!(Command::SplitDown.disabled_reason(&context).is_some());
        context.daemon_restarting = true;
        assert!(Command::RestartDaemon.disabled_reason(&context).is_some());
        context.daemon_restarting = false;
        assert!(Command::RestartDaemon.disabled_reason(&context).is_none());
    }
    #[test]
    fn pane_zoom_preserves_restore_but_blocks_split_resizing() {
        let mut context = ready();
        assert!(Command::TogglePaneZoom.disabled_reason(&context).is_none());
        context.pane_zoomed = true;
        assert!(
            Command::ResizeSplitIncrease
                .disabled_reason(&context)
                .is_some()
        );
        assert!(Command::ResetSplitRatio.disabled_reason(&context).is_some());
        assert!(Command::TogglePaneZoom.disabled_reason(&context).is_none());
        context.pane_zoomed = false;
        context.pane_count = 1;
        assert!(Command::TogglePaneZoom.disabled_reason(&context).is_some());
    }

    #[test]
    fn floating_pane_blocks_split_mutations_but_keeps_detach_and_keyboard_moves() {
        let mut context = CommandContext {
            pane_floating: true,
            floating_count: 1,
            // The source tab still has its other pane tiled.
            pane_count: 1,
            ..ready()
        };
        for command in [
            Command::SplitRight,
            Command::SplitDown,
            Command::TogglePaneZoom,
            Command::ResizeSplitIncrease,
        ] {
            assert!(command.disabled_reason(&context).is_some(), "{command:?}");
        }
        assert!(Command::DetachPane.disabled_reason(&context).is_none());
        assert!(Command::TogglePaneFloat.disabled_reason(&context).is_none());
        assert!(
            Command::ToggleFloatingFocus
                .disabled_reason(&context)
                .is_none()
        );
        assert!(
            Command::NextFloatingPane
                .disabled_reason(&context)
                .is_some()
        );
        context.tiled_pane_available = false;
        assert!(
            Command::ToggleFloatingFocus
                .disabled_reason(&context)
                .is_some()
        );
        context.pane_floating = false;
        context.floating_count = crate::client_state::MAX_FLOATING;
        assert!(Command::TogglePaneFloat.disabled_reason(&context).is_some());
        assert!(
            Command::NextFloatingPane
                .disabled_reason(&context)
                .is_none()
        );
    }

    #[test]
    fn new_chat_needs_a_pane_with_a_known_folder() {
        let mut context = ready();
        assert!(Command::OpenChat.disabled_reason(&context).is_none());
        assert_eq!(Command::OpenChat.spec().id, "open_chat");
        assert_eq!(Command::OpenChat.spec().category(), CommandCategory::Panes);
        assert!(search("agent").any(|spec| spec.command == Command::OpenChat));
        assert!(search("claude").any(|spec| spec.command == Command::OpenChat));
        assert!(search("omp").any(|spec| spec.command == Command::OpenChat));
        assert!(search("codex").any(|spec| spec.command == Command::OpenChat));
        // Every agent has its own New chat with …, by a stable ID, right after New chat.
        let open_chat = REGISTRY
            .iter()
            .position(|spec| spec.command == Command::OpenChat)
            .unwrap();
        for (offset, agent) in ChatHarness::ALL.into_iter().enumerate() {
            let spec = &REGISTRY[open_chat + 1 + offset];
            assert_eq!(spec.command, Command::OpenChatWith(agent));
            assert_eq!(by_id(spec.id).unwrap().command, spec.command);
            assert_eq!(spec.category(), CommandCategory::Panes);
            assert!(search(agent.program()).any(|found| found.command == spec.command));
        }
        assert_eq!(
            Command::OpenChatWith(ChatHarness::Omp).spec().id,
            "open_chat_omp"
        );
        assert_eq!(
            Command::OpenChatWith(ChatHarness::Claude).spec().label,
            "New chat with Claude Code"
        );
        assert_eq!(
            Command::OpenChatWith(ChatHarness::Codex).spec().id,
            "open_chat_codex"
        );
        assert!(
            search("openai").any(|spec| spec.command == Command::OpenChatWith(ChatHarness::Codex))
        );
        context.chat_reason = Some("no folder");
        assert_eq!(
            Command::OpenChat.disabled_reason(&context),
            Some("no folder")
        );
        context.has_pane = false;
        assert_eq!(
            Command::OpenChat.disabled_reason(&context),
            Some("Select a pane first")
        );
        context.connected = false;
        assert_eq!(
            Command::OpenChat.disabled_reason(&context),
            Some("Reconnect to the server first")
        );
        assert_eq!(
            Command::OpenChatWith(ChatHarness::Codex).disabled_reason(&context),
            Some("Reconnect to the server first")
        );
    }

    #[test]
    fn file_commands_need_a_pane_with_a_known_folder() {
        let mut context = ready();
        for command in [Command::ShowFiles, Command::OpenFile, Command::NewEditor] {
            assert!(command.disabled_reason(&context).is_none(), "{command:?}");
        }
        context.file_search_reason = Some("no search");
        assert_eq!(
            Command::OpenFile.disabled_reason(&context),
            Some("no search")
        );
        assert!(Command::ShowFiles.disabled_reason(&context).is_none());
        context.files_reason = Some("no folder");
        for command in [Command::ShowFiles, Command::OpenFile, Command::NewEditor] {
            assert_eq!(command.disabled_reason(&context), Some("no folder"));
        }
        context.has_pane = false;
        assert!(Command::ShowFiles.disabled_reason(&context).is_some());
        context.connected = false;
        assert_eq!(
            Command::OpenFile.disabled_reason(&context),
            Some("Reconnect to the server first")
        );
        assert_eq!(
            search("open file").next().map(|spec| spec.command),
            Some(Command::OpenFile)
        );
        assert!(search("quick open").any(|spec| spec.command == Command::OpenFile));
    }

    #[test]
    fn ctrl_digits_go_to_sidebar_cards_from_a_terminal_too() {
        let context = CommandContext {
            sidebar_cards: 3,
            ..ready()
        };
        let bindings = HashMap::new();
        let route = |platform, key, owner| resolve_key(platform, key, owner, &context, &bindings);
        let cmd = |key| ShortcutKey {
            key,
            command: true,
            ..ShortcutKey::default()
        };
        // Terminals send nothing useful for Ctrl+digit, so the shortcut works everywhere.
        for owner in [
            InputOwner::Terminal,
            InputOwner::Content,
            InputOwner::Editor,
        ] {
            assert_eq!(
                route(Platform::Windows, ctrl("1"), owner),
                KeyRoute::Command(Command::SidebarCard1)
            );
            assert_eq!(
                route(Platform::Linux, ctrl("3"), owner),
                KeyRoute::Command(Command::SidebarCard3)
            );
            assert_eq!(
                route(Platform::Mac, cmd("2"), owner),
                KeyRoute::Command(Command::SidebarCard2)
            );
        }
        // Past the last card the key is still Compi's, never the shell's.
        assert!(matches!(
            route(Platform::Windows, ctrl("4"), InputOwner::Terminal),
            KeyRoute::Disabled(Command::SidebarCard4, _)
        ));
        // Ctrl+digit on a Mac stays with the terminal; text fields keep their keys.
        assert_eq!(
            route(Platform::Mac, ctrl("1"), InputOwner::Terminal),
            KeyRoute::Terminal
        );
        assert_eq!(
            route(Platform::Windows, ctrl("1"), InputOwner::TextField),
            KeyRoute::Owned
        );
        assert_eq!(
            (1..=9)
                .map(|number| commands_for_card(number).sidebar_card())
                .collect::<Vec<_>>(),
            (1..=9).map(Some).collect::<Vec<_>>()
        );
    }

    fn commands_for_card(number: usize) -> Command {
        by_id(&format!("sidebar_card_{number}"))
            .expect("every card number has a command")
            .command
    }

    #[test]
    fn ctrl_p_finds_project_files_except_in_a_terminal_on_windows_and_linux() {
        let context = ready();
        let bindings = HashMap::new();
        let route = |platform, key, owner, bindings: &HashMap<String, String>| {
            resolve_key(platform, key, owner, &context, bindings)
        };
        let find = KeyRoute::Command(Command::FindProjectFile);
        for platform in [Platform::Windows, Platform::Linux] {
            // A terminal keeps Ctrl+P, the shell's previous command.
            assert_eq!(
                route(platform, ctrl("p"), InputOwner::Terminal, &bindings),
                KeyRoute::Terminal
            );
            for owner in [InputOwner::Content, InputOwner::Editor] {
                assert_eq!(route(platform, ctrl("p"), owner, &bindings), find);
            }
            // Ctrl+Shift+O still opens a file from a terminal.
            assert_eq!(
                route(
                    platform,
                    ShortcutKey {
                        shift: true,
                        ..ctrl("o")
                    },
                    InputOwner::Terminal,
                    &bindings
                ),
                KeyRoute::Command(Command::OpenFile)
            );
        }
        // Cmd+P works everywhere on macOS.
        let cmd_p = ShortcutKey {
            key: "p",
            command: true,
            ..ShortcutKey::default()
        };
        for owner in [
            InputOwner::Terminal,
            InputOwner::Content,
            InputOwner::Editor,
        ] {
            assert_eq!(route(Platform::Mac, cmd_p, owner, &bindings), find);
        }
        // A binding of the user's own reaches the command in a terminal too.
        let rebound = HashMap::from([("find_project_file".to_owned(), "ctrl-alt-p".to_owned())]);
        let ctrl_alt_p = ShortcutKey {
            alt: true,
            ..ctrl("p")
        };
        assert_eq!(
            route(
                Platform::Windows,
                ctrl_alt_p,
                InputOwner::Terminal,
                &rebound
            ),
            find
        );
        assert_eq!(
            route(Platform::Windows, ctrl("p"), InputOwner::Terminal, &rebound),
            KeyRoute::Terminal
        );
        // Disconnected, Ctrl+P is the terminal's still.
        let offline = CommandContext {
            connected: false,
            ..ready()
        };
        assert_eq!(
            resolve_key(
                Platform::Windows,
                ctrl("p"),
                InputOwner::Terminal,
                &offline,
                &bindings
            ),
            KeyRoute::Terminal
        );
    }

    #[test]
    fn the_view_shortcut_flips_a_terminal_on_either_side_but_not_a_content_pane() {
        let bindings = HashMap::new();
        let shortcut = ShortcutKey {
            key: "e",
            shift: true,
            command: true,
            ..Default::default()
        };
        let route = |context: &CommandContext, owner| {
            resolve_key(Platform::Mac, shortcut, owner, context, &bindings)
        };
        // A terminal showing its shell, with or without a view.
        let mut context = ready();
        assert!(Command::BrowseFiles.disabled_reason(&context).is_none());
        context.pane_view = true;
        assert_eq!(
            route(&context, InputOwner::Terminal),
            KeyRoute::Command(Command::BrowseFiles)
        );
        // The same terminal showing its view: the view, or its editor, has the keys.
        context.content_pane = true;
        for owner in [InputOwner::Content, InputOwner::Editor] {
            assert_eq!(
                route(&context, owner),
                KeyRoute::Command(Command::BrowseFiles)
            );
        }
        // A content pane has no shell to flip to.
        context.pane_view = false;
        assert_eq!(
            route(&context, InputOwner::Content),
            KeyRoute::Disabled(Command::BrowseFiles, CONTENT_PANE_REASON)
        );
    }

    #[test]
    fn query_words_and_shortcut_parser_accept_useful_inputs_not_typos() {
        assert!(search("terminal hidden").any(|spec| spec.command == Command::RestoreHiddenTab));
        assert!(!Command::NewTab.spec().matches_query("workspace remove"));
        assert!(search("opacity").any(|spec| spec.command == Command::OpenQuickAppearance));
        assert!(search("appearance settings").any(|spec| spec.command == Command::OpenSettings));
        for query in [
            "processes",
            "activity monitor",
            "task manager",
            "resources",
            "top",
            "cpu memory",
            "kill",
        ] {
            assert!(
                search(query).any(|spec| spec.command == Command::OpenMonitor),
                "{query}"
            );
        }
        assert_eq!(Command::OpenMonitor.spec().shortcut(Platform::Mac), None);
        assert_eq!(
            Command::RestartDaemon.spec().category(),
            CommandCategory::System
        );
        assert!(shortcut_matches(
            "Ctrl+Shift+P",
            ShortcutKey {
                shift: true,
                ..ctrl("p")
            }
        ));
        assert!(validate_shortcut("ctrl-ctrl-p").is_err());
        assert!(validate_shortcut("control-shfit-p").is_err());
        assert!(validate_shortcut("cmd-unknownkey").is_err());
        assert!(validate_shortcut("cmd-shift").is_err());
    }

    #[test]
    fn a_recorded_key_saves_a_binding_that_matches_it_again() {
        let pressed = [
            ShortcutKey {
                shift: true,
                ..ctrl("P")
            },
            ctrl("-"),
            ctrl("="),
            ShortcutKey {
                alt: true,
                ..ctrl("+")
            },
            ShortcutKey {
                key: "space",
                command: true,
                ..ShortcutKey::default()
            },
            ShortcutKey {
                key: "f5",
                ..ShortcutKey::default()
            },
        ];
        for key in pressed {
            let binding = recorded_binding(key).unwrap();
            assert!(validate_shortcut(&binding).is_ok(), "{binding}");
            assert!(shortcut_matches(&binding, key), "{binding}");
        }
        assert_eq!(
            recorded_binding(ShortcutKey {
                shift: true,
                ..ctrl("-")
            })
            .as_deref(),
            Ok("ctrl-shift-minus")
        );
        // Plain and Shift-only keys are typing, not shortcuts.
        for key in ["a", "enter", "f25"] {
            assert!(
                recorded_binding(ShortcutKey {
                    key,
                    shift: true,
                    ..ShortcutKey::default()
                })
                .is_err()
            );
        }
        assert!(recorded_binding(ctrl("capslock")).is_err());
        assert!(same_shortcut("Ctrl+Shift+Return", "shift-ctrl-enter"));
        assert!(same_shortcut("cmd-equal", "cmd-="));
        assert!(!same_shortcut("ctrl-t", "ctrl-shift-t"));
    }
}
