//! Compi's chrome scale. Every corner radius, control and row height, text size,
//! icon size, font weight and opacity in `gui/` comes from here; colors come from
//! the theme's roles (`ThemeColors`). A value missing here is a design decision, not
//! a local one.
//!
//! Weight: text is regular (the window's default). Names and titles are
//! `FontWeight::MEDIUM`: projects, threads, tabs, settings rows, headers, dialog and
//! page titles, model and agent names, figures. Nothing is semibold or bold except
//! rendered Markdown and monogram glyphs.

/// Controls, fields, chips, tooltips and menu rows.
pub(crate) const RADIUS_CONTROL: f32 = 7.0;
/// Cards, islands, popups, dialogs, the composer and message bubbles. Dots and
/// pills are `rounded_full`.
pub(crate) const RADIUS_CARD: f32 = 8.0;

/// Controls constrained to a single line of text, and metadata.
pub(crate) const HEIGHT_INLINE: f32 = 20.0;
/// Row actions and options inside a segmented control.
pub(crate) const HEIGHT_COMPACT: f32 = 26.0;
/// Standard buttons and fields.
pub(crate) const HEIGHT_CONTROL: f32 = 30.0;
pub(crate) const HEIGHT_ACTION: f32 = 32.0;
pub(crate) const HEIGHT_SEGMENTED: f32 = HEIGHT_COMPACT + 6.0;
pub(crate) const SWITCH_WIDTH: f32 = 36.0;
pub(crate) const SWITCH_HEIGHT: f32 = 20.0;
pub(crate) const SWITCH_THUMB: f32 = 16.0;
/// List, picker and settings rows.
pub(crate) const HEIGHT_ROW: f32 = 28.0;
/// Menu and select-list rows: GPUI Kit's popup menus fix their rows at 26 px, and
/// Compi's own menus match them.
pub(crate) const HEIGHT_MENU_ROW: f32 = 26.0;
/// Header bars, toolbars and footers.
pub(crate) const HEIGHT_TOOLBAR: f32 = 32.0;

/// Body text: messages, editors, settings values. `config::DEFAULT_UI_TEXT_SIZE` and
/// `config::DEFAULT_CHAT_TEXT_SIZE` equal it, so a size setting names this text's size.
pub(crate) const UI_BODY_TEXT_SIZE: f32 = 14.0;
/// Interface text: labels, rows, buttons.
pub(crate) const UI_SMALL_TEXT_SIZE: f32 = 13.0;
/// Metadata: times, counts, hints, chips.
pub(crate) const UI_MICRO_TEXT_SIZE: f32 = 12.0;
pub(crate) const UI_SMALL_LINE_HEIGHT: f32 = 18.0;
/// A line of body text that leads a row (a toast's or a setting's title); icons beside
/// it are centred on this line, not on the row.
pub(crate) const UI_BODY_LINE_HEIGHT: f32 = 20.0;
/// Dialog and empty-state titles only.
pub(crate) const UI_TITLE_TEXT_SIZE: f32 = 16.0;
/// Dashboard figures: Monitor's big readings, the only text above the title size.
pub(crate) const UI_FIGURE_TEXT_SIZE: f32 = 22.0;

/// Glyph icons in controls and rows.
pub(crate) const ICON_GLYPH: f32 = 12.0;
/// Marks: agent, model, language and project icons.
pub(crate) const ICON_MARK: f32 = 16.0;
/// Desktop artwork in the titlebar's leading slot.
pub(crate) const TITLEBAR_MARK: f32 = 22.0;
/// Desktop artwork in an empty workspace.
pub(crate) const EMPTY_WORKSPACE_MARK: f32 = 48.0;
/// Status dots.
pub(crate) const DOT: f32 = 6.0;

/// Disabled or hidden content. Fills and edges use the theme's roles
/// (`surface_hover`, `selected`, `pressed`, `border`), never an opacity.
pub(crate) const OPACITY_DISABLED: f32 = 0.5;
