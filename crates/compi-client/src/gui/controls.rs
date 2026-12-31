//! The editor surface's controls: one vocabulary over GPUI Kit.
//!
//! Every button, segmented switch, on/off switch, checkbox and chip in a content pane
//! (tab strip, folder sidebar, Changes list, commit box, diff header and diff body,
//! Settings) and in dialogs is built here, so they share sizes, variants and states.
//!
//! - **Sizes.** Compact row actions, standard header controls and larger primary
//!   actions. Only controls embedded in a text line use the inline size.
//! - **Variants.** Ghost for icon actions ([`icon_button`]), outline for secondary text
//!   actions ([`text_button`]), [`Control::primary`] for the one primary action (Commit)
//!   and [`Control::danger`] for destructive ones (Discard).
//! - **States.** Kit's hover, pressed and focus ring (Compi's accent); disabled with its
//!   reason in the tooltip ([`Control::disabled_because`]); loading while the action's
//!   write runs ([`Control::loading`]); selected for switches ([`Control::selected`]).
//!   Surfaces that keep their own keyboard highlight (Settings, dialogs) ring the
//!   highlighted control with [`highlight`].
//! - **Tooltips.** Every icon-only control has one, and an action with a key shows it
//!   through Kit's `Kbd` ([`Control::key`]). Kit's own tooltips need Kit's `Root`, which
//!   Compi does not use, so controls show Kit's `Tooltip` view through GPUI's tooltip
//!   from a wrapper around the control: it also covers a disabled control, whose reason
//!   must still show. Other elements of the surface use [`tooltip`] for the same look.
//! - **Activation.** Actions fire on click (mouse up, or Enter/Space on a focused
//!   control) and stop there: the row or pane behind a control never sees its click. A
//!   pointer press does not take the keyboard focus.
//! - **Popups.** [`select`] picks one of a few options: the closed control is as wide as
//!   its value, the list opens under it as wide as its longest option (up to 320 px),
//!   scrolls past 320 px, checks the current option and takes arrows, typed letters,
//!   Enter and Escape. [`menu`] is Kit's popup menu of a few actions under a button,
//!   [`context_menu`] the same menu at a point (a right-click, a pane's grip). Menus
//!   take [`MenuEntry`] rows: actions with a shortcut hint or a disabled reason,
//!   separators, group labels and submenus, and are as wide as their longest row (up
//!   to 320 px). [`popover`] anchors any content to its button (Quick Appearance, a
//!   confirm). The caller owns each one's open state, so a command or a key can open
//!   it, and Kit reports clicks on the trigger, clicks outside and Escape. While open,
//!   a popup holds the keyboard: no key reaches the window behind it, and Escape
//!   closes only the popup. They need no Kit `Root`, unlike Kit's own tooltips. A menu
//!   Kit's popup menu cannot host draws its rows with [`menu_surface`], [`menu_row`],
//!   [`menu_separator_row`] and [`menu_label_row`]: a hovered or highlighted row takes
//!   the theme's `selected` fill, as Kit's rows do (`sync_theme`).
//!
//! [`sync_theme`] completes the Kit theme from Compi's colors before a window draws;
//! popups take the surface color, its text and the theme's border.
use super::workspace::motion::{self, Reveal};
use super::{
    DOT, HEIGHT_ACTION, HEIGHT_COMPACT, HEIGHT_CONTROL, HEIGHT_INLINE, HEIGHT_MENU_ROW,
    HEIGHT_SEGMENTED, ICON_GLYPH, OPACITY_DISABLED, RADIUS_CARD, RADIUS_CONTROL, SWITCH_HEIGHT,
    SWITCH_THUMB, SWITCH_WIDTH, UI_MICRO_TEXT_SIZE, UI_SMALL_TEXT_SIZE, blend_rgb, color,
    composite_rgb, ui_rems, ui_text_color, ui_text_color_for,
};
use crate::theme::{SpinnerStyle, ThemeColors};
use compi_protocol::chat::{AgentMark, ChatHarness};
use compi_protocol::program_status::ProgramState;
use gpui::{
    Anchor, AnyElement, AnyView, App, AssetSource, Bounds, ClickEvent, Context, DismissEvent, Div,
    ElementId, Entity, FocusHandle, Focusable as _, FontWeight, Global, IntoElement, KeyDownEvent,
    Keystroke, MouseButton, ParentElement, Pixels, Point, RenderOnce, ScrollHandle, SharedString,
    Stateful, StyleRefinement, Styled, Subscription, Window, anchored, canvas, deferred, div,
    prelude::*, px,
};
use gpui_base::actions::Confirm;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::kbd::Kbd;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::tag::Tag;
use gpui_component::theme::Theme;
use gpui_component::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, Selectable, Sizable as _, Size,
    ThemeStyled as _,
};
pub(super) use gpui_kit_assets::IconName;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

gpui_kit_assets::icon_assets!(
    ExtraIcons,
    [
        X,
        RotateCcw,
        ChevronsDownUp,
        List,
        ListTree,
        SquarePen,
        FileDiff,
        FileDown,
        GitBranch,
        Columns2,
        Rows2,
        Circle,
        Keyboard,
        Gauge,
        CircleArrowDown,
        SlidersHorizontal,
        Command,
        Gpu,
        Server,
        Clock,
        Bell,
        Cloud,
        Brain,
        FilePen,
        FileSearch,
        MoveRight,
        Paperclip,
        Terminal,
        Wrench,
        Image,
        RotateCcwClock,
        MessageSquare,
        MessageSquarePlus,
        FolderPlus,
        Shield,
        ShieldCheck,
        ShieldHalf,
        ShieldOff,
        FolderCog,
        FolderOpen,
        Pin,
        PinOff,
        Archive,
        ArchiveRestore,
        Trash,
        CornerDownLeft,
        Monitor,
        GitCommitHorizontal,
        GitMerge,
        Tag,
        Undo2,
        Pencil,
        CloudUpload,
    ]
);

/// Brand marks drawn in their own colours with `img`: agents' (`AgentMark::Brand`), and
/// the two sides of a Windows PC an agent can run on.
const BRAND_MARKS: &[(&str, &[u8])] = &[
    (
        "brands/omp.svg",
        include_bytes!("../../assets/brands/omp.svg"),
    ),
    (
        "brands/opencode.svg",
        include_bytes!("../../assets/brands/opencode.svg"),
    ),
    (
        "brands/pi.svg",
        include_bytes!("../../assets/brands/pi.svg"),
    ),
    (
        "brands/ubuntu.svg",
        include_bytes!("../../assets/brands/ubuntu.svg"),
    ),
    (
        "brands/windows.svg",
        include_bytes!("../../assets/brands/windows.svg"),
    ),
];

/// Where the agent's mark is in the application's assets: its brand mark
/// (`brands/<file>.svg`), or `agents/<program>.svg` for an agent drawn with a model mark,
/// which `Assets` serves in the agent's colour.
pub(super) fn agent_mark_path(harness: ChatHarness) -> String {
    match harness.entry().mark {
        AgentMark::Brand(file) => format!("brands/{file}.svg"),
        AgentMark::Model { .. } => format!("agents/{}.svg", harness.program()),
    }
}

/// The agent's model mark in its colour: the mark draws in `currentColor`, which `img`
/// has none of.
fn tinted_agent_mark(harness: ChatHarness) -> Option<Cow<'static, [u8]>> {
    let AgentMark::Model { colour, .. } = harness.entry().mark else {
        return None;
    };
    let svg = super::model_icons::for_harness(harness).and_then(super::model_icons::file)?;
    let svg = std::str::from_utf8(svg).ok()?;
    Some(Cow::Owned(
        svg.replacen("currentColor", colour, 1).into_bytes(),
    ))
}

/// The application's assets: GPUI Kit's default icons, the extra Lucide icons Compi
/// uses (`ExtraIcons`), every Lucide icon for project icons, agent marks and language
/// icons.
pub(super) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path.starts_with("brands/") {
            return Ok(BRAND_MARKS
                .iter()
                .find(|(known, _)| *known == path)
                .map(|(_, bytes)| Cow::Borrowed(*bytes)));
        }
        if let Some(harness) = path
            .strip_prefix("agents/")
            .and_then(|file| file.strip_suffix(".svg"))
            .and_then(ChatHarness::parse)
        {
            return Ok(tinted_agent_mark(harness));
        }
        if let Some(bytes) = super::language_icons::file(path)
            .or_else(|| super::model_icons::file(path))
            .or_else(|| super::lucide_icons::file(path))
        {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The colors controls derive from a Compi theme, as packed `0xTTRRGGBB` like
/// [`ThemeColors`]. Text colors meet WCAG AA (4.5:1) on every background they sit on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ControlPalette {
    /// Outline buttons: rest, hover and pressed backgrounds, and their text.
    outline: [u32; 3],
    outline_text: u32,
    soft: [u32; 3],
    soft_text: u32,
    /// Ghost buttons: hover and pressed backgrounds, the selected one, and their text.
    ghost_hover: u32,
    ghost_pressed: u32,
    selected: u32,
    well: u32,
    ghost_text: u32,
    /// An unselected option of a segmented switch.
    quiet_text: u32,
    primary: [u32; 3],
    primary_text: u32,
    danger: [u32; 3],
    danger_text: u32,
    /// Text of a select's list on the popup surface, plain and muted, at rest and
    /// highlighted.
    popup_text: u32,
    popup_muted: u32,
}

impl ControlPalette {
    /// Neutral fills are the theme's chrome roles; tinted ones blend toward the accent
    /// or error.
    fn derive(colors: &ThemeColors) -> Self {
        let background = colors.background;
        let dark = colors.is_dark();
        let surface = composite_rgb(colors.surface, background);
        let well = if dark {
            blend_rgb(background, surface, 0.55)
        } else {
            blend_rgb(surface, colors.foreground, 0.075)
        };
        let selected = if dark {
            blend_rgb(surface, colors.foreground, 0.19)
        } else {
            surface
        };
        let outline = if dark {
            [0.08, 0.14, 0.18]
        } else {
            [0.04, 0.09, 0.13]
        }
        .map(|amount| blend_rgb(surface, colors.foreground, amount));
        let soft =
            [0.10, 0.15, 0.20].map(|amount| blend_rgb(background, colors.foreground, amount));
        let ghost_pressed = colors.pressed;
        let opaque = background & 0x00ff_ffff;
        let ghost_backdrops = [
            opaque,
            composite_rgb(colors.surface_hover, opaque),
            composite_rgb(ghost_pressed, opaque),
            selected,
            well,
        ];
        // Hover and pressed move the fill away from its text, so neither loses contrast.
        let text_on_accent = ui_text_color(opaque, colors.accent);
        let away = if super::relative_luminance(text_on_accent & 0x00ff_ffff) < 0.18 {
            0xffffff
        } else {
            0x000000
        };
        let primary = [
            colors.accent,
            blend_rgb(colors.accent, away, 0.12),
            blend_rgb(colors.accent, away, 0.22),
        ];
        let danger = [0.12, 0.2, 0.28].map(|amount| blend_rgb(background, colors.error, amount));
        let popup_backdrops = [
            surface,
            composite_rgb(colors.surface_hover, surface),
            composite_rgb(colors.selected, surface),
        ];
        Self {
            outline,
            outline_text: ui_text_color_for(colors.foreground, &outline),
            soft,
            soft_text: ui_text_color_for(colors.foreground, &soft),
            ghost_hover: colors.surface_hover,
            ghost_pressed,
            selected,
            well,
            ghost_text: ui_text_color_for(colors.foreground, &ghost_backdrops),
            quiet_text: ui_text_color_for(colors.muted, &ghost_backdrops),
            primary,
            primary_text: ui_text_color_for(text_on_accent, &primary),
            danger,
            danger_text: ui_text_color_for(colors.error, &danger),
            popup_text: ui_text_color_for(colors.foreground, &popup_backdrops),
            popup_muted: ui_text_color_for(colors.muted, &popup_backdrops),
        }
    }
}

/// The window's Compi colors as controls last installed them; see [`sync_theme`].
struct ControlTheme {
    colors: ThemeColors,
    palette: ControlPalette,
}

impl Global for ControlTheme {}

fn control_theme(cx: &App) -> (ThemeColors, ControlPalette) {
    match cx.try_global::<ControlTheme>() {
        Some(theme) => (theme.colors, theme.palette),
        None => {
            let colors = *crate::theme::ThemePreset::CompiNeutral
                .definition()
                .colors();
            (colors, ControlPalette::derive(&colors))
        }
    }
}

/// Completes GPUI Kit's theme with what its buttons, checkboxes, tooltips and popups
/// read, from `colors`: corner radius, focus ring, the outline, primary and danger
/// shades with their text, and the popup surface. The caller resolves Kit's tokens
/// afterwards.
pub(super) fn sync_theme(theme: &mut Theme, colors: &ThemeColors) {
    let palette = ControlPalette::derive(colors);
    theme.radius = px(RADIUS_CONTROL);
    theme.radius_lg = px(RADIUS_CARD);
    theme.focus_ring = true;
    theme.ring = color(colors.accent);
    theme.input = color(colors.line());
    // Popups float over translucent panes and dialogs: an elevated opaque surface keeps
    // their text sharp and clearly separated from the panes underneath.
    theme.popover = color(colors.overlay());
    theme.popover_foreground = color(palette.popup_text);
    // Kit's popup menus and lists light a hovered or highlighted row with its accent:
    // that is a picked row, so it takes the selected fill, never Compi's accent.
    theme.accent = color(colors.selected);
    theme.accent_foreground = color(palette.popup_text);
    theme.button = color(palette.outline[0]);
    theme.button_hover = color(palette.outline[1]);
    theme.button_active = color(palette.outline[2]);
    theme.button_foreground = color(palette.outline_text);
    theme.primary = color(palette.primary[0]);
    theme.primary_hover = color(palette.primary[1]);
    theme.primary_active = color(palette.primary[2]);
    theme.primary_foreground = color(palette.primary_text);
    theme.button_primary = theme.primary;
    theme.button_primary_hover = theme.primary_hover;
    theme.button_primary_active = theme.primary_active;
    theme.button_primary_foreground = theme.primary_foreground;
    theme.danger = color(colors.error);
    theme.danger_hover = color(palette.danger[1]);
    theme.danger_active = color(palette.danger[2]);
    theme.danger_foreground = color(ui_text_color(colors.background, colors.error));
    theme.button_danger = color(palette.danger[0]);
    theme.button_danger_hover = color(palette.danger[1]);
    theme.button_danger_active = color(palette.danger[2]);
    theme.button_danger_foreground = color(palette.danger_text);
    // A switch's thumb is the text color on the accent, on its track when off too.
    theme.switch = color(blend_rgb(colors.background, colors.foreground, 0.3));
    theme.switch_thumb = color(palette.primary_text);
}

/// Records the colors chips and tooltips read; call after [`sync_theme`].
pub(super) fn install_colors(colors: ThemeColors, cx: &mut App) {
    cx.set_global(ControlTheme {
        palette: ControlPalette::derive(&colors),
        colors,
    });
}

/// How tall a control is, and where it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ControlSize {
    /// Embedded in a text line which cannot expand.
    Inline,
    #[default]
    Row,
    Header,
}

impl ControlSize {
    pub(super) const fn height(self) -> f32 {
        match self {
            Self::Inline => HEIGHT_INLINE,
            Self::Row => HEIGHT_COMPACT,
            Self::Header => HEIGHT_CONTROL,
        }
    }

    fn text_size(self) -> f32 {
        match self {
            Self::Inline => UI_MICRO_TEXT_SIZE,
            Self::Row | Self::Header => UI_SMALL_TEXT_SIZE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    Ghost,
    Outline,
    Soft,
    Primary,
    Danger,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type SwitchHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// A fully transparent packed color: a ghost control's fill at rest.
pub(super) const CLEAR: u32 = 0xff00_0000;

/// The element `build` makes, its hover and press tints fading in and out instead of
/// swapping at once as GPUI's `.hover()` and `.active()` do. `build` runs each frame
/// with the current [`motion::Tint`] (see [`motion::Tint::mix`]) and makes the element
/// whose pointer state counts: hovering it, and pressing the primary button on it
/// until the button comes up anywhere. The tints live with `id` among its siblings
/// and ask for frames only while they move; with reduced motion they snap. For a row
/// that only needs its background tinted, [`hover_fill`] is lighter.
pub(super) fn hover_fade<E: StatefulInteractiveElement + IntoElement + 'static>(
    id: impl Into<ElementId>,
    build: impl FnOnce(motion::Tint, &mut Window, &mut App) -> E + 'static,
) -> HoverFadeElement<E> {
    HoverFadeElement {
        id: id.into(),
        build: Some(Box::new(build)),
    }
}

type HoverBuild<E> = Box<dyn FnOnce(motion::Tint, &mut Window, &mut App) -> E>;
type SharedFade = Rc<RefCell<motion::HoverFade>>;

/// See [`hover_fade`].
pub(super) struct HoverFadeElement<E> {
    id: ElementId,
    build: Option<HoverBuild<E>>,
}

/// Tells `view` to draw again when `change` moved the fade's pointer state.
fn fade_changed(changed: bool, view: gpui::EntityId, cx: &mut App) {
    if changed {
        cx.notify(view);
    }
}

impl<E: StatefulInteractiveElement + IntoElement + 'static> gpui::Element for HoverFadeElement<E> {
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
        id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, AnyElement) {
        let fade = window.with_element_state(
            id.expect("a hover fade has an id"),
            |fade: Option<SharedFade>, _| {
                let fade = fade.unwrap_or_default();
                (fade.clone(), fade)
            },
        );
        let tint = fade.borrow_mut().tint(window);
        let view = window.current_view();
        let build = self.build.take().expect("laid out once per frame");
        let (hover, down, up, out) = (fade.clone(), fade.clone(), fade.clone(), fade);
        let mut element = build(tint, window, cx)
            .on_hover(move |hovered, _, cx| {
                fade_changed(hover.borrow_mut().set_hovered(*hovered), view, cx);
            })
            .capture_any_mouse_down(move |event, _, cx| {
                if event.button == MouseButton::Left {
                    fade_changed(down.borrow_mut().set_pressed(true), view, cx);
                }
            })
            .capture_any_mouse_up(move |event, _, cx| {
                if event.button == MouseButton::Left {
                    fade_changed(up.borrow_mut().set_pressed(false), view, cx);
                }
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                fade_changed(out.borrow_mut().set_pressed(false), view, cx);
            })
            .into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

impl<E: StatefulInteractiveElement + IntoElement + 'static> IntoElement for HoverFadeElement<E> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// A background that fades between `rest`, `hover` and `pressed` (packed colors) as
/// the pointer hovers and presses its parent's area: put it first in a `.relative()`
/// parent, which then needs no `.hover()` or `.active()` fill of its own. It fills the
/// parent, keeps its tints with `id` among its siblings, takes no pointer events from
/// what is drawn over it, and asks for frames only while it moves; with reduced motion
/// it snaps. Round it with [`HoverFill::rounded`].
pub(super) fn hover_fill(
    id: impl Into<ElementId>,
    rest: u32,
    hover: u32,
    pressed: u32,
) -> HoverFill {
    HoverFill {
        id: id.into(),
        fills: [rest, hover, pressed],
        radius: px(0.0).into(),
        held: false,
        inert: false,
    }
}

/// See [`hover_fill`].
pub(super) struct HoverFill {
    id: ElementId,
    fills: [u32; 3],
    radius: gpui::AbsoluteLength,
    held: bool,
    inert: bool,
}

impl HoverFill {
    /// Rounds its corners to `radius`.
    pub(super) fn rounded(mut self, radius: impl Into<gpui::AbsoluteLength>) -> Self {
        self.radius = radius.into();
        self
    }

    /// Shows the hover tint while `held` too, as if hovered: a keyboard highlight that
    /// fades in and out as it moves between rows.
    pub(super) fn held(mut self, held: bool) -> Self {
        self.held = held;
        self
    }

    /// Ignores the pointer while `inert` (a disabled row, or one whose owner drives its
    /// highlight through [`HoverFill::held`]): only `held` tints it.
    pub(super) fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }
}

impl gpui::Element for HoverFill {
    type RequestLayoutState = ();
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let style = gpui::Style {
            position: gpui::Position::Absolute,
            inset: gpui::Edges::all(px(0.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> gpui::Hitbox {
        window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut gpui::Hitbox,
        window: &mut Window,
        _: &mut App,
    ) {
        let (inert, held) = (self.inert, self.held);
        let fade = window.with_element_state(
            id.expect("a hover fill has an id"),
            |fade: Option<SharedFade>, _| {
                let fade = fade.unwrap_or_default();
                (fade.clone(), fade)
            },
        );
        let hovered = held || (!inert && hitbox.is_hovered(window));
        let tint = {
            let mut fade = fade.borrow_mut();
            fade.set_hovered(hovered);
            if inert {
                fade.set_pressed(false);
            }
            fade.tint(window)
        };
        let [rest, hover, pressed] = self.fills;
        let fill = tint.mix(rest, hover, pressed);
        if fill & CLEAR != CLEAR {
            let radius = self.radius.to_pixels(window.rem_size());
            window.paint_quad(gpui::fill(bounds, color(fill)).corner_radii(radius));
        }
        if inert {
            return;
        }
        let view = window.current_view();
        let hitbox = hitbox.clone();
        let moved = (fade.clone(), hitbox.clone());
        window.on_mouse_event(move |_: &gpui::MouseMoveEvent, phase, window, cx| {
            let (fade, hitbox) = &moved;
            if phase == gpui::DispatchPhase::Bubble {
                let hovered = held || hitbox.is_hovered(window);
                fade_changed(fade.borrow_mut().set_hovered(hovered), view, cx);
            }
        });
        let down = (fade.clone(), hitbox);
        window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
            let (fade, hitbox) = &down;
            if phase == gpui::DispatchPhase::Capture
                && event.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                fade_changed(fade.borrow_mut().set_pressed(true), view, cx);
            }
        });
        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
            if phase == gpui::DispatchPhase::Capture && event.button == MouseButton::Left {
                fade_changed(fade.borrow_mut().set_pressed(false), view, cx);
            }
        });
    }
}

impl IntoElement for HoverFill {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// Single-line fields use the same sizing and input modality as buttons.
pub(super) fn input(field: gpui_component::input::Input) -> impl IntoElement {
    SingleLineInput(field)
}

#[derive(IntoElement)]
struct SingleLineInput(gpui_component::input::Input);

impl RenderOnce for SingleLineInput {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        self.0
            .with_size(Size::Small)
            .h(ui_rems(HEIGHT_CONTROL))
            .focus_bordered(window.last_input_was_keyboard())
    }
}

/// A button of the editor surface. Build one with [`icon_button`] or [`text_button`].
#[derive(IntoElement)]
pub(super) struct Control {
    id: ElementId,
    icon: Option<Icon>,
    label: Option<SharedString>,
    variant: Variant,
    size: ControlSize,
    tooltip: Option<SharedString>,
    detail: Option<SharedString>,
    key: Option<&'static str>,
    disabled: Option<SharedString>,
    loading: bool,
    selected: bool,
    keyboard_focus: bool,
    /// When present, the group paints this option's selection behind the buttons.
    plate: Option<Entity<SegmentPlate>>,
    /// An unselected option of a segmented switch: muted text.
    quiet: bool,
    tab_stop: bool,
    /// The menu this button opened is showing: its tooltip would cover the menu.
    menu_open: bool,
    /// Narrows to its container, the label ending in "…" with the whole label as tooltip.
    shrink: bool,
    on_click: Option<ClickHandler>,
    /// A second icon and label after the label, with the same text.
    trailing: Option<(Icon, SharedString)>,
}

/// An icon-only ghost button with `tooltip` as its title and accessible name.
pub(super) fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Control {
    Control::new(id.into(), Variant::Ghost)
        .icon(icon)
        .tooltip(tooltip)
}

/// An outline button labeled `label`.
pub(super) fn text_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Control {
    let mut control = Control::new(id.into(), Variant::Outline);
    control.label = Some(label.into());
    control
}

impl Control {
    fn new(id: ElementId, variant: Variant) -> Self {
        Self {
            id,
            icon: None,
            label: None,
            variant,
            size: ControlSize::Row,
            tooltip: None,
            detail: None,
            key: None,
            disabled: None,
            loading: false,
            selected: false,
            keyboard_focus: false,
            plate: None,
            quiet: false,
            tab_stop: true,
            menu_open: false,
            shrink: false,
            on_click: None,
            trailing: None,
        }
    }

    /// An icon before the label, or the whole face of an icon button.
    pub(super) fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// For controls which must fit a fixed line of text, such as a diff hunk.
    pub(super) fn inline(mut self) -> Self {
        self.size = ControlSize::Inline;
        self
    }

    /// The surface owns arrow navigation instead of moving the window focus.
    pub(super) fn keyboard_focus(mut self, focused: bool) -> Self {
        self.keyboard_focus = focused;
        self
    }

    /// Standard buttons in headers, forms and dialogs.
    pub(super) fn header(mut self) -> Self {
        self.size = ControlSize::Header;
        self
    }

    /// Transparent until hovered: for actions that sit among content.
    pub(super) fn ghost(mut self) -> Self {
        self.variant = Variant::Ghost;
        self
    }

    /// A roomier, borderless action with a neutral fill.
    pub(super) fn soft(mut self) -> Self {
        self.variant = Variant::Soft;
        self
    }

    /// A ghost button's label in muted text: an offer in an empty slot (Add shortcut)
    /// that should not read as a value.
    pub(super) fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Filled with the accent: the one primary action of its surface.
    pub(super) fn primary(mut self) -> Self {
        self.variant = Variant::Primary;
        self
    }

    /// Tinted with the theme's error color: an action that throws work away.
    pub(super) fn danger(mut self) -> Self {
        self.variant = Variant::Danger;
        self
    }

    /// The tooltip's title. Icon buttons take it as their accessible name.
    pub(super) fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Hides the tooltip while the menu this button opened is showing.
    pub(super) fn menu_open(mut self, open: bool) -> Self {
        self.menu_open = open;
        self
    }

    /// Lets the button narrow to fit its container, down to nothing, instead of keeping
    /// its label's width: for labels that come from elsewhere and can be long. A cut
    /// label shows whole in the tooltip.
    pub(super) fn shrink(mut self) -> Self {
        self.shrink = true;
        self
    }

    /// A muted line under the tooltip's title: what the action does or affects.
    pub(super) fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// The key that runs the action too, shown in the tooltip; GPUI keystroke syntax
    /// (`"s"`, `"secondary-enter"`).
    pub(super) fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }

    /// Disabled while `reason` is set; the reason shows in the tooltip.
    pub(super) fn disabled_because(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        self.disabled = reason.map(Into::into);
        self
    }

    /// A spinner while the action's work runs; the control ignores the pointer meanwhile.
    pub(super) fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// The current choice of a switch, or a toggle that is on.
    pub(super) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Whether Tab reaches the control (default). Row actions turn it off: a list's own
    /// keyboard selection reaches them.
    pub(super) fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    pub(super) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Control {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        hover_fade(self.id.clone(), move |tint, window, cx| {
            self.render_at(tint, window, cx)
        })
    }
}

impl Control {
    /// Its fills at rest, hovered and pressed, and its text, as packed colors.
    fn faces(&self, palette: ControlPalette) -> ([u32; 3], u32) {
        let (fills, text) = match self.variant {
            Variant::Ghost if self.quiet => (
                [CLEAR, palette.ghost_hover, palette.ghost_pressed],
                palette.quiet_text,
            ),
            Variant::Ghost => (
                [CLEAR, palette.ghost_hover, palette.ghost_pressed],
                palette.ghost_text,
            ),
            Variant::Outline => (palette.outline, palette.outline_text),
            Variant::Soft => (palette.soft, palette.soft_text),
            Variant::Primary => (palette.primary, palette.primary_text),
            Variant::Danger => (palette.danger, palette.danger_text),
        };
        if !self.selected {
            return (fills, text);
        }
        // Selected holds its fill: the pointer does not change it.
        let on = if self.plate.is_some() {
            CLEAR
        } else if self.variant == Variant::Ghost {
            palette.selected
        } else {
            fills[2]
        };
        ([on; 3], text)
    }

    /// The control with its hover and press tints at `tint`.
    fn render_at(self, tint: motion::Tint, window: &Window, cx: &mut App) -> Stateful<Div> {
        let (colors, palette) = control_theme(cx);
        let size = self.size;
        let primary = self.variant == Variant::Primary;
        let height = ui_rems(if primary && size == ControlSize::Header {
            HEIGHT_ACTION
        } else {
            size.height()
        });
        let mut button = Button::new("control")
            .focus_ring(window.last_input_was_keyboard() && !self.keyboard_focus)
            .with_size(if size == ControlSize::Inline {
                Size::XSmall
            } else {
                Size::Small
            })
            .h(height)
            .when(self.label.is_none(), |b| b.w(height).px_0())
            .rounded(ui_rems(RADIUS_CONTROL).to_pixels(window.rem_size()))
            .tab_stop(self.tab_stop)
            .selected(self.selected)
            .disabled(self.disabled.is_some())
            .loading(self.loading)
            .when(self.shrink, |button| {
                button.flex_shrink_1().min_w_0().max_w_full()
            });
        if self.selected || self.quiet {
            button = button.toggled(self.selected);
        }
        let (fills, text) = self.faces(palette);
        button = if self.disabled.is_none() {
            // Kit swaps its hover and pressed fills at once: every state takes the
            // faded fill instead, the outline's border drawn in its own color.
            let fill = color(tint.mix(fills[0], fills[1], fills[2]));
            let outline = self.variant == Variant::Outline;
            button
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(if outline { color(colors.border) } else { fill })
                        .foreground(color(text))
                        .hover(fill)
                        .active(fill),
                )
                .bg(fill)
                .when(outline, |button| button.border_1())
                .when(
                    self.variant != Variant::Ghost
                        && size != ControlSize::Inline
                        && tint.press < 0.5,
                    |button| button.shadow_xs(),
                )
        } else {
            match self.variant {
                Variant::Ghost => button.custom(
                    ButtonCustomVariant::new(cx)
                        .foreground(color(text))
                        .active(color(fills[2])),
                ),
                Variant::Outline => button,
                Variant::Soft => button.custom(
                    ButtonCustomVariant::new(cx)
                        .color(color(palette.soft[0]))
                        .foreground(color(text)),
                ),
                Variant::Primary => button.primary(),
                Variant::Danger => button.danger(),
            }
        };
        // Compi's own spinner, in the label's colour, instead of Kit's: Kit's animates
        // every frame and ignores the chosen style.
        let spinner_tint = color(text);
        match (self.icon, self.loading) {
            (_, true) => button = button.child(spinner(spinner_tint)),
            (Some(icon), false) => button = button.icon(icon),
            (None, false) => {}
        }
        if let Some(label) = &self.label {
            let text_size = ui_rems(size.text_size());
            let accessible = match &self.trailing {
                Some((_, trailing)) => SharedString::from(format!("{label} {trailing}")),
                None => label.clone(),
            };
            button = button
                .accessibility_label(accessible)
                .px(ui_rems(match size {
                    ControlSize::Inline => 6.,
                    ControlSize::Row => 10.,
                    ControlSize::Header if primary => 15.,
                    ControlSize::Header => 12.,
                }))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(text_size)
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.clone()),
                )
                .when_some(self.trailing, |button, (icon, trailing)| {
                    button.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(text_size)
                            .child(icon.with_size(Size::XSmall))
                            .child(trailing),
                    )
                });
        } else if let Some(tooltip) = &self.tooltip {
            button = button.accessibility_label(tooltip.clone());
        }
        if let Some(on_click) = self.on_click {
            button = button.on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_click(event, window, cx);
            });
        }
        // The title is the tooltip; a label that already says it needs one only to
        // explain, to name a key or to give a reason, or when it may be cut.
        let title = self.tooltip.or_else(|| {
            (self.shrink || self.detail.is_some() || self.key.is_some() || self.disabled.is_some())
                .then(|| self.label.clone())
                .flatten()
        });
        let title = title.filter(|_| !self.menu_open);
        let detail = self.disabled.or(self.detail);
        let key = self.key;
        div()
            .id(self.id)
            .flex_none()
            .when(self.shrink, |wrapper| {
                wrapper.flex_shrink_1().min_w_0().max_w_full()
            })
            .flex()
            .items_center()
            .relative()
            .child(button)
            .when_some(self.plate, |wrapper, plate| {
                wrapper.child(
                    canvas(
                        move |bounds, _, cx| plate.read(cx).target.set(bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .when(self.keyboard_focus, |wrapper| {
                wrapper.child(keyboard_outline(RADIUS_CONTROL, cx))
            })
            .when_some(title, |wrapper, title| {
                wrapper
                    .tooltip_show_delay(tooltip_delay())
                    .tooltip(tooltip(title, detail, key))
            })
    }
}

/// A switch between options in one recessed strip: `options` are controls (from
/// [`text_button`] or [`icon_button`]), the current one [`Control::selected`].
/// Narrower than its options, it narrows
/// to its container, cutting their labels, instead of running past it.
pub(super) fn segmented(
    id: impl Into<ElementId>,
    options: impl IntoIterator<Item = Control>,
) -> Segmented {
    Segmented {
        id: id.into(),
        options: options.into_iter().collect(),
    }
}

#[derive(IntoElement)]
pub(super) struct Segmented {
    id: ElementId,
    options: Vec<Control>,
}

/// Measure the selected button in prepaint, then draw a single plate before
/// any labels. Coordinates relative to the track keep scrolling instantaneous.
#[derive(Default)]
struct SegmentPlate {
    target: Cell<Bounds<Pixels>>,
    slide: Cell<Option<Slide>>,
}

#[derive(Clone, Copy)]
struct Slide {
    index: usize,
    left: motion::Tween,
    width: motion::Tween,
}

impl Slide {
    fn at(index: usize, left: f32, width: f32) -> Self {
        let tween = |v| motion::Tween::new(v, motion::layout(), motion::ease_out_cubic);
        Self {
            index,
            left: tween(left),
            width: tween(width),
        }
    }

    fn move_to(&mut self, index: usize, left: f32, width: f32, now: Instant, reduced: bool) {
        if reduced
            || (self.index == index && (self.left.target() != left || self.width.target() != width))
        {
            *self = Self::at(index, left, width);
        } else if self.index != index {
            self.index = index;
            self.left
                .start_at(self.left.value_at(now), left, now, false);
            self.width
                .start_at(self.width.value_at(now), width, now, false);
        }
    }
}

impl RenderOnce for Segmented {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (colors, palette) = control_theme(cx);
        let mut track = div()
            .id(self.id.clone())
            .relative()
            .min_w_0()
            .max_w_full()
            .flex()
            .items_center()
            .h(ui_rems(HEIGHT_SEGMENTED))
            .p(ui_rems(3.))
            .gap(ui_rems(2.))
            .rounded(ui_rems(RADIUS_CONTROL + 3.))
            .bg(color(palette.well));
        if let Some(index) = self.options.iter().position(|o| o.selected) {
            let plate = window.use_keyed_state(child_id(&self.id, "plate"), cx, |_, _| {
                SegmentPlate::default()
            });
            self.options[index].plate = Some(plate.clone());
            track = track.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let plate = plate.read(cx);
                        let mut target = plate.target.get();
                        let left = f32::from(target.left() - bounds.left());
                        let width = f32::from(target.size.width);
                        let now = Instant::now();
                        let mut slide = plate
                            .slide
                            .get()
                            .unwrap_or_else(|| Slide::at(index, left, width));
                        slide.move_to(index, left, width, now, motion::reduced());
                        plate.slide.set(Some(slide));
                        if !slide.left.finished(now) || !slide.width.finished(now) {
                            window.request_animation_frame();
                        }
                        target.origin.x = bounds.left() + px(slide.left.value_at(now));
                        target.size.width = px(slide.width.value_at(now));
                        let radius = ui_rems(RADIUS_CONTROL).to_pixels(window.rem_size());
                        window.paint_drop_shadows(
                            target,
                            radius.into(),
                            &[plate_shadow(colors.is_dark())],
                        );
                        window.paint_quad(
                            gpui::fill(target, color(palette.selected))
                                .corner_radii(radius)
                                .border_widths(px(1.))
                                .border_color(color(colors.foreground).opacity(0.09)),
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        track.children(self.options.into_iter().map(|mut option| {
            option.variant = Variant::Ghost;
            option.size = ControlSize::Row;
            option.quiet = !option.selected;
            option.shrink = true;
            option
        }))
    }
}

/// A labeled checkbox. Build with [`checkbox`].
#[derive(IntoElement)]
pub(super) struct CheckControl {
    id: ElementId,
    label: SharedString,
    checked: bool,
    size: ControlSize,
    tooltip: Option<SharedString>,
    detail: Option<SharedString>,
    disabled: Option<SharedString>,
    on_toggle: Option<ToggleHandler>,
}

/// A checkbox labeled `label`, checked when `checked`.
pub(super) fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
) -> CheckControl {
    CheckControl {
        id: id.into(),
        label: label.into(),
        checked,
        size: ControlSize::Row,
        tooltip: None,
        detail: None,
        disabled: None,
        on_toggle: None,
    }
}

impl CheckControl {
    pub(super) fn header(mut self) -> Self {
        self.size = ControlSize::Header;
        self
    }

    pub(super) fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub(super) fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub(super) fn disabled_because(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        self.disabled = reason.map(Into::into);
        self
    }

    /// Runs with the new state when the box is clicked or toggled from the keyboard.
    pub(super) fn on_toggle(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CheckControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (colors, _) = control_theme(cx);
        let fill = hover_fill(
            child_id(&self.id, "hover"),
            CLEAR,
            colors.surface_hover,
            colors.pressed,
        )
        .rounded(ui_rems(RADIUS_CONTROL))
        .inert(self.disabled.is_some());
        let mut check = Checkbox::new("check")
            .focus_ring(window.last_input_was_keyboard())
            .label(self.label)
            .checked(self.checked)
            .with_size(Size::Medium)
            .disabled(self.disabled.is_some())
            .text_size(ui_rems(self.size.text_size()))
            .font_weight(FontWeight::MEDIUM);
        if let Some(on_toggle) = self.on_toggle {
            check = check.on_click(move |checked, window, cx| {
                cx.stop_propagation();
                on_toggle(*checked, window, cx);
            });
        }
        let detail = self.disabled.or(self.detail);
        div()
            .id(self.id)
            .relative()
            .flex_none()
            .h(ui_rems(self.size.height()))
            .px_1()
            .flex()
            .items_center()
            .child(fill)
            .child(check)
            .when_some(self.tooltip, |wrapper, title| {
                wrapper
                    .tooltip_show_delay(tooltip_delay())
                    .tooltip(tooltip(title, detail, None))
            })
    }
}

/// An on/off switch. Build with [`switch`].
#[derive(IntoElement)]
pub(super) struct SwitchControl {
    id: ElementId,
    checked: bool,
    keyboard_focus: Option<bool>,
    label: Option<SharedString>,
    on_toggle: Option<SwitchHandler>,
}

/// An on/off switch on Kit's base switch, on when `checked`: the accent
/// when on. Its knob slides and its track fades over [`motion::PRESS`]'s time. It has
/// no text of its own; the row beside it says what it turns on.
pub(super) fn switch(id: impl Into<ElementId>, checked: bool) -> SwitchControl {
    SwitchControl {
        id: id.into(),
        checked,
        keyboard_focus: None,
        label: None,
        on_toggle: None,
    }
}

impl SwitchControl {
    /// Settings manages its own tab order instead of focusing each switch.
    pub(super) fn keyboard_focus(mut self, focused: bool) -> Self {
        self.keyboard_focus = Some(focused);
        self
    }

    /// The name a screen reader announces: the setting's title.
    pub(super) fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Runs with the requested state when the switch is clicked or toggled from the
    /// keyboard; a `cx.listener` fits.
    pub(super) fn on_toggle(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

/// The switch's knob travel: the track's width less the knob and its insets.
const SWITCH_TRAVEL: f32 = SWITCH_WIDTH - SWITCH_HEIGHT;

/// A switch `level` of the way on (0 off, 1 on): its track color between `off` and
/// `on` (packed) and how far its knob has travelled from the left.
fn switch_face(level: f32, off: u32, on: u32) -> (u32, f32) {
    let level = level.clamp(0.0, 1.0);
    (motion::fade_rgb(off, on, level), SWITCH_TRAVEL * level)
}

impl RenderOnce for SwitchControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (colors, palette) = control_theme(cx);
        let checked = self.checked;
        let focus = window
            .use_keyed_state(child_id(&self.id, "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = window.last_input_was_keyboard()
            && self
                .keyboard_focus
                .unwrap_or_else(|| focus.is_focused(window));
        let level = window
            .use_keyed_state(child_id(&self.id, "knob"), cx, |_, _| {
                Reveal::at(checked, motion::PRESS)
            })
            .update(cx, |knob, _| knob.frame(checked, window));
        let off = blend_rgb(colors.background, colors.foreground, 0.37);
        let (track, travel) = switch_face(level, off, palette.primary[0]);
        let thumb = motion::fade_rgb(
            ui_text_color(colors.foreground, off),
            palette.primary_text,
            level,
        );
        let radius = ui_rems(SWITCH_HEIGHT);
        let mut control = gpui_base::Switch::new(child_id(&self.id, "switch"))
            .checked(checked)
            .track_focus(&focus)
            .flex()
            .items_center()
            .child(
                gpui_base::SwitchTrack::new(child_id(&self.id, "track"))
                    .checked(checked)
                    .w(ui_rems(SWITCH_WIDTH))
                    .h(ui_rems(SWITCH_HEIGHT))
                    .flex_shrink_0()
                    .rounded(radius)
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .justify_start()
                    .pl(
                        ui_rems((SWITCH_HEIGHT - SWITCH_THUMB) / 2.).to_pixels(window.rem_size())
                            - px(1.),
                    )
                    .bg(color(track))
                    .when(focused, |track| track.focus_ring_style(window, cx))
                    .child(
                        gpui_base::SwitchThumb::new(checked)
                            .rounded(radius)
                            .size(ui_rems(SWITCH_THUMB))
                            .left(ui_rems(travel))
                            .shadow_xs()
                            .bg(color(thumb)),
                    ),
            );
        if let Some(label) = self.label {
            control = control.accessibility_label(label);
        }
        if let Some(on_toggle) = self.on_toggle {
            control = control.on_change(move |checked, _, window, cx| {
                cx.stop_propagation();
                on_toggle(&checked, window, cx);
            });
        }
        div()
            .id(self.id)
            .flex_none()
            .h(ui_rems(ControlSize::Header.height()))
            .flex()
            .items_center()
            .child(control)
    }
}

/// Pointer selection keeps the current keyboard stop, not its outline. Read the
/// window's input mode at paint time so switching input never changes layout.
pub(super) fn keyboard_outline(radius: f32, cx: &App) -> impl IntoElement + use<> {
    let accent = color(control_theme(cx).0.accent);
    let radius: gpui::AbsoluteLength = ui_rems(radius).into();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if window.last_input_was_keyboard() {
                window.paint_quad(
                    gpui::outline(bounds, accent, gpui::BorderStyle::Solid)
                        .corner_radii(radius.to_pixels(window.rem_size()))
                        .border_widths(px(1.0)),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Keyboard highlight for surfaces that keep their own focus (Settings, dialogs).
pub(super) fn highlight(highlighted: bool, child: impl IntoElement, cx: &App) -> Div {
    div()
        .relative()
        .flex_none()
        .max_w_full()
        .child(child)
        .when(highlighted, |wrapper| {
            wrapper.child(keyboard_outline(RADIUS_CONTROL, cx))
        })
}

/// The one empty, loading or error state of a pane, list or picker: 13 px muted text
/// centred in its space, with optional actions under it. Errors start "Could not"; no
/// hero mark, no larger title.
pub(super) fn empty_state(
    message: impl Into<SharedString>,
    actions: Option<AnyElement>,
    cx: &App,
) -> Div {
    let (colors, _) = control_theme(cx);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .px_4()
        .text_center()
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .text_color(color(colors.muted))
        .child(message.into())
        .when_some(actions, |state, actions| {
            state.child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(actions),
            )
        })
}

/// The one inline error line, under the thing that failed: 13 px in the theme's
/// error color, made legible on `background`. Says "Could not …".
pub(super) fn inline_error(message: impl Into<SharedString>, background: u32, cx: &App) -> Div {
    let (colors, _) = control_theme(cx);
    div()
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .text_color(color(ui_text_color(colors.error, background)))
        .child(message.into())
}

/// What a chip's text says about its subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChipTone {
    /// A plain fact: Read-only, staged.
    Neutral,
    /// Work that goes away: a deletion.
    Danger,
    /// Text in a theme color (packed like [`ThemeColors`]), made legible on the chip.
    Tint(u32),
}

/// A small non-interactive label: a change's kind, Read-only, staged.
pub(super) fn chip(label: impl Into<SharedString>, tone: ChipTone) -> Chip {
    Chip {
        label: label.into(),
        tone,
    }
}

#[derive(IntoElement)]
pub(super) struct Chip {
    label: SharedString,
    tone: ChipTone,
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (colors, _) = control_theme(cx);
        let background = colors.surface_hover;
        let text = match self.tone {
            ChipTone::Neutral => colors.muted,
            ChipTone::Danger => colors.error,
            ChipTone::Tint(tint) => tint,
        };
        Tag::custom(
            color(background),
            color(ui_text_color(text, background)),
            color(background),
        )
        .with_size(Size::XSmall)
        .rounded(ui_rems(RADIUS_CONTROL))
        .flex_none()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .child(self.label)
    }
}

/// A non-interactive icon in `tint`, 12 px: a row's fold chevron, a tab's kind mark.
pub(super) fn glyph(icon: IconName, tint: gpui::Hsla) -> Icon {
    Icon::new(icon).with_size(Size::XSmall).text_color(tint)
}

/// The spinner style every working indicator draws (Settings → Appearance → Spinner),
/// as `SpinnerStyle::ALL`'s index; set by each window before it draws.
static SPINNER_STYLE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static SPINNER_EPOCH: std::sync::LazyLock<std::time::Instant> =
    std::sync::LazyLock::new(std::time::Instant::now);
thread_local! {
    /// Views with a spinner step already scheduled, by step length.
    static SPINNER_STEPS: std::cell::RefCell<std::collections::HashSet<(gpui::EntityId, u64)>> =
        Default::default();
}
/// A spinner's box, in pixels: a glyph's. Its frames are drawn on a square this size.
const SPINNER_SIZE: f32 = ICON_GLYPH;

pub(super) fn set_spinner_style(style: SpinnerStyle) {
    SPINNER_STYLE.store(style as u8, std::sync::atomic::Ordering::Relaxed);
}

fn spinner_style() -> SpinnerStyle {
    let index = SPINNER_STYLE.load(std::sync::atomic::Ordering::Relaxed);
    SpinnerStyle::ALL
        .get(usize::from(index))
        .copied()
        .unwrap_or_default()
}

/// How long each style shows one frame. Kit's spinner animates every frame, and every
/// frame redraws the whole window, so one running tool kept the window drawing at the
/// display's rate and made scrolling beside it lag; these step a few times a second.
fn spinner_step(style: SpinnerStyle) -> u64 {
    match style {
        SpinnerStyle::Spokes => 100,
        SpinnerStyle::Arc => 75,
        SpinnerStyle::Grid => 110,
        SpinnerStyle::Braille => 80,
    }
}

/// A working spinner in `tint`, in the chosen style. Its view is drawn again once per
/// step, and only while the spinner is painted.
pub(super) fn spinner(tint: gpui::Hsla) -> AnyElement {
    spinner_at(spinner_style(), tint, SPINNER_SIZE)
}

/// A spinner of `style`, `size` pixels square, turning: Settings' preview of the chosen
/// style and of the one under the pointer.
pub(super) fn spinner_at(style: SpinnerStyle, tint: gpui::Hsla, size: f32) -> AnyElement {
    let step = spinner_step(style);
    let frame = (SPINNER_EPOCH.elapsed().as_millis() / u128::from(step)) as usize;
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            paint_spinner(style, frame, tint, bounds, window);
            next_spinner_step(step, window, cx);
        },
    )
    .flex_none()
    .size(ui_rems(size))
    .into_any_element()
}

/// A spinner of `style`, `size` pixels square, standing on its first frame: Settings'
/// preview of a style neither chosen nor under the pointer, which costs no redraws.
pub(super) fn spinner_still(style: SpinnerStyle, tint: gpui::Hsla, size: f32) -> AnyElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_spinner(style, 0, tint, bounds, window),
    )
    .flex_none()
    .size(ui_rems(size))
    .into_any_element()
}

/// Living status indicator for sidebar rows and terminal panes:
/// - `Working`: mini Compi spinner (uses the user's chosen `SpinnerStyle`, static when
///   motion is reduced).
/// - `Blocked` ("Needs you"): amber dot with a breathing outer pulse ring.
/// - `Done`: calm green dot with a subtle translucent halo.
/// - `Error`: crisp red dot with a subtle danger halo.
/// - `Idle`: quiet muted micro-dot.
pub(super) fn status_indicator(state: ProgramState, tint: gpui::Hsla) -> AnyElement {
    const BOX: f32 = 12.0;
    match state {
        ProgramState::Working => {
            let icon = if motion::reduced() {
                spinner_still(spinner_style(), tint, 11.0)
            } else {
                spinner_at(spinner_style(), tint, 11.0)
            };
            div()
                .flex_none()
                .size(ui_rems(BOX))
                .flex()
                .items_center()
                .justify_center()
                .child(icon)
                .into_any_element()
        }
        ProgramState::Blocked => {
            let reduced = motion::reduced();
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let cx_pt = bounds.origin.x + bounds.size.width * 0.5;
                    let cy_pt = bounds.origin.y + bounds.size.height * 0.5;
                    let (ring_r, ring_alpha) = if reduced {
                        (px(4.75), 0.30_f32)
                    } else {
                        let phase = ((SPINNER_EPOCH.elapsed().as_millis() % 1800) as f32) / 1800.0;
                        // Smooth expand-and-fade pulse ring.
                        let eased = 1.0 - (1.0 - phase).powi(2);
                        let r = 3.2 + 2.6 * eased;
                        let a = 0.46 * (1.0 - eased);
                        (px(r), a)
                    };
                    if ring_alpha > 0.01 {
                        window.paint_quad(
                            gpui::outline(
                                gpui::Bounds::new(
                                    gpui::point(cx_pt - ring_r, cy_pt - ring_r),
                                    gpui::size(ring_r * 2.0, ring_r * 2.0),
                                ),
                                tint.opacity(ring_alpha),
                                gpui::BorderStyle::Solid,
                            )
                            .corner_radii(ring_r),
                        );
                    }
                    let core_r = px(2.75);
                    window.paint_quad(
                        gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(cx_pt - core_r, cy_pt - core_r),
                                gpui::size(core_r * 2.0, core_r * 2.0),
                            ),
                            tint,
                        )
                        .corner_radii(core_r),
                    );
                    if !reduced {
                        next_spinner_step(60, window, cx);
                    }
                },
            )
            .flex_none()
            .size(ui_rems(BOX))
            .into_any_element()
        }
        ProgramState::Done => div()
            .flex_none()
            .size(ui_rems(BOX))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(ui_rems(9.5))
                    .rounded_full()
                    .bg(tint.opacity(0.14))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(ui_rems(5.5)).rounded_full().bg(tint)),
            )
            .into_any_element(),
        ProgramState::Error => div()
            .flex_none()
            .size(ui_rems(BOX))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(ui_rems(10.0))
                    .rounded_full()
                    .bg(tint.opacity(0.20))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(ui_rems(6.0)).rounded_full().bg(tint)),
            )
            .into_any_element(),
        ProgramState::Idle => div()
            .flex_none()
            .size(ui_rems(BOX))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(ui_rems(5.0))
                    .rounded_full()
                    .bg(tint.opacity(0.55)),
            )
            .into_any_element(),
    }
}

/// A discrete effort ring (`None` draws a dashed `auto` ring; `Some(fraction)` fills
/// clockwise from 12 o'clock). Reuses the spinner's vector arc geometry.
pub(super) fn effort_ring(fraction: Option<f32>, tint: gpui::Hsla, size: f32) -> AnyElement {
    effort_ring_tier(fraction, tint, size, 0, 0.85, true)
}

/// Effort ring styled with Compi's 7-tier minimal color + glow progression (`0 = off ..
/// 6 = max`): clean ring for `0..=2`, soft halo for `3..=4`, stronger halo + tinted core
/// for `5` (`xhigh`), and dual-layer ember aura + center spark dot for `6` (`max`).
pub(super) fn effort_ring_tier(
    fraction: Option<f32>,
    tint: gpui::Hsla,
    size: f32,
    tier: u8,
    breath: f32,
    dark: bool,
) -> AnyElement {
    let pulse = 0.76 + 0.24 * breath.clamp(0.0, 1.0);
    let scale = if dark { 1.0 } else { 0.55 };
    let shadows = match tier {
        0..=2 => Vec::new(),
        3 => vec![
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.26 * pulse * scale))
                .blur_radius(px(5.0)),
        ],
        4 => vec![
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.38 * pulse * scale))
                .blur_radius(px(7.0)),
        ],
        5 => vec![
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.50 * pulse * scale))
                .blur_radius(px(9.0)),
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.28 * pulse * scale))
                .blur_radius(px(3.5)),
        ],
        _ => vec![
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.62 * pulse * scale))
                .blur_radius(px(11.0 + 1.5 * breath)),
            gpui::BoxShadow::new(px(0.0), px(0.0), tint.opacity(0.42 * pulse * scale))
                .blur_radius(px(4.0)),
        ],
    };
    let core_bg = match tier {
        5 => tint.opacity(if dark { 0.14 } else { 0.10 }),
        6.. => tint.opacity(if dark { 0.22 * pulse } else { 0.14 }),
        _ => gpui::transparent_black(),
    };
    let spark_alpha = if tier >= 6 {
        Some((0.72 + 0.28 * breath.clamp(0.0, 1.0)).min(1.0))
    } else {
        None
    };
    div()
        .flex_none()
        .size(ui_rems(size))
        .rounded_full()
        .bg(core_bg)
        .when(!shadows.is_empty(), |ring| ring.shadow(shadows))
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_ring(fraction, tint, spark_alpha, bounds, window),
            )
            .size_full(),
        )
        .into_any_element()
}

/// A threshold ring for context usage (`0.0..=1.0`).
pub(super) fn context_ring(fraction: f32, tint: gpui::Hsla, size: f32) -> AnyElement {
    effort_ring(Some(fraction.clamp(0.0, 1.0)), tint, size)
}

fn paint_ring(
    fraction: Option<f32>,
    tint: gpui::Hsla,
    spark_alpha: Option<f32>,
    bounds: gpui::Bounds<Pixels>,
    window: &mut Window,
) {
    use std::f32::consts::TAU;
    let scale = f32::from(bounds.size.width.min(bounds.size.height)) / SPINNER_SIZE;
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let at = |x: f32, y: f32| gpui::point(px(left + x * scale), px(top + y * scale));
    let fill = |points: Vec<Point<Pixels>>, color: gpui::Hsla, window: &mut Window| {
        let mut path = gpui::PathBuilder::fill();
        path.add_polygon(&points, true);
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    match fraction {
        None => {
            // Dashed ring for automatic / unresolved effort.
            const DASHES: usize = 6;
            let step = TAU / DASHES as f32;
            for i in 0..DASHES {
                let start = i as f32 * step + 0.14;
                let arc: Vec<_> = thick_arc(4.5, 0.8, start, step * 0.56, true)
                    .into_iter()
                    .map(|(x, y)| at(x, y))
                    .collect();
                fill(arc, tint.opacity(0.65), window);
            }
        }
        Some(fraction) => {
            let track: Vec<_> = thick_arc(4.5, 0.8, 0.0, TAU, false)
                .into_iter()
                .map(|(x, y)| at(x, y))
                .collect();
            fill(track, tint.opacity(0.20), window);
            let clamped = fraction.clamp(0.0, 1.0);
            if clamped >= 0.995 {
                let full: Vec<_> = thick_arc(4.5, 0.85, 0.0, TAU, false)
                    .into_iter()
                    .map(|(x, y)| at(x, y))
                    .collect();
                fill(full, tint, window);
            } else if clamped > 0.01 {
                let arc: Vec<_> = thick_arc(4.5, 0.85, 0.0, clamped * TAU, true)
                    .into_iter()
                    .map(|(x, y)| at(x, y))
                    .collect();
                fill(arc, tint, window);
            }
            if let Some(alpha) = spark_alpha {
                // Tiny luminous core dot inside a Max ring.
                const SEGMENTS: usize = 12;
                let dot: Vec<_> = (0..SEGMENTS)
                    .map(|i| {
                        let a = i as f32 * TAU / SEGMENTS as f32;
                        at(6.0 + 1.55 * a.cos(), 6.0 + 1.55 * a.sin())
                    })
                    .collect();
                fill(dot, tint.opacity(alpha), window);
            }
        }
    }
}

/// Paints `style`'s frame `frame` into `bounds`, drawn on a 12-unit square.
fn paint_spinner(
    style: SpinnerStyle,
    frame: usize,
    tint: gpui::Hsla,
    bounds: gpui::Bounds<Pixels>,
    window: &mut Window,
) {
    use std::f32::consts::{FRAC_PI_4, PI, TAU};
    let scale = f32::from(bounds.size.width.min(bounds.size.height)) / SPINNER_SIZE;
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let at = |x: f32, y: f32| gpui::point(px(left + x * scale), px(top + y * scale));
    let fill = |points: Vec<Point<Pixels>>, tint: gpui::Hsla, window: &mut Window| {
        let mut path = gpui::PathBuilder::fill();
        path.add_polygon(&points, true);
        if let Ok(path) = path.build() {
            window.paint_path(path, tint);
        }
    };
    let dot = |x: f32, y: f32, side: f32, radius: f32, tint: gpui::Hsla, window: &mut Window| {
        window.paint_quad(
            gpui::fill(
                gpui::Bounds::new(at(x, y), gpui::size(px(side * scale), px(side * scale))),
                tint,
            )
            .corner_radii(px(radius * scale)),
        );
    };
    // Clockwise from twelve o'clock: the outward direction at `angle`.
    let outward = |angle: f32| (angle.sin(), -angle.cos());
    match style {
        SpinnerStyle::Spokes => {
            let head = frame % 8;
            for spoke in 0..8 {
                let behind = (head + 8 - spoke) % 8;
                let alpha = (1.0 - behind as f32 * 0.13).max(0.16);
                let (dx, dy) = outward(spoke as f32 * FRAC_PI_4);
                let from = (6.0 + 2.4 * dx, 6.0 + 2.4 * dy);
                let to = (6.0 + 5.1 * dx, 6.0 + 5.1 * dy);
                let points = capsule(from, to, 0.8)
                    .into_iter()
                    .map(|(x, y)| at(x, y))
                    .collect();
                fill(points, tint.opacity(alpha), window);
            }
        }
        SpinnerStyle::Arc => {
            let ring: Vec<_> = thick_arc(4.6, 0.75, 0.0, TAU, false)
                .into_iter()
                .map(|(x, y)| at(x, y))
                .collect();
            fill(ring, tint.opacity(0.18), window);
            let start = (frame % 16) as f32 * TAU / 16.0;
            let arc = thick_arc(4.6, 0.75, start, PI * 0.6, true)
                .into_iter()
                .map(|(x, y)| at(x, y))
                .collect();
            fill(arc, tint, window);
        }
        SpinnerStyle::Grid => {
            // A wave crosses the diagonals, then rests for two frames.
            let wave = (frame % 7) as i32;
            for row in 0..3 {
                for column in 0..3 {
                    let alpha = match (wave - (row + column)).abs() {
                        0 => 1.0,
                        1 => 0.5,
                        _ => 0.18,
                    };
                    let (x, y) = (1.0 + column as f32 * 3.7, 1.0 + row as f32 * 3.7);
                    dot(x, y, 2.6, 0.7, tint.opacity(alpha), window);
                }
            }
        }
        SpinnerStyle::Braille => {
            const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
            let lit = FRAMES[frame % FRAMES.len()] as u32 - 0x2800;
            // Dots 1–3 down the left column, 4–6 down the right.
            for dot_index in 0..6 {
                let (column, row) = (dot_index / 3, dot_index % 3);
                let alpha = if lit & (1 << dot_index) != 0 {
                    1.0
                } else {
                    0.16
                };
                let (x, y) = (3.1 + column as f32 * 3.5, 1.6 + row as f32 * 3.25);
                dot(x, y, 2.3, 1.15, tint.opacity(alpha), window);
            }
        }
    }
}

/// The outline of a round-ended stroke from `from` to `to`, `radius` either side.
fn capsule(from: (f32, f32), to: (f32, f32), radius: f32) -> Vec<(f32, f32)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy).max(f32::EPSILON);
    let (dx, dy) = (dx / length, dy / length);
    let (nx, ny) = (-dy, dx);
    const CAP: usize = 6;
    let mut points = Vec::with_capacity(2 * (CAP + 1));
    for (end, sign) in [(to, 1.0), (from, -1.0)] {
        for step in 0..=CAP {
            let phi = step as f32 / CAP as f32 * std::f32::consts::PI;
            let (cos, sin) = (phi.cos(), phi.sin());
            points.push((
                end.0 + sign * radius * (nx * cos + dx * sin),
                end.1 + sign * radius * (ny * cos + dy * sin),
            ));
        }
    }
    points
}

/// The outline of a ring segment around the 12-unit square's centre, `radius` out and
/// `half_width` either side, clockwise from `start` (radians from twelve o'clock) for
/// `sweep`; `round` ends it with round caps, else it is a closed ring.
fn thick_arc(radius: f32, half_width: f32, start: f32, sweep: f32, round: bool) -> Vec<(f32, f32)> {
    const SEGMENTS: usize = 32;
    let along =
        |angle: f32, distance: f32| (6.0 + distance * angle.sin(), 6.0 - distance * angle.cos());
    let count = ((sweep / std::f32::consts::TAU) * SEGMENTS as f32)
        .ceil()
        .max(2.0) as usize;
    let angle = |step: usize| start + sweep * step as f32 / count as f32;
    let mut points: Vec<(f32, f32)> = (0..=count)
        .map(|step| along(angle(step), radius + half_width))
        .collect();
    if !round {
        // A full ring: outer circle, then the inner one the other way round.
        points.extend(
            (0..=count)
                .rev()
                .map(|step| along(angle(step), radius - half_width)),
        );
        return points;
    }
    let cap = |centre_angle: f32, forward: bool, points: &mut Vec<(f32, f32)>| {
        let (cx, cy) = along(centre_angle, radius);
        let (ox, oy) = (centre_angle.sin(), -centre_angle.cos());
        let (tx, ty) = (centre_angle.cos(), centre_angle.sin());
        let sign = if forward { 1.0 } else { -1.0 };
        for step in 1..6 {
            let phi = step as f32 / 6.0 * std::f32::consts::PI;
            let (cos, sin) = (phi.cos(), phi.sin());
            points.push((
                cx + half_width * (sign * ox * cos + sign * tx * sin),
                cy + half_width * (sign * oy * cos + sign * ty * sin),
            ));
        }
    };
    cap(angle(count), true, &mut points);
    points.extend(
        (0..=count)
            .rev()
            .map(|step| along(angle(step), radius - half_width)),
    );
    cap(angle(0), false, &mut points);
    points
}

/// Draws the painting view again when the next frame of a `step`-millisecond spinner
/// comes up.
fn next_spinner_step(step: u64, window: &mut Window, cx: &mut App) {
    let view = window.current_view();
    if !SPINNER_STEPS.with_borrow_mut(|steps| steps.insert((view, step))) {
        return;
    }
    let wait = step - (SPINNER_EPOCH.elapsed().as_millis() % u128::from(step)) as u64;
    window
        .spawn(cx, async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(wait))
                .await;
            SPINNER_STEPS.with_borrow_mut(|steps| steps.remove(&(view, step)));
            let _ = cx.update(|_, cx| cx.notify(view));
        })
        .detach();
}

/// Where a tooltip anchors relative to the pointer or chrome edge so it stays clear
/// of the hovered item.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TooltipPlacement {
    /// Below the pointer (flips above near the window's bottom edge).
    Cursor,
    /// Just outside the right edge of a vertical column (such as the sidebar).
    RightOf(f32),
    /// Just underneath a horizontal bar (such as the top tab strip).
    BelowY(f32),
}

/// Computes the window-space anchor corner and origin for a tooltip so it never covers
/// the element under the pointer.
fn tooltip_anchor_point(
    placement: TooltipPlacement,
    mouse: Point<Pixels>,
    viewport: gpui::Size<Pixels>,
) -> (Anchor, Point<Pixels>) {
    let mx = f32::from(mouse.x);
    let my = f32::from(mouse.y);
    let vh = f32::from(viewport.height);
    match placement {
        TooltipPlacement::Cursor => {
            if my + 96.0 > vh {
                (
                    Anchor::BottomLeft,
                    gpui::point(px(mx), px((my - 12.0).max(8.0))),
                )
            } else {
                (Anchor::TopLeft, gpui::point(px(mx), px(my + 18.0)))
            }
        }
        TooltipPlacement::RightOf(right_x) => {
            let x = right_x + 8.0;
            if my + 96.0 > vh {
                (
                    Anchor::BottomLeft,
                    gpui::point(px(x), px((my + 14.0).min(vh - 8.0))),
                )
            } else {
                let top_floor = super::CHROME_HEIGHT + 6.0;
                (
                    Anchor::TopLeft,
                    gpui::point(px(x), px((my - 14.0).max(top_floor))),
                )
            }
        }
        TooltipPlacement::BelowY(bottom_y) => (
            Anchor::TopLeft,
            gpui::point(px((mx - 16.0).max(8.0)), px(bottom_y + 6.0)),
        ),
    }
}

/// A tooltip with `title`, an optional muted `detail` line and an optional `key`
/// (GPUI keystroke syntax) as Kit's `Kbd`, anchored clear of the pointer.
pub(super) fn tooltip(
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    key: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_placed(TooltipPlacement::Cursor, title, detail, key)
}

/// An icon displayed beside a tooltip title or detail row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TooltipIcon {
    Glyph(IconName),
    Svg(&'static str),
    Image(&'static str),
    Dot(u32),
}

/// One structured metadata row inside a [`TooltipCard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TooltipRow {
    pub(super) icon: Option<TooltipIcon>,
    pub(super) text: SharedString,
}

impl TooltipRow {
    pub(super) fn new(icon: Option<TooltipIcon>, text: impl Into<SharedString>) -> Self {
        Self {
            icon,
            text: text.into(),
        }
    }
}

/// A rich structured hover card with an optional leading icon, live status badge,
/// and icon-aligned detail rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TooltipCard {
    pub(super) leading: Option<TooltipIcon>,
    pub(super) title: SharedString,
    pub(super) badge: Option<(SharedString, u32)>,
    pub(super) rows: Vec<TooltipRow>,
}

/// A tooltip anchored cleanly below `bottom_y` (for tab bar items and top-bar icons),
/// so hovering never covers the chip or button.
pub(super) fn tooltip_below_y(
    bottom_y: f32,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    key: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_placed(TooltipPlacement::BelowY(bottom_y), title, detail, key)
}

/// A rich icon-aligned hover card positioned near the cursor.
pub(super) fn tooltip_card_cursor(
    card: TooltipCard,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_card_placed(TooltipPlacement::Cursor, card)
}

/// A rich icon-aligned hover card anchored to the right of `right_x` (for sidebar cards
/// and headers).
pub(super) fn tooltip_card_beside_x(
    right_x: f32,
    card: TooltipCard,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_card_placed(TooltipPlacement::RightOf(right_x), card)
}

/// A rich icon-aligned hover card anchored cleanly below `bottom_y` (for tab chips).
pub(super) fn tooltip_card_below_y(
    bottom_y: f32,
    card: TooltipCard,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_card_placed(TooltipPlacement::BelowY(bottom_y), card)
}

fn tooltip_placed(
    placement: TooltipPlacement,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    key: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let title = title.into();
    tooltip_until_press(move |window, cx| {
        let mouse = window.mouse_position();
        let viewport = window.viewport_size();
        let (anchor, position) = tooltip_anchor_point(placement, mouse, viewport);
        let (title, detail) = (title.clone(), detail.clone());
        cx.new(move |_| CompiTooltip {
            body: CompiTooltipBody::Text { title, detail, key },
            anchor,
            position,
        })
        .into()
    })
}

fn tooltip_card_placed(
    placement: TooltipPlacement,
    card: TooltipCard,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    tooltip_until_press(move |window, cx| {
        let mouse = window.mouse_position();
        let viewport = window.viewport_size();
        let (anchor, position) = tooltip_anchor_point(placement, mouse, viewport);
        let card = card.clone();
        cx.new(move |_| CompiTooltip {
            body: CompiTooltipBody::Card(card),
            anchor,
            position,
        })
        .into()
    })
}

enum CompiTooltipBody {
    Text {
        title: SharedString,
        detail: Option<SharedString>,
        key: Option<&'static str>,
    },
    Card(TooltipCard),
}

/// Compi's elevated tooltip view, anchored in window space so it stays clear of the
/// hovered item and wraps cleanly inside a bounded width.
struct CompiTooltip {
    body: CompiTooltipBody,
    anchor: Anchor,
    position: Point<Pixels>,
}

impl gpui::Render for CompiTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.body {
            CompiTooltipBody::Text { title, detail, key } => {
                tooltip_text(title.clone(), detail.clone(), *key, window, cx)
            }
            CompiTooltipBody::Card(card) => tooltip_card(card, window, cx),
        };
        anchored()
            .anchor(self.anchor)
            .position(self.position)
            .snap_to_window_with_margin(px(8.0))
            .child(content)
    }
}

thread_local! {
    /// Mouse presses and wheel scrolls so far, in any window.
    static POINTER_PRESSES: Cell<u64> = const { Cell::new(0) };
    /// How many tooltips show, and when the last one went.
    static TOOLTIPS: Cell<(usize, Option<Instant>)> = const { Cell::new((0, None)) };
}

/// Counts a mouse press or wheel scroll; every window's root calls it before the
/// element under the pointer sees the event.
pub(super) fn note_pointer_press() {
    POINTER_PRESSES.set(POINTER_PRESSES.get() + 1);
}

/// `build`, unless the pointer was pressed or scrolled since the frame that made it.
/// GPUI shows a tooltip half a second after the hover began, built with that frame's
/// builder and kept while the pointer stays inside that frame's bounds. A click or scroll
/// in between would bring up a tooltip for what it may have moved or changed, and leave
/// it there; such a tooltip is empty instead, and the next hover shows a current one.
/// The tooltip fades in, unless it shows at once ([`tooltip_delay`]).
pub(super) fn tooltip_until_press(
    build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let presses = POINTER_PRESSES.get();
    move |window, cx| {
        if POINTER_PRESSES.get() == presses {
            let tooltip = build(window, cx);
            cx.new(|_| TooltipFade::new(tooltip, Instant::now())).into()
        } else {
            cx.new(|_| gpui::EmptyView).into()
        }
    }
}

/// GPUI's wait before a tooltip shows.
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
/// How long after a tooltip goes the next one still shows at once.
const TOOLTIP_SKIP_DELAY: Duration = Duration::from_millis(300);

/// Another tooltip shows (`showing` of them), or the last went at `gone` less than
/// [`TOOLTIP_SKIP_DELAY`] before `now`: the next one shows at once.
fn tooltips_warm(showing: usize, gone: Option<Instant>, now: Instant) -> bool {
    showing > 0 || gone.is_some_and(|gone| now.saturating_duration_since(gone) < TOOLTIP_SKIP_DELAY)
}

/// The wait before a trigger's tooltip shows: none while another tooltip shows or has
/// just gone, so moving along a row of buttons shows each at once and unfaded; GPUI's
/// half second otherwise. Give it to `tooltip_show_delay` beside each `tooltip`: GPUI
/// takes the wait as the trigger is drawn.
pub(super) fn tooltip_delay() -> Duration {
    let (showing, gone) = TOOLTIPS.get();
    if tooltips_warm(showing, gone, Instant::now()) {
        Duration::ZERO
    } else {
        TOOLTIP_DELAY
    }
}

/// A tooltip that fades in over [`motion::overlay_in()`] once its wait is over, or shows
/// at once when another tooltip showed just before it. It counts itself among the
/// tooltips showing while it lives.
struct TooltipFade {
    tooltip: AnyView,
    instant: bool,
}

impl TooltipFade {
    fn new(tooltip: AnyView, now: Instant) -> Self {
        let (showing, gone) = TOOLTIPS.get();
        TOOLTIPS.set((showing + 1, gone));
        Self {
            tooltip,
            instant: tooltips_warm(showing, gone, now),
        }
    }
}

impl Drop for TooltipFade {
    fn drop(&mut self) {
        let (showing, _) = TOOLTIPS.get();
        TOOLTIPS.set((showing.saturating_sub(1), Some(Instant::now())));
    }
}

impl gpui::Render for TooltipFade {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.instant {
            return div().child(self.tooltip.clone()).into_any_element();
        }
        motion::reveal(
            "tooltip",
            true,
            motion::OVERLAY,
            self.tooltip.clone(),
            |tooltip, frame| {
                div()
                    .opacity(frame.progress)
                    .child(tooltip)
                    .into_any_element()
            },
        )
        .into_any_element()
    }
}

/// Cutout inset around Compi's own tooltip card over WebView2 browser panes.
const TOOLTIP_INSET: (f32, f32) = (1.0, 1.0);
/// Maximum width of a tooltip card so long paths or branch names wrap cleanly instead
/// of stretching across adjacent panes.
const TOOLTIP_MAX_WIDTH: f32 = 300.0;

/// Compi's elevated tooltip surface: compact width, crisp rim, soft shadow, and browser
/// cutout so tooltips float cleanly above every pane.
fn tooltip_text(
    title: SharedString,
    detail: Option<SharedString>,
    key: Option<&'static str>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let (colors, _) = control_theme(cx);
    let muted = color(super::modal_text_color(colors.muted, &colors));
    let lines: Vec<String> = detail
        .as_deref()
        .into_iter()
        .flat_map(|text| text.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    div()
        .relative()
        .max_w(px(TOOLTIP_MAX_WIDTH))
        .px_2p5()
        .py_1p5()
        .rounded(px(RADIUS_CARD))
        .bg(color(colors.overlay()))
        .border_1()
        .border_color(color(colors.line_strong()))
        .shadow(overlay_shadow(colors.is_dark()))
        .text_size(px(UI_SMALL_TEXT_SIZE))
        .text_color(color(colors.foreground))
        .flex()
        .flex_col()
        .gap_0p5()
        .children(super::workspace::browser::above_pages(
            TOOLTIP_INSET,
            window,
            cx,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(16.0))
                .child(div().min_w_0().child(title))
                .children(key.and_then(kbd).map(|key| {
                    key.outline()
                        .flex_none()
                        .text_color(muted)
                        .text_size(px(UI_MICRO_TEXT_SIZE))
                        .font_weight(FontWeight::NORMAL)
                })),
        )
        .when(!lines.is_empty(), |card| {
            card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .text_size(px(UI_MICRO_TEXT_SIZE))
                    .line_height(px(15.0))
                    .text_color(muted)
                    .children(lines.into_iter().map(|line| div().min_w_0().child(line))),
            )
        })
        .into_any_element()
}

fn render_tooltip_icon(icon: TooltipIcon, size: f32, tint: gpui::Hsla) -> AnyElement {
    match icon {
        TooltipIcon::Glyph(name) => Icon::new(name)
            .size(px(size))
            .text_color(tint)
            .into_any_element(),
        TooltipIcon::Svg(path) => gpui::svg()
            .path(path)
            .flex_none()
            .size(px(size))
            .text_color(tint)
            .into_any_element(),
        TooltipIcon::Image(path) => gpui::img(path)
            .flex_none()
            .size(px(size))
            .into_any_element(),
        TooltipIcon::Dot(rgb) => div()
            .flex_none()
            .size(px((size * 0.55).max(6.0)))
            .rounded_full()
            .bg(color(rgb))
            .into_any_element(),
    }
}

/// Compi's structured hover card with leading icon, live status pill, and icon-aligned
/// metadata rows.
fn tooltip_card(card: &TooltipCard, window: &Window, cx: &App) -> AnyElement {
    let (colors, _) = control_theme(cx);
    let muted = color(super::modal_text_color(colors.muted, &colors));
    let fg = color(colors.foreground);
    let lead_w = 15.0;
    div()
        .relative()
        .max_w(px(TOOLTIP_MAX_WIDTH))
        .px_2p5()
        .py_2()
        .rounded(px(RADIUS_CARD))
        .bg(color(colors.overlay()))
        .border_1()
        .border_color(color(colors.line_strong()))
        .shadow(overlay_shadow(colors.is_dark()))
        .text_size(px(UI_SMALL_TEXT_SIZE))
        .text_color(fg)
        .flex()
        .flex_col()
        .gap_1p5()
        .children(super::workspace::browser::above_pages(
            TOOLTIP_INSET,
            window,
            cx,
        ))
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_2p5()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .children(card.leading.map(|icon| {
                            div()
                                .flex_none()
                                .w(px(lead_w))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(render_tooltip_icon(icon, 14.0, fg))
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(FontWeight::MEDIUM)
                                .line_height(px(16.0))
                                .child(card.title.clone()),
                        ),
                )
                .children(card.badge.as_ref().map(|(label, badge_rgb)| {
                    let badge_bg = blend_rgb(colors.overlay(), *badge_rgb, 0.16);
                    let badge_border = blend_rgb(colors.overlay(), *badge_rgb, 0.36);
                    let badge_ink = color(super::modal_text_color(*badge_rgb, &colors));
                    div()
                        .flex_none()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(color(badge_bg))
                        .border_1()
                        .border_color(color(badge_border))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(UI_MICRO_TEXT_SIZE))
                        .line_height(px(14.0))
                        .text_color(badge_ink)
                        .child(
                            div()
                                .flex_none()
                                .size(px(5.5))
                                .rounded_full()
                                .bg(color(*badge_rgb)),
                        )
                        .child(label.clone())
                })),
        )
        .when(!card.rows.is_empty(), |surface| {
            surface.child(
                div()
                    .pt_1()
                    .border_t_1()
                    .border_color(color(colors.line_subtle()))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(UI_MICRO_TEXT_SIZE))
                    .line_height(px(15.0))
                    .text_color(muted)
                    .children(card.rows.iter().map(|row| {
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children(row.icon.map(|icon| {
                                div()
                                    .flex_none()
                                    .w(px(lead_w))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(render_tooltip_icon(icon, 12.0, muted))
                            }))
                            .child(div().min_w_0().flex_1().child(row.text.clone()))
                    })),
            )
        })
        .into_any_element()
}

/// Kit's `Kbd` for a key in GPUI keystroke syntax.
pub(super) fn kbd(key: &str) -> Option<Kbd> {
    Keystroke::parse(key).ok().map(Kbd::new)
}

/// A key in GPUI keystroke syntax as the platform writes it (Ctrl+Shift+W), for a
/// title that carries its shortcut in text.
pub(super) fn key_label(key: &str) -> String {
    Keystroke::parse(key).map_or_else(|_| key.to_owned(), |key| Kbd::format(&key))
}

/// Moves the keyboard focus to the next (or previous) control inside `within`, wrapping
/// around inside it; controls elsewhere in the window are skipped. Returns whether a
/// control took the focus.
pub(super) fn cycle_focus(
    within: &FocusHandle,
    forward: bool,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let start = window.focused(cx);
    // Bounded: the window's tab stops are finite, and the walk stops once it is back.
    for _ in 0..512 {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let Some(focused) = window.focused(cx) else {
            return false;
        };
        if Some(&focused) == start.as_ref() {
            return false;
        }
        if focused != *within && within.contains_focused(window, cx) {
            return true;
        }
    }
    false
}

/// Widest a select's list or a menu grows; longer items truncate.
const POPUP_MAX_WIDTH: f32 = 320.0;
/// Tallest a select's list grows before it scrolls.
const POPUP_MAX_HEIGHT: f32 = 320.0;
/// How long typed letters keep extending a select's type-to-jump prefix.
const TYPE_AHEAD_WINDOW: Duration = Duration::from_millis(800);

type OpenHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;
type KeyHandler = Rc<dyn Fn(&Keystroke, &mut Window, &mut App)>;
type PickHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// What a popup opens from. Kit's popover takes a [`Selectable`] trigger; the caller
/// already draws the open state.
#[derive(IntoElement)]
struct Trigger {
    element: AnyElement,
    /// The popup fading out after Kit closed it, drawn from here (see [`popup_ghost`]).
    ghost: Option<AnyElement>,
    open: bool,
}

impl Selectable for Trigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for Trigger {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // A block inside Kit's block trigger box lays the trigger out as before.
        div().child(self.element).children(self.ghost)
    }
}

/// A child id of `id`, for the state a popup keeps beside Kit's.
fn child_id(id: &ElementId, name: &'static str) -> ElementId {
    ElementId::NamedChild(Arc::new(id.clone()), name.into())
}

/// The focus a popup's content takes while it is open; it lives as long as the
/// control is drawn, so Kit's popover can move focus to it as it opens.
fn popup_focus(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    window
        .use_keyed_state(child_id(id, "focus"), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone()
}

/// A popup's motion beside Kit's popover state: its [`Reveal`], whether it was open
/// last frame, and where its surface rests (window coordinates) for drawing it while
/// it fades out after Kit has closed it.
struct PopupMotion {
    reveal: Reveal,
    open: bool,
    bounds: Option<Bounds<Pixels>>,
}

/// What a popup draws this frame.
struct PopupFrame {
    motion: Rc<RefCell<PopupMotion>>,
    /// 0 hidden to 1 shown.
    progress: f32,
    /// Where it sits against where it rests: it grows from its anchor.
    shift: Point<Pixels>,
    /// It opened this frame.
    opened: bool,
    /// Closed but still fading out from where it rested.
    ghost: Option<Bounds<Pixels>>,
}

/// `id`'s popup motion for a frame in which it is `open` or not, growing from its
/// `anchor` corner.
fn popup_frame(
    id: &ElementId,
    open: bool,
    anchor: Anchor,
    window: &mut Window,
    cx: &mut App,
) -> PopupFrame {
    let motion = window
        .use_keyed_state(child_id(id, "motion"), cx, |_, _| {
            Rc::new(RefCell::new(PopupMotion {
                reveal: Reveal::hidden(motion::OVERLAY),
                open: false,
                bounds: None,
            }))
        })
        .read(cx)
        .clone();
    let (progress, shift, opened, ghost) = {
        let mut state = motion.borrow_mut();
        let opened = open && !state.open;
        state.open = open;
        let progress = state.reveal.frame(open, window);
        let shift = state.bounds.map_or_else(Point::default, |bounds| {
            motion::grow_offset(anchor, bounds.size, progress)
        });
        let fading = !open && state.reveal.visible_at(Instant::now());
        (progress, shift, opened, state.bounds.filter(|_| fading))
    };
    PopupFrame {
        motion,
        progress,
        shift,
        opened,
        ghost,
    }
}

/// Kit's popover surface at `frame`: faded, moved as it grows from `anchor`, and
/// measured where it rests for its fade out.
fn animate_popover(popover: Popover, frame: &PopupFrame, anchor: Anchor, rem: Pixels) -> Popover {
    // Kit insets its surface by a quarter rem from the trigger side.
    let inset = rem * 0.25;
    let (shift, motion) = (frame.shift, frame.motion.clone());
    let popover = popover.opacity(frame.progress).left(shift.x);
    let popover = match anchor {
        Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => {
            popover.bottom(inset - shift.y)
        }
        _ => popover.top(inset + shift.y),
    };
    popover.child(
        canvas(
            move |bounds, _, _| {
                motion.borrow_mut().bounds = Some(Bounds::new(bounds.origin - shift, bounds.size));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// A closed popup's `surface`, fading out over where it rested (`bounds`) at `frame`.
/// It takes no clicks while it goes: a click on it lands nowhere.
fn popup_ghost(
    bounds: Bounds<Pixels>,
    frame: &PopupFrame,
    surface: impl IntoElement,
) -> AnyElement {
    deferred(
        anchored().position(bounds.origin + frame.shift).child(
            div()
                .relative()
                .w(bounds.size.width)
                .opacity(frame.progress)
                .child(surface)
                .child(div().absolute().inset_0().occlude()),
        ),
    )
    .with_priority(gpui_base::POPUP_PRIORITY)
    .into_any_element()
}

/// Kit's popover under `trigger`, controlled by `open`: a click on the trigger, a
/// click outside and Escape report the new state through `on_open_change`. `ghost` is
/// the popup fading out after it closed.
fn kit_popover(
    id: ElementId,
    trigger: AnyElement,
    ghost: Option<AnyElement>,
    open: bool,
    anchor: Anchor,
    on_open_change: Option<OpenHandler>,
) -> Popover {
    Popover::new(id)
        .anchor(anchor)
        .open(open)
        .trigger(Trigger {
            element: trigger,
            ghost,
            open,
        })
        .when_some(on_open_change, |popover, handler| {
            popover.on_open_change(move |open, window, cx| handler(open, window, cx))
        })
}

/// The content of a popup holding the keyboard: `on_key` sees every key except
/// Escape, which closes the popup, and no key reaches the window behind it. Kit's
/// popover turns Enter and Space into its Confirm action; it arrives as `enter`. A key
/// typing a character while a text field inside the popup has the keyboard (a search)
/// goes on to the field: on Windows, a key down marked handled never becomes its
/// character.
fn popup_keys(focus: &FocusHandle, on_key: Option<KeyHandler>) -> Div {
    let confirm = on_key.clone();
    let own = focus.clone();
    div()
        .track_focus(focus)
        .on_action(move |_: &Confirm, window, cx| {
            if let (Some(on_key), Ok(enter)) = (&confirm, Keystroke::parse("enter")) {
                on_key(&enter, window, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let modifiers = &event.keystroke.modifiers;
            let types = event.keystroke.key_char.is_some()
                && !modifiers.control
                && !modifiers.alt
                && !modifiers.platform;
            if types && own.contains_focused(window, cx) && !own.is_focused(window) {
                return;
            }
            cx.stop_propagation();
            if let Some(on_key) = &on_key {
                on_key(&event.keystroke, window, cx);
            }
        })
}

/// Content anchored to a trigger. Build with [`popover`].
#[derive(IntoElement)]
pub(super) struct PopoverControl {
    id: ElementId,
    trigger: AnyElement,
    open: bool,
    anchor: Anchor,
    on_open_change: Option<OpenHandler>,
    on_key: Option<KeyHandler>,
    content: Option<AnyElement>,
    full_width: bool,
    offset: Pixels,
}

/// A popover attached to `trigger`, open while `open`. The caller owns the state:
/// commands and keys open it by setting `open`, and [`PopoverControl::on_open_change`]
/// reports a click on the trigger, a click outside and Escape.
pub(super) fn popover(
    id: impl Into<ElementId>,
    trigger: impl IntoElement,
    open: bool,
) -> PopoverControl {
    PopoverControl {
        id: id.into(),
        trigger: trigger.into_any_element(),
        open,
        anchor: Anchor::TopLeft,
        on_open_change: None,
        on_key: None,
        content: None,
        full_width: false,
        offset: px(0.),
    }
}

impl PopoverControl {
    /// The popover's corner that meets the trigger; the default, top left, opens it
    /// below the trigger.
    pub(super) fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// Gap between the trigger and the popover, along the anchor's side.
    pub(super) fn offset(mut self, offset: Pixels) -> Self {
        self.offset = offset;
        self
    }

    pub(super) fn on_open_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }

    /// Keys while the popover is open; see [`popup_keys`].
    pub(super) fn on_key(
        mut self,
        handler: impl Fn(&Keystroke, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key = Some(Rc::new(handler));
        self
    }

    /// Lets the trigger fill its slot, as a list row does.
    pub(super) fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// What the popover shows. Built only while it is open, it snaps shut; given while
    /// it fades out after closing too, it goes with an overlay's exit.
    pub(super) fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }
}

impl RenderOnce for PopoverControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = popup_focus(&self.id, window, cx);
        let rem = window.rem_size();
        let frame = popup_frame(&self.id, self.open, self.anchor, window, cx);
        let content = self.content.map(|content| at_rem(rem, content));
        let (content, ghost) = if self.open {
            (content, None)
        } else {
            let ghost = content.zip(frame.ghost).map(|(content, bounds)| {
                popup_ghost(
                    bounds,
                    &frame,
                    div()
                        .flex()
                        .flex_col()
                        .popover_style(cx)
                        .p_3()
                        .child(div().child(content)),
                )
            });
            (None, ghost)
        };
        kit_popover(
            self.id,
            self.trigger,
            ghost,
            self.open,
            self.anchor,
            self.on_open_change,
        )
        .offset(self.offset)
        .track_focus(&focus)
        .when(self.full_width, |popover| {
            popover.trigger_style(StyleRefinement::default().w_full())
        })
        .when_some(content, |popover, content| {
            animate_popover(popover, &frame, self.anchor, rem)
                .child(popup_keys(&focus, self.on_key).child(content))
        })
    }
}

/// `content` of a popup at `rem`, the rem where its trigger is: a popup draws after
/// the rest of the window, outside any part scaled to its own text size (Settings, a
/// chat), and would otherwise lose that size.
fn at_rem(rem: Pixels, content: impl IntoElement) -> AnyElement {
    super::workspace::rem_scope::WithRemSize {
        rem,
        child: content.into_any_element(),
    }
    .into_any_element()
}

/// Draws an option's mark beside its label; `true` in the closed control.
type OptionPreview = Rc<dyn Fn(bool, &App) -> AnyElement>;

/// One choice of a [`select`].
#[derive(Clone)]
pub(super) struct SelectOption {
    label: SharedString,
    detail: Option<SharedString>,
    font: Option<SharedString>,
    disabled: bool,
    preview: Option<OptionPreview>,
    auditionable: bool,
    removable: bool,
}

pub(super) fn select_option(label: impl Into<SharedString>) -> SelectOption {
    SelectOption {
        label: label.into(),
        detail: None,
        font: None,
        disabled: false,
        preview: None,
        auditionable: false,
        removable: false,
    }
}

impl SelectOption {
    /// A small muted line under the label.
    pub(super) fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Draws the label and detail in `family`: a font list shows each font.
    pub(super) fn font(mut self, family: impl Into<SharedString>) -> Self {
        self.font = Some(family.into());
        self
    }

    /// Remains visible, with a reason, but cannot be picked by pointer or keyboard.
    pub(super) fn disabled_because(mut self, reason: impl Into<SharedString>) -> Self {
        self.disabled = true;
        self.detail = Some(reason.into());
        self
    }

    /// Draws a sample before the label. Only the selected or highlighted sample is active.
    pub(super) fn preview(mut self, draw: impl Fn(bool, &App) -> AnyElement + 'static) -> Self {
        self.preview = Some(Rc::new(draw));
        self
    }

    /// Offers Play without making the option a selection.
    pub(super) fn auditionable(mut self) -> Self {
        self.auditionable = true;
        self
    }

    /// Offers Remove without making the option a selection.
    pub(super) fn removable(mut self) -> Self {
        self.removable = true;
        self
    }
}

/// A choice among options. Build with [`select`].
#[derive(IntoElement)]
pub(super) struct Select {
    id: ElementId,
    placeholder: SharedString,
    options: Rc<[SelectOption]>,
    selected: Option<usize>,
    open: bool,
    focused: bool,
    anchor: Anchor,
    full_width: bool,
    on_open_change: Option<OpenHandler>,
    on_audition: Option<Rc<dyn Fn(usize) -> String>>,
    on_remove: Option<PickHandler>,
    on_pick: Option<PickHandler>,
}

/// A select showing `options[selected]`, its list open while `open`. The closed
/// control is as wide as its value; the list opens under it, as wide as its longest
/// option up to a cap, with the current one checked. Arrows, Home and End move, typed
/// letters jump to a matching option, Enter picks, Escape closes.
pub(super) fn select(
    id: impl Into<ElementId>,
    options: impl IntoIterator<Item = SelectOption>,
    selected: Option<usize>,
    open: bool,
) -> Select {
    Select {
        id: id.into(),
        placeholder: SharedString::default(),
        options: options.into_iter().collect(),
        selected,
        open,
        focused: false,
        anchor: Anchor::TopLeft,
        full_width: false,
        on_open_change: None,
        on_audition: None,
        on_remove: None,
        on_pick: None,
    }
}

impl Select {
    /// What the closed control shows while no option is selected.
    pub(super) fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// The accent ring of a surface that tracks its own keyboard focus (Settings).
    pub(super) fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Which corner of the list meets the trigger; [`Anchor::TopRight`] for a select at
    /// the right end of a row, so its list opens leftward instead of past the edge.
    pub(super) fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// Fills its slot instead of fitting its value, so a column of selects lines up.
    pub(super) fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub(super) fn on_open_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }

    /// Plays an auditionable option and returns the message shown below the list.
    pub(super) fn on_audition(mut self, handler: impl Fn(usize) -> String + 'static) -> Self {
        self.on_audition = Some(Rc::new(handler));
        self
    }

    /// Removes an option by index without picking it.
    pub(super) fn on_remove(
        mut self,
        handler: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_remove = Some(Rc::new(handler));
        self
    }

    /// Runs with the picked option's index; the list closes after it.
    pub(super) fn on_pick(
        mut self,
        handler: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_pick = Some(Rc::new(handler));
        self
    }
}

/// An open select list's keyboard position.
struct SelectList {
    highlight: usize,
    typed: String,
    typed_at: Option<Instant>,
    scroll: ScrollHandle,
    audition_result: Option<SharedString>,
}

/// Where typing `typed` jumps from `from`: the next option starting with it, or for a
/// repeated letter the next option starting with that letter.
fn jump_target(options: &[SelectOption], from: usize, typed: &str) -> Option<usize> {
    let mut letters = typed.chars();
    let first = letters.next()?;
    let (prefix, start) = if letters.all(|letter| letter == first) {
        (first.to_string(), from + 1)
    } else {
        (typed.to_owned(), from)
    };
    (0..options.len())
        .map(|offset| (start + offset) % options.len())
        .find(|&index| {
            !options[index].disabled && options[index].label.to_lowercase().starts_with(&prefix)
        })
}

/// The first available choice at or beyond `start` in the given direction, wrapping.
fn available_option(options: &[SelectOption], start: usize, forward: bool) -> Option<usize> {
    let count = options.len();
    (0..count)
        .map(|offset| (start + if forward { offset } else { count - offset }) % count)
        .find(|&index| !options[index].disabled)
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (colors, palette) = control_theme(cx);
        let focus = popup_focus(&self.id, window, cx);
        let current = self.selected.and_then(|index| self.options.get(index));
        let ring = (self.open || self.focused) && window.last_input_was_keyboard();
        let fill = hover_fill(
            child_id(&self.id, "hover"),
            palette.outline[0],
            palette.outline[1],
            palette.outline[1],
        )
        .rounded(ui_rems(RADIUS_CONTROL - 1.0));
        let trigger =
            div()
                .id(child_id(&self.id, "trigger"))
                .relative()
                .when(self.full_width, |trigger| trigger.w_full())
                .when(!self.full_width, |trigger| {
                    trigger.flex_none().max_w(ui_rems(POPUP_MAX_WIDTH))
                })
                .h(ui_rems(ControlSize::Header.height()))
                .px_2p5()
                .font_weight(FontWeight::MEDIUM)
                .shadow_xs()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(ui_rems(RADIUS_CONTROL))
                .border_1()
                .border_color(color(if ring { colors.accent } else { colors.border }))
                .child(fill)
                .cursor_pointer()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .text_color(color(palette.outline_text))
                .children(
                    current
                        .and_then(|option| option.preview.as_ref())
                        .map(|draw| draw(true, cx)),
                )
                .child(
                    div()
                        .min_w_0()
                        .when(self.full_width, |label| label.flex_1())
                        .truncate()
                        .when_some(
                            current.and_then(|option| option.font.clone()),
                            |label, font| label.font_family(font),
                        )
                        .child(current.map_or_else(
                            || self.placeholder.clone(),
                            |option| option.label.clone(),
                        )),
                )
                .child(glyph(IconName::ChevronDown, color(palette.outline_text)))
                .into_any_element();
        let rem = window.rem_size();
        let frame = popup_frame(&self.id, self.open, self.anchor, window, cx);
        let list = (self.open || frame.ghost.is_some())
            .then(|| at_rem(rem, self.render_list(&focus, palette, window, cx)));
        let (content, ghost) = match (self.open, list, frame.ghost) {
            (true, list, _) => (list, None),
            (false, Some(list), Some(bounds)) => {
                let surface = div().flex().flex_col().popover_style(cx).p_1().child(list);
                (None, Some(popup_ghost(bounds, &frame, surface)))
            }
            (false, _, _) => (None, None),
        };
        kit_popover(
            self.id,
            trigger,
            ghost,
            self.open,
            self.anchor,
            self.on_open_change,
        )
        .track_focus(&focus)
        .p_1()
        .when(self.full_width, |popover| {
            popover.trigger_style(StyleRefinement::default().w_full())
        })
        .when_some(content, |popover, content| {
            animate_popover(popover, &frame, self.anchor, rem).child(content)
        })
    }
}

impl Select {
    fn render_list(
        &self,
        focus: &FocusHandle,
        palette: ControlPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let selected = self.selected;
        let list = window.use_keyed_state(child_id(&self.id, "list"), cx, |_, _| {
            let highlight =
                available_option(&self.options, selected.unwrap_or(0), true).unwrap_or(0);
            let scroll = ScrollHandle::new();
            scroll.scroll_to_item(highlight);
            SelectList {
                highlight,
                typed: String::new(),
                typed_at: None,
                scroll,
                audition_result: None,
            }
        });
        let (highlight, scroll, audition_result) = {
            let list = list.read(cx);
            (
                list.highlight,
                list.scroll.clone(),
                list.audition_result.clone(),
            )
        };
        let pick: PickHandler = {
            let on_pick = self.on_pick.clone();
            let on_open_change = self.on_open_change.clone();
            Rc::new(move |index, window, cx| {
                if let Some(on_pick) = &on_pick {
                    on_pick(index, window, cx);
                }
                if let Some(on_open_change) = &on_open_change {
                    on_open_change(&false, window, cx);
                }
            })
        };
        let audition = self.on_audition.as_ref().map(|handler| -> PickHandler {
            let handler = handler.clone();
            let list = list.clone();
            Rc::new(move |index, _, cx| {
                let result = handler(*index).into();
                list.update(cx, |list, cx| {
                    list.audition_result = Some(result);
                    cx.notify();
                });
            })
        });
        let options = self.options.clone();
        let on_key: KeyHandler = {
            let list = list.clone();
            let audition = audition.clone();
            let remove = self.on_remove.clone();
            let pick = pick.clone();
            Rc::new(move |key, window, cx| {
                let count = options.len();
                if count == 0 {
                    return;
                }
                let current = list.read(cx).highlight;
                let next = match key.key.as_str() {
                    "up" => available_option(&options, (current + count - 1) % count, false),
                    "down" => available_option(&options, (current + 1) % count, true),
                    "home" | "pageup" => available_option(&options, 0, true),
                    "end" | "pagedown" => available_option(&options, count - 1, false),
                    "enter" => {
                        if options.get(current).is_some_and(|option| !option.disabled) {
                            pick(&current, window, cx);
                        }
                        return;
                    }
                    "right"
                        if !key.modifiers.control
                            && !key.modifiers.alt
                            && !key.modifiers.platform =>
                    {
                        if let Some(audition) = &audition
                            && options
                                .get(current)
                                .is_some_and(|option| option.auditionable && !option.disabled)
                        {
                            audition(&current, window, cx);
                        }
                        return;
                    }
                    "delete" | "backspace" if remove.is_some() => {
                        if let Some(remove) = &remove
                            && options[current].removable
                            && !options[current].disabled
                        {
                            remove(&current, window, cx);
                        }
                        return;
                    }
                    _ => {
                        let modified =
                            key.modifiers.control || key.modifiers.alt || key.modifiers.platform;
                        let Some(letter) = key.key_char.as_deref().filter(|_| !modified) else {
                            return;
                        };
                        list.update(cx, |list, _| {
                            let now = Instant::now();
                            if list
                                .typed_at
                                .is_none_or(|at| now.duration_since(at) > TYPE_AHEAD_WINDOW)
                            {
                                list.typed.clear();
                            }
                            list.typed.push_str(&letter.to_lowercase());
                            list.typed_at = Some(now);
                            jump_target(&options, current, &list.typed)
                        })
                    }
                };
                let Some(next) = next else { return };
                list.update(cx, |list, cx| {
                    list.highlight = next;
                    list.scroll.scroll_to_item(next);
                    cx.notify();
                });
            })
        };
        let rows = self.options.iter().enumerate().map(|(index, option)| {
            let pick = pick.clone();
            let list = list.clone();
            let play = audition
                .as_ref()
                .filter(|_| option.auditionable && !option.disabled);
            let remove = self
                .on_remove
                .as_ref()
                .filter(|_| option.removable && !option.disabled);
            div()
                .id(index)
                .min_h(ui_rems(HEIGHT_MENU_ROW))
                .px_2()
                .py_0p5()
                .flex()
                .items_center()
                .gap_2()
                .relative()
                .rounded(ui_rems(RADIUS_CONTROL))
                .when(option.disabled, |row| row.opacity(OPACITY_DISABLED))
                .when(!option.disabled, |row| {
                    // The highlight follows the pointer (below) and the keys, fading as
                    // it moves; the pointer alone does not tint a row.
                    row.child(
                        hover_fill("hover", CLEAR, palette.selected, palette.selected)
                            .rounded(ui_rems(RADIUS_CONTROL))
                            .held(index == highlight)
                            .inert(true),
                    )
                    .cursor_pointer()
                    .on_mouse_move(move |_, _, cx| {
                        if list.read(cx).highlight == index {
                            return;
                        }
                        list.update(cx, |list, cx| {
                            list.highlight = index;
                            cx.notify();
                        });
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        pick(&index, window, cx);
                    })
                })
                .child(
                    div()
                        .w(ui_rems(ICON_GLYPH))
                        .flex_none()
                        .when(selected == Some(index), |mark| {
                            mark.child(glyph(IconName::Check, color(palette.popup_text)))
                        }),
                )
                .children(
                    option
                        .preview
                        .as_ref()
                        .map(|draw| draw(selected == Some(index) || index == highlight, cx)),
                )
                .child(
                    div()
                        .min_w_0()
                        .when(audition.is_some(), |text| text.flex_1())
                        .flex()
                        .flex_col()
                        .when_some(option.font.clone(), |text, font| text.font_family(font))
                        .child(
                            div()
                                .truncate()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .text_color(color(palette.popup_text))
                                .child(option.label.clone()),
                        )
                        .when_some(option.detail.clone(), |text, detail| {
                            text.child(
                                div()
                                    .truncate()
                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .text_color(color(palette.popup_muted))
                                    .child(detail),
                            )
                        }),
                )
                .when_some(play, |row, play| {
                    let play = play.clone();
                    row.child(
                        icon_button(
                            ("option-play", index),
                            IconName::Play,
                            format!("Play {}", option.label),
                        )
                        .ghost()
                        .tab_stop(false)
                        .on_click(move |_, window, cx| play(&index, window, cx)),
                    )
                })
                .when_some(remove, |row, remove| {
                    let remove = remove.clone();
                    row.child(
                        icon_button(
                            ("option-remove", index),
                            IconName::X,
                            format!("Remove {}", option.label),
                        )
                        .ghost()
                        .tab_stop(false)
                        .on_click(move |_, window, cx| remove(&index, window, cx)),
                    )
                })
        });
        popup_keys(focus, Some(on_key))
            .when(audition.is_some(), |panel| {
                panel.flex().flex_col().max_w(ui_rems(POPUP_MAX_WIDTH))
            })
            .child(
                div()
                    .id(child_id(&self.id, "options"))
                    .min_w(ui_rems(160.0))
                    .max_w(ui_rems(POPUP_MAX_WIDTH))
                    .max_h(ui_rems(POPUP_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .flex()
                    .flex_col()
                    .gap_px()
                    .children(rows),
            )
            .when(audition.is_some(), |panel| {
                panel.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(color(palette.popup_muted))
                        .child(audition_result.unwrap_or_else(|| {
                            if self.options.iter().any(|option| option.removable) {
                                "→ Play · Enter choose · Delete remove".into()
                            } else {
                                "→ Play · Enter choose".into()
                            }
                        })),
                )
            })
    }
}

/// One action of a menu.
#[derive(Clone)]
pub(super) struct MenuItem {
    label: SharedString,
    /// A shortcut hint, in GPUI keystroke syntax.
    key: Option<SharedString>,
    /// Why the action is unavailable; shown under its label.
    reason: Option<SharedString>,
    disabled: bool,
    /// A check mark before the label: the option is on.
    checked: bool,
    /// A colour dot before the label.
    swatch: Option<gpui::Hsla>,
    /// An icon before the label.
    icon: Option<IconName>,
    on_select: ClickHandler,
}

/// A menu action labeled `label`.
pub(super) fn menu_item(
    label: impl Into<SharedString>,
    on_select: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> MenuItem {
    MenuItem {
        label: label.into(),
        key: None,
        reason: None,
        disabled: false,
        checked: false,
        swatch: None,
        icon: None,
        on_select: Rc::new(on_select),
    }
}

impl MenuItem {
    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Marks the item as the option that is on.
    pub(super) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Shows `swatch` as a dot before the label.
    pub(super) fn swatch(mut self, swatch: gpui::Hsla) -> Self {
        self.swatch = Some(swatch);
        self
    }

    /// Shows `icon` before the label.
    pub(super) fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Disables the action when `reason` is given, and shows the reason under it.
    pub(super) fn disabled_because(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        if let Some(reason) = reason {
            self.disabled = true;
            self.reason = Some(reason.into());
        }
        self
    }

    /// The action's shortcut, in GPUI keystroke syntax, as a hint at the row's end.
    pub(super) fn key(mut self, key: Option<&str>) -> Self {
        self.key = key.map(|key| SharedString::from(key.to_owned()));
        self
    }
}

/// One row of a menu.
#[derive(Clone)]
pub(super) enum MenuEntry {
    Item(MenuItem),
    Separator,
    /// A group's heading.
    Label(SharedString),
    /// A row opening more entries beside the menu.
    Submenu {
        label: SharedString,
        icon: Option<IconName>,
        entries: Rc<[MenuEntry]>,
    },
}

impl From<MenuItem> for MenuEntry {
    fn from(item: MenuItem) -> Self {
        Self::Item(item)
    }
}

/// A row opening `entries` beside the menu.
pub(super) fn submenu(
    label: impl Into<SharedString>,
    entries: impl IntoIterator<Item = MenuEntry>,
) -> MenuEntry {
    MenuEntry::Submenu {
        label: label.into(),
        icon: None,
        entries: entries.into_iter().collect(),
    }
}

/// A row with a leading `icon` opening `entries` beside the menu.
pub(super) fn submenu_with_icon(
    icon: IconName,
    label: impl Into<SharedString>,
    entries: impl IntoIterator<Item = MenuEntry>,
) -> MenuEntry {
    MenuEntry::Submenu {
        label: label.into(),
        icon: Some(icon),
        entries: entries.into_iter().collect(),
    }
}

/// Kit's menu row for `item`: a plain label, or the label with its colour dot,
/// shortcut and disabled reason.
fn popup_menu_item(item: &MenuItem) -> PopupMenuItem {
    let row = if item.key.is_none() && item.reason.is_none() && item.swatch.is_none() {
        PopupMenuItem::new(item.label.clone())
    } else {
        let (label, key, reason, swatch) = (
            item.label.clone(),
            item.key.clone(),
            item.reason.clone(),
            item.swatch,
        );
        PopupMenuItem::element(move |_, cx| {
            let body = menu_item_body(label.clone(), key.as_deref(), reason.clone(), cx);
            match swatch {
                Some(swatch) => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .size(ui_rems(DOT))
                            .rounded_full()
                            .bg(swatch),
                    )
                    .child(body),
                None => body,
            }
        })
    };
    let on_select = item.on_select.clone();
    let row = match item.icon {
        Some(icon) => row.icon(Icon::new(icon).xsmall()),
        None => row,
    };
    row.disabled(item.disabled)
        .checked(item.checked)
        .on_click(move |event, window, cx| on_select(event, window, cx))
}

/// A menu row's label with its shortcut at the end and its disabled reason, muted,
/// under it; Kit's rows and [`menu_row`]s share it.
pub(super) fn menu_item_body(
    label: SharedString,
    key: Option<&str>,
    reason: Option<SharedString>,
    cx: &App,
) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(label)
                .children(key.and_then(kbd).map(|key| {
                    key.p_0()
                        .flex_nowrap()
                        .border_0()
                        .bg(gpui::transparent_white())
                })),
        )
        .children(reason.map(|reason| {
            div()
                .pb_0p5()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(cx.theme().muted_foreground)
                .child(reason)
        }))
}

/// Fills Kit's `menu` with `entries`.
fn fill_menu(
    mut menu: PopupMenu,
    entries: &[MenuEntry],
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    menu = menu.min_w(px(176.0)).max_w(px(POPUP_MAX_WIDTH));
    for entry in entries {
        menu = match entry {
            MenuEntry::Item(item) => menu.item(popup_menu_item(item)),
            MenuEntry::Separator => menu.separator(),
            MenuEntry::Label(label) => menu.label(label.clone()),
            MenuEntry::Submenu {
                label,
                icon,
                entries,
            } => {
                let entries = entries.clone();
                menu.submenu_with_icon(
                    icon.map(|icon| Icon::new(icon).xsmall()),
                    label.clone(),
                    window,
                    cx,
                    move |menu, window, cx| {
                        // Leave room for the parent menu and keep long lists inside
                        // the viewport. Kit scrolls the highlighted row into view.
                        let room = window.bounds().size.width - px(220.);
                        fill_menu(menu, &entries, window, cx)
                            .max_w(room.clamp(px(176.), px(POPUP_MAX_WIDTH)))
                            .scrollable(true)
                    },
                )
            }
        };
    }
    menu
}

/// A short list of actions under a button. Build with [`menu`].
#[derive(IntoElement)]
pub(super) struct Menu {
    id: ElementId,
    trigger: AnyElement,
    open: bool,
    anchor: Anchor,
    entries: Rc<[MenuEntry]>,
    on_open_change: Option<OpenHandler>,
}

/// Kit's popup menu of `entries` under `trigger`, open while `open`; like
/// [`popover`], the caller owns the state. Arrows move, Enter runs the item and
/// closes the menu, Escape closes it.
pub(super) fn menu(
    id: impl Into<ElementId>,
    trigger: impl IntoElement,
    open: bool,
    entries: impl IntoIterator<Item = impl Into<MenuEntry>>,
) -> Menu {
    Menu {
        id: id.into(),
        trigger: trigger.into_any_element(),
        open,
        anchor: Anchor::TopLeft,
        entries: entries.into_iter().map(Into::into).collect(),
        on_open_change: None,
    }
}

impl Menu {
    /// See [`PopoverControl::anchor`].
    pub(super) fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    pub(super) fn on_open_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }
}

/// The menu an open [`Menu`] shows; built when it opens, dropped once it has faded out.
#[derive(Default)]
struct MenuState {
    menu: Option<Entity<PopupMenu>>,
}

impl RenderOnce for Menu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state =
            window.use_keyed_state(child_id(&self.id, "menu"), cx, |_, _| MenuState::default());
        let rem = window.rem_size();
        let frame = popup_frame(&self.id, self.open, self.anchor, window, cx);
        // Opened again while the last one fades, it builds a fresh menu with the
        // keyboard; gone, it lets its menu go.
        if frame.opened || (!self.open && frame.ghost.is_none()) {
            state.update(cx, |state, _| state.menu = None);
        }
        let ghost = frame
            .ghost
            .filter(|_| !self.open)
            .zip(state.read(cx).menu.clone())
            .map(|(bounds, menu)| popup_ghost(bounds, &frame, div().child(menu)));
        let entries = self.entries;
        let popover = kit_popover(
            self.id,
            self.trigger,
            ghost,
            self.open,
            self.anchor,
            self.on_open_change,
        )
        // The menu draws its own surface and closes itself on a click outside.
        .appearance(false)
        .overlay_closable(false);
        if !self.open {
            return popover;
        }
        animate_popover(popover, &frame, self.anchor, rem).content(move |_, window, cx| {
            let menu = match state.read(cx).menu.clone() {
                Some(menu) => menu,
                None => {
                    let entries = entries.clone();
                    let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
                        fill_menu(menu, &entries, window, cx)
                    });
                    state.update(cx, |state, _| state.menu = Some(menu.clone()));
                    menu.focus_handle(cx).focus(window, cx);
                    // The menu closes itself (a pick, Escape, a click outside); the
                    // popover follows and reports it.
                    let popover = cx.entity().downgrade();
                    window
                        .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                            if let Some(popover) = popover.upgrade() {
                                popover.update(cx, |popover, cx| popover.dismiss(window, cx));
                            }
                        })
                        .detach();
                    menu
                }
            };
            div()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .on_key_down(|_, _, cx| cx.stop_propagation())
                .child(menu)
        })
    }
}

/// A menu at a point: what a right-click or a pane's grip opens. Its owner keeps it
/// while it is open and, after [`ContextMenu::close`], while it fades out, and draws it
/// with [`ContextMenu::render`]; build one with [`context_menu`].
pub(super) struct ContextMenu {
    position: Point<Pixels>,
    anchor: Anchor,
    menu: Entity<PopupMenu>,
    _dismissed: Subscription,
    /// How far it is shown, and its size, for growing from its anchor corner.
    motion: Rc<Cell<(Reveal, Option<gpui::Size<Pixels>>)>>,
    closing: bool,
}

/// Kit's popup menu of `entries` with its `anchor` corner at `position` (window
/// coordinates), kept inside the window. It takes the keyboard as it opens: arrows
/// move, → opens a submenu and ← leaves it, Enter runs an item, Escape closes. It
/// closes itself after an action, on Escape and on a click outside, then calls
/// `on_dismiss` with its menu so the owner can drop it (see [`ContextMenu::is`]) and
/// returns the keyboard to where it was, unless the action moved it.
pub(super) fn context_menu<V: 'static>(
    position: Point<Pixels>,
    anchor: Anchor,
    entries: impl IntoIterator<Item = MenuEntry>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_dismiss: impl Fn(&mut V, &Entity<PopupMenu>, &mut Window, &mut Context<V>) + 'static,
) -> ContextMenu {
    let entries: Vec<MenuEntry> = entries.into_iter().collect();
    let previous = window.focused(cx);
    let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
        let menu = fill_menu(menu, &entries, window, cx);
        match previous {
            Some(previous) => menu.action_context(previous),
            None => menu,
        }
    });
    menu.focus_handle(cx).focus(window, cx);
    let dismissed = cx.subscribe_in(
        &menu,
        window,
        move |owner, menu, _: &DismissEvent, window, cx| on_dismiss(owner, menu, window, cx),
    );
    ContextMenu {
        position,
        anchor,
        menu,
        _dismissed: dismissed,
        motion: Rc::new(Cell::new((Reveal::hidden(motion::OVERLAY), None))),
        closing: false,
    }
}

impl ContextMenu {
    /// Whether this is `menu`: a dismissal reported late, after another menu
    /// opened, leaves that one open.
    pub(super) fn is(&self, menu: &Entity<PopupMenu>) -> bool {
        &self.menu == menu
    }

    /// Starts its fade out; its owner drops it after [`motion::overlay_out()`].
    pub(super) fn close(&mut self) {
        self.closing = true;
    }

    /// The menu, over everything else in the window: growing from its anchor corner
    /// as it opens, fading out (taking no clicks) once closed.
    pub(super) fn render(&self, window: &Window) -> AnyElement {
        let (mut reveal, size) = self.motion.get();
        let progress = reveal.frame(!self.closing, window);
        self.motion.set((reveal, size));
        let shift = size.map_or_else(Point::default, |size| {
            motion::grow_offset(self.anchor, size, progress)
        });
        let measured = self.motion.clone();
        deferred(
            anchored()
                .position(self.position)
                .anchor(self.anchor)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .relative()
                        .left(shift.x)
                        .top(shift.y)
                        .opacity(progress)
                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                        .on_key_down(|_, _, cx| cx.stop_propagation())
                        .child(self.menu.clone())
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    let (reveal, _) = measured.get();
                                    measured.set((reveal, Some(bounds.size)));
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .when(self.closing, |menu| {
                            menu.child(div().absolute().inset_0().occlude())
                        }),
                ),
        )
        .with_priority(gpui_base::POPUP_PRIORITY)
        .into_any_element()
    }
}

/// 3-tier layered shadow stack + subtle outer edge for floating surfaces (composer,
/// model picker, popovers, command palette, dialogs).
pub(super) fn overlay_shadow(dark: bool) -> Vec<gpui::BoxShadow> {
    if dark {
        vec![
            gpui::BoxShadow::new(px(0.0), px(1.0), gpui::hsla(0.0, 0.0, 0.0, 0.40))
                .blur_radius(px(2.0)),
            gpui::BoxShadow::new(px(0.0), px(4.0), gpui::hsla(0.0, 0.0, 0.0, 0.35))
                .blur_radius(px(10.0)),
            gpui::BoxShadow::new(px(0.0), px(12.0), gpui::hsla(0.0, 0.0, 0.0, 0.55))
                .blur_radius(px(28.0)),
        ]
    } else {
        vec![
            gpui::BoxShadow::new(px(0.0), px(1.0), gpui::hsla(0.0, 0.0, 0.0, 0.06))
                .blur_radius(px(2.0)),
            gpui::BoxShadow::new(px(0.0), px(4.0), gpui::hsla(0.0, 0.0, 0.0, 0.08))
                .blur_radius(px(10.0)),
            gpui::BoxShadow::new(px(0.0), px(10.0), gpui::hsla(0.0, 0.0, 0.0, 0.12))
                .blur_radius(px(24.0)),
        ]
    }
}

/// Tight lifted shadow for selected plates (active tab pill, active sidebar thread card).
pub(super) fn selected_shadow(dark: bool) -> Vec<gpui::BoxShadow> {
    vec![plate_shadow(dark)]
}

fn plate_shadow(dark: bool) -> gpui::BoxShadow {
    gpui::BoxShadow::new(
        px(0.0),
        px(1.0),
        gpui::hsla(0.0, 0.0, 0.0, if dark { 0.45 } else { 0.08 }),
    )
    .blur_radius(px(3.0))
}

/// The surface of a menu drawn with Compi rows, as Kit draws its popup menu: the
/// elevated overlay surface, crisp rim, 3-tier shadow and radius.
pub(super) fn menu_surface(cx: &App) -> Div {
    let (colors, _) = control_theme(cx);
    div()
        .popover_style(cx)
        .bg(color(colors.overlay()))
        .border_1()
        .border_color(color(colors.line_strong()))
        .shadow(overlay_shadow(colors.is_dark()))
        .p_1()
        .flex()
        .flex_col()
        .gap_y_0p5()
        .min_w(ui_rems(128.0))
        .max_w(ui_rems(POPUP_MAX_WIDTH))
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
}

/// A menu row: `HEIGHT_MENU_ROW` tall (Kit's own menus' row), filled `selected` while
/// `highlighted` or hovered, muted and inert while `disabled`.
pub(super) fn menu_row(
    id: impl Into<ElementId>,
    highlighted: bool,
    disabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let (colors, palette) = control_theme(cx);
    let theme = cx.theme();
    let id = id.into();
    let lit = colors.selected;
    // The fill fades in as the pointer comes over the row or the keys highlight it.
    let fill = hover_fill(child_id(&id, "hover"), CLEAR, lit, lit)
        .rounded(ui_rems(RADIUS_CONTROL))
        .held(highlighted);
    div()
        .id(id)
        .relative()
        .min_h(ui_rems(HEIGHT_MENU_ROW))
        .px_2()
        .flex()
        .items_center()
        .gap_x_1()
        .rounded(ui_rems(RADIUS_CONTROL))
        .text_color(if disabled {
            theme.muted_foreground
        } else {
            color(palette.popup_text)
        })
        .when(!disabled, |row| row.child(fill))
}

/// A line between groups of menu rows.
pub(super) fn menu_separator_row(cx: &App) -> Div {
    div()
        .my_0p5()
        .mx_neg_1()
        .border_b_1()
        .border_color(cx.theme().border)
}

/// A group's heading in a menu, as tall as a row.
pub(super) fn menu_label_row(label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_h(ui_rems(HEIGHT_MENU_ROW))
        .px_2()
        .flex()
        .items_center()
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePreset;

    #[test]
    fn every_agents_mark_loads_in_its_colours() {
        for harness in ChatHarness::ALL {
            let path = agent_mark_path(harness);
            let mark = Assets.load(&path).unwrap();
            let mark = mark.unwrap_or_else(|| panic!("{} has no mark at {path}", harness.name()));
            let svg = std::str::from_utf8(&mark).unwrap();
            if let AgentMark::Model { colour, .. } = harness.entry().mark {
                assert!(svg.contains(colour), "{path} is not in {colour}");
            }
        }
    }

    #[test]
    fn control_text_meets_aa_on_every_bundled_theme() {
        let mut failures = Vec::new();
        for preset in ThemePreset::ALL {
            let definition = preset.definition();
            let colors = definition.colors();
            let palette = ControlPalette::derive(colors);
            let opaque = colors.background & 0x00ff_ffff;
            let checks = palette
                .outline
                .iter()
                .map(|&background| (palette.outline_text, background, "outline"))
                .chain(
                    palette
                        .soft
                        .iter()
                        .map(|&background| (palette.soft_text, background, "soft")),
                )
                .chain(
                    palette
                        .primary
                        .iter()
                        .map(|&background| (palette.primary_text, background, "primary")),
                )
                .chain(
                    palette
                        .danger
                        .iter()
                        .map(|&background| (palette.danger_text, background, "danger")),
                )
                .chain(
                    [
                        opaque,
                        palette.ghost_hover,
                        palette.ghost_pressed,
                        palette.selected,
                    ]
                    .into_iter()
                    .flat_map(|background| {
                        let background = composite_rgb(background, opaque);
                        [
                            (palette.ghost_text, background, "ghost"),
                            (palette.quiet_text, background, "segment"),
                        ]
                    }),
                )
                .chain({
                    let surface = composite_rgb(colors.surface, opaque);
                    [surface, composite_rgb(colors.surface_hover, surface)]
                        .into_iter()
                        .flat_map(|background| {
                            [
                                (palette.popup_text, background, "popup"),
                                (palette.popup_muted, background, "popup detail"),
                            ]
                        })
                });
            for (text, background, role) in checks {
                let ratio = crate::color_math::contrast_ratio(text, background);
                if ratio < 4.5 {
                    failures.push(format!(
                        "{} {role}: {text:08x} on {background:08x} is {ratio:.2}:1",
                        definition.id(),
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn typing_jumps_by_prefix_and_a_repeated_letter_cycles() {
        let labels =
            ["System", "JetBrains Mono", "IBM Plex", "Inter", "Iosevka"].map(select_option);
        assert_eq!(jump_target(&labels, 0, "i"), Some(2));
        assert_eq!(jump_target(&labels, 2, "i"), Some(3));
        assert_eq!(jump_target(&labels, 2, "ii"), Some(3));
        assert_eq!(jump_target(&labels, 4, "i"), Some(2));
        assert_eq!(jump_target(&labels, 2, "io"), Some(4));
        assert_eq!(jump_target(&labels, 2, "ib"), Some(2));
        assert_eq!(jump_target(&labels, 0, "x"), None);
    }

    #[test]
    fn tooltip_anchors_stay_clear_of_cursor_sidebar_and_tab_bar() {
        let viewport = gpui::size(px(1280.0), px(800.0));
        // Normal hover sits below the pointer and flips above near the bottom edge.
        let (anchor, pos) = tooltip_anchor_point(
            TooltipPlacement::Cursor,
            gpui::point(px(400.0), px(200.0)),
            viewport,
        );
        assert_eq!(anchor, Anchor::TopLeft);
        assert!(f32::from(pos.y) >= 216.0);
        let (anchor, pos) = tooltip_anchor_point(
            TooltipPlacement::Cursor,
            gpui::point(px(400.0), px(760.0)),
            viewport,
        );
        assert_eq!(anchor, Anchor::BottomLeft);
        assert!(f32::from(pos.y) <= 750.0);
        // Sidebar hover clears the sidebar right edge.
        let (anchor, pos) = tooltip_anchor_point(
            TooltipPlacement::RightOf(280.0),
            gpui::point(px(120.0), px(260.0)),
            viewport,
        );
        assert_eq!(anchor, Anchor::TopLeft);
        assert!(f32::from(pos.x) > 280.0);
        // Tab bar hover clears the tab strip bottom edge.
        let (anchor, pos) = tooltip_anchor_point(
            TooltipPlacement::BelowY(crate::gui::CHROME_HEIGHT),
            gpui::point(px(240.0), px(18.0)),
            viewport,
        );
        assert_eq!(anchor, Anchor::TopLeft);
        assert!(f32::from(pos.y) > crate::gui::CHROME_HEIGHT);
    }

    #[test]
    fn a_tooltip_shows_at_once_while_another_shows_or_just_went() {
        let now = Instant::now();
        assert!(!tooltips_warm(0, None, now));
        assert!(tooltips_warm(1, None, now));
        assert!(tooltips_warm(0, Some(now), now + TOOLTIP_SKIP_DELAY / 2));
        assert!(!tooltips_warm(0, Some(now), now + TOOLTIP_SKIP_DELAY));
    }

    #[test]
    fn unavailable_choices_are_skipped_by_arrows_and_typing() {
        let options = [
            select_option("Alpha").disabled_because("Not installed"),
            select_option("Another"),
            select_option("Beta").disabled_because("Not installed"),
            select_option("Bravo"),
        ];
        assert_eq!(available_option(&options, 0, true), Some(1));
        assert_eq!(available_option(&options, 0, false), Some(3));
        assert_eq!(available_option(&options, 2, true), Some(3));
        assert_eq!(jump_target(&options, 3, "a"), Some(1));
        assert_eq!(jump_target(&options, 1, "be"), None);
        assert_eq!(available_option(&options[..1], 0, true), None);
    }

    #[test]
    fn extra_icons_load_beside_the_default_ones() {
        for icon in [
            IconName::X,
            IconName::RotateCcw,
            IconName::ChevronsDownUp,
            IconName::List,
            IconName::ListTree,
            IconName::SquarePen,
            IconName::FileDiff,
            IconName::GitBranch,
            IconName::Columns2,
            IconName::Rows2,
            IconName::Plus,
            IconName::Minus,
            IconName::ChevronDown,
            IconName::Check,
            IconName::Loader,
            IconName::Circle,
            IconName::LoaderCircle,
            IconName::CircleCheck,
            IconName::CircleAlert,
            IconName::CircleX,
            IconName::Palette,
            IconName::SquareTerminal,
            IconName::Keyboard,
            IconName::Gauge,
            IconName::CircleArrowDown,
            IconName::SlidersHorizontal,
            IconName::Command,
            IconName::Gpu,
            IconName::Server,
            IconName::Clock,
            IconName::Bell,
            IconName::MessageSquare,
            IconName::MessageSquarePlus,
            IconName::FolderPlus,
            IconName::Cloud,
            IconName::Search,
            IconName::Folder,
            IconName::File,
            IconName::Star,
            IconName::StarFill,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::Ellipsis,
            IconName::Monitor,
            IconName::Sun,
            IconName::Moon,
            IconName::GitCommitHorizontal,
            IconName::GitMerge,
            IconName::Tag,
            IconName::Undo2,
            IconName::Pencil,
            IconName::CloudUpload,
            IconName::ArrowUp,
        ] {
            let path = icon.path();
            assert!(
                Assets.load(&path).ok().flatten().is_some(),
                "{path} is not bundled"
            );
        }
    }

    #[test]
    fn segment_reversal_starts_at_the_visible_plate_and_layout_changes_snap() {
        let now = Instant::now();
        let mut slide = Slide::at(0, 3., 48.);
        slide.move_to(1, 53., 112., now, false);
        let mid = now + motion::layout() / 2;
        let visible = (slide.left.value_at(mid), slide.width.value_at(mid));
        slide.move_to(0, 3., 48., mid, false);
        assert_eq!(
            (slide.left.value_at(mid), slide.width.value_at(mid)),
            visible
        );
        slide.move_to(0, 3., 40., mid, false);
        assert_eq!(slide.width.value_at(mid), 40.);
        slide.move_to(1, 45., 84., mid, true);
        assert_eq!(
            (slide.left.value_at(mid), slide.width.value_at(mid)),
            (45., 84.)
        );
    }

    #[test]
    fn a_switch_knob_slides_and_its_track_fades_turning_back_without_a_jump() {
        let (off, on) = (0x0040_4040, 0x0000_80ff);
        assert_eq!(switch_face(0.0, off, on), (off, 0.0));
        assert_eq!(switch_face(1.0, off, on), (on, SWITCH_TRAVEL));
        let start = Instant::now();
        // Drawn on or off, it starts there: no slide as it first appears.
        assert_eq!(
            Reveal::at(true, motion::PRESS).frame_at(true, start, false),
            1.0
        );
        let mut knob = Reveal::at(false, motion::PRESS);
        assert_eq!(knob.frame_at(false, start, false), 0.0);
        // Turned on: it holds for the frame that asked, then slides, easing out.
        assert_eq!(knob.frame_at(true, start, false), 0.0);
        assert_eq!(knob.frame_at(true, start, false), 0.0);
        let partway = start + motion::PRESS.enter() / 3;
        let level = knob.frame_at(true, partway, false);
        assert!(level > 1.0 / 3.0 && level < 1.0, "eases out: {level}");
        let (track, travel) = switch_face(level, off, on);
        assert!(travel > 0.0 && travel < SWITCH_TRAVEL);
        assert!(track != off && track != on);
        // Turned off again mid-slide: it heads back from where it is.
        assert_eq!(knob.frame_at(false, partway, false), level);
        let back = knob.frame_at(false, partway + motion::PRESS.exit() / 2, false);
        assert!(back < level && back > 0.0);
        let end = partway + motion::PRESS.exit();
        assert_eq!(
            switch_face(knob.frame_at(false, end, false), off, on),
            (off, 0.0)
        );
        // With reduced motion it is where it belongs at once.
        let mut snapped = Reveal::at(false, motion::PRESS);
        assert_eq!(snapped.frame_at(true, start, true), 1.0);
    }
}
