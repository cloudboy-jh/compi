//! The transcript's scroll: GPUI's virtual `list`, following the newest entry while the
//! reader is at the bottom and staying put while they read further up, with a Latest
//! button back down. Kit's `MessageScroller` keeps its list to itself, so it cannot page;
//! this keeps what Compi used of it and pages. Wheel notches glide (`motion::WheelGlide`),
//! and so does following: what the transcript grows by while the reader follows glides
//! into view instead of snapping there. GPUI's own tail-following snaps inside layout, so
//! it stays paused and [`Follow`] does the following.
//!
//! The transcript is drawn in a view of its own (`super::transcript`): the list's
//! scrolling, the scrollbar, the glides and Latest redraw that view, never the window's.
use super::super::motion::{self, WheelGlide};
use super::*;
use gpui::{
    Axis, EntityId, FollowMode, Hitbox, HitboxBehavior, ListAlignment, ListOffset, ListState, Role,
    list,
};
use gpui_component::scroll::{ScrollableElement as _, ScrollableMask};
use std::cell::Cell;

/// Rows laid out past the viewport's edges, so scrolling does not pop them in.
const OVERDRAW: Pixels = px(400.0);
/// How near its end, in pixels, the transcript counts as there.
const AT_END: f32 = 0.5;

/// The transcript's rows as the list knows them, one per row the caller draws, and a
/// last item of space under them. Clones share the list, its glide and its following.
#[derive(Clone)]
pub(super) struct TranscriptScroll {
    list: ListState,
    glide: WheelGlide,
    follow: Rc<Follow>,
}

/// Whether the reader follows the newest entry, and the glide that keeps them there.
#[derive(Default)]
struct Follow {
    /// What the transcript grows by glides into view. Scrolling up ends it; reaching the
    /// end again starts it.
    on: Cell<bool>,
    /// The end the follow glide on its way heads for, as the list measured it then.
    heading: Cell<Option<f32>>,
    /// The scroll offset drawn last frame: a glide that did not move since was stopped
    /// (a keystroke or press stops glides).
    drawn: Cell<f32>,
    /// The pointer was pressed over the transcript since the last frame: a move up since
    /// then (a click on the scrollbar's track) was the reader's.
    pressed: Cell<bool>,
    /// The view the transcript was last drawn in, which redraws it when following starts
    /// again (Latest's button goes).
    view: Cell<Option<EntityId>>,
    /// New entries that arrived while the reader was scrolled away from the bottom.
    unseen: Cell<usize>,
}

impl Follow {
    /// The reader scrolled up: following ends, and whether a follow glide was on its way
    /// (the caller stops it).
    fn leave(&self) -> bool {
        self.on.set(false);
        self.heading.take().is_some()
    }

    /// After a layout that left the transcript `offset` down of its `end` (`dragging` its
    /// scrollbar, `gliding` while a glide is on its way): the end a follow glide should
    /// head for now, if any. A drag, or a press that moved the transcript up, ends
    /// following. Reaching the end starts it again, but not while the wheel's own glide
    /// still moves or the transcript moved up since the last frame: those are the reader
    /// leaving, and the frames before such a glide moves far still sit at the end.
    fn after_layout(
        &self,
        offset: f32,
        end: f32,
        dragging: bool,
        gliding: bool,
        reduced: bool,
    ) -> Option<f32> {
        if dragging {
            self.on.set(false);
            self.heading.set(None);
            return None;
        }
        let drawn = self.drawn.replace(offset);
        let pressed = self.pressed.take();
        // A glide that is not following's is the reader's, from the wheel or Latest.
        let reading = gliding && self.heading.get().is_none();
        if end - offset <= AT_END {
            if !reading && offset >= drawn {
                self.on.set(true);
                self.unseen.set(0);
            }
            return None;
        }
        if pressed && offset < drawn - AT_END {
            self.on.set(false);
            self.heading.set(None);
        }
        if !self.on.get() || reduced || reading {
            return None;
        }
        // On its way there and moving; a glide that stopped short heads on.
        if self.heading.get() == Some(end) && offset != drawn {
            return None;
        }
        self.heading.set(Some(end));
        Some(end)
    }
}

impl TranscriptScroll {
    /// An empty transcript following its tail.
    pub(super) fn new() -> Self {
        let list = ListState::new(1, ListAlignment::Top, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        let follow = Follow::default();
        follow.on.set(true);
        Self {
            list,
            glide: WheelGlide::default(),
            follow: Rc::new(follow),
        }
    }

    /// Starts over with `count` rows, following the tail.
    pub(super) fn reset(&self, count: usize) {
        self.glide.stop();
        self.follow.heading.set(None);
        self.follow.on.set(true);
        self.follow.unseen.set(0);
        self.list.reset(count + 1);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    /// `count` rows added before row `at`: after the last when `at` is the row count.
    pub(super) fn insert(&self, at: usize, count: usize) {
        if !self.follow.on.get() {
            self.follow
                .unseen
                .set(self.follow.unseen.get().saturating_add(count));
        }
        self.list.splice(at..at, count);
    }

    /// Rows `at..at + count` gone.
    pub(super) fn remove(&self, at: usize, count: usize) {
        self.list.splice(at..at + count, 0);
    }

    /// Every row laid out again (the text size changed), keeping the place in proportion.
    pub(super) fn remeasure(&self) {
        self.list.remeasure();
    }

    /// Row `index` laid out again (it grew or folded), keeping the rows above in place.
    pub(super) fn remeasure_row(&self, index: usize) {
        if index < self.list.item_count() {
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// Page Up (`down` false) or Page Down: a viewport less `overlap`, which stays in view.
    pub(super) fn page(&self, down: bool, overlap: Pixels) {
        self.glide.stop();
        self.follow.heading.set(None);
        if !down {
            self.follow.on.set(false);
        }
        let step = (self.list.viewport_bounds().size.height - overlap).max(overlap);
        self.list.scroll_by(if down { step } else { -step });
    }

    /// Back to the newest entry at once, following it again.
    pub(super) fn scroll_to_end(&self) {
        self.glide.stop();
        self.follow.heading.set(None);
        self.follow.on.set(true);
        self.follow.unseen.set(0);
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
    }

    /// Glides back to the newest entry, then follows it again. A press or keystroke on
    /// the way stops it short, not following.
    pub(super) fn glide_to_end(&self, window: &mut Window, cx: &mut App) {
        self.follow.heading.set(None);
        self.follow.unseen.set(0);
        let follow = self.follow.clone();
        let arrived = move |cx: &mut App| {
            follow.on.set(true);
            follow.unseen.set(0);
            // Latest goes once following, though the transcript may not have moved.
            if let Some(view) = follow.view.get() {
                cx.notify(view);
            }
        };
        self.glide.glide_to_end(&self.list, arrived, window, cx);
    }

    /// Follows the newest entry again from wherever the reader is: the coming frames
    /// glide there, and on as the transcript grows.
    pub(super) fn follow(&self) {
        self.follow.on.set(true);
        self.follow.unseen.set(0);
    }

    /// Glides `distance` toward the newest entry (back up when negative). Gliding up
    /// stops following the newest entry; reaching it follows again.
    #[expect(
        dead_code,
        reason = "the transcript's glide API, adopted by send and streaming"
    )]
    pub(super) fn glide_by(&self, distance: Pixels, window: &mut Window, cx: &mut App) {
        self.glide.glide_by(&self.list, distance, window, cx);
    }

    /// Row `index` at the top, no longer following the newest entry.
    pub(super) fn scroll_to_row(&self, index: usize) {
        self.glide.stop();
        self.follow.heading.set(None);
        self.follow.on.set(false);
        self.list.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.0),
        });
    }

    /// The reader scrolled away from the newest entry.
    fn scrolled_up(&self) -> bool {
        !self.follow.on.get()
            && self.list.max_offset_for_scrollbar().y > px(0.0)
            && !self.list.is_following_tail()
            && !self.list.is_scrolled_to_end().unwrap_or(false)
    }

    /// After the list's layout: while following, glides to the end the transcript grew
    /// to, or heads on when a glide there stopped short. A scrollbar drag or a press that
    /// moved the transcript up ends following; reaching the end starts it.
    fn follow_frame(&self, window: &mut Window, cx: &mut App) {
        let glide_to = self.follow.after_layout(
            -f32::from(self.list.scroll_px_offset_for_scrollbar().y),
            f32::from(self.list.max_offset_for_scrollbar().y),
            self.list.is_scrollbar_dragging(),
            self.glide.moving(),
            motion::reduced(),
        );
        if glide_to.is_none() {
            return;
        }
        let arrived = self.follow.clone();
        self.glide
            .glide_to_end(&self.list, move |_| arrived.heading.set(None), window, cx);
    }

    /// A wheel or trackpad scroll up over `hitbox` ends following, and the follow glide
    /// with it, before the wheel's own glide starts. A press over it is noted for
    /// `follow_frame`.
    fn listen(&self, hitbox: Hitbox, window: &mut Window) {
        self.follow.view.set(Some(window.current_view()));
        let (follow, glide, over) = (self.follow.clone(), self.glide.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, _| {
            if !phase.capture() || !over.should_handle_scroll(window) {
                return;
            }
            if event.delta.pixel_delta(px(1.0)).y > px(0.0) && follow.leave() {
                glide.stop();
            }
        });
        let follow = self.follow.clone();
        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, _| {
            if phase.capture() && hitbox.is_hovered(window) {
                follow.pressed.set(true);
            }
        });
    }

    /// The list with its scrollbar, `row` drawing each row, and Latest while scrolled up.
    pub(super) fn render(
        &self,
        mut row: impl FnMut(usize, &App) -> AnyElement + 'static,
    ) -> AnyElement {
        if self.follow.on.get() && motion::reduced() {
            self.list.set_follow_mode(FollowMode::Tail);
        } else {
            self.list.pause_following_tail();
        }
        // The list's own padding would lie outside the offsets a glide reaches, so the
        // first row's top and a last item make the space at the ends.
        let space = self.list.item_count().saturating_sub(1);
        let rows = list(self.list.clone(), move |index, _, cx| {
            if index == space {
                return div().w_full().h_2().into_any_element();
            }
            div()
                .w_full()
                .min_w_0()
                .px_3()
                .when(index == 0, |row| row.pt_2())
                .child(row(index, cx))
                .into_any_element()
        })
        .size_full()
        .min_h_0();
        let scrolled_up = self.scrolled_up();
        let unseen = self.follow.unseen.get();
        let latest = self.clone();
        let (follow, listener) = (self.clone(), self.clone());
        div()
            .id("chat-transcript")
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .id("chat-transcript-viewport")
                    .role(Role::Log)
                    .size_full()
                    .min_h_0()
                    .min_w_0()
                    .child(rows)
                    .vertical_scrollbar(&self.list),
            )
            // After the list, so it follows what this frame's layout grew; before the
            // wheel's glide, so a scroll up ends following before that glide starts.
            .child(
                canvas(
                    move |bounds, window, cx| {
                        follow.follow_frame(window, cx);
                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                    },
                    move |_, hitbox, window, _| listener.listen(hitbox, window),
                )
                .absolute()
                .inset_0(),
            )
            // Before the mask, so line wheel notches glide; the mask takes the rest.
            .child(self.glide.element(&self.list))
            // Wheel scrolls the transcript, not a scroller around it, until it ends.
            .child(ScrollableMask::new(Axis::Vertical, &self.list).id("chat-transcript"))
            .when(scrolled_up, |transcript| {
                transcript.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(ui_rems(16.0))
                        .flex()
                        .justify_center()
                        .child({
                            let label = if unseen > 0 {
                                format!("{unseen} new")
                            } else {
                                "Latest".to_owned()
                            };
                            let btn = text_button("chat-latest", label).icon(IconName::ArrowDown);
                            let btn = if unseen > 0 { btn.primary() } else { btn };
                            btn.on_click(move |_, window, cx| latest.glide_to_end(window, cx))
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Following, at the end of a transcript `end` long.
    fn following(end: f32) -> Follow {
        let follow = Follow::default();
        follow.on.set(true);
        assert_eq!(follow.after_layout(end, end, false, false, false), None);
        follow
    }

    #[test]
    fn fast_notches_up_leave_the_end_for_good() {
        let follow = following(500.0);
        // Ten notches 12 ms apart: each ends following and heads the wheel's glide on.
        // The first frames after a notch can still sit at the end, the glide on its way.
        let mut offset = 500.0;
        for _ in 0..10 {
            assert!(!follow.leave());
            assert_eq!(follow.after_layout(offset, 500.0, false, true, false), None);
            assert!(!follow.on.get());
            offset -= 40.0;
        }
        // The glide settles up there: the transcript stays, nothing glides back.
        assert_eq!(
            follow.after_layout(offset, 500.0, false, false, false),
            None
        );
        assert_eq!(
            follow.after_layout(offset, 520.0, false, false, false),
            None
        );
        assert!(!follow.on.get());
    }

    #[test]
    fn a_tiny_move_up_at_the_end_is_the_reader_leaving() {
        let follow = following(500.0);
        assert!(!follow.leave());
        assert_eq!(follow.after_layout(499.8, 500.0, false, false, false), None);
        assert!(!follow.on.get());
    }

    #[test]
    fn scrolling_back_down_to_the_end_follows_once_the_glide_settles() {
        let follow = following(500.0);
        follow.leave();
        assert_eq!(follow.after_layout(300.0, 500.0, false, false, false), None);
        // The wheel's glide down reaches the end, then stops there.
        assert_eq!(follow.after_layout(500.0, 500.0, false, true, false), None);
        assert!(!follow.on.get());
        assert_eq!(follow.after_layout(500.0, 500.0, false, false, false), None);
        assert!(follow.on.get());
        // What grows now glides into view.
        assert_eq!(
            follow.after_layout(500.0, 560.0, false, false, false),
            Some(560.0)
        );
    }

    #[test]
    fn following_glides_to_what_grew_and_heads_on_when_stopped() {
        let follow = following(500.0);
        assert_eq!(
            follow.after_layout(500.0, 540.0, false, false, false),
            Some(540.0)
        );
        // On its way: nothing new to do.
        assert_eq!(follow.after_layout(510.0, 540.0, false, true, false), None);
        // Stopped short by a keystroke: it heads on.
        assert_eq!(
            follow.after_layout(510.0, 540.0, false, false, false),
            Some(540.0)
        );
        // A scroll up while it moves stops it and following.
        assert!(follow.leave());
        assert_eq!(follow.after_layout(505.0, 540.0, false, true, false), None);
        assert!(!follow.on.get());
    }

    #[test]
    fn a_scrollbar_drag_ends_following() {
        let follow = following(500.0);
        assert_eq!(follow.after_layout(500.0, 500.0, true, false, false), None);
        assert!(!follow.on.get());
    }
}
