use super::settings::{
    RowCx, SettingsAction, SettingsHost, THEME_BAR_ROW, settings_card, settings_group_label,
};
use super::*;
use crate::gui::controls::IconName;
use crate::theme::{AppearanceMode, ThemeDefinition, ThemeId};
use crate::theme_store::ThemeLibrary;
use gpui::Entity;
use gpui::PathPromptOptions;
use gpui_component::Sizable as _;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};

// One local store job at a time, including across native windows. The library also
// serializes mutations; this gate bounds the GUI's queued filesystem work.
static CATALOG_STORE_BUSY: AtomicBool = AtomicBool::new(false);
static CATALOG_OPERATION_ID: AtomicU64 = AtomicU64::new(1);

struct CatalogStorePermit;

impl CatalogStorePermit {
    fn acquire() -> Option<Self> {
        CATALOG_STORE_BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for CatalogStorePermit {
    fn drop(&mut self) {
        CATALOG_STORE_BUSY.store(false, Ordering::Release);
    }
}

/// Which themes the theme list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ThemeFilter {
    #[default]
    All,
    Favorites,
}

impl ThemeFilter {
    pub(super) const ALL: [Self; 2] = [Self::All, Self::Favorites];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Favorites => "Favorites",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CatalogTarget {
    Terminal,
    #[default]
    Both,
}

/// A theme session of one Settings pane: the theme tiles' or the theme list's live
/// preview, and the list's filter, search and store operations. It ends when the
/// preview is applied or cancelled with the list closed, and is cancelled when the
/// pane loses the keyboard, closes or shows something else.
pub(in crate::gui) struct CatalogState {
    pub(super) original: AppearanceSettings,
    accepted: AppearanceSettings,
    pub(super) candidate: Arc<ThemeDefinition>,
    pub(super) target: CatalogTarget,
    /// The Settings pane the session belongs to.
    pub(super) pane: PaneId,
    /// The pane shows the theme list rather than its section.
    pub(super) list: bool,
    /// The list's search, lowercased.
    pub(super) query: String,
    /// The pane had the keyboard since the session started; losing it cancels.
    pub(super) held: bool,
    ordered_themes: Vec<Arc<ThemeDefinition>>,
    scope: SettingsScope,
    pub(super) filter: ThemeFilter,
    pub(super) licenses: bool,
    pub(super) previewed: bool,
    pub(super) pending: bool,
    operation_id: u64,
    pub(super) error: Option<String>,
    pub(super) status: Option<String>,
    pub(super) remove_mode: bool,
    removal_candidate: Option<ThemeId>,
    pub(super) removal_confirmation: bool,
}

impl CatalogState {
    /// Whether the pane shows the Apply / Cancel bar: a preview or a removal waits.
    pub(super) fn awaiting_decision(&self) -> bool {
        self.previewed || self.remove_mode
    }

    /// The section the session's list and tiles live in.
    pub(super) fn section(&self) -> compi_protocol::SettingsSection {
        match self.target {
            CatalogTarget::Both => compi_protocol::SettingsSection::Appearance,
            CatalogTarget::Terminal => compi_protocol::SettingsSection::Advanced,
        }
    }
}

impl CompiApp {
    /// Starts a theme session for `target` in the Settings pane `pane`, the list open
    /// when `list`. A session already there for `target` is kept (opening its list);
    /// another one is cancelled first.
    pub(super) fn start_theme_session(&mut self, pane: PaneId, target: CatalogTarget, list: bool) {
        if let Some(catalog) = &mut self.theme_catalog
            && catalog.pane == pane
            && catalog.target == target
        {
            catalog.list |= list;
            return;
        }
        self.cancel_catalog_preview();
        let scope = self.settings_scope;
        let original = self.accepted_appearance();
        let accepted = if scope == SettingsScope::Global {
            self.config.configured_appearance.clone()
        } else {
            original.clone()
        };
        let candidate = self.resolve_theme(if target == CatalogTarget::Terminal {
            accepted.effective_terminal_theme()
        } else {
            &accepted.theme
        });
        let ordered_themes = self.catalog_ordered_themes();
        self.theme_catalog = Some(CatalogState {
            original,
            accepted,
            candidate,
            target,
            pane,
            list,
            query: String::new(),
            held: false,
            ordered_themes,
            scope,
            filter: ThemeFilter::All,
            licenses: false,
            previewed: false,
            pending: false,
            operation_id: 0,
            error: None,
            status: None,
            remove_mode: false,
            removal_candidate: None,
            removal_confirmation: false,
        });
    }

    fn restore_catalog_axes(&mut self, original: &AppearanceSettings) {
        self.set_theme(self.resolve_theme(&original.theme));
        self.set_terminal_theme(self.resolve_theme(original.effective_terminal_theme()));
        self.terminal_theme_override = original.terminal_theme_override;
    }

    /// Ends the theme session, restoring what it previewed.
    pub(super) fn cancel_catalog_preview(&mut self) {
        if let Some(catalog) = self.theme_catalog.take() {
            self.restore_catalog_axes(&catalog.original);
        }
    }

    /// Cancel in the Apply / Cancel bar, or Escape: the preview or removal is dropped.
    /// With the list open the session stays on it, back on the current theme.
    pub(super) fn cancel_theme_preview(&mut self) {
        let Some(catalog) = &self.theme_catalog else {
            return;
        };
        if catalog.pending {
            return;
        }
        if !catalog.list {
            self.cancel_catalog_preview();
            return;
        }
        let original = catalog.original.clone();
        self.restore_catalog_axes(&original);
        let current = self.catalog_current_theme();
        if let Some(catalog) = &mut self.theme_catalog {
            if let Some(current) = current {
                catalog.candidate = current;
            }
            catalog.previewed = false;
            catalog.remove_mode = false;
            catalog.removal_candidate = None;
            catalog.removal_confirmation = false;
            catalog.status = None;
            catalog.error = None;
        }
    }

    /// Back from the theme list: a waiting preview keeps its bar; otherwise the
    /// session ends.
    pub(super) fn close_theme_list(&mut self) {
        match &mut self.theme_catalog {
            Some(catalog) if catalog.previewed && !catalog.remove_mode => {
                catalog.list = false;
                catalog.licenses = false;
            }
            Some(_) => self.cancel_catalog_preview(),
            None => {}
        }
    }

    fn catalog_current_id(&self) -> Option<&ThemeId> {
        let catalog = self.theme_catalog.as_ref()?;
        Some(if catalog.target == CatalogTarget::Terminal {
            catalog.accepted.effective_terminal_theme()
        } else {
            &catalog.accepted.theme
        })
    }

    fn catalog_current_theme(&self) -> Option<Arc<ThemeDefinition>> {
        self.catalog_current_id().map(|id| self.resolve_theme(id))
    }

    fn catalog_ordered_themes(&self) -> Vec<Arc<ThemeDefinition>> {
        let mut themes: Vec<_> = self.theme_library.entries().cloned().collect();
        sort_themes(&mut themes);
        themes
    }

    /// Whether the theme list shows the dark side of theme families: the side
    /// `appearance`'s mode picks, or with `--theme` the theme's own.
    pub(super) fn shown_dark(&self, appearance: &AppearanceSettings) -> bool {
        let theme_dark = self.resolve_theme(&appearance.theme).is_dark();
        if self.config.provenance.theme == crate::config::ValueSource::CommandLine {
            return theme_dark;
        }
        appearance
            .effective_mode(theme_dark)
            .is_dark(self.system_dark)
    }

    /// The theme list's groups of rows, as far as the filter and search let them
    /// through; see `theme_rows` and `group_themes`. Theme colors pair a family's
    /// variants on the side the mode shows; terminal colors and removal (the local
    /// themes only) list every theme.
    pub(super) fn catalog_groups(&self) -> Vec<ThemeGroup> {
        let Some(catalog) = self.theme_catalog.as_ref() else {
            return Vec::new();
        };
        let query = catalog.query.as_str();
        if catalog.remove_mode {
            let local: Vec<_> = catalog
                .ordered_themes
                .iter()
                .filter(|theme| theme.is_imported())
                .cloned()
                .collect();
            let rows = theme_rows(&local, None)
                .into_iter()
                .filter(|row| row_matches(row, ThemeFilter::All, &[], query));
            return group_themes(rows, None, &[], None);
        }
        let favorites = &self.config.theme_favorites;
        let current = self.catalog_current_theme();
        let current = current.as_ref().map(|theme| theme.theme_id());
        let side =
            (catalog.target == CatalogTarget::Both).then(|| self.shown_dark(&catalog.accepted));
        let rows = theme_rows(&catalog.ordered_themes, side)
            .into_iter()
            .filter(|row| row_matches(row, catalog.filter, favorites, query));
        group_themes(rows, current, favorites, side)
    }

    fn preview_catalog_theme(&mut self, theme: Arc<ThemeDefinition>) {
        let Some(catalog) = self.theme_catalog.as_mut() else {
            return;
        };
        if catalog.pending || CATALOG_STORE_BUSY.load(Ordering::Acquire) {
            return;
        }
        catalog.removal_confirmation = false;
        self.refresh_catalog_preview(theme);
    }

    fn refresh_catalog_preview(&mut self, theme: Arc<ThemeDefinition>) {
        let locked = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        let Some(catalog) = self.theme_catalog.as_mut() else {
            return;
        };
        catalog.candidate = theme.clone();
        catalog.previewed = !locked;
        if locked {
            return;
        }
        let original = catalog.original.clone();
        let target = catalog.target;
        let terminal_override = original.terminal_theme_override;
        self.restore_catalog_axes(&original);
        if target == CatalogTarget::Both {
            self.set_theme(theme.clone());
        }
        if target == CatalogTarget::Terminal || !terminal_override {
            self.set_terminal_theme(theme);
            if target == CatalogTarget::Terminal {
                self.terminal_theme_override = true;
            }
        }
    }

    /// Moves the list's selection to the next theme (`forward`) or the previous one,
    /// previewing it; see `list_step`.
    pub(super) fn move_catalog_selection(&mut self, forward: bool) {
        let Some(catalog) = &self.theme_catalog else {
            return;
        };
        if catalog.pending || CATALOG_STORE_BUSY.load(Ordering::Acquire) {
            return;
        }
        let id = if catalog.remove_mode {
            catalog.removal_candidate.clone()
        } else {
            Some(catalog.candidate.theme_id().clone())
        };
        let groups = self.catalog_groups();
        let rows: Vec<_> = groups.iter().flat_map(|group| &group.rows).collect();
        let index = id.and_then(|id| rows.iter().position(|row| row.holds(&id)));
        if let Some(next) = list_step(rows.len(), index, forward) {
            self.select_catalog_theme(Arc::clone(&rows[next].theme));
        }
    }

    /// A list row picked: previewed, or in removal the one to remove.
    pub(super) fn select_catalog_theme(&mut self, theme: Arc<ThemeDefinition>) {
        let Some(catalog) = &mut self.theme_catalog else {
            return;
        };
        if catalog.pending {
            return;
        }
        if catalog.remove_mode {
            catalog.removal_candidate = Some(theme.theme_id().clone());
            catalog.removal_confirmation = false;
        } else {
            self.preview_catalog_theme(theme);
        }
    }

    /// Whether `row` is the list's selected row.
    pub(super) fn catalog_selected(&self, row: &ThemeRow) -> bool {
        self.theme_catalog.as_ref().is_some_and(|catalog| {
            if catalog.remove_mode {
                catalog
                    .removal_candidate
                    .as_ref()
                    .is_some_and(|id| row.holds(id))
            } else {
                row.holds(catalog.candidate.theme_id())
            }
        })
    }

    /// The list's filter; picking one leaves removal and attribution.
    pub(super) fn set_catalog_filter(&mut self, filter: ThemeFilter) {
        if let Some(catalog) = &mut self.theme_catalog {
            if catalog.pending {
                return;
            }
            if catalog.remove_mode {
                catalog.status = None;
                catalog.error = None;
            }
            catalog.filter = filter;
            catalog.licenses = false;
            catalog.remove_mode = false;
            catalog.removal_confirmation = false;
        }
    }

    /// The bar's primary action: apply the preview, or in removal remove the selected
    /// local theme (asking first).
    pub(super) fn decide_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .theme_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.remove_mode)
        {
            self.remove_catalog_theme(window, cx);
        } else {
            self.apply_catalog_theme(window, cx);
        }
    }

    /// Stars or unstars the list's selected row.
    pub(super) fn toggle_selected_favorite(&mut self, window: &Window, cx: &mut Context<Self>) {
        let selected = self
            .catalog_groups()
            .into_iter()
            .flat_map(|group| group.rows)
            .find(|row| self.catalog_selected(row));
        if let Some(row) = selected {
            self.toggle_theme_favorite(&row.ids(), window, cx);
        }
    }

    /// The More menu's actions: import, attribution, export and local removal. Like
    /// every list control, they wait while a dialog or the theme store is busy.
    pub(super) fn catalog_menu(&self, focused: bool, cx: &Context<Self>) -> AnyElement {
        let catalog = self.theme_catalog.as_ref();
        let busy = catalog.is_some_and(|catalog| catalog.pending);
        let licenses = catalog.is_some_and(|catalog| catalog.licenses);
        let remove_mode = catalog.is_some_and(|catalog| catalog.remove_mode);
        let open = self.popup == Some(Popup::CatalogMenu);
        // The menu opens and closes itself on a press of its button and reports it
        // through `on_open_change`; a click handler of the button's own would toggle it
        // a second time, closing it again as the press ends.
        let trigger = controls::icon_button("theme-menu-button", IconName::Ellipsis, "More")
            .header()
            .menu_open(open);
        controls::menu(
            "theme-menu",
            controls::highlight(focused, trigger, cx),
            open,
            [
                controls::menu_item(
                    "Import Zed theme…",
                    cx.listener(|this, _, window, cx| {
                        this.import_catalog_theme(window, cx);
                        cx.notify();
                    }),
                )
                .disabled(busy),
                controls::menu_item(
                    "Export selected…",
                    cx.listener(|this, _, _, cx| {
                        this.export_catalog_theme(cx);
                        cx.notify();
                    }),
                )
                .disabled(busy),
                controls::menu_item(
                    if remove_mode {
                        "Back to themes"
                    } else {
                        "Remove local theme"
                    },
                    cx.listener(|this, _, _, cx| {
                        this.toggle_catalog_removal();
                        cx.notify();
                    }),
                )
                .disabled(busy),
                controls::menu_item(
                    if licenses {
                        "Back to themes"
                    } else {
                        "Attribution"
                    },
                    cx.listener(|this, _, _, cx| {
                        if let Some(catalog) = &mut this.theme_catalog {
                            catalog.licenses = !catalog.licenses;
                        }
                        cx.notify();
                    }),
                )
                .disabled(busy),
            ],
        )
        .anchor(Anchor::TopRight)
        .on_open_change(cx.listener(|this, open: &bool, _, cx| {
            this.set_popup(Popup::CatalogMenu, *open);
            cx.notify();
        }))
        .into_any_element()
    }

    fn catalog_action_theme(&self) -> Option<Arc<ThemeDefinition>> {
        let catalog = self.theme_catalog.as_ref()?;
        if catalog.remove_mode {
            self.theme_library
                .resolve(catalog.removal_candidate.as_ref()?)
        } else {
            Some(catalog.candidate.clone())
        }
    }

    fn toggle_catalog_removal(&mut self) {
        let first = self
            .theme_library
            .entries()
            .find(|theme| theme.is_imported())
            .map(|theme| theme.theme_id().clone());
        let original = match &self.theme_catalog {
            Some(catalog) if !catalog.pending => catalog.original.clone(),
            _ => return,
        };
        // Removal does not preview: the panes go back to the accepted colors.
        self.restore_catalog_axes(&original);
        let current = self.catalog_current_theme();
        if let Some(catalog) = &mut self.theme_catalog {
            catalog.remove_mode = !catalog.remove_mode;
            catalog.licenses = false;
            catalog.previewed = false;
            if let Some(current) = current {
                catalog.candidate = current;
            }
            catalog.removal_candidate = first;
            catalog.removal_confirmation = false;
            catalog.error = None;
            catalog.status = catalog
                .remove_mode
                .then(|| "Select an unused local theme. Its source file is kept.".into());
        }
    }

    pub(super) fn apply_catalog_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .theme_catalog
            .as_ref()
            .is_none_or(|catalog| catalog.pending)
            || CATALOG_STORE_BUSY.load(Ordering::Acquire)
            || self.config.provenance.theme == crate::config::ValueSource::CommandLine
        {
            return;
        }
        let Some(mut catalog) = self.theme_catalog.take() else {
            return;
        };
        // The window settings as they are now; the session's copy predates any change
        // made beside the grid (transparency, opacity).
        let mut appearance = if catalog.scope == SettingsScope::Global {
            self.config.configured_appearance.clone()
        } else {
            self.accepted_appearance()
        };
        if catalog.target == CatalogTarget::Both {
            appearance.theme = catalog.candidate.theme_id().clone();
        }
        if catalog.target == CatalogTarget::Terminal {
            appearance.terminal_theme = catalog.candidate.theme_id().clone();
            appearance.terminal_theme_override = true;
        }
        if catalog.scope == SettingsScope::Window {
            self.restore_catalog_axes(&catalog.original);
            self.apply_scoped_appearance(appearance, window, cx);
        } else {
            if let Err(error) = self.config.save_global_appearance(appearance) {
                catalog.error = Some(error.clone());
                self.global_error = Some(error);
                self.theme_catalog = Some(catalog);
                cx.notify();
                return;
            }
            if catalog.target == CatalogTarget::Both {
                self.state.appearance.theme = None;
            }
            if catalog.target == CatalogTarget::Terminal {
                self.state.appearance.terminal_theme = None;
                self.state.appearance.terminal_theme_override = None;
            }
            let accepted = self.accepted_appearance();
            self.restore_catalog_axes(&accepted);
            self.save_state();
            self.broadcast_global_appearance(window, cx);
        }
        // The family's choice for that side, which a change of mode brings back.
        if catalog.target == CatalogTarget::Both {
            let applied = catalog.candidate.clone();
            self.remember_theme_variant(&applied, window, cx);
        }
        // With the list open the session goes on from the colors just applied.
        self.resume_theme_session(Some(catalog));
        cx.notify();
    }

    /// After a change of colors beside the theme session `session` (taken first): with
    /// its list open it goes on from the colors now in effect, keeping its filter and
    /// search; otherwise it has ended.
    fn resume_theme_session(&mut self, session: Option<CatalogState>) {
        if let Some(session) = session
            && session.list
        {
            self.start_theme_session(session.pane, session.target, true);
            if let Some(restarted) = &mut self.theme_catalog {
                restarted.filter = session.filter;
                restarted.query = session.query;
            }
        }
    }

    /// The theme a change to the dark side (light when not `dark`) moves `theme` to,
    /// see `family_variant`: the variant its family last used there comes back.
    fn variant_for_side(&self, theme: &ThemeId, dark: bool) -> Option<Arc<ThemeDefinition>> {
        let current = self.resolve_theme(theme);
        let remembered = self
            .config
            .theme_variants
            .get(current.family())
            .and_then(|variants| variants.side(dark));
        family_variant(&current, dark, self.theme_library.entries(), remembered).cloned()
    }

    /// Records `theme` as its family's variant for its side, when the family has both,
    /// for a change of mode to bring back; the other windows learn it too.
    fn remember_theme_variant(
        &mut self,
        theme: &ThemeDefinition,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let paired = self
            .theme_library
            .entries()
            .any(|other| other.family() == theme.family() && other.is_dark() != theme.is_dark());
        if !paired {
            return;
        }
        let before = self.config.theme_variants.get(theme.family()).cloned();
        if let Err(error) =
            self.config
                .save_theme_variant(theme.family(), theme.is_dark(), theme.theme_id())
        {
            self.global_error = Some(error);
            return;
        }
        if self.config.theme_variants.get(theme.family()) == before.as_ref() {
            return;
        }
        let current = Window::window_handle(window).window_id();
        for handle in cx.windows() {
            if handle.window_id() == current {
                continue;
            }
            let Some(target) = handle.downcast::<CompiApp>() else {
                continue;
            };
            let _ = target.update(cx, |other, _, _| {
                if other.config.path == self.config.path {
                    other.config.theme_variants = self.config.theme_variants.clone();
                }
            });
        }
    }

    /// Picks `mode` for the Settings scope (Appearance's System, Light and Dark, the
    /// palette's Appearance commands): the scope's theme becomes its family's variant
    /// on the side the mode shows (see `variant_for_side`), applied as Apply in the
    /// theme list applies one. A theme with nothing on that side stays.
    pub(super) fn set_appearance_mode(
        &mut self,
        mode: AppearanceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.provenance.theme == crate::config::ValueSource::CommandLine {
            self.global_error = Some("Colors are fixed by --theme.".into());
            return;
        }
        if self
            .theme_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.pending)
            || CATALOG_STORE_BUSY.load(Ordering::Acquire)
        {
            return;
        }
        let mut appearance = self.scoped_appearance();
        let left = self.resolve_theme(&appearance.theme);
        let next = self.variant_for_side(&appearance.theme, mode.is_dark(self.system_dark));
        if appearance.mode == Some(mode) && next.is_none() {
            return;
        }
        appearance.mode = Some(mode);
        if let Some(next) = &next {
            appearance.theme = next.theme_id().clone();
        }
        // A theme session's preview gives way to the new theme.
        let session = self.theme_catalog.take();
        if self.settings_scope == SettingsScope::Global {
            if let Err(error) = self.config.save_global_appearance(appearance) {
                self.global_error = Some(error);
                self.theme_catalog = session;
                return;
            }
            self.state.appearance.theme = None;
            self.state.appearance.mode = None;
            let accepted = self.accepted_appearance();
            self.restore_catalog_axes(&accepted);
            self.save_state();
            self.broadcast_global_appearance(window, cx);
        } else {
            if let Some(session) = &session {
                self.restore_catalog_axes(&session.original);
            }
            self.apply_scoped_appearance(appearance, window, cx);
        }
        // The theme left and the one shown now, for the way back.
        if let Some(next) = next {
            self.remember_theme_variant(&left, window, cx);
            self.remember_theme_variant(&next, window, cx);
        }
        self.resume_theme_session(session);
        cx.notify();
    }

    /// Toggle light/dark theme: Light or Dark, whichever is opposite the side shown now
    /// (see `shown_dark`), from System too.
    pub(super) fn toggle_theme_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = if self.shown_dark(&self.scoped_appearance()) {
            AppearanceMode::Light
        } else {
            AppearanceMode::Dark
        };
        self.set_appearance_mode(mode, window, cx);
    }

    /// The system's appearance, as `window` has it now: in System mode the global
    /// defaults' theme and this window's own move to their family's variant on the
    /// system's side, as a pick of System does. Runs as the window opens and whenever
    /// the system changes between light and dark.
    pub(super) fn follow_system_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        if self.config.provenance.theme == crate::config::ValueSource::CommandLine
            || self
                .theme_catalog
                .as_ref()
                .is_some_and(|catalog| catalog.pending)
            || CATALOG_STORE_BUSY.load(Ordering::Acquire)
        {
            return;
        }
        let mut switched = Vec::new();
        let mut global = false;
        let mut defaults = self.config.configured_appearance.clone();
        if defaults.mode == Some(AppearanceMode::System)
            && let Some(next) = self.variant_for_side(&defaults.theme, self.system_dark)
        {
            let left = self.resolve_theme(&defaults.theme);
            defaults.theme = next.theme_id().clone();
            match self.config.save_global_appearance(defaults) {
                Ok(()) => {
                    global = true;
                    switched.extend([left, next]);
                }
                Err(error) => self.global_error = Some(error),
            }
        }
        // This window's own theme or mode, over the global defaults.
        let own = &self.state.appearance;
        let accepted = self.accepted_appearance();
        if (own.theme.is_some() || own.mode.is_some())
            && accepted.mode == Some(AppearanceMode::System)
            && let Some(next) = self.variant_for_side(&accepted.theme, self.system_dark)
        {
            switched.extend([self.resolve_theme(&accepted.theme), next.clone()]);
            self.state.appearance.theme = Some(next.theme_id().clone());
            self.save_state();
        }
        if switched.is_empty() {
            return;
        }
        let session = self.theme_catalog.take();
        let accepted = self.accepted_appearance();
        self.restore_catalog_axes(&accepted);
        if global {
            self.broadcast_global_appearance(window, cx);
        }
        for theme in switched {
            self.remember_theme_variant(&theme, window, cx);
        }
        self.resume_theme_session(session);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_global_appearance(
        &mut self,
        appearance: AppearanceSettings,
        favorites: Vec<ThemeId>,
        ui_font: UiFontPreset,
        density: crate::theme::WorkspaceDensity,
        terminal_font: crate::config::FontSettings,
        chat_text_size: f32,
        file_text_size: Option<f32>,
        ui_text_sizes: crate::config::UiTextSizes,
        window: &mut Window,
    ) {
        // The family and size follow live; line height and fallbacks do not.
        let terminal_font_changed = self.config.configured_font.family != terminal_font.family;
        let font_size_changed = self.config.configured_font.size != terminal_font.size;
        let chat_text_size_changed = self.config.chat_text_size != chat_text_size;
        let file_text_size_changed = self.config.file_text_size != file_text_size;
        if self.config.configured_appearance == appearance
            && self.config.theme_favorites == favorites
            && self.config.ui_font == ui_font
            && self.config.density == density
            && !terminal_font_changed
            && !font_size_changed
            && !chat_text_size_changed
            && !file_text_size_changed
            && self.config.ui_text_sizes == ui_text_sizes
        {
            return;
        }
        if chat_text_size_changed {
            self.config.chat_text_size = chat_text_size;
            self.remeasure_chats();
        }
        // Files pick their typography up when they next draw (`prepare_content`).
        self.config.file_text_size = file_text_size;
        self.config.ui_text_sizes = ui_text_sizes;
        self.config.configured_appearance = appearance.clone();
        self.config.theme_favorites = favorites;
        self.config.ui_font = ui_font;
        self.ui_font = crate::font_catalog::resolve_ui_font(ui_font, window.text_system());
        if self.config.density != density {
            self.config.density = density;
            self.rebuild_layout(window, true);
        }
        if terminal_font_changed {
            self.config.configured_font.family = terminal_font.family.clone();
            if self.config.provenance.font_family != crate::config::ValueSource::CommandLine {
                self.config.font.family = terminal_font.family;
                self.config.provenance.font_family = crate::config::ValueSource::Configuration;
                self.font_settings = self.config.font.clone();
                self.typography_scale = 0.0;
            }
        }
        // A size saved anywhere applies here too, even over `--font-size`, as when saved here.
        if font_size_changed {
            self.config.configured_font.size = terminal_font.size;
            self.config.font.size = terminal_font.size;
            self.config.provenance.font_size = crate::config::ValueSource::Configuration;
            self.font_settings = self.config.font.clone();
            self.typography_scale = 0.0;
        }
        let cli = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        if !cli {
            self.config.appearance.theme = appearance.theme.clone();
            self.config.appearance.terminal_theme = appearance.terminal_theme.clone();
            self.config.appearance.terminal_theme_override = appearance.terminal_theme_override;
            self.config.appearance.mode = appearance.mode;
            self.config.provenance.theme = crate::config::ValueSource::Configuration;
        }
        self.config.appearance.terminal_opacity = appearance.terminal_opacity;
        self.config.appearance.background_effect = appearance.background_effect;
        self.config.appearance.transparent_background = appearance.transparent_background;
        let accepted = inherited_appearance(&self.config, &self.state.appearance);
        self.terminal_opacity = accepted.terminal_opacity;
        self.background_effect = accepted.background_effect;
        self.transparent_background = accepted.transparent_background;
        self.report_missing_theme_ids(&accepted);
        if let Some(catalog) = &mut self.theme_catalog {
            catalog.original = accepted.clone();
            catalog.accepted = if catalog.scope == SettingsScope::Global {
                appearance.clone()
            } else {
                accepted.clone()
            };
            let candidate = catalog.candidate.clone();
            let previewed = catalog.previewed;
            if previewed {
                self.refresh_catalog_preview(candidate);
            } else {
                self.restore_catalog_axes(&accepted);
            }
        } else {
            self.restore_catalog_axes(&accepted);
        }
        self.apply_window_background(window);
    }

    pub(super) fn broadcast_global_appearance(&self, window: &Window, cx: &mut Context<Self>) {
        let current = Window::window_handle(window).window_id();
        for handle in cx.windows() {
            if handle.window_id() == current {
                continue;
            }
            let Some(target) = handle.downcast::<CompiApp>() else {
                continue;
            };
            let _ = target.update(cx, |other, target_window, target_cx| {
                if other.config.path == self.config.path {
                    other.sync_global_appearance(
                        self.config.configured_appearance.clone(),
                        self.config.theme_favorites.clone(),
                        self.config.ui_font,
                        self.config.density,
                        self.config.configured_font.clone(),
                        self.config.chat_text_size,
                        self.config.file_text_size,
                        self.config.ui_text_sizes,
                        target_window,
                    );
                    target_cx.notify();
                }
            });
        }
    }

    pub(super) fn adopt_theme_library(
        &mut self,
        library: ThemeLibrary,
        mut diagnostics: Vec<String>,
    ) {
        self.theme_library = library;
        let accepted = self.accepted_appearance();
        diagnostics.extend(self.missing_theme_diagnostics(&accepted));
        self.restore_catalog_axes(&accepted);
        if !diagnostics.is_empty() {
            self.global_error = Some(diagnostics.join("\n"));
        }
        let ordered_themes = self
            .theme_catalog
            .as_ref()
            .map(|_| self.catalog_ordered_themes());
        if let Some(catalog) = &mut self.theme_catalog {
            catalog.ordered_themes = ordered_themes.unwrap_or_default();
            catalog.candidate = self
                .theme_library
                .resolve(catalog.candidate.theme_id())
                .unwrap_or_else(|| self.theme_library.fallback());
            let candidate = catalog.candidate.clone();
            let previewed = catalog.previewed;
            if previewed {
                self.refresh_catalog_preview(candidate);
            }
        }
    }

    fn missing_theme_diagnostics(&self, appearance: &AppearanceSettings) -> Vec<String> {
        [("Theme", &appearance.theme), ("Terminal colors", appearance.effective_terminal_theme())]
            .into_iter()
            .filter(|(_, id)| self.theme_library.resolve(id).is_none())
            .map(|(axis, id)| format!("{axis} theme '{}' is unavailable; using Compi Neutral. The saved selection is retained.", id.id()))
            .collect()
    }

    fn report_missing_theme_ids(&mut self, appearance: &AppearanceSettings) {
        let diagnostics = self.missing_theme_diagnostics(appearance);
        if !diagnostics.is_empty() && self.global_error.is_none() {
            self.global_error = Some(diagnostics.join("\n"));
        }
    }

    pub(super) fn broadcast_theme_library(&self, window: &Window, cx: &mut Context<Self>) {
        let current = Window::window_handle(window).window_id();
        for handle in cx.windows() {
            if handle.window_id() == current {
                continue;
            }
            let Some(target) = handle.downcast::<CompiApp>() else {
                continue;
            };
            let _ = target.update(cx, |other, _, target_cx| {
                // All local windows use the same managed store, regardless of config path.
                other.adopt_theme_library(self.theme_library.clone(), Vec::new());
                target_cx.notify();
            });
        }
    }

    fn set_catalog_notice(&mut self, error: Option<String>, status: Option<String>) {
        if let Some(catalog) = &mut self.theme_catalog {
            catalog.pending = false;
            catalog.error = error;
            catalog.status = status;
        }
    }

    fn finish_catalog_io(&mut self, operation: u64, error: Option<String>, status: Option<String>) {
        if self
            .theme_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.operation_id == operation)
        {
            self.set_catalog_notice(error, status);
        }
    }

    fn begin_catalog_io(&mut self) -> Option<u64> {
        let catalog = self.theme_catalog.as_mut()?;
        if catalog.pending {
            return None;
        }
        catalog.pending = true;
        catalog.operation_id = CATALOG_OPERATION_ID.fetch_add(1, Ordering::Relaxed);
        catalog.error = None;
        catalog.status = None;
        Some(catalog.operation_id)
    }

    fn import_catalog_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(operation) = self.begin_catalog_io() else {
            return;
        };
        let source_window = gpui::WindowHandle::<CompiApp>::new(window.window_handle().window_id());
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Zed theme JSON".into()),
        });
        let mut library = self.theme_library.clone();
        cx.spawn(async move |weak, cx| {
            let path = match picker.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(error)) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.finish_catalog_io(
                            operation,
                            Some(format!("Could not open Import dialog: {error}")),
                            None,
                        );
                        cx.notify();
                    });
                    return;
                }
                _ => None,
            };
            let Some(path) = path else {
                let _ = weak.update(cx, |this, cx| {
                    this.finish_catalog_io(operation, None, None);
                    cx.notify();
                });
                return;
            };
            let Some(permit) = CatalogStorePermit::acquire() else {
                let _ = weak.update(cx, |this, cx| {
                    this.finish_catalog_io(
                        operation,
                        Some("Theme store is busy. Try again shortly.".into()),
                        None,
                    );
                    cx.notify();
                });
                return;
            };
            let _permit = permit;
            let (library, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = library.import_file(&path);
                    (library, result)
                })
                .await;
            let _ = source_window.update(cx, |this, window, cx| {
                match result {
                    Ok(themes) => {
                        this.adopt_theme_library(library, Vec::new());
                        this.finish_catalog_io(
                            operation,
                            None,
                            Some(format!(
                                "Imported {} ({} variant{}) locally. Not applied or published.",
                                themes[0].family(),
                                themes.len(),
                                if themes.len() == 1 { "" } else { "s" },
                            )),
                        );
                        this.broadcast_theme_library(window, cx);
                    }
                    Err(error) => this.finish_catalog_io(operation, Some(error), None),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_catalog_theme(&mut self, cx: &mut Context<Self>) {
        let Some(theme) = self.catalog_action_theme() else {
            return;
        };
        let Some(operation) = self.begin_catalog_io() else {
            return;
        };
        let filename: String = theme
            .label()
            .chars()
            .take(96)
            .map(|value| {
                if matches!(value, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '-'
                } else {
                    value
                }
            })
            .collect();
        let name = format!("{}.json", filename.trim_end_matches(['.', ' ']));
        let picker = cx.prompt_for_new_path(std::path::Path::new("."), Some(&name));
        let library = self.theme_library.clone();
        let id = theme.theme_id().clone();
        cx.spawn(async move |weak, cx| {
            let path = match picker.await {
                Ok(Ok(path)) => path,
                Ok(Err(error)) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.finish_catalog_io(
                            operation,
                            Some(format!("Could not open Export dialog: {error}")),
                            None,
                        );
                        cx.notify();
                    });
                    return;
                }
                _ => None,
            };
            let Some(path) = path else {
                let _ = weak.update(cx, |this, cx| {
                    this.finish_catalog_io(operation, None, None);
                    cx.notify();
                });
                return;
            };
            let Some(permit) = CatalogStorePermit::acquire() else {
                let _ = weak.update(cx, |this, cx| {
                    this.finish_catalog_io(
                        operation,
                        Some("Theme store is busy. Try again shortly.".into()),
                        None,
                    );
                    cx.notify();
                });
                return;
            };
            let _permit = permit;
            let result = cx
                .background_executor()
                .spawn(async move { library.export_file(&id, &path) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.finish_catalog_io(
                        operation,
                        None,
                        Some("Zed theme JSON exported. Existing attribution and notices are preserved.".into()),
                    ),
                    Err(error) => this.finish_catalog_io(operation, Some(error), None),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn theme_removal_blockers(&self, id: &ThemeId) -> Vec<&'static str> {
        let mut blockers = Vec::new();
        if &self.config.configured_appearance.theme == id
            || self.config.configured_appearance.effective_terminal_theme() == id
        {
            blockers.push("global defaults");
        }
        if self.config.provenance.theme == crate::config::ValueSource::CommandLine
            && (&self.config.appearance.theme == id
                || self.config.appearance.effective_terminal_theme() == id)
        {
            blockers.push("a command-line theme selection");
        }
        let accepted = self.accepted_appearance();
        if &accepted.theme == id || accepted.effective_terminal_theme() == id {
            blockers.push("an open window's accepted appearance");
        }
        if let Some(catalog) = &self.theme_catalog
            && (&catalog.original.theme == id
                || catalog.original.effective_terminal_theme() == id
                || &catalog.accepted.theme == id
                || catalog.accepted.effective_terminal_theme() == id
                || catalog.candidate.theme_id() == id)
        {
            blockers.push("an open theme preview");
        }
        blockers
    }

    fn remove_catalog_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(theme) = self.catalog_action_theme() else {
            return;
        };
        if !theme.is_imported() {
            self.set_catalog_notice(Some("Bundled themes cannot be removed.".into()), None);
            return;
        }
        let id = theme.theme_id().clone();
        let mut blockers = self.theme_removal_blockers(&id);
        let current = Window::window_handle(window).window_id();
        let source_window = gpui::WindowHandle::<CompiApp>::new(current);
        for handle in cx.windows() {
            if handle.window_id() == current {
                continue;
            }
            let Some(target) = handle.downcast::<CompiApp>() else {
                continue;
            };
            let _ = target.update(cx, |other, _, _| {
                blockers.extend(other.theme_removal_blockers(&id))
            });
        }
        blockers.sort_unstable();
        blockers.dedup();
        if !blockers.is_empty() {
            self.set_catalog_notice(
                Some(format!(
                    "Cannot remove {}: used by {}. Switch away or cancel those previews first.",
                    theme.label(),
                    blockers.join(", ")
                )),
                None,
            );
            return;
        }
        let Some(catalog) = &mut self.theme_catalog else {
            return;
        };
        if catalog.pending {
            return;
        }
        if !catalog.removal_confirmation {
            catalog.removal_confirmation = true;
            catalog.error = None;
            catalog.status = Some(format!(
                "Remove {} from the local library? Confirm removal deletes only this variant; sibling variants and the external source file are kept.",
                theme.label()
            ));
            return;
        }
        let Some(permit) = CatalogStorePermit::acquire() else {
            self.set_catalog_notice(Some("Theme store is busy. Try again shortly.".into()), None);
            return;
        };
        let Some(operation) = self.begin_catalog_io() else {
            return;
        };
        let mut library = self.theme_library.clone();
        let mut config = self.config.clone();
        let previous_favorites = config.theme_favorites.clone();
        let favorites: Vec<_> = previous_favorites
            .iter()
            .filter(|favorite| *favorite != &id)
            .cloned()
            .collect();
        cx.spawn(async move |_, cx| {
            let _permit = permit;
            let (library, result, durable_favorites) = cx.background_executor().spawn(async move {
                let result = config.save_theme_favorites(&favorites).and_then(|()| {
                    library.remove(&id).map_err(|error| {
                        if let Err(rollback) = config.save_theme_favorites(&previous_favorites) {
                            format!("{error}\nFavorite rollback also failed: {rollback}. The theme remains in the library.")
                        } else { error }
                    })
                });
                (library, result, config.theme_favorites)
            }).await;
            let _ = source_window.update(cx, |this, window, cx| {
                this.config.theme_favorites = durable_favorites;
                if result.is_ok() { this.adopt_theme_library(library, Vec::new()); }
                match result {
                    Ok(()) => this.finish_catalog_io(operation, None, Some("Local theme removed. Its external source file is untouched.".into())),
                    Err(error) => this.finish_catalog_io(operation, Some(error), None),
                }
                if let Some(catalog) = &mut this.theme_catalog && catalog.operation_id == operation {
                    catalog.removal_confirmation = false;
                    catalog.removal_candidate = None;
                }
                this.broadcast_theme_library(window, cx);
                this.broadcast_global_appearance(window, cx);
                cx.notify();
            });
        }).detach();
    }

    /// Stars a row's theme (`row`, the theme it shows first, then a pair's other one),
    /// or unstars the row when any of them is starred.
    fn toggle_theme_favorite(&mut self, row: &[ThemeId], window: &Window, cx: &mut Context<Self>) {
        if self
            .theme_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.pending)
            || CATALOG_STORE_BUSY.load(Ordering::Acquire)
        {
            return;
        }
        let Some(first) = row.first() else {
            return;
        };
        let mut favorites = self.config.theme_favorites.clone();
        if favorites.iter().any(|favorite| row.contains(favorite)) {
            favorites.retain(|favorite| !row.contains(favorite));
        } else {
            favorites.push(first.clone());
        }
        if let Err(error) = self.config.save_theme_favorites(&favorites) {
            self.global_error = Some(error.clone());
            if let Some(catalog) = &mut self.theme_catalog {
                catalog.error = Some(error);
            }
        } else {
            if let Some(catalog) = &mut self.theme_catalog {
                catalog.error = None;
            }
            self.broadcast_global_appearance(window, cx);
        }
        cx.notify();
    }

    /// The theme section: a title line (Theme, with the appearance mode switch at its
    /// right; the terminal colors page leads with a back control instead), notices, then
    /// a framed box: its toolbar (search, filter, More) over every row under its group's
    /// label (see `catalog_groups`), in its own scroll (`list`, whose viewport `viewport`
    /// records). On the terminal colors page (`terminal_page`) the box fills the rest of
    /// the page; on Appearance its list is `THEME_LIST_HEIGHT` tall, with the page's
    /// other cards below it.
    pub(super) fn render_theme_section(
        &self,
        row: &RowCx,
        search: &Entity<gpui_component::input::InputState>,
        (list, viewport): (&ScrollHandle, AnyElement),
        terminal_page: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(catalog) = &self.theme_catalog else {
            return div().into_any_element();
        };
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let terminal = catalog.target == CatalogTarget::Terminal;
        let locked = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        let current_id = self
            .catalog_current_theme()
            .map(|theme| theme.theme_id().clone());
        let list_focused = self.settings_focused(row, SettingsAction::ThemeList);
        let star_focused = self.settings_focused(row, SettingsAction::ThemeFavorite);
        let more_focused = self.settings_focused(row, SettingsAction::ThemeMore);
        let filters_focused = self.settings_focused(row, SettingsAction::ThemeFilter);
        let filter_row = row.clone();
        let filters = controls::segmented(
            "theme-filter",
            ThemeFilter::ALL
                .into_iter()
                .enumerate()
                .map(|(index, filter)| {
                    let row = filter_row.clone();
                    controls::text_button(("theme-filter", index), filter.label())
                        .selected(catalog.filter == filter && !catalog.remove_mode)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focus_settings_control(&row, SettingsAction::ThemeFilter);
                            this.set_catalog_filter(filter);
                            cx.notify();
                        }))
                }),
        );
        let title = div()
            .flex_none()
            .min_w_0()
            .flex()
            .items_center()
            .gap_3()
            .when(terminal_page, |title| {
                title.child(
                    self.settings_control(
                        row,
                        SettingsAction::ThemeBack,
                        controls::icon_button((row.row, 0_usize), IconName::ChevronLeft, "Back")
                            .header()
                            .key("escape"),
                        cx,
                    ),
                )
            })
            .child(
                settings_group_label(
                    if catalog.remove_mode {
                        "Remove local themes"
                    } else if terminal {
                        "Terminal colors"
                    } else {
                        "Theme"
                    },
                    &colors,
                )
                .flex_none(),
            )
            .when(!terminal, |title| {
                title.child(div().ml_auto().child(self.render_appearance_mode(
                    row,
                    !row.compact,
                    cx,
                )))
            });
        let toolbar = div()
            .flex_none()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .p(ui_rems(THEME_LIST_PADDING))
            .border_b_1()
            .border_color(color(colors.border))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(ui_rems(120.0))
                    .child(
                        gpui_component::input::Input::new(search)
                            .appearance(true)
                            .cleanable(true)
                            .with_size(gpui_component::Size::Small),
                    )
                    .child(self.settings_focus_anchor(
                        self.settings_focused(row, SettingsAction::ThemeSearch),
                        cx,
                    )),
            )
            .child(
                controls::highlight(filters_focused, filters, cx)
                    .child(self.settings_focus_anchor(filters_focused, cx)),
            )
            .child(
                div()
                    .relative()
                    .child(self.catalog_menu(more_focused, cx))
                    .child(self.settings_focus_anchor(more_focused, cx)),
            );
        let override_note = !terminal && self.scoped_appearance().terminal_theme_override;
        let notices = (catalog.pending
            || catalog.error.is_some()
            || catalog.status.is_some()
            || locked
            || override_note)
            .then(|| {
                div()
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                    .text_color(muted)
                    .when(locked, |notes| notes.child("Colors are fixed by --theme."))
                    .when(override_note && !locked, |notes| {
                        notes.child("Terminal colors are overridden in Advanced.")
                    })
                    .when(catalog.pending, |notes| {
                        notes.child("Waiting for dialog or local theme store…")
                    })
                    .when_some(catalog.error.clone(), |notes, error| {
                        notes.child(controls::inline_error(error, colors.background, cx))
                    })
                    .when_some(catalog.status.clone(), |notes, status| notes.child(status))
            });
        let content = if catalog.licenses {
            let attribution = self
                .catalog_action_theme()
                .unwrap_or_else(|| catalog.candidate.clone());
            settings_card(&colors)
                .p_4()
                .gap_4()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                .child(settings_group_label("Selected theme attribution", &colors))
                .child(attribution.attribution().to_owned())
                .child(settings_group_label("Bundled theme licenses", &colors))
                .child(crate::theme::THEME_ATTRIBUTION)
                .child(settings_group_label("Bundled font licenses", &colors))
                .child(crate::font_catalog::FONT_ATTRIBUTION)
                .child(settings_group_label("Bundled icon licenses", &colors))
                .child(crate::gui::language_icons::ATTRIBUTION)
                .child(crate::gui::model_icons::ATTRIBUTION)
                .child(crate::gui::lucide_icons::ATTRIBUTION)
                .into_any_element()
        } else {
            let groups = self.catalog_groups();
            if groups.is_empty() {
                controls::empty_state(
                    if catalog.remove_mode {
                        "No matching local themes to remove."
                    } else {
                        "No matching themes. Try another search or filter."
                    },
                    None,
                    cx,
                )
                .into_any_element()
            } else {
                let mut first = 0;
                let sections = groups.iter().map(|group| {
                    let start = first;
                    first += group.rows.len();
                    let rows = group.rows.iter().enumerate().map(|(offset, theme_row)| {
                        let selected = self.catalog_selected(theme_row);
                        let current = !catalog.remove_mode
                            && current_id.as_ref().is_some_and(|id| theme_row.holds(id));
                        self.render_theme_list_row(
                            row,
                            (start + offset, theme_row),
                            (selected, current),
                            (list_focused, star_focused),
                            offset == 0,
                            cx,
                        )
                    });
                    div()
                        .flex()
                        .flex_col()
                        .gap(ui_rems(THEME_ROW_GAP))
                        .child(
                            settings_group_label(group.label, &colors)
                                .h(ui_rems(THEME_GROUP_LABEL_HEIGHT))
                                .flex()
                                .items_end(),
                        )
                        .children(rows)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .pb_2()
                    .children(sections)
                    .into_any_element()
            }
        };
        // No `min_h_0`: the title, notes and the list's minimum height always fit, and a
        // short page scrolls around them.
        let list_scroll = list.clone();
        let rows = div()
            .relative()
            .min_w_0()
            .when(terminal_page, |area| area.flex_1().min_h(ui_rems(120.0)))
            .when(!terminal_page, |area| area.h(ui_rems(THEME_LIST_HEIGHT)))
            // GPUI hands a wheel to every scroll under the pointer, so the page would
            // scroll along with the list. The list keeps the wheel while it has room to
            // move; past either end the page takes it.
            .on_scroll_wheel(move |_, _, cx| {
                if list_keeps_wheel(list_scroll.offset().y, list_scroll.max_offset().y) {
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .id("theme-list")
                    .absolute()
                    .inset_0()
                    .overflow_y_scroll()
                    .track_scroll(list)
                    // Room for a row's ring on every edge, and on the right for the
                    // scrollbar.
                    .pl(ui_rems(THEME_LIST_PADDING))
                    .py(ui_rems(THEME_LIST_PADDING))
                    .pr(ui_rems(THEME_LIST_PADDING + THEME_LIST_SCROLLBAR))
                    .child(content),
            )
            .child(
                Scrollbar::vertical(list)
                    .id("theme-list-scrollbar")
                    .mode(ScrollbarMode::Always),
            )
            .child(viewport);
        div()
            .when(terminal_page, |section| section.flex_1())
            .when(!terminal_page, |section| section.flex_none())
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(title)
            .children(notices)
            .child(
                // Its own framed box, so it reads as a list that scrolls inside the page.
                settings_card(&colors)
                    .overflow_hidden()
                    .when(terminal_page, |area| area.flex_1())
                    .child(toolbar)
                    .child(rows),
            )
            .into_any_element()
    }

    /// The appearance mode switch: System, Light and Dark with their icons (monitor,
    /// sun, moon), labelled when `labels`, each named in its tooltip. On the theme
    /// list's title line and in Quick Appearance; Left and Right move it.
    pub(super) fn render_appearance_mode(
        &self,
        row: &RowCx,
        labels: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let focused = self.settings_focused(row, SettingsAction::AppearanceMode);
        let current = self.scoped_mode();
        let locked = self.config.provenance.theme == crate::config::ValueSource::CommandLine;
        let options = AppearanceMode::ALL
            .into_iter()
            .enumerate()
            .map(|(index, mode)| {
                let (icon, detail) = match mode {
                    AppearanceMode::System => {
                        (IconName::Monitor, "Light or dark as the system is.")
                    }
                    AppearanceMode::Light => (IconName::Sun, "Each theme family's light variant."),
                    AppearanceMode::Dark => (IconName::Moon, "Each theme family's dark variant."),
                };
                let id = ("appearance-mode", index);
                let option = if labels {
                    controls::text_button(id, mode.label()).icon(icon)
                } else {
                    controls::icon_button(id, icon, mode.label())
                };
                let row = row.clone();
                option
                    .selected(current == mode)
                    .detail(detail)
                    .disabled_because(locked.then_some("Colors are fixed by --theme."))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_settings_control(&row, SettingsAction::AppearanceMode);
                        this.set_appearance_mode(mode, window, cx);
                        cx.notify();
                    }))
            });
        controls::highlight(
            focused,
            controls::segmented((row.row, 7_usize), options),
            cx,
        )
        .child(self.settings_focus_anchor(focused, cx))
        .into_any_element()
    }

    /// The Settings scope's appearance mode as the switch shows it: the one picked, else
    /// the side its theme is on.
    pub(super) fn scoped_mode(&self) -> AppearanceMode {
        let appearance = self.scoped_appearance();
        appearance.effective_mode(self.resolve_theme(&appearance.theme).is_dark())
    }

    /// The theme `id` resolves to as the theme list shows it on its own side: its
    /// family's row when the family is a pair, else its own.
    pub(super) fn theme_row_of(&self, id: &ThemeId) -> ThemeRow {
        let theme = self.resolve_theme(id);
        let mut family: Vec<_> = self
            .theme_library
            .entries()
            .filter(|other| other.family() == theme.family())
            .cloned()
            .collect();
        sort_themes(&mut family);
        theme_rows(&family, Some(theme.is_dark()))
            .into_iter()
            .find(|row| row.holds(theme.theme_id()))
            .unwrap_or_else(|| ThemeRow::single(&theme, false))
    }

    /// One row of the theme list, drawn in its theme's own colors: its background,
    /// border and text, the iris in its accent and a few of its terminal colors, then
    /// its name. Current, the star, a check (on the previewed one) and ◐ (a family with
    /// both a light and a dark side) sit at the right; the star shows while hovered,
    /// selected or starred. The previewed row is filled with its theme's selected fill.
    /// A row first in its group scrolls into view with the group's label.
    fn render_theme_list_row(
        &self,
        row: &RowCx,
        (index, theme_row): (usize, &ThemeRow),
        (selected, current): (bool, bool),
        (list_focused, star_focused): (bool, bool),
        first_in_group: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &theme_row.theme;
        let own = *theme.colors();
        let mark = color(own.foreground);
        let border = color(own.border);
        let favorites = &self.config.theme_favorites;
        let favorite = theme_row
            .themes()
            .any(|theme| favorites.contains(theme.theme_id()));
        let favorite_ids = theme_row.ids();
        let star = div()
            .id(("theme-star", index))
            .flex_none()
            .size(ui_rems(HEIGHT_INLINE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(RADIUS_CONTROL))
            .cursor_pointer()
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(
                if favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                },
                None,
                None,
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_theme_favorite(&favorite_ids, window, cx);
                cx.stop_propagation();
            }))
            .child(controls::glyph(
                if favorite {
                    IconName::StarFill
                } else {
                    IconName::Star
                },
                mark,
            ));
        let pick = theme.clone();
        let pick_row = row.clone();
        let line = div()
            .id(("theme-row", index))
            .relative()
            .w_full()
            .min_w_0()
            .h(ui_rems(HEIGHT_ROW))
            .px_3()
            .flex()
            .items_center()
            .gap(ui_rems(10.0))
            .rounded(ui_rems(RADIUS_CONTROL))
            .border_1()
            .border_color(border)
            .text_color(color(own.foreground))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.focus_settings_control(&pick_row, SettingsAction::ThemeList);
                this.select_catalog_theme(pick.clone());
                cx.notify();
            }))
            .children(theme_swatch(theme, row.compact))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(selected || current, |name| {
                        name.font_weight(FontWeight::MEDIUM)
                    })
                    .child(theme_row.label().to_owned()),
            )
            .when(current, |line| {
                line.child(
                    div()
                        .flex_none()
                        .px(ui_rems(7.0))
                        .rounded_full()
                        .border_1()
                        .border_color(border)
                        .text_color(color(own.muted))
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .line_height(ui_rems(16.0))
                        .child("Current"),
                )
            });
        let star = controls::highlight(selected && star_focused, star, cx);
        let check = div()
            .flex_none()
            .size(ui_rems(ICON_MARK))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |check| {
                check.child(controls::glyph(IconName::Check, mark))
            });
        let half = theme_row.paired.then(|| half_mark(theme));
        // At rest the row is its theme's opaque background.
        let rest = own.background & 0x00ff_ffff;
        // The fill and the star (unless starred or selected) fade in with the pointer.
        let line = controls::hover_fade(("theme-row-fade", index), move |fade, _, _| {
            line.bg(color(if selected {
                own.selected
            } else {
                fade.mix(rest, own.surface_hover, own.pressed)
            }))
            .child(star.when(!(favorite || selected), |star| {
                star.opacity(fade.hover)
                    .when(fade.hover == 0.0, |star| star.invisible())
            }))
            .child(check)
            .children(half)
        });
        controls::highlight(selected && list_focused, line, cx)
            .w_full()
            .min_w_0()
            .when(selected, |line| {
                // First in its group, scrolling into view brings the group's label too.
                let above = if first_in_group {
                    THEME_GROUP_LABEL_HEIGHT + THEME_ROW_GAP
                } else {
                    0.0
                };
                line.child(
                    div()
                        .absolute()
                        .top(ui_rems(-above))
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(self.settings_focus_anchor(list_focused || star_focused, cx)),
                )
            })
            .into_any_element()
    }

    /// The Apply / Cancel bar at the foot of the Settings pane `pane_id`, while its
    /// theme session waits for a decision.
    pub(super) fn render_theme_bar(
        &self,
        pane_id: &PaneId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let catalog = self
            .theme_catalog
            .as_ref()
            .filter(|catalog| &catalog.pane == pane_id && catalog.awaiting_decision())?;
        let colors = *self.colors();
        let row = RowCx {
            host: SettingsHost::Pane(pane_id.clone()),
            row: THEME_BAR_ROW,
            title: "Theme preview",
            compact: false,
            header: false,
        };
        let status = if catalog.remove_mode {
            "Removal does not change appearance. In-use themes are protected.".to_owned()
        } else {
            format!(
                "Previewing {}{}",
                catalog.candidate.label(),
                if catalog.target == CatalogTarget::Terminal {
                    " in terminals"
                } else {
                    ""
                }
            )
        };
        let decide = controls::text_button(
            "theme-apply",
            if catalog.remove_mode {
                if catalog.removal_confirmation {
                    "Confirm removal"
                } else {
                    "Remove selected"
                }
            } else {
                "Apply"
            },
        )
        .header()
        .key("enter")
        .loading(catalog.pending);
        let bar = div()
            .flex_none()
            .px_4()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .text_size(ui_rems(UI_BODY_TEXT_SIZE))
            .border_t_1()
            .border_color(color(colors.border))
            .bg(color(colors.surface))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .text_color(color(modal_text_color(colors.muted, &colors)))
                    .child(status),
            )
            .child(
                self.settings_control(
                    &row,
                    SettingsAction::ThemeCancel,
                    controls::text_button("theme-cancel", "Cancel")
                        .header()
                        .key("escape"),
                    cx,
                ),
            )
            .child(self.settings_control(
                &row,
                SettingsAction::ThemeApply,
                if catalog.remove_mode {
                    decide.danger()
                } else {
                    decide.primary()
                },
                cx,
            ));
        Some(
            motion::reveal(
                SharedString::from(format!("theme-bar-{pane_id}")),
                true,
                motion::OVERLAY,
                bar,
                |bar, frame| {
                    let rise = px((1.0 - frame.progress) * 6.0);
                    div()
                        .flex_none()
                        .relative()
                        .top(rise)
                        .opacity(frame.progress)
                        .child(bar)
                        .into_any_element()
                },
            )
            .into_any_element(),
        )
    }
}

/// Between theme list rows, and between a group's label and its first row.
const THEME_ROW_GAP: f32 = 6.0;
/// The height of a group's label in the theme list.
const THEME_GROUP_LABEL_HEIGHT: f32 = 18.0;
/// The height of the theme list's own scroll on the Appearance page, above its cards.
const THEME_LIST_HEIGHT: f32 = 380.0;
/// Between the theme list's frame and its rows.
const THEME_LIST_PADDING: f32 = 12.0;
/// Kept clear on the theme list's right for its scrollbar.
const THEME_LIST_SCROLLBAR: f32 = 8.0;

/// Whether the theme list keeps a wheel it has just applied, so the page does not scroll
/// with it: when its new offset (`offset`, zero at the top and negative below it) is
/// still within its range (`max`, the farthest it scrolls). An offset past either end
/// means the list had no room that way, and the page scrolls instead.
fn list_keeps_wheel(offset: Pixels, max: Pixels) -> bool {
    offset <= Pixels::ZERO && offset >= -max
}

/// One row of the theme list: one theme, or a theme family with one variant on each
/// side as a single row showing the variant on the side the list shows.
#[derive(Clone)]
pub(super) struct ThemeRow {
    /// The theme the row is drawn in and picks.
    pub(super) theme: Arc<ThemeDefinition>,
    /// A family's row: its variant on the other side.
    pub(super) other: Option<Arc<ThemeDefinition>>,
    /// The theme's family has a light and a dark side (◐).
    pub(super) paired: bool,
}

impl ThemeRow {
    fn single(theme: &Arc<ThemeDefinition>, paired: bool) -> Self {
        Self {
            theme: Arc::clone(theme),
            other: None,
            paired,
        }
    }

    /// The row's name: its family's for a family's row, else its theme's.
    pub(super) fn label(&self) -> &str {
        if self.other.is_some() {
            self.theme.family()
        } else {
            self.theme.label()
        }
    }

    /// The themes the row stands for: its own, then a family's other variant.
    pub(super) fn themes(&self) -> impl Iterator<Item = &Arc<ThemeDefinition>> {
        std::iter::once(&self.theme).chain(&self.other)
    }

    pub(super) fn ids(&self) -> Vec<ThemeId> {
        self.themes()
            .map(|theme| theme.theme_id().clone())
            .collect()
    }

    /// Whether the row stands for the theme `id`.
    pub(super) fn holds(&self, id: &ThemeId) -> bool {
        self.themes().any(|theme| theme.theme_id() == id)
    }
}

/// A labelled run of the theme list.
pub(super) struct ThemeGroup {
    pub(super) label: &'static str,
    pub(super) rows: Vec<ThemeRow>,
}

/// `themes` in list order: by family, then variant name, ignoring case, so a
/// family's variants stay together.
fn sort_themes(themes: &mut [Arc<ThemeDefinition>]) {
    themes.sort_by_cached_key(|theme| theme_order(theme));
}

/// Where `theme` sorts in the list; see `sort_themes`.
fn theme_order(theme: &ThemeDefinition) -> (String, String, String) {
    (
        theme.family().to_lowercase(),
        theme.label().to_lowercase(),
        theme.id().to_owned(),
    )
}

/// The theme a change to the dark side (light when not `dark`) moves `current` to: one
/// of `themes` in its family on that side, `remembered` when it is one of them, else the
/// first in list order. None when `current` is on that side already or its family has
/// nothing there, so it stays.
pub(super) fn family_variant<'a>(
    current: &ThemeDefinition,
    dark: bool,
    themes: impl IntoIterator<Item = &'a Arc<ThemeDefinition>>,
    remembered: Option<&ThemeId>,
) -> Option<&'a Arc<ThemeDefinition>> {
    if current.is_dark() == dark {
        return None;
    }
    let mut first: Option<&Arc<ThemeDefinition>> = None;
    for theme in themes {
        if theme.family() != current.family() || theme.is_dark() != dark {
            continue;
        }
        if Some(theme.theme_id()) == remembered {
            return Some(theme);
        }
        if first.is_none_or(|first| theme_order(theme) < theme_order(first)) {
            first = Some(theme);
        }
    }
    first
}

/// `themes` (in list order, see `sort_themes`) as the list's rows for the dark side
/// (light when false) `side`. A family with themes on both sides is ◐: with one on
/// each it is one row, named for the family and drawn as the variant on `side`; with
/// more, each of its variants is a row of its own. A theme whose family has one side
/// only is its own row. Without a side (terminal colors, removal) every theme is its
/// own row.
fn theme_rows(themes: &[Arc<ThemeDefinition>], side: Option<bool>) -> Vec<ThemeRow> {
    let Some(dark) = side else {
        return themes
            .iter()
            .map(|theme| ThemeRow::single(theme, false))
            .collect();
    };
    let mut rows = Vec::with_capacity(themes.len());
    for family in themes.chunk_by(|a, b| a.family() == b.family()) {
        let darks = family.iter().filter(|theme| theme.is_dark()).count();
        let lights = family.len() - darks;
        if darks == 0 || lights == 0 {
            rows.extend(family.iter().map(|theme| ThemeRow::single(theme, false)));
        } else if darks == 1 && lights == 1 {
            let (shown, other) = if family[0].is_dark() == dark {
                (&family[0], &family[1])
            } else {
                (&family[1], &family[0])
            };
            rows.push(ThemeRow {
                theme: Arc::clone(shown),
                other: Some(Arc::clone(other)),
                paired: true,
            });
        } else {
            // Several variants on a side: each its own row, both sides, so none hides.
            rows.extend(family.iter().map(|theme| ThemeRow::single(theme, true)));
        }
    }
    rows
}

/// `rows` as the list's groups: Yours (the row of the `current` theme first, then the
/// rows with a theme in `favorites`), then the side shown (`side`, dark when true) and
/// the other side, so dark and light never mix; dark first without a side. Within a
/// group, rows with both sides (◐) come first, each part by name. Empty groups are
/// left out.
fn group_themes(
    rows: impl IntoIterator<Item = ThemeRow>,
    current: Option<&ThemeId>,
    favorites: &[ThemeId],
    side: Option<bool>,
) -> Vec<ThemeGroup> {
    let mut current_row = None;
    let mut starred = Vec::new();
    let mut dark = Vec::new();
    let mut light = Vec::new();
    for row in rows {
        if current_row.is_none() && current.is_some_and(|id| row.holds(id)) {
            current_row = Some(row);
        } else if row
            .themes()
            .any(|theme| favorites.contains(theme.theme_id()))
        {
            starred.push(row);
        } else if row.theme.is_dark() {
            dark.push(row);
        } else {
            light.push(row);
        }
    }
    let by_name = |row: &ThemeRow| (row.label().to_lowercase(), row.theme.id().to_owned());
    starred.sort_by_cached_key(by_name);
    for rows in [&mut dark, &mut light] {
        rows.sort_by_cached_key(|row| (!row.paired, by_name(row)));
    }
    let yours = current_row.into_iter().chain(starred).collect();
    let (first, second) = if side.unwrap_or(true) {
        (("Dark", dark), ("Light", light))
    } else {
        (("Light", light), ("Dark", dark))
    };
    [("Yours", yours), first, second]
        .into_iter()
        .filter(|(_, rows): &(_, Vec<ThemeRow>)| !rows.is_empty())
        .map(|(label, rows)| ThemeGroup { label, rows })
        .collect()
}

/// Where a step from `index` lands in a list of `count` rows: the next one
/// (`forward`) or the previous, across groups, stopping at the ends. With nothing
/// selected, forward picks the first row and back the last.
fn list_step(count: usize, index: Option<usize>, forward: bool) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match index.filter(|index| *index <= last) {
        None if forward => 0,
        None => last,
        Some(index) if forward => (index + 1).min(last),
        Some(index) => index.saturating_sub(1),
    })
}

/// Whether `row` passes the list's `filter` (Favorites: one of its themes is in
/// `favorites`) and one of its themes every word of the lowercased `query`.
fn row_matches(row: &ThemeRow, filter: ThemeFilter, favorites: &[ThemeId], query: &str) -> bool {
    let favorite = row
        .themes()
        .any(|theme| favorites.contains(theme.theme_id()));
    row.themes()
        .any(|theme| theme_matches(theme, filter, favorite, query))
}

/// Whether `theme` passes the list's `filter` (`favorite` says whether it is starred)
/// and every word of the lowercased `query`, which may be in its id, name, family or
/// description, ignoring ASCII case.
pub(super) fn theme_matches(
    theme: &ThemeDefinition,
    filter: ThemeFilter,
    favorite: bool,
    query: &str,
) -> bool {
    let passes = match filter {
        ThemeFilter::All => true,
        ThemeFilter::Favorites => favorite,
    };
    passes
        && query.split_whitespace().all(|word| {
            [
                theme.id(),
                theme.label(),
                theme.family(),
                theme.description(),
            ]
            .into_iter()
            .any(|text| {
                text.as_bytes()
                    .windows(word.len())
                    .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
            })
        })
}

/// A theme's mark and a few of its terminal colors, as its list row starts: the iris in
/// its accent, then five dots, or three when `compact`.
pub(super) fn theme_swatch(theme: &ThemeDefinition, compact: bool) -> [AnyElement; 2] {
    let accent = color(theme.colors().accent);
    let dots = if compact { 3 } else { 5 };
    [
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| crate::gui::brand::paint(bounds, accent, window),
        )
        .flex_none()
        .size(ui_rems(ICON_MARK))
        .into_any_element(),
        div()
            .flex_none()
            .flex()
            .gap(ui_rems(3.0))
            .children(
                theme.terminal().ansi[1..=dots]
                    .iter()
                    .map(|&tint| div().size(ui_rems(DOT)).rounded_full().bg(color(tint))),
            )
            .into_any_element(),
    ]
}

/// ◐, at the right of a theme row whose family has a light and a dark side: a circle
/// with its left half filled, in `theme`'s muted text color.
pub(super) fn half_mark(theme: &ThemeDefinition) -> AnyElement {
    let tint = color(theme.colors().muted);
    div()
        .flex_none()
        .size(ui_rems(ICON_MARK))
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let radius = bounds.size.width.min(bounds.size.height) / 2.0;
                    let center = bounds.center();
                    window.paint_quad(
                        gpui::outline(bounds, tint, gpui::BorderStyle::Solid)
                            .corner_radii(radius)
                            .border_widths(px(1.0)),
                    );
                    let mut half = PathBuilder::fill();
                    half.move_to(point(center.x, center.y - radius));
                    half.arc_to(
                        point(radius, radius),
                        px(0.0),
                        false,
                        false,
                        point(center.x, center.y + radius),
                    );
                    half.close();
                    if let Ok(path) = half.build() {
                        window.paint_path(path, tint);
                    }
                },
            )
            .size(ui_rems(ICON_GLYPH)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePreset;

    #[test]
    fn the_theme_list_keeps_the_wheel_until_an_end() {
        let max = px(400.0);
        // Scrolled within the list: the page stays.
        assert!(list_keeps_wheel(px(-40.0), max));
        assert!(list_keeps_wheel(px(-400.0), max));
        // Past the top or the bottom: the page scrolls.
        assert!(!list_keeps_wheel(px(40.0), max));
        assert!(!list_keeps_wheel(px(-440.0), max));
        // A list with nothing to scroll never keeps it.
        assert!(!list_keeps_wheel(px(-40.0), px(0.0)));
    }

    #[test]
    fn theme_list_filters_and_searches() {
        let themes: Vec<_> = ThemePreset::ALL
            .iter()
            .map(|preset| preset.definition())
            .collect();
        let dark = themes.iter().find(|theme| theme.is_dark()).unwrap();
        let light = themes.iter().find(|theme| !theme.is_dark()).unwrap();
        assert!(theme_matches(dark, ThemeFilter::All, false, ""));
        assert!(theme_matches(light, ThemeFilter::All, false, ""));
        assert!(!theme_matches(light, ThemeFilter::Favorites, false, ""));
        assert!(theme_matches(light, ThemeFilter::Favorites, true, ""));
        // Words match the name or family in any case, and all must match.
        let name = dark.label().to_lowercase();
        let first = name.split_whitespace().next().unwrap();
        assert!(theme_matches(dark, ThemeFilter::All, false, first));
        assert!(theme_matches(
            dark,
            ThemeFilter::All,
            false,
            &dark.family().to_uppercase()
        ));
        assert!(!theme_matches(
            dark,
            ThemeFilter::All,
            false,
            &format!("{first} zzzqqq")
        ));
        // A family's row matches through either variant, and is a favorite when either is.
        let rows = theme_rows(&sorted(), Some(true));
        let github = rows.iter().find(|row| row.label() == "GitHub").unwrap();
        assert!(row_matches(github, ThemeFilter::All, &[], "light"));
        let starred = [ThemeId::parse("github-light").unwrap()];
        assert!(row_matches(
            github,
            ThemeFilter::Favorites,
            &starred,
            "dark"
        ));
        assert!(!row_matches(github, ThemeFilter::Favorites, &[], ""));
    }

    /// Every bundled theme, in list order.
    fn sorted() -> Vec<Arc<ThemeDefinition>> {
        let mut themes: Vec<_> = ThemePreset::ALL
            .into_iter()
            .map(ThemePreset::definition)
            .collect();
        sort_themes(&mut themes);
        themes
    }

    /// A theme of its own family `family`, on the dark side when `dark`.
    fn lone(id: &str, family: &str, dark: bool) -> Arc<ThemeDefinition> {
        let base = ThemePreset::ALL[0].definition();
        Arc::new(ThemeDefinition {
            id: ThemeId::parse(id).unwrap(),
            application: base.application,
            terminal: base.terminal,
            metadata: crate::theme::ThemeMetadata {
                name: family.to_owned().into(),
                family: family.to_owned().into(),
                dark,
                ..base.metadata.clone()
            },
            imported: true,
        })
    }

    #[test]
    fn a_pair_is_one_row_and_bigger_families_list_the_shown_side() {
        let mut themes = sorted();
        themes.push(lone("paper", "Paper", false));
        sort_themes(&mut themes);
        let labels = |rows: &[ThemeRow]| -> Vec<String> {
            rows.iter().map(|row| row.label().to_owned()).collect()
        };
        let row = |rows: &[ThemeRow], label: &str| {
            rows.iter()
                .find(|row| row.label() == label)
                .cloned()
                .unwrap()
        };
        let dark = theme_rows(&themes, Some(true));
        let light = theme_rows(&themes, Some(false));
        // A family with one variant on each side: one row, named for the family, drawn
        // and picked as the variant on the side shown, and paired (◐).
        for (rows, id) in [(&dark, "github-dark"), (&light, "github-light")] {
            let github = row(rows, "GitHub");
            assert_eq!(github.theme.id(), id);
            assert!(github.paired);
            assert!(github.holds(&ThemeId::parse("github-dark").unwrap()));
            assert!(github.holds(&ThemeId::parse("github-light").unwrap()));
            assert!(
                !labels(rows)
                    .iter()
                    .any(|label| label.starts_with("GitHub "))
            );
        }
        // More variants on a side: every variant, either side, is a row of its own, paired.
        for rows in [&dark, &light] {
            for label in ["Catppuccin Mocha", "Catppuccin Frappé", "Catppuccin Latte"] {
                assert!(row(rows, label).paired);
            }
        }
        // A family with one side only: each theme its own row, on either side, no ◐.
        for rows in [&dark, &light] {
            assert!(!row(rows, "Dracula").paired);
            assert!(!row(rows, "Paper").paired);
            assert!(labels(rows).contains(&"One Dark Pro Darker".to_owned()));
        }
        // Several dark variants and one light: all four darks and the light one on either
        // side, paired.
        assert!(row(&dark, "Dark Glass").paired);
        assert!(row(&light, "Compi Neutral").paired);
        let compi = |rows: &[ThemeRow]| -> usize {
            rows.iter()
                .filter(|row| row.theme.family() == "Compi")
                .count()
        };
        assert_eq!(compi(&light), 5);
        assert_eq!(compi(&dark), 5);
        // Without a side, every theme is a row.
        let every = theme_rows(&themes, None);
        assert_eq!(every.len(), themes.len());
        assert!(every.iter().all(|row| row.other.is_none() && !row.paired));
    }

    #[test]
    fn the_list_groups_yours_then_the_shown_side_then_the_other() {
        let themes = sorted();
        let current = ThemeId::parse("github-light").unwrap();
        let favorite = ThemeId::parse("catppuccin-mocha").unwrap();
        let rows = theme_rows(&themes, Some(true));
        let count = rows.len();
        let groups = group_themes(
            rows,
            Some(&current),
            std::slice::from_ref(&favorite),
            Some(true),
        );
        let labels: Vec<_> = groups.iter().map(|group| group.label).collect();
        assert_eq!(labels, ["Yours", "Dark", "Light"]);
        // The current theme's row first (the family's, shown dark), then favorites.
        let yours: Vec<_> = groups[0].rows.iter().map(|row| row.label()).collect();
        assert_eq!(yours, ["GitHub", "Catppuccin Mocha"]);
        // Every row shows once, each side in its own group: pairs (◐) first, then the
        // rest, each by name.
        let shown: usize = groups.iter().map(|group| group.rows.len()).sum();
        assert_eq!(shown, count);
        for (group, dark) in [(&groups[1], true), (&groups[2], false)] {
            assert!(group.rows.iter().all(|row| row.theme.is_dark() == dark));
            let keys: Vec<_> = group
                .rows
                .iter()
                .map(|row| (!row.paired, row.label().to_lowercase()))
                .collect();
            assert!(keys.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        // In Light mode the light group comes first.
        let labels: Vec<_> = group_themes(theme_rows(&themes, Some(false)), None, &[], Some(false))
            .iter()
            .map(|group| group.label)
            .collect();
        assert_eq!(labels, ["Light", "Dark"]);
        // Without a side, dark first; empty groups are left out.
        let labels: Vec<_> = group_themes(theme_rows(&themes, None), None, &[], None)
            .iter()
            .map(|group| group.label)
            .collect();
        assert_eq!(labels, ["Dark", "Light"]);
        assert!(group_themes(Vec::new(), Some(&current), &[], Some(true)).is_empty());
    }

    #[test]
    fn arrows_step_through_the_list_and_stop_at_its_ends() {
        assert_eq!(list_step(8, Some(0), true), Some(1));
        assert_eq!(list_step(8, Some(1), false), Some(0));
        assert_eq!(list_step(8, Some(0), false), Some(0));
        assert_eq!(list_step(8, Some(7), true), Some(7));
        // Nothing selected (or a stale index): forward starts at the top, back at the end.
        assert_eq!(list_step(8, None, true), Some(0));
        assert_eq!(list_step(8, None, false), Some(7));
        assert_eq!(list_step(8, Some(12), false), Some(7));
        assert_eq!(list_step(0, None, true), None);
    }

    #[test]
    fn a_change_of_mode_moves_to_the_family_variant_last_used_on_that_side() {
        let mut themes = sorted();
        themes.push(lone("paper", "Paper", false));
        let mut variants =
            std::collections::BTreeMap::<String, crate::config::ThemeVariants>::new();
        // As the window does: the theme left and the one shown are each remembered
        // for their side.
        let mut switch = |id: &str, dark: bool| -> String {
            let current = themes.iter().find(|theme| theme.id() == id).unwrap();
            let remembered = variants
                .get(current.family())
                .and_then(|variants| variants.side(dark))
                .cloned();
            let Some(next) = family_variant(current, dark, &themes, remembered.as_ref()) else {
                return id.to_owned();
            };
            for theme in [current, next] {
                let entry = variants.entry(theme.family().to_owned()).or_default();
                let side = if theme.is_dark() {
                    &mut entry.dark
                } else {
                    &mut entry.light
                };
                *side = Some(theme.theme_id().clone());
            }
            next.id().to_owned()
        };
        // Mocha → Latte → Mocha: the dark variant left comes back.
        assert_eq!(switch("catppuccin-mocha", false), "catppuccin-latte");
        assert_eq!(switch("catppuccin-latte", true), "catppuccin-mocha");
        // Frappé used last on the dark side wins over Mocha.
        assert_eq!(switch("catppuccin-frappe", false), "catppuccin-latte");
        assert_eq!(switch("catppuccin-latte", true), "catppuccin-frappe");
        // Already on that side: nothing moves.
        assert_eq!(switch("catppuccin-frappe", true), "catppuccin-frappe");
        // A dark-only theme stays dark in Light mode; a light-only one stays light.
        assert_eq!(switch("dracula", false), "dracula");
        assert_eq!(switch("paper", true), "paper");
        // Several dark variants share the one light variant.
        assert_eq!(switch("dark-glass", false), "compi-neutral-light");
        assert_eq!(switch("compi-neutral-light", true), "dark-glass");
        // With nothing remembered, the first variant on that side in list order.
        let theme = |id: &str| themes.iter().find(|theme| theme.id() == id).unwrap();
        assert_eq!(
            family_variant(theme("catppuccin-latte"), true, &themes, None).map(|theme| theme.id()),
            Some("catppuccin-frappe")
        );
        // A remembered theme outside the family or on the other side is passed over.
        let github = ThemeId::parse("github-dark").unwrap();
        assert_eq!(
            family_variant(theme("catppuccin-latte"), true, &themes, Some(&github))
                .map(|theme| theme.id()),
            Some("catppuccin-frappe")
        );
        assert_eq!(
            family_variant(theme("github-dark"), false, &themes, None).map(|theme| theme.id()),
            Some("github-light")
        );
    }
}
