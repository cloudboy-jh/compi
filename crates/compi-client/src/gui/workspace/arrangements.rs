//! Pane arrangement commands. A tab's own panes are rearranged by one `ArrangeTab`
//! mutation, and other tabs are combined into one by `MergeTabs` from the picked tabs
//! (see `workspace::pick`). Both only move and resize existing panes; nothing restarts.
use super::*;
use crate::arrangement::{self, Builtin, Preset, Shape, Transform};

impl CompiApp {
    /// Pick up presets saved by other windows or edited by hand.
    fn refresh_layout_presets(&mut self) {
        if self.config.path.is_file() {
            self.config.layout_presets = crate::config::load(
                Some(&self.config.path),
                crate::config::FontOverrides::default(),
            )
            .layout_presets;
        }
    }

    /// Clear zoom first so the committed result is visible.
    pub(super) fn reveal_tab_layout(&mut self, tab_id: &TabId, window: &Window) {
        if self.pane_zoom.clear(tab_id) {
            self.zoom_layout = None;
            self.workspace_scroll.set_offset(point(px(0.0), px(0.0)));
            self.rebuild_layout(window, true);
        }
    }

    /// Commit a rearranged tree for one tab.
    pub(super) fn apply_arrangement(
        &mut self,
        tab_id: &TabId,
        layout: LayoutNode,
        window: &Window,
    ) {
        let Some(tab) = self.tab_by_id(tab_id) else {
            self.global_error = Some("The terminal tab no longer exists".into());
            return;
        };
        if tab.layout == layout {
            return;
        }
        self.reveal_tab_layout(tab_id, window);
        self.mutate(
            WorkspaceMutation::ArrangeTab {
                tab_id: tab_id.clone(),
                layout,
            },
            false,
        );
    }

    /// Applies one built-in layout to the selected tab's own panes, in place, with no
    /// preview: Columns, Rows, Grid, Main + stack and Equalize.
    pub(super) fn apply_layout_builtin(&mut self, builtin: Builtin, window: &Window) {
        let Some(tab) = self.selected_tab() else {
            self.global_error = Some("Select a terminal tab first".into());
            return;
        };
        let (tab_id, layout) = (tab.id.clone(), tab.layout.clone());
        // Main + stack keeps the focused pane in its large slot.
        let main = self
            .focused_pane()
            .filter(|pane| layout_contains_pane(&layout, pane));
        let arranged = arrangement::arrange(
            &layout,
            Preset::Builtin(builtin),
            main,
            Transform::default(),
        );
        self.apply_arrangement(&tab_id, arranged, window);
    }

    pub(super) fn run_arrangement_command(&mut self, command: Command, window: &Window) {
        let Some(tab) = self.selected_tab() else {
            return;
        };
        let tab_id = tab.id.clone();
        // Restore undoes the last change: an arrangement, or else a merge.
        let split_merge = command == Command::SplitMergedTabs
            || (command == Command::RestoreArrangement && tab.previous_layout.is_none());
        if split_merge {
            if tab.merge.is_none() {
                self.global_error = Some("No tabs were merged into this tab".into());
                return;
            }
            self.reveal_tab_layout(&tab_id, window);
            self.mutate(WorkspaceMutation::SplitMergedTabs { tab_id }, false);
            return;
        }
        let layout = match command {
            Command::MirrorArrangement | Command::FlipArrangement => {
                Some(arrangement::apply_transform(
                    tab.layout.clone(),
                    Transform {
                        mirror: command == Command::MirrorArrangement,
                        flip: command == Command::FlipArrangement,
                    },
                ))
            }
            Command::RestoreArrangement => tab
                .previous_layout
                .as_deref()
                .and_then(|previous| arrangement::restore(previous, &tab.layout)),
            Command::SwapPaneLeft
            | Command::SwapPaneRight
            | Command::SwapPaneUp
            | Command::SwapPaneDown => {
                let direction = match command {
                    Command::SwapPaneLeft => layout::Direction::Left,
                    Command::SwapPaneRight => layout::Direction::Right,
                    Command::SwapPaneUp => layout::Direction::Up,
                    _ => layout::Direction::Down,
                };
                let pane = self.focused_pane().cloned();
                pane.as_ref()
                    .and_then(|pane| self.layout.as_ref()?.focus_neighbor(pane, direction))
                    .and_then(|neighbor| arrangement::swap(&tab.layout, pane.as_ref()?, neighbor))
            }
            _ => unreachable!("not an arrangement command"),
        };
        match layout {
            Some(layout) => self.apply_arrangement(&tab_id, layout, window),
            None => {
                self.global_error = Some("This tab's panes cannot be rearranged that way".into())
            }
        }
    }

    pub(super) fn open_save_arrangement(&mut self) {
        if let Some(tab_id) = self.selected_tab().map(|tab| tab.id.clone()) {
            self.open_overlay(
                Overlay::Text {
                    purpose: TextPurpose::SaveArrangement(tab_id),
                    title: "Save pane arrangement as preset",
                },
                "",
            );
        }
    }

    /// Saves the tab's split shape; an existing preset with the same name is replaced.
    pub(super) fn save_arrangement(&mut self, tab_id: &TabId, name: &str) {
        let Some(shape) = self.tab_by_id(tab_id).map(|tab| Shape::of(&tab.layout)) else {
            self.global_error = Some("The terminal tab no longer exists".into());
            return;
        };
        self.refresh_layout_presets();
        if let Err(error) = self.config.save_layout_preset(name, &shape) {
            self.global_error = Some(error);
        }
    }
}
