use super::settings::settings_group_label;
use super::*;
use crate::gui::controls::IconName;
use compi_protocol::chat::ThreadActivity;
use gpui::{Animation, AnimationExt, ease_out_quint};
use gpui_component::ThemeStyled as _;

const OVERLAY_CLOSE_DURATION: Duration = Duration::from_millis(120);
const OVERLAY_OPEN_DURATION: Duration = Duration::from_millis(180);
/// How far a drop-down list slides down as it opens.
const DROP_DOWN_SLIDE: f32 = 8.0;
/// Widest a drop-down list grows.
const DROP_DOWN_WIDTH: f32 = 620.0;
/// Tallest a drop-down list's rows grow.
const DROP_DOWN_LIST_HEIGHT: f32 = 420.0;

/// How long a closing overlay fades out: not at all with reduced motion.
pub(in crate::gui) fn overlay_close_duration() -> Duration {
    if *super::focus::REDUCED_MOTION {
        Duration::ZERO
    } else {
        OVERLAY_CLOSE_DURATION
    }
}

impl CompiApp {
    /// Fades the overlay in as it opens and out as it closes; a drop-down list also
    /// slides down a little as it opens. With reduced motion it appears and goes at once.
    pub(super) fn animate_overlay(&self, content: AnyElement, drop_down: bool) -> AnyElement {
        let wrapper = div().absolute().inset_0().child(content);
        if let Some(started) = self.overlay_closing_since {
            let duration = overlay_close_duration().as_secs_f32();
            let progress = if duration > 0.0 {
                started.elapsed().as_secs_f32() / duration
            } else {
                1.0
            };
            return wrapper
                .opacity((1.0 - progress).clamp(0.0, 1.0))
                .into_any_element();
        }
        if *super::focus::REDUCED_MOTION {
            return wrapper.into_any_element();
        }
        wrapper
            .with_animation(
                ("overlay-open", self.overlay_generation as usize),
                Animation::new(OVERLAY_OPEN_DURATION).with_easing(ease_out_quint()),
                move |element, progress| {
                    let element = element.opacity(progress);
                    if drop_down {
                        element.top(ui_rems(DROP_DOWN_SLIDE * (progress - 1.0)))
                    } else {
                        element
                    }
                },
            )
            .into_any_element()
    }

    /// The overlay's choices under their group headings, at most `max_height` tall.
    /// Palette rows lead with their project's icon, their file's language icon or their
    /// kind's; a note (Searching files…) follows the last group's rows.
    pub(super) fn render_choice_rows(&self, max_height: f32, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let dark = self.theme.is_dark();
        let palette = matches!(self.overlay, Some(Overlay::Palette));
        let (choices, note) = if palette {
            self.palette_choices(cx)
        } else {
            (self.overlay_choices(cx), None)
        };
        let muted = color(modal_text_color(colors.muted, &colors));
        let heading = move |group: &'static str| {
            div()
                .px_3()
                .pt_2()
                .pb_1()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(group)
        };
        let mut rows = Vec::new();
        let mut previous_group = None;
        for (index, choice) in choices.into_iter().enumerate() {
            let group_heading = if choice.group != previous_group {
                previous_group = choice.group;
                choice.group
            } else {
                None
            };
            let selected = index == self.overlay_index;
            let selected_background = blend_rgb(colors.surface, colors.foreground, 0.06);
            let description = if palette {
                match &choice.action {
                    ChoiceAction::Command(command) => command.description(),
                    _ => None,
                }
            } else {
                None
            };
            // A thread row ends with a dot while it works or waits, then × to delete it.
            let thread = match &choice.action {
                ChoiceAction::Thread(chat) if palette => self.palette_thread(chat),
                _ => None,
            };
            let dot = thread.and_then(|thread| match thread.activity {
                ThreadActivity::Working => Some(colors.accent),
                ThreadActivity::Waiting => Some(colors.modified),
                ThreadActivity::Idle => None,
            });
            let delete = thread.map(|thread| thread.chat.id.clone());
            // Project rows lead with their project's icon, threads with their agent's
            // mark, a file with its language's icon, the rest with their kind's.
            let leading: Option<AnyElement> = if !palette {
                None
            } else if let Some(project) = self.palette_row_project(&choice.action) {
                Some(self.project_icon(Some(&project), 14.0))
            } else {
                let glyph = |icon| controls::glyph(icon, muted).into_any_element();
                Some(match &choice.action {
                    ChoiceAction::Command(_) => glyph(IconName::Command),
                    ChoiceAction::File(path) => {
                        match content::language_icon(content::LanguageHint::Path(path)) {
                            Some(icon) => icon.image(dark).into_any_element(),
                            None => glyph(IconName::File),
                        }
                    }
                    ChoiceAction::Thread(_) => match thread {
                        Some(thread) => gpui::img(super::chat::harness_mark(thread.chat.harness))
                            .flex_none()
                            .size(ui_rems(14.0))
                            .into_any_element(),
                        None => glyph(IconName::MessageSquare),
                    },
                    _ => glyph(IconName::SquareTerminal),
                })
            };
            let (shortcut, detail) = if matches!(&choice.action, ChoiceAction::Command(_)) {
                ((!choice.detail.is_empty()).then_some(choice.detail), None)
            } else {
                (None, (!choice.detail.is_empty()).then_some(choice.detail))
            };
            // Arrangement layouts only preview on click; double-click, Enter, or
            // Apply commits them. Clicking a tab to combine toggles it in place,
            // keeping the previewed layout selected. Other rows act on one click.
            let in_arrangements = matches!(self.overlay, Some(Overlay::Arrangements { .. }));
            let preview_only =
                in_arrangements && matches!(choice.action, ChoiceAction::Arrangement(_));
            let toggle_tab = match &choice.action {
                ChoiceAction::ArrangementTab(tab_id) if in_arrangements => Some(tab_id.clone()),
                _ => None,
            };
            let line = |text: Option<String>, size: f32| {
                text.map(|text| {
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(ui_rems(size))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(muted)
                        .child(text)
                })
            };
            let row = div()
                .id(("command-choice", index))
                .mx_1()
                .min_h(ui_rems(36.0))
                .px_2()
                .py_1p5()
                .flex()
                .items_start()
                .gap_2()
                .rounded_sm()
                .border_1()
                .border_color(if selected {
                    color(colors.accent)
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |row| row.bg(color(selected_background)))
                .text_color(color(modal_text_color(
                    if choice.reason.is_some() {
                        colors.muted
                    } else {
                        colors.foreground
                    },
                    &colors,
                )))
                .hover(move |style| style.bg(color(colors.surface_hover)).cursor_pointer())
                .on_click(
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if let Some(tab_id) = &toggle_tab {
                            this.toggle_arrangement_tab(tab_id);
                        } else {
                            this.overlay_index = index;
                            if !preview_only || event.click_count() >= 2 {
                                this.activate_overlay(window, cx);
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .when_some(leading, |row, leading| {
                    row.child(
                        div()
                            .flex_none()
                            .h(ui_rems(UI_SMALL_LINE_HEIGHT))
                            .flex()
                            .items_center()
                            .child(leading),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(choice.title),
                                )
                                .when_some(shortcut, |row, shortcut| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                            .font_weight(FontWeight::NORMAL)
                                            .text_color(muted)
                                            .child(shortcut),
                                    )
                                })
                                .when(dot.is_some() || delete.is_some(), |line| {
                                    line.child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .when_some(dot, |trailing, dot| {
                                                trailing.child(
                                                    div()
                                                        .size(ui_rems(6.0))
                                                        .rounded_full()
                                                        .bg(color(dot)),
                                                )
                                            })
                                            .when_some(delete, |trailing, chat| {
                                                trailing.child(
                                                    div()
                                                        .id(("thread-delete", index))
                                                        .p_0p5()
                                                        .rounded_sm()
                                                        .cursor_pointer()
                                                        .hover(move |style| {
                                                            style.bg(color(colors.surface_hover))
                                                        })
                                                        .tooltip(controls::tooltip(
                                                            "Delete thread",
                                                            None,
                                                            Some("delete"),
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.delete_thread(
                                                                    chat.clone(),
                                                                    cx,
                                                                );
                                                                cx.stop_propagation();
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(controls::glyph(IconName::X, muted)),
                                                )
                                            }),
                                    )
                                }),
                        )
                        .children(line(description.map(str::to_owned), UI_SMALL_TEXT_SIZE))
                        .children(line(detail, UI_SMALL_TEXT_SIZE))
                        .children(line(choice.reason, UI_MICRO_TEXT_SIZE)),
                );
            rows.push(
                div()
                    .when_some(group_heading, |item, group| item.child(heading(group)))
                    .child(row)
                    .into_any_element(),
            );
        }
        if let Some((group, note)) = note {
            rows.push(
                div()
                    .when(previous_group != Some(group), |item| {
                        item.child(heading(group))
                    })
                    .child(
                        div()
                            .mx_1()
                            .px_2()
                            .py_1p5()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .text_color(muted)
                            .child(note),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id("overlay-list")
            .min_h_0()
            .flex_1()
            .max_h(px(max_height))
            .py_1()
            .overflow_y_scroll()
            .track_scroll(&self.overlay_scroll)
            .children(rows)
            .into_any_element()
    }

    fn render_confirmation_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let (title, message, confirm_label) = match &self.overlay {
            Some(Overlay::ConfirmDaemonRestart { details, .. }) => (
                "Restart daemon",
                details.clone(),
                "End work and restart daemon",
            ),
            Some(Overlay::Confirm { title, action, .. }) => (*action, title.clone(), *action),
            Some(Overlay::ConfirmQuitProcess {
                pid,
                name,
                force,
                in_terminal,
                ..
            }) => {
                let mut message = if *force {
                    format!("Force quit {name} (PID {pid})? Unsaved work in it is lost.")
                } else {
                    format!("Quit {name} (PID {pid})?")
                };
                if *in_terminal {
                    message.push_str(" It runs in a Compi terminal.");
                }
                if *force {
                    ("Force quit process", message, "Force quit")
                } else {
                    ("Quit process", message, "Quit")
                }
            }
            Some(Overlay::ConfirmRemoveProject { project, threads }) => (
                "Remove from Compi",
                super::project_settings::remove_project_message(
                    &self.project_name(project),
                    threads.len(),
                ),
                "Remove",
            ),
            Some(Overlay::ConfirmRemoveWorktree { chat, reason, .. }) => {
                let branch = chat
                    .worktree
                    .as_ref()
                    .map_or("", |worktree| worktree.branch.as_str());
                (
                    "Remove worktree",
                    format!("{reason} Remove worktree ({branch}) and delete its thread anyway?"),
                    "Remove anyway",
                )
            }
            _ => ("", String::new(), ""),
        };
        self.render_centered_scrim(
            div()
                .w_full()
                .max_w(ui_rems(460.0))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header(title, cx))
                .child(
                    div()
                        .p_4()
                        .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                        .text_color(color(modal_text_color(colors.foreground, &colors)))
                        .child(message),
                )
                .child(
                    div()
                        .min_h(ui_rems(48.0))
                        .flex_none()
                        .px_4()
                        .py_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .border_t_1()
                        .border_color(color(colors.border))
                        .child(controls::highlight(
                            self.overlay_focus == 0,
                            controls::text_button("confirmation-cancel", "Cancel")
                                .header()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_overlay();
                                    cx.notify();
                                })),
                            cx,
                        ))
                        .child(controls::highlight(
                            self.overlay_focus == 1,
                            controls::text_button("confirmation-apply", confirm_label)
                                .header()
                                .danger()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.activate_overlay(window, cx);
                                })),
                            cx,
                        )),
                ),
            window,
            cx,
        )
    }

    /// First launch: Chat first or Terminal first, as two choices side by side; the
    /// highlighted one (`overlay_focus`) is what Enter picks.
    fn render_new_tab_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let choices = crate::config::NewTab::ALL
            .into_iter()
            .enumerate()
            .map(|(index, new_tab)| {
                let (icon, detail) = match new_tab {
                    crate::config::NewTab::Chat => (
                        IconName::MessageSquarePlus,
                        "A new tab starts a thread with an agent. Right-click + for a terminal.",
                    ),
                    crate::config::NewTab::Terminal => (
                        IconName::SquareTerminal,
                        "A new tab starts a shell. Right-click + for a new thread.",
                    ),
                };
                let selected = self.overlay_focus == index;
                div()
                    .id(("new-tab-choice", index))
                    .flex_1()
                    .min_w(ui_rems(180.0))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(color(if selected {
                        colors.accent
                    } else {
                        colors.border
                    }))
                    .cursor_pointer()
                    .hover(|style| style.bg(color(colors.surface_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_new_tab(new_tab, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(controls::glyph(icon, color(colors.foreground)))
                            .child(new_tab.label()),
                    )
                    .child(
                        div()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .text_color(muted)
                            .child(detail),
                    )
            });
        self.render_centered_scrim(
            div()
                .w_full()
                .max_w(ui_rems(500.0))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header("How should new tabs open?", cx))
                .child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().flex().flex_wrap().gap_3().children(choices))
                        .child(
                            div()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .text_color(muted)
                                .child("Change it any time in Settings → General → New tabs."),
                        ),
                ),
            window,
            cx,
        )
    }

    /// Save / Don't save / Cancel for the dirty files an action would drop: each file's
    /// name over its folder and environment.
    fn render_unsaved_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let Some(Overlay::Unsaved { files, saving, .. }) = &self.overlay else {
            return div().into_any_element();
        };
        let saving = saving.is_some();
        let count = files.len();
        let message = if count == 1 {
            "This file has unsaved changes. Save them first?".to_owned()
        } else {
            format!("{count} files have unsaved changes. Save them first?")
        };
        let rows = files.iter().enumerate().map(|(index, file)| {
            div()
                .id(("unsaved-file", index))
                .py_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(content::file_name(&file.path).to_owned()),
                )
                .child(
                    div()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(color(colors.muted))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(file.place.clone()),
                )
        });
        let button = |id: &'static str, label: &'static str, choice: usize| {
            let control = controls::text_button(id, label)
                .header()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.answer_unsaved(choice, window, cx);
                }));
            controls::highlight(
                self.overlay_focus == choice,
                match choice {
                    2 => control.primary(),
                    1 => control.danger(),
                    _ => control,
                },
                cx,
            )
        };
        self.render_centered_scrim(
            div()
                .w_full()
                .max_w(ui_rems(460.0))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header("Unsaved changes", cx))
                .child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_color(color(modal_text_color(colors.foreground, &colors)))
                        .child(div().text_size(ui_rems(UI_BODY_TEXT_SIZE)).child(message))
                        .child(
                            div()
                                .id("unsaved-files")
                                .max_h(ui_rems(220.0))
                                .overflow_y_scroll()
                                .children(rows),
                        ),
                )
                .child(
                    div()
                        .min_h(ui_rems(48.0))
                        .flex_none()
                        .px_4()
                        .py_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .border_t_1()
                        .border_color(color(colors.border))
                        .child(button("unsaved-cancel", "Cancel", 0))
                        .child(button("unsaved-discard", "Don't save", 1))
                        .child(button(
                            "unsaved-save",
                            if saving { "Saving…" } else { "Save" },
                            2,
                        )),
                ),
            window,
            cx,
        )
    }

    /// Discard changes: the files by name over their folder, untracked ones marked
    /// `delete`. Cancel starts focused, so Enter and Escape both keep the files.
    fn render_discard_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let Some(Overlay::ConfirmDiscard {
            paths, untracked, ..
        }) = &self.overlay
        else {
            return div().into_any_element();
        };
        let count = paths.len() + untracked.len();
        let message = if count == 1 {
            "Discard changes to 1 file? This can't be undone.".to_owned()
        } else {
            format!("Discard changes to {count} files? This can't be undone.")
        };
        let files = paths
            .iter()
            .map(|path| (path, false))
            .chain(untracked.iter().map(|path| (path, true)));
        let rows = files.enumerate().map(|(index, (path, delete))| {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            div()
                .id(("discard-file", index))
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(name.to_owned()),
                        )
                        .when(!folder.is_empty(), |file| {
                            file.child(
                                div()
                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .text_color(color(colors.muted))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(folder.to_owned()),
                            )
                        }),
                )
                .when(delete, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .px_1()
                            .rounded_sm()
                            .bg(color(colors.surface_hover))
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(color(colors.error))
                            .child("delete"),
                    )
                })
        });
        self.render_centered_scrim(
            div()
                .w_full()
                .max_w(ui_rems(460.0))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header("Discard changes", cx))
                .child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_color(color(modal_text_color(colors.foreground, &colors)))
                        .child(div().text_size(ui_rems(UI_BODY_TEXT_SIZE)).child(message))
                        .child(
                            div()
                                .id("discard-files")
                                .max_h(ui_rems(220.0))
                                .overflow_y_scroll()
                                .children(rows),
                        ),
                )
                .child(
                    div()
                        .min_h(ui_rems(48.0))
                        .flex_none()
                        .px_4()
                        .py_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .border_t_1()
                        .border_color(color(colors.border))
                        .child(controls::highlight(
                            self.overlay_focus == 0,
                            controls::text_button("discard-cancel", "Cancel")
                                .header()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_overlay();
                                    cx.notify();
                                })),
                            cx,
                        ))
                        .child(controls::highlight(
                            self.overlay_focus == 1,
                            controls::text_button("discard-apply", "Discard")
                                .header()
                                .danger()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.activate_overlay(window, cx);
                                })),
                            cx,
                        )),
                ),
            window,
            cx,
        )
    }

    fn render_text_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let (title, allows_empty) = match &self.overlay {
            Some(Overlay::Text { title, purpose }) => (*title, purpose.allows_empty()),
            _ => ("Edit name", false),
        };
        let valid = allows_empty || !self.ime_text.trim().is_empty();
        self.render_centered_scrim(
            div()
                .w_full()
                .max_w(ui_rems(460.0))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header(title, cx))
                .child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .text_color(color(modal_text_color(colors.muted, &colors)))
                                .child("Name"),
                        )
                        .child(self.render_editor(cx))
                        .when(!valid, |body| {
                            body.child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(color(modal_text_color(colors.error, &colors)))
                                    .child("Enter a non-empty name."),
                            )
                        })
                        .when(allows_empty && self.ime_text.trim().is_empty(), |body| {
                            body.child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(color(modal_text_color(colors.muted, &colors)))
                                    .child("Without a name, the group shows only its colour."),
                            )
                        }),
                )
                .child(
                    div()
                        .min_h(ui_rems(48.0))
                        .px_4()
                        .py_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .border_t_1()
                        .border_color(color(colors.border))
                        .child(controls::highlight(
                            self.overlay_focus == 1,
                            controls::text_button("text-cancel", "Cancel")
                                .header()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_overlay();
                                    cx.notify();
                                })),
                            cx,
                        ))
                        .when(valid, |footer| {
                            footer.child(controls::highlight(
                                self.overlay_focus == 2,
                                controls::text_button("text-apply", "Apply")
                                    .header()
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.activate_overlay(window, cx);
                                    })),
                                cx,
                            ))
                        }),
                ),
            window,
            cx,
        )
    }

    fn render_diagnostics_dialog(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let (viewport_width, viewport_height) = overlay_viewport_size(window);
        let overlay_height = (viewport_height - CHROME_HEIGHT).max(1.0);
        let scale = self.ui_scale(crate::config::UiTextArea::Interface);
        let panel_width = (viewport_width - 64.0).clamp(1.0, 620.0 * scale);
        let panel_height = (overlay_height - 48.0).clamp(1.0, 560.0 * scale);
        let row = |label: &'static str, value: String| {
            div()
                .min_h(ui_rems(40.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .border_b_1()
                .border_color(color(colors.border))
                .child(
                    div()
                        .flex_none()
                        .text_color(color(modal_text_color(colors.muted, &colors)))
                        .child(label),
                )
                .child(div().min_w_0().child(value))
        };
        self.render_centered_scrim(
            div()
                .w(px(panel_width))
                .h(px(panel_height))
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_dialog_header("Diagnostics", cx))
                .child(
                    div()
                        .flex_1()
                        .id("diagnostics-scroll")
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(row("Window slot", self.slot_id.clone()))
                                .child(row("Theme", self.theme.label().into()))
                                .child(row("Font", self.font_settings.family.clone())),
                        )
                        .when(!self.config_diagnostics.is_empty(), |body| {
                            body.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(settings_group_label("Configuration", &colors))
                                    .child(
                                        div()
                                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                            .text_color(color(modal_text_color(
                                                colors.muted,
                                                &colors,
                                            )))
                                            .child(self.config_diagnostics.join("\n")),
                                    ),
                            )
                        })
                        .when_some(self.global_warning.clone(), |body, warning| {
                            body.child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(color(modal_text_color(colors.muted, &colors)))
                                    .child(warning),
                            )
                        })
                        .when_some(self.global_error.clone(), |body, error| {
                            body.child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(color(modal_text_color(colors.error, &colors)))
                                    .child(error),
                            )
                        })
                        .when_some(self.connection_error.clone(), |body, error| {
                            body.child(
                                div()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(color(modal_text_color(colors.error, &colors)))
                                    .child(error),
                            )
                        })
                        .children(self.surface_views.iter().filter_map(|view| {
                            let details = self.pane_diagnostics(view);
                            let metadata = self.pane_metadata(&view.surface_id);
                            if details.is_empty() && metadata.is_none() {
                                return None;
                            }
                            Some(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(settings_group_label(
                                        format!("Pane {}", view.pane_id),
                                        &colors,
                                    ))
                                    .when(!details.is_empty(), |pane| {
                                        pane.child(
                                            div()
                                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                                .text_color(color(modal_text_color(
                                                    colors.error,
                                                    &colors,
                                                )))
                                                .child(details),
                                        )
                                    })
                                    .when_some(metadata, |pane, metadata| {
                                        pane.child(
                                            div()
                                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                                .text_color(color(modal_text_color(
                                                    colors.muted,
                                                    &colors,
                                                )))
                                                .child(crate::metadata::details(metadata)),
                                        )
                                    }),
                            )
                        })),
                )
                .child(
                    div()
                        .min_h(ui_rems(48.0))
                        .px_4()
                        .py_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .border_t_1()
                        .border_color(color(colors.border))
                        .child(
                            controls::text_button("diagnostics-close", "Close")
                                .header()
                                .key("escape")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_overlay();
                                    cx.notify();
                                })),
                        ),
                ),
            window,
            cx,
        )
    }

    pub(super) fn render_dialog_header(
        &self,
        title: &'static str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        div()
            .min_h(ui_rems(44.0))
            .px_4()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(color(colors.border))
            .child(
                div()
                    .min_w_0()
                    .text_size(ui_rems(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                controls::icon_button("dialog-close", IconName::X, "Close")
                    .header()
                    .key("escape")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_overlay();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    pub(super) fn render_centered_scrim(
        &self,
        panel: impl IntoElement,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let (viewport_width, viewport_height) = overlay_viewport_size(window);
        let overlay_height = viewport_height.max(1.0);
        div()
            .absolute()
            .top_0()
            .left_0()
            .w(px(viewport_width))
            .h(px(overlay_height))
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .bg(color(colors.background).opacity(MODAL_SCRIM_OPACITY))
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dismiss_overlay();
                    cx.notify();
                }),
            )
            .child(panel)
            .into_any_element()
    }

    /// A list overlay (the palette, workspaces, tabs, windows, recovery) as a drop-down
    /// hanging under the chrome: no dimming; a click anywhere else closes it and goes
    /// no further.
    fn render_list_overlay(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let colors = *self.colors();
        let (viewport_width, viewport_height) = overlay_viewport_size(window);
        let overlay_height = viewport_height.max(1.0);
        let top = CHROME_HEIGHT + 6.0;
        let scale = self.ui_scale(crate::config::UiTextArea::Interface);
        let panel_width = (viewport_width - 32.0).clamp(1.0, DROP_DOWN_WIDTH * scale);
        // Room under the query field, keeping a margin at the window's bottom.
        let list_height = (overlay_height - top - 64.0 * scale)
            .clamp(80.0 * scale, DROP_DOWN_LIST_HEIGHT * scale);
        let scope = self.palette_scope();
        let (placeholder, chip) = match &self.overlay {
            Some(Overlay::Palette) => (
                match scope {
                    None => "Search commands, tabs, threads, projects and files",
                    Some(palette::Scope::Projects) => "Search visited folders",
                    Some(palette::Scope::Files) => "Search this folder's files",
                    Some(palette::Scope::ProjectFiles) => "Search this project's files",
                    Some(palette::Scope::Threads) => "Search threads",
                },
                scope.map(|scope| (scope.label(), true)),
            ),
            Some(Overlay::Workspaces) => ("Search workspaces", Some(("Switch workspace", false))),
            Some(Overlay::Tabs { hidden_only: true }) => {
                ("Search hidden tabs", Some(("Restore hidden tab", false)))
            }
            Some(Overlay::Tabs { .. }) => ("Search tabs", Some(("Switch tab", false))),
            Some(Overlay::Windows) => ("Search windows", Some(("Move tab to window", false))),
            Some(Overlay::TabGroups { .. }) => {
                ("Search tab groups", Some(("Add tab to group", false)))
            }
            Some(Overlay::Recover { .. }) => (
                "Search backed-up files",
                Some(("Recover unsaved edits", false)),
            ),
            _ => ("Search", None),
        };
        div()
            .id("overlay-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .w(px(viewport_width))
            .h(px(overlay_height))
            .pt(px(top))
            .flex()
            .justify_center()
            .items_start()
            .occlude()
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.dismiss_overlay();
                cx.stop_propagation();
                cx.notify();
            }))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("overlay-drop-down")
                    .w(px(panel_width))
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .popover_style(cx)
                    .text_color(color(modal_text_color(colors.foreground, &colors)))
                    .overflow_hidden()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(self.render_drop_down_field(placeholder, chip, cx))
                    .child(self.render_choice_rows(list_height, cx)),
            )
            .into_any_element()
    }

    /// A drop-down's query: a search icon, a chip naming what the list holds (a
    /// palette scope's with × to remove it) and the text.
    fn render_drop_down_field(
        &self,
        placeholder: &'static str,
        chip: Option<(&'static str, bool)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .flex_none()
            .h(ui_rems(44.0))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(color(colors.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(controls::glyph(IconName::Search, muted))
            .when_some(chip, |field, (label, removable)| {
                field.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .child(controls::chip(label, controls::ChipTone::Neutral))
                        .when(removable, |chip| {
                            chip.child(
                                div()
                                    .id("palette-scope-clear")
                                    .p_0p5()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(color(colors.surface_hover)))
                                    .tooltip(controls::tooltip(
                                        "Search everything",
                                        None,
                                        Some("backspace"),
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_palette_scope();
                                        cx.stop_propagation();
                                        cx.notify();
                                    }))
                                    .child(controls::glyph(IconName::X, muted)),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(ui_rems(20.0))
                    .child(self.render_query_text(placeholder, true, cx)),
            )
            .into_any_element()
    }

    pub(super) fn handle_dialog_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(self.overlay, Some(Overlay::Arrangements { .. })) {
            return self.handle_arrangement_key(key, cx);
        }
        if matches!(self.overlay, Some(Overlay::ProjectIcon(_))) {
            return self.handle_icon_picker_key(key, window, cx);
        }
        if matches!(
            self.overlay,
            Some(
                Overlay::Confirm { .. }
                    | Overlay::ConfirmDaemonRestart { .. }
                    | Overlay::ConfirmDiscard { .. }
                    | Overlay::ConfirmQuitProcess { .. }
                    | Overlay::ConfirmRemoveProject { .. }
                    | Overlay::ConfirmRemoveWorktree { .. }
            )
        ) {
            match key.key.as_str() {
                "escape" => self.dismiss_overlay(),
                "tab" | "left" | "right" => {
                    self.overlay_focus = usize::from(self.overlay_focus == 0)
                }
                "enter" | "space" if self.overlay_focus == 1 => self.activate_overlay(window, cx),
                "enter" | "space" => self.dismiss_overlay(),
                _ => return true,
            }
            cx.notify();
            return true;
        }
        if matches!(self.overlay, Some(Overlay::Unsaved { .. })) {
            // Cancel, Don't save, Save; Save starts focused, so Enter saves.
            match key.key.as_str() {
                "escape" => self.answer_unsaved(0, window, cx),
                "tab" if key.modifiers.shift => self.overlay_focus = (self.overlay_focus + 2) % 3,
                "tab" | "right" => self.overlay_focus = (self.overlay_focus + 1) % 3,
                "left" => self.overlay_focus = (self.overlay_focus + 2) % 3,
                "enter" | "space" => self.answer_unsaved(self.overlay_focus, window, cx),
                _ => return true,
            }
            cx.notify();
            return true;
        }
        if matches!(self.overlay, Some(Overlay::Text { .. })) {
            match key.key.as_str() {
                "escape" => self.dismiss_overlay(),
                "tab" => {
                    self.overlay_focus = if key.modifiers.shift {
                        match self.overlay_focus {
                            0 => 2,
                            1 => 0,
                            _ => 1,
                        }
                    } else {
                        (self.overlay_focus + 1) % 3
                    };
                }
                "enter" if self.overlay_focus == 1 => self.dismiss_overlay(),
                "enter"
                    if !self.ime_text.trim().is_empty()
                        || matches!(
                            &self.overlay,
                            Some(Overlay::Text { purpose, .. }) if purpose.allows_empty()
                        ) =>
                {
                    self.activate_overlay(window, cx)
                }
                _ => return false,
            }
            cx.notify();
            return true;
        }
        if matches!(self.overlay, Some(Overlay::Diagnostics)) {
            if matches!(key.key.as_str(), "escape" | "enter" | "space") {
                self.dismiss_overlay();
                cx.notify();
            }
            return true;
        }
        if matches!(self.overlay, Some(Overlay::ChooseNewTab)) {
            match key.key.as_str() {
                "escape" => self.dismiss_overlay(),
                "tab" | "left" | "right" => {
                    self.overlay_focus = usize::from(self.overlay_focus == 0)
                }
                "enter" | "space" => self.activate_overlay(window, cx),
                _ => return true,
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn render_overlay(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let mut drop_down = false;
        let content = if matches!(self.overlay, Some(Overlay::ImageInspector)) {
            self.render_image_inspector(cx)
        } else if matches!(
            self.overlay,
            Some(
                Overlay::Confirm { .. }
                    | Overlay::ConfirmDaemonRestart { .. }
                    | Overlay::ConfirmQuitProcess { .. }
                    | Overlay::ConfirmRemoveProject { .. }
                    | Overlay::ConfirmRemoveWorktree { .. }
            )
        ) {
            self.render_confirmation_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::Unsaved { .. })) {
            self.render_unsaved_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::ConfirmDiscard { .. })) {
            self.render_discard_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::Text { .. })) {
            self.render_text_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::Diagnostics)) {
            self.render_diagnostics_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::ChooseNewTab)) {
            self.render_new_tab_dialog(window, cx)
        } else if matches!(self.overlay, Some(Overlay::Arrangements { .. })) {
            self.render_arrangement_overlay(window, cx)
        } else if matches!(self.overlay, Some(Overlay::ProjectIcon(_))) {
            self.render_icon_picker(window, cx)
        } else {
            drop_down = true;
            self.render_list_overlay(window, cx)
        };
        self.animate_overlay(content, drop_down)
    }
}
