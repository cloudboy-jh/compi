//! Menus at the pointer. A right-click opens a menu for what was clicked: a terminal,
//! a floating pane's title, the header, a pane in a content pane; a pane's grip ⋯
//! opens its pane menu. They are Kit popup menus (`controls::context_menu`).
//!
//! Every pane menu lists the same pane actions in the same order ([`PaneAction`]):
//! Focus (where the pane is not focused), Show terminal / Show Files, Settings or
//! Monitor (a terminal's view, whichever side is hidden), Move to new tab, Move to its
//! own pane (a terminal's view), Float or Dock pane, End process… (terminals; it always
//! asks first), Close Files / Settings / Monitor (a terminal's view) and Close pane.
//!
//! The tab menu lists the tab's actions, its group's (Add to group › and Remove from
//! group), then a Panes group: one row per pane that focuses it, a × that closes it
//! in one click while the menu stays open, and a › submenu of its pane actions.
//! Kit's popup menu cannot keep itself open or tell which row the keyboard is on, so
//! this one menu is drawn with Compi rows in the menu's look (`controls::menu_surface`).
use super::*;
use crate::gui::controls::{IconName, MenuEntry, menu_item};
use compi_protocol::{ContentTab, PaneContent};
use gpui::{Anchor, Hsla, Keystroke, anchored, deferred};
use gpui_component::ActiveTheme as _;

/// What a pane menu does to its pane, in the order every pane menu lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gui) enum PaneAction {
    Focus,
    /// Show terminal while a terminal shows its view; Show Files, Settings or Monitor
    /// while it shows its shell with a view behind it.
    ShowSide,
    MoveToNewTab,
    /// A terminal's view into a pane of its own beside the terminal.
    MoveToOwnPane,
    /// Float pane, or Dock pane for a floating one.
    Float,
    /// End process…, for terminals; it asks first.
    EndProcess,
    /// Close Files, Settings or Monitor: a terminal's view goes, its shell stays.
    CloseView,
    Close,
}

impl PaneAction {
    const ALL: [Self; 8] = [
        Self::Focus,
        Self::ShowSide,
        Self::MoveToNewTab,
        Self::MoveToOwnPane,
        Self::Float,
        Self::EndProcess,
        Self::CloseView,
        Self::Close,
    ];

    /// The command that does the same to the focused pane, for its shortcut hint.
    fn command(self) -> Option<Command> {
        match self {
            Self::Focus | Self::MoveToOwnPane | Self::CloseView => None,
            Self::ShowSide => Some(Command::BrowseFiles),
            Self::MoveToNewTab => Some(Command::DetachPane),
            Self::Float => Some(Command::TogglePaneFloat),
            Self::EndProcess => Some(Command::EndSurface),
            Self::Close => Some(Command::RemovePane),
        }
    }

    fn label(self, facts: &PaneFacts) -> &'static str {
        match self {
            Self::Focus => "Focus",
            Self::ShowSide if facts.view_shown => "Show terminal",
            Self::ShowSide => match facts.view {
                Some("Settings") => "Show Settings",
                Some("Monitor") => "Show Monitor",
                Some("Review") => "Show Review",
                Some("Browser") => "Show Browser",
                _ => "Show Files",
            },
            Self::MoveToNewTab => "Move to new tab",
            Self::MoveToOwnPane => "Move to its own pane",
            Self::Float if facts.floating => "Dock pane",
            Self::Float => "Float pane",
            Self::EndProcess => "End process…",
            Self::CloseView => match facts.view {
                Some("Settings") => "Close Settings",
                Some("Monitor") => "Close Monitor",
                Some("Review") => "Close Review",
                Some("Browser") => "Close Browser",
                _ => "Close Files",
            },
            Self::Close => "Close pane",
        }
    }

    fn icon(self, facts: &PaneFacts) -> IconName {
        match self {
            Self::Focus => IconName::Eye,
            Self::ShowSide if facts.view_shown => IconName::SquareTerminal,
            Self::ShowSide => match facts.view {
                Some("Settings") => IconName::Settings,
                Some("Monitor") => IconName::Gauge,
                Some("Review") => IconName::GitCommitHorizontal,
                Some("Browser") => IconName::Globe,
                _ => IconName::Folder,
            },
            Self::MoveToNewTab => IconName::MoveRight,
            Self::MoveToOwnPane => IconName::Columns2,
            Self::Float => IconName::Monitor,
            Self::EndProcess => IconName::Square,
            Self::CloseView | Self::Close => IconName::X,
        }
    }
}

/// What decides a pane's actions.
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct PaneFacts {
    /// Panes in its tab.
    panes: usize,
    floating: bool,
    /// As many panes float as may.
    floats_full: bool,
    /// For a terminal, whether its process runs; `None` for a content pane.
    running: Option<bool>,
    /// What a terminal's view shows ([`super::views::view_label`]); `None` without one.
    view: Option<&'static str>,
    /// The view shows, in place of the shell.
    view_shown: bool,
    /// Why the view cannot move to its own pane now.
    view_busy: Option<&'static str>,
}

/// The pane actions a menu lists for a pane, each with why it is unavailable: Focus
/// only when the pane is not `focused`, End process… only for a terminal, the view's
/// actions only for a terminal carrying one.
fn pane_actions(
    facts: &PaneFacts,
    focused: bool,
) -> impl Iterator<Item = (PaneAction, Option<&'static str>)> + '_ {
    PaneAction::ALL
        .into_iter()
        .filter(move |action| match action {
            PaneAction::Focus => !focused,
            PaneAction::EndProcess => facts.running.is_some(),
            PaneAction::ShowSide | PaneAction::MoveToOwnPane | PaneAction::CloseView => {
                facts.view.is_some()
            }
            _ => true,
        })
        .map(|action| (action, pane_action_reason(action, facts)))
}

fn pane_action_reason(action: PaneAction, facts: &PaneFacts) -> Option<&'static str> {
    match action {
        PaneAction::MoveToNewTab if facts.panes < 2 => Some("The tab has only one pane"),
        PaneAction::Float if !facts.floating && facts.floats_full => {
            Some("Dock a floating pane first")
        }
        PaneAction::EndProcess if facts.running != Some(true) => Some("The process is not running"),
        PaneAction::MoveToOwnPane if facts.floating => Some("Dock this pane first"),
        PaneAction::MoveToOwnPane => facts.view_busy,
        _ => None,
    }
}

/// The tab menu's own actions, in groups; they act on the menu's tab.
const TAB_COMMANDS: [&[(Command, &str)]; 3] = [
    &[
        (Command::NewTab, "New tab"),
        (Command::RenameTab, "Rename tab"),
    ],
    &[
        (Command::SplitRight, "Split right"),
        (Command::SplitDown, "Split down"),
        (Command::RestoreArrangement, "Restore previous arrangement"),
    ],
    &[
        (Command::MoveTabToNewWindow, "Move to new window"),
        (Command::DetachTab, "Hide tab"),
        (Command::RemoveTab, "Close tab"),
    ],
];

/// The open tab menu.
pub(in crate::gui) struct TabMenu {
    tab_id: TabId,
    position: Point<Pixels>,
    focus: FocusHandle,
    /// Where the keyboard was before the menu took it.
    previous_focus: Option<FocusHandle>,
    /// The row the keyboard is on, lit like a hovered row.
    highlight: Option<TabMenuRow>,
    /// The open › submenu and the row the keyboard is on in it.
    submenu: Option<TabSubmenu>,
    /// It fades out, closed, until it goes.
    closing: bool,
}

/// A row of the tab menu that can be picked.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TabMenuRow {
    Command(Command),
    /// Add to group ›.
    AddToGroup,
    Pane(PaneId),
}

/// A › submenu of the tab menu.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TabSubmenu {
    /// A pane row's pane actions.
    Pane(PaneId, Option<PaneAction>),
    /// Add to group's: New group…, then the workspace's other groups.
    Groups(Option<GroupPick>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GroupPick {
    New,
    Join(compi_protocol::TabGroupId),
}

impl CompiApp {
    /// The tab holding `pane_id`, and what decides the pane's actions.
    fn pane_facts(&self, pane_id: &PaneId) -> Option<(TabId, PaneFacts)> {
        let workspace = self.workspace.as_ref()?;
        let tab = workspace
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find(|tab| layout_contains_pane(&tab.layout, pane_id))?;
        let mut leaves = Vec::new();
        collect_leaves(&tab.layout, &mut leaves);
        let surface = leaves
            .iter()
            .find(|(id, _)| id == pane_id)
            .and_then(|(_, surface)| surface.as_ref());
        let running = surface.map(|surface| {
            workspace.surface(surface).is_some_and(|surface| {
                matches!(
                    surface.status,
                    SurfaceStatus::Running | SurfaceStatus::Starting
                )
            })
        });
        let view = leaf_node(&tab.layout, pane_id).and_then(LayoutNode::view);
        let view_shown = view.is_some_and(|view| view.side == compi_protocol::PaneSide::View);
        let view = view.map(|view| super::views::view_label(&view.content));
        Some((
            tab.id.clone(),
            PaneFacts {
                panes: leaves.len(),
                floating: self.state.is_floating(pane_id),
                floats_full: self.state.floating.len() >= crate::client_state::MAX_FLOATING,
                running,
                view,
                view_shown,
                view_busy: view.and_then(|_| self.content_busy(pane_id)),
            },
        ))
    }

    /// The title of a pane's × : Close pane, with its shortcut when the pane is the
    /// focused one, which is what the shortcut closes.
    pub(super) fn close_pane_title(&self, pane_id: &PaneId) -> String {
        match (self.focused_pane() == Some(pane_id))
            .then(|| self.configured_shortcut(Command::RemovePane))
            .flatten()
        {
            Some(shortcut) => format!("Close pane · {}", controls::key_label(shortcut)),
            None => "Close pane".to_owned(),
        }
    }

    /// The pane action set as a "Pane" submenu, after a row's own actions.
    pub(super) fn pane_submenu(&self, pane_id: &PaneId, cx: &Context<Self>) -> MenuEntry {
        controls::submenu_with_icon(
            IconName::Columns2,
            "Pane",
            self.pane_action_entries(pane_id, cx),
        )
    }

    /// The pane action set for `pane_id` as menu entries, after its paths to copy;
    /// shortcut hints show when the pane is the focused one, which is what a shortcut
    /// acts on.
    pub(super) fn pane_action_entries(
        &self,
        pane_id: &PaneId,
        cx: &Context<Self>,
    ) -> Vec<MenuEntry> {
        let Some((_, facts)) = self.pane_facts(pane_id) else {
            return Vec::new();
        };
        let focused = self.focused_pane() == Some(pane_id);
        let copies = self.pane_paths(pane_id, &facts);
        let mut entries: Vec<MenuEntry> = copies
            .iter()
            .map(|(label, path)| {
                let path = path.clone();
                menu_item(*label, move |_, _, cx: &mut App| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
                })
                .icon(IconName::Copy)
                .into()
            })
            .collect();
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.extend(pane_actions(&facts, focused).map(|(action, reason)| {
            let pane_id = pane_id.clone();
            menu_item(
                action.label(&facts),
                cx.listener(move |this, _, window, cx| {
                    this.run_pane_action(&pane_id, action, window, cx);
                }),
            )
            .icon(action.icon(&facts))
            .key(
                action
                    .command()
                    .filter(|_| focused)
                    .and_then(|command| self.configured_shortcut(command)),
            )
            .disabled_because(reason)
            .into()
        }));
        entries
    }

    /// The paths a pane's menu copies: a terminal's current folder, and what its view or
    /// a content pane shows (the open file, else the folder; a chat's folder).
    fn pane_paths(&self, pane_id: &PaneId, facts: &PaneFacts) -> Vec<(&'static str, String)> {
        let mut paths = Vec::new();
        if facts.running.is_some()
            && let Ok((_, folder)) = self.shell_folder(pane_id)
        {
            paths.push(("Copy terminal path", folder));
        }
        let shown = self
            .workspace
            .as_ref()
            .and_then(|workspace| content::find_pane_content(workspace, pane_id))
            .and_then(|content| match content {
                PaneContent::Files(folder) => Some(match &folder.active {
                    Some(ContentTab::File { path, .. }) => path.clone(),
                    None => folder.root.clone(),
                }),
                PaneContent::Chat(chat) => Some(chat.folder.clone()),
                PaneContent::Settings(_)
                | PaneContent::Monitor(_)
                | PaneContent::Browser(_)
                | PaneContent::Review(_) => None,
            });
        if let Some(path) = shown
            && paths.iter().all(|(_, copied)| *copied != path)
        {
            paths.push(("Copy pane path", path));
        }
        paths
    }

    /// Does `action` to `pane_id`, wherever the pane is.
    pub(super) fn run_pane_action(
        &mut self,
        pane_id: &PaneId,
        action: PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tab_id, facts)) = self.pane_facts(pane_id) else {
            self.global_error = Some("This pane is no longer open".into());
            cx.notify();
            return;
        };
        if let Some(reason) = pane_action_reason(action, &facts) {
            self.global_error = Some(reason.into());
            cx.notify();
            return;
        }
        match action {
            PaneAction::Focus | PaneAction::ShowSide => {
                if self.selected_tab().is_none_or(|tab| tab.id != tab_id) {
                    self.select_terminal(tab_id, false);
                    self.rebuild_layout(window, true);
                }
                self.focus_pane(pane_id.clone());
                if action == PaneAction::ShowSide {
                    self.set_pane_side(
                        pane_id,
                        if facts.view_shown {
                            compi_protocol::PaneSide::Terminal
                        } else {
                            compi_protocol::PaneSide::View
                        },
                    );
                }
            }
            PaneAction::MoveToNewTab => self.mutate(
                WorkspaceMutation::DetachPane {
                    pane_id: pane_id.clone(),
                },
                true,
            ),
            PaneAction::Float if facts.floating => self.dock_pane(pane_id),
            PaneAction::Float => self.float_pane(pane_id.clone()),
            PaneAction::EndProcess => self.end_process(pane_id),
            PaneAction::MoveToOwnPane => {
                if !facts.floating && self.selected_tab().is_none_or(|tab| tab.id != tab_id) {
                    self.select_terminal(tab_id, false);
                    self.rebuild_layout(window, true);
                }
                self.move_view_to_own_pane(pane_id);
            }
            PaneAction::CloseView => self.close_view(pane_id, window, cx),
            PaneAction::Close => self.close_pane(pane_id, window, cx),
        }
        window.focus(&self.focus_handle, cx);
        self.rebuild_layout(window, true);
        cx.notify();
    }

    /// Close pane: a terminal ends its process tree (asking first only with "Confirm
    /// before closing"), and a chat in it or in a content pane ends with it; a content
    /// pane asks only about unsaved edits. A tab's last pane closes the tab.
    pub(super) fn close_pane(
        &mut self,
        pane_id: &PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tab_id, facts)) = self.pane_facts(pane_id) else {
            return;
        };
        let pane_id = pane_id.clone();
        if facts.panes < 2 {
            self.close_work(
                WorkspaceMutation::RemoveTab { tab_id },
                "Close this tab and end every process in its panes?",
                "Close tab",
                window,
                cx,
            );
        } else if facts.running.is_none() {
            // No process ends; only unsaved edits would be lost.
            self.remove_work(WorkspaceMutation::RemovePane { pane_id }, window, cx);
        } else {
            self.close_work(
                WorkspaceMutation::RemovePane { pane_id },
                "Close this pane and end its process tree?",
                "Close pane",
                window,
                cx,
            );
        }
    }

    /// End process…: always asks, with End process focused. The pane stays, showing
    /// the final screen.
    pub(super) fn end_process(&mut self, pane_id: &PaneId) {
        let Some(surface) = self.workspace.as_ref().and_then(|workspace| {
            let mut leaves = Vec::new();
            for tab in workspace.sessions.iter().flat_map(|session| &session.tabs) {
                collect_leaves(&tab.layout, &mut leaves);
            }
            let (_, surface) = leaves.into_iter().find(|(id, _)| id == pane_id)?;
            workspace.surface(&surface?).cloned()
        }) else {
            return;
        };
        self.confirm_removal(
            WorkspaceMutation::EndSurface {
                surface_id: surface.id,
                expected_lifetime: surface.process_lifetime_id,
            },
            "End this terminal's process and its child processes? The pane stays open with its final screen.",
            "End process",
        );
        self.overlay_focus = 1;
    }

    /// Opens `entries` as a menu with its `anchor` corner at `position`; any other
    /// popup or menu closes.
    pub(super) fn open_menu(
        &mut self,
        position: Point<Pixels>,
        anchor: Anchor,
        entries: Vec<MenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.popup = None;
        self.close_tab_menu(window, cx);
        self.context_menu = Some(controls::context_menu(
            position,
            anchor,
            entries,
            window,
            cx,
            |this, menu, _, cx| {
                let Some(open) = this.context_menu.as_mut().filter(|open| open.is(menu)) else {
                    return;
                };
                if motion::reduced() {
                    this.context_menu = None;
                } else {
                    // It fades out, then goes, unless another menu took its place.
                    open.close();
                    let menu = menu.clone();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(motion::overlay_out()).await;
                        this.update(cx, |this, cx| {
                            if this
                                .context_menu
                                .as_ref()
                                .is_some_and(|open| open.is(&menu))
                            {
                                this.context_menu = None;
                                cx.notify();
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// A menu row running `command` as the palette would.
    fn command_entry(
        &self,
        command: Command,
        label: &'static str,
        context: &commands::CommandContext,
        cx: &Context<Self>,
    ) -> MenuEntry {
        menu_item(
            label,
            cx.listener(move |this, _, window, cx| {
                this.execute(command, window, cx);
            }),
        )
        .key(self.configured_shortcut(command))
        .disabled_because(command.disabled_reason(context))
        .into()
    }

    /// Right-click on a terminal: clipboard, splits, then the pane actions. The
    /// terminal takes focus first, as a click would.
    pub(super) fn open_terminal_menu(
        &mut self,
        pane_id: &PaneId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.focus_pane(pane_id.clone());
        let context = self.command_context(cx);
        let mut entries = vec![
            self.command_entry(Command::Copy, "Copy", &context, cx),
            self.command_entry(Command::SendSelectionToChat, "Send to chat", &context, cx),
            self.command_entry(Command::Paste, "Paste", &context, cx),
            MenuEntry::Separator,
            self.command_entry(Command::SplitRight, "Split right", &context, cx),
            self.command_entry(Command::SplitDown, "Split down", &context, cx),
            MenuEntry::Separator,
        ];
        entries.extend(self.pane_action_entries(pane_id, cx));
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// The pane actions alone: a floating pane's title, a pane's grip, a content
    /// pane outside its rows.
    pub(super) fn open_pane_menu(
        &mut self,
        pane_id: &PaneId,
        position: Point<Pixels>,
        anchor: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.pane_action_entries(pane_id, cx);
        self.open_menu(position, anchor, entries, window, cx);
    }

    /// Right-click on empty header space.
    pub(super) fn open_header_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.command_context(cx);
        let entries = vec![
            self.command_entry(Command::NewThreadTab, "New thread tab", &context, cx),
            self.command_entry(Command::NewTerminalTab, "New terminal tab", &context, cx),
            self.command_entry(Command::CreateWorkspace, "New workspace", &context, cx),
            MenuEntry::Separator,
            self.command_entry(Command::SplitRight, "Split right", &context, cx),
            self.command_entry(Command::SplitDown, "Split down", &context, cx),
            MenuEntry::Separator,
            self.command_entry(Command::ToggleSidebar, "Toggle sidebar", &context, cx),
        ];
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// Right-click on the tab strip's +: a thread with the default agent or another
    /// installed one, or a terminal, whichever New tabs says + opens.
    pub(super) fn open_new_tab_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.command_context(cx);
        let reason = Command::NewThreadTab.disabled_reason(&context);
        let agents = match self.chat_scope() {
            Ok((environment, _)) => {
                self.want_agents(&environment, cx);
                self.installed_agents(&environment)
            }
            Err(_) => compi_protocol::chat::ChatHarness::ALL.to_vec(),
        };
        let with = agents.into_iter().map(|agent| {
            menu_item(
                agent.name(),
                cx.listener(move |this, _, _, cx| {
                    this.create_thread_tab(agent, cx);
                    cx.notify();
                }),
            )
            .disabled_because(reason)
            .into()
        });
        let entries = vec![
            self.command_entry(Command::NewThreadTab, "New thread tab", &context, cx),
            controls::submenu("New thread with", with.collect::<Vec<MenuEntry>>()),
            self.command_entry(Command::NewTerminalTab, "New terminal tab", &context, cx),
        ];
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
    }

    /// The narrow header's pane button: the split and zoom buttons it stands for,
    /// then the focused pane's actions, under the button.
    pub(super) fn open_header_pane_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.command_context(cx);
        let mut entries = vec![
            self.command_entry(Command::SplitRight, "Split right", &context, cx),
            self.command_entry(Command::SplitDown, "Split down", &context, cx),
            self.command_entry(
                Command::TogglePaneZoom,
                self.command_label(Command::TogglePaneZoom),
                &context,
                cx,
            ),
        ];
        if let Some(pane_id) = self.focused_pane().cloned() {
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::Label("Focused pane".into()));
            entries.extend(self.pane_action_entries(&pane_id, cx));
        }
        let (viewport_width, _) = logical_viewport_dimensions(window);
        let position = point(
            px(viewport_width - WINDOW_CONTROLS_WIDTH),
            px(CHROME_HEIGHT),
        );
        self.open_menu(position, Anchor::TopRight, entries, window, cx);
    }

    /// Right-click on a tab chip: the tab menu, at the pointer, holding the keyboard.
    pub(super) fn open_tab_menu(
        &mut self,
        tab_id: TabId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.popup = None;
        self.context_menu = None;
        let previous_focus = match self.tab_menu.take() {
            Some(menu) if !menu.closing => menu.previous_focus,
            _ => window.focused(cx),
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.tab_menu = Some(TabMenu {
            tab_id,
            position,
            focus,
            previous_focus,
            highlight: None,
            submenu: None,
            closing: false,
        });
        cx.notify();
    }

    /// Closes the tab menu, returning the keyboard where it was unless something
    /// else took it. It fades out, then goes.
    pub(super) fn close_tab_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.tab_menu.as_mut().filter(|menu| !menu.closing) else {
            return;
        };
        let focus = menu.focus.clone();
        let previous = menu.previous_focus.clone();
        if motion::reduced() {
            self.tab_menu = None;
        } else {
            menu.closing = true;
            menu.submenu = None;
            let closed = focus.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(motion::overlay_out()).await;
                this.update(cx, |this, cx| {
                    if this
                        .tab_menu
                        .as_ref()
                        .is_some_and(|menu| menu.closing && menu.focus == closed)
                    {
                        this.tab_menu = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        if focus.contains_focused(window, cx) || window.focused(cx).is_none() {
            window.focus(previous.as_ref().unwrap_or(&self.focus_handle), cx);
        }
        cx.notify();
    }

    /// The tab menu is open: shown, not fading out.
    pub(super) fn tab_menu_open(&self) -> bool {
        self.tab_menu.as_ref().is_some_and(|menu| !menu.closing)
    }

    /// The tab menu goes with its tab.
    pub(super) fn prune_tab_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .tab_menu
            .as_ref()
            .is_some_and(|menu| self.tab_by_id(&menu.tab_id).is_none())
        {
            self.close_tab_menu(window, cx);
        }
    }

    /// The tab menu's rows above its panes, in groups, with why each is unavailable:
    /// its commands, then Add to group › and, for a grouped tab, Remove from group.
    /// Command reasons hold for the selected tab; a command for another tab is checked
    /// once that tab is selected. The group rows act on the menu's tab itself.
    fn tab_menu_sections(
        &self,
        tab_id: &TabId,
        cx: &App,
    ) -> Vec<Vec<(TabMenuRow, &'static str, Option<&'static str>)>> {
        let selected = self.selected_tab().is_some_and(|tab| &tab.id == tab_id);
        let context = self.command_context(cx);
        let mut sections: Vec<Vec<_>> = TAB_COMMANDS
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|&(command, label)| {
                        let reason = selected
                            .then(|| command.disabled_reason(&context))
                            .flatten();
                        (TabMenuRow::Command(command), label, reason)
                    })
                    .collect()
            })
            .collect();
        let grouped = self.tab_group(tab_id).is_some();
        let group_context = commands::CommandContext {
            has_tab: true,
            tab_grouped: grouped,
            ..context
        };
        let mut group_rows = vec![(
            TabMenuRow::AddToGroup,
            "Add to group",
            Command::GroupTab.disabled_reason(&group_context),
        )];
        if grouped {
            group_rows.push((
                TabMenuRow::Command(Command::RemoveTabFromGroup),
                "Remove from group",
                Command::RemoveTabFromGroup.disabled_reason(&group_context),
            ));
        }
        sections.insert(1, group_rows);
        sections
    }

    /// The rows the keyboard moves through, in order.
    fn tab_menu_rows(&self, tab_id: &TabId, cx: &App) -> Vec<TabMenuRow> {
        let mut rows: Vec<_> = self
            .tab_menu_sections(tab_id, cx)
            .into_iter()
            .flatten()
            .filter(|(_, _, reason)| reason.is_none())
            .map(|(row, _, _)| row)
            .collect();
        if let Some(tab) = self.tab_by_id(tab_id) {
            rows.extend(
                self.tab_panes(tab)
                    .into_iter()
                    .map(|pane| TabMenuRow::Pane(pane.pane_id)),
            );
        }
        rows
    }

    /// The submenu actions the keyboard moves through for `pane_id`.
    fn tab_menu_actions(&self, pane_id: &PaneId) -> Vec<PaneAction> {
        let Some((_, facts)) = self.pane_facts(pane_id) else {
            return Vec::new();
        };
        pane_actions(&facts, self.focused_pane() == Some(pane_id))
            .filter(|(_, reason)| reason.is_none())
            .map(|(action, _)| action)
            .collect()
    }

    /// Add to group's rows: New group…, then the groups `tab_id` can join.
    fn tab_menu_group_picks(&self, tab_id: &TabId) -> Vec<GroupPick> {
        std::iter::once(GroupPick::New)
            .chain(
                self.joinable_groups(tab_id)
                    .map(|group| GroupPick::Join(group.id.clone())),
            )
            .collect()
    }

    /// The submenu a row opens, with its first row lit.
    fn tab_menu_submenu(&self, tab_id: &TabId, row: &TabMenuRow) -> Option<TabSubmenu> {
        match row {
            TabMenuRow::Pane(pane_id) => Some(TabSubmenu::Pane(
                pane_id.clone(),
                self.tab_menu_actions(pane_id).first().copied(),
            )),
            TabMenuRow::AddToGroup => Some(TabSubmenu::Groups(
                self.tab_menu_group_picks(tab_id).first().cloned(),
            )),
            TabMenuRow::Command(_) => None,
        }
    }

    /// ↑↓ move, Enter picks, Delete closes the highlighted pane, → opens its
    /// submenu, ← and Escape go back; Escape on the menu closes it.
    fn tab_menu_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.tab_menu.as_ref().filter(|menu| !menu.closing) else {
            return;
        };
        let (tab_id, highlight) = (menu.tab_id.clone(), menu.highlight.clone());
        if let Some(submenu) = menu.submenu.clone() {
            match (key.key.as_str(), submenu) {
                ("up" | "down", TabSubmenu::Pane(pane_id, sub_highlight)) => {
                    let actions = self.tab_menu_actions(&pane_id);
                    let next = step(&actions, sub_highlight.as_ref(), key.key == "down");
                    if let Some(menu) = &mut self.tab_menu {
                        menu.submenu = Some(TabSubmenu::Pane(pane_id, next));
                    }
                }
                ("up" | "down", TabSubmenu::Groups(sub_highlight)) => {
                    let picks = self.tab_menu_group_picks(&tab_id);
                    let next = step(&picks, sub_highlight.as_ref(), key.key == "down");
                    if let Some(menu) = &mut self.tab_menu {
                        menu.submenu = Some(TabSubmenu::Groups(next));
                    }
                }
                ("enter" | "space", TabSubmenu::Pane(pane_id, Some(action))) => {
                    self.close_tab_menu(window, cx);
                    self.run_pane_action(&pane_id, action, window, cx);
                }
                ("enter" | "space", TabSubmenu::Groups(Some(pick))) => {
                    self.pick_tab_menu_group(&tab_id, pick, window, cx);
                }
                ("left" | "escape", _) => {
                    if let Some(menu) = &mut self.tab_menu {
                        menu.submenu = None;
                    }
                }
                _ => {}
            }
            cx.notify();
            return;
        }
        match key.key.as_str() {
            "up" | "down" => {
                let rows = self.tab_menu_rows(&tab_id, cx);
                let next = step(&rows, highlight.as_ref(), key.key == "down");
                if let Some(menu) = &mut self.tab_menu {
                    menu.highlight = next;
                }
            }
            "enter" | "space" => {
                if let Some(row) = highlight {
                    self.pick_tab_menu_row(&tab_id, row, window, cx);
                }
            }
            "delete" | "backspace" => {
                if let Some(TabMenuRow::Pane(pane_id)) = highlight {
                    self.close_tab_menu_pane(&tab_id, &pane_id, window, cx);
                }
            }
            "right" => {
                let submenu = highlight
                    .as_ref()
                    .and_then(|row| self.tab_menu_submenu(&tab_id, row));
                if let Some(menu) = &mut self.tab_menu
                    && submenu.is_some()
                {
                    menu.submenu = submenu;
                }
            }
            "escape" => self.close_tab_menu(window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Runs a tab menu row: a command on the menu's tab, focusing a pane there, or
    /// opening Add to group ›.
    fn pick_tab_menu_row(
        &mut self,
        tab_id: &TabId,
        row: TabMenuRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row == TabMenuRow::AddToGroup {
            let submenu = self.tab_menu_submenu(tab_id, &row);
            if let Some(menu) = &mut self.tab_menu {
                menu.highlight = Some(row);
                menu.submenu = submenu;
            }
            cx.notify();
            return;
        }
        self.close_tab_menu(window, cx);
        match row {
            TabMenuRow::Command(command) => {
                // The command acts on the selected tab; `execute` checks it there.
                if self.selected_tab().is_none_or(|tab| &tab.id != tab_id) {
                    self.select_terminal(tab_id.clone(), false);
                    self.rebuild_layout(window, true);
                }
                self.execute(command, window, cx);
            }
            TabMenuRow::Pane(pane_id) => {
                self.run_pane_action(&pane_id, PaneAction::Focus, window, cx)
            }
            TabMenuRow::AddToGroup => {}
        }
        cx.notify();
    }

    /// Add to group's rows as entries of another menu: New group…, then the groups
    /// `tab_id` can join, each with its colour.
    pub(super) fn tab_group_entries(&self, tab_id: &TabId, cx: &Context<Self>) -> Vec<MenuEntry> {
        self.tab_menu_group_picks(tab_id)
            .into_iter()
            .map(|pick| {
                let (label, tint) = self.group_pick_label(&pick);
                let tab_id = tab_id.clone();
                let item = menu_item(
                    label,
                    cx.listener(move |this, _, window, cx| {
                        this.pick_tab_menu_group(&tab_id, pick.clone(), window, cx);
                    }),
                );
                match tint {
                    Some(tint) => item.swatch(tint),
                    None => item,
                }
                .into()
            })
            .collect()
    }

    /// An Add to group row's label, and its group's colour.
    fn group_pick_label(&self, pick: &GroupPick) -> (String, Option<Hsla>) {
        match pick {
            GroupPick::New => ("New group…".to_owned(), None),
            GroupPick::Join(id) => self.group_by_id(id).map_or_else(
                || (String::new(), None),
                |(_, group)| {
                    (
                        super::tab_groups::group_title(group),
                        Some(color(self.group_color(group.color))),
                    )
                },
            ),
        }
    }

    /// An Add to group row: name a new group holding the menu's tab, or move it into
    /// a group.
    fn pick_tab_menu_group(
        &mut self,
        tab_id: &TabId,
        pick: GroupPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_menu(window, cx);
        match pick {
            GroupPick::New => self.name_new_group(tab_id.clone()),
            GroupPick::Join(group_id) => self.join_group(tab_id.clone(), Some(group_id)),
        }
        cx.notify();
    }

    /// The × on a pane row: Close pane. The menu stays open with the row gone,
    /// unless closing asks first or closes the tab.
    fn close_tab_menu_pane(
        &mut self,
        tab_id: &TabId,
        pane_id: &PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The keyboard moves on to the next pane, or the one before at the end.
        let rows = self.tab_menu_rows(tab_id, cx);
        let at = rows
            .iter()
            .position(|row| row == &TabMenuRow::Pane(pane_id.clone()));
        let next = at.and_then(|at| {
            rows.get(at + 1)
                .or_else(|| at.checked_sub(1).and_then(|before| rows.get(before)))
                .filter(|row| matches!(row, TabMenuRow::Pane(_)))
                .cloned()
        });
        if let Some(menu) = &mut self.tab_menu {
            menu.submenu = None;
            if menu.highlight.as_ref() == Some(&TabMenuRow::Pane(pane_id.clone())) {
                menu.highlight = next;
            }
        }
        self.close_pane(pane_id, window, cx);
        if self.overlay.is_some() {
            // A confirmation or an unsaved-edits prompt takes over.
            self.tab_menu = None;
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// The open menus, over everything else in the window.
    pub(super) fn render_menus(&self, window: &Window, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut menus = Vec::new();
        if let Some(menu) = &self.context_menu {
            menus.push(self.scaled(crate::config::UiTextArea::Interface, menu.render(window)));
        }
        if let Some(menu) = self.render_tab_menu(window, cx) {
            menus.push(self.scaled(crate::config::UiTextArea::Interface, menu));
        }
        menus
    }

    fn render_tab_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.tab_menu.as_ref()?;
        let tab = self.tab_by_id(&menu.tab_id)?;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (section, entries) in self
            .tab_menu_sections(&menu.tab_id, cx)
            .into_iter()
            .enumerate()
        {
            if section > 0 {
                rows.push(controls::menu_separator_row(cx).into_any_element());
            }
            for (row, label, reason) in entries {
                let highlighted = menu.highlight.as_ref() == Some(&row);
                let groups_open = match &menu.submenu {
                    Some(TabSubmenu::Groups(highlight)) if row == TabMenuRow::AddToGroup => {
                        Some(highlight.clone())
                    }
                    _ => None,
                };
                let lit = highlighted || groups_open.is_some();
                let (id, key) = match &row {
                    TabMenuRow::Command(command) => (
                        format!("tab-menu-{}", command.spec().id),
                        self.configured_shortcut(*command),
                    ),
                    _ => ("tab-menu-add-to-group".to_owned(), None),
                };
                let opens = row == TabMenuRow::AddToGroup;
                let chevron = if reason.is_some() {
                    muted
                } else if lit {
                    theme.accent_foreground
                } else {
                    theme.popover_foreground
                };
                let tab_id = menu.tab_id.clone();
                rows.push(
                    controls::menu_row(SharedString::from(id), lit, reason.is_some(), cx)
                        .relative()
                        .when(reason.is_none(), |item| {
                            let hovered_row = row.clone();
                            item.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered && let Some(menu) = &mut this.tab_menu {
                                    menu.highlight = Some(hovered_row.clone());
                                    if hovered_row != TabMenuRow::AddToGroup {
                                        menu.submenu = None;
                                    } else if !matches!(menu.submenu, Some(TabSubmenu::Groups(_))) {
                                        menu.submenu = Some(TabSubmenu::Groups(None));
                                    }
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.pick_tab_menu_row(&tab_id, row.clone(), window, cx);
                                },
                            ))
                        })
                        .child(controls::menu_item_body(
                            label.into(),
                            key,
                            reason.map(Into::into),
                            cx,
                        ))
                        .when(opens, |item| {
                            item.child(controls::glyph(IconName::ChevronRight, chevron))
                        })
                        .when_some(groups_open, |item, highlight| {
                            item.child(
                                div()
                                    .absolute()
                                    .top(ui_rems(-4.0))
                                    .right(ui_rems(-4.0))
                                    .child(
                                        deferred(
                                            anchored().snap_to_window_with_margin(px(8.0)).child(
                                                self.render_tab_menu_groups(
                                                    &menu.tab_id,
                                                    highlight,
                                                    cx,
                                                ),
                                            ),
                                        )
                                        .with_priority(gpui_base::POPUP_PRIORITY + 1),
                                    ),
                            )
                        })
                        .into_any_element(),
                );
            }
        }
        rows.push(controls::menu_separator_row(cx).into_any_element());
        rows.push(controls::menu_label_row("Panes", cx).into_any_element());
        for (index, pane) in self.tab_panes(tab).into_iter().enumerate() {
            rows.push(self.render_tab_menu_pane(menu, index, pane, muted, cx));
        }
        let (width, height) = (window.viewport_size().width, window.viewport_size().height);
        Some(
            deferred(
                anchored().position(point(px(0.0), px(0.0))).child(
                    div()
                        .id("tab-menu-backdrop")
                        .w(width)
                        .h(height)
                        // Closing, it no longer stands in the way.
                        .when(!menu.closing, |backdrop| {
                            backdrop
                                .occlude()
                                .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                                    this.close_tab_menu(window, cx);
                                    cx.stop_propagation();
                                }))
                                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        })
                        .child(
                            anchored()
                                .position(menu.position)
                                .snap_to_window_with_margin(px(8.0))
                                .child(motion::reveal(
                                    "tab-menu-motion",
                                    !menu.closing,
                                    motion::OVERLAY,
                                    controls::menu_surface(cx)
                                        .id("tab-menu")
                                        .occlude()
                                        .track_focus(&menu.focus)
                                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                                        .on_key_down(cx.listener(
                                            |this, event: &KeyDownEvent, window, cx| {
                                                this.tab_menu_key(&event.keystroke, window, cx);
                                                cx.stop_propagation();
                                            },
                                        ))
                                        .children(rows),
                                    // It grows from its top left corner, at the pointer.
                                    |surface, frame| {
                                        let shift =
                                            frame.size.map_or_else(Point::default, |size| {
                                                motion::grow_offset(
                                                    Anchor::TopLeft,
                                                    size,
                                                    frame.progress,
                                                )
                                            });
                                        div()
                                            .relative()
                                            .left(shift.x)
                                            .top(shift.y)
                                            .opacity(frame.progress)
                                            .child(surface)
                                            // Fading out, its rows take no more clicks.
                                            .when(frame.closing, |surface| {
                                                surface.child(div().absolute().inset_0().occlude())
                                            })
                                            .into_any_element()
                                    },
                                )),
                        ),
                ),
            )
            .with_priority(gpui_base::POPUP_PRIORITY)
            .into_any_element(),
        )
    }

    /// A pane row: its number, title, folder, Floating mark and program status;
    /// on hover or the keyboard a × closes it; › opens its pane actions.
    fn render_tab_menu_pane(
        &self,
        menu: &TabMenu,
        index: usize,
        pane: TabPane,
        muted: Hsla,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let pressed = self.colors().pressed;
        let row = TabMenuRow::Pane(pane.pane_id.clone());
        let highlighted = menu.highlight.as_ref() == Some(&row);
        let open = menu
            .pane_submenu()
            .filter(|(pane_id, _)| *pane_id == &pane.pane_id);
        let lit = highlighted || open.is_some();
        let text = if lit {
            theme.accent_foreground
        } else {
            theme.popover_foreground
        };
        let tab_id = menu.tab_id.clone();
        let (hover_row, click_id, close_tab, close_id, sub_id) = (
            row.clone(),
            pane.pane_id.clone(),
            tab_id.clone(),
            pane.pane_id.clone(),
            pane.pane_id.clone(),
        );
        let glyph = self.program_glyph(&pane.pane_id);
        let close_title = self.close_pane_title(&pane.pane_id);
        let head = controls::menu_row(("tab-menu-pane", index), lit, false, cx)
            .relative()
            .gap_2()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && let Some(menu) = &mut this.tab_menu {
                    menu.highlight = Some(hover_row.clone());
                    if menu.submenu.as_ref().is_some_and(|submenu| {
                        !matches!(submenu, TabSubmenu::Pane(pane_id, _)
                            if TabMenuRow::Pane(pane_id.clone()) == hover_row)
                    }) {
                        menu.submenu = None;
                    }
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.pick_tab_menu_row(&tab_id, TabMenuRow::Pane(click_id.clone()), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(format!("{}", index + 1)),
                    )
                    .child(div().flex_none().whitespace_nowrap().child(pane.title))
                    .children(pane.directory.map(|directory| {
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(muted)
                            .child(directory)
                    }))
                    .when(pane.floating, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .whitespace_nowrap()
                                .text_color(muted)
                                .child("· Floating"),
                        )
                    })
                    .children(glyph),
            );
        let close = div()
            .id(("tab-menu-pane-close", index))
            .relative()
            .flex_none()
            .size(ui_rems(HEIGHT_COMPACT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(RADIUS_CONTROL))
            // Over the row's own hover fill, a step stronger.
            .child(
                controls::hover_fill("hover", controls::CLEAR, pressed, pressed)
                    .rounded(ui_rems(RADIUS_CONTROL)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_tab_menu_pane(&close_tab, &close_id, window, cx);
                cx.stop_propagation();
            }))
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(close_title, None, None))
            .child(controls::glyph(IconName::X, text));
        let actions = div()
            .id(("tab-menu-pane-actions", index))
            .relative()
            .flex_none()
            .size(ui_rems(HEIGHT_COMPACT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(RADIUS_CONTROL))
            .child(
                controls::hover_fill("hover", controls::CLEAR, pressed, pressed)
                    .rounded(ui_rems(RADIUS_CONTROL)),
            )
            .on_hover(cx.listener({
                let sub_id = sub_id.clone();
                move |this, hovered: &bool, _, cx| {
                    if *hovered && let Some(menu) = &mut this.tab_menu {
                        if menu
                            .pane_submenu()
                            .is_none_or(|(pane_id, _)| pane_id != &sub_id)
                        {
                            menu.submenu = Some(TabSubmenu::Pane(sub_id.clone(), None));
                        }
                        cx.notify();
                    }
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(menu) = &mut this.tab_menu {
                    if menu
                        .pane_submenu()
                        .is_none_or(|(pane_id, _)| pane_id != &sub_id)
                    {
                        menu.submenu = Some(TabSubmenu::Pane(sub_id.clone(), None));
                    }
                    menu.highlight = Some(TabMenuRow::Pane(sub_id.clone()));
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(controls::glyph(IconName::ChevronRight, text));
        let submenu = open.map(|(pane_id, highlight)| {
            div()
                .absolute()
                .top(ui_rems(-4.0))
                .right(ui_rems(-4.0))
                .child(
                    deferred(
                        anchored()
                            .snap_to_window_with_margin(px(8.0))
                            .child(self.render_tab_menu_actions(pane_id, *highlight, cx)),
                    )
                    .with_priority(gpui_base::POPUP_PRIORITY + 1),
                )
        });
        // The close button shows on the lit row, which the pointer lights: it fades in
        // and out with the highlight.
        let close = motion::reveal(
            ("tab-menu-pane-close-shown", index),
            lit,
            motion::HOVER,
            close,
            |close, frame| {
                close
                    .opacity(frame.progress)
                    .when(frame.progress == 0.0, |close| close.invisible())
                    .into_any_element()
            },
        )
        .settled(true);
        head.child(close)
            .child(actions)
            .children(submenu)
            .into_any_element()
    }

    /// A pane row's › submenu: its pane actions.
    fn render_tab_menu_actions(
        &self,
        pane_id: &PaneId,
        highlight: Option<PaneAction>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some((_, facts)) = self.pane_facts(pane_id) else {
            return div().into_any_element();
        };
        let focused = self.focused_pane() == Some(pane_id);
        let rows = pane_actions(&facts, focused).map(|(action, reason)| {
            let (hover_id, run_id) = (pane_id.clone(), pane_id.clone());
            controls::menu_row(
                SharedString::from(format!("tab-menu-action-{action:?}")),
                highlight == Some(action),
                reason.is_some(),
                cx,
            )
            .when(reason.is_none(), |row| {
                row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && let Some(menu) = &mut this.tab_menu {
                        menu.submenu = Some(TabSubmenu::Pane(hover_id.clone(), Some(action)));
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_tab_menu(window, cx);
                    this.run_pane_action(&run_id, action, window, cx);
                }))
            })
            .child(controls::menu_item_body(
                action.label(&facts).into(),
                action
                    .command()
                    .filter(|_| focused)
                    .and_then(|command| self.configured_shortcut(command)),
                reason.map(Into::into),
                cx,
            ))
        });
        controls::menu_surface(cx)
            .id("tab-menu-actions")
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }

    /// Add to group's › submenu: New group…, then the groups the tab can join, each
    /// with its colour.
    fn render_tab_menu_groups(
        &self,
        tab_id: &TabId,
        highlight: Option<GroupPick>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = self
            .tab_menu_group_picks(tab_id)
            .into_iter()
            .enumerate()
            .map(|(index, pick)| {
                let (label, tint) = self.group_pick_label(&pick);
                let (hover_pick, run_pick, tab_id) = (pick.clone(), pick.clone(), tab_id.clone());
                controls::menu_row(
                    ("tab-menu-group", index),
                    highlight.as_ref() == Some(&pick),
                    false,
                    cx,
                )
                .gap_2()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && let Some(menu) = &mut this.tab_menu {
                        menu.submenu = Some(TabSubmenu::Groups(Some(hover_pick.clone())));
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick_tab_menu_group(&tab_id, run_pick.clone(), window, cx);
                }))
                .children(
                    tint.map(|tint| div().flex_none().size(ui_rems(DOT)).rounded_full().bg(tint)),
                )
                .child(controls::menu_item_body(label.into(), None, None, cx))
            });
        controls::menu_surface(cx)
            .id("tab-menu-groups")
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }
}

impl TabMenu {
    /// The open pane submenu: its pane and the action the keyboard is on.
    fn pane_submenu(&self) -> Option<(&PaneId, &Option<PaneAction>)> {
        match &self.submenu {
            Some(TabSubmenu::Pane(pane_id, action)) => Some((pane_id, action)),
            _ => None,
        }
    }
}

/// The item after (or before) `from` in `items`, wrapping; the first (or last) when
/// none is current.
fn step<T: Clone + PartialEq>(items: &[T], from: Option<&T>, forward: bool) -> Option<T> {
    let count = items.len();
    if count == 0 {
        return None;
    }
    let at = from.and_then(|from| items.iter().position(|item| item == from));
    let next = match (at, forward) {
        (None, true) => 0,
        (None, false) => count - 1,
        (Some(at), true) => (at + 1) % count,
        (Some(at), false) => (at + count - 1) % count,
    };
    items.get(next).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(panes: usize, floating: bool, floats_full: bool, running: Option<bool>) -> PaneFacts {
        PaneFacts {
            panes,
            floating,
            floats_full,
            running,
            view: None,
            view_shown: false,
            view_busy: None,
        }
    }

    fn listed(facts: &PaneFacts, focused: bool) -> Vec<(PaneAction, Option<&'static str>)> {
        pane_actions(facts, focused).collect()
    }

    #[test]
    fn pane_actions_say_why_they_are_unavailable() {
        use PaneAction::*;
        // A lone running terminal, focused: no Focus, and it cannot move to a new tab.
        assert_eq!(
            listed(&facts(1, false, false, Some(true)), true),
            [
                (MoveToNewTab, Some("The tab has only one pane")),
                (Float, None),
                (EndProcess, None),
                (Close, None),
            ]
        );
        // Every float slot taken: a tiled pane cannot float, a floating one can dock.
        assert_eq!(
            pane_action_reason(Float, &facts(2, false, true, Some(true))),
            Some("Dock a floating pane first")
        );
        assert_eq!(
            pane_action_reason(Float, &facts(2, true, true, Some(true))),
            None
        );
        // An ended terminal keeps End process… listed, disabled; a content pane has none.
        assert_eq!(
            pane_action_reason(EndProcess, &facts(2, false, false, Some(false))),
            Some("The process is not running")
        );
        assert_eq!(
            listed(&facts(2, false, false, None), false)
                .into_iter()
                .map(|(action, _)| action)
                .collect::<Vec<_>>(),
            [Focus, MoveToNewTab, Float, Close]
        );
    }

    #[test]
    fn only_a_terminal_carrying_a_view_offers_its_actions() {
        use PaneAction::*;
        let carrying = |view, view_busy| PaneFacts {
            view: Some(view),
            view_busy,
            ..facts(2, false, false, Some(true))
        };
        let actions = |facts: &PaneFacts| {
            listed(facts, true)
                .into_iter()
                .map(|(action, _)| action)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            actions(&facts(2, false, false, Some(true))),
            [MoveToNewTab, Float, EndProcess, Close]
        );
        assert_eq!(
            actions(&carrying("Files", None)),
            [
                ShowSide,
                MoveToNewTab,
                MoveToOwnPane,
                Float,
                EndProcess,
                CloseView,
                Close
            ]
        );
        // Named for what the view shows.
        assert_eq!(CloseView.label(&carrying("Files", None)), "Close Files");
        assert_eq!(CloseView.label(&carrying("Monitor", None)), "Close Monitor");
        assert_eq!(
            CloseView.label(&carrying("Settings", None)),
            "Close Settings"
        );
        // Show names the hidden side: the view behind the shell, or the shell behind it.
        assert_eq!(ShowSide.label(&carrying("Files", None)), "Show Files");
        assert_eq!(ShowSide.label(&carrying("Settings", None)), "Show Settings");
        assert_eq!(ShowSide.label(&carrying("Monitor", None)), "Show Monitor");
        let shown = PaneFacts {
            view_shown: true,
            ..carrying("Monitor", None)
        };
        assert_eq!(ShowSide.label(&shown), "Show terminal");
        assert_eq!(pane_action_reason(ShowSide, &shown), None);
        assert_eq!(ShowSide.command(), Some(Command::BrowseFiles));
        // A save under way keeps the view where it is until it lands.
        let saving = carrying("Files", Some("Wait for the save to finish"));
        assert_eq!(
            pane_action_reason(MoveToOwnPane, &saving),
            Some("Wait for the save to finish")
        );
        assert_eq!(pane_action_reason(CloseView, &saving), None);
        // A float has no split to move the view into.
        let floating = PaneFacts {
            floating: true,
            ..carrying("Files", None)
        };
        assert_eq!(
            pane_action_reason(MoveToOwnPane, &floating),
            Some("Dock this pane first")
        );
    }
}
