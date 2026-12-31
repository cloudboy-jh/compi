//! The docked task card. Its clock belongs to the chat, not a frame.
//!
//! Reads the most recent plan or todo tool entry across harnesses (OMP `todo`, Codex
//! `update_plan`, OpenCode `todowrite`, Claude `TodoWrite`) without any protocol changes.
use super::*;
use compi_protocol::chat::{ChatEntry, ChatTool, ChatToolStatus};
use gpui::AnimationExt as _;

const HIDE_AFTER: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct PlanStrip {
    pub(super) plan: Option<PlanSummary>,
    pub(super) open: bool,
    dismissed: bool,
    expired_while_open: bool,
    hide_task: Option<gpui::Task<()>>,
    pub(super) scroll: ScrollHandle,
    ring: Option<motion::Tween>,
    popup: Option<motion::Tween>,
    fade: Option<motion::Tween>,
    fresh: Vec<usize>,
    changed_at: Option<Instant>,
}

pub(super) fn changes_plan(event: &ChatWatchEvent, state: Option<&ChatState>) -> bool {
    let plan = |entry: &ChatEntry| matches!(entry, ChatEntry::Tool(t) if is_plan_tool(t));
    match event {
        ChatWatchEvent::Watching(_) | ChatWatchEvent::Changed(ChatEvent::Reset { .. }) => true,
        ChatWatchEvent::Changed(ChatEvent::Entry { entry }) => plan(entry),
        ChatWatchEvent::Changed(ChatEvent::Replace { index, entry }) => {
            plan(entry) || state.and_then(|s| s.entries.get(*index)).is_some_and(plan)
        }
        _ => false,
    }
}

fn transition(from: f32, to: f32, duration: Duration) -> motion::Tween {
    let mut tween = motion::Tween::new(from, duration, motion::ease_out_cubic);
    tween.start(from, to);
    tween
}

fn value(tween: Option<motion::Tween>, rest: f32, now: Instant) -> f32 {
    if motion::reduced() {
        return rest;
    }
    tween.map_or(rest, |t| t.value_at(now))
}

impl PlanStrip {
    pub(super) fn refresh(
        &mut self,
        entries: &[ChatEntry],
        chat: &Arc<str>,
        cx: &mut Context<CompiApp>,
    ) {
        let Some(delay) = self.update(extract_latest_plan(entries), now_ms()) else {
            return;
        };
        let chat = chat.clone();
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                if let Some(model) = this.chat.chats.get_mut(&*chat) {
                    model.plan_strip.expire();
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn update(&mut self, plan: Option<PlanSummary>, now_ms: u64) -> Option<Duration> {
        let old = std::mem::replace(&mut self.plan, plan);
        if old.as_ref().map(|p| p.signature) == self.plan.as_ref().map(|p| p.signature) {
            return None;
        }
        // Dropping the old task cancels its pending wake-up, even across a plan revision.
        self.hide_task = None;
        self.fade = None;
        self.expired_while_open = false;
        self.fresh.clear();
        self.changed_at = None;
        let was_hidden = std::mem::take(&mut self.dismissed);
        let Some(plan) = &self.plan else {
            *self = Self::default();
            return None;
        };
        let now = Instant::now();
        let fraction = plan.fraction();
        let from = old
            .as_ref()
            .filter(|_| !was_hidden)
            .map_or(fraction, |old| value(self.ring, old.fraction(), now));
        self.ring = Some(transition(
            from,
            fraction,
            motion::layout().mul_f32(5. / 3.),
        ));
        if self.open
            && !motion::reduced()
            && let Some(old) = &old
        {
            for (index, item) in plan.items.iter().enumerate() {
                if item.status == PlanItemStatus::Done
                    && old.items.get(index).is_some_and(|prev| {
                        prev.status != PlanItemStatus::Done
                            && prev.text == item.text
                            && prev.phase == item.phase
                    })
                {
                    self.fresh.push(index);
                }
            }
            self.changed_at = Some(now);
        }
        if !plan.all_done() {
            return None;
        }
        let age = Duration::from_millis(now_ms.saturating_sub(plan.ended_ms.unwrap_or(now_ms)));
        if age >= HIDE_AFTER {
            // A restored, already expired list must not flash on screen.
            self.dismissed = !self.open;
            self.expired_while_open = self.open;
            return None;
        }
        Some(HIDE_AFTER - age)
    }

    fn expire(&mut self) {
        self.hide_task = None;
        if self.open {
            self.expired_while_open = true;
        } else {
            self.dismiss();
        }
    }

    fn dismiss(&mut self) {
        self.hide_task = None;
        self.expired_while_open = false;
        self.close();
        self.dismissed = true;
        self.fade = Some(transition(1., 0., motion::overlay_in()));
    }

    pub(super) fn close(&mut self) -> bool {
        if !std::mem::take(&mut self.open) {
            return false;
        }
        self.popup = Some(transition(
            value(self.popup, 1., Instant::now()),
            0.,
            motion::overlay_out(),
        ));
        if std::mem::take(&mut self.expired_while_open) {
            self.dismissed = true;
            self.fade = Some(transition(1., 0., motion::overlay_in()));
        }
        true
    }

    fn toggle(&mut self) -> bool {
        if self.close() {
            return true;
        }
        let Some(plan) = &self.plan else { return false };
        self.open = true;
        self.dismissed = false;
        self.fade = None;
        self.popup = Some(transition(
            value(self.popup, 0., Instant::now()),
            1.,
            motion::current().panel_in,
        ));
        self.scroll = ScrollHandle::new();
        let mut phase = None;
        let mut row = 0;
        let active = plan
            .items
            .iter()
            .position(|item| item.status == PlanItemStatus::InProgress)
            .or_else(|| {
                plan.items
                    .iter()
                    .position(|item| item.status == PlanItemStatus::Pending)
            });
        for (index, item) in plan.items.iter().enumerate() {
            if item.phase.is_some() && phase != item.phase.as_deref() {
                row += 1;
                phase = item.phase.as_deref();
            }
            if active == Some(index) {
                self.scroll.scroll_to_item(row);
                break;
            }
            row += 1;
        }
        true
    }

    pub(super) fn opacity(&self, now: Instant) -> f32 {
        value(self.fade, if self.dismissed { 0. } else { 1. }, now)
    }

    fn popup_progress(&self, now: Instant) -> f32 {
        value(self.popup, if self.open { 1. } else { 0. }, now)
    }

    pub(super) fn moving(&self, now: Instant) -> bool {
        !motion::reduced()
            && ([self.ring, self.popup, self.fade]
                .into_iter()
                .flatten()
                .any(|t| !t.finished(now))
                || self.changed_at.is_some_and(|at| {
                    !self.fresh.is_empty() && now.duration_since(at) < motion::layout()
                }))
    }

    pub(super) fn progress(&self, plan: &PlanSummary, now: Instant) -> f32 {
        value(self.ring, plan.fraction(), now)
    }
}

/// One item in the docked checklist.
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
    ended_ms: Option<u64>,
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
    tool.name.as_deref().is_some_and(|name| {
        ["todo", "todowrite", "todo_write", "update_plan", "plan"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
    }) || tool.id.starts_with("plan-")
        || tool.id.starts_with("todo-")
        || ["plan ·", "todos ·"].iter().any(|prefix| {
            tool.title
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
        || tool.title.eq_ignore_ascii_case("update the to-do list")
}

fn successful_plan(tool: &ChatTool) -> bool {
    tool.status == ChatToolStatus::Completed
        && tool.agents.is_empty()
        && tool.diffs.is_empty()
        && is_plan_tool(tool)
}

/// A successful update with no usable replacement must stay in the transcript.
pub(super) fn absorbed(tool: &ChatTool) -> bool {
    successful_plan(tool)
        && (tool
            .output
            .as_deref()
            .is_some_and(|output| output.lines().any(|line| checkbox(line).is_some()))
            || tool
                .input
                .as_deref()
                .is_some_and(|input| !parse_plan_json(input).is_empty()))
}

/// Finds the latest non-empty plan / todo list in `entries`.
pub(super) fn extract_latest_plan(entries: &[ChatEntry]) -> Option<PlanSummary> {
    for entry in entries.iter().rev() {
        let ChatEntry::Tool(tool) = entry else {
            continue;
        };
        if !successful_plan(tool) {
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
            ended_ms: tool.ended_ms,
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
        item.phase.hash(&mut hasher);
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
        if let Some((status, body)) = checkbox(trimmed) {
            items.push(PlanItem {
                text: body.to_owned(),
                status,
                phase: current_phase.clone(),
            });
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

fn checkbox(line: &str) -> Option<(PlanItemStatus, &str)> {
    let line = line.trim();
    let (mark, text) = split_checkbox(
        line.strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line),
    )?;
    let text = text.trim();
    let current = text
        .strip_suffix("(in progress)")
        .or_else(|| text.strip_suffix("[in_progress]"));
    let status = match mark {
        'x' | 'X' | '✓' => PlanItemStatus::Done,
        '-' => PlanItemStatus::Cancelled,
        ' ' if current.is_none() => PlanItemStatus::Pending,
        _ => PlanItemStatus::InProgress,
    };
    let body = current.unwrap_or(text).trim_end();
    (!body.is_empty()).then_some((status, body))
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
    pub(super) fn toggle_chat_plan(&mut self, chat: &str) -> bool {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return false;
        };
        if model.unfolded.decision || model.figure_preview.is_some() || !model.plan_strip.toggle() {
            return false;
        }
        model.agents_open = false;
        model.completion = None;
        true
    }

    pub(super) fn render_task_card(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        plan: &PlanSummary,
        width: f32,
        room: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let strip = &model.plan_strip;
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let fg = color(modal_text_color(colors.foreground, &colors));
        let done = plan.all_done();
        let tint = color(if done { colors.added } else { colors.accent });
        let summary = if done {
            Some("All steps done")
        } else {
            plan.active.as_deref()
        };
        let now = Instant::now();
        let toggle = chat.id.clone();
        let dismiss = chat.id.clone();
        let signature = plan.signature;
        let header = div()
            .id(chat_element_id("chat-plan-header", &chat.id))
            .flex_1()
            .min_w_0()
            .h_full()
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .whitespace_nowrap()
            .when(!model.unfolded.decision, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(color(colors.surface_hover)))
                    .tooltip(controls::tooltip(
                        summary.unwrap_or(plan.heading).to_owned(),
                        None,
                        Some("alt-p"),
                    ))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_chat_plan(&toggle);
                        cx.notify();
                    }))
            })
            .child(div().flex_none().child(controls::context_ring(
                strip.progress(plan, now),
                tint,
                12.,
            )))
            .when(width >= 170., |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(fg)
                        .font_weight(FontWeight::MEDIUM)
                        .child(plan.heading),
                )
            })
            .child(
                div()
                    .flex_none()
                    .when(done, |d| d.text_color(tint))
                    .child(format!("{}/{}", plan.done, plan.total)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(done, |d| d.text_color(tint))
                    .when_some(summary.filter(|_| width >= 220.), |d, text| {
                        d.child(format!("·  {text}"))
                    }),
            )
            .when(width >= 320., |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.))
                        .text_color(muted.opacity(0.65))
                        .child(if cfg!(target_os = "macos") {
                            "⌥P"
                        } else {
                            "Alt+P"
                        }),
                )
            })
            .child(div().flex_none().child(controls::glyph(
                if strip.open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                },
                muted,
            )));
        let row = div()
            .flex_none()
            .h(ui_rems(28.))
            .flex()
            .items_center()
            .child(header)
            .when(done, |row| {
                row.pr_1().child(
                    icon_button("chat-plan-dismiss", IconName::Close, "Hide finished tasks")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(model) = this.chat.chats.get_mut(&dismiss)
                                && model
                                    .plan_strip
                                    .plan
                                    .as_ref()
                                    .is_some_and(|p| p.signature == signature)
                            {
                                model.plan_strip.dismiss();
                                cx.notify();
                            }
                        })),
                )
            });
        let reveal = strip.popup_progress(now);
        div()
            .w(ui_rems(width))
            .max_w_full()
            .min_w_0()
            .rounded(ui_rems(RADIUS_CONTROL))
            .border_1()
            .border_color(color(colors.line_subtle()))
            .bg(color(colors.surface))
            .overflow_hidden()
            .opacity(strip.opacity(now))
            .flex()
            .flex_col()
            .child(row)
            .when(reveal > 0. && room > 0., |card| {
                card.child(
                    self.render_checklist(&chat.id, strip, plan)
                        .max_h(ui_rems(room.min(176.) * reveal))
                        .opacity(reveal),
                )
            })
            .into_any_element()
    }

    fn render_checklist(
        &self,
        chat: &str,
        strip: &PlanStrip,
        plan: &PlanSummary,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let fg = color(modal_text_color(colors.foreground, &colors));
        let now = Instant::now();
        let elapsed = strip.changed_at.map(|at| now.duration_since(at));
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
                        .flex_none()
                        .pt_1()
                        .pb_0p5()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(phase.to_owned())
                        .into_any_element(),
                );
            }
            let done = item.status == PlanItemStatus::Done;
            let fresh = !motion::reduced()
                && elapsed.is_some_and(|e| e < motion::layout())
                && strip.fresh.contains(&index);
            let check = if fresh {
                motion::ease_out_cubic(
                    elapsed.unwrap().as_secs_f32() * 1.5 / motion::layout().as_secs_f32(),
                )
            } else {
                1.
            };
            let (glyph, text_col, bold) = match item.status {
                PlanItemStatus::Done => (
                    div()
                        .opacity(check)
                        .child(controls::glyph(IconName::Check, color(colors.added)))
                        .into_any_element(),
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
                                .bg(color(colors.accent))
                                .map(|dot| {
                                    if motion::reduced() {
                                        dot.into_any_element()
                                    } else {
                                        dot.with_animation(
                                            ("chat-task-pulse", index),
                                            gpui::Animation::new(Duration::from_millis(1600))
                                                .repeat()
                                                .with_easing(gpui::pulsating_between(0.45, 1.)),
                                            |dot, alpha| dot.opacity(alpha),
                                        )
                                        .into_any_element()
                                    }
                                }),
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
                    .flex_none()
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
                            .when(done || item.status == PlanItemStatus::Cancelled, |mut d| {
                                let alpha = if fresh {
                                    motion::ease_out_cubic(
                                        elapsed.unwrap().as_secs_f32()
                                            / motion::layout().as_secs_f32(),
                                    )
                                } else {
                                    1.
                                };
                                d.text_style().strikethrough = Some(gpui::StrikethroughStyle {
                                    thickness: px(1.),
                                    color: Some(text_col.opacity(alpha)),
                                });
                                d
                            })
                            .child(item.text.clone()),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id(chat_element_id("chat-plan-body", chat))
            .border_t_1()
            .border_color(color(colors.line_subtle()))
            .track_scroll(&strip.scroll)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .px_2p5()
            .py_1p5()
            .children(rows)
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

    fn tasks(output: &str, ended_ms: Option<u64>) -> Option<PlanSummary> {
        let mut entry = tool("t1", Some("todo"), "Update tasks", None, Some(output));
        if let ChatEntry::Tool(tool) = &mut entry {
            tool.ended_ms = ended_ms;
        }
        extract_latest_plan(&[entry])
    }

    #[test]
    fn finished_tasks_expire_two_minutes_after_completion_even_on_reconnect() {
        let done = || tasks("[x] Build", Some(1_000));
        let mut strip = PlanStrip::default();
        assert_eq!(
            strip.update(done(), 120_999),
            Some(Duration::from_millis(1))
        );
        assert!(!strip.dismissed);
        let mut restored = PlanStrip::default();
        assert_eq!(restored.update(done(), 121_000), None);
        assert!(restored.dismissed);
        assert!(restored.toggle());
        assert!(restored.open && !restored.dismissed);
        assert_eq!(restored.update(done(), 180_000), None);
        assert!(restored.open && !restored.dismissed);
    }

    #[test]
    fn reading_defers_expiry_and_a_revision_cancels_it() {
        let mut strip = PlanStrip::default();
        let done = || tasks("[x] Build", None);
        assert_eq!(strip.update(done(), 1), Some(Duration::from_secs(120)));
        assert_eq!(strip.update(done(), 30_000), None);
        assert!(strip.toggle());
        strip.expire();
        assert!(strip.open && !strip.dismissed);
        strip.close();
        assert!(strip.dismissed);
        strip.toggle();
        strip.expire();
        assert_eq!(
            strip.update(tasks("[x] Build\n[>] Test", Some(1)), 200_000),
            None
        );
        strip.close();
        assert!(!strip.dismissed);
        assert_eq!(
            strip.update(done(), 201_000),
            Some(Duration::from_secs(120))
        );
    }

    #[test]
    fn failed_or_partial_update_never_overwrites_progress() {
        let good = tool("good", Some("todo"), "", None, Some("[>] Test"));
        for status in [
            ChatToolStatus::Failed,
            ChatToolStatus::Stopped,
            ChatToolStatus::Running,
        ] {
            let mut bad = tool("bad", Some("todo"), "", None, Some("[x] Test"));
            if let ChatEntry::Tool(t) = &mut bad {
                t.status = status;
                assert!(!absorbed(t));
            }
            let summary = extract_latest_plan(&[good.clone(), bad]).unwrap();
            assert_eq!(summary.active.as_deref(), Some("Test"));
        }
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
            Some(
                r#"{"todos":[{"content":"A","status":"completed"},{"content":"B","status":"in_progress"}]}"#,
            ),
            None,
        )];
        let plan = extract_latest_plan(&claude).expect("claude todos");
        assert_eq!(plan.done, 1);
        assert_eq!(plan.total, 2);
        assert_eq!(plan.active.as_deref(), Some("B"));
    }
}
