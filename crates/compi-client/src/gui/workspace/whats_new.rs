//! What's new for the running version: the title-bar dot, the sidebar card, and the
//! notes view shared with Settings → Updates and the update card. Seen state is
//! process-global.
use super::*;
use crate::release_notes::{self, ReleaseNotes};
use gpui::{HighlightStyle, StyledText};

/// Keeps a long expanded card from pushing the sidebar footer off-screen.
const CARD_MAX_HEIGHT: f32 = 320.0;

impl CompiApp {
    pub(super) fn whats_new_dot(&self) -> bool {
        release_notes::current()
            .is_some_and(|notes| release_notes::seen().shows_dot(&notes.version))
    }

    pub(super) fn clear_whats_new_dot(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(notes) = release_notes::current()
            && release_notes::clear_dot(&notes.version)
        {
            self.broadcast_seen(window, cx);
        }
    }

    fn dismiss_whats_new(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(notes) = release_notes::current()
            && release_notes::dismiss(&notes.version)
        {
            self.broadcast_seen(window, cx);
        }
    }

    /// Every window renders from the shared seen state; repaint them all.
    pub(super) fn broadcast_seen(&self, window: &Window, cx: &mut Context<Self>) {
        let current = Window::window_handle(window).window_id();
        for handle in cx.windows() {
            if handle.window_id() == current {
                continue;
            }
            if let Some(target) = handle.downcast::<CompiApp>() {
                let _ = target.update(cx, |_, _, target_cx| target_cx.notify());
            }
        }
        cx.notify();
    }

    pub(super) fn open_release_notes(&mut self, notes: &ReleaseNotes) {
        if let Err(error) = open_web_url(&notes.url()) {
            self.global_error = Some(error);
        }
    }

    pub(super) fn render_whats_new_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let notes = release_notes::current()?;
        if !release_notes::seen().shows_card(&notes.version) {
            return None;
        }
        let colors = *self.colors();
        let expanded = self.whats_new_expanded;
        let more = self.whats_new_button(
            "whats-new-more",
            if expanded { "Less" } else { "More" },
            cx.listener(|this, _, _, cx| {
                this.whats_new_expanded = !this.whats_new_expanded;
                cx.stop_propagation();
                cx.notify();
            }),
        );
        let link = self.whats_new_button(
            "whats-new-release-notes",
            "Release notes",
            cx.listener(move |this, _, _, cx| {
                this.open_release_notes(notes);
                cx.stop_propagation();
                cx.notify();
            }),
        );
        let close = div()
            .id("whats-new-dismiss")
            .relative()
            .size(ui_rems(HEIGHT_CONTROL))
            .flex_none()
            .rounded(ui_rems(RADIUS_CONTROL))
            .flex()
            .items_center()
            .justify_center()
            .text_color(color(colors.muted))
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(ui_rems(RADIUS_CONTROL)),
            )
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.dismiss_whats_new(window, cx);
                cx.stop_propagation();
            }))
            .child("×")
            .into_any_element();
        let card = if expanded {
            self.sidebar_card(
                "whats-new-body",
                format!("What's new · {}", notes.version),
                Some(close),
                self.render_release_notes_view(notes, expanded, more, link),
            )
        } else {
            div()
                .mx_2()
                .mb_2()
                .pl_2p5()
                .pr_1()
                .py_1()
                .rounded(ui_rems(RADIUS_CARD))
                .bg(color(colors.surface))
                .border_1()
                .border_color(color(colors.line()))
                .flex()
                .items_center()
                .gap_1()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .child(
                    div()
                        .size(ui_rems(DOT))
                        .flex_none()
                        .rounded_full()
                        .bg(color(colors.accent)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(colors.foreground))
                        .child(format!("New in {}", notes.version)),
                )
                .child(more)
                .child(close)
                .into_any_element()
        };
        Some(
            motion::reveal(
                "whats-new-card",
                true,
                motion::OVERLAY,
                card,
                |card, frame| {
                    let rise = px((1.0 - frame.progress) * 6.0);
                    div()
                        .flex_none()
                        .relative()
                        .top(rise)
                        .opacity(frame.progress)
                        .child(card)
                        .into_any_element()
                },
            )
            .into_any_element(),
        )
    }

    /// A card at the foot of the sidebar: `title` with an optional `trailing` control,
    /// then `body`, which scrolls when the card reaches its height limit.
    pub(super) fn sidebar_card(
        &self,
        id: &'static str,
        title: String,
        trailing: Option<AnyElement>,
        body: AnyElement,
    ) -> AnyElement {
        let colors = *self.colors();
        div()
            .mx_2()
            .mb_2()
            .max_h(ui_rems(CARD_MAX_HEIGHT))
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            // The sidebar's own surface, edged: no fill of its own.
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .child(
                div()
                    .flex_none()
                    .pl_3()
                    .pr_1()
                    .pt_1()
                    .min_h(ui_rems(HEIGHT_CONTROL))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .children(trailing),
            )
            .child(
                div()
                    .id(id)
                    .flex_shrink(1.0)
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_2()
                    .child(body),
            )
            .into_any_element()
    }

    /// A notes line with its inline Markdown: code spans in the terminal font on a tint.
    pub(super) fn notes_text(&self, line: &str) -> StyledText {
        let colors = *self.colors();
        let (text, code) = release_notes::inline(line);
        let family = self.typography.font.family.clone();
        let tint = color(colors.selected);
        StyledText::new(text)
            .with_highlights(code.iter().map(|range| {
                (
                    range.clone(),
                    HighlightStyle {
                        background_color: Some(tint),
                        ..HighlightStyle::default()
                    },
                )
            }))
            .with_font_family_overrides(code.into_iter().map(|range| (range, family.clone())))
    }

    fn whats_new_button(
        &self,
        id: &'static str,
        label: &'static str,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let colors = *self.colors();
        div()
            .id(id)
            .relative()
            .h(ui_rems(HEIGHT_CONTROL))
            .px_2()
            .flex()
            .items_center()
            .rounded(ui_rems(RADIUS_CONTROL))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .text_color(color(colors.foreground))
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(ui_rems(RADIUS_CONTROL)),
            )
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(on_click)
            .child(label)
            .into_any_element()
    }

    /// Summary bullets, the More/Less toggle and release link, then the detail
    /// sections when expanded. The caller supplies the two controls.
    pub(super) fn render_release_notes_view(
        &self,
        notes: &ReleaseNotes,
        expanded: bool,
        more: AnyElement,
        link: AnyElement,
    ) -> AnyElement {
        let colors = *self.colors();
        let bullet = |text: &str| {
            div()
                .min_w_0()
                .flex()
                .gap_2()
                .child(div().flex_none().child("•"))
                .child(div().flex_1().min_w_0().child(self.notes_text(text)))
        };
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .children(notes.summary.iter().map(|line| bullet(line)))
            .child(
                div()
                    .pt_1()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(more)
                    .child(link),
            )
            .when(expanded, |view| {
                let details = div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(notes.details.iter().map(|section| {
                        div()
                            .pt_2()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(modal_text_color(colors.muted, &colors)))
                                    .child(section.title.clone()),
                            )
                            .children(section.bullets.iter().map(|line| bullet(line)))
                    }));
                view.child(motion::reveal(
                    SharedString::from(format!("release-notes-details-{}", notes.version)),
                    true,
                    motion::ROOM,
                    details,
                    |details, frame| {
                        div()
                            .opacity(frame.progress)
                            .child(details)
                            .into_any_element()
                    },
                ))
            })
            .into_any_element()
    }
}
