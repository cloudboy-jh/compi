//! One stable line above the composer. The two disclosures float within the pane;
//! neither participates in the transcript's layout or takes the draft's focus.
use super::*;
use gpui::{Bounds, IntoElement, RenderOnce};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Geometry {
    pub(super) top: Cell<Pixels>,
    width: Cell<f32>,
    room: Cell<Pixels>,
    tasks: Cell<Option<Bounds<Pixels>>>,
    agents: Cell<Option<Bounds<Pixels>>>,
}

#[derive(Clone, Copy)]
struct Fit {
    task_name: bool,
    activity: bool,
    agent_name: bool,
}

impl Fit {
    fn new(width: f32, tasks: bool, agents: bool) -> Self {
        // Width is in chat-scaled units. Keep the clock, count and agent target even
        // after sacrificing the variable-length strings.
        let available = width - if agents { 58. } else { 0. };
        Self {
            task_name: available >= 340.,
            activity: available >= if tasks { 212. } else { 126. },
            agent_name: available >= if tasks { 480. } else { 270. },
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

fn trigger_bounds(geometry: &Rc<Geometry>, tasks: bool) -> impl IntoElement {
    let geometry = geometry.clone();
    gpui::canvas(
        move |bounds, _, _| {
            if tasks {
                geometry.tasks.set(Some(bounds));
            } else {
                geometry.agents.set(Some(bounds));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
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
        let fit = Fit::new(geometry.width.get(), plan.is_some(), count != 0);
        let measured = geometry.clone();
        let moving = strip.moving(now);
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let unit = ui_rems(1.).to_pixels(window.rem_size());
                let width = f32::from(bounds.size.width) / f32::from(unit);
                let room =
                    (bounds.top() - measured.top.get() - unit * 14.).clamp(px(0.), unit * 360.);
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
        let mut line = div()
            .id(chat_element_id("chat-status", &chat.id))
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .h(ui_rems(HEIGHT_INLINE))
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(muted)
            .child(measure);
        let decision = model.unfolded.decision;
        let mut left = div().flex_1().min_w_0().flex().items_center().gap_1p5();
        let mut source = None;
        let mut elapsed = None;
        let label = if state.permission.is_some() {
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
        if label.is_some() || elapsed.is_some() || count > 0 {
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
                    .child(caption)
                    .child(trigger_bounds(geometry, false))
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
        if let Some(plan) = plan {
            let done = plan.all_done();
            let tint = color(if done { colors.added } else { colors.accent });
            let summary = if done {
                "All done"
            } else {
                plan.active.as_deref().unwrap_or(plan.heading)
            };
            let label = if strip.open { plan.heading } else { summary };
            let toggle = chat.id.clone();
            line = line.child(
                div()
                    .id("chat-task-progress")
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .max_w(gpui::relative(0.5))
                    .min_w_0()
                    .opacity(opacity)
                    .child(div().flex_none().child(controls::context_ring(
                        strip.progress(plan, now),
                        tint,
                        13.,
                    )))
                    .when(fit.task_name, |d| {
                        d.child(Label {
                            key: "task-text",
                            text: label.to_owned().into(),
                            duration: motion::overlay_in(),
                        })
                    })
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .when(done, |d| d.text_color(tint))
                            .child(format!("{}/{}", plan.done, plan.total)),
                    )
                    .when(fit.task_name, |d| {
                        d.child(controls::glyph(
                            if strip.open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronUp
                            },
                            muted,
                        ))
                    })
                    .child(trigger_bounds(geometry, true))
                    .when(!decision, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(fg))
                            .tooltip(controls::tooltip(summary.to_owned(), None, Some("alt-p")))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.toggle_chat_plan(&toggle);
                                cx.notify();
                            }))
                    }),
            );
        }
        let room = geometry.room.get();
        let progress = strip.popup_progress(now);
        let agents = model.agents_open && count > 0;
        if !decision && room > px(0.) && (agents || strip.open || progress > 0.) {
            let close = chat.id.clone();
            let anchor = geometry.clone();
            let content = if agents {
                let listed = running
                    .into_iter()
                    .enumerate()
                    .map(|(position, (tool, agent))| {
                        let mut text = agent.id.clone();
                        if let Some(doing) =
                            agent.activity.clone().or_else(|| rows::agent_time(agent))
                        {
                            text.push_str(": ");
                            text.push_str(&doing);
                        }
                        let id = chat.id.clone();
                        let name = agent.id.clone();
                        div()
                            .id(("chat-status-agent", position))
                            .px_2()
                            .py_1()
                            .truncate()
                            .cursor_pointer()
                            .hover(|s| s.bg(color(colors.surface_hover)))
                            .child(text)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.reveal_chat_tool(&id, tool, Some(&name));
                                cx.notify();
                            }))
                    });
                div()
                    .id("running-agents")
                    .max_h(room)
                    .overflow_y_scroll()
                    .children(listed)
                    .into_any_element()
            } else if let Some(plan) = &strip.plan {
                self.render_checklist(&chat.id, strip, plan, room, cx)
            } else {
                return line.into_any_element();
            };
            let alpha = if agents { 1. } else { progress };
            line = line.child(
                div()
                    .absolute()
                    .right_0()
                    .bottom_full()
                    .mb(ui_rems(4. * alpha))
                    .w_full()
                    .max_w(ui_rems(380.))
                    .min_w_0()
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .border_1()
                    .border_color(color(colors.line()))
                    .bg(color(colors.raised()))
                    .shadow(controls::overlay_shadow(colors.is_dark()))
                    .text_color(fg)
                    .opacity(alpha)
                    .when(agents || strip.open, |d| {
                        d.occlude().on_mouse_down_out(cx.listener(
                            move |this, event: &MouseDownEvent, _, cx| {
                                let trigger = if agents {
                                    anchor.agents.get()
                                } else {
                                    anchor.tasks.get()
                                };
                                if trigger.is_some_and(|b| b.contains(&event.position)) {
                                    return;
                                }
                                if let Some(model) = this.chat.chats.get_mut(&close) {
                                    model.plan_strip.close();
                                    model.agents_open = false;
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    .child(content),
            );
        }
        line.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn narrow_splits_surrender_task_name_then_activity_before_clock_and_count() {
        let wide = Fit::new(620., true, true);
        assert!(wide.task_name && wide.activity && wide.agent_name);
        let split = Fit::new(300., true, true);
        assert!(!split.task_name && split.activity && !split.agent_name);
        let tiny = Fit::new(180., true, false);
        assert!(!tiny.task_name && !tiny.activity);
        assert!(Fit::new(180., false, false).activity);
    }
}
