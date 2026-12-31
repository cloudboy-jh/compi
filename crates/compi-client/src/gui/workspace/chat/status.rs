//! Activity and running agents beside the docked task card.
use super::*;
use gpui::{Bounds, IntoElement, RenderOnce};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Geometry {
    pub(super) top: Cell<Pixels>,
    width: Cell<f32>,
    room: Cell<f32>,
    agents: Cell<Option<Bounds<Pixels>>>,
}

#[derive(Clone, Copy)]
struct Fit {
    card_width: f32,
    stacked: bool,
    activity: bool,
    agent_name: bool,
}

impl Fit {
    fn new(width: f32, tasks: bool, agents: bool) -> Self {
        let stacked = tasks && width < if agents { 660. } else { 560. };
        let card_width = if !tasks {
            0.
        } else if stacked {
            width
        } else {
            (width * 0.6).min(rows::CARD_MAX_WIDTH)
        };
        let available = width
            - if tasks && !stacked {
                card_width + 8.
            } else {
                0.
            }
            - if agents { 58. } else { 0. };
        Self {
            card_width,
            stacked,
            activity: available >= 126.,
            agent_name: available >= 270.,
        }
    }
}

/// Fade through a single text layer. The clock, ring and count stay visible.
#[derive(IntoElement)]
struct Label {
    key: &'static str,
    text: SharedString,
    duration: Duration,
}

struct Swap {
    visible: SharedString,
    opacity: motion::Tween,
}

impl Swap {
    fn new(text: SharedString) -> Self {
        Self {
            visible: text,
            opacity: motion::Tween::new(1., Duration::ZERO, motion::ease_out_cubic),
        }
    }

    fn update(&mut self, text: SharedString, duration: Duration, now: Instant, snap: bool) -> f32 {
        if snap {
            self.visible = text;
            self.opacity.start_at(1., 1., now, true);
            return 1.;
        }
        let alpha = self.opacity.value_at(now);
        // Take the latest request only at the invisible frame. A reversal before
        // then brings back the original label without flashing an intermediate one.
        let target = if alpha == 0. {
            self.visible = text;
            1.
        } else if self.visible == text {
            1.
        } else {
            0.
        };
        if target != self.opacity.target() {
            let remaining = (duration / 2).mul_f32((target - alpha).abs());
            let ease: fn(f32) -> f32 = if target == 0. {
                |t| t
            } else {
                motion::ease_out_cubic
            };
            self.opacity = motion::Tween::new(alpha, remaining, ease);
            self.opacity.start_at(alpha, target, now, false);
        }
        alpha
    }
}

impl RenderOnce for Label {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.key, cx, |_, _| Swap::new(self.text.clone()));
        state.update(cx, |swap, _| {
            let alpha = swap.update(self.text, self.duration, Instant::now(), motion::reduced());
            if alpha != swap.opacity.target() {
                window.request_animation_frame();
            }
            div()
                .min_w_0()
                .truncate()
                .opacity(alpha)
                .child(swap.visible.clone())
        })
    }
}

fn trigger_bounds(geometry: &Rc<Geometry>) -> impl IntoElement {
    let geometry = geometry.clone();
    gpui::canvas(
        move |bounds, _, _| geometry.agents.set(Some(bounds)),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Keep agent-written intent, but turn raw tool arguments into a glanceable status.
/// The tool disclosure retains the original steps and paths.
fn agent_action(activity: Option<&str>) -> (IconName, SharedString) {
    let Some(text) = activity.map(str::trim).filter(|s| !s.is_empty()) else {
        return (IconName::Bot, "Working".into());
    };
    let (tool, args) = text.split_once(' ').unwrap_or((text, ""));
    match tool {
        "read" | "edit" | "write" => {
            if args.starts_with("agent://") {
                let update = if tool == "read" {
                    "Checking a teammate’s update"
                } else {
                    "Sending an update"
                };
                return (IconName::MessageSquare, update.into());
            }
            let (icon, verb) = match tool {
                "read" => (IconName::FileText, "Reading"),
                "edit" => (IconName::FilePen, "Editing"),
                _ => (IconName::FilePen, "Writing"),
            };
            let file = args
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .split(':')
                .next()
                .unwrap_or_default();
            if file.is_empty() || args.starts_with('{') {
                (icon, verb.into())
            } else {
                (icon, format!("{verb} {file}").into())
            }
        }
        "bash" | "shell" => {
            let mut parts = args.split_whitespace();
            let action = match parts.next() {
                Some("lsp") => return (IconName::FileSearch, "Checking code references".into()),
                Some(program @ ("cargo" | "git" | "npm" | "pnpm" | "bun")) => match parts.next() {
                    Some(subcommand) if subcommand.chars().all(|c| c.is_ascii_alphabetic()) => {
                        format!("Running {program} {subcommand}").into()
                    }
                    _ => format!("Running {program}").into(),
                },
                _ => "Running a command".into(),
            };
            (IconName::SquareTerminal, action)
        }
        "grep" | "find" | "glob" => (IconName::FileSearch, "Searching the project".into()),
        "web_search" => (IconName::Globe, "Searching the web".into()),
        "eval" => (IconName::SquareTerminal, "Running code".into()),
        "wait" => (IconName::Clock, "Waiting for results".into()),
        _ => (IconName::Bot, text.into()),
    }
}

impl CompiApp {
    pub(super) fn dismiss_chat_overlay(&mut self, chat: &str, key: &Keystroke) -> bool {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return false;
        };
        if key.key == "escape" && key.modifiers == Default::default() {
            return model.figure_preview.take().is_some()
                || model.plan_strip.close()
                || std::mem::take(&mut model.agents_open);
        }
        false
    }

    fn toggle_activity(&mut self, chat: &str, index: usize) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if model.unfolded.revealed == Some(index) {
            self.toggle_chat_row(chat, index);
            return;
        }
        if matches!(model.rows.get(index), Some(ChatRow::Thought { .. })) {
            if let ChatRow::Thought { open, .. } = &mut Rc::make_mut(&mut model.rows)[index] {
                *open = true;
            }
            Rc::make_mut(&mut model.disclosures).open(Disclosure::RowBody(index));
            model.reveal(index);
            model.scroller.remeasure_row(index);
            model.scroller.scroll_to_row(index);
            model.touch_transcript();
        } else {
            self.reveal_chat_tool(chat, index, None);
        }
    }

    pub(super) fn render_chat_status(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        state: &ChatState,
        resume_question: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let fg = color(modal_text_color(colors.foreground, &colors));
        let now = Instant::now();
        let geometry = &model.status_bounds;
        let strip = &model.plan_strip;
        let opacity = strip.opacity(now);
        let plan = strip.plan.as_ref().filter(|_| opacity > 0.);
        let running = if self.config.chat_agents_bar {
            rows::running_agents(&state.entries)
        } else {
            Vec::new()
        };
        let count = running.len();
        let resume = resume_question.is_some();
        let fit = Fit::new(geometry.width.get(), plan.is_some(), count != 0);
        let measured = geometry.clone();
        let moving = strip.moving(now);
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let unit = ui_rems(1.).to_pixels(window.rem_size());
                let width = f32::from(bounds.size.width) / f32::from(unit);
                // Measure from the fixed composer edge, not the expanding card's top.
                let room = (f32::from(bounds.bottom() - measured.top.get()) / f32::from(unit)
                    - 14.)
                    .clamp(0., 420.);
                if measured.width.replace(width) != width || measured.room.get() != room {
                    measured.room.set(room);
                    window.refresh();
                }
                if moving {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let mut status = div()
            .id(chat_element_id("chat-status", &chat.id))
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .flex()
            .when(fit.stacked, |d| d.flex_col())
            .items_start()
            .justify_end()
            .gap_2()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(muted)
            .child(measure);
        let line_height = if resume || plan.is_some() && !fit.stacked {
            30.
        } else {
            HEIGHT_INLINE
        };
        let mut line = div()
            .relative()
            .min_w_0()
            .when(fit.stacked, |d| d.w_full())
            .when(!fit.stacked, |d| d.flex_1())
            .h(ui_rems(line_height))
            .flex()
            .items_center()
            .gap_1p5();
        let decision = model.unfolded.decision;
        let mut left = div().flex_1().min_w_0().flex().items_center().gap_1p5();
        let mut source = None;
        let mut elapsed = None;
        let label = if resume {
            None
        } else if state.permission.is_some() {
            Some("Awaiting approval".to_owned())
        } else if state.question.is_some() {
            Some("Awaiting answer".to_owned())
        } else {
            match &state.status {
                ChatStatus::Starting => Some(format!("Starting {}…", chat.harness.name())),
                ChatStatus::Working { since_ms } => {
                    elapsed = Some(duration_label(now_ms().saturating_sub(*since_ms)));
                    if let Some((index, activity)) =
                        rows::live_activity(&state.entries, &model.folder)
                    {
                        let entry = &state.entries[index];
                        if matches!(entry, ChatEntry::Tool(t) if !t.agents.is_empty() || t.waits_on_agents)
                            && count > 0
                        {
                            None
                        } else if matches!(entry, ChatEntry::Tool(_))
                            && model
                                .plan
                                .get(index)
                                .is_some_and(|row| row.body != timeline::Body::Hidden)
                            && model.unfolded.revealed != Some(index)
                        {
                            // The transcript already names this operation and shows its output.
                            None
                        } else {
                            source = Some(index);
                            Some(activity)
                        }
                    } else {
                        Some("Working".to_owned())
                    }
                }
                ChatStatus::Ready | ChatStatus::Failed { .. } => None,
            }
        };
        let active = resume || label.is_some() || elapsed.is_some() || count > 0;
        if let Some(button) = resume_question {
            left = left.child(button);
        } else if active {
            let id = chat.id.clone();
            let words = label.filter(|_| fit.activity || elapsed.is_none());
            let show_separator = words.is_some() && elapsed.is_some();
            left = left.child(
                div()
                    .id("chat-activity")
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(!decision, |d| {
                        d.child(div().flex_none().child(controls::spinner(muted)))
                    })
                    .when_some(words, |d, text| {
                        d.child(Label {
                            key: "activity-text",
                            text: text.into(),
                            duration: motion::current().hover,
                        })
                    })
                    .when(show_separator, |d| d.child("·"))
                    .when_some(elapsed, |d, time| {
                        d.child(div().flex_none().whitespace_nowrap().child(time))
                    })
                    .when_some(source, |d, index| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(fg))
                            .tooltip(controls::tooltip("Toggle activity details", None, None))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.toggle_activity(&id, index);
                                cx.notify();
                            }))
                    }),
            );
        }
        line = line.child(left);
        if count > 0 {
            let id = chat.id.clone();
            let noun = if count == 1 {
                "sub-agent"
            } else {
                "sub-agents"
            };
            let caption = if fit.agent_name {
                format!("{count} {noun} running")
            } else {
                format!("{count} agent{}", if count == 1 { "" } else { "s" })
            };
            line = line.child(
                div()
                    .id("chat-agents")
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .gap_1p5()
                    .child(controls::glyph(IconName::Bot, muted))
                    .child(caption)
                    .child(trigger_bounds(geometry))
                    .when(!decision, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(fg))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(model) = this.chat.chats.get_mut(&id) {
                                    model.plan_strip.close();
                                    model.agents_open = !model.agents_open;
                                    cx.notify();
                                }
                            }))
                    }),
            );
        }
        let room = geometry.room.get();
        let agent_room = room
            - if fit.stacked {
                HEIGHT_INLINE + 38.
            } else {
                30.
            };
        if !decision && agent_room > 0. && model.agents_open && count > 0 {
            let close = chat.id.clone();
            let anchor = geometry.clone();
            let listed = running
                .into_iter()
                .enumerate()
                .map(|(position, (tool, agent))| {
                    let id = chat.id.clone();
                    let name: SharedString = agent.id.as_str().into();
                    let (icon, action) = agent_action(agent.activity.as_deref());
                    div()
                        .id(("chat-status-agent", position))
                        .px_3()
                        .py_2()
                        .rounded(ui_rems(RADIUS_CONTROL))
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|s| s.bg(color(colors.surface_hover)))
                        .child(controls::glyph(
                            icon,
                            color(modal_text_color(colors.accent, &colors)),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                        .child(name.clone()),
                                )
                                .child(div().truncate().text_color(muted).child(action)),
                        )
                        .when_some(rows::agent_time(agent), |line, elapsed| {
                            line.child(div().flex_none().text_color(muted).child(elapsed))
                        })
                        .child(controls::glyph(IconName::ChevronRight, muted))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.reveal_chat_tool(&id, tool, Some(&name));
                            cx.notify();
                        }))
                });
            let content = div()
                .id("running-agents")
                .p_1()
                .max_h(ui_rems(agent_room.min(360.)))
                .overflow_y_scroll()
                .children(listed);
            line = line.child(
                div()
                    .absolute()
                    .right_0()
                    .bottom_full()
                    .mb(ui_rems(4.))
                    .w_full()
                    .max_w(ui_rems(380.))
                    .min_w_0()
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .border_1()
                    .border_color(color(colors.line()))
                    .bg(color(colors.raised()))
                    .shadow(controls::overlay_shadow(colors.is_dark()))
                    .text_color(fg)
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if anchor
                            .agents
                            .get()
                            .is_some_and(|b| b.contains(&event.position))
                        {
                            return;
                        }
                        if let Some(model) = this.chat.chats.get_mut(&close) {
                            model.agents_open = false;
                            cx.notify();
                        }
                    }))
                    .child(content),
            );
        }
        if active {
            status = status.child(line);
        }
        if let Some(plan) = plan {
            let body_room = room
                - 30.
                - if fit.stacked && active {
                    line_height + 8.
                } else {
                    0.
                };
            status = status.child(self.render_task_card(
                chat,
                model,
                plan,
                fit.card_width,
                body_room,
                cx,
            ));
        }
        status.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_rows_keep_intents_but_hide_long_commands_and_routing_ids() {
        for (activity, label) in [
            (
                "read crates/compi-daemon/src/chat/acp.rs:191-279",
                "Reading acp.rs",
            ),
            (r"edit C:\work\project\src\main.rs", "Editing main.rs"),
            ("write agent://acp:long-identifier", "Sending an update"),
            (
                "bash lsp references --file crates/example.rs",
                "Checking code references",
            ),
            ("bash cargo test -p compi-client", "Running cargo test"),
            ("Checking saved sessions", "Checking saved sessions"),
        ] {
            assert_eq!(agent_action(Some(activity)).1.as_ref(), label);
        }
    }

    #[test]
    fn changing_labels_switch_only_at_zero_and_skip_superseded_text() {
        let start = Instant::now();
        let duration = Duration::from_millis(180);
        let mut label = Swap::new("Review layout".into());
        let mut frame = |ms, text: &'static str| {
            let alpha = label.update(
                text.into(),
                duration,
                start + Duration::from_millis(ms),
                false,
            );
            (label.visible.clone(), alpha)
        };
        assert_eq!(frame(0, "Tasks"), ("Review layout".into(), 1.));
        let (text, alpha) = frame(45, "Draw diagrams");
        assert_eq!(text, "Review layout");
        assert!(alpha > 0. && alpha < 1.);
        assert_eq!(frame(90, "Draw diagrams"), ("Draw diagrams".into(), 0.));
        assert_eq!(frame(180, "Draw diagrams"), ("Draw diagrams".into(), 1.));
    }

    #[test]
    fn reversing_a_disclosure_keeps_the_visible_words_and_off_snaps() {
        let start = Instant::now();
        let duration = Duration::from_millis(120);
        let mut label = Swap::new("Patch parser".into());
        label.update("Tasks".into(), duration, start, false);
        let halfway = start + duration / 4;
        let alpha = label.update("Patch parser".into(), duration, halfway, false);
        assert!(alpha > 0. && alpha < 1.);
        assert_eq!(label.visible.as_ref(), "Patch parser");
        assert_eq!(
            label.update("Patch parser".into(), duration, start + duration / 2, false),
            1.
        );
        label.update("Tasks".into(), duration, start + duration, false);
        assert_eq!(
            label.update(
                "All done".into(),
                duration,
                start + duration + duration / 4,
                true
            ),
            1.
        );
        assert_eq!(label.visible.as_ref(), "All done");
    }

    #[test]
    fn narrow_splits_budget_the_task_and_activity_lines_independently() {
        let wide = Fit::new(960., true, true);
        assert!(!wide.stacked && wide.activity && wide.agent_name);
        let split = Fit::new(300., true, true);
        assert!(split.stacked && split.activity && !split.agent_name);
        assert_eq!(split.card_width, 300.);
        let tiny = Fit::new(180., true, true);
        assert!(tiny.stacked && !tiny.activity);
        assert!(Fit::new(180., true, false).activity);
    }
}
