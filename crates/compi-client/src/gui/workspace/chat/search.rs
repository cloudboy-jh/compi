//! In-chat Find (`Ctrl+F` / `Cmd+F`) with auto-unfolding of folded turns, runs, thoughts,
//! and tool cards, plus `Ctrl+R` / `Cmd+R` fuzzy prompt recall over prior prompts.
use super::*;
use compi_protocol::chat::ChatEntry;

/// Floating `Ctrl+F` find bar inside a chat pane.
pub(super) struct ChatFind {
    pub(super) input: Entity<InputState>,
    _events: Subscription,
    pub(super) query: SharedString,
    /// Entry indices matching `query` in chronological order.
    pub(super) matches: Vec<usize>,
    /// Index into `matches` for the active highlighted row.
    pub(super) current: usize,
}

impl ChatFind {
    pub(super) fn active_row(&self) -> Option<usize> {
        self.matches.get(self.current).copied()
    }
}

/// Inline `Ctrl+R` fuzzy prompt history popup anchored above the composer.
pub(super) struct PromptRecall {
    pub(super) input: Entity<InputState>,
    _events: Subscription,
    pub(super) query: SharedString,
    pub(super) highlight: usize,
}

/// Returns whether `key` is `Ctrl+F` (Windows/Linux) or `Cmd+F` (macOS).
pub(super) fn opens_find(key: &Keystroke) -> bool {
    let m = &key.modifiers;
    if m.alt || m.shift || key.key != "f" {
        return false;
    }
    if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    }
}

/// Returns whether `key` is `Ctrl+R` (Windows/Linux) or `Cmd+R` (macOS).
pub(super) fn opens_recall(key: &Keystroke) -> bool {
    let m = &key.modifiers;
    if m.alt || m.shift || key.key != "r" {
        return false;
    }
    if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    }
}

/// Returns chronological indices of entries matching `query` (case-insensitive substring).
pub(super) fn find_matching_rows(entries: &[ChatEntry], query: &str) -> Vec<usize> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry_matches(entry, &needle))
        .map(|(index, _)| index)
        .collect()
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle_lower)
}

fn entry_matches(entry: &ChatEntry, needle: &str) -> bool {
    match entry {
        ChatEntry::User { text, files, .. } => {
            contains_ci(text, needle) || files.iter().any(|f| contains_ci(f, needle))
        }
        ChatEntry::Agent { text } | ChatEntry::Thought { text, .. } => contains_ci(text, needle),
        ChatEntry::Tool(tool) => {
            contains_ci(&tool.title, needle)
                || tool.name.as_deref().is_some_and(|n| contains_ci(n, needle))
                || tool
                    .input
                    .as_deref()
                    .is_some_and(|i| contains_ci(i, needle))
                || tool
                    .output
                    .as_deref()
                    .is_some_and(|o| contains_ci(o, needle))
                || tool.locations.iter().any(|l| contains_ci(l, needle))
                || tool.diffs.iter().any(|d| contains_ci(&d.path, needle))
        }
        ChatEntry::Error { message } => contains_ci(message, needle),
        ChatEntry::Switch {
            model,
            thought_level,
        } => {
            model
                .as_ref()
                .is_some_and(|c| contains_ci(&c.from, needle) || contains_ci(&c.to, needle))
                || thought_level
                    .as_ref()
                    .is_some_and(|c| contains_ci(&c.from, needle) || contains_ci(&c.to, needle))
        }
        ChatEntry::AgentsFinished(_) | ChatEntry::Cancelled => false,
    }
}

/// Returns unique prior user prompts (newest first) matching every whitespace-separated
/// word in `query` (case-insensitive).
pub(super) fn matching_prompts<'a>(entries: &'a [ChatEntry], query: &str) -> Vec<&'a str> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let mut seen: Vec<&'a str> = Vec::new();
    for entry in entries.iter().rev() {
        let ChatEntry::User { text, .. } = entry else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || seen.contains(&trimmed) {
            continue;
        }
        if words.is_empty() {
            seen.push(trimmed);
        } else {
            let lower = trimmed.to_ascii_lowercase();
            if words.iter().all(|w| lower.contains(w.as_str())) {
                seen.push(trimmed);
            }
        }
    }
    seen
}

impl CompiApp {
    /// Opens (or refocuses) the floating `Ctrl+F` find bar on `chat`.
    pub(super) fn open_chat_find(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.recall_popup = None;
        if let Some(find) = &model.find {
            let handle = find.input.focus_handle(cx);
            window.focus(&handle, cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in chat…"));
        let id = chat.to_owned();
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value();
                    this.update_chat_find(&id, query);
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.step_chat_find(&id, !*shift);
                    cx.notify();
                }
                _ => {}
            },
        );
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        window.on_next_frame(move |window, cx| window.focus(&handle, cx));
        model.find = Some(ChatFind {
            input,
            _events: events,
            query: SharedString::default(),
            matches: Vec::new(),
            current: 0,
        });
    }

    /// Closes the `Ctrl+F` find bar and returns focus to the chat composer.
    pub(super) fn close_chat_find(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if model.find.take().is_some() {
            model.touch_transcript();
            let focus = model.composer.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    fn update_chat_find(&mut self, chat: &str, query: SharedString) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let matches = model
            .state
            .as_ref()
            .map(|state| find_matching_rows(&state.entries, &query))
            .unwrap_or_default();
        if let Some(find) = model.find.as_mut() {
            find.query = query;
            find.matches = matches;
            find.current = 0;
        }
        self.reveal_active_chat_find(chat);
    }

    /// Steps to the next (`forward = true`) or previous match and reveals it.
    pub(super) fn step_chat_find(&mut self, chat: &str, forward: bool) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let Some(find) = model.find.as_mut() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        find.current = if forward {
            (find.current + 1) % find.matches.len()
        } else {
            (find.current + find.matches.len() - 1) % find.matches.len()
        };
        self.reveal_active_chat_find(chat);
    }

    /// Auto-unfolds any folded turn, call run, sub-agent card, thought, or tool card
    /// holding the active match, then scrolls to it.
    fn reveal_active_chat_find(&mut self, chat: &str) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let Some(target) = model.find.as_ref().and_then(ChatFind::active_row) else {
            model.touch_transcript();
            return;
        };
        // Unfold outer folded turn first, re-plan so inner runs become visible, then
        // unfold any inner run or sub-agent card.
        let mut changed = false;
        let outer = timeline::holders(&model.plan, target);
        if let Some(turn) = outer.turn
            && model.unfolded.turns.insert(turn)
        {
            changed = true;
            model.replan();
        }
        let inner = timeline::holders(&model.plan, target);
        if let Some(run) = inner.run
            && model.unfolded.runs.insert(run)
        {
            changed = true;
        }
        if let Some(card) = inner.card
            && model.unfolded.cards.get(&card) != Some(&true)
        {
            model.unfolded.cards.insert(card, true);
            changed = true;
        }
        if changed {
            model.replan();
        }
        // If the match sits inside a chained follower thought, reveal and scroll to its lead.
        let lead = (0..=target)
            .rev()
            .find(|&at| {
                model
                    .plan
                    .get(at)
                    .and_then(|s| s.thought_chain.as_ref())
                    .is_some_and(|chain| chain.members.contains(&target))
            })
            .unwrap_or(target);
        if let Some(row) = Rc::make_mut(&mut model.rows).get_mut(lead) {
            match row {
                ChatRow::Thought { open, .. } if !*open => {
                    *open = true;
                    model.scroller.remeasure_row(lead);
                }
                ChatRow::Tool { open, .. } if *open != Some(true) => {
                    *open = Some(true);
                    model.scroller.remeasure_row(lead);
                }
                _ => {}
            }
        }
        model.scroller.scroll_to_row(lead);
        model.touch_transcript();
    }

    /// Opens (or toggles) the `Ctrl+R` fuzzy prompt recall popup above the composer.
    pub(super) fn open_chat_recall(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.find = None;
        model.completion = None;
        if let Some(recall) = &model.recall_popup {
            let handle = recall.input.focus_handle(cx);
            window.focus(&handle, cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search sent prompts…"));
        let id = chat.to_owned();
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value();
                    if let Some(recall) = this
                        .chat
                        .chats
                        .get_mut(&id)
                        .and_then(|m| m.recall_popup.as_mut())
                    {
                        recall.query = query;
                        recall.highlight = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.accept_chat_recall(&id, window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        window.on_next_frame(move |window, cx| window.focus(&handle, cx));
        model.recall_popup = Some(PromptRecall {
            input,
            _events: events,
            query: SharedString::default(),
            highlight: 0,
        });
    }

    /// Closes the `Ctrl+R` recall popup and returns focus to the composer.
    pub(super) fn close_chat_recall(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if model.recall_popup.take().is_some() {
            let focus = model.composer.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    /// Loads the highlighted prompt from `Ctrl+R` recall into the composer.
    pub(super) fn accept_chat_recall(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = {
            let Some(model) = self.chat.chats.get(chat) else {
                return;
            };
            let Some(recall) = model.recall_popup.as_ref() else {
                return;
            };
            let Some(state) = model.state.as_ref() else {
                return;
            };
            let prompts = matching_prompts(&state.entries, &recall.query);
            prompts
                .get(recall.highlight)
                .or_else(|| prompts.first())
                .map(|text| (*text).to_owned())
        };
        if let Some(model) = self.chat.chats.get_mut(chat) {
            model.recall_popup = None;
        }
        if let Some(text) = picked {
            self.load_prompt_into_composer(chat, text, window, cx);
        } else if let Some(model) = self.chat.chats.get(chat) {
            let focus = model.composer.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    /// Intercepts navigation and dismiss keys while either the Find bar or Prompt Recall
    /// input holds keyboard focus.
    pub(in crate::gui::workspace) fn chat_search_input_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(chat) = self
            .focused_pane()
            .and_then(|pane| self.pane_chat_content(pane))
            .map(|chat| chat.id.clone())
        else {
            return false;
        };
        let (in_find, in_recall) = self.chat.chats.get(&chat).map_or((false, false), |m| {
            (
                m.find
                    .as_ref()
                    .is_some_and(|f| f.input.focus_handle(cx).is_focused(window)),
                m.recall_popup
                    .as_ref()
                    .is_some_and(|r| r.input.focus_handle(cx).is_focused(window)),
            )
        });
        if in_find {
            if opens_find(key) {
                self.step_chat_find(&chat, true);
                cx.notify();
                return true;
            }
            if opens_recall(key) {
                self.open_chat_recall(&chat, window, cx);
                cx.notify();
                return true;
            }
            let plain = !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && !key.modifiers.shift;
            if key.key == "escape" && plain {
                self.close_chat_find(&chat, window, cx);
                cx.notify();
                return true;
            }
            if key.key == "f3" && !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform
            {
                self.step_chat_find(&chat, !key.modifiers.shift);
                cx.notify();
                return true;
            }
            return false;
        }
        if in_recall {
            if opens_find(key) {
                self.open_chat_find(&chat, window, cx);
                cx.notify();
                return true;
            }
            let plain = !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && !key.modifiers.shift;
            if !plain {
                return false;
            }
            match key.key.as_str() {
                "escape" => {
                    self.close_chat_recall(&chat, window, cx);
                    cx.notify();
                    return true;
                }
                "up" | "down" => {
                    let count = self
                        .chat
                        .chats
                        .get(&chat)
                        .and_then(|m| {
                            let q = &m.recall_popup.as_ref()?.query;
                            Some(matching_prompts(&m.state.as_ref()?.entries, q).len())
                        })
                        .unwrap_or(0);
                    if count > 0
                        && let Some(recall) = self
                            .chat
                            .chats
                            .get_mut(&chat)
                            .and_then(|m| m.recall_popup.as_mut())
                    {
                        recall.highlight = if key.key == "down" {
                            (recall.highlight + 1).min(count - 1)
                        } else {
                            recall.highlight.saturating_sub(1)
                        };
                    }
                    cx.notify();
                    return true;
                }
                _ => return false,
            }
        }
        false
    }

    /// Renders the floating top-right `Ctrl+F` find bar over the transcript.
    pub(super) fn render_chat_find(
        &self,
        chat: &ChatContent,
        find: &ChatFind,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let count_label = if find.query.trim().is_empty() {
            String::new()
        } else if find.matches.is_empty() {
            "0/0".to_owned()
        } else {
            format!("{}/{}", find.current + 1, find.matches.len())
        };
        let (prev_id, next_id, close_id) = (chat.id.clone(), chat.id.clone(), chat.id.clone());
        let has_matches = !find.matches.is_empty();

        div()
            .id(chat_element_id("chat-find-bar", &chat.id))
            .absolute()
            .top(ui_rems(8.0))
            .right(ui_rems(12.0))
            .w(ui_rems(320.0))
            .px_2()
            .py_1()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.overlay()))
            .shadow_md()
            .flex()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex_none().child(controls::glyph(IconName::Search, muted)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&find.input).appearance(false).small()),
            )
            .when(!count_label.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(if has_matches {
                            muted
                        } else {
                            color(colors.error)
                        })
                        .child(count_label),
                )
            })
            .child(
                icon_button("chat-find-prev", IconName::ChevronUp, "Previous match")
                    .disabled_because((!has_matches).then_some("No matches"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.step_chat_find(&prev_id, false);
                        cx.notify();
                    })),
            )
            .child(
                icon_button("chat-find-next", IconName::ChevronDown, "Next match")
                    .disabled_because((!has_matches).then_some("No matches"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.step_chat_find(&next_id, true);
                        cx.notify();
                    })),
            )
            .child(
                icon_button("chat-find-close", IconName::Close, "Close find")
                    .key("esc")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.close_chat_find(&close_id, window, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Renders the `Ctrl+R` fuzzy prompt history list docked above the composer.
    pub(super) fn render_chat_recall(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        recall: &PromptRecall,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let prompts: Vec<String> = model
            .state
            .as_ref()
            .map(|state| {
                matching_prompts(&state.entries, &recall.query)
                    .into_iter()
                    .take(8)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let active = recall.highlight.min(prompts.len().saturating_sub(1));
        let close_id = chat.id.clone();

        let rows: Vec<AnyElement> = if prompts.is_empty() {
            vec![
                div()
                    .px_2p5()
                    .py_2()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(if recall.query.trim().is_empty() {
                        "No prior prompts in this thread"
                    } else {
                        "No matching prompts"
                    })
                    .into_any_element(),
            ]
        } else {
            prompts
                .into_iter()
                .enumerate()
                .map(|(index, prompt)| {
                    let pick_chat = chat.id.clone();
                    let chosen = prompt.clone();
                    let preview = prompt
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    controls::menu_row(("chat-recall-row", index), index == active, false, cx)
                        .flex_none()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .child(preview),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if let Some(model) = this.chat.chats.get_mut(&pick_chat) {
                                model.recall_popup = None;
                            }
                            this.load_prompt_into_composer(
                                &pick_chat,
                                chosen.clone(),
                                window,
                                cx,
                            );
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect()
        };

        div()
            .id(chat_element_id("chat-recall-card", &chat.id))
            .w_full()
            .max_w(ui_rems(rows::CARD_MAX_WIDTH))
            .min_w_0()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.overlay()))
            .shadow_md()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .border_b_1()
                    .border_color(color(colors.line_subtle()))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().flex_none().child(controls::glyph(
                        IconName::RotateCcwClock,
                        color(colors.accent),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&recall.input).appearance(false).small()),
                    )
                    .child(
                        icon_button("chat-recall-close", IconName::Close, "Close history")
                            .key("esc")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.close_chat_recall(&close_id, window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id(chat_element_id("chat-recall-list", &chat.id))
                    .max_h(ui_rems(220.0))
                    .overflow_y_scroll()
                    .p_1()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::{ChatTool, ChatToolStatus};

    fn user(text: &str) -> ChatEntry {
        ChatEntry::User {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: None,
            ended_ms: None,
        }
    }

    #[test]
    fn find_matches_messages_thoughts_and_tool_outputs_case_insensitively() {
        let entries = vec![
            user("Fix the ConPTY ANSI color bug"),
            ChatEntry::Thought {
                text: "Checking VirtualTerminalLevel flag".into(),
                started_ms: 0,
                ended_ms: Some(500),
            },
            ChatEntry::Tool(Box::new(ChatTool {
                id: "t1".into(),
                name: Some("bash".into()),
                title: "Run cargo test".into(),
                kind: "execute".into(),
                status: ChatToolStatus::Completed,
                input: Some("cargo test conpty".into()),
                output: Some("1 passed".into()),
                locations: Vec::new(),
                diffs: Vec::new(),
                agents: Vec::new(),
                waits_on_agents: false,
                started_ms: 0,
                ended_ms: Some(100),
            })),
            ChatEntry::Agent {
                text: "Fixed the ANSI escape handling.".into(),
            },
        ];
        assert_eq!(find_matching_rows(&entries, "conpty"), vec![0, 2]);
        assert_eq!(find_matching_rows(&entries, "virtualterminal"), vec![1]);
        assert_eq!(find_matching_rows(&entries, "ansi"), vec![0, 3]);
        assert!(find_matching_rows(&entries, "   ").is_empty());
    }

    #[test]
    fn prompt_recall_deduplicates_newest_first_and_matches_all_words() {
        let entries = vec![
            user("build thinking slider"),
            user("fix conpty color"),
            user("build thinking slider"),
            user("add ctrl-f search to chat"),
        ];
        assert_eq!(
            matching_prompts(&entries, ""),
            vec![
                "add ctrl-f search to chat",
                "build thinking slider",
                "fix conpty color"
            ]
        );
        assert_eq!(
            matching_prompts(&entries, "slider build"),
            vec!["build thinking slider"]
        );
        assert!(matching_prompts(&entries, "missing").is_empty());
    }
}
