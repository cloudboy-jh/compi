//! A chat's transcript as a view of its own ([`TranscriptView`]), drawn again only when
//! what it shows changed: a token streaming into one chat draws that transcript, not the
//! sidebar, the tab strip or another chat's transcript, and a hover or a terminal's
//! output elsewhere leaves the transcript as it was drawn.
//!
//! The view observes the window's `CompiApp` and, on every notify of it, compares a stamp
//! of what the transcript shows (`CompiApp::transcript_shows`) with the one it drew. The
//! stamp holds the chat's `transcript_rev`, bumped by each change to its rows, their
//! folds, the pending prompts and a scroll by key, and the state from outside the chat
//! that the transcript draws with. Streamed text does not notify the window: it goes to
//! a row's Markdown view, and the transcript's view observes every view of every row
//! from the first notify of the window, or draw, after the row is made. Scrolling,
//! glides, hover, spinners and images loading inside the transcript notify its view
//! itself.
use super::super::regions::Stamp;
use super::*;
use gpui::EntityId;
use gpui_component::theme::Theme;
use std::collections::hash_map::Entry as Slot;

/// One chat's transcript, drawn by `CompiApp::render_chat_transcript` and kept until
/// its stamp changes or one of its rows' Markdown views changes.
pub(super) struct TranscriptView {
    app: WeakEntity<CompiApp>,
    chat: Arc<str>,
    /// The stamp of what it drew last, or of a change seen since.
    seen: Option<u64>,
    /// The chat's `transcript_rev` when its rows' views were last gathered.
    gathered: Option<u64>,
    /// Every Markdown view of its rows, observed.
    views: Observed<Subscription>,
    _changes: Subscription,
}

impl TranscriptView {
    /// The transcript of chat `chat`, shown in `app`'s window.
    pub(super) fn new(app: &Entity<CompiApp>, chat: &str, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(app, |this: &mut Self, app, cx| {
            let app = app.read(cx);
            let Some(model) = app.chat.chats.get(&*this.chat) else {
                return;
            };
            let shows = app.transcript_shows(model, cx);
            if this.seen != Some(shows.stamp) {
                this.take(shows, cx);
                cx.notify();
            }
        });
        Self {
            app: app.downgrade(),
            chat: chat.into(),
            seen: None,
            gathered: None,
            views: Observed::default(),
            _changes: changes,
        }
    }

    /// Takes `shows` as what the transcript draws: its rows' Markdown views, gathered
    /// again when the rows changed, are the ones observed.
    fn take(&mut self, shows: Shows, cx: &mut Context<Self>) {
        self.seen = Some(shows.stamp);
        if self.gathered == Some(shows.rev) {
            return;
        }
        self.gathered = Some(shows.rev);
        self.views.gather(
            shows
                .rows
                .iter()
                .flat_map(ChatRow::views)
                .map(|view| (view.entity_id(), view)),
            |view| cx.observe(view, |_, _, cx| cx.notify()),
        );
    }
}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat.clone();
        // Drawn by the window's own methods, so their listeners stay the window's.
        let drawn = self.app.update(cx, |app, cx| {
            let model = app.chat.chats.get(&*chat)?;
            Some((
                app.render_chat_transcript(&chat, model, window, cx),
                app.transcript_shows(model, cx),
            ))
        });
        let Ok(Some((transcript, shows))) = drawn else {
            return div().into_any_element();
        };
        self.take(shows, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(transcript)
            .into_any_element()
    }
}

/// What a transcript draws now.
struct Shows {
    /// Everything it draws with but its rows' Markdown views, as one number.
    stamp: u64,
    /// The chat's `transcript_rev`.
    rev: u64,
    rows: Rc<Vec<ChatRow>>,
}

/// Whether `event` changes what the transcript draws: its entries, the turn's status
/// (what an empty transcript says, Retry, how turns fold), the permission drawn on a
/// call, or the pending prompts the queue takes over. Streamed text goes to a row's
/// Markdown view, which the transcript's view observes; the rest is drawn by the header,
/// the footer and the composer.
pub(super) fn changes_transcript(event: &ChatEvent) -> bool {
    match event {
        ChatEvent::Reset { .. }
        | ChatEvent::Entry { .. }
        | ChatEvent::Replace { .. }
        | ChatEvent::Status { .. }
        | ChatEvent::Permission { .. }
        | ChatEvent::Queued { .. } => true,
        ChatEvent::Text { .. }
        | ChatEvent::Session { .. }
        | ChatEvent::Title { .. }
        | ChatEvent::Worktree { .. }
        | ChatEvent::ApprovalMode { .. }
        | ChatEvent::Options { .. }
        | ChatEvent::Commands { .. }
        | ChatEvent::Usage { .. }
        | ChatEvent::Question { .. }
        | ChatEvent::QueueHeld { .. }
        | ChatEvent::Plans { .. }
        | ChatEvent::Providers { .. }
        | ChatEvent::Login { .. }
        | ChatEvent::Update { .. } => false,
    }
}

/// Entities a view draws with, each observed once while it is among them.
struct Observed<S> {
    /// Each entity's subscription, with the gathering that last found it.
    by_entity: HashMap<EntityId, (S, u64)>,
    gathering: u64,
}

impl<S> Default for Observed<S> {
    fn default() -> Self {
        Self {
            by_entity: HashMap::new(),
            gathering: 0,
        }
    }
}

impl<S> Observed<S> {
    /// Observes with `observe` each of `entities` (by id) not observed yet, and lets go
    /// of each one observed that is no longer among them.
    fn gather<T>(
        &mut self,
        entities: impl IntoIterator<Item = (EntityId, T)>,
        mut observe: impl FnMut(T) -> S,
    ) {
        self.gathering += 1;
        let gathering = self.gathering;
        for (id, entity) in entities {
            match self.by_entity.entry(id) {
                Slot::Occupied(mut slot) => slot.get_mut().1 = gathering,
                Slot::Vacant(slot) => {
                    slot.insert((observe(entity), gathering));
                }
            }
        }
        self.by_entity.retain(|_, (_, found)| *found == gathering);
    }
}

impl CompiApp {
    /// What `model`'s transcript draws now. Its stamp holds the chat's `transcript_rev`
    /// and what the transcript draws with from outside its rows: the harness, the link
    /// while there is no state, the folder an empty transcript names, whether Retry and
    /// Open in diff act, the theme and its syntax colours, the chat's text size and code
    /// font, reduced motion, and while a sub-agent runs, the second its time counts.
    fn transcript_shows(&self, model: &ChatModel, cx: &App) -> Shows {
        let running = model
            .state
            .as_ref()
            .is_some_and(|state| !rows::running_agents(&state.entries).is_empty());
        let mut stamp = Stamp::default();
        stamp
            .add(model.transcript_rev)
            .add(model.harness())
            .add(&model.link)
            .add(&model.folder_label)
            .add(model.send_refusal(ChatDelivery::Prompt).is_none())
            .add(diff_refusal(&model.repo))
            .add(Arc::as_ptr(&self.theme))
            .add(Arc::as_ptr(&Theme::global(cx).highlight_theme))
            .add_f32(f32::from(self.chat_body_size()))
            .add(&self.typography.font.family)
            .add(super::super::motion::reduced())
            .add(running.then(|| now_ms() / 1000));
        Shows {
            stamp: stamp.finish(),
            rev: model.transcript_rev,
            rows: model.rows.clone(),
        }
    }

    /// Something every transcript draws with changed while the window drew (the
    /// appearance, the type scale), where no observer runs: each draws again on the
    /// next frame.
    pub(in crate::gui) fn redraw_transcripts(&self, window: &Window) {
        let views: Vec<EntityId> = self
            .chat
            .chats
            .values()
            .map(|model| model.transcript.entity_id())
            .collect();
        if views.is_empty() {
            return;
        }
        window.on_next_frame(move |_, cx| {
            for view in views {
                cx.notify(view);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A subscription standing in for GPUI's: it records the entity it observes, and
    /// that it was let go.
    struct Watch {
        id: u64,
        dropped: Rc<RefCell<Vec<u64>>>,
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.dropped.borrow_mut().push(self.id);
        }
    }

    /// Gathers the views `ids` into `observed`; the ids newly observed.
    fn gather(
        observed: &mut Observed<Watch>,
        ids: &[u64],
        dropped: &Rc<RefCell<Vec<u64>>>,
    ) -> Vec<u64> {
        let mut observing = Vec::new();
        observed.gather(ids.iter().map(|&id| (EntityId::from(id), id)), |id| {
            observing.push(id);
            Watch {
                id,
                dropped: dropped.clone(),
            }
        });
        observing
    }

    /// The views `observed` holds a subscription to.
    fn observed_ids(observed: &Observed<Watch>) -> Vec<u64> {
        let mut ids: Vec<u64> = observed
            .by_entity
            .values()
            .map(|(watch, _)| watch.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn every_rows_view_is_observed_once_including_rows_made_or_replaced_later() {
        let dropped = Rc::default();
        let mut observed = Observed::default();
        assert_eq!(gather(&mut observed, &[1, 2], &dropped), [1, 2]);
        // A row's views gathered twice (a tool card holding the same output) count once.
        assert_eq!(gather(&mut observed, &[1, 2, 2], &dropped), [] as [u64; 0]);
        assert_eq!(
            gather(&mut observed, &[1, 2, 3], &dropped),
            [3],
            "a row made later is observed, the others stay observed"
        );
        assert_eq!(
            gather(&mut observed, &[1, 4, 3], &dropped),
            [4],
            "a replaced row's new view is observed"
        );
        assert_eq!(observed_ids(&observed), [1, 3, 4]);
        assert_eq!(
            *dropped.borrow(),
            [2],
            "the replaced row's old view is let go"
        );
    }

    #[test]
    fn a_pruned_transcript_lets_go_of_every_view() {
        let dropped: Rc<RefCell<Vec<u64>>> = Rc::default();
        let mut observed = Observed::default();
        gather(&mut observed, &[1, 2, 3], &dropped);
        gather(&mut observed, &[], &dropped);
        assert!(observed_ids(&observed).is_empty(), "a reset left no rows");
        dropped.borrow_mut().sort_unstable();
        assert_eq!(*dropped.borrow(), [1, 2, 3]);
        dropped.borrow_mut().clear();
        gather(&mut observed, &[5, 6], &dropped);
        drop(observed);
        dropped.borrow_mut().sort_unstable();
        assert_eq!(
            *dropped.borrow(),
            [5, 6],
            "dropping the view drops each subscription"
        );
    }

    #[test]
    fn streamed_text_leaves_the_transcript_to_its_views() {
        let entry = || ChatEntry::Agent {
            text: "Done".into(),
        };
        for event in [
            ChatEvent::Reset {
                state: Box::default(),
            },
            ChatEvent::Entry { entry: entry() },
            ChatEvent::Replace {
                index: 0,
                entry: entry(),
            },
            ChatEvent::Status {
                status: ChatStatus::Working { since_ms: 1 },
            },
            ChatEvent::Permission { permission: None },
            ChatEvent::Queued { queued: Vec::new() },
        ] {
            assert!(changes_transcript(&event), "{event:?}");
        }
        for event in [
            ChatEvent::Text {
                index: 0,
                text: "more".into(),
            },
            ChatEvent::Title {
                title: Some("A title".into()),
            },
            ChatEvent::Usage { usage: None },
            ChatEvent::Question { question: None },
            ChatEvent::QueueHeld { held: true },
        ] {
            assert!(!changes_transcript(&event), "{event:?}");
        }
    }
}
