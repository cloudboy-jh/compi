//! Interface motion: its duration tokens and ease-out curves, a [`Tween`] any view can
//! ease a value with, wheel glides ([`WheelGlide`]) and pane landing. Nothing moves
//! while [`reduced`] (Motion is Off, or the system asks for reduced motion); every
//! curve eases out and none bounces.
//!
//! Landing: after a committed change of where panes sit (a pane drop, a float docked
//! by dragging, the Float and Dock commands) pane frames glide from where they were
//! drawn to their new rects. Only the drawn rects move: no PTY is resized while a
//! landing plays, and one resize follows as it ends.
//!
//! Wheel glides: a mouse wheel notch moves a scroller as far as it always did (its
//! lines times the line height), eased over [`wheel_glide()`] instead of in one frame.
//! A further notch heads on from where the scroller is drawn, a pointer press or a
//! keystroke stops the glide, and trackpad deltas, which already arrive frame by
//! frame, scroll directly.
use super::*;
use crate::theme::MotionPreference;
use gpui::{
    Anchor, Element, ElementId, EntityId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, MouseDownEvent, ScrollWheelEvent, Size, Subscription, canvas,
};
use gpui_component::scroll::ScrollbarHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Every motion duration for one [`MotionPreference`]. Views read them through the
/// token functions ([`press`], [`overlay_in`], …), which follow the current setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gui) struct Tokens {
    /// A control's hover tint fading in and out.
    pub(in crate::gui) hover: Duration,
    /// Press feedback: a control's press tint, a dragged card lifting, the focus line
    /// growing, a switch's knob sliding.
    pub(in crate::gui) press: Duration,
    /// An overlay or popover (menus, pickers, the palette, tooltips) opening.
    pub(in crate::gui) overlay_in: Duration,
    /// An overlay or popover closing.
    pub(in crate::gui) overlay_out: Duration,
    /// A panel (Settings, a dialog, a Settings section) opening.
    pub(in crate::gui) panel_in: Duration,
    /// A panel closing.
    pub(in crate::gui) panel_out: Duration,
    /// A toast sliding in from the side.
    pub(in crate::gui) toast_in: Duration,
    /// A toast fading out, dismissed or expired.
    pub(in crate::gui) toast_out: Duration,
    /// Layout changing: panes landing, splitting, closing, a group folding.
    pub(in crate::gui) layout: Duration,
    /// One wheel notch's glide.
    pub(in crate::gui) wheel_glide: Duration,
    /// Streamed text fading in.
    pub(in crate::gui) stream_fade: Duration,
}

const fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// The durations `motion` plays at. Off keeps Subtle's numbers: nothing plays then,
/// as [`reduced`] snaps every transition.
pub(in crate::gui) const fn tokens(motion: MotionPreference) -> Tokens {
    match motion {
        MotionPreference::Smooth => Tokens {
            hover: ms(150),
            press: ms(150),
            overlay_in: ms(180),
            overlay_out: ms(140),
            panel_in: ms(240),
            panel_out: ms(180),
            toast_in: ms(280),
            toast_out: ms(200),
            layout: ms(300),
            wheel_glide: ms(200),
            stream_fade: ms(400),
        },
        MotionPreference::Subtle | MotionPreference::Off => Tokens {
            hover: ms(100),
            press: ms(150),
            overlay_in: ms(120),
            overlay_out: ms(90),
            panel_in: ms(180),
            panel_out: ms(120),
            toast_in: ms(200),
            toast_out: ms(150),
            layout: ms(220),
            wheel_glide: ms(150),
            stream_fade: ms(300),
        },
    }
}

/// A committed change whose layout has not appeared by then lands without motion.
const ARM_TIMEOUT: Duration = Duration::from_secs(2);

/// Settings → Appearance → Motion, as [`preference_index`] numbers it.
static MOTION: AtomicU8 = AtomicU8::new(preference_index(MotionPreference::Smooth));

const fn preference_index(motion: MotionPreference) -> u8 {
    match motion {
        MotionPreference::Off => 0,
        MotionPreference::Subtle => 1,
        MotionPreference::Smooth => 2,
    }
}

/// Records Settings → Appearance → Motion for [`reduced`] and the duration tokens,
/// and tells GPUI and Kit (their springs) whether motion is reduced.
pub(in crate::gui) fn set_motion(motion: MotionPreference, cx: &mut App) {
    MOTION.store(preference_index(motion), Ordering::Relaxed);
    cx.set_reduce_motion(reduced());
}

/// The Motion setting.
pub(in crate::gui) fn preference() -> MotionPreference {
    match MOTION.load(Ordering::Relaxed) {
        0 => MotionPreference::Off,
        1 => MotionPreference::Subtle,
        _ => MotionPreference::Smooth,
    }
}

/// The durations the current Motion setting plays at.
pub(in crate::gui) fn current() -> Tokens {
    tokens(preference())
}

/// See [`Tokens::press`].
pub(in crate::gui) fn press() -> Duration {
    current().press
}
/// See [`Tokens::overlay_in`].
pub(in crate::gui) fn overlay_in() -> Duration {
    current().overlay_in
}
/// See [`Tokens::overlay_out`].
pub(in crate::gui) fn overlay_out() -> Duration {
    current().overlay_out
}
/// See [`Tokens::panel_out`].
pub(in crate::gui) fn panel_out() -> Duration {
    current().panel_out
}
/// See [`Tokens::layout`].
pub(in crate::gui) fn layout() -> Duration {
    current().layout
}
/// See [`Tokens::wheel_glide`].
pub(in crate::gui) fn wheel_glide() -> Duration {
    current().wheel_glide
}
/// See [`Tokens::stream_fade`].
pub(in crate::gui) fn stream_fade() -> Duration {
    current().stream_fade
}

/// No transition plays: Motion is Off, or the system asks for reduced motion.
pub(in crate::gui) fn reduced() -> bool {
    preference() == MotionPreference::Off || *focus::REDUCED_MOTION
}

/// Ease-out cubic: `t` (0 to 1) to progress, fast at first and settling gently.
pub(in crate::gui) fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Ease-out quint (as GPUI's `ease_out_quint`): steeper at first than cubic.
pub(in crate::gui) fn ease_out_quint(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(5)
}

/// A value easing from one number to another over a duration. It is exactly `from`
/// as it starts and exactly its target once the duration has passed; a retarget heads
/// on from wherever it is, so it never jumps. With [`reduced`] motion it is at its
/// target at once.
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct Tween {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    ease: fn(f32) -> f32,
}

impl Tween {
    /// At rest at `value`; its moves take `duration` along `ease`.
    pub(in crate::gui) fn new(value: f32, duration: Duration, ease: fn(f32) -> f32) -> Self {
        Self {
            from: value,
            to: value,
            started: Instant::now(),
            duration,
            ease,
        }
    }

    /// The value at `now`: `from` at the start, the target from the duration on.
    pub(in crate::gui) fn value_at(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        if self.from == self.to || elapsed >= self.duration {
            return self.to;
        }
        let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        self.from + (self.to - self.from) * (self.ease)(t)
    }

    /// Where it is heading.
    pub(in crate::gui) fn target(&self) -> f32 {
        self.to
    }

    /// Moves from `from` to `to`, starting at `now`; `snap` puts it at `to` at once.
    pub(in crate::gui) fn start_at(&mut self, from: f32, to: f32, now: Instant, snap: bool) {
        self.from = if snap { to } else { from };
        self.to = to;
        self.started = now;
    }

    /// Heads for `to` from where it is at `now`; `snap` puts it there at once.
    fn retarget_at(&mut self, to: f32, now: Instant, snap: bool) {
        self.start_at(self.value_at(now), to, now, snap);
    }
}

#[expect(
    dead_code,
    reason = "the shared tween API views adopt as their motion lands"
)]
impl Tween {
    /// Moves from `from` to `to`, starting now.
    pub(in crate::gui) fn start(&mut self, from: f32, to: f32) {
        self.start_at(from, to, Instant::now(), reduced());
    }

    /// Heads for `to` from where it is now.
    pub(in crate::gui) fn retarget(&mut self, to: f32) {
        self.retarget_at(to, Instant::now(), reduced());
    }

    /// It has reached its target by `now`.
    pub(in crate::gui) fn finished(&self, now: Instant) -> bool {
        self.value_at(now) == self.to
    }

    /// The value for the frame being drawn. While it is still moving this asks for
    /// another frame of the view being drawn, so call it while rendering that view.
    pub(in crate::gui) fn value(&self, window: &Window) -> f32 {
        let value = self.value_at(Instant::now());
        if value != self.to {
            window.request_animation_frame();
        }
        value
    }
}

/// How long something takes to show and to go: a kind of motion whose durations
/// follow the current Motion setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gui) enum RevealTiming {
    /// A hover tint.
    Hover,
    /// A press tint, a switch's knob, a check mark.
    Press,
    Overlay,
    Panel,
    Toast,
    Room,
}

impl RevealTiming {
    /// How long it takes to show at `tokens`.
    pub(in crate::gui) const fn enter_at(self, tokens: Tokens) -> Duration {
        match self {
            Self::Hover => tokens.hover,
            Self::Press => tokens.press,
            Self::Overlay => tokens.overlay_in,
            Self::Panel => tokens.panel_in,
            Self::Toast => tokens.toast_in,
            Self::Room => tokens.layout,
        }
    }

    /// How long it takes to go at `tokens`.
    pub(in crate::gui) const fn exit_at(self, tokens: Tokens) -> Duration {
        match self {
            Self::Hover => tokens.hover,
            Self::Press => tokens.press,
            Self::Overlay => tokens.overlay_out,
            Self::Panel => tokens.panel_out,
            Self::Toast => tokens.toast_out,
            Self::Room => tokens.layout,
        }
    }

    /// How long it takes to show now.
    pub(in crate::gui) fn enter(self) -> Duration {
        self.enter_at(current())
    }

    /// How long it takes to go now.
    pub(in crate::gui) fn exit(self) -> Duration {
        self.exit_at(current())
    }
}

/// A control's hover tint.
pub(in crate::gui) const HOVER: RevealTiming = RevealTiming::Hover;
/// A control's press tint, a switch's knob and a check mark.
pub(in crate::gui) const PRESS: RevealTiming = RevealTiming::Press;
/// Menus, pickers, popovers, tooltips and the palette.
pub(in crate::gui) const OVERLAY: RevealTiming = RevealTiming::Overlay;
/// Dialogs, Settings and its sections.
pub(in crate::gui) const PANEL: RevealTiming = RevealTiming::Panel;
/// A toast's slide and fade.
pub(in crate::gui) const TOAST: RevealTiming = RevealTiming::Toast;
/// The room something takes opening and closing (a toast in its stack, a Settings
/// group), so what follows glides to its new place.
pub(in crate::gui) const ROOM: RevealTiming = RevealTiming::Room;

/// How far something that comes and goes is shown: 0 hidden, 1 shown, easing out each
/// way. An entrance's clock starts at the frame after the one that asked for it, once
/// that frame is on screen, so a slow first frame (a heavy overlay's) still shows the
/// whole entrance; an exit starts at once from wherever it is. With [`reduced`] motion
/// it is shown and gone at once.
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct Reveal {
    progress: Tween,
    timing: RevealTiming,
    shown: bool,
    /// An entrance asked for in a frame not yet on screen.
    waiting: bool,
}

impl Reveal {
    /// Hidden until a frame shows it.
    pub(in crate::gui) fn hidden(timing: RevealTiming) -> Self {
        Self {
            progress: Tween::new(0.0, timing.enter(), ease_out_cubic),
            timing,
            shown: false,
            waiting: false,
        }
    }

    /// At rest, shown or hidden as `shown` says: something whose first frame should
    /// not play an entrance (a switch drawn on).
    pub(in crate::gui) fn at(shown: bool, timing: RevealTiming) -> Self {
        Self {
            progress: Tween::new(
                if shown { 1.0 } else { 0.0 },
                timing.enter(),
                ease_out_cubic,
            ),
            timing,
            shown,
            waiting: false,
        }
    }

    /// The progress for a frame drawn at `now` while its owner shows it (`shown`) or
    /// not; `snap` goes straight to the end.
    pub(in crate::gui) fn frame_at(&mut self, shown: bool, now: Instant, snap: bool) -> f32 {
        let at = self.progress.value_at(now);
        if shown != self.shown {
            self.shown = shown;
            let (to, duration) = if shown {
                (1.0, self.timing.enter())
            } else {
                (0.0, self.timing.exit())
            };
            self.progress = Tween::new(at, duration, ease_out_cubic);
            self.waiting = shown && !snap;
            if !self.waiting {
                self.progress.start_at(at, to, now, snap);
            }
        } else if self.waiting {
            self.waiting = false;
            self.progress.start_at(at, 1.0, now, snap);
        }
        self.progress.value_at(now)
    }

    /// It moves, or waits to, after `now`: another frame is needed.
    pub(in crate::gui) fn moving_at(&self, now: Instant) -> bool {
        self.waiting || self.progress.value_at(now) != self.progress.target()
    }

    /// Still drawn at `now`: shown, or not yet faded out.
    pub(in crate::gui) fn visible_at(&self, now: Instant) -> bool {
        self.shown || self.progress.value_at(now) > 0.0
    }

    /// [`Reveal::frame_at`] for the frame being drawn, asking for the next frame while
    /// it moves; call it while rendering the view it belongs to.
    pub(in crate::gui) fn frame(&mut self, shown: bool, window: &Window) -> f32 {
        let now = Instant::now();
        let progress = self.frame_at(shown, now, reduced());
        if self.moving_at(now) {
            window.request_animation_frame();
        }
        progress
    }
}

/// How strongly a control shows its hover and press tints, each 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::gui) struct Tint {
    pub(in crate::gui) hover: f32,
    pub(in crate::gui) press: f32,
}

impl Tint {
    /// `rest` tinted toward `hover` as far as it is hovered, then toward `pressed` as
    /// far as it is pressed; packed `0xTTRRGGBB` colors.
    pub(in crate::gui) fn mix(self, rest: u32, hover: u32, pressed: u32) -> u32 {
        fade_rgb(fade_rgb(rest, hover, self.hover), pressed, self.press)
    }
}

/// `from` toward `to` by `amount`, packed `0xTTRRGGBB`. A fully transparent end takes
/// the other's hue, so a tint fading in from nothing does not pass through black.
pub(in crate::gui) fn fade_rgb(from: u32, to: u32, amount: f32) -> u32 {
    const CLEAR: u32 = 0xff00_0000;
    const RGB: u32 = 0x00ff_ffff;
    let from = if from & CLEAR == CLEAR {
        CLEAR | (to & RGB)
    } else {
        from
    };
    let to = if to & CLEAR == CLEAR {
        CLEAR | (from & RGB)
    } else {
        to
    };
    crate::color_math::blend_rgb(from, to, amount)
}

/// The most a hover or press tint moves in one frame: a 60 Hz frame's time. A frame
/// that is slow to draw (GPUI redraws every view, uncached, as a tooltip shows or
/// hides, which happens as the pointer crosses from one row to the next) then holds
/// the tint back instead of skipping the frames it took.
const LONGEST_TINT_STEP: Duration = Duration::from_micros(16_667);

/// A control's hover and press tints fading in and out: GPUI's `.hover()` and
/// `.active()` swap styles at once, so controls that fade keep one of these per
/// element (see `controls::hover_fade`). The hover tint takes [`HOVER`]'s time and
/// the press tint [`PRESS`]'s, each heading on from where it is when the pointer
/// changes its mind; with [`reduced`] motion both snap. While they move they keep
/// their own clock, which a frame moves by at most [`LONGEST_TINT_STEP`].
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct HoverFade {
    hovered: bool,
    pressed: bool,
    hover: Reveal,
    press: Reveal,
    /// While a tint moves: the time on its clock and the time it was read at.
    clock: Option<(Instant, Instant)>,
}

impl Default for HoverFade {
    fn default() -> Self {
        Self {
            hovered: false,
            pressed: false,
            hover: Reveal::hidden(HOVER),
            press: Reveal::hidden(PRESS),
            clock: None,
        }
    }
}

impl HoverFade {
    /// The pointer came over the element or left it. Returns whether that changed
    /// anything, so the owner knows to draw again.
    pub(in crate::gui) fn set_hovered(&mut self, hovered: bool) -> bool {
        std::mem::replace(&mut self.hovered, hovered) != hovered
    }

    /// The primary button went down on the element, or came up anywhere.
    pub(in crate::gui) fn set_pressed(&mut self, pressed: bool) -> bool {
        std::mem::replace(&mut self.pressed, pressed) != pressed
    }

    /// The tints for a frame drawn at `now` on the tints' clock; `snap` goes straight
    /// to the end.
    pub(in crate::gui) fn tint_at(&mut self, now: Instant, snap: bool) -> Tint {
        Tint {
            hover: self.hover.frame_at(self.hovered, now, snap),
            press: self.press.frame_at(self.pressed, now, snap),
        }
    }

    /// A tint moves, or waits to, after `now` on the tints' clock.
    pub(in crate::gui) fn moving_at(&self, now: Instant) -> bool {
        self.hover.moving_at(now) || self.press.moving_at(now)
    }

    /// The tints for a frame drawn at `real` time, and whether another frame is
    /// needed. The clock follows real time but moves at most [`LONGEST_TINT_STEP`]
    /// a frame while a tint moves; at rest it lets go, to start from real time again.
    pub(in crate::gui) fn frame_at(&mut self, real: Instant, snap: bool) -> (Tint, bool) {
        let now = match self.clock {
            Some((at, read)) => at + real.saturating_duration_since(read).min(LONGEST_TINT_STEP),
            None => real,
        };
        let tint = self.tint_at(now, snap);
        let moving = self.moving_at(now);
        self.clock = moving.then_some((now, real));
        (tint, moving)
    }

    /// [`HoverFade::frame_at`] for the frame being drawn, asking for the next frame
    /// only while a tint moves.
    pub(in crate::gui) fn tint(&mut self, window: &Window) -> Tint {
        let (tint, moving) = self.frame_at(Instant::now(), reduced());
        if moving {
            window.request_animation_frame();
        }
        tint
    }
}

/// The scale an overlay grows from as it opens and shrinks to as it closes.
const GROW_FROM: f32 = 0.98;

/// Where an overlay meeting its trigger at its `anchor` corner sits against its resting
/// place at `progress`. GPUI cannot scale a subtree, so the overlay moves as its centre
/// would under a scale from [`GROW_FROM`] about that corner: toward it by up to 1% of
/// its size.
pub(in crate::gui) fn grow_offset(
    anchor: Anchor,
    size: Size<Pixels>,
    progress: f32,
) -> Point<Pixels> {
    let shrink = (1.0 - GROW_FROM) * (1.0 - progress.clamp(0.0, 1.0)) / 2.0;
    let (x, y) = match anchor {
        Anchor::TopLeft => (-1.0, -1.0),
        Anchor::TopCenter => (0.0, -1.0),
        Anchor::TopRight => (1.0, -1.0),
        Anchor::BottomLeft => (-1.0, 1.0),
        Anchor::BottomCenter => (0.0, 1.0),
        Anchor::BottomRight => (1.0, 1.0),
        Anchor::LeftCenter => (-1.0, 0.0),
        Anchor::RightCenter => (1.0, 0.0),
    };
    point(size.width * (x * shrink), size.height * (y * shrink))
}

/// What a [`reveal`] draws its child with this frame.
#[derive(Clone, Copy, Debug)]
pub(in crate::gui) struct RevealFrame {
    /// 0 hidden to 1 shown.
    pub(in crate::gui) progress: f32,
    /// It is going rather than coming.
    pub(in crate::gui) closing: bool,
    /// Its size when last drawn; none before its first frame.
    pub(in crate::gui) size: Option<Size<Pixels>>,
}

type RevealStyle<E> = Box<dyn FnOnce(E, RevealFrame) -> AnyElement>;

/// See [`reveal`].
pub(in crate::gui) struct RevealElement<E> {
    id: ElementId,
    shown: bool,
    timing: RevealTiming,
    /// A new id starts at rest where `shown` puts it rather than coming in.
    settled: bool,
    /// A new id starts shown and plays its exit from there.
    leaving: bool,
    child: Option<(E, RevealStyle<E>)>,
}

/// `child`, shown while `shown`, drawn each frame by `style` at its [`RevealFrame`]. Its
/// [`Reveal`] lives with `id`: a new id comes in afresh (unless
/// [`RevealElement::settled`]), and an owner keeps it drawn, not shown, until its exit
/// has played.
pub(in crate::gui) fn reveal<E: IntoElement + 'static>(
    id: impl Into<ElementId>,
    shown: bool,
    timing: RevealTiming,
    child: E,
    style: impl FnOnce(E, RevealFrame) -> AnyElement + 'static,
) -> RevealElement<E> {
    RevealElement {
        id: id.into(),
        shown,
        timing,
        settled: false,
        leaving: false,
        child: Some((child, Box::new(style))),
    }
}

impl<E> RevealElement<E> {
    /// While `settled`, a new id starts at rest, shown or not, instead of playing its
    /// entrance: something already on screen that only its later changes animate.
    pub(in crate::gui) fn settled(mut self, settled: bool) -> Self {
        self.settled = settled;
        self
    }

    /// A new id starts shown and goes from there: something just taken off screen,
    /// drawn again under an id of its own as it leaves.
    pub(in crate::gui) fn leaving(mut self) -> Self {
        self.leaving = true;
        self
    }

    /// A new id's [`Reveal`].
    fn fresh(&self) -> Reveal {
        if self.leaving {
            Reveal::at(true, self.timing)
        } else if self.settled {
            Reveal::at(self.shown, self.timing)
        } else {
            Reveal::hidden(self.timing)
        }
    }
}

struct RevealState {
    reveal: Reveal,
    size: Option<Size<Pixels>>,
}

impl<E: IntoElement + 'static> Element for RevealElement<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let shown = self.shown;
        let fresh = self.fresh();
        let frame = window.with_element_state(
            id.expect("a reveal has an id"),
            |state: Option<RevealState>, window| {
                let mut state = state.unwrap_or(RevealState {
                    reveal: fresh,
                    size: None,
                });
                let progress = state.reveal.frame(shown, window);
                let frame = RevealFrame {
                    progress,
                    closing: !shown,
                    size: state.size,
                };
                (frame, state)
            },
        );
        let (child, style) = self.child.take().expect("laid out once per frame");
        let mut element = style(child, frame);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        let fresh = self.fresh();
        window.with_element_state(
            id.expect("a reveal has an id"),
            |state: Option<RevealState>, _| {
                let mut state = state.unwrap_or(RevealState {
                    reveal: fresh,
                    size: None,
                });
                state.size = Some(bounds.size);
                ((), state)
            },
        );
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

impl<E: IntoElement + 'static> IntoElement for RevealElement<E> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// How far a glide has come and where it is heading, in a scroller's offset units
/// (positive toward the top), counted from where it last came to rest.
#[derive(Clone, Copy, Debug)]
struct Glide {
    tween: Tween,
    /// What the scroller has been moved so far.
    applied: f32,
}

impl Default for Glide {
    fn default() -> Self {
        Self {
            tween: Tween::new(0.0, wheel_glide(), ease_out_cubic),
            applied: 0.0,
        }
    }
}

impl Glide {
    /// It has further to go.
    fn moving(&self) -> bool {
        self.applied != self.tween.target()
    }

    /// Heads `by` further than it was going, easing afresh from where the scroller is
    /// drawn. `room` is how far the scroller can move from there each way (`(down,
    /// up)`, as offsets: negative and positive); the glide stops at that edge instead.
    /// `snap` arrives at once. Returns whether it now has further to go.
    fn push(&mut self, by: f32, room: (f32, f32), now: Instant, snap: bool) -> bool {
        if !self.moving() {
            *self = Self::default();
        }
        let remaining = self.tween.target() - self.applied + by;
        let bounded = remaining.clamp(room.0.min(0.0), room.1.max(0.0));
        let to = if bounded == remaining {
            self.tween.target() + by
        } else {
            self.applied + bounded
        };
        self.tween.start_at(self.applied, to, now, snap);
        self.moving()
    }

    /// How far to move the scroller for a frame drawn at `now`.
    fn step(&mut self, now: Instant) -> f32 {
        let value = self.tween.value_at(now);
        let by = value - self.applied;
        self.applied = value;
        by
    }

    /// Comes to rest where the scroller is drawn.
    fn stop(&mut self) {
        self.tween.retarget_at(self.applied, Instant::now(), true);
    }
}

/// Where `handle`'s scroller is (its vertical offset, 0 or below) and how far down it
/// can go (`max`, 0 or above), as GPUI's `ScrollableMask` reads them.
fn scroll_room(handle: &impl ScrollbarHandle) -> (f32, f32) {
    let max =
        f32::from(handle.content_size().height - handle.viewport_bounds().size.height).max(0.0);
    (f32::from(handle.offset().y).clamp(-max, 0.0), max)
}

/// Moves `handle`'s scroller `by` within its bounds; false when it is already at that
/// edge.
fn scroll_handle_by(handle: &impl ScrollbarHandle, by: f32) -> bool {
    let (offset, max) = scroll_room(handle);
    let moved = (offset + by).clamp(-max, 0.0);
    if moved == offset {
        return false;
    }
    handle.set_offset(point(handle.offset().x, px(moved)));
    true
}

/// Eases a scroller's wheel notches and asked-for glides. Clones share one glide, so
/// keep it beside the scroller's handle and draw [`WheelGlide::element`] over the
/// scroller.
#[derive(Clone, Default)]
pub(in crate::gui) struct WheelGlide(Rc<RefCell<GlideState>>);

/// What runs once a glide arrives.
type Arrived = Box<dyn FnOnce(&mut App)>;

#[derive(Default)]
struct GlideState {
    glide: Glide,
    /// The view that draws the scroller, redrawn on each frame of a glide.
    view: Option<EntityId>,
    /// The frames on their way that move the glide.
    frames: FrameChain,
    /// Stops the glide at the next keystroke, while it plays.
    keys: Option<Subscription>,
    /// Runs once the glide arrives, unless it is stopped first.
    arrived: Option<Arrived>,
}

/// How long a glide waits for the frame it asked for before it takes the frame as lost.
/// GPUI drops a window's next-frame callbacks when a frame request reaches the window
/// while the app is busy (a message pumped from inside an event handler, as when a
/// click brings the window back to the front); an inactive window still gets a frame
/// every 33 ms.
const LOST_FRAME: Duration = Duration::from_millis(250);

/// The chain of next-frame callbacks driving a glide, one frame asking for the next. A
/// chain whose frame was lost is replaced, and a frame of a replaced chain does nothing,
/// so a lost frame cannot leave the glide waiting for good.
#[derive(Default)]
struct FrameChain {
    /// The chain driving the glide and when it last asked for a frame.
    live: Option<(u64, Instant)>,
    last: u64,
}

impl FrameChain {
    /// A new chain to drive the glide from `now`, unless the live one asked for a frame
    /// less than [`LOST_FRAME`] ago.
    fn start(&mut self, now: Instant) -> Option<u64> {
        if self
            .live
            .is_some_and(|(_, asked)| now.saturating_duration_since(asked) < LOST_FRAME)
        {
            return None;
        }
        self.last += 1;
        self.live = Some((self.last, now));
        Some(self.last)
    }

    /// Chain `chain` still drives the glide.
    fn drives(&self, chain: u64) -> bool {
        self.live.is_some_and(|(live, _)| live == chain)
    }

    /// Chain `chain` asks for another frame at `now`.
    fn asked(&mut self, chain: u64, now: Instant) {
        if let Some((live, asked)) = &mut self.live
            && *live == chain
        {
            *asked = now;
        }
    }

    /// No chain drives the glide: it arrived or was stopped.
    fn end(&mut self) {
        self.live = None;
    }
}

impl WheelGlide {
    /// An element over the scroller (place it in a parent that does not scroll, so it
    /// covers the scroller's viewport, and before any `ScrollableMask` for the same
    /// scroller): it turns line wheel notches over it into glides of `handle`.
    pub(in crate::gui) fn element<H: ScrollbarHandle + Clone>(&self, handle: &H) -> AnyElement {
        let glide = self.clone();
        let handle = handle.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| glide.listen(hitbox, handle, window),
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Glides `handle`'s scroller `distance` down (up when negative), stopping at its
    /// edges.
    pub(in crate::gui) fn glide_by<H: ScrollbarHandle + Clone>(
        &self,
        handle: &H,
        distance: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.start(handle, -f32::from(distance), None, window, cx);
    }

    /// Glides `handle`'s scroller to its bottom, then runs `arrived`; a stopped glide
    /// does not run it. With nowhere to go, `arrived` runs at once.
    pub(in crate::gui) fn glide_to_end<H: ScrollbarHandle + Clone>(
        &self,
        handle: &H,
        arrived: impl FnOnce(&mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.stop();
        let (offset, max) = scroll_room(handle);
        self.start(handle, -max - offset, Some(Box::new(arrived)), window, cx);
    }

    /// A glide is on its way: the scroller has further to go.
    pub(in crate::gui) fn moving(&self) -> bool {
        self.0.borrow().glide.moving()
    }

    /// Stops the glide where the scroller is drawn.
    pub(in crate::gui) fn stop(&self) {
        let keys = {
            let mut state = self.0.borrow_mut();
            state.glide.stop();
            state.arrived = None;
            state.keys.take()
        };
        drop(keys);
    }

    /// Registers this frame's listeners: a press anywhere stops the glide; a line
    /// wheel notch over `hitbox` glides `handle` and goes no further.
    fn listen<H: ScrollbarHandle + Clone>(&self, hitbox: Hitbox, handle: H, window: &mut Window) {
        self.0.borrow_mut().view = Some(window.current_view());
        let line_height = window.line_height();
        let pressed = self.clone();
        window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
            if phase.capture() {
                pressed.stop();
            }
        });
        let glide = self.clone();
        // In the capture phase, so it runs before the scroller's own wheel handling
        // (a `ScrollableMask`'s, also in the capture phase but drawn later, or a div's).
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if !phase.capture() || !hitbox.should_handle_scroll(window) {
                return;
            }
            if event.delta.precise() || reduced() {
                glide.stop();
                return;
            }
            let delta = event.delta.pixel_delta(line_height);
            if delta.y == px(0.0) || delta.x.abs() > delta.y.abs() {
                return;
            }
            if glide.start(&handle, f32::from(delta.y), None, window, cx) {
                cx.stop_propagation();
            }
        });
    }

    /// Heads `by` further (as an offset: positive toward the top) from where the
    /// scroller is drawn, then runs `arrived`. False when there is no room that way:
    /// the glide stops where it is and `arrived` runs at once.
    fn start<H: ScrollbarHandle + Clone>(
        &self,
        handle: &H,
        by: f32,
        arrived: Option<Arrived>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let (offset, max) = scroll_room(handle);
        let snap = reduced();
        let mut state = self.0.borrow_mut();
        if !state
            .glide
            .push(by, (-max - offset, -offset), Instant::now(), snap)
        {
            let keys = state.keys.take();
            state.arrived = None;
            drop(state);
            drop(keys);
            if let Some(arrived) = arrived {
                arrived(cx);
            }
            return false;
        }
        state.arrived = arrived;
        if snap {
            drop(state);
            self.advance(handle, window, cx);
            return true;
        }
        if state.keys.is_none() {
            let glide = Rc::downgrade(&self.0);
            state.keys = Some(cx.intercept_keystrokes(move |_, _, _| {
                if let Some(glide) = glide.upgrade() {
                    WheelGlide(glide).stop();
                }
            }));
        }
        if let Some(chain) = state.frames.start(Instant::now()) {
            drop(state);
            self.schedule(chain, handle.clone(), window);
        }
        true
    }

    /// Moves the scroller on each frame until the glide arrives or is stopped. A frame of
    /// a chain replaced since (its frame was taken as lost) does nothing.
    fn schedule<H: ScrollbarHandle + Clone>(&self, chain: u64, handle: H, window: &Window) {
        let glide = self.clone();
        window.on_next_frame(move |window, cx| {
            if !glide.0.borrow().frames.drives(chain) {
                return;
            }
            if glide.advance(&handle, window, cx) {
                glide.0.borrow_mut().frames.asked(chain, Instant::now());
                glide.schedule(chain, handle, window);
            }
        });
    }

    /// One frame of the glide: moves the scroller by its share and redraws it. Returns
    /// whether the glide goes on; at an edge it ends there.
    fn advance<H: ScrollbarHandle>(&self, handle: &H, window: &mut Window, cx: &mut App) -> bool {
        let mut state = self.0.borrow_mut();
        let by = state.glide.step(Instant::now());
        let blocked = by != 0.0 && !scroll_handle_by(handle, by);
        if by != 0.0 {
            match state.view {
                Some(view) => cx.notify(view),
                None => window.refresh(),
            }
        }
        if state.glide.moving() && !blocked {
            return true;
        }
        state.glide.stop();
        state.frames.end();
        let keys = state.keys.take();
        let arrived = state.arrived.take();
        drop(state);
        drop(keys);
        if let Some(arrived) = arrived {
            arrived(cx);
        }
        false
    }
}

#[derive(Default)]
pub(in crate::gui) struct PaneMotion {
    /// A committed change waiting for its layout: when it was committed, and each
    /// visible pane's drawn rect at that moment.
    armed: Option<(Instant, HashMap<PaneId, layout::Rect>)>,
    landing: Option<Landing>,
    /// The shown tab, its effective tree and its zoomed pane as last laid out.
    shown: Option<(TabId, LayoutNode, Option<PaneId>)>,
    /// The sidebar's drawn extent while it opens, closes or resets width.
    sidebar: Option<Tween>,
}

struct Landing {
    from: HashMap<PaneId, layout::Rect>,
    /// Panes gone from the layout, each collapsing from where it was drawn into the
    /// edge it shared with the neighbour taking its room.
    exits: Vec<(layout::Rect, layout::Rect)>,
    started: Instant,
}

/// What `PaneMotion::advance` found for this layout pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MotionStep {
    /// Nothing is moving.
    Still,
    /// Drawn rects are interpolated; PTY resizes wait.
    Landing,
    /// A landing has just finished: resize now.
    Landed,
}

/// Ease-out quint progress `elapsed` into a landing: exactly 0 at the start and 1
/// from `layout()` on.
fn landing_progress(elapsed: Duration) -> f32 {
    if elapsed >= layout() {
        return 1.0;
    }
    ease_out_quint(elapsed.as_secs_f32() / layout().as_secs_f32())
}

/// Gives each pane in `targets` that was not drawn at the commit a rect to grow from:
/// a pane split off another starts as a sliver at the far edge of the rect its source
/// filled and widens back toward the split edge as its source narrows, so the two
/// share the room without a gap or overlap. Panes from nowhere appear at their target.
fn add_entrances(
    from: &mut HashMap<PaneId, layout::Rect>,
    targets: &HashMap<PaneId, layout::Rect>,
) {
    let entrances: Vec<_> = targets
        .iter()
        .filter(|(pane, _)| !from.contains_key(*pane))
        .filter_map(|(pane, target)| {
            let source = from
                .values()
                .filter(|rect| contains(**rect, *target))
                .min_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))?;
            Some((pane.clone(), entrance(*source, *target)))
        })
        .collect();
    from.extend(entrances);
}

/// Allowance for rounding where rects are compared.
const EDGE_SLOP: f32 = 1.0;

fn contains(outer: layout::Rect, inner: layout::Rect) -> bool {
    inner.x >= outer.x - EDGE_SLOP
        && inner.y >= outer.y - EDGE_SLOP
        && inner.x + inner.width <= outer.x + outer.width + EDGE_SLOP
        && inner.y + inner.height <= outer.y + outer.height + EDGE_SLOP
}

/// Where a pane split off `source` toward `target` starts: zero thickness at the
/// edge of `target` it shares with `source`'s outer edge.
fn entrance(source: layout::Rect, target: layout::Rect) -> layout::Rect {
    let mut start = target;
    if target.width < source.width - EDGE_SLOP {
        if (target.x + target.width - (source.x + source.width)).abs() <= EDGE_SLOP {
            start.x = target.x + target.width;
        }
        start.width = 0.0;
    } else if target.height < source.height - EDGE_SLOP {
        if (target.y + target.height - (source.y + source.height)).abs() <= EDGE_SLOP {
            start.y = target.y + target.height;
        }
        start.height = 0.0;
    }
    start
}

/// The way each pane drawn at the commit (`from`) but gone from `targets` leaves:
/// from its drawn rect to a sliver at its outer edge, the mirror of a split, so the
/// neighbour that takes its room widens into it without a gap. A pane no neighbour
/// takes the room of just goes.
fn exits(
    from: &HashMap<PaneId, layout::Rect>,
    targets: &HashMap<PaneId, layout::Rect>,
) -> Vec<(layout::Rect, layout::Rect)> {
    from.iter()
        .filter(|(pane, _)| !targets.contains_key(*pane))
        .filter_map(|(_, gone)| {
            let heir = targets
                .values()
                .filter(|rect| contains(**rect, *gone))
                .min_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))?;
            Some((*gone, entrance(*heir, *gone)))
        })
        .collect()
}

impl PaneMotion {
    /// A change was committed with panes drawn at `drawn`. With reduced motion
    /// nothing is remembered, so the change shows at once.
    fn arm(&mut self, drawn: HashMap<PaneId, layout::Rect>, now: Instant, reduced: bool) {
        self.armed = (!reduced).then_some((now, drawn));
    }

    /// One layout pass. `rects` gives the new target rects and is called only
    /// while a change is armed; a landing starts once they differ from the drawn
    /// rects remembered at the commit.
    pub(super) fn advance(
        &mut self,
        rects: impl FnOnce() -> HashMap<PaneId, layout::Rect>,
        now: Instant,
    ) -> MotionStep {
        if let Some((committed, drawn)) = &self.armed {
            if now.saturating_duration_since(*committed) >= ARM_TIMEOUT {
                self.armed = None;
            } else {
                let targets = rects();
                if targets != *drawn
                    && let Some((_, mut from)) = self.armed.take()
                {
                    let exits = exits(&from, &targets);
                    add_entrances(&mut from, &targets);
                    self.landing = Some(Landing {
                        from,
                        exits,
                        started: now,
                    });
                }
            }
        }
        match &self.landing {
            None => MotionStep::Still,
            Some(landing) if now.saturating_duration_since(landing.started) < layout() => {
                MotionStep::Landing
            }
            Some(_) => {
                self.landing = None;
                MotionStep::Landed
            }
        }
    }

    /// Where `pane`, bound for `target`, is drawn at `now`. Panes that were not
    /// visible at the commit and were not split off a visible pane appear at their
    /// target.
    fn drawn(&self, pane: &PaneId, target: layout::Rect, now: Instant) -> layout::Rect {
        let Some(landing) = &self.landing else {
            return target;
        };
        let Some(from) = landing.from.get(pane) else {
            return target;
        };
        from.lerp(
            target,
            landing_progress(now.saturating_duration_since(landing.started)),
        )
    }

    /// The panes leaving as they are drawn at `now`, collapsing toward their edge.
    fn exits_at(&self, now: Instant) -> Vec<layout::Rect> {
        let Some(landing) = &self.landing else {
            return Vec::new();
        };
        let progress = landing_progress(now.saturating_duration_since(landing.started));
        landing
            .exits
            .iter()
            .map(|(from, to)| from.lerp(*to, progress))
            .collect()
    }

    /// A landing is playing.
    pub(super) fn landing(&self) -> bool {
        self.landing.is_some()
    }

    /// Starts easing the sidebar's drawn extent from `from` to `to`; `snap` jumps.
    pub(super) fn set_sidebar(&mut self, from: f32, to: f32, now: Instant, snap: bool) {
        if snap || (from - to).abs() < 0.5 {
            self.sidebar = None;
            return;
        }
        let mut tween = Tween::new(from, layout(), ease_out_quint);
        tween.start_at(from, to, now, false);
        self.sidebar = Some(tween);
    }

    /// Stops any sidebar slide (the user is dragging its edge).
    pub(super) fn snap_sidebar(&mut self) {
        self.sidebar = None;
    }

    /// The sidebar's drawn extent at `now`, or `target` at rest or with `reduced` motion.
    pub(super) fn sidebar_extent_at(&self, target: f32, now: Instant, reduced: bool) -> f32 {
        if reduced {
            return target;
        }
        self.sidebar
            .as_ref()
            .map_or(target, |tween| tween.value_at(now))
    }

    /// Advances the sidebar slide at `now`, clearing it once it arrives or when motion
    /// is `reduced`; returns whether it is still moving.
    pub(super) fn advance_sidebar(&mut self, now: Instant, reduced: bool) -> bool {
        if reduced {
            self.sidebar = None;
            return false;
        }
        if self
            .sidebar
            .as_ref()
            .is_some_and(|tween| tween.finished(now))
        {
            self.sidebar = None;
        }
        self.sidebar.is_some()
    }

    /// The sidebar is still opening, closing or resetting width at `now`.
    pub(super) fn sidebar_moving(&self, now: Instant, reduced: bool) -> bool {
        !reduced
            && self
                .sidebar
                .as_ref()
                .is_some_and(|tween| !tween.finished(now))
    }
}

/// A row of chips whose widths come and go over [`layout()`] (a new chip widens in, a
/// closed one collapses where it stood) under a highlight that slides from chip to
/// chip as the selection moves. Keyed by chip; a new `scope` (another session's
/// strip) shows at once.
pub(super) struct StripMotion<K> {
    scope: Option<u64>,
    chips: Vec<StripChip<K>>,
    highlight: Option<Highlight<K>>,
}

impl<K> Default for StripMotion<K> {
    fn default() -> Self {
        Self {
            scope: None,
            chips: Vec::new(),
            highlight: None,
        }
    }
}

struct StripChip<K> {
    key: K,
    /// Its laid out width.
    width: f32,
    /// How much of its width it takes: 0 to 1.
    share: Tween,
    /// Horizontal slide offset from its laid-out x after a reorder, decaying to 0.
    offset: Tween,
    /// Where this chip was last drawn, so a reorder slides it from there.
    drawn_x: f32,
    leaving: bool,
}

struct Highlight<K> {
    key: K,
    /// Where it slides from, as `(x, width)`.
    from: (f32, f32),
    started: Instant,
    /// Where it was last drawn.
    drawn: (f32, f32),
}

/// One chip as a [`StripMotion`] frame draws it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StripChipFrame<K> {
    pub(super) key: K,
    pub(super) width: f32,
    /// Horizontal slide offset after a reorder; 0 at rest.
    pub(super) offset_x: f32,
    /// Fade-in progress (0 to 1) while a new chip widens in; 1 at rest.
    pub(super) opacity: f32,
    /// Closed: drawn as empty room collapsing.
    pub(super) leaving: bool,
}

/// What a [`StripMotion`] draws this frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StripFrame<K> {
    pub(super) chips: Vec<StripChipFrame<K>>,
    /// The selected chip's highlight, as `(x, width)` from the first chip's start.
    pub(super) highlight: Option<(f32, f32)>,
    /// Something still moves: another frame is needed.
    pub(super) moving: bool,
}

impl<K: Clone + Eq + std::hash::Hash> StripMotion<K> {
    /// The frame drawn at `now` for `chips` (each key with its laid out width), with
    /// `selected` highlighted, in `scope`; `snap` goes straight to the end.
    pub(super) fn frame_at(
        &mut self,
        scope: u64,
        chips: impl IntoIterator<Item = (K, f32)>,
        selected: Option<&K>,
        now: Instant,
        snap: bool,
    ) -> StripFrame<K> {
        let snap = snap || self.scope != Some(scope);
        self.scope = Some(scope);
        let at_rest = |value: f32| Tween::new(value, layout(), ease_out_cubic);
        let prev_order: Vec<K> = self
            .chips
            .iter()
            .filter(|chip| !chip.leaving)
            .map(|chip| chip.key.clone())
            .collect();
        let prev_x: HashMap<K, f32> = self
            .chips
            .iter()
            .filter(|chip| !chip.leaving)
            .map(|chip| (chip.key.clone(), chip.drawn_x))
            .collect();
        let mut old: HashMap<K, StripChip<K>> = HashMap::new();
        // Closed chips stay after the last chip before them that is still there.
        let mut leavers: HashMap<Option<K>, Vec<StripChip<K>>> = HashMap::new();
        let chips: Vec<(K, f32)> = chips.into_iter().collect();
        let kept: HashSet<&K> = chips.iter().map(|(key, _)| key).collect();
        let reordered = !snap
            && !chips
                .iter()
                .map(|(key, _)| key)
                .filter(|key| prev_x.contains_key(*key))
                .eq(prev_order.iter().filter(|key| kept.contains(key)));
        let mut before = None;
        for mut chip in std::mem::take(&mut self.chips) {
            if kept.contains(&chip.key) {
                before = Some(chip.key.clone());
                old.insert(chip.key.clone(), chip);
            } else if !snap {
                if !chip.leaving {
                    chip.leaving = true;
                    chip.share.retarget_at(0.0, now, false);
                }
                if chip.share.value_at(now) > 0.0 {
                    leavers.entry(before.clone()).or_default().push(chip);
                }
            }
        }
        let mut next = leavers.remove(&None).unwrap_or_default();
        for (key, width) in chips {
            let chip = match old.remove(&key) {
                Some(mut chip) => {
                    chip.width = width;
                    if snap {
                        chip.offset = at_rest(0.0);
                    }
                    if chip.leaving || snap {
                        chip.leaving = false;
                        chip.share.retarget_at(1.0, now, snap);
                    }
                    chip
                }
                None => {
                    let mut share = at_rest(0.0);
                    share.start_at(0.0, 1.0, now, snap);
                    StripChip {
                        key: key.clone(),
                        width,
                        share,
                        offset: at_rest(0.0),
                        drawn_x: 0.0,
                        leaving: false,
                    }
                }
            };
            next.push(chip);
            next.extend(leavers.remove(&Some(key)).unwrap_or_default());
        }
        self.chips = next;
        let mut moving = false;
        let mut x = 0.0;
        let mut target: Option<(f32, f32, f32)> = None;
        let frames = self
            .chips
            .iter_mut()
            .map(|chip| {
                let share = chip.share.value_at(now);
                moving |= share != chip.share.target();
                let width = chip.width * share;
                if reordered
                    && !chip.leaving
                    && let Some(&old_x) = prev_x.get(&chip.key)
                    && (old_x - x).abs() > 0.5
                {
                    chip.offset.start_at(old_x - x, 0.0, now, false);
                }
                let offset_x = chip.offset.value_at(now);
                moving |= offset_x != chip.offset.target();
                chip.drawn_x = x + offset_x;
                if !chip.leaving && Some(&chip.key) == selected {
                    target = Some((x, width, chip.width));
                }
                x += width;
                StripChipFrame {
                    key: chip.key.clone(),
                    width,
                    offset_x,
                    opacity: if chip.leaving { 1.0 } else { share },
                    leaving: chip.leaving,
                }
            })
            .collect();
        let highlight = match (target, selected) {
            (Some((tx, drawn_w, full_w)), Some(key)) => {
                let (to, highlight) = match self.highlight.take() {
                    Some(highlight) if highlight.key == *key => {
                        if reordered && !snap && (highlight.drawn.0 - tx).abs() > 0.5 {
                            (
                                (tx, full_w),
                                Highlight {
                                    key: key.clone(),
                                    from: highlight.drawn,
                                    started: now,
                                    drawn: highlight.drawn,
                                },
                            )
                        } else {
                            let sliding = now.saturating_duration_since(highlight.started)
                                < layout()
                                && highlight.from != (tx, full_w);
                            let to = if sliding { (tx, full_w) } else { (tx, drawn_w) };
                            (to, highlight)
                        }
                    }
                    Some(highlight) if !snap => (
                        (tx, full_w),
                        Highlight {
                            key: key.clone(),
                            from: highlight.drawn,
                            started: now,
                            drawn: highlight.drawn,
                        },
                    ),
                    _ => (
                        (tx, drawn_w),
                        Highlight {
                            key: key.clone(),
                            from: (tx, drawn_w),
                            started: now,
                            drawn: (tx, drawn_w),
                        },
                    ),
                };
                let elapsed = now.saturating_duration_since(highlight.started);
                let drawn = if elapsed >= layout() || highlight.from == to {
                    to
                } else {
                    moving = true;
                    let t = ease_out_cubic(elapsed.as_secs_f32() / layout().as_secs_f32());
                    let mix = |from: f32, to: f32| from + (to - from) * t;
                    (mix(highlight.from.0, to.0), mix(highlight.from.1, to.1))
                };
                self.highlight = Some(Highlight { drawn, ..highlight });
                Some(drawn)
            }
            _ => {
                self.highlight = None;
                None
            }
        };
        StripFrame {
            chips: frames,
            highlight,
            moving,
        }
    }
}

impl CompiApp {
    /// Every visible pane's drawn rect: tiled panes (zoom aware) and float frames.
    fn drawn_rects(&self) -> HashMap<PaneId, layout::Rect> {
        let now = Instant::now();
        self.visible_layout()
            .into_iter()
            .flat_map(|layout| layout.panes.iter().map(|pane| (&pane.pane_id, pane.rect)))
            .chain(
                self.float_layouts
                    .iter()
                    .map(|float| (&float.pane.pane_id, float.frame)),
            )
            .map(|(pane, rect)| (pane.clone(), self.motion.drawn(pane, rect, now)))
            .collect()
    }

    /// A committed change is on its way: its panes land from where they are drawn
    /// now, once the next layout pass shows them elsewhere.
    pub(super) fn arm_landing(&mut self) {
        let reduced = reduced();
        let drawn = if reduced {
            HashMap::new()
        } else {
            self.drawn_rects()
        };
        self.motion.arm(drawn, Instant::now(), reduced);
    }

    /// Lands any change of the shown tab's split tree (including chat splits, opening
    /// content beside, arrangements, merges, zoom, keyboard resizes, and CLI or
    /// other-window changes). A divider drag follows the pointer, and switching tabs
    /// shows the other tab at once.
    pub(super) fn follow_shown_layout(&mut self) {
        let (same_tab, shown) = {
            let Some(tab) = self.selected_tab() else {
                self.motion.shown = None;
                self.motion.armed = None;
                return;
            };
            let tree = self.preview_layout.as_ref().unwrap_or(&tab.layout);
            let zoom = self.pane_zoom.pane(&tab.id);
            let same_tab = match &self.motion.shown {
                Some((id, shown, zoomed)) if *id == tab.id => {
                    if shown == tree && zoomed.as_ref() == zoom {
                        return;
                    }
                    true
                }
                _ => false,
            };
            (same_tab, (tab.id.clone(), tree.clone(), zoom.cloned()))
        };
        self.motion.shown = Some(shown);
        if !same_tab {
            self.motion.armed = None;
        } else if self.divider_drag.is_none() && self.motion.armed.is_none() {
            self.arm_landing();
        }
    }

    /// Opens or closes the sidebar, sliding its width alongside the panes.
    pub(super) fn toggle_sidebar_open(&mut self) {
        let now = Instant::now();
        let from = self.drawn_sidebar_extent();
        self.arm_landing();
        self.sidebar_open = !self.sidebar_open;
        let to = self.sidebar_extent();
        self.motion.set_sidebar(from, to, now, reduced());
    }

    /// Resets the sidebar to its configured width, sliding it alongside the panes.
    pub(super) fn reset_sidebar_width(&mut self) {
        let now = Instant::now();
        let from = self.drawn_sidebar_extent();
        self.arm_landing();
        self.sidebar_width = self.config.configured_sidebar_width;
        self.state.sidebar_width = self.sidebar_width;
        let to = self.sidebar_extent();
        self.motion.set_sidebar(from, to, now, reduced());
        self.save_state();
    }

    /// The sidebar's drawn extent this frame (0 when closed and settled).
    pub(super) fn drawn_sidebar_extent(&self) -> f32 {
        self.motion
            .sidebar_extent_at(self.sidebar_extent(), Instant::now(), reduced())
    }

    /// Where `pane`, laid out at `target`, is drawn this frame.
    pub(super) fn drawn_rect(&self, pane: &PaneId, target: layout::Rect) -> layout::Rect {
        self.motion.drawn(pane, target, Instant::now())
    }

    /// Where the panes leaving the layout are drawn this frame, collapsing.
    pub(super) fn leaving_rects(&self) -> Vec<layout::Rect> {
        self.motion.exits_at(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> layout::Rect {
        layout::Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn interpolation_hits_both_endpoints_exactly() {
        let from = rect(10.3, 20.7, 300.1, 200.9);
        let to = rect(400.0, 0.0, 512.5, 640.25);
        assert_eq!(from.lerp(to, 0.0), from);
        assert_eq!(from.lerp(to, 1.0), to);
        assert_eq!(from.lerp(to, -0.5), from);
        assert_eq!(from.lerp(to, 1.5), to);
        let middle = rect(0.0, 0.0, 100.0, 100.0).lerp(rect(100.0, 50.0, 300.0, 100.0), 0.5);
        assert_eq!(middle, rect(50.0, 25.0, 200.0, 100.0));
        assert_eq!(landing_progress(Duration::ZERO), 0.0);
        assert_eq!(landing_progress(layout()), 1.0);
        assert_eq!(landing_progress(layout() * 2), 1.0);
        let early = landing_progress(layout() / 4);
        assert!(early > 0.25 && early < 1.0, "eases out: {early}");
    }

    #[test]
    fn a_committed_change_lands_then_resizes_once() {
        let pane = PaneId::new("a");
        let (old, new) = (rect(0.0, 0.0, 100.0, 100.0), rect(100.0, 0.0, 100.0, 100.0));
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.arm(HashMap::from([(pane.clone(), old)]), start, false);
        // The new layout has not arrived yet: nothing moves.
        let same = || HashMap::from([(pane.clone(), old)]);
        assert_eq!(motion.advance(same, start), MotionStep::Still);
        let moved = || HashMap::from([(pane.clone(), new)]);
        assert_eq!(motion.advance(moved, start), MotionStep::Landing);
        assert_eq!(motion.drawn(&pane, new, start), old);
        let halfway = motion.drawn(&pane, new, start + layout() / 2);
        assert!(halfway.x > 0.0 && halfway.x < 100.0);
        let later = start + layout();
        assert_eq!(motion.advance(moved, later), MotionStep::Landed);
        assert_eq!(motion.drawn(&pane, new, later), new);
        assert_eq!(motion.advance(moved, later), MotionStep::Still);
    }

    #[test]
    fn a_split_pane_grows_from_the_outer_edge_as_its_source_narrows() {
        let (source, added) = (PaneId::new("a"), PaneId::new("b"));
        let whole = rect(0.0, 0.0, 200.0, 100.0);
        let (left, right) = (rect(0.0, 0.0, 100.0, 100.0), rect(100.0, 0.0, 100.0, 100.0));
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.arm(HashMap::from([(source.clone(), whole)]), start, false);
        let split = || HashMap::from([(source.clone(), left), (added.clone(), right)]);
        assert_eq!(motion.advance(split, start), MotionStep::Landing);
        assert_eq!(
            motion.drawn(&added, right, start),
            rect(200.0, 0.0, 0.0, 100.0)
        );
        let mid = start + layout() / 3;
        let (a, b) = (
            motion.drawn(&source, left, mid),
            motion.drawn(&added, right, mid),
        );
        assert!(
            (a.x + a.width - b.x).abs() < 0.01,
            "no gap or overlap: {a:?} {b:?}"
        );
        assert_eq!(b.x + b.width, 200.0);
        assert_eq!(motion.drawn(&added, right, start + layout()), right);
        // A split below grows up from the bottom; one on the leading side stays put
        // at its leading edge.
        let tall = rect(0.0, 0.0, 100.0, 200.0);
        assert_eq!(
            entrance(tall, rect(0.0, 100.0, 100.0, 100.0)),
            rect(0.0, 200.0, 100.0, 0.0)
        );
        assert_eq!(entrance(whole, left), rect(0.0, 0.0, 0.0, 100.0));
    }

    #[test]
    fn closing_a_pane_widens_its_neighbour_as_it_collapses() {
        let (kept, closed) = (PaneId::new("a"), PaneId::new("b"));
        let (left, right) = (rect(0.0, 0.0, 100.0, 100.0), rect(100.0, 0.0, 100.0, 100.0));
        let whole = rect(0.0, 0.0, 200.0, 100.0);
        // Close pane previews the tab without the pane at once (the daemon's reply
        // can take a while, and its shell may end first).
        let tree = LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(LayoutNode::terminal(kept.clone(), SurfaceId::new("s1"))),
            second: Box::new(LayoutNode::terminal(closed.clone(), SurfaceId::new("s2"))),
        };
        assert_eq!(
            layout::without_panes(&tree, &|pane| *pane == closed),
            Some(LayoutNode::terminal(kept.clone(), SurfaceId::new("s1")))
        );
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.arm(
            HashMap::from([(kept.clone(), left), (closed, right)]),
            start,
            false,
        );
        // A pass before the new layout (the shell ending) moves nothing yet.
        let before = || HashMap::from([(kept.clone(), left), (PaneId::new("b"), right)]);
        assert_eq!(motion.advance(before, start), MotionStep::Still);
        let after = || HashMap::from([(kept.clone(), whole)]);
        assert_eq!(motion.advance(after, start), MotionStep::Landing);
        assert_eq!(motion.exits_at(start), vec![right]);
        let mid = start + layout() / 2;
        let grown = motion.drawn(&kept, whole, mid);
        assert!(grown.width > 100.0 && grown.width < 200.0);
        // The closing pane gives way at the neighbour's moving edge, to the outer edge.
        let going = motion.exits_at(mid);
        assert_eq!(going.len(), 1);
        assert!((going[0].x - (grown.x + grown.width)).abs() < 0.01);
        assert!((going[0].x + going[0].width - 200.0).abs() < 0.01);
        let end = start + layout();
        assert_eq!(motion.advance(after, end), MotionStep::Landed);
        assert!(motion.exits_at(end).is_empty());
    }

    #[test]
    fn a_strip_highlight_slides_between_chips() {
        let start = Instant::now();
        let mut strip = StripMotion::default();
        let chips = || [("a", 100.0), ("b", 100.0), ("c", 100.0)];
        let first = strip.frame_at(1, chips(), Some(&"a"), start, false);
        assert_eq!(first.highlight, Some((0.0, 100.0)));
        assert!(!first.moving, "a strip shows at once");
        assert_eq!(
            strip
                .frame_at(1, chips(), Some(&"c"), start, false)
                .highlight,
            Some((0.0, 100.0))
        );
        let mid = strip
            .frame_at(1, chips(), Some(&"c"), start + layout() / 2, false)
            .highlight
            .unwrap();
        assert!(
            mid.0 > 100.0 && mid.0 < 200.0,
            "past halfway, short of the end: {mid:?}"
        );
        let end = strip.frame_at(1, chips(), Some(&"c"), start + layout(), false);
        assert_eq!(end.highlight, Some((200.0, 100.0)));
        assert!(!end.moving);
        // Reduced motion: it jumps.
        let snapped = strip.frame_at(1, chips(), Some(&"a"), start + layout(), true);
        assert_eq!(snapped.highlight, Some((0.0, 100.0)));
    }

    #[test]
    fn strip_chips_widen_in_and_collapse_where_they_stood() {
        let start = Instant::now();
        let mut strip = StripMotion::default();
        strip.frame_at(1, [("a", 100.0), ("b", 100.0)], None, start, false);
        // A new chip widens in from nothing.
        let three = || [("a", 100.0), ("n", 80.0), ("b", 100.0)];
        let added = strip.frame_at(1, three(), None, start, false);
        let widths: Vec<f32> = added.chips.iter().map(|chip| chip.width).collect();
        assert_eq!(widths, [100.0, 0.0, 100.0]);
        assert!(added.moving);
        let later = start + layout();
        assert_eq!(
            strip.frame_at(1, three(), None, later, false).chips[1].width,
            80.0
        );
        // A closed chip keeps its place as it collapses, then goes.
        let two = || [("n", 80.0), ("b", 100.0)];
        let closed = strip.frame_at(1, two(), None, later, false);
        let keys: Vec<(&str, bool)> = closed
            .chips
            .iter()
            .map(|chip| (chip.key, chip.leaving))
            .collect();
        assert_eq!(keys, [("a", true), ("n", false), ("b", false)]);
        assert_eq!(closed.chips[0].width, 100.0);
        let mid = strip.frame_at(1, two(), None, later + layout() / 2, false);
        assert!(mid.chips[0].width > 0.0 && mid.chips[0].width < 50.0);
        let gone = strip.frame_at(1, two(), None, later + layout(), false);
        assert_eq!(gone.chips.len(), 2);
        assert!(!gone.moving);
        // Another session's strip shows at once.
        let other = strip.frame_at(2, [("x", 90.0)], Some(&"x"), later + layout(), false);
        assert_eq!(other.chips.len(), 1);
        assert_eq!(other.chips[0].width, 90.0);
        assert_eq!(other.highlight, Some((0.0, 90.0)));
    }

    #[test]
    fn reduced_motion_is_instant() {
        let pane = PaneId::new("a");
        let (old, new) = (rect(0.0, 0.0, 100.0, 100.0), rect(100.0, 0.0, 100.0, 100.0));
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.arm(HashMap::from([(pane.clone(), old)]), start, true);
        let moved = || HashMap::from([(pane.clone(), new)]);
        assert_eq!(motion.advance(moved, start), MotionStep::Still);
        assert_eq!(motion.drawn(&pane, new, start), new);
    }

    #[test]
    fn an_armed_change_that_never_arrives_expires() {
        let pane = PaneId::new("a");
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.arm(
            HashMap::from([(pane.clone(), rect(0.0, 0.0, 1.0, 1.0))]),
            start,
            false,
        );
        let moved = || HashMap::from([(pane.clone(), rect(5.0, 0.0, 1.0, 1.0))]);
        assert_eq!(
            motion.advance(moved, start + ARM_TIMEOUT),
            MotionStep::Still
        );
        assert!(!motion.landing());
    }

    /// Room enough that no edge is in the way.
    const OPEN: (f32, f32) = (-1.0e6, 1.0e6);
    /// One wheel notch, as far as the transcript measured it moving.
    const NOTCH: f32 = 232.0;

    fn samples(from: Instant, over: Duration) -> impl Iterator<Item = Instant> {
        (0..=64).map(move |step| from + over * step / 64)
    }

    #[test]
    fn curves_ease_out_one_way_with_exact_ends() {
        for ease in [ease_out_cubic, ease_out_quint] {
            assert_eq!(ease(0.0), 0.0);
            assert_eq!(ease(1.0), 1.0);
            let mut last = 0.0;
            for step in 1..=1000 {
                let t = step as f32 / 1000.0;
                let progress = ease(t);
                assert!(progress >= last && progress >= t, "{t}: {progress}");
                last = progress;
            }
        }
    }

    #[test]
    fn a_tween_starts_and_ends_exactly_and_moves_one_way() {
        let start = Instant::now();
        let mut tween = Tween::new(10.0, wheel_glide(), ease_out_cubic);
        assert_eq!(tween.value_at(start), 10.0);
        tween.start_at(10.3, 250.7, start, false);
        assert_eq!(tween.value_at(start), 10.3);
        assert_eq!(tween.value_at(start + wheel_glide()), 250.7);
        assert_eq!(tween.value_at(start + wheel_glide() * 3), 250.7);
        let mut last = 10.3;
        for now in samples(start, wheel_glide()) {
            let value = tween.value_at(now);
            assert!(value >= last, "{value} after {last}");
            last = value;
        }
    }

    #[test]
    fn a_retarget_heads_on_from_where_it_is() {
        let start = Instant::now();
        let mut tween = Tween::new(0.0, wheel_glide(), ease_out_cubic);
        tween.start_at(0.0, 100.0, start, false);
        let then = start + wheel_glide() / 3;
        let there = tween.value_at(then);
        assert!(there > 0.0 && there < 100.0);
        tween.retarget_at(300.0, then, false);
        assert_eq!(tween.value_at(then), there);
        let mut last = there;
        for now in samples(then, wheel_glide()) {
            let value = tween.value_at(now);
            assert!(value >= last, "{value} after {last}");
            last = value;
        }
        assert_eq!(last, 300.0);
        // Turning back also starts from where it is.
        let back = then + wheel_glide() / 2;
        let there = tween.value_at(back);
        tween.retarget_at(-50.0, back, false);
        assert_eq!(tween.value_at(back), there);
        assert!(tween.value_at(back + Duration::from_millis(5)) < there);
        assert_eq!(tween.value_at(back + wheel_glide()), -50.0);
    }

    #[test]
    fn snapping_arrives_at_once() {
        let start = Instant::now();
        let mut tween = Tween::new(0.0, layout(), ease_out_quint);
        tween.start_at(0.0, 80.0, start, true);
        assert_eq!(tween.value_at(start), 80.0);
        let mut glide = Glide::default();
        assert!(glide.push(-NOTCH, OPEN, start, true));
        assert_eq!(glide.step(start), -NOTCH);
        assert!(!glide.moving());
    }

    #[test]
    fn two_notches_end_exactly_twice_as_far() {
        let start = Instant::now();
        let mut glide = Glide::default();
        assert!(glide.push(-NOTCH, OPEN, start, false));
        assert_eq!(glide.step(start), 0.0);
        let second = start + Duration::from_millis(40);
        let first_part = glide.step(second);
        assert!(first_part < 0.0 && first_part > -NOTCH);
        assert!(glide.push(-NOTCH, OPEN, second, false));
        let mut travelled = first_part;
        for now in samples(second, wheel_glide()) {
            let by = glide.step(now);
            assert!(by <= 0.0, "moved back by {by}");
            travelled += by;
        }
        assert_eq!(glide.applied, -2.0 * NOTCH);
        assert!((travelled + 2.0 * NOTCH).abs() < 1.0e-3, "{travelled}");
        assert!(!glide.moving());
        assert_eq!(glide.step(second + wheel_glide() * 2), 0.0);
    }

    #[test]
    fn a_reversed_notch_turns_back_at_once() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(-NOTCH, OPEN, start, false);
        let turn = start + Duration::from_millis(30);
        assert!(glide.step(turn) < 0.0);
        glide.push(NOTCH, OPEN, turn, false);
        assert!(glide.step(turn + Duration::from_millis(8)) > 0.0);
        glide.step(turn + wheel_glide());
        assert_eq!(glide.applied, 0.0);
        assert!(!glide.moving());
    }

    #[test]
    fn a_glide_ends_at_the_edge() {
        let start = Instant::now();
        let mut glide = Glide::default();
        // 100 px from the top: a notch up goes 100 px, a second no further.
        assert!(glide.push(NOTCH, (-900.0, 100.0), start, false));
        let then = start + Duration::from_millis(20);
        let part = glide.step(then);
        assert!(glide.push(NOTCH, (-900.0, 100.0 - part), then, false));
        glide.step(then + wheel_glide());
        assert!((glide.applied - 100.0).abs() < 1.0e-4, "{}", glide.applied);
        // At the top, a notch up has nowhere to go.
        assert!(!glide.push(NOTCH, (-1000.0, 0.0), then + wheel_glide(), false));
        assert_eq!(glide.step(then + wheel_glide() * 2), 0.0);
    }

    #[test]
    fn a_stopped_glide_stays_where_it_is() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(-NOTCH, OPEN, start, false);
        glide.step(start + Duration::from_millis(30));
        glide.stop();
        assert!(!glide.moving());
        assert_eq!(glide.step(start + wheel_glide()), 0.0);
    }

    #[test]
    fn a_glide_whose_frame_was_lost_starts_a_new_chain_and_the_old_one_stops() {
        let start = Instant::now();
        let mut frames = FrameChain::default();
        let first = frames.start(start).expect("nothing drives the glide yet");
        // While its frames come, more notches ride the same chain.
        frames.asked(first, start + Duration::from_millis(16));
        assert_eq!(frames.start(start + Duration::from_millis(100)), None);
        // Its next frame never came: the next notch starts a chain of its own.
        let late = start + Duration::from_millis(16) + LOST_FRAME;
        let second = frames.start(late).expect("the lost chain is replaced");
        assert!(
            !frames.drives(first),
            "a frame of the lost chain does nothing"
        );
        assert!(frames.drives(second));
        // The old chain's frame arriving after all does not keep the new one alive.
        frames.asked(first, late + Duration::from_millis(500));
        assert!(frames.start(late + LOST_FRAME).is_some());
    }

    #[test]
    fn a_glide_that_arrived_starts_its_next_chain_at_once() {
        let start = Instant::now();
        let mut frames = FrameChain::default();
        let first = frames.start(start).unwrap();
        frames.end();
        let next = frames.start(start + Duration::from_millis(1)).unwrap();
        assert_ne!(first, next);
        assert!(frames.drives(next));
    }

    /// A scroller 100 px tall over 300 px of content.
    struct Scroller(std::cell::Cell<Point<Pixels>>);

    impl ScrollbarHandle for Scroller {
        fn viewport_bounds(&self) -> Bounds<Pixels> {
            Bounds::new(point(px(0.0), px(0.0)), size(px(50.0), px(100.0)))
        }

        fn offset(&self) -> Point<Pixels> {
            self.0.get()
        }

        fn set_offset(&self, offset: Point<Pixels>) {
            self.0.set(offset);
        }

        fn content_size(&self) -> gpui::Size<Pixels> {
            size(px(50.0), px(300.0))
        }
    }

    #[test]
    fn a_scroller_moves_within_its_bounds() {
        let scroller = Scroller(std::cell::Cell::new(point(px(0.0), px(0.0))));
        assert!(!scroll_handle_by(&scroller, 10.0));
        assert!(scroll_handle_by(&scroller, -50.0));
        assert_eq!(scroll_room(&scroller), (-50.0, 200.0));
        assert!(scroll_handle_by(&scroller, -500.0));
        assert_eq!(scroller.offset().y, px(-200.0));
        assert!(!scroll_handle_by(&scroller, -1.0));
        // A div pushes its own offset past the edge until its next layout.
        scroller.set_offset(point(px(0.0), px(-260.0)));
        assert_eq!(scroll_room(&scroller), (-200.0, 200.0));
        assert!(scroll_handle_by(&scroller, 20.0));
        assert_eq!(scroller.offset().y, px(-180.0));
    }

    #[test]
    fn an_entrance_waits_for_its_first_frame_then_plays_whole() {
        let start = Instant::now();
        let mut reveal = Reveal::hidden(OVERLAY);
        // The frame that asks for it is slow to reach the screen; the entrance has
        // not begun when it gets there.
        assert_eq!(reveal.frame_at(true, start, false), 0.0);
        assert!(reveal.moving_at(start) && reveal.visible_at(start));
        let presented = start + Duration::from_millis(80);
        assert_eq!(reveal.frame_at(true, presented, false), 0.0);
        let halfway = reveal.frame_at(true, presented + overlay_in() / 2, false);
        assert!(halfway > 0.5 && halfway < 1.0, "eases out: {halfway}");
        assert_eq!(reveal.frame_at(true, presented + overlay_in(), false), 1.0);
        assert!(!reveal.moving_at(presented + overlay_in()));
    }

    #[test]
    fn an_exit_starts_at_once_from_where_it_is_and_comes_back_without_a_jump() {
        let start = Instant::now();
        let mut reveal = Reveal::hidden(PANEL);
        reveal.frame_at(true, start, false);
        reveal.frame_at(true, start, false);
        let shown = start + PANEL.enter() / 4;
        let part = reveal.frame_at(true, shown, false);
        assert!(part > 0.0 && part < 1.0);
        // Closed partway in: it heads back from where it was.
        assert_eq!(reveal.frame_at(false, shown, false), part);
        let going = reveal.frame_at(false, shown + panel_out() / 2, false);
        assert!(going < part && going > 0.0);
        assert!(reveal.visible_at(shown + panel_out() / 2));
        // Opened again before it is gone: it waits a frame, then rises from there.
        let again = shown + panel_out() / 2;
        assert_eq!(reveal.frame_at(true, again, false), going);
        assert_eq!(reveal.frame_at(true, again, false), going);
        assert!(reveal.frame_at(true, again + PANEL.enter() / 2, false) > going);
        reveal.frame_at(false, again + PANEL.enter(), false);
        let gone = again + PANEL.enter() + panel_out();
        assert_eq!(reveal.frame_at(false, gone, false), 0.0);
        assert!(!reveal.visible_at(gone) && !reveal.moving_at(gone));
    }

    #[test]
    fn a_snapped_reveal_shows_and_goes_at_once() {
        let start = Instant::now();
        let mut reveal = Reveal::hidden(TOAST);
        assert_eq!(reveal.frame_at(true, start, true), 1.0);
        assert!(!reveal.moving_at(start));
        assert_eq!(reveal.frame_at(false, start, true), 0.0);
        assert!(!reveal.visible_at(start));
    }

    #[test]
    fn an_overlay_grows_from_its_anchor_corner() {
        let surface = size(px(200.0), px(100.0));
        let near = |anchor, progress, x: f32, y: f32| {
            let offset = grow_offset(anchor, surface, progress);
            let (dx, dy) = (f32::from(offset.x) - x, f32::from(offset.y) - y);
            assert!(dx.abs() < 1e-4 && dy.abs() < 1e-4, "{anchor:?}: {offset:?}");
        };
        // Toward its anchor by 1% of its size as it starts, none once open.
        near(Anchor::TopLeft, 0.0, -2.0, -1.0);
        near(Anchor::BottomRight, 0.0, 2.0, 1.0);
        near(Anchor::TopCenter, 0.5, 0.0, -0.5);
        near(Anchor::BottomLeft, 1.0, 0.0, 0.0);
    }

    #[test]
    fn each_motion_setting_has_its_timings() {
        let smooth = tokens(MotionPreference::Smooth);
        assert_eq!(
            (
                smooth.hover,
                smooth.press,
                smooth.overlay_in,
                smooth.overlay_out
            ),
            (ms(150), ms(150), ms(180), ms(140))
        );
        assert_eq!(
            (
                smooth.panel_in,
                smooth.panel_out,
                smooth.layout,
                smooth.wheel_glide
            ),
            (ms(240), ms(180), ms(300), ms(200))
        );
        assert_eq!(
            (smooth.stream_fade, smooth.toast_in, smooth.toast_out),
            (ms(400), ms(280), ms(200))
        );
        // Subtle keeps the earlier, shorter timings.
        let subtle = tokens(MotionPreference::Subtle);
        assert_eq!(
            (
                subtle.press,
                subtle.overlay_in,
                subtle.overlay_out,
                subtle.panel_in
            ),
            (ms(150), ms(120), ms(90), ms(180))
        );
        assert_eq!(
            (
                subtle.panel_out,
                subtle.layout,
                subtle.wheel_glide,
                subtle.stream_fade
            ),
            (ms(120), ms(220), ms(150), ms(300))
        );
        assert_eq!((subtle.toast_in, subtle.toast_out), (ms(200), ms(150)));
        assert!(subtle.hover < smooth.hover);
        // Each kind of reveal reads its own pair.
        assert_eq!(
            (OVERLAY.enter_at(smooth), OVERLAY.exit_at(smooth)),
            (ms(180), ms(140))
        );
        assert_eq!(
            (PANEL.enter_at(subtle), PANEL.exit_at(subtle)),
            (ms(180), ms(120))
        );
        assert_eq!(
            (TOAST.enter_at(smooth), TOAST.exit_at(smooth)),
            (ms(280), ms(200))
        );
        assert_eq!(
            (ROOM.enter_at(smooth), ROOM.exit_at(smooth)),
            (ms(300), ms(300))
        );
        assert_eq!(
            (HOVER.enter_at(smooth), PRESS.exit_at(subtle)),
            (ms(150), ms(150))
        );
    }

    #[test]
    fn a_hover_tint_fades_in_waiting_for_its_first_frame() {
        let start = Instant::now();
        let mut fade = HoverFade::default();
        assert_eq!(fade.tint_at(start, false), Tint::default());
        assert!(!fade.moving_at(start));
        assert!(fade.set_hovered(true));
        assert!(!fade.set_hovered(true), "no change, nothing to draw");
        // The frame that sees the pointer arrive asks for the next; the fade starts there.
        assert_eq!(fade.tint_at(start, false).hover, 0.0);
        assert!(fade.moving_at(start));
        let presented = start + Duration::from_millis(7);
        assert_eq!(fade.tint_at(presented, false).hover, 0.0);
        let half = fade.tint_at(presented + HOVER.enter() / 2, false).hover;
        assert!(half > 0.5 && half < 1.0, "eases out: {half}");
        let end = presented + HOVER.enter();
        assert_eq!(
            fade.tint_at(end, false),
            Tint {
                hover: 1.0,
                press: 0.0
            }
        );
        assert!(!fade.moving_at(end));
    }

    #[test]
    fn a_hover_tint_leaving_or_coming_back_mid_fade_heads_on_from_where_it_is() {
        let start = Instant::now();
        let mut fade = HoverFade::default();
        fade.set_hovered(true);
        fade.tint_at(start, false);
        fade.tint_at(start, false);
        let partway = start + HOVER.enter() / 3;
        let shown = fade.tint_at(partway, false).hover;
        assert!(shown > 0.0 && shown < 1.0);
        // Left partway in: the exit starts at once, from where the tint was.
        fade.set_hovered(false);
        assert_eq!(fade.tint_at(partway, false).hover, shown);
        let leaving_at = partway + HOVER.exit() / 3;
        let leaving = fade.tint_at(leaving_at, false).hover;
        assert!(leaving < shown && leaving > 0.0);
        // Back before it has gone: it holds for a frame, then rises from there.
        fade.set_hovered(true);
        assert_eq!(fade.tint_at(leaving_at, false).hover, leaving);
        assert_eq!(fade.tint_at(leaving_at, false).hover, leaving);
        let rising = fade.tint_at(leaving_at + HOVER.enter() / 4, false).hover;
        assert!(rising > leaving && rising < 1.0);
        assert_eq!(fade.tint_at(leaving_at + HOVER.enter(), false).hover, 1.0);
        // A press fades its own tint over the press time, the hover held meanwhile.
        let pressed_at = leaving_at + HOVER.enter();
        assert!(fade.set_pressed(true));
        fade.tint_at(pressed_at, false);
        fade.tint_at(pressed_at, false);
        let pressed = fade.tint_at(pressed_at + PRESS.enter(), false);
        assert_eq!(
            pressed,
            Tint {
                hover: 1.0,
                press: 1.0
            }
        );
        fade.set_pressed(false);
        fade.set_hovered(false);
        let gone = pressed_at + PRESS.enter() + PRESS.exit().max(HOVER.exit());
        fade.tint_at(pressed_at + PRESS.enter(), false);
        assert_eq!(fade.tint_at(gone, false), Tint::default());
    }

    #[test]
    fn a_snapped_hover_tint_comes_and_goes_at_once() {
        let start = Instant::now();
        let mut fade = HoverFade::default();
        fade.set_hovered(true);
        fade.set_pressed(true);
        assert_eq!(
            fade.tint_at(start, true),
            Tint {
                hover: 1.0,
                press: 1.0
            }
        );
        assert!(!fade.moving_at(start));
        fade.set_hovered(false);
        fade.set_pressed(false);
        assert_eq!(fade.tint_at(start, true), Tint::default());
        assert!(!fade.moving_at(start));
    }

    #[test]
    fn a_slow_frame_holds_a_tint_back_instead_of_skipping_its_fade() {
        let frame = Duration::from_millis(7);
        // From `at`, one slow frame (a full redraw as the pointer crosses rows), then
        // 144 Hz frames: the hover tint of each frame drawn until it rests.
        let frames = |fade: &mut HoverFade, mut at: Instant| {
            let mut drawn = Vec::new();
            let (mut tint, mut moving) = fade.frame_at(at, false);
            at += Duration::from_millis(55);
            while moving {
                drawn.push(tint.hover);
                (tint, moving) = fade.frame_at(at, false);
                at += frame;
            }
            drawn.push(tint.hover);
            (drawn, at)
        };
        // A fade losing no more than one 60 Hz step to the slow frame draws this many.
        let whole = |duration: Duration| {
            (duration.saturating_sub(LONGEST_TINT_STEP).as_millis() / frame.as_millis()) as usize
                + 1
        };
        let start = Instant::now();
        let mut card = HoverFade::default();
        card.set_hovered(true);
        let (came, settled) = frames(&mut card, start);
        assert_eq!(came.last(), Some(&1.0));
        assert!(came.len() >= whole(HOVER.enter()), "{came:?}");
        // Leaving, its exit starts in the slow frame, yet it is drawn whole too.
        card.set_hovered(false);
        let (went, _) = frames(&mut card, settled + Duration::from_millis(100));
        assert_eq!((went.first(), went.last()), (Some(&1.0), Some(&0.0)));
        assert!(went.len() >= whole(HOVER.exit()), "{went:?}");
        // At rest the clock lets go, so the next change starts from real time.
        assert!(card.clock.is_none());
    }

    #[test]
    fn a_tint_from_nothing_keeps_its_hue() {
        const CLEAR: u32 = 0xff00_0000;
        let hover = 0x0033_6699;
        // Half way from transparent: half as opaque, the same color, never darker.
        assert_eq!(fade_rgb(CLEAR, hover, 0.5), 0x8033_6699);
        assert_eq!(fade_rgb(hover, CLEAR, 1.0), CLEAR | 0x0033_6699);
        let tint = Tint {
            hover: 1.0,
            press: 0.5,
        };
        assert_eq!(tint.mix(CLEAR, hover, 0x0000_0000), 0x001a_334d);
        assert_eq!(Tint::default().mix(0x0011_2233, hover, 0), 0x0011_2233);
    }

    #[test]
    fn a_new_selected_tab_slides_the_highlight_at_full_width_while_it_widens_in() {
        let start = Instant::now();
        let mut strip = StripMotion::default();
        let initial = strip.frame_at(1, [("a", 180.0)], Some(&"a"), start, false);
        assert_eq!(initial.highlight, Some((0.0, 180.0)));
        // Opening "b" and selecting it: "b" starts at 0 width and opacity, while the
        // highlight slides smoothly at full width (180) instead of dipping toward 0.
        let opened = strip.frame_at(1, [("a", 180.0), ("b", 180.0)], Some(&"b"), start, false);
        assert_eq!(opened.chips[1].width, 0.0);
        assert_eq!(opened.chips[1].opacity, 0.0);
        assert_eq!(opened.highlight, Some((0.0, 180.0)));
        assert!(opened.moving);
        let mid = strip.frame_at(
            1,
            [("a", 180.0), ("b", 180.0)],
            Some(&"b"),
            start + layout() / 3,
            false,
        );
        let (hx, hw) = mid.highlight.unwrap();
        assert!(hx > 0.0 && hx < 180.0, "highlight slides right: {hx}");
        assert!(
            (hw - 180.0).abs() < 0.01,
            "highlight keeps full width: {hw}"
        );
        assert!(mid.chips[1].opacity > 0.0 && mid.chips[1].opacity < 1.0);
        let end = strip.frame_at(
            1,
            [("a", 180.0), ("b", 180.0)],
            Some(&"b"),
            start + layout(),
            false,
        );
        assert_eq!(end.highlight, Some((180.0, 180.0)));
        assert_eq!(end.chips[1].opacity, 1.0);
        assert!(!end.moving);
    }

    #[test]
    fn reordering_tabs_slides_chips_and_highlight_from_their_previous_positions() {
        let start = Instant::now();
        let mut strip = StripMotion::default();
        strip.frame_at(
            1,
            [("a", 100.0), ("b", 100.0), ("c", 100.0)],
            Some(&"c"),
            start,
            false,
        );
        // Move "c" to the front: [c, a, b].
        let moved = strip.frame_at(
            1,
            [("c", 100.0), ("a", 100.0), ("b", 100.0)],
            Some(&"c"),
            start,
            false,
        );
        assert!(moved.moving);
        assert_eq!(moved.chips[0].offset_x, 200.0);
        assert_eq!(moved.chips[1].offset_x, -100.0);
        assert_eq!(moved.chips[2].offset_x, -100.0);
        assert_eq!(moved.highlight, Some((200.0, 100.0)));
        let mid = strip.frame_at(
            1,
            [("c", 100.0), ("a", 100.0), ("b", 100.0)],
            Some(&"c"),
            start + layout() / 2,
            false,
        );
        assert!(mid.chips[0].offset_x > 0.0 && mid.chips[0].offset_x < 200.0);
        let hx = mid.highlight.unwrap().0;
        assert!(hx > 0.0 && hx < 200.0, "highlight glides with c: {hx}");
        let end = strip.frame_at(
            1,
            [("c", 100.0), ("a", 100.0), ("b", 100.0)],
            Some(&"c"),
            start + layout(),
            false,
        );
        assert!(end.chips.iter().all(|chip| chip.offset_x == 0.0));
        assert_eq!(end.highlight, Some((0.0, 100.0)));
        assert!(!end.moving);
    }

    #[test]
    fn sidebar_extent_eases_and_clears_when_settled() {
        let start = Instant::now();
        let mut motion = PaneMotion::default();
        motion.set_sidebar(0.0, 260.0, start, false);
        assert!(motion.sidebar_moving(start, false));
        assert_eq!(motion.sidebar_extent_at(260.0, start, false), 0.0);
        let mid = motion.sidebar_extent_at(260.0, start + layout() / 3, false);
        assert!(mid > 0.0 && mid < 260.0, "eases open: {mid}");
        assert!(!motion.advance_sidebar(start + layout(), false));
        assert_eq!(
            motion.sidebar_extent_at(260.0, start + layout(), false),
            260.0
        );
        // Reduced / snapped jumps straight to the target.
        motion.set_sidebar(260.0, 0.0, start, true);
        assert!(!motion.sidebar_moving(start, false));
        assert_eq!(motion.sidebar_extent_at(0.0, start, false), 0.0);
        // Motion reduced mid-slide (the system setting changed) shows the target.
        motion.set_sidebar(0.0, 260.0, start, false);
        assert!(!motion.sidebar_moving(start, true));
        assert_eq!(motion.sidebar_extent_at(260.0, start, true), 260.0);
    }
}
