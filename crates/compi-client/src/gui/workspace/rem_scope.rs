//! Scaling a part of the window: everything sized in rems ([`ui_rems`], GPUI's spacing
//! and text helpers, GPUI Kit's components) inside [`WithRemSize`] grows with its rem.

use super::*;
use crate::config::{DEFAULT_UI_TEXT_SIZE, UiTextArea};
use gpui::{Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId};

/// `child` laid out and drawn with a rem of `rem`. A chat sizes everything in rems, so the
/// whole chat scales with its text size; the sidebar and the interface do the same with
/// theirs.
pub(in crate::gui) struct WithRemSize {
    pub(in crate::gui) rem: Pixels,
    pub(in crate::gui) child: AnyElement,
}

impl IntoElement for WithRemSize {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for WithRemSize {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let child = &mut self.child;
        let layout =
            window.with_rem_size(Some(self.rem), |window| child.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        window.with_rem_size(Some(self.rem), |window| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        window.with_rem_size(Some(self.rem), |window| child.paint(window, cx));
    }
}

impl CompiApp {
    /// How much `area` is scaled from its default size: 1 at `DEFAULT_UI_TEXT_SIZE`.
    pub(in crate::gui) fn ui_scale(&self, area: UiTextArea) -> f32 {
        self.config.ui_text_sizes.get(area) / DEFAULT_UI_TEXT_SIZE
    }

    /// `child` drawn at `area`'s size. Its root sets `ui_rems(UI_BODY_TEXT_SIZE)` as its
    /// text size, so text without a size of its own scales too.
    pub(in crate::gui) fn scaled(&self, area: UiTextArea, child: impl IntoElement) -> AnyElement {
        WithRemSize {
            rem: px(DEFAULT_REM * self.ui_scale(area)),
            child: child.into_any_element(),
        }
        .into_any_element()
    }

    /// Zoom in, out or reset (`command`) of `area`'s text size, in every window.
    pub(in crate::gui) fn step_ui_text_size(
        &mut self,
        area: UiTextArea,
        command: Command,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let size = zoom_size(
            command,
            self.config.ui_text_sizes.get(area),
            crate::config::MIN_UI_TEXT_SIZE,
            crate::config::MAX_UI_TEXT_SIZE,
        );
        if size.unwrap_or(DEFAULT_UI_TEXT_SIZE) == self.config.ui_text_sizes.get(area) {
            return;
        }
        if let Err(error) = self.config.save_ui_text_size(area, size) {
            self.global_error = Some(error);
            return;
        }
        self.broadcast_global_appearance(window, cx);
        cx.notify();
    }
}
