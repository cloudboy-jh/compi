//! Application colors, independent terminal palettes, and native materials.

use serde::{Deserialize, Serialize};
use std::{borrow::Cow, sync::Arc};

// Validated bundled data becomes a const-only catalog at build time.
include!(concat!(env!("OUT_DIR"), "/theme_catalog.rs"));

/// License notices for bundled palettes, available to native About/Diagnostics UI.
pub const THEME_ATTRIBUTION: &str = include_str!("../themes/ATTRIBUTION.txt");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundEffect {
    Clear,
    #[default]
    Blurred,
    Opaque,
}

impl BackgroundEffect {
    pub const ALL: [Self; 3] = [Self::Clear, Self::Blurred, Self::Opaque];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Blurred => "blurred",
            Self::Opaque => "opaque",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::Blurred => "Blurred",
            Self::Opaque => "Opaque",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "clear" => Some(Self::Clear),
            "blurred" => Some(Self::Blurred),
            "opaque" => Some(Self::Opaque),
            _ => None,
        }
    }
}

/// Which half of a theme family shows (Settings → Appearance, `[appearance] mode`): the
/// side the system's appearance is on, or always light or dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceMode {
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == value)
    }

    /// Whether the mode shows dark themes, the system's appearance being dark when
    /// `system_dark`.
    pub const fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// Spacing around terminal panes: rounded islands separated by gutters, or edge to edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceDensity {
    #[default]
    Comfy,
    Compact,
}

impl WorkspaceDensity {
    pub const ALL: [Self; 2] = [Self::Comfy, Self::Compact];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Comfy => "comfy",
            Self::Compact => "compact",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Comfy => "Comfy",
            Self::Compact => "Compact",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "comfy" => Some(Self::Comfy),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }
}

/// How the focused pane is marked when more than one pane is visible.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FocusIndicator {
    /// A 1 px accent line on the focused pane's top edge, growing in as focus arrives.
    #[default]
    Marker,
    /// A permanent 1 px accent outline.
    Outline,
    /// Unfocused panes are dimmed.
    Dim,
    /// Nothing beyond the cursor, which only the focused pane draws.
    None,
}

impl FocusIndicator {
    pub const ALL: [Self; 4] = [Self::Marker, Self::Outline, Self::Dim, Self::None];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Marker => "marker",
            Self::Outline => "outline",
            Self::Dim => "dim",
            Self::None => "none",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Marker => "Marker",
            Self::Outline => "Outline",
            Self::Dim => "Dim others",
            Self::None => "None",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|indicator| indicator.id() == value)
    }
}

/// How working indicators spin: chat turns, tool calls and busy buttons
/// (Settings → Appearance → Spinner, `[workspace] spinner`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpinnerStyle {
    /// Eight spokes, the brightest one sweeping round with a fading trail.
    #[default]
    Spokes,
    /// A bright arc turning on a faint ring.
    Arc,
    /// A 3×3 grid with a diagonal shimmer.
    Grid,
    /// Six braille dots cycling as a terminal spinner does.
    Braille,
}

impl SpinnerStyle {
    pub const ALL: [Self; 4] = [Self::Spokes, Self::Arc, Self::Grid, Self::Braille];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Spokes => "spokes",
            Self::Arc => "arc",
            Self::Grid => "grid",
            Self::Braille => "braille",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Spokes => "Spokes",
            Self::Arc => "Arc",
            Self::Grid => "Grid",
            Self::Braille => "Braille",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.id() == value)
    }
}

/// Interface motion (Settings → Appearance → Motion, `[workspace] motion`): Smooth
/// (unhurried ease-out transitions), Subtle (shorter ones), or none. The system's
/// reduce-motion setting turns it off too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionPreference {
    #[default]
    Smooth,
    Subtle,
    Off,
}

impl MotionPreference {
    pub const ALL: [Self; 3] = [Self::Smooth, Self::Subtle, Self::Off];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Smooth => "smooth",
            Self::Subtle => "subtle",
            Self::Off => "off",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Subtle => "Subtle",
            Self::Off => "Off",
        }
    }

    /// One line on what it does, for Settings.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Smooth => "Unhurried fades and slides throughout the interface.",
            Self::Subtle => "Short, quick transitions.",
            Self::Off => "No animation; everything changes at once.",
        }
    }

    /// The next choice, wrapping: what the palette's Motion command switches to.
    pub const fn next(self) -> Self {
        match self {
            Self::Smooth => Self::Subtle,
            Self::Subtle => Self::Off,
            Self::Off => Self::Smooth,
        }
    }

    /// `value` as written in the config; `snappy`, an earlier name, reads as Subtle.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "snappy" => Some(Self::Subtle),
            value => Self::ALL.into_iter().find(|motion| motion.id() == value),
        }
    }
}

/// Packed theme colors use `0xTTRRGGBB`, where `TT` is inverse alpha (`255 - alpha`).
/// Existing `0xRRGGBB` constants are therefore fully opaque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    pub background: u32,
    pub surface: u32,
    /// A hovered row or control (computed: the text over the surface, faintly).
    pub surface_hover: u32,
    /// Every chrome edge: islands, cards, fields, dividers (computed).
    pub border: u32,
    pub foreground: u32,
    pub muted: u32,
    pub accent: u32,
    pub error: u32,
    /// Selected text.
    pub selection: u32,
    /// Added lines and files (Zed `created`).
    pub added: u32,
    /// Removed lines and files (Zed `deleted`).
    pub removed: u32,
    /// Modified files (Zed `modified`).
    pub modified: u32,
    /// A control while pressed (computed).
    pub pressed: u32,
    /// A selected row, card, tab or option (computed); never the accent.
    pub selected: u32,
}

impl ThemeColors {
    /// Whether this theme's pane background is dark.
    pub fn is_dark(&self) -> bool {
        crate::color_math::is_dark(self.background)
    }

    /// Recessed window canvas: titlebar and Comfy gutters behind islands.
    pub fn page(&self) -> u32 {
        let base = self.background & 0x00ff_ffff;
        crate::color_math::step_lstar(base, if self.is_dark() { -4.5 } else { -3.5 })
    }

    /// Sunken well for search fields and recessed inputs.
    pub fn sunken(&self) -> u32 {
        let base = self.background & 0x00ff_ffff;
        crate::color_math::step_lstar(base, if self.is_dark() { -2.5 } else { -4.5 })
    }

    /// Raised interactive surface: floating composer, lifted selected tabs and sidebar cards.
    pub fn raised(&self) -> u32 {
        let base = self.background & 0x00ff_ffff;
        if self.is_dark() {
            crate::color_math::step_lstar(base, 6.5)
        } else {
            0xffffff
        }
    }

    /// Highest floating surface: popovers, model picker, command palette and menus.
    pub fn overlay(&self) -> u32 {
        let base = self.background & 0x00ff_ffff;
        if self.is_dark() {
            crate::color_math::step_lstar(base, 9.0)
        } else {
            0xffffff
        }
    }

    /// Whisper internal divider (`--l1`, 6% ink over surface).
    pub fn line_subtle(&self) -> u32 {
        crate::color_math::blend_rgb(self.surface, self.foreground, 0.06)
    }

    /// Standard card and input edge (`--l2`, 10% ink over surface).
    pub fn line(&self) -> u32 {
        crate::color_math::blend_rgb(self.surface, self.foreground, 0.10)
    }

    /// Crisp island rim and floating overlay edge (`--l3`, 15% ink over surface).
    pub fn line_strong(&self) -> u32 {
        crate::color_math::blend_rgb(self.surface, self.foreground, 0.15)
    }
}

/// Theme tokens retain inverse alpha like [`ThemeColors`]. Explicit terminal cell backgrounds
/// are rendered opaque; only the semantic default exposes the pane's material transparency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalPalette {
    pub background: u32,
    pub foreground: u32,
    pub selection: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

impl TerminalPalette {
    /// Presets own ANSI 0–15; the standard color cube and gray ramp remain stable.
    pub fn indexed(&self, index: u8) -> u32 {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let value = index - 16;
                let component = |value: u8| u32::from(if value == 0 { 0 } else { 55 + value * 40 });
                (component(value / 36) << 16)
                    | (component((value % 36) / 6) << 8)
                    | component(value % 6)
            }
            232..=255 => {
                let level = u32::from(8 + (index - 232) * 10);
                (level << 16) | (level << 8) | level
            }
        }
    }
}

/// Persistent identity does not depend on whether a palette is installed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct ThemeId(String);

impl ThemeId {
    pub fn parse(value: &str) -> Option<Self> {
        (value.len() <= 96
            && !value.is_empty()
            && value.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            }))
        .then(|| Self(value.to_owned()))
    }

    pub fn id(&self) -> &str {
        &self.0
    }
}

impl Default for ThemeId {
    fn default() -> Self {
        ThemePreset::default().into()
    }
}

impl From<ThemePreset> for ThemeId {
    fn from(preset: ThemePreset) -> Self {
        Self(preset.id().to_owned())
    }
}

impl<'de> Deserialize<'de> for ThemeId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).ok_or_else(|| serde::de::Error::custom("invalid theme identity"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ThemeMetadata {
    pub name: Cow<'static, str>,
    pub family: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub dark: bool,
    pub author: Cow<'static, str>,
    pub source: Cow<'static, str>,
    pub license: Cow<'static, str>,
    pub notices: Cow<'static, str>,
}

/// Immutable palette data, retained by an Arc throughout rendering and previews.
#[derive(Debug, PartialEq, Eq)]
pub struct ThemeDefinition {
    pub(crate) id: ThemeId,
    pub(crate) application: ThemeColors,
    pub(crate) terminal: TerminalPalette,
    pub(crate) metadata: ThemeMetadata,
    pub(crate) imported: bool,
}

impl ThemeDefinition {
    pub fn theme_id(&self) -> &ThemeId {
        &self.id
    }
    pub fn id(&self) -> &str {
        self.id.id()
    }
    pub fn label(&self) -> &str {
        &self.metadata.name
    }
    pub fn family(&self) -> &str {
        &self.metadata.family
    }
    pub fn description(&self) -> &str {
        &self.metadata.description
    }
    pub fn is_dark(&self) -> bool {
        self.metadata.dark
    }
    pub fn colors(&self) -> &ThemeColors {
        &self.application
    }
    pub fn terminal(&self) -> &TerminalPalette {
        &self.terminal
    }
    pub fn is_imported(&self) -> bool {
        self.imported
    }

    pub fn attribution(&self) -> String {
        format!(
            "{}\nAuthor: {}\nSource: {}\nLicense: {}\n\n{}",
            self.label(),
            self.metadata.author,
            self.metadata.source,
            self.metadata.license,
            self.metadata.notices
        )
    }
}

impl ThemePreset {
    pub(crate) fn definition(self) -> Arc<ThemeDefinition> {
        Arc::new(ThemeDefinition {
            id: self.into(),
            application: *self.colors(),
            terminal: *self.terminal(),
            metadata: ThemeMetadata {
                name: self.label().into(),
                family: self.family().into(),
                description: self.description().into(),
                dark: self.is_dark(),
                author: "Compi and upstream palette authors (see notices)".into(),
                source: self.source().into(),
                license: "Bundled palette licenses (see complete notices)".into(),
                notices: THEME_ATTRIBUTION.into(),
            },
            imported: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_reads_every_id_and_the_earlier_snappy_as_subtle() {
        for motion in MotionPreference::ALL {
            assert_eq!(MotionPreference::parse(motion.id()), Some(motion));
        }
        assert_eq!(
            MotionPreference::parse("snappy"),
            Some(MotionPreference::Subtle)
        );
        assert_eq!(MotionPreference::parse("natural"), None);
        assert_eq!(MotionPreference::default(), MotionPreference::Smooth);
        // The palette's command visits every choice and comes back.
        let mut motion = MotionPreference::Smooth;
        for _ in MotionPreference::ALL {
            motion = motion.next();
        }
        assert_eq!(motion, MotionPreference::Smooth);
    }

    #[test]
    fn unknown_valid_identity_survives_persistence_but_paths_are_rejected() {
        let id: ThemeId = serde_json::from_str("\"user-not-installed\"").unwrap();
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            "\"user-not-installed\""
        );
        for invalid in [
            "",
            "../escape",
            "user-a/b",
            "user--name",
            "UPPER",
            "user-a.json",
        ] {
            assert!(ThemeId::parse(invalid).is_none(), "{invalid}");
        }
        assert!(ThemeId::parse(&"a".repeat(97)).is_none());
    }

    #[test]
    fn terminal_indexed_cube_and_ramp_keep_xterm_boundaries() {
        let mut palette = *ThemePreset::CompiNeutral.terminal();
        palette.ansi[15] |= 0x80000000;
        assert_eq!(palette.indexed(15), palette.ansi[15]);
        assert_eq!(palette.indexed(16), 0x000000);
        assert_eq!(palette.indexed(21), 0x0000ff);
        assert_eq!(palette.indexed(231), 0xffffff);
        assert_eq!(palette.indexed(232), 0x080808);
        assert_eq!(palette.indexed(255), 0xeeeeee);
    }

    /// Every bundled theme's chrome passes the contrast floors `derive_chrome` aims
    /// for, keeps muted text fainter than body text, and caps the text's color.
    #[test]
    fn every_bundled_theme_has_readable_calm_chrome() {
        use crate::color_math::{composite_rgb, contrast_ratio, minimum_contrast};
        use crate::theme_file::{ACCENT_CONTRAST, MUTED_CONTRAST, MUTED_STEP, TEXT_CONTRAST};
        let mut failures = Vec::new();
        for theme in ThemePreset::ALL {
            let colors = theme.colors();
            let base = colors.background & 0x00ff_ffff;
            let surface = composite_rgb(colors.surface, base);
            let selected = composite_rgb(colors.selected, base);
            let id = theme.id();
            if minimum_contrast(colors.foreground, &[base, surface, selected]) < TEXT_CONTRAST {
                failures.push(format!("{id}: text"));
            }
            if minimum_contrast(colors.muted, &[base, surface]) < MUTED_CONTRAST {
                failures.push(format!("{id}: muted"));
            }
            if contrast_ratio(colors.foreground, surface) / contrast_ratio(colors.muted, surface)
                < MUTED_STEP - 0.01
            {
                failures.push(format!("{id}: muted not fainter than text"));
            }
            if contrast_ratio(colors.accent, surface) < ACCENT_CONTRAST {
                failures.push(format!("{id}: accent"));
            }
            let rgb = colors.foreground;
            let channels = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
            if channels.iter().max().unwrap() - channels.iter().min().unwrap() > 65 {
                failures.push(format!("{id}: text too saturated"));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
