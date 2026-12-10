//! The sidebar and the tab strip as views of their own, drawn again only when what
//! they show changed, and the checks that let the window's draw skip work whose inputs
//! did not change.
//!
//! A cached view keeps its last drawing (pixels, hit areas, listeners) until it is
//! notified. Each view observes the window's `CompiApp` and, on every notify of it,
//! compares a stamp of what it shows with the one it saw last: a terminal's output or a
//! chat's tokens leave both stamps alone, so neither view is drawn again. Hover,
//! scrolling, glides and spinners inside a view notify that view only. A stamp hashes
//! the state its view reads (no layout, no text shaping), plus a counter bumped where
//! the view changes out of the stamp's sight: a scroll waiting for the next layout, an
//! icon arriving, a theme applied during a draw.
use super::*;
use crate::client_state::FloatingPane;
use compi_protocol::PaneContent;
use gpui::{Entity, WeakEntity};
use gpui_component::input::InputState;
use std::fmt::{self, Debug, Write as _};

/// State hashed into one number: equal state gives an equal stamp.
#[derive(Default)]
pub(super) struct Stamp(DefaultHasher);

impl Stamp {
    pub(super) fn add(&mut self, value: impl Hash) -> &mut Self {
        value.hash(&mut self.0);
        self
    }

    /// A float, by its bits.
    pub(super) fn add_f32(&mut self, value: f32) -> &mut Self {
        self.add(value.to_bits())
    }

    /// Items in no meaningful order, as a hash map gives them: any order gives the
    /// same stamp.
    pub(super) fn add_unordered<T: Hash>(
        &mut self,
        items: impl IntoIterator<Item = T>,
    ) -> &mut Self {
        let (count, sum) = items
            .into_iter()
            .fold((0_usize, 0_u64), |(count, sum), item| {
                (count + 1, sum.wrapping_add(stamp_of(item)))
            });
        self.add((count, sum))
    }

    pub(super) fn finish(&self) -> u64 {
        self.0.finish()
    }
}

/// `value` alone as a stamp.
pub(super) fn stamp_of(value: impl Hash) -> u64 {
    let mut stamp = Stamp::default();
    stamp.add(value);
    stamp.finish()
}

/// Hashes a value without `Hash` by its `Debug` form, written straight into the
/// hasher, so a field added to its type is hashed too.
pub(super) struct Debugged<'a, T: Debug>(pub(super) &'a T);

impl<T: Debug> Hash for Debugged<'_, T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let _ = write!(HashWriter(state), "{:?}", self.0);
    }
}

struct HashWriter<'a, H: Hasher>(&'a mut H);

impl<H: Hasher> fmt::Write for HashWriter<'_, H> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.write(text.as_bytes());
        Ok(())
    }
}

/// The window's cached views, and what its draw last did with the work it may skip.
pub(in crate::gui) struct Regions {
    pub(super) sidebar: Entity<SidebarView>,
    pub(super) tab_strip: Entity<TabStripView>,
    /// Counts changes of the workspace snapshot this window holds.
    pub(super) workspace: u64,
    /// Counts changes of the program status reported for terminals and chats.
    pub(super) status: u64,
    /// Sidebar changes its stamp cannot see; see `CompiApp::sidebar_stamp`.
    pub(super) sidebar_rev: u64,
    /// Tab strip changes its stamp cannot see; see `CompiApp::tab_strip_stamp`.
    pub(super) tab_rev: u64,
    pub(super) layout: LayoutPass,
    pub(super) images: ImageScan,
}

impl Regions {
    /// The sidebar's and the tab strip's views for the window's `CompiApp`, being
    /// built in `cx`; `search` is the sidebar's search, drawn inside the sidebar.
    pub(in crate::gui) fn new(
        search: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<CompiApp>,
    ) -> Self {
        let app = cx.entity();
        Self {
            sidebar: cx.new(|cx| SidebarView::new(&app, search, cx)),
            tab_strip: cx.new(|cx| TabStripView::new(&app, window, cx)),
            workspace: 0,
            status: 0,
            sidebar_rev: 0,
            tab_rev: 0,
            layout: LayoutPass::default(),
            images: ImageScan::default(),
        }
    }

    /// The sidebar changed out of its stamp's sight; see `CompiApp::sidebar_stamp`.
    pub(super) fn touch_sidebar(&mut self) {
        self.sidebar_rev += 1;
    }

    /// The tab strip changed out of its stamp's sight; see `CompiApp::tab_strip_stamp`.
    pub(super) fn touch_tab_strip(&mut self) {
        self.tab_rev += 1;
    }

    /// Something both views show changed while the window drew (the appearance, the
    /// type scale), where no observer runs: both draw again on the next frame.
    pub(super) fn redraw_views(&mut self, window: &Window) {
        self.touch_sidebar();
        self.touch_tab_strip();
        let views = [self.sidebar.entity_id(), self.tab_strip.entity_id()];
        window.on_next_frame(move |_, cx| {
            for view in views {
                cx.notify(view);
            }
        });
    }
}

/// The sidebar, drawn by `CompiApp::render_sidebar` and kept until its stamp changes.
pub(in crate::gui) struct SidebarView {
    app: WeakEntity<CompiApp>,
    /// The stamp last seen; `None` draws the sidebar on every notify of the window.
    seen: Option<u64>,
    _subscriptions: [Subscription; 2],
}

impl SidebarView {
    fn new(app: &Entity<CompiApp>, search: &Entity<InputState>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(app, |this: &mut Self, app, cx| {
            let stamp = app.read(cx).sidebar_stamp(cx);
            if stamp.is_none() || stamp != this.seen {
                this.seen = stamp;
                cx.notify();
            }
        });
        // The search is drawn inside the sidebar: its typing and caret are the
        // sidebar's to draw.
        let search = cx.observe(search, |_, _, cx| cx.notify());
        Self {
            app: app.downgrade(),
            seen: None,
            _subscriptions: [changes, search],
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn by the window's own methods, so their listeners stay the window's.
        self.app
            .update(cx, |app, cx| app.render_sidebar(window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// The tab strip's chips, drawn by `CompiApp::render_tab_chips` and kept until its
/// stamp changes. The title bar around them (window controls, pane actions, a tab's
/// drop bar) is the window's.
pub(in crate::gui) struct TabStripView {
    app: WeakEntity<CompiApp>,
    /// The stamp last seen.
    seen: Option<u64>,
    /// Chips widening in and collapsing, and the selected chip's sliding highlight.
    /// While they move, each draw asks for the next frame of this view.
    motion: motion::StripMotion<tab_groups::Chip>,
    _subscription: Subscription,
}

impl TabStripView {
    fn new(app: &Entity<CompiApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe_in(app, window, |this: &mut Self, app, window, cx| {
            let stamp = Some(app.read(cx).tab_strip_stamp(window));
            if stamp != this.seen {
                this.seen = stamp;
                cx.notify();
            }
        });
        Self {
            app: app.downgrade(),
            seen: None,
            motion: motion::StripMotion::default(),
            _subscription: changes,
        }
    }
}

impl Render for TabStripView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let motion = &mut self.motion;
        self.app
            .update(cx, |app, cx| app.render_tab_chips(motion, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// Every leaf of `node`, in reading order.
fn each_leaf<'a>(node: &'a LayoutNode, visit: &mut impl FnMut(&'a LayoutNode)) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            each_leaf(first, visit);
            each_leaf(second, visit);
        }
        leaf => visit(leaf),
    }
}

impl CompiApp {
    /// What tabs are called and what runs in their panes, as cards and chips name
    /// them: chat titles, models and drafts, page titles, terminal titles, folders and
    /// metadata captions, the pane with the keyboard (a tab's caption follows it), and
    /// whether the daemon is reachable.
    pub(super) fn names_stamp(&self, stamp: &mut Stamp) {
        for view in &self.surface_views {
            let screen = view
                .mirror
                .snapshot()
                .map(|snapshot| (&snapshot.title, &snapshot.current_directory));
            stamp.add(&view.surface_id).add(screen);
            if let Some(metadata) = self.pane_metadata(&view.surface_id) {
                stamp
                    .add(crate::metadata::caption_fields(
                        metadata,
                        &self.config.metadata,
                    ))
                    .add(crate::metadata::caption_status(
                        metadata,
                        &self.config.metadata,
                    ));
            }
        }
        stamp.add_unordered(
            self.surface_names
                .iter()
                .map(|(surface, name)| (surface, Debugged(name))),
        );
        for tab in self
            .workspace
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .flat_map(|session| &session.tabs)
        {
            each_leaf(&tab.layout, &mut |leaf| match leaf.content() {
                Some(PaneContent::Chat(chat)) => {
                    stamp
                        .add(self.thread_name(&chat.id))
                        .add(
                            self.watched_chat_model(&chat.id)
                                .map(|model| (model.value, model.name)),
                        )
                        .add(self.chat_draft(chat));
                }
                Some(PaneContent::Browser(browser)) => {
                    if let Some(pane) = leaf.leaf_pane() {
                        stamp.add(self.browser_title(pane, &browser.url));
                    }
                }
                _ => {}
            });
        }
        stamp
            .add(self.focused_pane())
            .add(self.connection_error.is_some())
            .add(Debugged(&self.config.metadata));
    }

    /// The saved projects, as the sidebar and the chips' tooltips name, order and
    /// group them.
    pub(super) fn projects_stamp(&self, stamp: &mut Stamp) {
        stamp
            .add_unordered(
                self.config
                    .projects
                    .iter()
                    .map(|(key, settings)| (key, Debugged(settings))),
            )
            .add(self.config.group_projects)
            .add(self.home_project());
    }
}

/// What decides the panes' layout: the viewport, the space beside the sidebar, the
/// grid's metrics, the selected tab's tree, zoom and floats, and each terminal's grid.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LayoutKey {
    pub(super) viewport: (f32, f32),
    pub(super) extent: f32,
    /// Cell width, line height, divider, margin and scale.
    pub(super) metrics: [f32; 5],
    /// `Regions::workspace`.
    pub(super) workspace: u64,
    pub(super) selected: Option<TabId>,
    pub(super) zoom: Option<PaneId>,
    /// A divider drag's preview tree is drawn; it changes on every move.
    pub(super) preview: bool,
    pub(super) floating: Vec<FloatingPane>,
    /// Each terminal view's pane and grid, and the one with the keyboard.
    pub(super) views: u64,
    /// Whether a tiled and a zoomed layout are held: one cleared elsewhere is computed
    /// again.
    pub(super) held: (bool, bool),
}

/// The layout pass last computed, while nothing it owes is outstanding.
#[derive(Default)]
pub(super) struct LayoutPass {
    settled: Option<LayoutKey>,
}

impl LayoutPass {
    /// Whether the layout last computed still holds for `key`: not when `force`d (the
    /// type scale changed), while a landing plays or a divider preview is drawn, or
    /// when the last pass owed a resize or a frame.
    pub(super) fn holds(&self, key: &LayoutKey, force: bool, landing: bool) -> bool {
        !force && !landing && !key.preview && self.settled.as_ref() == Some(key)
    }

    /// A pass computed the layout for `key`; `settled` when it owes nothing more.
    pub(super) fn record(&mut self, key: LayoutKey, settled: bool) {
        self.settled = settled.then_some(key);
    }
}

/// The images this window's caches hold, by identity, as one key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ImageSetKey {
    count: usize,
    mix: u64,
}

impl ImageSetKey {
    /// The key of the images at addresses `ids`, in any order.
    pub(super) fn of(ids: impl IntoIterator<Item = usize>) -> Self {
        ids.into_iter().fold(Self::default(), |key, id| Self {
            count: key.count + 1,
            mix: key.mix.wrapping_add(spread(id as u64)),
        })
    }
}

/// SplitMix64's finalizer: nearby addresses land far apart, so sums of different
/// sets do not meet.
fn spread(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// The images the sprite atlas was last told to keep.
#[derive(Default)]
pub(super) struct ImageScan {
    last: Option<(ImageSetKey, usize)>,
}

impl ImageScan {
    /// Whether the atlas entries must be matched to the caches again: the caches hold
    /// another set than at the last scan, or the `held` entries changed since.
    pub(super) fn due(&self, key: ImageSetKey, held: usize) -> bool {
        self.last != Some((key, held))
    }

    /// The caches held `key` and the atlas `held` entries after a scan.
    pub(super) fn scanned(&mut self, key: ImageSetKey, held: usize) {
        self.last = Some((key, held));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unordered_items_stamp_alike_in_any_order() {
        let stamp = |items: &[&str]| {
            let mut stamp = Stamp::default();
            stamp.add_unordered(items);
            stamp.finish()
        };
        assert_eq!(stamp(&["a", "b", "c"]), stamp(&["c", "a", "b"]));
        assert_ne!(stamp(&["a", "b"]), stamp(&["a", "b", "b"]));
        assert_ne!(stamp(&["a", "b"]), stamp(&["a", "c"]));
    }

    #[test]
    fn a_value_without_hash_stamps_by_its_debug_form() {
        // A float has no `Hash`, as an update card's progress has none.
        let card = |progress: f32| ("1.0", Some(progress));
        assert_eq!(
            stamp_of(Debugged(&card(0.5))),
            stamp_of(Debugged(&card(0.5)))
        );
        assert_ne!(
            stamp_of(Debugged(&card(0.5))),
            stamp_of(Debugged(&card(0.75)))
        );
    }

    #[test]
    fn the_atlas_is_scanned_again_only_when_the_cached_images_changed() {
        let mut scan = ImageScan::default();
        let images = ImageSetKey::of([0x1000, 0x2040, 0x3080]);
        assert!(scan.due(images, 0), "the first draw scans");
        scan.scanned(images, 3);
        assert!(!scan.due(ImageSetKey::of([0x3080, 0x1000, 0x2040]), 3));
        assert!(
            scan.due(ImageSetKey::of([0x1000, 0x2040]), 3),
            "an image left a cache"
        );
        assert!(
            scan.due(ImageSetKey::of([0x1000, 0x2040, 0x40c0]), 3),
            "another image took its place"
        );
        assert!(
            scan.due(images, 0),
            "the atlas entries were released elsewhere"
        );
    }

    fn layout_key() -> LayoutKey {
        LayoutKey {
            viewport: (1200.0, 800.0),
            extent: 320.0,
            metrics: [8.0, 16.0, 1.0, 0.0, 1.5],
            workspace: 4,
            selected: Some(TabId::from("tab")),
            zoom: None,
            preview: false,
            floating: Vec::new(),
            views: 7,
            held: (true, false),
        }
    }

    #[test]
    fn the_layout_is_kept_while_its_inputs_and_motion_are_still() {
        let mut pass = LayoutPass::default();
        assert!(
            !pass.holds(&layout_key(), false, false),
            "nothing computed yet"
        );
        pass.record(layout_key(), true);
        assert!(pass.holds(&layout_key(), false, false));
        assert!(
            !pass.holds(&layout_key(), true, false),
            "the type scale changed"
        );
        assert!(!pass.holds(&layout_key(), false, true), "a landing plays");
        for changed in [
            LayoutKey {
                viewport: (1201.0, 800.0),
                ..layout_key()
            },
            LayoutKey {
                extent: 300.0,
                ..layout_key()
            },
            LayoutKey {
                workspace: 5,
                ..layout_key()
            },
            LayoutKey {
                zoom: Some(PaneId::from("pane")),
                ..layout_key()
            },
            LayoutKey {
                views: 8,
                ..layout_key()
            },
        ] {
            assert!(!pass.holds(&changed, false, false), "{changed:?}");
        }
        let preview = LayoutKey {
            preview: true,
            ..layout_key()
        };
        pass.record(preview.clone(), true);
        assert!(
            !pass.holds(&preview, false, false),
            "a divider preview moves"
        );
        pass.record(layout_key(), false);
        assert!(
            !pass.holds(&layout_key(), false, false),
            "a pass owing a resize runs again"
        );
    }
}
