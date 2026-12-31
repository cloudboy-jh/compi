//! One provider request occupies the draft's place. Hiding it changes neither the
//! draft nor the answers. Only Submit and Skip send anything to the daemon.
use super::*;
use compi_protocol::chat::ChatField;
use gpui::{Role, Toggled};

pub(super) struct QuestionForm {
    pub(super) id: u64,
    pub(super) hidden: bool,
    pub(super) sending: bool,
    /// The index just past the fields is Review, only for multi-field requests.
    step: usize,
    context: SharedString,
    tabs: Vec<SharedString>,
    fields: Vec<Field>,
    focus: FocusHandle,
    active_tab: FocusHandle,
    rows: Vec<FocusHandle>,
    strip: ScrollHandle,
    body: ScrollHandle,
}

#[derive(Default)]
struct Field {
    selection: Selection,
    input: Option<(Entity<TextareaState>, Subscription)>,
}

#[derive(Default)]
struct Selection {
    picked: Vec<usize>,
    other: bool,
}

impl Selection {
    /// Other is a replacement, even for a multi-select. The wire format is text OR
    /// values, never both. Don't leave checks visible for values that won't be sent.
    fn pick(&mut self, field: &ChatField, index: usize) {
        if index == field.choices.len() {
            self.picked.clear();
            self.other = !self.other || (field.required && !field.multi);
        } else {
            self.other = false;
            if let Some(position) = self.picked.iter().position(|&picked| picked == index) {
                if field.multi || !field.required {
                    self.picked.remove(position);
                }
            } else {
                if !field.multi {
                    self.picked.clear();
                }
                self.picked.push(index);
            }
        }
    }

    fn valid(&self, field: &ChatField, has_text: bool) -> bool {
        if self.other || field.choices.is_empty() {
            has_text || (!self.other && !field.required)
        } else {
            !self.picked.is_empty() || !field.required
        }
    }

    fn answer(&self, field: &ChatField, text: &str) -> Option<ChatAnswer> {
        if self.other || field.choices.is_empty() {
            let text = text.trim();
            (!text.is_empty()).then(|| ChatAnswer::Text { text: text.into() })
        } else {
            (!self.picked.is_empty()).then(|| ChatAnswer::Choices {
                values: self
                    .picked
                    .iter()
                    .map(|&i| field.choices[i].value.clone())
                    .collect(),
            })
        }
    }
}

impl Field {
    fn input(&self, field: &ChatField) -> Option<&Entity<TextareaState>> {
        self.input
            .as_ref()
            .filter(|_| field.choices.is_empty() || self.selection.other)
            .map(|(input, _)| input)
    }

    fn has_text(&self, field: &ChatField, cx: &App) -> bool {
        self.input(field)
            .is_some_and(|input| input.read(cx).text().chars().any(|c| !c.is_whitespace()))
    }

    fn valid(&self, field: &ChatField, cx: &App) -> bool {
        self.selection.valid(field, self.has_text(field, cx))
    }

    fn text(&self, field: &ChatField, cx: &App) -> SharedString {
        self.input(field)
            .map(|input| input.read(cx).value())
            .unwrap_or_default()
    }

    fn summary(&self, field: &ChatField, cx: &App) -> String {
        if !self.valid(field, cx) {
            "Answer needed".into()
        } else if !self.selection.picked.is_empty() {
            self.selection
                .picked
                .iter()
                .map(|&i| field.choices[i].name.as_str())
                .collect::<Vec<_>>()
                .join(" · ")
        } else if self.has_text(field, cx) {
            self.text(field, cx).trim().to_owned()
        } else {
            "Not answered".into()
        }
    }
}

/// Claude, Codex and OpenCode join their short question headers with a middle dot.
/// An incomplete list can't safely be assigned to fields. Keep it as context instead.
fn captions(
    question: &ChatQuestion,
    harness: ChatHarness,
    reply: &str,
) -> (SharedString, Vec<SharedString>) {
    let count = question.fields.len();
    let message = question.message.trim();
    if count > 1
        && matches!(
            harness,
            ChatHarness::Claude | ChatHarness::Codex | ChatHarness::OpenCode
        )
        && !message.contains('\n')
        && message.split(" · ").count() == count
        && message.split(" · ").all(|part| !part.trim().is_empty())
    {
        return (
            SharedString::default(),
            message
                .split(" · ")
                .map(|part| part.trim().into())
                .collect(),
        );
    }
    // OMP supplies this fallback even when the form already has named questions.
    let message = if harness == ChatHarness::Omp && count > 0 && message == "Fill in the form" {
        ""
    } else {
        message
    };
    let context = message
        .lines()
        .filter(|line| {
            let line = line.trim();
            !question
                .fields
                .iter()
                .any(|field| field.title.trim() == line)
                && !reply.lines().any(|shown| shown.trim() == line)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let tabs = if count > 1 {
        question
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let title = field.title.trim();
                if title.is_empty() || title.contains('\n') || title.chars().count() > 22 {
                    format!("Question {}", i + 1).into()
                } else {
                    title.into()
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    (context.trim().into(), tabs)
}

/// Multi-field requests must pass through Review, even after editing the last field.
fn next_step(step: usize, count: usize) -> Option<usize> {
    (count > 1 && step < count).then_some(step + 1)
}

#[derive(Clone, Copy)]
enum Action {
    Hide,
    Show,
    Go(usize),
    Pick(usize),
    Advance,
    Skip,
}

/// Events belong to the exact request and step that rendered the control, not
/// whatever the daemon has put at the front of its queue by the time they run.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Page {
    id: u64,
    step: usize,
}

impl Page {
    fn current(self, shown: Self, live: &ChatQuestion) -> bool {
        self == shown && self.id == live.id
    }
}

impl QuestionForm {
    fn page(&self) -> Page {
        Page {
            id: self.id,
            step: self.step,
        }
    }

    fn visit(
        &mut self,
        step: usize,
        question: &ChatQuestion,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<CompiApp>,
    ) {
        self.step = step;
        self.body = ScrollHandle::new();
        self.strip.scroll_to_item(step);
        let count = match question.fields.get(step) {
            Some(field) => {
                if field.choices.is_empty() || field.other {
                    let page = self.page();
                    self.fields[step].input.get_or_insert_with(|| {
                        let input = cx.new(|cx| {
                            TextareaState::new(window, cx)
                                .auto_grow(2, 5)
                                .placeholder("Your answer…")
                                .submit_on_enter(true)
                        });
                        let chat = chat.to_owned();
                        let events = cx.subscribe_in(
                            &input,
                            window,
                            move |this, _, event: &InputEvent, window, cx| match event {
                                InputEvent::Change => cx.notify(),
                                InputEvent::PressEnter { shift: false, .. } => {
                                    this.question_action(&chat, page, Action::Advance, window, cx);
                                }
                                _ => {}
                            },
                        );
                        (input, events)
                    });
                }
                field.choices.len() + usize::from(field.other && !field.choices.is_empty())
            }
            None => question.fields.len(),
        };
        // On Review these handles only locate the row containing the focused Edit
        // button. On a question, the rows themselves are keyboard stops.
        self.rows = (0..count)
            .map(|_| cx.focus_handle().tab_stop(step < question.fields.len()))
            .collect();
    }

    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        !self.hidden && (self.focus.is_focused(window) || self.focus.contains_focused(window, cx))
    }

    pub(super) fn target(&self, cx: &App) -> FocusHandle {
        if let Some(field) = self.fields.get(self.step) {
            if let Some((input, _)) = &field.input
                && (self.rows.is_empty() || field.selection.other)
            {
                return input.focus_handle(cx);
            }
            if let Some(row) = self.rows.first() {
                return row.clone();
            }
        }
        if self.tabs.is_empty() {
            self.focus.clone()
        } else {
            self.active_tab.clone()
        }
    }

    fn valid(&self, question: &ChatQuestion, cx: &App) -> bool {
        if let Some(field) = question.fields.get(self.step) {
            self.fields[self.step].valid(field, cx)
        } else {
            question
                .fields
                .iter()
                .zip(&self.fields)
                .all(|(field, answer)| answer.valid(field, cx))
        }
    }

    fn answers(&self, question: &ChatQuestion, cx: &App) -> ChatAnswers {
        question
            .fields
            .iter()
            .zip(&self.fields)
            .filter_map(|(field, answer)| {
                let value = answer.selection.answer(field, &answer.text(field, cx))?;
                Some((field.key.clone(), value))
            })
            .collect()
    }

    /// Row zero in the scroll view is the prompt. The text field follows the choices.
    fn reveal_focus(&self, window: &Window, cx: &App) {
        if let Some(index) = self
            .rows
            .iter()
            .position(|row| row.is_focused(window) || row.contains_focused(window, cx))
        {
            self.body.scroll_to_item(index + 1);
        } else if self
            .fields
            .get(self.step)
            .and_then(|field| field.input.as_ref())
            .is_some_and(|(input, _)| input.focus_handle(cx).is_focused(window))
        {
            self.body.scroll_to_bottom();
        } else if self.active_tab.is_focused(window) {
            self.strip.scroll_to_item(self.step);
        }
    }
}

impl ChatModel {
    pub(super) fn answering(&self) -> bool {
        self.question.as_ref().is_some_and(|form| !form.hidden)
    }

    pub(super) fn show_composer(&mut self) {
        if let Some(form) = &mut self.question {
            form.hidden = true;
        }
    }
}

impl CompiApp {
    pub(super) fn prepare_chat_question(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let current = model
            .state
            .as_ref()
            .and_then(|state| state.question.as_ref().map(|q| (state, q)));
        if model.question.as_ref().map(|form| form.id) == current.map(|(_, q)| q.id) {
            return;
        }
        let held = model
            .question
            .as_ref()
            .is_some_and(|form| form.focused(window, cx));
        let Some((state, question)) = current else {
            if held {
                window.focus(&model.composer.focus_handle(cx), cx);
            }
            model.question = None;
            return;
        };
        let reply = state
            .entries
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, ChatEntry::User { .. }))
            .find_map(|entry| match entry {
                ChatEntry::Agent { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or_default();
        let (context, tabs) = captions(question, state.harness, reply);
        let mut form = QuestionForm {
            id: question.id,
            step: 0,
            hidden: false,
            sending: false,
            context,
            tabs,
            fields: question.fields.iter().map(|_| Field::default()).collect(),
            focus: cx.focus_handle(),
            active_tab: cx.focus_handle().tab_stop(true),
            rows: Vec::new(),
            strip: ScrollHandle::new(),
            body: ScrollHandle::new(),
        };
        form.visit(0, question, chat, window, cx);
        let menu = matches!(model.menu, Some(ChatMenu::Models | ChatMenu::More));
        if held
            || model.composer.focus_handle(cx).is_focused(window)
            || (menu || model.recall_popup.is_some()) && model.focus.contains_focused(window, cx)
        {
            window.focus(&form.target(cx), cx);
        }
        if menu {
            model.menu = None;
        }
        model.recall_popup = None;
        model.question = Some(form);
    }

    pub(super) fn show_chat_question(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.question.as_ref())
        {
            self.question_action(chat, form.page(), Action::Show, window, cx);
        }
    }

    fn question_action(
        &mut self,
        chat: &str,
        page: Page,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let (Some(question), Some(form)) = (
            model
                .state
                .as_ref()
                .and_then(|state| state.question.as_ref()),
            &mut model.question,
        ) else {
            return;
        };
        if !page.current(form.page(), question) || form.hidden != matches!(action, Action::Show) {
            return;
        }
        let step = page.step;
        let action = match action {
            Action::Advance if !form.valid(question, cx) => return,
            Action::Advance => {
                next_step(step, question.fields.len()).map_or(Action::Advance, Action::Go)
            }
            other => other,
        };
        match action {
            Action::Hide => {
                form.hidden = true;
                window.focus(&model.composer.focus_handle(cx), cx);
            }
            Action::Show => {
                model.recall_popup = None;
                form.hidden = false;
                window.focus(&form.target(cx), cx);
                form.reveal_focus(window, cx);
            }
            _ if form.sending => return,
            Action::Pick(index) => {
                let field = &question.fields[step];
                let answer = &mut form.fields[step];
                answer.selection.pick(field, index);
                if let Some(input) = answer.input(field) {
                    window.focus(&input.focus_handle(cx), cx);
                    form.body.scroll_to_bottom();
                } else {
                    window.focus(&form.rows[index], cx);
                }
            }
            Action::Go(next) => {
                form.visit(next, question, chat, window, cx);
                window.focus(&form.target(cx), cx);
                if form
                    .fields
                    .get(next)
                    .is_some_and(|field| field.selection.other)
                {
                    form.body.scroll_to_bottom();
                }
            }
            Action::Advance | Action::Skip => {
                let answers = matches!(action, Action::Advance).then(|| form.answers(question, cx));
                form.sending = true;
                let message = ClientMessage::AnswerChatQuestion {
                    chat: chat.to_owned(),
                    question: page.id,
                    answers,
                };
                self.chat_request(chat, message, FromComposer::Answer(page.id), window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn chat_question_key(
        &mut self,
        chat: &str,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.question.as_ref())
        else {
            return false;
        };
        let editing = form
            .fields
            .get(form.step)
            .and_then(|field| field.input.as_ref())
            .is_some_and(|(input, _)| input.focus_handle(cx).is_focused(window));
        let mods = &key.modifiers;
        let plain = !mods.control && !mods.platform && !mods.alt && !mods.shift;
        let action = match key.key.as_str() {
            "escape" if plain => Action::Hide,
            "tab" if !mods.control && !mods.platform && !mods.alt => {
                if !form.focused(window, cx)
                    || !controls::cycle_focus(&form.focus, !mods.shift, window, cx)
                {
                    window.focus(&form.target(cx), cx);
                }
                form.reveal_focus(window, cx);
                return true;
            }
            _ if editing => return false,
            "enter" if (mods.control || mods.platform) && !mods.shift && !mods.alt => {
                Action::Advance
            }
            "left" if plain && form.step > 0 => Action::Go(form.step - 1),
            "right" if plain && form.step < form.tabs.len() => Action::Go(form.step + 1),
            "up" | "down" if plain && form.step < form.fields.len() && !form.rows.is_empty() => {
                let current = form.rows.iter().position(|row| row.is_focused(window));
                let next = if key.key == "down" {
                    current.map_or(0, |i| (i + 1).min(form.rows.len() - 1))
                } else {
                    current.map_or(form.rows.len() - 1, |i| i.saturating_sub(1))
                };
                window.focus(&form.rows[next], cx);
                form.body.scroll_to_item(next + 1);
                return true;
            }
            "pageup" | "pagedown" if plain => {
                let mut offset = form.body.offset();
                let page = form.body.bounds().size.height * 0.9;
                offset.y += if key.key == "pageup" { page } else { -page };
                form.body.set_offset(offset);
                return true;
            }
            _ => return false,
        };
        self.question_action(chat, form.page(), action, window, cx);
        true
    }

    pub(super) fn render_chat_question(
        &self,
        chat: &ChatContent,
        question: &ChatQuestion,
        form: &QuestionForm,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let surface = colors.raised();
        let ink = color(ui_text_color(colors.foreground, surface));
        let muted = color(ui_text_color(colors.muted, surface));
        let edge = color(colors.line());
        let accent = color(colors.accent);
        let step = form.step;
        let count = question.fields.len();
        let page = form.page();
        let chat_id: SharedString = chat.id.as_str().into();
        let click = |action| {
            let chat = chat_id.clone();
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.question_action(&chat, page, action, window, cx);
            })
        };
        if form.hidden {
            return text_button(
                chat_keyed_element_id("show-question", &chat.id, form.id),
                if count > 1 {
                    "Show questions"
                } else {
                    "Show question"
                },
            )
            .key("shift-tab")
            .on_click(click(Action::Show))
            .into_any_element();
        }
        let card = div()
            .id(chat_keyed_element_id("question", &chat.id, form.id))
            .w_full()
            .min_w_0()
            .flex()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.line_strong()))
            .bg(color(surface))
            .text_color(ink);
        let tabs = || {
            div()
                .id("steps")
                .role(Role::TabList)
                .aria_label("Questions")
                .flex_none()
                .min_w_0()
                .flex()
                .items_center()
                .gap_4()
                .px_4()
                .border_b_1()
                .border_color(edge)
                .overflow_x_scroll()
                .track_scroll(&form.strip)
                .children(
                    form.tabs
                        .iter()
                        .cloned()
                        .chain(std::iter::once("Review".into()))
                        .enumerate()
                        .map(|(index, label)| {
                            let active = step == index;
                            let answered = question.fields.get(index).is_some_and(|field| {
                                let answer = &form.fields[index];
                                !answer.selection.picked.is_empty() || answer.has_text(field, cx)
                            });
                            div()
                                .id(("step", index))
                                .role(Role::Tab)
                                .aria_label(label.clone())
                                .aria_selected(active)
                                .when(active, |tab| tab.track_focus(&form.active_tab))
                                .flex_none()
                                .h(ui_rems(40.))
                                .max_w(ui_rems(260.))
                                .flex()
                                .gap_1p5()
                                .items_center()
                                .px_1()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if active { ink } else { muted })
                                .border_b_2()
                                .border_color(if active {
                                    accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .focus_visible(|style| style.bg(color(colors.selected)))
                                .hover(|style| style.text_color(ink))
                                .cursor_pointer()
                                .when(answered, |tab| {
                                    tab.child(controls::glyph(IconName::Check, accent))
                                })
                                .child(div().min_w_0().truncate().child(label))
                                .on_click(click(Action::Go(index)))
                        }),
                )
        };
        let body = div()
            .id(("question-page", step))
            .min_h_0()
            .min_w_0()
            .max_h(ui_rems(340.))
            .overflow_y_scroll()
            .track_scroll(&form.body)
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2();
        let heading = |title: SharedString| {
            div()
                .flex_none()
                .min_w_0()
                .text_size(ui_rems(17.))
                .line_height(ui_rems(23.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
        };
        let body = if let Some(field) = question.fields.get(step) {
            let answer = &form.fields[step];
            let title = if field.title.trim().is_empty() {
                field.key.as_str()
            } else {
                field.title.trim()
            };
            let show_title = form.tabs.get(step).is_none_or(|tab| tab.as_ref() != title);
            let show_context = step == 0 && !form.context.is_empty();
            let hint = match (field.choices.is_empty(), field.multi, field.required) {
                (false, true, true) => Some("Select at least one"),
                (false, true, false) => Some("Select all that apply"),
                (_, _, true) => Some("Required"),
                _ => None,
            };
            // Keep the prompt at scroll index zero even when the tab is the whole title.
            let prompt = div()
                .flex_none()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .when(show_title || show_context || hint.is_some(), |d| d.py_1p5())
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .text_color(muted)
                .when(show_title, |d| {
                    d.child(heading(title.into()).text_color(ink))
                })
                .when(show_context, |d| d.child(form.context.clone()))
                .children(hint);
            let on_accent = color(ui_text_color(surface, colors.accent));
            let well = color(colors.sunken());
            let hover = color(blend_rgb(surface, colors.foreground, 0.06));
            let tint = color(blend_rgb(surface, colors.accent, 0.09));
            let choices = form.rows.iter().enumerate().map(|(index, focus)| {
                let choice = field.choices.get(index);
                let selected = if choice.is_some() {
                    answer.selection.picked.contains(&index)
                } else {
                    answer.selection.other
                };
                let name: SharedString =
                    choice.map_or("Other", |choice| choice.name.as_str()).into();
                let description = match choice {
                    Some(choice) => choice
                        .description
                        .as_deref()
                        .filter(|detail| !detail.trim().is_empty() && detail.trim() != choice.name),
                    None if field.multi => Some("Replaces selected options"),
                    None => None,
                };
                let mark = div()
                    .flex_none()
                    .mt(ui_rems(1.5))
                    .size(ui_rems(17.))
                    .rounded(ui_rems(if field.multi { 5. } else { 9. }))
                    .border_1()
                    .border_color(if selected {
                        accent
                    } else {
                        muted.opacity(0.72)
                    })
                    .bg(if selected { accent } else { well })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected && field.multi, |mark| {
                        mark.child(controls::glyph(IconName::Check, on_accent))
                    })
                    .when(selected && !field.multi, |mark| {
                        mark.child(div().size(ui_rems(7.)).rounded_full().bg(on_accent))
                    });
                div()
                    .id(("choice", index))
                    .role(if field.multi {
                        Role::CheckBox
                    } else {
                        Role::RadioButton
                    })
                    .aria_label(name.clone())
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .when(!field.multi, |row| row.aria_selected(selected))
                    .track_focus(focus)
                    .flex_none()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .when(selected, |row| row.bg(tint))
                    .when(!selected, |row| row.hover(|style| style.bg(hover)))
                    .active(|style| style.bg(color(colors.pressed)))
                    .focus_visible(|style| {
                        style
                            .border_color(accent)
                            .border_1()
                            .px(ui_rems(11.))
                            .py(ui_rems(7.))
                    })
                    .cursor_pointer()
                    .child(mark)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                                    .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                                    .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                                    .child(name),
                            )
                            .when_some(description, |column, detail| {
                                column.child(
                                    div()
                                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                        .line_height(ui_rems(19.))
                                        .text_color(muted)
                                        .child(detail.to_owned()),
                                )
                            }),
                    )
                    .on_click(click(Action::Pick(index)))
            });
            body.child(prompt)
                .children(choices)
                .when_some(answer.input(field), |body, input| {
                    body.child(AnswerInput {
                        input: input.clone(),
                        label: title.into(),
                        disabled: form.sending,
                        border: color(colors.line_strong()),
                        accent,
                        well,
                    })
                })
        } else {
            let title = if count > 1 {
                "Review answers".into()
            } else {
                form.context.clone()
            };
            body.px_4().child(heading(title).py_1p5()).children(
                question.fields.iter().zip(&form.fields).enumerate().map(
                    |(index, (field, answer))| {
                        div()
                            .id(("summary", index))
                            .track_focus(&form.rows[index])
                            .flex_none()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .border_t_1()
                            .border_color(edge)
                            .py_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                            .text_color(muted)
                                            .child(field.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .line_height(ui_rems(UI_BODY_LINE_HEIGHT))
                                            .child(answer.summary(field, cx)),
                                    ),
                            )
                            .child(
                                text_button(("edit", index), "Edit")
                                    .header()
                                    .on_click(click(Action::Go(index))),
                            )
                    },
                ),
            )
        };
        let next = next_step(step, count);
        let label = match next {
            None => "Submit",
            Some(i) if i == count => "Review",
            Some(_) => "Next",
        };
        let refusal = (!form.valid(question, cx)).then_some(if step == count {
            "Complete the missing answers first"
        } else {
            "Answer this question first"
        });
        let actions = div()
            .flex_none()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_1p5()
            .border_t_1()
            .border_color(edge)
            .px_3()
            .py_2()
            .child(
                text_button("hide", "Hide")
                    .header()
                    .ghost()
                    .quiet()
                    .key("escape")
                    .on_click(click(Action::Hide)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_1p5()
                    .when(step < count || count == 0, |tools| {
                        tools.child(
                            text_button("skip", if count > 1 { "Skip all" } else { "Skip" })
                                .header()
                                .ghost()
                                .quiet()
                                .tooltip("Decline this request without sending any answers")
                                .disabled_because(form.sending.then_some("Sending answers"))
                                .on_click(click(Action::Skip)),
                        )
                    })
                    .when(step > 0, |tools| {
                        tools.child(
                            text_button("back", "Back")
                                .header()
                                .on_click(click(Action::Go(step - 1))),
                        )
                    })
                    .child(
                        text_button("advance", label)
                            .primary()
                            .header()
                            .icon(if next.is_none() {
                                IconName::Check
                            } else {
                                IconName::ArrowRight
                            })
                            .loading(form.sending)
                            .disabled_because(refusal)
                            .on_click(click(Action::Advance)),
                    ),
            );
        card.flex_col()
            .min_h(ui_rems(if count > 1 { 140. } else { 100. }))
            .track_focus(&form.focus)
            .tab_group()
            .tab_stop(false)
            .when(count > 1, |card| card.child(tabs()))
            .child(body)
            .child(actions)
            .into_any_element()
    }
}

/// The input kit's plain appearance lets the frame follow keyboard focus only.
#[derive(IntoElement)]
struct AnswerInput {
    input: Entity<TextareaState>,
    label: SharedString,
    disabled: bool,
    border: Hsla,
    accent: Hsla,
    well: Hsla,
}

impl RenderOnce for AnswerInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focused =
            window.last_input_was_keyboard() && self.input.focus_handle(cx).is_focused(window);
        div()
            .flex_none()
            .min_w_0()
            .rounded(ui_rems(RADIUS_CONTROL))
            .border_1()
            .border_color(if focused { self.accent } else { self.border })
            .bg(self.well)
            .child(
                Textarea::new(&self.input)
                    .appearance(false)
                    .aria_label(self.label)
                    .disabled(self.disabled)
                    .min_h(ui_rems(68.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::ChatChoice;

    fn field(title: &str) -> ChatField {
        ChatField {
            key: "where".into(),
            title: title.into(),
            choices: ["Local", "Remote"]
                .into_iter()
                .enumerate()
                .map(|(index, name)| ChatChoice {
                    name: name.into(),
                    value: index.to_string(),
                    description: None,
                    group: None,
                })
                .collect(),
            other: true,
            multi: true,
            required: true,
        }
    }

    #[test]
    fn other_replaces_multi_values_but_retained_text_never_overrides_a_later_pick() {
        let field = field("Where?");
        let mut selection = Selection::default();
        selection.pick(&field, 1);
        selection.pick(&field, 0);
        assert_eq!(
            selection.answer(&field, ""),
            Some(ChatAnswer::Choices {
                values: vec!["1".into(), "0".into()]
            })
        );
        selection.pick(&field, 2);
        assert!(selection.picked.is_empty());
        assert!(!selection.valid(&field, false));
        assert_eq!(
            selection.answer(&field, "  somewhere else\n"),
            Some(ChatAnswer::Text {
                text: "somewhere else".into()
            })
        );
        selection.pick(&field, 0);
        assert!(!selection.other);
        assert_eq!(
            selection.answer(&field, "somewhere else"),
            Some(ChatAnswer::Choices {
                values: vec!["0".into()]
            })
        );
    }

    #[test]
    fn optional_blank_is_omitted_but_an_explicit_other_needs_text() {
        let mut field = field("Where?");
        field.required = false;
        let mut selection = Selection::default();
        assert!(selection.valid(&field, false));
        assert_eq!(selection.answer(&field, ""), None);
        selection.pick(&field, 2);
        assert!(!selection.valid(&field, false));
        selection.pick(&field, 2);
        assert!(selection.valid(&field, false));
        field.choices.clear();
        field.required = true;
        assert!(!selection.valid(&field, false));
        assert_eq!(selection.answer(&field, " \n\t"), None);
        assert_eq!(
            selection.answer(&field, " first\nsecond "),
            Some(ChatAnswer::Text {
                text: "first\nsecond".into()
            })
        );
    }

    #[test]
    fn required_radio_cannot_lose_its_only_value_by_reselection() {
        let mut field = field("Where?");
        field.multi = false;
        let mut selection = Selection::default();
        selection.pick(&field, 0);
        selection.pick(&field, 1);
        selection.pick(&field, 1);
        assert_eq!(
            selection.answer(&field, ""),
            Some(ChatAnswer::Choices {
                values: vec!["1".into()]
            })
        );
        field.required = false;
        selection.pick(&field, 1);
        assert_eq!(selection.answer(&field, ""), None);
    }

    #[test]
    fn steps_require_review_only_for_multiple_fields_and_reject_stale_actions() {
        assert_eq!(next_step(0, 1), None);
        assert_eq!(next_step(0, 2), Some(1));
        assert_eq!(next_step(1, 2), Some(2));
        assert_eq!(next_step(2, 2), None);
        let mut request = ChatQuestion {
            id: 8,
            message: String::new(),
            fields: vec![field("Where?"), field("Why?")],
        };
        let clicked = Page { id: 8, step: 0 };
        assert!(!clicked.current(Page { step: 1, ..clicked }, &request));
        request.id = 9;
        assert!(!clicked.current(clicked, &request));
    }

    #[test]
    fn use_aligned_headers_once_and_keep_unmatched_context_without_repeating_the_reply() {
        let mut question = ChatQuestion {
            id: 1,
            message: "Location · Reason".into(),
            fields: vec![field("Where?"), field("Why?")],
        };
        let (context, tabs) = captions(&question, ChatHarness::Codex, "");
        assert!(context.is_empty());
        assert_eq!(
            tabs,
            vec![SharedString::from("Location"), SharedString::from("Reason")]
        );
        question.message = "Fill in the form".into();
        let (context, tabs) = captions(&question, ChatHarness::Omp, "");
        assert!(context.is_empty());
        assert_eq!(tabs[0].as_ref(), "Where?");
        question.message = "Which server?\nWhere?\n\nOnly staging.\nWhy?".into();
        let (context, _) = captions(&question, ChatHarness::Omp, "Which server?");
        assert_eq!(&*context, "Only staging.");
        question.message = "Only staging.".into();
        let (context, _) = captions(&question, ChatHarness::OpenCode, "");
        assert_eq!(&*context, "Only staging.");
    }
}
