//! Picking several tabs in the tab bar or the sidebar, for one action over all of
//! them. A plain click picks one, Shift extends from the last pick along the list the
//! pointer is in, Ctrl/Cmd adds or removes one, and Escape or a click on empty space
//! clears the pick. Right-clicking a picked tab opens the menu that acts on all of
//! them; the pick itself is window state and never reaches the daemon.
use super::sidebar::{move_to_workspace, shown_cards};
use super::*;
use crate::arrangement;
use crate::gui::controls::{MenuEntry, menu_item};

/// The tabs picked in the tab bar or the sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::gui) struct TabPick {
    /// The tab a plain pick last landed on: where a Shift range starts.
    anchor: Option<TabId>,
    /// The picked tabs, in the order their list shows them.
    tabs: Vec<TabId>,
}

impl TabPick {
    /// A plain click: this tab alone.
    pub(super) fn pick(&mut self, tab: &TabId) {
        self.anchor = Some(tab.clone());
        self.tabs = vec![tab.clone()];
    }

    /// Ctrl/Cmd-click: add this tab, or remove it when it is picked.
    pub(super) fn toggle(&mut self, tab: &TabId) {
        self.anchor = Some(tab.clone());
        match self.tabs.iter().position(|id| id == tab) {
            Some(index) => {
                self.tabs.remove(index);
            }
            None => self.tabs.push(tab.clone()),
        }
    }

    /// Shift-click: the run from the anchor to `tab` along `order`, replacing the
    /// pick. Without an anchor, or with either end gone, this tab alone.
    pub(super) fn extend(&mut self, order: &[TabId], tab: &TabId) {
        let anchor = self.anchor.clone();
        let range = anchor.as_ref().and_then(|anchor| {
            let from = order.iter().position(|id| id == anchor)?;
            let to = order.iter().position(|id| id == tab)?;
            Some((from.min(to), from.max(to)))
        });
        match range {
            Some((from, to)) => self.tabs = order[from..=to].to_vec(),
            None => self.pick(tab),
        }
    }

    pub(super) fn clear(&mut self) {
        self.anchor = None;
        self.tabs.clear();
    }

    pub(super) fn tabs(&self) -> &[TabId] {
        &self.tabs
    }

    pub(super) fn contains(&self, tab: &TabId) -> bool {
        self.tabs.contains(tab)
    }

    /// Which picked tabs actually exist in the workspace, in the pick's order.
    pub(super) fn live(&self, workspace: &WorkspaceSnapshot) -> Vec<TabId> {
        self.tabs
            .iter()
            .filter(|id| {
                workspace
                    .sessions
                    .iter()
                    .any(|session| session.tabs.iter().any(|tab| &tab.id == *id))
            })
            .cloned()
            .collect()
    }
}

/// What a click on `tab` in a list showing `order` does to the pick: Shift extends,
/// Ctrl/Cmd toggles, a plain click picks one.
pub(super) fn pick_for_click(
    order: &[TabId],
    tab: &TabId,
    shift: bool,
    toggle: bool,
) -> impl FnOnce(&mut TabPick) {
    let (order, tab) = (order.to_vec(), tab.clone());
    move |pick: &mut TabPick| {
        if shift {
            pick.extend(&order, &tab);
        } else if toggle {
            pick.toggle(&tab);
        } else {
            pick.pick(&tab);
        }
    }
}

impl CompiApp {
    /// The tabs the tab strip shows, in order: what a Shift range runs along there.
    pub(super) fn strip_tab_order(&self) -> Vec<TabId> {
        self.tab_strip_chips()
            .into_iter()
            .filter_map(|chip| match chip {
                tab_groups::Chip::Tab(id) => Some(id),
                tab_groups::Chip::Label(_) => None,
            })
            .collect()
    }

    /// The tabs the sidebar lists, in order: what a Shift range runs along there.
    pub(super) fn sidebar_tab_order(&self) -> Vec<TabId> {
        shown_cards(&self.sidebar_sections())
            .map(|card| card.tab.clone())
            .collect()
    }

    /// What a click on `tab` in `order` does to the pick.
    pub(super) fn pick_click(&mut self, order: &[TabId], tab: &TabId, shift: bool, toggle: bool) {
        pick_for_click(order, tab, shift, toggle)(&mut self.tab_pick);
    }

    /// Clears the pick; a click on empty space or Escape during a drag.
    pub(super) fn clear_tab_pick(&mut self) {
        self.tab_pick.clear();
    }

    /// The tabs a menu on `tab` acts on: the pick when `tab` is part of one of two or
    /// more, else that tab alone.
    pub(super) fn picked_tabs(&self, tab: &TabId) -> Vec<TabId> {
        let live = self
            .workspace
            .as_ref()
            .map(|workspace| self.tab_pick.live(workspace))
            .unwrap_or_default();
        if live.len() >= 2 && live.contains(tab) {
            live
        } else {
            vec![tab.clone()]
        }
    }

    /// A right-click on a picked tab: one menu acting on every picked tab. Nothing
    /// when fewer than two are picked (the caller opens its own menu).
    pub(super) fn open_pick_menu(
        &mut self,
        tab_id: TabId,
        session_id: SessionId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tabs = self.picked_tabs(&tab_id);
        if tabs.len() < 2 {
            return false;
        }
        let count = tabs.len();
        let mut entries: Vec<MenuEntry> = Vec::new();

        // Combine: every picked tab of the clicked tab's workspace becomes one tab,
        // side by side, with the clicked tab standing for it.
        let combinable = self.tabs_in_one_session(&tabs);
        let combine = {
            let (tab_id, tabs) = (tab_id.clone(), tabs.clone());
            menu_item(
                format!("Combine {count} tabs into this one"),
                cx.listener(move |this, _, window, cx| {
                    this.combine_tabs(&tab_id, &tabs, window);
                    cx.notify();
                }),
            )
            .disabled_because(
                (!combinable).then_some("The picked tabs are not all in one workspace"),
            )
            .into()
        };
        entries.push(combine);

        // Group: one new tab group, or an existing one, holding every picked tab. A
        // group lives in one workspace, so a pick spanning workspaces has none.
        if combinable {
            let groups: Vec<MenuEntry> = std::iter::once({
                let tabs = tabs.clone();
                menu_item(
                    "New group…",
                    cx.listener(move |this, _, _, cx| {
                        this.open_overlay(
                            Overlay::Text {
                                purpose: TextPurpose::NewTabGroupFor(tabs.clone()),
                                title: "New tab group",
                            },
                            "",
                        );
                        cx.notify();
                    }),
                )
                .into()
            })
            .chain(self.joinable_groups_for(&tabs).into_iter().map(|group| {
                let id = group.id.clone();
                let tabs = tabs.clone();
                let entry: MenuEntry = menu_item(
                    tab_groups::group_title(group),
                    cx.listener(move |this, _, _, cx| {
                        this.join_group_for(&tabs, id.clone(), cx);
                        cx.notify();
                    }),
                )
                .into();
                entry
            }))
            .collect();
            entries.push(controls::submenu(
                format!("Add {count} to tab group"),
                groups,
            ));
        }

        // Moving: another workspace of the clicked tab's, or a window of its own.
        let mut move_entries: Vec<MenuEntry> = self
            .other_workspaces(&session_id)
            .into_iter()
            .map(|(id, label)| {
                let tabs = tabs.clone();
                let entry: MenuEntry = menu_item(
                    label,
                    cx.listener(move |this, _, _, cx| {
                        this.move_tabs_to_workspace(&tabs, id.clone(), cx);
                        cx.notify();
                    }),
                )
                .into();
                entry
            })
            .collect();
        move_entries.push(MenuEntry::Separator);
        move_entries.push(
            menu_item(
                "New workspace…",
                cx.listener({
                    let tabs = tabs.clone();
                    move |this, _, window, cx| {
                        this.new_workspace_for(&tabs, window, cx);
                        cx.notify();
                    }
                }),
            )
            .into(),
        );
        entries.push(controls::submenu(
            format!("Move {count} to workspace"),
            move_entries,
        ));
        entries.push(
            menu_item(
                format!("Move {count} to new window"),
                cx.listener(move |this, _, window, cx| {
                    this.transfer_tabs(tabs.clone(), None, window, cx);
                    this.clear_tab_pick();
                    cx.notify();
                }),
            )
            .into(),
        );
        entries.push(MenuEntry::Separator);
        entries.push(
            menu_item(
                format!("Done with {count} picked tabs"),
                cx.listener(|this, _, _, cx| {
                    this.clear_tab_pick();
                    cx.notify();
                }),
            )
            .into(),
        );
        self.open_menu(position, Anchor::TopLeft, entries, window, cx);
        true
    }

    /// Whether `tabs` all live in one workspace.
    fn tabs_in_one_session(&self, tabs: &[TabId]) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let session_of = |tab: &TabId| {
            workspace
                .sessions
                .iter()
                .position(|session| session.tabs.iter().any(|known| &known.id == tab))
        };
        let Some(first) = tabs.first().and_then(session_of) else {
            return false;
        };
        tabs.iter().all(|tab| session_of(tab) == Some(first))
    }

    /// The receiver, then each source tab in its own workspace's order.
    fn pick_layouts(&self, receiver: &TabId, tabs: &[TabId]) -> Option<LayoutNode> {
        let workspace = self.workspace.as_ref()?;
        let session = workspace
            .sessions
            .iter()
            .find(|session| session.tabs.iter().any(|tab| &tab.id == receiver))?;
        let mut layouts: Vec<&LayoutNode> = Vec::new();
        let mut moving: Vec<TabId> = Vec::new();
        for tab in session.tabs.iter() {
            if &tab.id == receiver {
                layouts.push(&tab.layout);
                continue;
            }
            if tabs.contains(&tab.id) {
                layouts.push(&tab.layout);
                moving.push(tab.id.clone());
            }
        }
        (moving.len() + 1 == tabs.len() && moving.len() + 1 == layouts.len())
            .then(|| arrangement::combine(&layouts))?
    }

    /// Every picked tab of this workspace becomes one tab: the clicked one, all its
    /// panes and the others' side by side.
    pub(super) fn combine_tabs(&mut self, receiver: &TabId, tabs: &[TabId], window: &Window) {
        if !self.tabs_in_one_session(tabs) {
            self.global_error = Some("Combine needs picked tabs of one workspace".into());
            return;
        }
        let sources: Vec<TabId> = tabs.iter().filter(|id| *id != receiver).cloned().collect();
        let Some(layout) = self.pick_layouts(receiver, tabs) else {
            self.global_error = Some("Those tabs can no longer be combined".into());
            return;
        };
        if sources.is_empty() {
            return;
        }
        self.reveal_tab_layout(receiver, window);
        self.mutate(
            WorkspaceMutation::MergeTabs {
                tab_id: receiver.clone(),
                sources,
                layout,
            },
            false,
        );
        self.clear_tab_pick();
    }

    /// The groups every picked tab can join: those of the clicked tab's workspace that
    /// none of them is already in.
    pub(super) fn joinable_groups_for(&self, tabs: &[TabId]) -> Vec<&compi_protocol::TabGroup> {
        let Some(workspace) = &self.workspace else {
            return Vec::new();
        };
        let Some(session) = workspace.sessions.iter().find(|session| {
            tabs.first()
                .is_some_and(|tab| session.tabs.iter().any(|known| &known.id == tab))
        }) else {
            return Vec::new();
        };
        let own: Vec<&compi_protocol::TabGroupId> = tabs
            .iter()
            .filter_map(|tab| {
                session
                    .tabs
                    .iter()
                    .find(|known| &known.id == tab)
                    .and_then(|tab| tab.group.as_ref())
            })
            .collect();
        session
            .groups
            .iter()
            .filter(|group| !own.contains(&&group.id))
            .collect()
    }

    /// Moves every `tabs` into `group_id`, one after another, off the UI thread.
    pub(super) fn join_group_for(
        &mut self,
        tabs: &[TabId],
        group_id: compi_protocol::TabGroupId,
        cx: &mut Context<Self>,
    ) {
        let steps: Vec<Step> = tabs
            .iter()
            .cloned()
            .map(|tab_id| {
                let group_id = group_id.clone();
                Box::new(move |_workspace: &WorkspaceSnapshot| {
                    Some(WorkspaceMutation::SetTabGroup {
                        tab_id: tab_id.clone(),
                        group_id: Some(group_id.clone()),
                    })
                }) as Step
            })
            .collect();
        self.clear_tab_pick();
        self.submit_steps(steps);
        cx.notify();
    }

    /// The workspaces `session` is not: what Move to workspace lists.
    fn other_workspaces(&self, session: &SessionId) -> Vec<(SessionId, String)> {
        self.workspace
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .filter(|known| &known.id != session)
            .map(|known| (known.id.clone(), known.label.clone()))
            .collect()
    }

    /// Moves every `tabs` to the end of `target`, off the UI thread.
    pub(super) fn move_tabs_to_workspace(
        &mut self,
        tabs: &[TabId],
        target: SessionId,
        cx: &mut Context<Self>,
    ) {
        let steps: Vec<Step> = tabs
            .iter()
            .cloned()
            .map(|tab_id| {
                let target = target.clone();
                Box::new(move |workspace: &WorkspaceSnapshot| {
                    move_to_workspace(&workspace.sessions, &tab_id, &target)
                }) as Step
            })
            .collect();
        self.clear_tab_pick();
        self.submit_steps(steps);
        cx.notify();
    }

    /// A new workspace every picked tab moves into, named in place like New workspace.
    fn new_workspace_for(&mut self, tabs: &[TabId], window: &mut Window, cx: &mut Context<Self>) {
        self.clear_tab_pick();
        self.new_workspace(tabs.to_vec(), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str) -> TabId {
        TabId::from(id)
    }

    fn order(ids: &[&str]) -> Vec<TabId> {
        ids.iter().map(|id| tab(id)).collect()
    }

    #[test]
    fn shift_extends_from_the_anchor_along_the_list_it_is_in() {
        let strip = order(&["a", "b", "c", "d", "e"]);
        let mut pick = TabPick::default();
        pick.pick(&tab("c"));
        pick.extend(&strip, &tab("e"));
        assert_eq!(pick.tabs(), order(&["c", "d", "e"]));
        // Backwards too, and a second Shift moves the far end, not the anchor.
        pick.extend(&strip, &tab("a"));
        assert_eq!(pick.tabs(), order(&["a", "b", "c"]));
        // A list that does not hold the anchor (the sidebar shows its own order) picks
        // the clicked tab alone.
        pick.extend(&order(&["x", "y"]), &tab("y"));
        assert_eq!(pick.tabs(), order(&["y"]));
    }

    #[test]
    fn control_click_adds_and_removes_one_and_a_plain_click_starts_over() {
        let mut pick = TabPick::default();
        pick.pick(&tab("a"));
        pick.toggle(&tab("c"));
        assert_eq!(pick.tabs(), order(&["a", "c"]));
        pick.toggle(&tab("a"));
        assert_eq!(pick.tabs(), order(&["c"]));
        pick.pick(&tab("b"));
        assert_eq!(pick.tabs(), order(&["b"]));
        assert!(pick.contains(&tab("b")));
        pick.clear();
        assert!(pick.tabs().is_empty());
    }
}
