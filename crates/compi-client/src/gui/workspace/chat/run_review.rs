//! In-chat multi-file diff review modal and `+added −removed` summary pills for folded
//! work turns and call runs.
use super::rows::{ChatRow, DiffBlock, RowFrame};
use super::*;
use compi_protocol::chat::ChatDiff;
use std::ops::Range;

/// Aggregated diff summary across a folded turn or work run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunDiffStats {
    pub(super) added: u32,
    pub(super) removed: u32,
    pub(super) files: Vec<SharedString>,
}

/// Active multi-file diff modal over a chat pane.
#[derive(Clone, Debug)]
pub(super) struct RunReviewModal {
    pub(super) title: SharedString,
    pub(super) range: Range<usize>,
    pub(super) selected: usize,
}

/// One diff block collected from a range of rows.
pub(super) struct ReviewDiffItem<'a> {
    pub(super) row_index: usize,
    pub(super) block_index: usize,
    pub(super) block: &'a DiffBlock,
    pub(super) edit: &'a ChatDiff,
}

/// Summarizes all precomputed file diffs inside `range`, deduplicating file names while
/// preserving first-seen order.
pub(super) fn summarize_range_diffs(rows: &[ChatRow], range: Range<usize>) -> Option<RunDiffStats> {
    let start = range.start.min(rows.len());
    let end = range.end.min(rows.len());
    let mut added = 0u32;
    let mut removed = 0u32;
    let mut files: Vec<SharedString> = Vec::new();
    let mut any_diff = false;

    for row in &rows[start..end] {
        let ChatRow::Tool { tool, .. } = row else {
            continue;
        };
        for diff in &tool.diffs {
            any_diff = true;
            added = added.saturating_add(diff.added);
            removed = removed.saturating_add(diff.removed);
            if !files.contains(&diff.label) {
                files.push(diff.label.clone());
            }
        }
    }

    any_diff.then_some(RunDiffStats {
        added,
        removed,
        files,
    })
}

/// Collects every diff block in `range` in chronological order for the review modal.
pub(super) fn collect_range_diffs<'a>(
    rows: &'a [ChatRow],
    range: Range<usize>,
) -> Vec<ReviewDiffItem<'a>> {
    let start = range.start.min(rows.len());
    let end = range.end.min(rows.len());
    let mut items = Vec::new();
    for (offset, row) in rows[start..end].iter().enumerate() {
        let row_index = start + offset;
        let ChatRow::Tool { tool, .. } = row else {
            continue;
        };
        for (block_index, (block, edit)) in
            tool.diffs.iter().zip(tool.tool.diffs.iter()).enumerate()
        {
            items.push(ReviewDiffItem {
                row_index,
                block_index,
                block,
                edit,
            });
        }
    }
    items
}

impl CompiApp {
    /// Opens the in-chat multi-file diff overlay for `range`.
    pub(super) fn open_chat_run_review(
        &mut self,
        chat: &str,
        title: String,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.menu = None;
        model.picker = None;
        model.run_review = Some(RunReviewModal {
            title: title.into(),
            range,
            selected: 0,
        });
        cx.notify();
    }

    /// Handles keys while the run-review modal is open (`Esc`, `↑`, `↓`).
    pub(super) fn chat_run_review_key(&mut self, chat: &str, key: &Keystroke) -> bool {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return false;
        };
        let Some(modal) = model.run_review.as_mut() else {
            return false;
        };
        let plain = !key.modifiers.control
            && !key.modifiers.alt
            && !key.modifiers.platform
            && !key.modifiers.shift;
        if !plain {
            return false;
        }
        match key.key.as_str() {
            "escape" => {
                model.run_review = None;
                true
            }
            "up" | "k" => {
                let count = collect_range_diffs(&model.rows, modal.range.clone()).len();
                if count > 0 {
                    modal.selected = modal.selected.saturating_sub(1);
                }
                true
            }
            "down" | "j" => {
                let count = collect_range_diffs(&model.rows, modal.range.clone()).len();
                if count > 0 {
                    modal.selected = (modal.selected + 1).min(count - 1);
                }
                true
            }
            _ => false,
        }
    }

    /// Renders the in-chat multi-file diff overlay over the chat pane.
    pub(super) fn render_chat_run_review(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        modal: &RunReviewModal,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let fg = color(modal_text_color(colors.foreground, &colors));
        let items = collect_range_diffs(&model.rows, modal.range.clone());
        let selected = modal.selected.min(items.len().saturating_sub(1));
        let stats = summarize_range_diffs(&model.rows, modal.range.clone());
        let close_scrim_id = chat.id.clone();
        let close_btn_id = chat.id.clone();

        let mono = self.typography.font.family.clone();
        let frame = RowFrame {
            app: cx.entity().downgrade(),
            chat: chat.id.as_str().into(),
            colors,
            body_size: self.chat_body_size(),
            scale_factor: 1.0,
            mono: mono.clone(),
            mark: harness_mark(chat.harness),
            permission: None,
            retry: false,
            diff_refusal: diff_refusal(&model.repo),
            dark: self.theme.is_dark(),
            syntax: gpui_component::theme::Theme::global(cx)
                .highlight_theme
                .clone(),
            disclosures: model.disclosures.clone(),
            now: Instant::now(),
            find_match: None,
        };

        let file_rows = items.iter().enumerate().map(|(i, item)| {
            let active = i == selected;
            let pick_chat = chat.id.clone();
            let file_name = item
                .block
                .label
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&item.block.label)
                .to_owned();
            div()
                .id(("chat-review-file", i))
                .w_full()
                .min_w_0()
                .px_2()
                .py_1p5()
                .rounded(ui_rems(RADIUS_CONTROL))
                .cursor_pointer()
                .when(active, |row| row.bg(color(colors.surface_hover)))
                .when(!active, |row| {
                    row.hover(|style| style.bg(color(colors.surface_hover).opacity(0.6)))
                })
                .flex()
                .items_center()
                .gap_1p5()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(modal) = this
                        .chat
                        .chats
                        .get_mut(&pick_chat)
                        .and_then(|m| m.run_review.as_mut())
                    {
                        modal.selected = i;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(if active { fg } else { muted })
                                .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                                .child(file_name),
                        )
                        .when(
                            item.block.label.contains('/') || item.block.label.contains('\\'),
                            |col| {
                                col.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.5))
                                        .text_color(muted.opacity(0.70))
                                        .child(item.block.label.clone()),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .font_family(mono.clone())
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                        .child(
                            div()
                                .text_color(color(colors.added))
                                .child(format!("+{}", item.block.added)),
                        )
                        .child(
                            div()
                                .text_color(color(colors.removed))
                                .child(format!("−{}", item.block.removed)),
                        ),
                )
        });

        let active_diff = items.get(selected).map(|item| {
            rows::render_diff(
                item.row_index,
                item.block_index,
                item.block,
                item.edit,
                &frame,
            )
        });

        let header_stats = stats.map(|s| {
            let files_label = match s.files.len() {
                1 => "1 file".to_owned(),
                n => format!("{n} files"),
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .font_family(mono.clone())
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .child(
                    div()
                        .text_color(color(colors.added))
                        .child(format!("+{}", s.added)),
                )
                .child(
                    div()
                        .text_color(color(colors.removed))
                        .child(format!("−{}", s.removed)),
                )
                .child(div().text_color(muted).child(format!("· {files_label}")))
        });

        div()
            .id(chat_element_id("chat-run-review-scrim", &chat.id))
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some(model) = this.chat.chats.get_mut(&close_scrim_id) {
                        model.run_review = None;
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id(chat_element_id("chat-run-review-card", &chat.id))
                    .w_full()
                    .h_full()
                    .max_w(ui_rems(920.0))
                    .max_h(ui_rems(640.0))
                    .rounded(ui_rems(RADIUS_CARD))
                    .border_1()
                    .border_color(color(colors.border))
                    .bg(color(colors.overlay()))
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .h(ui_rems(36.0))
                            .px_3()
                            .border_b_1()
                            .border_color(color(colors.line_subtle()))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(controls::glyph(IconName::FileDiff, color(colors.accent)))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(modal.title.clone()),
                            )
                            .children(header_stats)
                            .child(div().flex_1())
                            .child(
                                icon_button("chat-run-review-close", IconName::Close, "Close")
                                    .key("esc")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(model) = this.chat.chats.get_mut(&close_btn_id)
                                        {
                                            model.run_review = None;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .when(items.len() > 1, |body| {
                                body.child(
                                    div()
                                        .id(chat_element_id("chat-run-review-files", &chat.id))
                                        .flex_none()
                                        .w(ui_rems(210.0))
                                        .h_full()
                                        .border_r_1()
                                        .border_color(color(colors.line_subtle()))
                                        .p_1p5()
                                        .overflow_y_scroll()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .children(file_rows),
                                )
                            })
                            .child(
                                div()
                                    .id(chat_element_id("chat-run-review-diff", &chat.id))
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .p_3()
                                    .overflow_y_scroll()
                                    .children(active_diff)
                                    .when(items.is_empty(), |d| {
                                        d.flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(muted)
                                            .child("No file diffs in this run.")
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_and_deduplicates_diffs_across_a_run() {
        // Build a minimal DiffBlock check via ToolRow::new indirectly using ChatDiff.
        let edit_a = ChatDiff {
            path: "/repo/src/a.rs".into(),
            old_text: Some("one\ntwo\n".into()),
            new_text: Some("one\ntwo\nthree\nfour\n".into()),
        };
        let edit_b = ChatDiff {
            path: "/repo/src/b.rs".into(),
            old_text: Some("x\ny\n".into()),
            new_text: Some("x\n".into()),
        };
        let diff_a = rows::DiffBlock::new(&edit_a, "/repo");
        let diff_b = rows::DiffBlock::new(&edit_b, "/repo");
        let diff_a2 = rows::DiffBlock::new(&edit_a, "/repo");
        assert_eq!(diff_a.added, 2);
        assert_eq!(diff_b.removed, 1);

        let mk = |diffs: Vec<rows::DiffBlock>, raw_diffs: Vec<ChatDiff>| {
            rows::test_tool_row_with_diffs(diffs, raw_diffs)
        };
        let rows = vec![
            mk(vec![diff_a], vec![edit_a.clone()]),
            mk(vec![diff_b, diff_a2], vec![edit_b, edit_a]),
        ];
        let stats = summarize_range_diffs(&rows, 0..2).expect("stats");
        assert_eq!(stats.added, 4);
        assert_eq!(stats.removed, 1);
        assert_eq!(stats.files.len(), 2);
    }
}
