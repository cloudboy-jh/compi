//! Compact docked plan / todo checklist strip above the chat composer.
//!
//! Reads the most recent plan or todo tool entry across harnesses (OMP `todo`, Codex
//! `update_plan`, OpenCode `todowrite`, Claude `TodoWrite`) without any protocol changes.
use super::*;
use compi_protocol::chat::{ChatEntry, ChatTool};

/// One item in the docked plan strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlanItem {
    pub(super) text: String,
    pub(super) status: PlanItemStatus,
    pub(super) phase: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlanItemStatus {
    Done,
    InProgress,
    Pending,
    Cancelled,
}

/// Parsed summary of the latest plan / todo tool call in a chat transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlanSummary {
    /// Stable key identifying this plan update (tool id + content hash).
    pub(super) signature: u64,
    pub(super) heading: &'static str,
    pub(super) items: Vec<PlanItem>,
    pub(super) done: usize,
    pub(super) total: usize,
    pub(super) active: Option<String>,
}

impl PlanSummary {
    pub(super) fn all_done(&self) -> bool {
        self.total > 0 && self.done >= self.total
    }

    pub(super) fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

/// Whether `tool` represents a plan or todo list from any supported agent harness.
pub(super) fn is_plan_tool(tool: &ChatTool) -> bool {
    if let Some(name) = tool.name.as_deref() {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "todo" | "todowrite" | "todo_write" | "update_plan" | "plan"
        ) {
            return true;
        }
    }
    if tool.id.starts_with("plan-") || tool.id.starts_with("todo-") {
        return true;
    }
    let title = tool.title.to_ascii_lowercase();
    title.starts_with("plan ·")
        || title.starts_with("todos ·")
        || title == "update the to-do list"
}

/// Finds the latest non-empty plan / todo list in `entries`.
pub(super) fn extract_latest_plan(entries: &[ChatEntry]) -> Option<PlanSummary> {
    for entry in entries.iter().rev() {
        let ChatEntry::Tool(tool) = entry else {
            continue;
        };
        if !is_plan_tool(tool) {
            continue;
        }
        let items = parse_tool_plan(tool);
        if items.is_empty() {
            continue;
        }
        let total = items
            .iter()
            .filter(|item| item.status != PlanItemStatus::Cancelled)
            .count();
        let done = items
            .iter()
            .filter(|item| item.status == PlanItemStatus::Done)
            .count();
        let active = items
            .iter()
            .find(|item| item.status == PlanItemStatus::InProgress)
            .or_else(|| {
                items
                    .iter()
                    .find(|item| item.status == PlanItemStatus::Pending)
            })
            .map(|item| item.text.clone());
        let heading = if tool.name.as_deref().is_some_and(|n| {
            let l = n.to_ascii_lowercase();
            l.contains("plan")
        }) || tool.id.starts_with("plan-")
            || tool.title.to_ascii_lowercase().starts_with("plan")
        {
            "Plan"
        } else {
            "Tasks"
        };
        let signature = plan_signature(&tool.id, &items);
        return Some(PlanSummary {
            signature,
            heading,
            items,
            done,
            total,
            active,
        });
    }
    None
}

fn plan_signature(tool_id: &str, items: &[PlanItem]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tool_id.hash(&mut hasher);
    for item in items {
        item.text.hash(&mut hasher);
        (item.status as u8).hash(&mut hasher);
    }
    hasher.finish()
}

fn parse_tool_plan(tool: &ChatTool) -> Vec<PlanItem> {
    if let Some(output) = tool.output.as_deref() {
        let parsed = parse_checkbox_text(output);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(input) = tool.input.as_deref() {
        let parsed = parse_plan_json(input);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    Vec::new()
}

/// Parses structured checkbox output emitted by Codex (`[x]`), OpenCode (`[>]`), and
/// OMP (`- [ ] Task (in progress)` under `Phase:` headings).
fn parse_checkbox_text(text: &str) -> Vec<PlanItem> {
    let mut items = Vec::new();
    let mut current_phase: Option<String> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Strip optional leading list bullet (`- ` or `* `).
        let after_bullet = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .unwrap_or(trimmed);

        if let Some((mark, rest)) = split_checkbox(after_bullet) {
            let mut body = rest.trim();
            let mut status = match mark {
                'x' | 'X' | '✓' => PlanItemStatus::Done,
                '>' | '~' | '•' => PlanItemStatus::InProgress,
                '-' => PlanItemStatus::Cancelled,
                _ => PlanItemStatus::Pending,
            };
            if let Some(stripped) = body.strip_suffix("(in progress)") {
                body = stripped.trim_end();
                if status == PlanItemStatus::Pending {
                    status = PlanItemStatus::InProgress;
                }
            } else if let Some(stripped) = body.strip_suffix("[in_progress]") {
                body = stripped.trim_end();
                if status == PlanItemStatus::Pending {
                    status = PlanItemStatus::InProgress;
                }
            }
            if !body.is_empty() {
                items.push(PlanItem {
                    text: body.to_owned(),
                    status,
                    phase: current_phase.clone(),
                });
            }
            continue;
        }

        // Phase heading line (e.g. `Phase 1:` in OMP's todo summary).
        if let Some(heading) = trimmed.strip_suffix(':') {
            let lower = heading.to_ascii_lowercase();
            if !heading.is_empty()
                && !lower.starts_with("remaining items")
                && !lower.starts_with("overall")
                && !lower.starts_with("active phase")
            {
                current_phase = Some(heading.to_owned());
            }
        }
    }

    items
}

fn split_checkbox(line: &str) -> Option<(char, &str)> {
    let rest = line.strip_prefix('[')?;
    let mut chars = rest.chars();
    let mark = chars.next()?;
    let after = chars.as_str().strip_prefix(']')?;
    if !matches!(mark, ' ' | 'x' | 'X' | '>' | '-' | '~' | '✓' | '•') {
        return None;
    }
    Some((mark, after))
}

fn parse_status_str(status: &str) -> PlanItemStatus {
    match status.to_ascii_lowercase().as_str() {
        "completed" | "done" | "finished" => PlanItemStatus::Done,
        "in_progress" | "inprogress" | "active" | "running" => PlanItemStatus::InProgress,
        "cancelled" | "canceled" | "skipped" | "abandoned" => PlanItemStatus::Cancelled,
        _ => PlanItemStatus::Pending,
    }
}

fn parse_plan_json(input: &str) -> Vec<PlanItem> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else {
        return Vec::new();
    };
    let mut items = Vec::new();

    // Codex `update_plan`: { "plan": [{ "step": "...", "status": "..." }] }
    if let Some(plan) = value.get("plan").and_then(serde_json::Value::as_array) {
        for entry in plan {
            if let Some(step) = entry.get("step").and_then(serde_json::Value::as_str) {
                let status = entry
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .map(parse_status_str)
                    .unwrap_or(PlanItemStatus::Pending);
                if !step.trim().is_empty() {
                    items.push(PlanItem {
                        text: step.trim().to_owned(),
                        status,
                        phase: None,
                    });
                }
            }
        }
        if !items.is_empty() {
            return items;
        }
    }

    // Claude `TodoWrite` / OpenCode `todowrite`: { "todos": [{ "content": "...", "status": "..." }] }
    if let Some(todos) = value.get("todos").and_then(serde_json::Value::as_array) {
        for entry in todos {
            if let Some(content) = entry.get("content").and_then(serde_json::Value::as_str) {
                let status = entry
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .map(parse_status_str)
                    .unwrap_or(PlanItemStatus::Pending);
                if !content.trim().is_empty() {
                    items.push(PlanItem {
                        text: content.trim().to_owned(),
                        status,
                        phase: None,
                    });
                }
            }
        }
        if !items.is_empty() {
            return items;
        }
    }

    // OMP `todo` init: { "list": [{ "phase": "...", "items": ["..."] }] }
    if let Some(list) = value.get("list").and_then(serde_json::Value::as_array) {
        for phase in list {
            let phase_name = phase
                .get("phase")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            for item in phase
                .get("items")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(text) = item.as_str().filter(|t| !t.trim().is_empty()) {
                    let status = if items.is_empty() {
                        PlanItemStatus::InProgress
                    } else {
                        PlanItemStatus::Pending
                    };
                    items.push(PlanItem {
                        text: text.trim().to_owned(),
                        status,
                        phase: phase_name.clone(),
                    });
                }
            }
        }
    }

    items
}

impl CompiApp {
    /// Toggles the docked plan checklist open or closed for `chat`. Returns `true` if
    /// the chat currently has a plan strip to toggle.
    pub(super) fn toggle_chat_plan(&mut self, chat: &str) -> bool {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return false;
        };
        let Some(state) = model.state.as_ref() else {
            return false;
        };
        let Some(plan) = extract_latest_plan(&state.entries) else {
            return false;
        };
        if model.plan_dismissed == Some(plan.signature) {
            model.plan_dismissed = None;
            model.plan_open = true;
        } else {
            model.plan_open = !model.plan_open;
        }
        true
    }

    /// Renders the compact docked Plan / Tasks strip above the composer when the chat's
    /// transcript holds an active (or un-dismissed completed) plan.
    pub(super) fn render_chat_plan_strip(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        state: &ChatState,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let plan = extract_latest_plan(&state.entries)?;
        if model.plan_dismissed == Some(plan.signature) {
            return None;
        }
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let fg = color(modal_text_color(colors.foreground, &colors));
        let all_done = plan.all_done();
        let ring_tint = if all_done {
            color(colors.added)
        } else {
            color(colors.accent)
        };
        let toggle_id = chat.id.clone();
        let dismiss_id = chat.id.clone();
        let sig = plan.signature;
        let open = model.plan_open;
        let count_label = format!("{}/{}", plan.done, plan.total);
        let summary_text = if all_done {
            "All steps done".to_owned()
        } else {
            plan.active.clone().unwrap_or_default()
        };
        let has_summary = !summary_text.is_empty();

        let header = div()
            .id(chat_element_id("chat-plan-header", &chat.id))
            .w_full()
            .min_w_0()
            .h(ui_rems(28.0))
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .hover(|style| style.bg(color(colors.surface_hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_chat_plan(&toggle_id);
                cx.notify();
            }))
            .child(div().flex_none().child(controls::context_ring(
                plan.fraction(),
                ring_tint,
                12.0,
            )))
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(plan.heading),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(if all_done {
                        color(colors.added)
                    } else {
                        muted
                    })
                    .child(count_label),
            )
            .when(has_summary, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child("·"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(if all_done {
                            color(colors.added)
                        } else {
                            muted
                        })
                        .child(summary_text),
                )
            })
            .when(!has_summary, |row| row.child(div().flex_1()))
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                    .text_color(muted.opacity(0.65))
                    .child(if cfg!(target_os = "macos") {
                        "⌥P"
                    } else {
                        "Alt+P"
                    }),
            )
            .child(div().flex_none().child(controls::glyph(
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                },
                muted,
            )))
            .when(all_done, |row| {
                row.child(
                    icon_button("chat-plan-dismiss", IconName::Close, "Hide finished plan")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(model) = this.chat.chats.get_mut(&dismiss_id) {
                                model.plan_dismissed = Some(sig);
                                model.plan_open = false;
                            }
                            cx.notify();
                        })),
                )
            });

        let body = open.then(|| {
            let mut rows = Vec::new();
            let mut last_phase: Option<&str> = None;
            for (index, item) in plan.items.iter().enumerate() {
                if let Some(phase) = item.phase.as_deref()
                    && last_phase != Some(phase)
                {
                    last_phase = Some(phase);
                    rows.push(
                        div()
                            .id(("chat-plan-phase", index))
                            .pt_1()
                            .pb_0p5()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(phase.to_owned())
                            .into_any_element(),
                    );
                }
                let (glyph, text_col, bold) = match item.status {
                    PlanItemStatus::Done => (
                        controls::glyph(IconName::Check, color(colors.added)).into_any_element(),
                        muted,
                        false,
                    ),
                    PlanItemStatus::InProgress => (
                        div()
                            .size(ui_rems(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(ui_rems(6.0))
                                    .rounded_full()
                                    .bg(color(colors.accent)),
                            )
                            .into_any_element(),
                        fg,
                        true,
                    ),
                    PlanItemStatus::Pending => (
                        div()
                            .size(ui_rems(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(ui_rems(5.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(muted.opacity(0.55)),
                            )
                            .into_any_element(),
                        muted,
                        false,
                    ),
                    PlanItemStatus::Cancelled => (
                        controls::glyph(IconName::Minus, muted.opacity(0.55)).into_any_element(),
                        muted.opacity(0.55),
                        false,
                    ),
                };
                rows.push(
                    div()
                        .id(("chat-plan-item", index))
                        .w_full()
                        .min_w_0()
                        .py_0p5()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().flex_none().pt(px(2.0)).child(glyph))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(text_col)
                                .when(bold, |d| d.font_weight(FontWeight::MEDIUM))
                                .when(
                                    matches!(
                                        item.status,
                                        PlanItemStatus::Done | PlanItemStatus::Cancelled
                                    ),
                                    |d| d.line_through(),
                                )
                                .child(item.text.clone()),
                        )
                        .into_any_element(),
                );
            }
            div()
                .id(chat_element_id("chat-plan-body", &chat.id))
                .w_full()
                .min_w_0()
                .max_h(ui_rems(176.0))
                .overflow_y_scroll()
                .border_t_1()
                .border_color(color(colors.line_subtle()))
                .px_2p5()
                .py_1p5()
                .flex()
                .flex_col()
                .gap_0p5()
                .children(rows)
        });

        Some(
            div()
                .w_full()
                .max_w(ui_rems(rows::CARD_MAX_WIDTH))
                .min_w_0()
                .rounded(ui_rems(RADIUS_CONTROL))
                .border_1()
                .border_color(color(colors.line_subtle()))
                .bg(color(colors.surface))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .children(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::ChatToolStatus;

    fn tool(
        id: &str,
        name: Option<&str>,
        title: &str,
        input: Option<&str>,
        output: Option<&str>,
    ) -> ChatEntry {
        ChatEntry::Tool(Box::new(ChatTool {
            id: id.into(),
            name: name.map(str::to_owned),
            title: title.into(),
            kind: "think".into(),
            status: ChatToolStatus::Completed,
            input: input.map(str::to_owned),
            output: output.map(str::to_owned),
            locations: Vec::new(),
            diffs: Vec::new(),
            agents: Vec::new(),
            waits_on_agents: false,
            started_ms: 0,
            ended_ms: None,
        }))
    }

    #[test]
    fn parses_omp_todo_output_with_phases_and_in_progress() {
        let entries = vec![tool(
            "t1",
            Some("todo"),
            "Update tasks",
            None,
            Some(
                "Overall: 1/3 done, 2 open.\nActive phase 1/2 \"Phase 1\" (1/2).\n  Phase 1:\n    - [x] Read config\n    - [ ] Patch parser (in progress)\n  Phase 2:\n    - [ ] Run tests\n",
            ),
        )];
        let plan = extract_latest_plan(&entries).expect("omp plan");
        assert_eq!(plan.heading, "Tasks");
        assert_eq!(plan.done, 1);
        assert_eq!(plan.total, 3);
        assert_eq!(plan.active.as_deref(), Some("Patch parser"));
        assert_eq!(plan.items[0].phase.as_deref(), Some("Phase 1"));
        assert_eq!(plan.items[1].status, PlanItemStatus::InProgress);
        assert_eq!(plan.items[2].phase.as_deref(), Some("Phase 2"));
    }

    #[test]
    fn parses_codex_plan_and_opencode_todos_and_claude_json() {
        let codex = vec![tool(
            "plan-1",
            Some("update_plan"),
            "Plan · 1 of 2 done",
            None,
            Some("[x] Inspect daemon\n[>] Patch client"),
        )];
        let plan = extract_latest_plan(&codex).expect("codex plan");
        assert_eq!(plan.heading, "Plan");
        assert_eq!(plan.done, 1);
        assert_eq!(plan.total, 2);
        assert_eq!(plan.active.as_deref(), Some("Patch client"));

        let claude = vec![tool(
            "c1",
            Some("TodoWrite"),
            "Update the to-do list",
            Some(r#"{"todos":[{"content":"A","status":"completed"},{"content":"B","status":"in_progress"}]}"#),
            None,
        )];
        let plan = extract_latest_plan(&claude).expect("claude todos");
        assert_eq!(plan.done, 1);
        assert_eq!(plan.total, 2);
        assert_eq!(plan.active.as_deref(), Some("B"));
    }
}
