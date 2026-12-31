//! The model picker: one popover, opening above the composer, for the harness's model,
//! thinking level and mode, and the chat's permissions. A strip of tabs on the left
//! picks what the model list shows: your favorites and recent picks, or one provider's
//! models; typing searches every model instead. The thinking levels sit beside the list,
//! the modes and permissions in the footer. Picking a model moves the keyboard to the
//! thinking levels; picking a level, a mode or permissions closes it. Model picks are
//! remembered per harness for its new sessions (`ChatModels`); permissions apply to this
//! chat only. Behaviour, strip and spacing follow T3 Code's picker (decided 2026-11-19).
//!
//! Settings → Projects' New threads opens the same picker, without thinking levels,
//! modes or permissions, for the model a project's new threads start on. No agent runs
//! there to list its models, so it lists what the project's agent listed last in any
//! chat (`ListedModels`), with the favorites and recent picks Compi remembers of it.
use super::*;
use crate::config::ChatModels;
use crate::gui::model_icons;
use crate::gui::workspace::motion;
use crate::gui::workspace::settings::share_config_change;
use crate::listed_models::AgentModels;
use compi_protocol::Project;
use compi_protocol::chat::{ChatChoice, ChatOption, ChatPlan, ChatProvider};
use gpui::{Div, Hsla, linear_color_stop, linear_gradient, svg};
use gpui_component::{ActiveTheme as _, Icon};
use std::cell::Cell;

const STRIP_WIDTH: f32 = 44.0;
const NAMED_STRIP_WIDTH: f32 = 148.0;
const LIST_WIDTH: f32 = 340.0;
/// The strip, list and thinking levels keep this height in the project picker.
const BODY_HEIGHT: f32 = 336.0;
/// Two lines, a slider and space for the thumb to grow between them.
const THINKING_HEIGHT: f32 = 2.0 * UI_SMALL_LINE_HEIGHT + HEIGHT_ROW + 28.0;
const TRACK_HEIGHT: f32 = 5.0;
/// A row and the gap under it.
const ROW_PITCH: f32 = HEIGHT_ROW + ROW_GAP;
const ROW_GAP: f32 = 2.0;
/// Search, one result, the provider's sign-in action and their padding.
const MIN_BODY_HEIGHT: f32 = HEIGHT_TOOLBAR + ROW_PITCH + HEIGHT_COMPACT + 32.0;
/// Rows Page Up and Page Down move by.
const PAGE_ROWS: usize = 8;
/// Between the popover and the composer under it.
const GAP: f32 = 6.0;
/// How far the list's fades reach in from an edge with more beyond it.
const FADE_HEIGHT: f32 = 16.0;
/// Frames after opening in which the search takes the keyboard back.
const CLAIM_FRAMES: u8 = 5;

/// What the model list shows while nothing is typed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PickerTab {
    /// Your favorites, then your recent picks.
    Saved,
    /// One provider's models (`None`: models naming no provider).
    Provider(Option<String>),
}

/// The part of the picker the arrow keys and Enter act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerColumn {
    Strip,
    Models,
    Thinking,
    Mode,
    /// The chat's permissions, in the footer beside the modes.
    Approval,
}

/// The open model picker: its search and tab, the column with the keyboard, and each
/// column's highlighted row.
pub(super) struct ModelPicker {
    search: Entity<InputState>,
    _events: Subscription,
    tab: PickerTab,
    column: PickerColumn,
    /// Index into the listed models.
    highlight: usize,
    /// Index into the thinking setting's choices.
    thinking: usize,
    /// Index into the mode setting's choices.
    mode: usize,
    /// Index into `CHAT_APPROVALS`.
    approval: usize,
    scroll: UniformListScrollHandle,
    /// Frames left in which the search takes the keyboard back: the popover takes it
    /// for itself a frame or two after opening.
    claim_keyboard: u8,
    /// A draft's strip shows every installed agent, not just its own.
    agents_open: bool,
    /// Focus handle for the window-level chat model overlay.
    focus: FocusHandle,
    /// When it opened: fades in for [`motion::overlay_in()`].
    opened: Instant,
    /// When it closed: it fades out for [`motion::overlay_out()`], then goes.
    closed: Option<Instant>,
    /// The thinking slider track's `(left_x, width)` in window pixels as last drawn.
    slider_bounds: Rc<Cell<Option<(f32, f32)>>>,
    /// Continuous `0.0..=1.0` position while the user is actively dragging the slider.
    slider_drag: Option<f32>,
    /// Whether the pointer is currently over the thinking slider track.
    slider_hovered: bool,
    /// Smooth `0.0..=1.0` circle-thumb expansion state and last frame timestamp.
    slider_scale: Rc<Cell<(f32, Instant)>>,
}

impl ModelPicker {
    /// Whether it has faded out by `now` since it closed (`snap`: at once).
    fn gone(&self, now: Instant, snap: bool) -> bool {
        self.closed.is_some_and(|closed| {
            snap || now.saturating_duration_since(closed) >= motion::overlay_out()
        })
    }
}

/// What a model picker picks for: chat `id`'s harness, or the new threads of the project
/// Settings → Projects shows (one at a time, `ChatUi::project_picker`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum PickerOwner {
    Chat(String),
    Project,
}

/// Settings → Projects' model picker for a project's new threads.
pub(super) struct ProjectPicker {
    project: Project,
    /// The agent the project's new threads start with, whose models it lists.
    harness: ChatHarness,
    /// The models offered; `current` is the project's model, empty for the agent's own.
    option: ChatOption,
    plans: Vec<ChatPlan>,
    /// No chat of the agent listed its models yet.
    unlisted: bool,
    picker: ModelPicker,
}

/// A model `value` no listing named, as the picker shows it: named by its ID.
fn unlisted_choice(value: &str) -> ChatChoice {
    ChatChoice {
        value: value.to_owned(),
        name: value.rsplit('/').next().unwrap_or(value).to_owned(),
        description: None,
        group: None,
    }
}

/// The models a project's picker offers: what its agent listed last (`listed`), then
/// the models Compi remembers of it that the listing lacks (favorites, recent picks,
/// what it starts on) and the project's `current` one.
fn project_choices(
    listed: Option<&AgentModels>,
    remembered: &ChatModels,
    current: Option<&str>,
) -> Vec<ChatChoice> {
    let mut choices = listed.map_or_else(Vec::new, |listed| listed.choices.clone());
    let saved = remembered
        .favorites
        .iter()
        .chain(&remembered.recents)
        .chain(&remembered.picks.model)
        .map(String::as_str)
        .chain(current);
    for value in saved {
        if !choices.iter().any(|choice| choice.value == value) {
            choices.push(unlisted_choice(value));
        }
    }
    choices
}

/// The composer card's window rect as last drawn, for anchoring the model picker to it.
#[derive(Default)]
pub(super) struct PickerAnchor {
    pub(super) card_bounds: Cell<Option<Bounds<Pixels>>>,
}

/// Which side of the composer card the anchored picker rises on (mirrors Tern's `Toward`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerSide {
    Above,
    Below,
    Over,
}

/// Composer-anchored, window-adaptive layout for the chat model picker (Tern's `Rise::beside`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct PickerGeometry {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    footer_height: f32,
    side: PickerSide,
    compact_strip: bool,
}

/// Places the model picker attached to the chat composer card while adapting its width,
/// height, and side (above / below / over) to the window viewport so it never overlaps
/// the tab bar, never clips off-screen, and stays legible in narrow splits.
fn place_picker_beside_composer(
    viewport_w: f32,
    viewport_h: f32,
    scale: f32,
    card: Option<(f32, f32, f32, f32)>,
    has_models: bool,
    has_thinking: bool,
    footer_groups: usize,
) -> PickerGeometry {
    const RISE_GAP: f32 = 8.0;
    const RISE_MIN_W: f32 = 500.0;
    const RISE_MAX_W: f32 = 640.0;
    const RISE_MAX_H: f32 = 380.0;

    let scale = scale.max(0.5);
    let max_w = (viewport_w - 2.0 * RISE_GAP).max(0.0);
    let top_safe = CHROME_HEIGHT + RISE_GAP;
    let bottom_safe = (viewport_h - RISE_GAP).max(top_safe);

    let (card_x, card_y, card_w, card_h) = card.unwrap_or((
        (viewport_w - RISE_MIN_W * scale).max(RISE_GAP) * 0.5,
        (bottom_safe - 96.0 * scale).max(top_safe),
        RISE_MIN_W * scale,
        96.0 * scale,
    ));
    let card_bottom = card_y + card_h;

    let width = if has_models {
        card_w
            .clamp(RISE_MIN_W * scale, RISE_MAX_W * scale)
            .min(max_w)
    } else {
        card_w.clamp(340.0 * scale, 420.0 * scale).min(max_w)
    };
    let left = card_x.min(viewport_w - RISE_GAP - width).max(RISE_GAP);
    let compact_strip = width < 460.0 * scale;
    // On narrow windows the groups stack and replace the shortcut hint.
    let footer_height = match (compact_strip, footer_groups) {
        (true, 0) => 0.0,
        (true, 2) => 2.0 * HEIGHT_SEGMENTED + 8.0 + 16.0,
        (false, 0) => UI_SMALL_LINE_HEIGHT + 16.0,
        _ => HEIGHT_SEGMENTED + 16.0,
    };
    let slider_height = if has_thinking { THINKING_HEIGHT } else { 0.0 };
    let chrome_h = (slider_height + footer_height) * scale + 2.0;
    let want_h = if has_models {
        RISE_MAX_H * scale
    } else {
        chrome_h
    }
    .min(bottom_safe - top_safe);
    let min_side_h = (chrome_h + MIN_BODY_HEIGHT * scale).min(want_h);

    let room_above = (card_y - RISE_GAP - top_safe).max(0.0);
    let room_below = (bottom_safe - (card_bottom + RISE_GAP)).max(0.0);
    let room_over = (card_bottom - RISE_GAP - top_safe).max(min_side_h);

    let (side, room) = if room_above < want_h && room_below > room_above {
        (PickerSide::Below, room_below)
    } else {
        (PickerSide::Above, room_above)
    };
    let (side, room) = if room < min_side_h && room_over > room {
        (PickerSide::Over, room_over)
    } else {
        (side, room)
    };

    let height = want_h.min(room);
    let top = match side {
        PickerSide::Above => card_y - RISE_GAP - height,
        PickerSide::Below => card_bottom + RISE_GAP,
        PickerSide::Over => card_bottom - RISE_GAP - height,
    }
    .min(bottom_safe - height)
    .max(top_safe);

    PickerGeometry {
        left,
        top,
        width,
        height,
        footer_height,
        side,
        compact_strip,
    }
}

/// Maps a continuous `0.0..=1.0` slider ratio to the nearest detent index in `0..count`.
fn slider_step_for_ratio(ratio: f32, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    ((ratio.clamp(0.0, 1.0) * (count - 1) as f32).round() as usize).min(count - 1)
}

/// A row of the model list.
#[derive(Debug, PartialEq)]
enum PickerRow {
    /// A label over the models after it: Favorites, Recent, or the provider with its
    /// plan's usage or that it is paid per use.
    Label {
        title: String,
        detail: Option<String>,
    },
    /// A model, by index into `option.choices`, with what tells it apart: its provider
    /// (in Favorites, Recent and search results) and its ID (when another listed model
    /// has the same name).
    Choice {
        index: usize,
        provider: bool,
        id: bool,
    },
}

/// The rows of the model list, and the row of each model in the order arrow keys step
/// through them.
#[derive(Default)]
struct PickerLayout {
    rows: Vec<PickerRow>,
    choices: Vec<usize>,
}

impl PickerLayout {
    /// The model (index into `option.choices`) listed `listed`th.
    fn choice(&self, listed: usize) -> Option<usize> {
        match self.rows.get(*self.choices.get(listed)?)? {
            PickerRow::Choice { index, .. } => Some(*index),
            PickerRow::Label { .. } => None,
        }
    }

    /// Where model `index` is listed.
    fn listed(&self, index: usize) -> Option<usize> {
        (0..self.choices.len()).find(|&listed| self.choice(listed) == Some(index))
    }

    /// The row to bring into view for the model listed `listed`th: the label over it
    /// when it is the first under one.
    fn reveal(&self, listed: usize) -> usize {
        let row = self.choices[listed];
        if row > 0 && matches!(self.rows[row - 1], PickerRow::Label { .. }) {
            row - 1
        } else {
            row
        }
    }

    fn push_label(&mut self, title: impl Into<String>, detail: Option<String>) {
        self.rows.push(PickerRow::Label {
            title: title.into(),
            detail,
        });
    }

    fn push_models(&mut self, models: &[usize], provider: bool) {
        for &index in models {
            self.choices.push(self.rows.len());
            self.rows.push(PickerRow::Choice {
                index,
                provider,
                id: false,
            });
        }
    }

    /// Marks models whose name another listed model of the same provider shares, so
    /// their IDs show; across providers, the provider tells them apart.
    fn mark_namesakes(&mut self, option: &ChatOption) {
        let name = |row: &PickerRow| match row {
            PickerRow::Choice { index, .. } => {
                let choice = &option.choices[*index];
                Some((choice.name.as_str(), choice_provider(choice)))
            }
            PickerRow::Label { .. } => None,
        };
        let names: Vec<Option<(&str, Option<&str>)>> = self.rows.iter().map(name).collect();
        for (at, row) in self.rows.iter_mut().enumerate() {
            if let PickerRow::Choice { id, .. } = row {
                *id = names
                    .iter()
                    .enumerate()
                    .any(|(other, name)| other != at && name.is_some() && *name == names[at]);
            }
        }
    }
}

/// The provider a model choice belongs to: its group, else its value before the `/`.
fn choice_provider(choice: &ChatChoice) -> Option<&str> {
    choice
        .group
        .as_deref()
        .or_else(|| choice.value.split_once('/').map(|(provider, _)| provider))
}

/// A model's ID as its provider knows it: its value after the provider's `/`, so
/// OpenRouter's `openrouter/anthropic/claude-opus-4` is `anthropic/claude-opus-4`.
fn choice_id(choice: &ChatChoice) -> &str {
    choice
        .value
        .split_once('/')
        .map_or(choice.value.as_str(), |(_, id)| id)
}

/// OMP selects a provider as well as a model; keep both visible after the picker closes.
fn current_model_label(option: &ChatOption, harness: ChatHarness) -> String {
    let name = option.current_name();
    let Some(current) = option
        .choices
        .iter()
        .find(|choice| choice.value == option.current)
    else {
        return name.to_owned();
    };
    let provider = choice_provider(current);
    if harness == ChatHarness::Omp {
        return match provider {
            Some(provider) => format!("{} · {name}", provider_name(provider)),
            None => name.to_owned(),
        };
    }
    let shared = option
        .choices
        .iter()
        .any(|choice| choice.name == current.name && choice_provider(choice) != provider);
    match provider {
        Some(provider) if shared => format!("{name} · {}", provider_name(provider)),
        _ => name.to_owned(),
    }
}

/// A provider as people know it: `openai-codex` is OpenAI Codex.
pub(super) fn provider_name(provider: &str) -> String {
    let known = match provider {
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "openai-codex" => "OpenAI Codex",
        "openrouter" => "OpenRouter",
        "amazon-bedrock" => "Amazon Bedrock",
        "google" => "Google",
        "google-vertex" => "Google Vertex",
        "github-copilot" => "GitHub Copilot",
        "xai" => "xAI",
        "deepseek" => "DeepSeek",
        "opencode" => "OpenCode",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    provider
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(letters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the strip and list call `provider`; models naming none are the agent's own
/// (`AgentEntry::own_models`), else Other.
fn provider_title(provider: Option<&str>, harness: ChatHarness) -> String {
    match provider {
        Some(provider) => provider_name(provider),
        None if harness.entry().own_models => harness.name().to_owned(),
        None => "Other".to_owned(),
    }
}

/// The providers in the strip's order: those with a subscription plan first, then
/// those paid per use; in each, the current model's provider first, then by name.
fn providers<'a>(
    option: &'a ChatOption,
    plans: &[ChatPlan],
    known: &'a [ChatProvider],
) -> Vec<Option<&'a str>> {
    let current = option
        .choices
        .iter()
        .find(|choice| choice.value == option.current)
        .and_then(choice_provider);
    let mut providers: Vec<Option<&str>> = Vec::new();
    for provider in option.choices.iter().map(choice_provider) {
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    providers.sort_by_key(|&provider| {
        (
            plan(plans, provider).is_none(),
            provider.is_none(),
            provider != current,
            provider.map(provider_name).unwrap_or_default(),
        )
    });
    // Keep providers with models first. OMP also reports providers you can connect
    // before any of their models are available.
    for entry in known {
        let provider = Some(entry.id.as_str());
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    providers
}

fn plan<'a>(plans: &'a [ChatPlan], provider: Option<&str>) -> Option<&'a ChatPlan> {
    plans
        .iter()
        .find(|plan| Some(plan.provider.as_str()) == provider)
}

/// The plan the agent reports and what is left of its tightest limit.
fn plan_detail(plans: &[ChatPlan], provider: Option<&str>) -> Option<String> {
    plan(plans, provider).map(|plan| {
        match plan.limits.iter().min_by_key(|limit| limit.left_percent) {
            Some(limit) => format!(
                "Subscription · {}: {}% left",
                limit.label, limit.left_percent
            ),
            None => "Subscription".to_owned(),
        }
    })
}

/// The models matching `query`, as indices into `option.choices`: every word of it in
/// the name, value or provider, ignoring case.
fn matching_models(option: &ChatOption, query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    option
        .choices
        .iter()
        .enumerate()
        .filter(|(_, choice)| {
            words.is_empty() || {
                let haystack = format!(
                    "{} {} {}",
                    choice.name,
                    choice.value,
                    choice_provider(choice)
                        .map(provider_name)
                        .unwrap_or_default()
                )
                .to_lowercase();
                words.iter().all(|word| haystack.contains(word))
            }
        })
        .map(|(index, _)| index)
        .collect()
}

/// Your favorites still listed, in the order you starred them, and your recent picks
/// that are not favorites, newest first; as indices into `option.choices`.
fn saved_models(option: &ChatOption, remembered: &ChatModels) -> (Vec<usize>, Vec<usize>) {
    let index = |value: &String| {
        option
            .choices
            .iter()
            .position(|choice| choice.value == *value)
    };
    let favorites: Vec<usize> = remembered.favorites.iter().filter_map(index).collect();
    let recent: Vec<usize> = remembered
        .recents
        .iter()
        .filter_map(index)
        .filter(|index| !favorites.contains(index))
        .collect();
    (favorites, recent)
}

/// The model list: with `query`, every matching model in the strip's provider order;
/// else tab `tab`'s, under its labels.
fn picker_layout(
    option: &ChatOption,
    query: &str,
    plans: &[ChatPlan],
    remembered: &ChatModels,
    tab: &PickerTab,
    harness: ChatHarness,
) -> PickerLayout {
    let mut layout = PickerLayout::default();
    if !query.trim().is_empty() {
        let matches = matching_models(option, query);
        for provider in providers(option, plans, &[]) {
            let models: Vec<usize> = matches
                .iter()
                .copied()
                .filter(|&index| choice_provider(&option.choices[index]) == provider)
                .collect();
            layout.push_models(&models, true);
        }
    } else {
        match tab {
            PickerTab::Saved => {
                let (favorites, recent) = saved_models(option, remembered);
                if !favorites.is_empty() {
                    layout.push_label("Favorites", None);
                    layout.push_models(&favorites, true);
                }
                if !recent.is_empty() {
                    layout.push_label("Recent", None);
                    layout.push_models(&recent, true);
                }
            }
            PickerTab::Provider(provider) => {
                let provider = provider.as_deref();
                layout.push_label(
                    provider_title(provider, harness),
                    plan_detail(plans, provider),
                );
                let models: Vec<usize> = (0..option.choices.len())
                    .filter(|&index| choice_provider(&option.choices[index]) == provider)
                    .collect();
                layout.push_models(&models, false);
            }
        }
    }
    layout.mark_namesakes(option);
    layout
}

/// The tab the picker opens on: your favorites and recent picks when there are any,
/// else the current model's provider.
fn opening_tab(option: &ChatOption, remembered: &ChatModels) -> PickerTab {
    let (favorites, recent) = saved_models(option, remembered);
    if !favorites.is_empty() || !recent.is_empty() {
        return PickerTab::Saved;
    }
    let current = option
        .choices
        .iter()
        .find(|choice| choice.value == option.current);
    PickerTab::Provider(current.and_then(choice_provider).map(str::to_owned))
}

/// The strip's tabs, in order.
fn strip_tabs(option: &ChatOption, plans: &[ChatPlan], known: &[ChatProvider]) -> Vec<PickerTab> {
    std::iter::once(PickerTab::Saved)
        .chain(
            providers(option, plans, known)
                .into_iter()
                .map(|provider| PickerTab::Provider(provider.map(str::to_owned))),
        )
        .collect()
}

/// The mark drawn for model `choice`: its family's, else its provider's, else for a
/// harness's own model the harness's family's.
fn model_mark(choice: &ChatChoice, harness: ChatHarness) -> Option<&'static str> {
    model_icons::for_model(&choice.value, &choice.name).or_else(|| match choice_provider(choice) {
        Some(provider) => model_icons::for_provider(provider),
        None if harness.entry().own_models => model_icons::for_harness(harness),
        None => None,
    })
}

fn mark(path: Option<&'static str>, size: f32, tint: Hsla) -> AnyElement {
    match path {
        Some(path) => svg()
            .flex_none()
            .path(path)
            .size(ui_rems(size))
            .text_color(tint)
            .into_any_element(),
        None => div().flex_none().size(ui_rems(size)).into_any_element(),
    }
}

/// A provider as it appears in the picker, the provider list and its sign-in card.
/// Agents may supply custom providers; give those a monogram instead of a blank slot.
pub(super) fn provider_icon(
    provider: Option<&str>,
    name: &str,
    colors: &ThemeColors,
) -> AnyElement {
    let tint = color(modal_text_color(colors.muted, colors));
    if let Some(path) = provider.and_then(model_icons::for_provider) {
        return mark(Some(path), ICON_MARK, tint);
    }
    div()
        .flex_none()
        .size(ui_rems(ICON_MARK))
        .flex()
        .items_center()
        .justify_center()
        .rounded(ui_rems(RADIUS_CONTROL))
        .border_1()
        .border_color(color(colors.border))
        .text_color(tint)
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .font_weight(FontWeight::MEDIUM)
        .child(String::from(name.chars().next().unwrap_or('?')))
        .into_any_element()
}

impl ChatModel {
    /// The harness's settings the picker shows: model, thinking level and mode.
    fn picker_options(&self) -> [Option<&ChatOption>; 3] {
        let option = |category| self.state.as_ref().and_then(|state| state.option(category));
        [option("model"), option("thought_level"), option("mode")]
    }

    /// Why this chat's permissions cannot change now: they restart its harness, and a
    /// started thread's restart would end the running reply or drop its queued prompts.
    /// A draft's can always change.
    fn approval_refusal(&self, chat: &ChatContent) -> Option<String> {
        if self.draft(chat) {
            return None;
        }
        let state = self.state.as_ref()?;
        let harness = chat.harness.name();
        if state.working() {
            Some(format!(
                "Changing permissions restarts {harness}: wait for the reply, or stop it"
            ))
        } else if !state.queued.is_empty() {
            Some(format!(
                "Changing permissions restarts {harness}, which drops the queued messages"
            ))
        } else {
            None
        }
    }
}

/// The icon and name of a permissions choice Compi makes, for a chat with `harness`.
fn approval_face(approval: ChatApproval, harness: ChatHarness) -> (IconName, &'static str) {
    match approval {
        ChatApproval::Harness => harness_setting_face(harness),
        ChatApproval::AlwaysAsk => (IconName::ShieldCheck, "Ask before anything"),
        ChatApproval::Write => (IconName::ShieldHalf, "Edits allowed"),
        ChatApproval::Yolo => (IconName::ShieldOff, "Full access"),
    }
}

/// The icon and name of the agent's own approval setting.
fn harness_setting_face(harness: ChatHarness) -> (IconName, &'static str) {
    (IconName::Shield, harness.entry().own_setting)
}

/// The icon and name of an approval mode `harness` runs with, by its own name for it: the
/// Compi level it is, under the mode's own name when it has one.
fn approval_mode_face(harness: ChatHarness, mode: &str) -> (IconName, &'static str) {
    match harness.approval_level(mode) {
        Some((level, name)) => {
            let (icon, label) = approval_face(level, harness);
            (icon, name.unwrap_or(label))
        }
        None => harness_setting_face(harness),
    }
}

/// How permissions `approval` show in a chat with `harness`: for the harness's own
/// setting, the mode it runs with (`running`, as the daemon reports it) when known.
fn approval_shown(
    approval: ChatApproval,
    harness: ChatHarness,
    running: Option<&str>,
) -> (IconName, &'static str) {
    match (approval, running) {
        (ChatApproval::Harness, Some(mode)) => approval_mode_face(harness, mode),
        (chosen, _) => approval_face(chosen, harness),
    }
}

/// Whether the composer row shows the shield: a chat's own permissions (`chosen`) that
/// differ from `default` (Settings → Agents → Approvals).
fn approval_differs(chosen: Option<ChatApproval>, default: ChatApproval) -> bool {
    chosen.is_some_and(|chosen| chosen != default)
}

/// The index of `option`'s current choice.
fn current_index(option: Option<&ChatOption>) -> usize {
    option
        .and_then(|option| {
            option
                .choices
                .iter()
                .position(|choice| choice.value == option.current)
        })
        .unwrap_or(0)
}

/// A column's heading line, with the rule under it level across the popover.
fn column_header(child: impl IntoElement, border: Hsla) -> Div {
    div().flex_none().px_3().pt_2().child(
        div()
            .h(ui_rems(HEIGHT_TOOLBAR))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .child(child),
    )
}

impl CompiApp {
    /// What Compi remembers of `harness`'s models.
    fn remembered_models(&self, harness: ChatHarness) -> ChatModels {
        self.config
            .chat_models
            .get(&harness)
            .cloned()
            .unwrap_or_default()
    }

    /// Changes what Compi remembers of `harness`'s models, and what its new sessions
    /// start on.
    pub(super) fn remember_models(
        &mut self,
        harness: ChatHarness,
        change: impl FnOnce(&mut ChatModels),
        cx: &mut Context<Self>,
    ) {
        let mut models = self.remembered_models(harness);
        change(&mut models);
        if let Err(error) = self.config.save_chat_models(harness, models) {
            self.global_error = Some(error);
            return;
        }
        let saved = self.config.chat_models.get(&harness).cloned();
        share_config_change(cx, move |config| match &saved {
            Some(models) => {
                config.chat_models.insert(harness, models.clone());
            }
            None => {
                config.chat_models.remove(&harness);
            }
        });
    }

    /// `owner`'s open picker.
    fn owner_picker(&self, owner: &PickerOwner) -> Option<&ModelPicker> {
        match owner {
            PickerOwner::Chat(chat) => self.chat.chats.get(chat)?.picker.as_ref(),
            PickerOwner::Project => self
                .chat
                .project_picker
                .as_ref()
                .map(|project| &project.picker),
        }
    }

    fn owner_picker_mut(&mut self, owner: &PickerOwner) -> Option<&mut ModelPicker> {
        match owner {
            PickerOwner::Chat(chat) => self.chat.chats.get_mut(chat)?.picker.as_mut(),
            PickerOwner::Project => self
                .chat
                .project_picker
                .as_mut()
                .map(|project| &mut project.picker),
        }
    }

    /// What `owner`'s picker lists: the harness, its model setting and its plans.
    fn owner_models(&self, owner: &PickerOwner) -> Option<(ChatHarness, &ChatOption, &[ChatPlan])> {
        match owner {
            PickerOwner::Chat(chat) => {
                let state = self.chat.chats.get(chat)?.state.as_ref()?;
                Some((state.harness, state.option("model")?, &state.plans))
            }
            PickerOwner::Project => {
                let project = self.chat.project_picker.as_ref()?;
                Some((project.harness, &project.option, &project.plans))
            }
        }
    }

    fn picker_providers(&self, owner: &PickerOwner) -> &[ChatProvider] {
        let PickerOwner::Chat(chat) = owner else {
            return &[];
        };
        self.chat
            .chats
            .get(chat)
            .and_then(|model| model.state.as_ref())
            .filter(|state| state.harness == ChatHarness::Omp)
            .and_then(|state| state.providers.as_deref())
            .unwrap_or_default()
    }

    /// The settings `owner`'s picker shows: model, thinking level and mode; a project's
    /// has only the model.
    fn owner_options(&self, owner: &PickerOwner) -> [Option<&ChatOption>; 3] {
        match owner {
            PickerOwner::Chat(chat) => self
                .chat
                .chats
                .get(chat)
                .map_or([None; 3], ChatModel::picker_options),
            PickerOwner::Project => [
                self.chat
                    .project_picker
                    .as_ref()
                    .map(|project| &project.option),
                None,
                None,
            ],
        }
    }

    /// The composer row's model button: the model's mark and name, then a brain and the
    /// thinking level, opening the picker above the composer; the mode when it is not
    /// the first (Plan, say); and a shield when the chat's permissions are not the
    /// normal ones.
    pub(super) fn render_chat_models(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let [models, thinking, mode] = model.picker_options();
        let picker = models.is_some() || thinking.is_some() || mode.is_some();
        let shield = self.render_chat_approval_chip(chat, model, picker, cx);
        if !picker {
            return shield.into_iter().collect();
        }
        let colors = *self.colors();
        let open = model.menu == Some(ChatMenu::Models);
        let label = match (models, thinking) {
            (Some(models), _) => current_model_label(models, chat.harness),
            (None, Some(thinking)) => thinking.current_name().to_owned(),
            (None, None) => String::new(),
        };
        let mut button = text_button("chat-models", label)
            .ghost()
            .shrink()
            .tooltip(format!("Model and thinking ({})", picker_key_label()))
            .menu_open(open);
        let current_model = models.and_then(|option| {
            option
                .choices
                .iter()
                .find(|choice| choice.value == option.current)
        });
        if let Some(path) = current_model.and_then(|choice| model_mark(choice, chat.harness)) {
            button = button.icon(Icon::empty().path(path));
        } else if models.is_none() && thinking.is_some() {
            button = button.icon(IconName::Brain);
        }
        // The picker opens from the card's top edge (`render_chat_model_popover`). A
        // press while it is open only closes it, as pressing anywhere outside it does.
        let id = chat.id.clone();
        let trigger = div().flex().min_w_0().child(button).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if !open {
                    this.open_model_picker(&id, PickerColumn::Models, window, cx);
                    cx.notify();
                }
            }),
        );
        let mut shown = vec![trigger.into_any_element()];
        if let (Some(_), Some(thinking)) = (models, thinking)
            && thinking.choices.len() >= 2
        {
            let fraction = effort_fraction(&thinking.current, thinking);
            let tier = thinking_heat_tier(fraction);
            let tint = effort_tint(fraction, &colors);
            let dark = colors.is_dark();
            let effort_name = thinking.current_name().to_owned();
            let cycle_id = chat.id.clone();
            let chip = div()
                .id("chat-effort-chip")
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.cycle_chat_thinking(&cycle_id, window, cx);
                        cx.notify();
                    }),
                )
                .tooltip_show_delay(controls::tooltip_delay())
                .tooltip(controls::tooltip(
                    format!("Thinking: {}", thinking.current_name()),
                    Some("Click or Alt+T to cycle effort".into()),
                    None,
                ))
                .child(controls::hover_fade(
                    "chat-effort-cycle",
                    move |fade, _, _| {
                        let fill = fade.mix(controls::CLEAR, colors.surface_hover, colors.pressed);
                        div()
                            .id("chat-effort-fade")
                            .h(ui_rems(HEIGHT_COMPACT))
                            .px_2()
                            .rounded(ui_rems(RADIUS_CONTROL))
                            .bg(color(fill))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(color(fade.mix(
                                colors.muted,
                                colors.foreground,
                                colors.foreground,
                            )))
                            .child(controls::effort_ring_tier(
                                fraction, tint, 12.0, tier, 0.85, dark,
                            ))
                            .child(div().min_w_0().truncate().child(effort_name))
                    },
                ));
            shown.push(chip.into_any_element());
        }
        if let Some(mode) = mode.filter(|mode| {
            mode.choices
                .first()
                .is_some_and(|first| first.value != mode.current)
        }) {
            let id = chat.id.clone();
            shown.push(
                text_button("chat-mode", mode.current_name().to_owned())
                    .ghost()
                    .shrink()
                    .tooltip(mode.name.clone())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_model_picker(&id, PickerColumn::Mode, window, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        shown.extend(shield);
        shown
    }

    /// Window-adaptive floating model picker overlay: sizes and positions itself from the
    /// window viewport rather than being cramped into or overflowing out of a chat pane.
    pub(in crate::gui::workspace) fn render_chat_model_overlay(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let chat_id = self
            .chat
            .chats
            .iter()
            .find(|(_, model)| model.menu == Some(ChatMenu::Models) && model.picker.is_some())
            .or_else(|| {
                self.chat
                    .chats
                    .iter()
                    .find(|(_, model)| model.picker.is_some())
            })
            .map(|(id, _)| id.clone())?;
        let (_, chat) = self.chat_pane(&chat_id)?;
        let model = self.chat.chats.get(&chat_id)?;
        let picker = model.picker.as_ref()?;
        if model.picker_options().iter().all(Option::is_none) {
            return None;
        }
        let now = Instant::now();
        let open = model.menu == Some(ChatMenu::Models) && picker.closed.is_none();
        let progress = if motion::reduced() {
            if open { 1.0 } else { 0.0 }
        } else if let Some(closed) = picker.closed {
            let dur = motion::overlay_out().as_secs_f32().max(0.001);
            let t = (now.saturating_duration_since(closed).as_secs_f32() / dur).clamp(0.0, 1.0);
            if t < 1.0 {
                window.request_animation_frame();
            }
            1.0 - motion::ease_out_cubic(t)
        } else {
            let dur = motion::overlay_in().as_secs_f32().max(0.001);
            let t =
                (now.saturating_duration_since(picker.opened).as_secs_f32() / dur).clamp(0.0, 1.0);
            if t < 1.0 {
                window.request_animation_frame();
            }
            motion::ease_out_cubic(t)
        };
        if progress <= 0.001 {
            return None;
        }

        let (viewport_w, viewport_h) = overlay_viewport_size(window);
        let scale = self.ui_scale(crate::config::UiTextArea::Interface);
        let [models, thinking, mode] = model.picker_options();
        let card = model.picker_anchor.card_bounds.get().map(|bounds| {
            (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            )
        });
        let geom = place_picker_beside_composer(
            viewport_w,
            viewport_h,
            scale,
            card,
            models.is_some(),
            thinking.is_some_and(|option| option.choices.len() >= 2),
            usize::from(mode.is_some()) + usize::from(chat.harness.asks_approval()),
        );
        let panel = self.render_model_picker(&chat, model, picker, geom, window, cx);
        let close_id = chat_id.clone();
        let move_id = chat_id.clone();
        let up_id = chat_id.clone();
        let up_out_id = chat_id.clone();
        let key_id = chat_id.clone();
        let own = picker.focus.clone();
        let shift_y = match geom.side {
            PickerSide::Below => -6.0 * (1.0 - progress),
            PickerSide::Above | PickerSide::Over => 6.0 * (1.0 - progress),
        };

        Some(
            self.scaled(
                crate::config::UiTextArea::Interface,
                div()
                    .id("chat-model-overlay-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(viewport_w))
                    .h(px(viewport_h.max(1.0)))
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.set_chat_menu(&close_id, ChatMenu::Models, false);
                            if let Some(model) = this.chat.chats.get(&close_id) {
                                window.focus(&model.composer.focus_handle(cx), cx);
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            let dragging = this
                                .chat
                                .chats
                                .get(&move_id)
                                .and_then(|model| model.picker.as_ref())
                                .is_some_and(|picker| picker.slider_drag.is_some());
                            if !dragging {
                                return;
                            }
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.scrub_thinking_slider(
                                    &move_id,
                                    f32::from(event.position.x),
                                    window,
                                    cx,
                                );
                            } else {
                                this.finish_thinking_drag(&move_id);
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.finish_thinking_drag(&up_id) {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.finish_thinking_drag(&up_out_id) {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(geom.left))
                            .top(px(geom.top + shift_y))
                            .track_focus(&picker.focus)
                            .opacity(progress)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_key_down(cx.listener(
                                move |this, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        cx.stop_propagation();
                                        this.set_chat_menu(&key_id, ChatMenu::Models, false);
                                        if let Some(model) = this.chat.chats.get(&key_id) {
                                            window.focus(&model.composer.focus_handle(cx), cx);
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    let modifiers = &event.keystroke.modifiers;
                                    let types = event.keystroke.key_char.is_some()
                                        && !modifiers.control
                                        && !modifiers.alt
                                        && !modifiers.platform;
                                    if types
                                        && own.contains_focused(window, cx)
                                        && !own.is_focused(window)
                                    {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    let owner = PickerOwner::Chat(key_id.clone());
                                    this.model_picker_key(&owner, &event.keystroke, window, cx);
                                },
                            ))
                            .child(panel),
                    )
                    .into_any_element(),
            ),
        )
    }

    /// The composer row's shield, only while this chat's permissions differ from
    /// Settings → Agents → Approvals, as the mode shows only when it is not the first, and
    /// never for an agent that does not ask (Pi). It opens the picker on the permissions;
    /// until the harness reports its settings (`picker`) there is no picker to open.
    fn render_chat_approval_chip(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        picker: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let default = self.config.chat_approval;
        let chosen = model.chosen_approval();
        if !chat.harness.asks_approval() || !approval_differs(chosen, default) {
            return None;
        }
        let running = model
            .state
            .as_ref()
            .and_then(|state| state.approval_mode.as_deref());
        let (icon, label) = approval_shown(model.approval(default), chat.harness, running);
        let id = chat.id.clone();
        Some(
            text_button("chat-approval", label)
                .ghost()
                .shrink()
                .icon(icon)
                .tooltip("Permissions for this chat")
                .detail(format!(
                    "Settings → Agents → Approvals: {}",
                    super::super::settings::chat_approval_label(default)
                ))
                .disabled_because(
                    (!picker).then(|| format!("Waiting for {} to start", chat.harness.name())),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_model_picker(&id, PickerColumn::Approval, window, cx);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// Opens chat `chat`'s model picker with the keyboard in `column`, on the tab of
    /// your saved models (or the current model's provider) with the current model
    /// highlighted; an open one keeps its state, its search taking the keyboard again.
    pub(super) fn open_model_picker(
        &mut self,
        chat: &str,
        column: PickerColumn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, content)) = self.chat_pane(chat)
            && self.chat_draft(&content) == Some(true)
        {
            self.want_agents(&content.environment, cx);
        }
        let remembered = self
            .chat
            .chats
            .get(chat)
            .map(|model| self.remembered_models(model.harness()))
            .unwrap_or_default();
        let default = self.config.chat_approval;
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if model.menu == Some(ChatMenu::Models)
            && let Some(picker) = &model.picker
        {
            window.focus(&picker.search.focus_handle(cx), cx);
            return;
        }
        let [models, thinking, mode] = model.picker_options();
        if models.is_none() && thinking.is_none() && mode.is_none() {
            return;
        }
        let column = match column {
            PickerColumn::Models | PickerColumn::Strip if models.is_none() => {
                PickerColumn::Thinking
            }
            column => column,
        };
        let tab = models.map_or(PickerTab::Saved, |option| opening_tab(option, &remembered));
        let (thinking, mode) = (current_index(thinking), current_index(mode));
        let approval = crate::config::CHAT_APPROVALS
            .iter()
            .position(|approval| *approval == model.approval(default))
            .unwrap_or(0);
        model.menu = Some(ChatMenu::Models);
        let owner = PickerOwner::Chat(chat.to_owned());
        let (search, events) = Self::picker_search(owner.clone(), window, cx);
        model.picker = Some(ModelPicker {
            search,
            _events: events,
            tab: tab.clone(),
            column,
            highlight: 0,
            thinking,
            mode,
            approval,
            scroll: UniformListScrollHandle::new(),
            claim_keyboard: CLAIM_FRAMES,
            agents_open: false,
            focus: cx.focus_handle(),
            opened: Instant::now(),
            closed: None,
            slider_bounds: Rc::default(),
            slider_drag: None,
            slider_hovered: false,
            slider_scale: Rc::new(Cell::new((0.0, Instant::now()))),
        });
        self.show_model_tab(&owner, Some(tab), cx);
    }

    /// A picker's search, holding the keyboard: typing searches `owner`'s models, Enter
    /// picks.
    fn picker_search(
        owner: PickerOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
        let events = cx.subscribe_in(
            &search,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.show_model_tab(&owner, None, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.model_picker_enter(&owner, window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        window.focus(&search.focus_handle(cx), cx);
        (search, events)
    }

    /// Shows tab `tab` (or, with `None`, the search's results in the current one) with
    /// the current model highlighted when listed, else the first, in view.
    fn show_model_tab(&mut self, owner: &PickerOwner, tab: Option<PickerTab>, cx: &App) {
        if let Some(tab) = tab
            && let Some(picker) = self.owner_picker_mut(owner)
        {
            picker.tab = tab;
        }
        let listed = self
            .model_layout(owner, cx)
            .map(|(layout, current)| (layout.listed(current), layout));
        let Some(picker) = self.owner_picker_mut(owner) else {
            return;
        };
        picker.column = match picker.column {
            PickerColumn::Strip => PickerColumn::Strip,
            _ => PickerColumn::Models,
        };
        match listed {
            Some((Some(listed), layout)) => {
                picker.highlight = listed;
                picker
                    .scroll
                    .scroll_to_item(layout.reveal(listed), ScrollStrategy::Center);
            }
            _ => {
                picker.highlight = 0;
                picker.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
    }

    /// `owner`'s open picker's model list, and the current model's index.
    fn model_layout(&self, owner: &PickerOwner, cx: &App) -> Option<(PickerLayout, usize)> {
        let picker = self.owner_picker(owner)?;
        let (harness, option, plans) = self.owner_models(owner)?;
        let layout = picker_layout(
            option,
            &picker.search.read(cx).value(),
            plans,
            &self.remembered_models(harness),
            &picker.tab,
            harness,
        );
        Some((layout, current_index(Some(option))))
    }

    /// Drops chat `chat`'s picker once its popover closed; while it opens, gives its
    /// search the keyboard.
    pub(super) fn prepare_model_picker(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if model.menu != Some(ChatMenu::Models) {
            // A closed picker fades out over the next frames, then goes.
            if let Some(picker) = &mut model.picker {
                let now = Instant::now();
                picker.closed.get_or_insert(now);
                if picker.gone(now, motion::reduced()) {
                    model.picker = None;
                } else {
                    window.request_animation_frame();
                }
            }
            return;
        }
        if let Some(picker) = model.picker.as_mut()
            && picker.claim_keyboard > 0
        {
            picker.claim_keyboard -= 1;
            let search = picker.search.focus_handle(cx);
            if !search.is_focused(window) {
                window.focus(&search, cx);
            }
            cx.notify();
        }
    }

    /// Keys in the open picker: Up, Down, Page Up and Page Down move in the column (in
    /// the strip, between tabs); Left, Right, Tab and Shift+Tab change columns (on the
    /// modes and permissions, Left and Right pick between them); Enter picks; Ctrl+D
    /// (Cmd+D) stars the highlighted model.
    fn model_picker_key(
        &mut self,
        owner: &PickerOwner,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if key.key == "enter" {
            // With the search holding the keyboard, its own Enter (`PressEnter`) picks.
            let searching = self
                .owner_picker(owner)
                .is_some_and(|picker| picker.search.focus_handle(cx).is_focused(window));
            if !searching {
                self.model_picker_enter(owner, window, cx);
                cx.notify();
            }
            return;
        }
        let modifiers = &key.modifiers;
        // A key typed before the search took the keyboard (right after opening) goes
        // into it.
        if let Some(text) = key.key_char.as_deref()
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && let Some(picker) = self.owner_picker(owner)
        {
            let search = picker.search.clone();
            window.focus(&search.focus_handle(cx), cx);
            search.update(cx, |search, cx| search.insert(text.to_owned(), window, cx));
            self.show_model_tab(owner, None, cx);
            cx.notify();
            return;
        }
        let favorite_modifier = if cfg!(target_os = "macos") {
            modifiers.platform && !modifiers.control
        } else {
            modifiers.control && !modifiers.platform
        };
        if key.key == "d" && favorite_modifier && !modifiers.alt && !modifiers.shift {
            self.toggle_highlighted_favorite(owner, cx);
            cx.notify();
            return;
        }
        let layout = self.model_layout(owner, cx);
        let Some(picker) = self.owner_picker(owner) else {
            return;
        };
        let [models, thinking, mode] = self.owner_options(owner);
        let searching = !picker.search.read(cx).value().trim().is_empty();
        let tabs = self
            .owner_models(owner)
            .map(|(_, option, plans)| strip_tabs(option, plans, self.picker_providers(owner)))
            .unwrap_or_default();
        // A chat's permissions, when its agent can ask before it runs tools.
        let approvals = match owner {
            PickerOwner::Chat(chat) => self
                .chat
                .chats
                .get(chat)
                .and_then(|model| model.state.as_ref())
                .is_some_and(|state| state.harness.asks_approval()),
            PickerOwner::Project => false,
        };
        let columns: Vec<PickerColumn> = [
            (models.is_some() && !searching).then_some(PickerColumn::Strip),
            models.map(|_| PickerColumn::Models),
            thinking.map(|_| PickerColumn::Thinking),
            mode.map(|_| PickerColumn::Mode),
            approvals.then_some(PickerColumn::Approval),
        ]
        .into_iter()
        .flatten()
        .collect();
        let (thinking_count, mode_count, approval_count) = (
            thinking.map_or(0, |option| option.choices.len()),
            mode.map_or(0, |option| option.choices.len()),
            crate::config::CHAT_APPROVALS.len(),
        );
        let (column, tab) = (picker.column, picker.tab.clone());
        let at = columns
            .iter()
            .position(|&shown| shown == column)
            .unwrap_or(0);
        let step_column = |forward: bool| -> PickerColumn {
            let count = columns.len().max(1);
            let next = if forward {
                (at + 1) % count
            } else {
                (at + count - 1) % count
            };
            columns.get(next).copied().unwrap_or(PickerColumn::Models)
        };
        let step = |at: usize, count: usize, by: isize| -> usize {
            if count == 0 {
                return 0;
            }
            (at as isize + by).clamp(0, count as isize - 1) as usize
        };
        let move_by = match key.key.as_str() {
            "down" => Some(1),
            "up" => Some(-1),
            "pagedown" => Some(PAGE_ROWS as isize),
            "pageup" => Some(-(PAGE_ROWS as isize)),
            _ => None,
        };
        if let (PickerColumn::Strip, Some(by)) = (column, move_by) {
            let at = tabs.iter().position(|shown| *shown == tab).unwrap_or(0);
            let next = tabs[step(at, tabs.len(), by.signum())].clone();
            self.show_model_tab(owner, Some(next), cx);
            cx.notify();
            return;
        }
        let Some(picker) = self.owner_picker_mut(owner) else {
            return;
        };
        match (column, key.key.as_str(), move_by) {
            (_, "tab", _) => picker.column = step_column(!modifiers.shift),
            (PickerColumn::Thinking, "left", _) => {
                if let PickerOwner::Chat(chat) = owner {
                    self.step_thinking_slider(chat, -1, window, cx);
                } else {
                    picker.thinking = step(picker.thinking, thinking_count, -1);
                }
            }
            (PickerColumn::Thinking, "right", _) => {
                if let PickerOwner::Chat(chat) = owner {
                    self.step_thinking_slider(chat, 1, window, cx);
                } else {
                    picker.thinking = step(picker.thinking, thinking_count, 1);
                }
            }
            (PickerColumn::Thinking, "up", _) => {
                picker.column = step_column(false);
            }
            (PickerColumn::Thinking, "down", _) => {
                picker.column = step_column(true);
            }
            (PickerColumn::Mode, "left", _) => picker.mode = step(picker.mode, mode_count, -1),
            (PickerColumn::Mode, "right", _) => picker.mode = step(picker.mode, mode_count, 1),
            (PickerColumn::Mode | PickerColumn::Approval, "up", _) => {
                picker.column = step_column(false);
            }
            (PickerColumn::Approval, "left", _) => {
                picker.approval = step(picker.approval, approval_count, -1);
            }
            (PickerColumn::Approval, "right", _) => {
                picker.approval = step(picker.approval, approval_count, 1);
            }
            (_, "right", _) => picker.column = step_column(true),
            (_, "left", _) => picker.column = step_column(false),
            (PickerColumn::Models, _, Some(by)) => {
                let Some((layout, _)) = layout else {
                    return;
                };
                let count = layout.choices.len();
                if count == 0 {
                    return;
                }
                picker.highlight = step(picker.highlight.min(count - 1), count, by);
                picker
                    .scroll
                    .scroll_to_item(layout.reveal(picker.highlight), ScrollStrategy::Nearest);
            }
            _ => return,
        }
        cx.notify();
    }

    /// Enter in the picker: in the strip, moves to the models; on a model, picks it and
    /// moves to the thinking levels; on a level, mode or permissions, picks it and closes.
    fn model_picker_enter(
        &mut self,
        owner: &PickerOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.model_layout(owner, cx);
        let [models, thinking, mode] = self.owner_options(owner);
        let Some(picker) = self.owner_picker(owner) else {
            return;
        };
        let chosen = |option: Option<&ChatOption>, at: usize| {
            let option = option?;
            Some((option.id.clone(), option.choices.get(at)?.value.clone()))
        };
        let column = picker.column;
        let model = layout.and_then(|(layout, _)| {
            let listed = picker.highlight.min(layout.choices.len().checked_sub(1)?);
            chosen(models, layout.choice(listed)?)
        });
        let thinking = chosen(thinking, picker.thinking);
        let mode = chosen(mode, picker.mode);
        let approval = crate::config::CHAT_APPROVALS.get(picker.approval).copied();
        match (column, owner) {
            (PickerColumn::Strip, _) => {
                if let Some(picker) = self.owner_picker_mut(owner) {
                    picker.column = PickerColumn::Models;
                }
            }
            (PickerColumn::Models, _) => {
                if let Some((option, value)) = model {
                    self.pick_model(owner, option, value, window, cx);
                }
            }
            (PickerColumn::Thinking, PickerOwner::Chat(chat)) => {
                if let Some((option, value)) = thinking {
                    self.pick_thinking(chat, option, value, None, true, window, cx);
                }
            }
            (PickerColumn::Mode, PickerOwner::Chat(chat)) => {
                if let Some((option, value)) = mode {
                    self.set_chat_menu(chat, ChatMenu::Models, false);
                    self.send_chat_option(chat, option, value, window, cx);
                }
            }
            (PickerColumn::Approval, PickerOwner::Chat(chat)) => {
                if let Some(approval) = approval {
                    self.pick_chat_approval(chat, approval, window, cx);
                }
            }
            _ => {}
        }
    }

    /// Picks model `value`. A chat changes to it, remembers it for new sessions and
    /// recent, and moves the keyboard to the thinking levels (closing the picker without
    /// any); a project's new threads start on it, and the picker closes.
    fn pick_model(
        &mut self,
        owner: &PickerOwner,
        option: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PickerOwner::Chat(chat) = owner else {
            self.pick_project_model(Some(value), cx);
            return;
        };
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let harness = model.harness();
        if harness == ChatHarness::Omp && model.requests > 0 {
            model.error = Some("Wait for the last chat request before choosing a model.".into());
            return;
        }
        let thinking = model.picker_options()[1].map(|option| current_index(Some(option)));
        match (model.picker.as_mut(), thinking) {
            (Some(picker), Some(thinking)) => {
                picker.column = PickerColumn::Thinking;
                picker.thinking = thinking;
            }
            _ => model.menu = None,
        }
        if harness != ChatHarness::Omp {
            self.remember_models(harness, |models| models.picked_model(&value), cx);
        }
        self.send_chat_option(chat, option, value, window, cx);
    }

    /// New threads in the picker's project start on `model` (`None`: its agent's own),
    /// with the agent the picker lists; the picker closes.
    fn pick_project_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        let Some(picker) = self.open_project_picker() else {
            return;
        };
        let (project, harness) = (picker.project.clone(), picker.harness);
        self.close_project_model_picker();
        self.set_project_model(&project, harness, model, cx);
    }

    /// Sets the chat's thinking level to `value` and remembers it for new sessions; keeps
    /// the picker open when clicked directly on the slider (`close == false`).
    #[allow(clippy::too_many_arguments)]
    fn pick_thinking(
        &mut self,
        chat: &str,
        option: String,
        value: String,
        step_index: Option<usize>,
        close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let harness = model.harness();
        if close {
            model.menu = None;
        } else if let Some(picker) = model.picker.as_mut() {
            picker.column = PickerColumn::Thinking;
            if let Some(index) = step_index {
                picker.thinking = index;
            }
        }
        self.send_chat_option(chat, option, value.clone(), window, cx);
        self.remember_models(
            harness,
            |models| models.picks.thought_level = Some(value),
            cx,
        );
    }

    /// Updates the thinking fader continuously while dragging or clicking at window X
    /// coordinate `mouse_x`, applying rung changes live without closing the picker.
    fn scrub_thinking_slider(
        &mut self,
        chat: &str,
        mouse_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let update = self.chat.chats.get_mut(chat).and_then(|model| {
            let option = model.picker_options()[1]?;
            let count = option.choices.len();
            if count < 2 {
                return None;
            }
            let (left, width) = model.picker.as_ref()?.slider_bounds.get()?;
            let ratio = ((mouse_x - left) / width.max(1.0)).clamp(0.0, 1.0);
            let step = slider_step_for_ratio(ratio, count);
            let setting = option.id.clone();
            let value = option.choices[step].value.clone();
            let changed = option.current != value
                || model
                    .picker
                    .as_ref()
                    .is_some_and(|picker| picker.thinking != step);
            if let Some(picker) = model.picker.as_mut() {
                picker.column = PickerColumn::Thinking;
                picker.slider_drag = Some(ratio);
                picker.thinking = step;
            }
            Some((setting, value, step, changed))
        });
        if let Some((setting, value, step, changed)) = update
            && changed
        {
            self.pick_thinking(chat, setting, value, Some(step), false, window, cx);
        }
    }

    /// Ends an active thinking fader drag so the thumb snaps onto its detent.
    fn finish_thinking_drag(&mut self, chat: &str) -> bool {
        let Some(picker) = self
            .chat
            .chats
            .get_mut(chat)
            .and_then(|model| model.picker.as_mut())
        else {
            return false;
        };
        picker.slider_drag.take().is_some()
    }

    /// Nudges the thinking fader by `delta` rungs (keyboard `←`/`→` or scroll wheel),
    /// updating live without closing the picker.
    fn step_thinking_slider(
        &mut self,
        chat: &str,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.chat.chats.get(chat).and_then(|model| {
            let option = model.picker_options()[1]?;
            let count = option.choices.len();
            if count < 2 {
                return None;
            }
            let current = model
                .picker
                .as_ref()
                .filter(|picker| picker.column == PickerColumn::Thinking)
                .map(|picker| picker.thinking.min(count - 1))
                .unwrap_or_else(|| current_index(Some(option)).min(count - 1));
            let target = (current as isize + delta).clamp(0, count as isize - 1) as usize;
            Some((
                option.id.clone(),
                option.choices[target].value.clone(),
                target,
            ))
        });
        if let Some((setting, value, target)) = next {
            self.pick_thinking(chat, setting, value, Some(target), false, window, cx);
        }
    }

    /// Advances chat `chat`'s thinking level to the next choice without opening the
    /// picker; returns `true` when the harness exposes at least two levels.
    pub(super) fn cycle_chat_thinking(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = self.chat.chats.get(chat).and_then(|model| {
            let option = model.picker_options()[1]?;
            if option.choices.len() < 2 {
                return None;
            }
            let current = current_index(Some(option));
            let next_index = (current + 1) % option.choices.len();
            Some((
                model.harness(),
                option.id.clone(),
                option.choices[next_index].value.clone(),
            ))
        });
        let Some((harness, option, value)) = next else {
            return false;
        };
        self.send_chat_option(chat, option, value.clone(), window, cx);
        self.remember_models(
            harness,
            |models| models.picks.thought_level = Some(value),
            cx,
        );
        true
    }

    /// Gives chat `chat` the permissions `approval` and closes the picker: its watcher
    /// passes them on, and a harness already running starts again with them, a draft on
    /// a new session as it has nothing to resume, a thread on its own session. Nothing
    /// changes while `approval_refusal` says why not.
    fn pick_chat_approval(
        &mut self,
        chat: &str,
        approval: ChatApproval,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default = self.config.chat_approval;
        let content = self.chat_pane(chat).map(|(_, content)| content);
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        if content.is_some_and(|content| model.approval_refusal(&content).is_some()) {
            return;
        }
        model.menu = None;
        let changed = model.approval(default) != approval;
        if let Ok(mut chosen) = model.approval.lock() {
            *chosen = Some(approval);
        }
        if changed && model.state.is_some() {
            self.restart_chat(chat, window, cx);
        }
    }

    /// Stars or unstars the highlighted model.
    fn toggle_highlighted_favorite(&mut self, owner: &PickerOwner, cx: &mut Context<Self>) {
        let layout = self.model_layout(owner, cx);
        let (Some(picker), Some((layout, _))) = (self.owner_picker(owner), layout) else {
            return;
        };
        if picker.column != PickerColumn::Models {
            return;
        }
        if let Some(index) = layout.choice(picker.highlight) {
            self.toggle_favorite(owner, index, cx);
        }
    }

    /// Stars or unstars model `index` (into the model setting's choices), which stays
    /// highlighted where the list now has it.
    fn toggle_favorite(&mut self, owner: &PickerOwner, index: usize, cx: &mut Context<Self>) {
        let Some((harness, option, _)) = self.owner_models(owner) else {
            return;
        };
        let Some(value) = option.choices.get(index).map(|choice| choice.value.clone()) else {
            return;
        };
        self.remember_models(harness, |models| models.toggle_favorite(&value), cx);
        let Some((layout, _)) = self.model_layout(owner, cx) else {
            return;
        };
        let Some(picker) = self.owner_picker_mut(owner) else {
            return;
        };
        match layout.listed(index) {
            Some(listed) => {
                picker.highlight = listed;
                picker
                    .scroll
                    .scroll_to_item(layout.reveal(listed), ScrollStrategy::Nearest);
            }
            None => picker.highlight = picker.highlight.min(layout.choices.len().saturating_sub(1)),
        }
    }

    /// The picker's popover: the strip, the search over the model list and the
    /// thinking levels beside it, then a footer with the keys, the modes and the
    /// chat's permissions.
    fn render_model_picker(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        picker: &ModelPicker,
        geom: PickerGeometry,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let border = color(colors.line_subtle());
        let [models, thinking, mode] = model.picker_options();
        let remembered = self.remembered_models(chat.harness);
        let plans = model
            .state
            .as_ref()
            .map(|state| state.plans.as_slice())
            .unwrap_or_default();
        let searching = !picker.search.read(cx).value().trim().is_empty();
        let owner = PickerOwner::Chat(chat.id.clone());
        let strip = models.filter(|_| !searching).map(|option| {
            self.render_model_strip(
                &owner,
                chat.harness,
                option,
                plans,
                picker,
                Some(chat),
                geom.compact_strip,
                cx,
            )
        });
        let list = models.map(|option| {
            self.render_model_column(
                &owner,
                chat.harness,
                option,
                plans,
                picker,
                &remembered,
                "No favorites or recent models yet",
                cx,
            )
        });
        let thinking_slider = thinking
            .filter(|option| option.choices.len() >= 2)
            .map(|option| {
                let count = option.choices.len();
                let active = if picker.column == PickerColumn::Thinking {
                    picker.thinking.min(count - 1)
                } else {
                    current_index(Some(option)).min(count - 1)
                };
                let dragging = picker.slider_drag.is_some();
                let active_choice = &option.choices[active];
                let fraction = effort_fraction(&active_choice.value, option);
                let detent_pos = active as f32 / (count - 1) as f32;
                let pos = picker.slider_drag.unwrap_or(detent_pos).clamp(0.0, 1.0);
                let heat = thinking_heat_tier(fraction);
                let now = Instant::now();
                let expand_target =
                    if dragging || picker.slider_hovered || picker.column == PickerColumn::Thinking
                    {
                        1.0
                    } else {
                        0.0
                    };
                let (cur_scale, last_scale) = picker.slider_scale.get();
                let expanded = if motion::reduced() {
                    expand_target
                } else {
                    let dt = now
                        .saturating_duration_since(last_scale)
                        .as_secs_f32()
                        .min(0.05);
                    let step = dt / 0.14;
                    let next = if expand_target > cur_scale {
                        (cur_scale + step).min(expand_target)
                    } else {
                        (cur_scale - step).max(expand_target)
                    };
                    if (next - expand_target).abs() > 0.002 && picker.closed.is_none() {
                        window.request_animation_frame();
                    }
                    next
                };
                picker.slider_scale.set((expanded, now));
                let eased_scale = motion::ease_out_cubic(expanded);
                let (base_thumb, base_brain) = thinking_tier_sizes(heat);
                let thumb_size = base_thumb + 2.0 * eased_scale;
                let brain_size = base_brain + 1.5 * eased_scale;

                let elapsed = picker.opened.elapsed().as_secs_f32();
                let animate_glow = heat >= 3 && picker.closed.is_none() && !motion::reduced();
                let breath = if animate_glow {
                    window.request_animation_frame();
                    let period = match heat {
                        6 => 1.6,
                        5 => 2.0,
                        4 => 2.4,
                        _ => 3.0,
                    };
                    let phase = elapsed * std::f32::consts::TAU / period;
                    0.5 + 0.5 * phase.sin()
                } else {
                    0.82
                };
                // Subtle light shimmer sweep along the bar at Max (static when Motion = Off).
                let shimmer = (heat >= 6 && animate_glow).then(|| (elapsed / 2.6).fract());
                // Subtle concentric pulse ring around the Brain circle on XHigh and Max.
                let pulse_ring = if heat >= 5 {
                    let cycle = if animate_glow {
                        (elapsed / if heat >= 6 { 1.6 } else { 2.0 }).fract()
                    } else {
                        0.35
                    };
                    Some(cycle)
                } else {
                    None
                };
                let style = thinking_tier_style(heat, breath, &colors);
                let bounds_cell = picker.slider_bounds.clone();
                let down_id = chat.id.clone();
                let wheel_id = chat.id.clone();
                let hover_id = chat.id.clone();
                let dark = colors.is_dark();
                let readout_tint = if heat >= 3 {
                    style.ring_tint
                } else {
                    color(colors.foreground)
                };
                // Keep the ticks, pointer range and thumb center on the same rail.
                let ticks = (1..count.saturating_sub(1)).map(|index| {
                    let tick_pos = index as f32 / (count - 1) as f32;
                    let inside = tick_pos <= pos;
                    div()
                        .absolute()
                        .left(gpui::relative(tick_pos))
                        .ml(ui_rems(-1.0))
                        .top(ui_rems((TRACK_HEIGHT - 2.0) * 0.5))
                        .size(ui_rems(2.0))
                        .rounded_full()
                        .bg(if inside {
                            gpui::hsla(0.0, 0.0, 1.0, if dark { 0.34 } else { 0.44 })
                        } else {
                            color(colors.muted).opacity(0.28)
                        })
                });
                // Clickable stop labels positioned on the exact same `index / (count - 1)`
                // coordinates as the ticks and fill edge so every label centers under its stop.
                let stop_labels = option.choices.iter().enumerate().map(|(index, choice)| {
                    let is_active = index == active;
                    let tick_pos = index as f32 / (count - 1) as f32;
                    let (id, setting, value) =
                        (chat.id.clone(), option.id.clone(), choice.value.clone());
                    let label = short_thinking_stop_label(&choice.name);
                    let active_color = if heat == 0 {
                        color(colors.foreground)
                    } else {
                        style.ring_tint
                    };
                    let chip = div()
                        .id(("chat-thinking-stop", index))
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .tooltip_show_delay(controls::tooltip_delay())
                        .tooltip(controls::tooltip(choice.name.clone(), None, None))
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .font_weight(if is_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_active { active_color } else { muted })
                        .hover(|el| el.text_color(color(colors.foreground)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.pick_thinking(
                                &id,
                                setting.clone(),
                                value.clone(),
                                Some(index),
                                false,
                                window,
                                cx,
                            );
                            cx.notify();
                        }))
                        .child(label);
                    let half_step = 0.5 / (count - 1) as f32;
                    div()
                        .absolute()
                        .left(gpui::relative((tick_pos - half_step).max(0.0)))
                        .right(gpui::relative((1.0 - tick_pos - half_step).max(0.0)))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(index == 0, |label| {
                            label.ml(ui_rems(-HEIGHT_COMPACT * 0.5)).justify_start()
                        })
                        .when(index + 1 == count, |label| {
                            label.mr(ui_rems(-HEIGHT_COMPACT * 0.5)).justify_end()
                        })
                        .child(chip)
                });
                div()
                    .flex_none()
                    .h(ui_rems(THINKING_HEIGHT))
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .justify_between()
                    // Compact stacked header: Thinking left, glowing effort readout right.
                    .child(
                        div()
                            .w_full()
                            .h(ui_rems(UI_SMALL_LINE_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(muted)
                                    .min_w_0()
                                    .truncate()
                                    .child(option.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(readout_tint)
                                    .child(controls::effort_ring_tier(
                                        fraction,
                                        style.ring_tint,
                                        12.0,
                                        heat,
                                        breath,
                                        dark,
                                    ))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(active_choice.name.clone()),
                                    ),
                            ),
                    )
                    // 100% full-width adaptive glowing track + growing circular Brain thumb.
                    .child(
                        div()
                            .id("chat-thinking-slider")
                            .relative()
                            .w_full()
                            .h(ui_rems(HEIGHT_ROW))
                            .flex()
                            .items_center()
                            .cursor_ew_resize()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if let Some(picker) = this
                                    .chat
                                    .chats
                                    .get_mut(&hover_id)
                                    .and_then(|model| model.picker.as_mut())
                                    && picker.slider_hovered != *hovered
                                {
                                    picker.slider_hovered = *hovered;
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.scrub_thinking_slider(
                                        &down_id,
                                        f32::from(event.position.x),
                                        window,
                                        cx,
                                    );
                                    cx.notify();
                                }),
                            )
                            .on_scroll_wheel(cx.listener(
                                move |this, event: &ScrollWheelEvent, window, cx| {
                                    cx.stop_propagation();
                                    let delta = match event.delta {
                                        gpui::ScrollDelta::Lines(lines) => lines.y + lines.x,
                                        gpui::ScrollDelta::Pixels(pixels) => {
                                            f32::from(pixels.y) + f32::from(pixels.x)
                                        }
                                    };
                                    if delta.abs() > 0.01 {
                                        let step = if delta > 0.0 { 1 } else { -1 };
                                        this.step_thinking_slider(&wheel_id, step, window, cx);
                                        cx.notify();
                                    }
                                },
                            ))
                            .when(picker.column == PickerColumn::Thinking, |slider| {
                                slider.child(controls::keyboard_outline(RADIUS_CONTROL, cx))
                            })
                            // Reserve half the largest thumb at each end without shrinking the hit area.
                            .child(
                                div()
                                    .relative()
                                    .mx(ui_rems(HEIGHT_COMPACT * 0.5))
                                    .flex_1()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .child(
                                        gpui::canvas(
                                            move |bounds, _, _| {
                                                bounds_cell.set(Some((
                                                    f32::from(bounds.origin.x),
                                                    f32::from(bounds.size.width),
                                                )));
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    // Unclipped outer bloom radiating around the filled bar.
                                    .when(!style.glow.is_empty() && pos > 0.005, |slider| {
                                        slider.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top(ui_rems((HEIGHT_ROW - TRACK_HEIGHT) * 0.5))
                                                .h(ui_rems(TRACK_HEIGHT))
                                                .w(gpui::relative(pos))
                                                .rounded_full()
                                                .shadow(style.glow),
                                        )
                                    })
                                    // Clipped track with the effort tier's fill.
                                    .child(
                                        div()
                                            .relative()
                                            .w_full()
                                            .h(ui_rems(TRACK_HEIGHT))
                                            .rounded_full()
                                            .overflow_hidden()
                                            .bg(color(colors.line_strong()))
                                            .when(pos > 0.005, |track| {
                                                track.child(
                                                    div()
                                                        .relative()
                                                        .h_full()
                                                        .w(gpui::relative(pos))
                                                        .rounded_full()
                                                        .overflow_hidden()
                                                        .bg(linear_gradient(
                                                            90.0,
                                                            linear_color_stop(
                                                                style.fill_start,
                                                                0.0,
                                                            ),
                                                            linear_color_stop(style.fill_end, 1.0),
                                                        ))
                                                        // Subtle traveling light glint along the bar on Max.
                                                        .when_some(shimmer, |fill, t| {
                                                            let sweep = -0.20 + 1.40 * t;
                                                            fill.child(
                                                                div()
                                                                    .absolute()
                                                                    .top_0()
                                                                    .bottom_0()
                                                                    .left(gpui::relative(sweep))
                                                                    .w(gpui::relative(0.24))
                                                                    .bg(linear_gradient(
                                                                        90.0,
                                                                        linear_color_stop(
                                                                            gpui::hsla(
                                                                                0.0, 0.0, 1.0, 0.0,
                                                                            ),
                                                                            0.0,
                                                                        ),
                                                                        linear_color_stop(
                                                                            gpui::hsla(
                                                                                0.0,
                                                                                0.0,
                                                                                1.0,
                                                                                if dark {
                                                                                    0.24
                                                                                } else {
                                                                                    0.34
                                                                                },
                                                                            ),
                                                                            0.5,
                                                                        ),
                                                                    )),
                                                            )
                                                        })
                                                        // Crisp 1 px top specular catchlight.
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .top_0()
                                                                .left_0()
                                                                .right_0()
                                                                .h(px(1.0))
                                                                .bg(gpui::hsla(
                                                                    0.0,
                                                                    0.0,
                                                                    1.0,
                                                                    style.sheen,
                                                                )),
                                                        ),
                                                )
                                            })
                                            .children(ticks),
                                    )
                                    // Subtle concentric pulsing aura ring around the Brain circle on XHigh / Max.
                                    .when_some(pulse_ring, |slider, cycle| {
                                        let ring_grow = motion::ease_out_cubic(cycle);
                                        let ring_size = thumb_size
                                            + 2.0
                                            + ring_grow * if heat >= 6 { 10.0 } else { 7.0 };
                                        let ring_alpha = (1.0 - ring_grow)
                                            * if heat >= 6 { 0.55 } else { 0.38 }
                                            * if dark { 1.0 } else { 0.65 };
                                        slider.child(
                                            div()
                                                .absolute()
                                                .top(ui_rems((HEIGHT_ROW - ring_size) * 0.5))
                                                .left(gpui::relative(pos))
                                                .ml(ui_rems(-ring_size * 0.5))
                                                .size(ui_rems(ring_size))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(style.ring_tint.opacity(ring_alpha)),
                                        )
                                    })
                                    // Progressive Brain circle thumb (16 -> 24 px by level + 2 px hover/drag pop).
                                    .child({
                                        let mut thumb_shadows = vec![
                                            gpui::BoxShadow::new(
                                                px(0.0),
                                                px(1.5),
                                                gpui::hsla(
                                                    0.0,
                                                    0.0,
                                                    0.0,
                                                    if dark { 0.55 } else { 0.18 },
                                                ),
                                            )
                                            .blur_radius(px(5.0)),
                                        ];
                                        if heat >= 3 || (heat > 0 && eased_scale > 0.05) {
                                            let base_halo = match heat {
                                                0 => 0.0,
                                                1..=2 => 0.18,
                                                3 => 0.28,
                                                4 => 0.38,
                                                5 => 0.48,
                                                _ => 0.60,
                                            };
                                            let halo_alpha = (base_halo + 0.22 * eased_scale)
                                                * (0.78 + 0.22 * breath)
                                                * if dark { 1.0 } else { 0.60 };
                                            thumb_shadows.push(
                                                gpui::BoxShadow::new(
                                                    px(0.0),
                                                    px(0.0),
                                                    style.ring_tint.opacity(halo_alpha),
                                                )
                                                .blur_radius(px(7.0
                                                    + heat as f32 * 1.4
                                                    + 4.0 * eased_scale)),
                                            );
                                        }
                                        let thumb_bg = if heat == 0 {
                                            color(colors.raised())
                                        } else if heat >= 6 {
                                            color(crate::color_math::blend_rgb(
                                                colors.overlay(),
                                                style.tint_rgb,
                                                if dark { 0.42 } else { 0.24 },
                                            ))
                                        } else {
                                            color(crate::color_math::blend_rgb(
                                                colors.overlay(),
                                                style.tint_rgb,
                                                if dark {
                                                    0.14 + 0.05 * heat as f32
                                                } else {
                                                    0.08 + 0.03 * heat as f32
                                                },
                                            ))
                                        };
                                        let brain_tint = if heat == 0 {
                                            color(colors.muted)
                                        } else if heat >= 6 && dark {
                                            gpui::hsla(0.08, 0.25, 0.96, 1.0)
                                        } else {
                                            style.ring_tint
                                        };
                                        div()
                                            .absolute()
                                            .top(ui_rems((HEIGHT_ROW - thumb_size) * 0.5))
                                            .left(gpui::relative(pos))
                                            .ml(ui_rems(-thumb_size * 0.5))
                                            .size(ui_rems(thumb_size))
                                            .rounded_full()
                                            .bg(thumb_bg)
                                            .border_1()
                                            .border_color(if heat == 0 {
                                                color(colors.line_strong())
                                            } else {
                                                style.ring_tint.opacity(0.72 + 0.28 * eased_scale)
                                            })
                                            .shadow(thumb_shadows)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Brain.path())
                                                    .size(ui_rems(brain_size))
                                                    .text_color(brain_tint),
                                            )
                                    }),
                            ),
                    )
                    // Quiet clickable stop labels centered directly under each stop.
                    .child(
                        div()
                            .relative()
                            .mx(ui_rems(HEIGHT_COMPACT * 0.5))
                            .h(ui_rems(UI_SMALL_LINE_HEIGHT))
                            .children(stop_labels),
                    )
            });
        let group = |label: SharedString, options: controls::Segmented| {
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .when(geom.compact_strip, |row| row.w_full().justify_between())
                .child(
                    div()
                        .max_w(gpui::relative(0.36))
                        .truncate()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child(label),
                )
                .child(div().min_w_0().child(options))
        };
        let modes = mode.map(|option| {
            let segments = option.choices.iter().enumerate().map(|(index, choice)| {
                let (id, setting, value) =
                    (chat.id.clone(), option.id.clone(), choice.value.clone());
                controls::text_button(("chat-mode-choice", index), choice.name.clone())
                    .tab_stop(false)
                    .selected(choice.value == option.current)
                    .keyboard_focus(picker.column == PickerColumn::Mode && picker.mode == index)
                    .when_some(choice.description.clone(), |button, detail| {
                        button.detail(detail)
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.set_chat_menu(&id, ChatMenu::Models, false);
                        this.send_chat_option(&id, setting.clone(), value.clone(), window, cx);
                        cx.notify();
                    }))
            });
            group(
                option.name.clone().into(),
                controls::segmented("chat-mode-options", segments),
            )
        });
        let footer = div()
            .flex_none()
            .h(ui_rems(geom.footer_height))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .border_t_1()
            .border_color(border)
            .when(!geom.compact_strip, |footer| {
                footer.child(picker_footnote(picker_keys(), muted))
            })
            .when(geom.compact_strip, |footer| {
                footer.flex_col().justify_center()
            })
            .children(modes)
            // An agent that never asks (Pi) offers no permissions.
            .when(chat.harness.asks_approval(), |footer| {
                footer.child(
                    group(
                        "Permissions".into(),
                        self.render_picker_approval(chat, model, picker, cx),
                    )
                    .flex_none(),
                )
            });
        div()
            .id("chat-model-picker")
            .rounded(ui_rems(RADIUS_CARD))
            .bg(color(colors.overlay()))
            .border_1()
            .border_color(color(colors.line_strong()))
            .shadow(controls::overlay_shadow(colors.is_dark()))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .w(px(geom.width))
            .h(px(geom.height))
            .overflow_x_hidden()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .when_some(list, |panel, list| {
                panel.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(ui_rems(MIN_BODY_HEIGHT))
                        .children(strip)
                        .child(list),
                )
            })
            .children(thinking_slider)
            .when(geom.footer_height > 0.0, |panel| panel.child(footer))
            .into_any_element()
    }

    /// The footer's permissions for this chat alone: a shield per choice, the current
    /// one lit, each named in its tooltip. Dimmed, with why, while a thread cannot
    /// restart for them (`approval_refusal`).
    fn render_picker_approval(
        &self,
        chat: &ChatContent,
        model: &ChatModel,
        picker: &ModelPicker,
        cx: &Context<Self>,
    ) -> controls::Segmented {
        let current = model.approval(self.config.chat_approval);
        let running = model
            .state
            .as_ref()
            .and_then(|state| state.approval_mode.as_deref());
        let refusal = model.approval_refusal(chat).map(SharedString::from);
        let segments =
            crate::config::CHAT_APPROVALS
                .into_iter()
                .enumerate()
                .map(|(index, approval)| {
                    let (icon, name) = approval_face(approval, chat.harness);
                    let segment =
                        controls::icon_button(("chat-approval-choice", index), icon, name)
                            .tab_stop(false)
                            .selected(approval == current)
                            .keyboard_focus(
                                picker.column == PickerColumn::Approval && picker.approval == index,
                            );
                    if refusal.is_some() {
                        return segment.disabled_because(refusal.clone());
                    }
                    let detail: SharedString = match approval {
                        ChatApproval::Harness => {
                            let mut detail =
                                format!("{}'s own approval setting", chat.harness.name());
                            if let Some(mode) = running {
                                detail.push_str("; now ");
                                detail.push_str(approval_mode_face(chat.harness, mode).1);
                            }
                            detail.into()
                        }
                        approval => super::super::settings::chat_approval_detail(approval).into(),
                    };
                    let id = chat.id.clone();
                    segment.detail(detail).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.pick_chat_approval(&id, approval, window, cx);
                            cx.notify();
                        },
                    ))
                });
        controls::segmented("chat-approval-options", segments)
    }

    /// The search over the model list, and the list: `owner`'s models of `harness`;
    /// `empty` says why the saved tab lists none.
    #[allow(clippy::too_many_arguments)]
    fn render_model_column(
        &self,
        owner: &PickerOwner,
        harness: ChatHarness,
        option: &ChatOption,
        plans: &[ChatPlan],
        picker: &ModelPicker,
        remembered: &ChatModels,
        empty: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let query = picker.search.read(cx).value();
        let layout = picker_layout(option, &query, plans, remembered, &picker.tab, harness);
        let empty = if !query.trim().is_empty() {
            "No models match"
        } else if matches!(picker.tab, PickerTab::Provider(_)) && harness == ChatHarness::Omp {
            "OMP lists no models for this provider."
        } else {
            empty
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(column_header(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(controls::glyph(IconName::Search, muted))
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&picker.search).appearance(false)),
                    ),
                color(colors.border),
            ))
            .child(self.render_model_list(
                owner, harness, option, layout, picker, remembered, empty, cx,
            ))
            .when(query.trim().is_empty(), |column| {
                column.children(self.render_picker_sign_in(owner, harness, picker, cx))
            })
            .into_any_element()
    }

    /// Under a provider's models in the chat's picker (OMP and OpenCode list several):
    /// whether the agent can still use its sign-in to it, and a button to sign it in,
    /// or in again.
    fn render_picker_sign_in(
        &self,
        owner: &PickerOwner,
        harness: ChatHarness,
        picker: &ModelPicker,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (PickerOwner::Chat(chat), PickerTab::Provider(Some(provider))) = (owner, &picker.tab)
        else {
            return None;
        };
        if !matches!(harness, ChatHarness::Omp | ChatHarness::OpenCode) {
            return None;
        }
        let state = self.chat.chats.get(chat)?.state.as_ref()?;
        let colors = *self.colors();
        let muted = modal_text_color(colors.muted, &colors);
        let known = state
            .providers
            .as_deref()
            .and_then(|entries| entries.iter().find(|known| known.id == *provider));
        let accounts = known
            .map(|entry| entry.accounts.as_slice())
            .unwrap_or_default();
        let working = accounts.iter().find(|account| account.expired.is_none());
        let expired = accounts.iter().find_map(|account| account.expired.as_ref());
        let subscribed = state.plans.iter().any(|plan| plan.provider == *provider);
        // Signed in and working: it says so, nothing to press (`/providers` manages
        // accounts).
        let (text, tint, label) = match (working, expired) {
            (Some(account), _) => {
                let how = if subscribed {
                    "Signed in with a subscription"
                } else {
                    "Signed in"
                };
                let text = match &account.label {
                    Some(label) => format!("{how} · {label}"),
                    None => how.to_owned(),
                };
                (text, muted, None)
            }
            _ if subscribed => ("Signed in with a subscription".to_owned(), muted, None),
            (None, Some(reason)) => (
                format!("Sign-in expired: {reason}"),
                colors.error,
                Some("Sign in again"),
            ),
            (None, None) if harness == ChatHarness::Omp && known.is_none() => (
                if state.providers.is_some() {
                    "Configure this provider in OMP"
                } else {
                    "Checking OMP sign-in…"
                }
                .to_owned(),
                muted,
                None,
            ),
            (None, None) if harness == ChatHarness::Omp => (
                "No account reported by OMP".to_owned(),
                muted,
                Some("Sign in"),
            ),
            (None, None) => (
                "Sign in with a subscription, or use an API key".to_owned(),
                muted,
                Some("Sign in"),
            ),
        };
        let button = label.map(|label| {
            let (id, provider) = (chat.clone(), provider.clone());
            controls::text_button("chat-picker-sign-in", label).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    if let Some(model) = this.chat.chats.get_mut(&id) {
                        model.menu = None;
                    }
                    this.sign_in_chat(&id, provider.clone(), None, window, cx);
                    cx.notify();
                },
            ))
        });
        Some(
            div()
                .flex_none()
                .mx_3()
                .py_2()
                .border_t_1()
                .border_color(color(colors.border))
                .flex()
                .items_center()
                .gap_2()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(color(tint))
                        .child(text),
                )
                .children(button)
                .into_any_element(),
        )
    }

    /// The strip: your saved models' star, then a mark per provider, the shown one
    /// selected; each one's tooltip names it and how it is paid. A `draft` chat's strip
    /// leads with the agents it can start with instead.
    #[allow(clippy::too_many_arguments)]
    fn render_model_strip(
        &self,
        owner: &PickerOwner,
        harness: ChatHarness,
        option: &ChatOption,
        plans: &[ChatPlan],
        picker: &ModelPicker,
        draft: Option<&ChatContent>,
        compact: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = modal_text_color(colors.muted, &colors);
        let foreground = modal_text_color(colors.foreground, &colors);
        let accent = color(colors.accent);
        let keyboard = picker.column == PickerColumn::Strip;
        let named =
            !compact && harness == ChatHarness::Omp && matches!(owner, PickerOwner::Chat(_));
        let caption = |text: &'static str| {
            div()
                .px_2()
                .pt_1()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(color(muted))
                .child(text)
        };
        let tab = |index: usize,
                   tab: PickerTab,
                   icon: AnyElement,
                   name: String,
                   detail: Option<String>| {
            let selected = picker.tab == tab;
            let owner = owner.clone();
            let button = div()
                .id(("chat-model-tab", index))
                .w_full()
                .flex_none()
                .h(ui_rems(HEIGHT_ROW))
                .flex()
                .items_center()
                .justify_center()
                .when(named, |button| button.justify_start().gap_2().px_2())
                .rounded(ui_rems(RADIUS_CONTROL))
                .cursor_pointer()
                .border_1()
                .border_color(gpui::transparent_black())
                .child(icon)
                .when(named, |button| {
                    button.child(div().min_w_0().truncate().child(name.clone()))
                })
                .tooltip_show_delay(controls::tooltip_delay())
                .tooltip(controls::tooltip(
                    name,
                    detail.map(SharedString::from),
                    None,
                ))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_model_tab(&owner, Some(tab.clone()), cx);
                    if let Some(picker) = this.owner_picker_mut(&owner) {
                        picker.column = PickerColumn::Models;
                        window.focus(&picker.search.focus_handle(cx), cx);
                    }
                    cx.notify();
                }));
            controls::hover_fade(("chat-model-tab-fade", index), move |fade, window, _| {
                let (fill, text) = if selected {
                    (colors.selected, foreground)
                } else {
                    (
                        fade.mix(controls::CLEAR, colors.surface_hover, colors.pressed),
                        fade.mix(muted, foreground, foreground),
                    )
                };
                button
                    .when(
                        selected && keyboard && window.last_input_was_keyboard(),
                        |button| button.border_color(accent),
                    )
                    .bg(color(fill))
                    .text_color(color(text))
            })
        };
        let saved = tab(
            0,
            PickerTab::Saved,
            controls::glyph(IconName::StarFill, color(muted)).into_any_element(),
            "Favorites and recent".to_owned(),
            None,
        );
        // A draft can still change agent. Its own mark heads the strip; a click on it
        // lists every installed agent, another starting the draft again with that one.
        let agents: Vec<AnyElement> = match draft.filter(|chat| self.chat_draft(chat) == Some(true))
        {
            Some(chat) => {
                let installed = self.installed_agents(&chat.environment);
                // A chevron on the draft's own mark says it opens the others.
                let others = installed.len() > 1;
                installed
                    .into_iter()
                    .filter(|agent| picker.agents_open || *agent == chat.harness)
                    .enumerate()
                    .map(|(index, agent)| {
                        let current = agent == chat.harness;
                        let id = chat.id.clone();
                        let owner = owner.clone();
                        let tooltip = controls::tooltip(
                            agent.name(),
                            Some(match (current, others && !picker.agents_open) {
                                (true, true) => "This draft's agent; click to change it".into(),
                                (true, false) => "This draft's agent".into(),
                                (false, _) => {
                                    "Start this draft with it instead; what you typed stays".into()
                                }
                            }),
                            None,
                        );
                        let button = div()
                            .id(("chat-agent-tab", index))
                            .w_full()
                            .flex_none()
                            .h(ui_rems(HEIGHT_ROW))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(ui_rems(RADIUS_CONTROL))
                            .cursor_pointer()
                            .gap(ui_rems(2.0))
                            .when(named, |button| button.justify_start().gap_2().px_2())
                            .child(
                                img(harness_mark(agent))
                                    .flex_none()
                                    .size(ui_rems(ICON_MARK)),
                            )
                            .when(named, |button| {
                                button.child(div().min_w_0().truncate().child(agent.name()))
                            })
                            .when(current && others, |button| {
                                button.child(controls::glyph(
                                    if picker.agents_open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    },
                                    color(muted),
                                ))
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if current {
                                    if let Some(picker) = this.owner_picker_mut(&owner) {
                                        picker.agents_open = !picker.agents_open;
                                    }
                                } else {
                                    this.switch_draft_agent(&id, agent, window, cx);
                                }
                                cx.notify();
                            }))
                            .tooltip_show_delay(controls::tooltip_delay())
                            .tooltip(tooltip);
                        // Another agent is dimmed until the pointer comes over it.
                        controls::hover_fade(("chat-agent-tab-fade", index), move |fade, _, _| {
                            if current {
                                return button.bg(color(colors.selected));
                            }
                            let opacity = OPACITY_DISABLED + (1.0 - OPACITY_DISABLED) * fade.hover;
                            button.opacity(opacity).bg(color(fade.mix(
                                controls::CLEAR,
                                colors.surface_hover,
                                colors.pressed,
                            )))
                        })
                        .into_any_element()
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let own_models = harness.entry().own_models;
        let providers = providers(option, plans, self.picker_providers(owner))
            .into_iter()
            .enumerate()
            .map(|(index, provider)| {
                let name = provider_title(provider, harness);
                let icon = if provider.is_none() && own_models {
                    img(harness_mark(harness))
                        .flex_none()
                        .size(ui_rems(ICON_MARK))
                        .into_any_element()
                } else {
                    provider_icon(provider, &name, &colors)
                };
                tab(
                    index + 1,
                    PickerTab::Provider(provider.map(str::to_owned)),
                    icon,
                    name,
                    plan_detail(plans, provider),
                )
            });
        div()
            .id("chat-model-strip")
            .flex_none()
            .w(ui_rems(if named {
                NAMED_STRIP_WIDTH
            } else {
                STRIP_WIDTH
            }))
            .when(named, |strip| strip.max_w(gpui::relative(0.33)))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(color(colors.border))
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .when(named, |strip| strip.child(caption("Agent")))
            .when(named && agents.is_empty(), |strip| {
                strip.child(
                    div()
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(img(harness_mark(harness)).size(ui_rems(ICON_MARK)))
                        .child(harness.name()),
                )
            })
            .when(!agents.is_empty(), |strip| {
                strip
                    .children(agents)
                    .child(div().mx_1().border_b_1().border_color(color(colors.border)))
            })
            .child(saved)
            .child(div().mx_1().border_b_1().border_color(color(colors.border)))
            .when(named, |strip| strip.child(caption("Providers")))
            .children(providers)
            .into_any_element()
    }

    /// The model list: models with their marks, the current one checked, favorites
    /// starred (others show the star on hover); it fades at an edge with more beyond.
    /// With none, `empty` says why.
    #[allow(clippy::too_many_arguments)]
    fn render_model_list(
        &self,
        owner: &PickerOwner,
        harness: ChatHarness,
        option: &ChatOption,
        layout: PickerLayout,
        picker: &ModelPicker,
        remembered: &ChatModels,
        empty: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        if layout.choices.is_empty() {
            return controls::empty_state(empty.to_owned(), None, cx)
                .flex_1()
                .min_h_0()
                .into_any_element();
        }
        let highlighted = (picker.column == PickerColumn::Models)
            .then(|| {
                layout
                    .choices
                    .get(picker.highlight.min(layout.choices.len() - 1))
                    .copied()
            })
            .flatten();
        let count = layout.rows.len();
        let rows = Rc::new(layout.rows);
        let choices = Rc::new(option.choices.clone());
        let favorites: Rc<[String]> = remembered.favorites.clone().into();
        let saved_tab = picker.tab == PickerTab::Saved;
        let current = option.current.clone();
        let (owner, setting) = (owner.clone(), option.id.clone());
        let list = uniform_list(
            "chat-model-list",
            count,
            cx.processor(move |_, range: Range<usize>, _, cx| {
                range
                    .map(|row| {
                        let body = match &rows[row] {
                            PickerRow::Label { title, detail } => div()
                                .size_full()
                                .px_2()
                                .flex()
                                .items_end()
                                .pb_1()
                                .gap_2()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(muted)
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(title.clone()),
                                )
                                .when_some(detail.clone(), |label, detail| {
                                    label.child(div().min_w_0().truncate().child(detail))
                                })
                                .into_any_element(),
                            PickerRow::Choice {
                                index,
                                provider,
                                id: show_id,
                            } => {
                                let choice = &choices[*index];
                                let favorite = favorites.contains(&choice.value);
                                let lit = Some(row) == highlighted;
                                let detail = [
                                    provider
                                        .then(|| choice_provider(choice).map(provider_name))
                                        .flatten(),
                                    show_id.then(|| choice_id(choice).to_owned()),
                                ]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · ");
                                // In the saved tab every favorite is starred, so its star
                                // shows only on hover, as others' do everywhere.
                                let star_shown = lit || (favorite && !saved_tab);
                                let (pick_owner, pick_setting, pick_value) =
                                    (owner.clone(), setting.clone(), choice.value.clone());
                                let (star_owner, star_index) = (owner.clone(), *index);
                                let star = icon_button(
                                    ("chat-model-star", row),
                                    if favorite {
                                        IconName::StarFill
                                    } else {
                                        IconName::Star
                                    },
                                    if favorite {
                                        "Remove from favorites"
                                    } else {
                                        "Add to favorites"
                                    },
                                )
                                .inline()
                                .tab_stop(false)
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.toggle_favorite(&star_owner, star_index, cx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ));
                                let line =
                                    controls::menu_row(("chat-model-row", row), lit, false, cx)
                                        .w_full()
                                        .h(ui_rems(HEIGHT_ROW))
                                        .gap_x_2()
                                        .child(mark(model_mark(choice, harness), ICON_MARK, muted))
                                        .child(
                                            div().min_w_0().truncate().child(choice.name.clone()),
                                        )
                                        .when(choice.value == current, |row| {
                                            row.child(controls::glyph(IconName::Check, muted))
                                        })
                                        .when(!detail.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .min_w_0()
                                                    .flex_shrink(8.0)
                                                    .truncate()
                                                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                                    .text_color(muted)
                                                    .child(detail),
                                            )
                                        })
                                        .child(div().flex_1())
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                this.pick_model(
                                                    &pick_owner,
                                                    pick_setting.clone(),
                                                    pick_value.clone(),
                                                    window,
                                                    cx,
                                                );
                                                cx.notify();
                                            },
                                        ));
                                // The star fades in with the row's hover.
                                controls::hover_fade(
                                    ("chat-model-row-fade", row),
                                    move |fade, _, _| {
                                        line.child(
                                            div()
                                                .flex_none()
                                                .opacity(if star_shown { 1. } else { fade.hover })
                                                .child(star),
                                        )
                                    },
                                )
                                .into_any_element()
                            }
                        };
                        div()
                            .h(ui_rems(ROW_PITCH))
                            .pb(ui_rems(ROW_GAP))
                            .child(body)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&picker.scroll);
        // Fades say the list goes on past an edge.
        let (offset, max) = {
            let state = picker.scroll.0.borrow();
            (
                state.base_handle.offset().y,
                state.base_handle.max_offset().y,
            )
        };
        let surface = cx.theme().popover;
        let fade = |angle: f32| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .h(ui_rems(FADE_HEIGHT))
                .bg(linear_gradient(
                    angle,
                    linear_color_stop(surface, 0.),
                    linear_color_stop(surface.opacity(0.), 1.),
                ))
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .px_2()
            .pt_1p5()
            .pb_1p5()
            .child(list)
            .when(offset < px(-0.5), |list| list.child(fade(180.).top_0()))
            .when(-offset < max - px(0.5), |list| {
                list.child(fade(0.).bottom_0())
            })
            .into_any_element()
    }

    /// Opens the model picker of Settings → Projects' New threads for `project`: the
    /// models of the agent its new threads start with, on your saved models' tab (or the
    /// project model's provider) with its model highlighted. Open for it already, its
    /// search takes the keyboard again.
    pub(in crate::gui::workspace) fn open_project_model_picker(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.open_project_picker()
            && open.project == *project
        {
            window.focus(&open.picker.search.focus_handle(cx), cx);
            return;
        }
        let harness = self.new_thread_agent(Some(project));
        let remembered = self.remembered_models(harness);
        let current = self
            .project_settings(project)
            .and_then(|settings| settings.model.clone());
        let listed = self.chat.listed.get(harness);
        let option = ChatOption {
            id: "model".to_owned(),
            name: "Model".to_owned(),
            category: Some("model".to_owned()),
            choices: project_choices(listed, &remembered, current.as_deref()),
            current: current.unwrap_or_default(),
        };
        let plans = listed.map_or_else(Vec::new, |listed| {
            listed
                .plans
                .iter()
                .map(|provider| ChatPlan {
                    provider: provider.clone(),
                    limits: Vec::new(),
                })
                .collect()
        });
        let unlisted = listed.is_none();
        let tab = opening_tab(&option, &remembered);
        let (search, events) = Self::picker_search(PickerOwner::Project, window, cx);
        self.chat.project_picker = Some(ProjectPicker {
            project: project.clone(),
            harness,
            option,
            plans,
            unlisted,
            picker: ModelPicker {
                search,
                _events: events,
                tab: tab.clone(),
                column: PickerColumn::Models,
                highlight: 0,
                thinking: 0,
                mode: 0,
                approval: 0,
                scroll: UniformListScrollHandle::new(),
                claim_keyboard: CLAIM_FRAMES,
                agents_open: false,
                focus: cx.focus_handle(),
                opened: Instant::now(),
                closed: None,
                slider_bounds: Rc::default(),
                slider_drag: None,
                slider_hovered: false,
                slider_scale: Rc::new(Cell::new((0.0, Instant::now()))),
            },
        });
        self.show_model_tab(&PickerOwner::Project, Some(tab), cx);
    }

    /// The project model picker while it is open, not fading out.
    fn open_project_picker(&self) -> Option<&ProjectPicker> {
        self.chat
            .project_picker
            .as_ref()
            .filter(|project| project.picker.closed.is_none())
    }

    /// Closes the project model picker: it fades out, then goes.
    pub(in crate::gui::workspace) fn close_project_model_picker(&mut self) {
        if motion::reduced() {
            self.chat.project_picker = None;
        } else if let Some(project) = &mut self.chat.project_picker {
            project.picker.closed.get_or_insert_with(Instant::now);
        }
    }

    /// The project model picker's search, while it is open.
    pub(in crate::gui::workspace) fn project_model_search(&self) -> Option<&Entity<InputState>> {
        self.open_project_picker()
            .map(|project| &project.picker.search)
    }

    /// While the project model picker opens, gives its search the keyboard; once it has
    /// closed and faded out, lets it go.
    pub(in crate::gui::workspace) fn prepare_project_model_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self
            .chat
            .project_picker
            .as_mut()
            .map(|project| &mut project.picker)
        else {
            return;
        };
        if picker.closed.is_some() {
            if picker.gone(Instant::now(), motion::reduced()) {
                self.chat.project_picker = None;
            } else {
                window.request_animation_frame();
            }
        } else if picker.claim_keyboard > 0 {
            picker.claim_keyboard -= 1;
            let search = picker.search.focus_handle(cx);
            if !search.is_focused(window) {
                window.focus(&search, cx);
            }
            cx.notify();
        }
    }

    /// New threads' model button for `project`: the model's mark and name, or its
    /// agent's own model when none is set, opening the picker under it. `on_open` runs
    /// first when a click opens it.
    pub(in crate::gui::workspace) fn render_project_model_button(
        &self,
        project: &Project,
        on_open: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let harness = self.new_thread_agent(Some(project));
        let model = self
            .project_settings(project)
            .and_then(|settings| settings.model.as_deref());
        let open = self
            .open_project_picker()
            .is_some_and(|picker| picker.project == *project);
        let choice = model.map(|model| {
            self.chat
                .listed
                .get(harness)
                .and_then(|listed| listed.choices.iter().find(|choice| choice.value == model))
                .cloned()
                .unwrap_or_else(|| unlisted_choice(model))
        });
        let label = match &choice {
            Some(choice) => choice.name.clone(),
            None => format!("{}'s default", harness.name()),
        };
        let mut button = text_button("project-model", label)
            .header()
            .shrink()
            .menu_open(open)
            .tooltip(format!("{}'s model for new threads", harness.name()))
            .detail(match &choice {
                Some(choice) => choice.value.clone(),
                None => format!("The model {} picks itself", harness.name()),
            });
        if let Some(path) = choice
            .as_ref()
            .and_then(|choice| model_mark(choice, harness))
        {
            button = button.icon(Icon::empty().path(path));
        }
        let opening = project.clone();
        let on_open_change = cx.listener(move |this, open: &bool, window, cx| {
            if *open {
                on_open(this, window, cx);
                this.open_project_model_picker(&opening, window, cx);
            } else {
                this.close_project_model_picker();
            }
            cx.notify();
        });
        let keys = {
            let app = cx.entity().downgrade();
            move |key: &Keystroke, window: &mut Window, cx: &mut App| {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |this, cx| {
                        this.model_picker_key(&PickerOwner::Project, key, window, cx);
                    });
                }
            }
        };
        // Given while it fades out too, so it goes with an overlay's exit.
        let content = self
            .chat
            .project_picker
            .as_ref()
            .filter(|picker| picker.project == *project)
            .map(|picker| self.render_project_model_picker(picker, cx));
        let popover = controls::popover("project-model-menu", button, open)
            .anchor(Anchor::TopRight)
            .offset(px(GAP))
            .on_open_change(on_open_change)
            .on_key(keys);
        match content {
            Some(content) => popover.content(content).into_any_element(),
            None => popover.into_any_element(),
        }
    }

    /// The project model picker's popover: the strip and the searched model list, then
    /// a footer with the keys (or that the agent never listed its models) and its
    /// agent's own model.
    fn render_project_model_picker(
        &self,
        project: &ProjectPicker,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let picker = &project.picker;
        let (owner, harness, name) = (
            PickerOwner::Project,
            project.harness,
            project.harness.name(),
        );
        let remembered = self.remembered_models(harness);
        let searching = !picker.search.read(cx).value().trim().is_empty();
        let strip = (!searching).then(|| {
            self.render_model_strip(
                &owner,
                harness,
                &project.option,
                &project.plans,
                picker,
                None,
                false,
                cx,
            )
        });
        let empty = if project.unlisted {
            format!("Open a chat with {name} once to list its models.")
        } else {
            "No favorites or recent models yet".to_owned()
        };
        let list = self.render_model_column(
            &owner,
            harness,
            &project.option,
            &project.plans,
            picker,
            &remembered,
            &empty,
            cx,
        );
        let note = if project.unlisted {
            format!("Only saved models: open a chat with {name} once to list them all")
        } else {
            picker_keys()
        };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(color(colors.border))
            .child(picker_footnote(note, muted))
            .child(
                text_button("project-model-default", format!("{name}'s default"))
                    .ghost()
                    .selected(project.option.current.is_empty())
                    .detail(format!(
                        "New threads start on the model {name} picks itself"
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.pick_project_model(None, cx);
                        cx.notify();
                    })),
            );
        div()
            .m(gpui::rems(-0.75))
            .rounded(cx.theme().radius)
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .w(ui_rems(STRIP_WIDTH + LIST_WIDTH))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .h(ui_rems(BODY_HEIGHT))
                    .children(strip)
                    .child(list),
            )
            .child(footer)
            .into_any_element()
    }
}

/// Effort ring fill for thinking value `value` inside `option`: `None` draws a dashed
/// `auto` ring; `off` draws 0; known rungs map along the 6-step ladder, otherwise the
/// choice's position in `option.choices`.
fn effort_fraction(value: &str, option: &ChatOption) -> Option<f32> {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "auto" {
        return None;
    }
    const LADDER: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
    if let Some(step) = LADDER.iter().position(|&name| name == lower) {
        return Some(step as f32 / (LADDER.len() - 1) as f32);
    }
    let last = option.choices.len().saturating_sub(1);
    let at = option
        .choices
        .iter()
        .position(|choice| choice.value == value)
        .unwrap_or(0);
    Some(if last == 0 {
        0.0
    } else {
        at as f32 / last as f32
    })
}

/// Theme-adaptive tint for an effort level across Compi's 7-tier progression (`0 = off ..
/// 6 = max`), shared by the composer effort ring, picker header ring, and Brain slider.
fn effort_tint(fraction: Option<f32>, colors: &ThemeColors) -> Hsla {
    thinking_tier_tint(thinking_heat_tier(fraction), colors).0
}

/// Returns `(hsla, rgb)` for each of Compi's 7 thinking tiers (`0 = off .. 6 = max`),
/// shifting adaptively through the active theme's `muted -> accent -> modified -> error`.
fn thinking_tier_tint(tier: u8, colors: &ThemeColors) -> (Hsla, u32) {
    let mix = crate::color_math::blend_rgb;
    let dark = colors.is_dark();
    let rgb = match tier {
        0 => colors.muted,
        1..=3 => colors.accent,
        4 => mix(colors.accent, colors.modified, 0.58),
        5 => mix(colors.modified, colors.error, 0.44),
        _ => colors.error,
    };
    let mut c = color(rgb);
    match tier {
        0 => {}
        1 => {
            c.s = (c.s * 0.72).clamp(0.0, 1.0);
            c.l = if dark {
                (c.l - 0.04).max(0.42)
            } else {
                (c.l + 0.06).min(0.62)
            };
        }
        2 => {
            c.s = (c.s * 0.90).clamp(0.0, 1.0);
        }
        3 => {
            c.s = (c.s * 1.08).min(1.0);
        }
        4 => {
            c.s = (c.s * 1.12).min(1.0);
            if dark {
                c.l = (c.l + 0.04).min(0.76);
            }
        }
        5 => {
            c.s = (c.s * 1.18).min(1.0);
            if dark {
                c.l = (c.l + 0.05).min(0.74);
            }
        }
        _ => {
            c.s = (c.s * 1.24).min(1.0);
            if dark {
                c.l = (c.l + 0.06).min(0.72);
            }
        }
    }
    (c, rgb)
}

/// Progressive `(circle_diameter, brain_icon_size)` in pixels for each thinking tier.
fn thinking_tier_sizes(tier: u8) -> (f32, f32) {
    match tier {
        0 => (16.0, 9.0),
        1 => (18.0, 10.5),
        2 => (18.5, 11.0),
        3 => (19.5, 11.5),
        4 => (21.0, 12.5),
        5 => (22.5, 13.5),
        _ => (24.0, 14.5),
    }
}

/// Compact display label for a thinking slider stop underneath the bar.
fn short_thinking_stop_label(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "off" => "Off".to_owned(),
        "auto" => "Auto".to_owned(),
        "minimal" => "Min".to_owned(),
        "low" => "Low".to_owned(),
        "medium" => "Med".to_owned(),
        "high" => "High".to_owned(),
        "xhigh" => "XHigh".to_owned(),
        "max" => "Max".to_owned(),
        _ => name.to_owned(),
    }
}

/// Maps effort fraction into Compi's 7-step thinking tier ladder:
/// `0 = off`, `1 = auto`, `2 = minimal/low`, `3 = med`, `4 = high`, `5 = xhigh`, `6 = max`.
fn thinking_heat_tier(fraction: Option<f32>) -> u8 {
    match fraction {
        None => 1,
        Some(f) if f <= 0.01 => 0,
        Some(f) if f < 0.38 => 2,
        Some(f) if f < 0.58 => 3,
        Some(f) if f < 0.78 => 4,
        Some(f) if f < 0.95 => 5,
        Some(_) => 6,
    }
}

struct ThinkingHeatStyle {
    fill_start: Hsla,
    fill_end: Hsla,
    ring_tint: Hsla,
    tint_rgb: u32,
    sheen: f32,
    glow: Vec<gpui::BoxShadow>,
}

/// Per-level theme-adaptive gradient + breathing outer bloom across all 7 thinking tiers.
fn thinking_tier_style(tier: u8, breath: f32, colors: &ThemeColors) -> ThinkingHeatStyle {
    let dark = colors.is_dark();
    let mix = crate::color_math::blend_rgb;
    let base = colors.sunken();
    let pulse = 0.74 + 0.26 * breath;
    let glow_scale = if dark { 1.0 } else { 0.55 };
    let (ring_tint, tint_rgb) = thinking_tier_tint(tier, colors);
    let tail_rgb = match tier {
        0 => mix(base, colors.muted, 0.22),
        1 => mix(base, colors.accent, 0.22),
        2 => mix(base, colors.accent, 0.34),
        3 => mix(base, colors.accent, 0.46),
        4 => mix(base, colors.accent, 0.52),
        5 => mix(base, colors.modified, 0.54),
        _ => mix(base, colors.modified, 0.62),
    };
    match tier {
        0 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: color(mix(base, colors.muted, 0.40)),
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.08 } else { 0.16 },
            glow: Vec::new(),
        },
        1 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint.opacity(0.84),
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.12 } else { 0.20 },
            glow: vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), ring_tint.opacity(0.14 * glow_scale))
                    .blur_radius(px(6.0)),
            ],
        },
        2 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint.opacity(0.92),
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.15 } else { 0.24 },
            glow: vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), ring_tint.opacity(0.22 * glow_scale))
                    .blur_radius(px(8.0)),
            ],
        },
        3 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint,
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.19 } else { 0.28 },
            glow: vec![
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    ring_tint.opacity(0.30 * pulse * glow_scale),
                )
                .blur_radius(px(10.0 + 2.0 * breath)),
            ],
        },
        4 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint,
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.22 } else { 0.30 },
            glow: vec![
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    ring_tint.opacity(0.38 * pulse * glow_scale),
                )
                .blur_radius(px(13.0 + 2.5 * breath)),
            ],
        },
        5 => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint,
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.25 } else { 0.32 },
            glow: vec![
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    ring_tint.opacity(0.46 * pulse * glow_scale),
                )
                .blur_radius(px(16.0 + 2.5 * breath)),
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    color(colors.modified).opacity(0.28 * pulse * glow_scale),
                )
                .blur_radius(px(6.0)),
            ],
        },
        _ => ThinkingHeatStyle {
            fill_start: color(tail_rgb),
            fill_end: ring_tint,
            ring_tint,
            tint_rgb,
            sheen: if dark { 0.28 } else { 0.36 },
            glow: vec![
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    ring_tint.opacity(0.54 * pulse * glow_scale),
                )
                .blur_radius(px(20.0 + 3.0 * breath)),
                gpui::BoxShadow::new(
                    px(0.0),
                    px(0.0),
                    color(colors.modified).opacity(0.38 * pulse * glow_scale),
                )
                .blur_radius(px(7.0)),
            ],
        },
    }
}

/// The picker's keys, as its footer lists them.
fn picker_keys() -> String {
    format!(
        "↑↓ move · ←→ step · ↵ pick · {} star",
        if cfg!(target_os = "macos") {
            "⌘D"
        } else {
            "Ctrl+D"
        }
    )
}

/// A muted line at the left of a picker's footer, taking the room left.
fn picker_footnote(text: String, muted: Hsla) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .text_color(muted)
        .child(text)
}

/// The picker's shortcut as the tooltip names it.
fn picker_key_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘⇧M"
    } else {
        "Ctrl+Shift+M"
    }
}

/// Whether `key` opens the model picker: Ctrl+Shift+M (Cmd+Shift+M on macOS).
pub(super) fn opens_picker(key: &Keystroke) -> bool {
    let modifiers = &key.modifiers;
    let primary = if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    };
    key.key == "m" && primary && modifiers.shift && !modifiers.alt
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::ChatPlanLimit;

    fn choice(value: &str) -> ChatChoice {
        ChatChoice {
            value: value.into(),
            name: value.rsplit('/').next().unwrap().into(),
            description: None,
            group: None,
        }
    }

    fn option() -> ChatOption {
        ChatOption {
            id: "model".into(),
            name: "Model".into(),
            category: Some("model".into()),
            current: "openrouter/glm".into(),
            choices: vec![
                choice("amazon-bedrock/haiku"),
                choice("anthropic/opus"),
                choice("openrouter/glm"),
                choice("openai-codex/gpt"),
                choice("anthropic/sonnet"),
            ],
        }
    }

    fn shown(option: &ChatOption, layout: &PickerLayout) -> Vec<String> {
        layout
            .rows
            .iter()
            .map(|row| match row {
                PickerRow::Label { title, detail } => {
                    format!("# {title} ({})", detail.as_deref().unwrap_or_default())
                }
                PickerRow::Choice { index, id, .. } => {
                    let value = option.choices[*index].value.clone();
                    if *id { format!("{value} [id]") } else { value }
                }
            })
            .collect()
    }

    fn plans() -> [ChatPlan; 2] {
        [
            ChatPlan {
                provider: "openai-codex".into(),
                limits: Vec::new(),
            },
            ChatPlan {
                provider: "anthropic".into(),
                limits: vec![
                    ChatPlanLimit {
                        label: "5 Hour".into(),
                        left_percent: 60,
                    },
                    ChatPlanLimit {
                        label: "7 Day".into(),
                        left_percent: 80,
                    },
                ],
            },
        ]
    }

    #[test]
    fn a_projects_picker_lists_what_the_agent_listed_then_saved_models_it_lacks() {
        let listed = AgentModels {
            choices: vec![choice("anthropic/opus"), choice("openai/gpt")],
            plans: Vec::new(),
        };
        let mut remembered = ChatModels::default();
        remembered.toggle_favorite("anthropic/opus");
        remembered.toggle_favorite("google/gemini");
        remembered.picked_model("xai/grok");
        let values = |choices: Vec<ChatChoice>| -> Vec<String> {
            choices.into_iter().map(|choice| choice.value).collect()
        };
        assert_eq!(
            values(project_choices(
                Some(&listed),
                &remembered,
                Some("deepseek/r2")
            )),
            [
                "anthropic/opus",
                "openai/gpt",
                "google/gemini",
                "xai/grok",
                "deepseek/r2"
            ]
        );
        // Never listed: only what Compi remembers, named by its ID.
        let unlisted = project_choices(None, &remembered, None);
        assert_eq!(
            values(unlisted.clone()),
            ["anthropic/opus", "google/gemini", "xai/grok"]
        );
        assert_eq!(unlisted[1].name, "gemini");
        assert_eq!(choice_provider(&unlisted[1]), Some("google"));
    }

    #[test]
    fn an_omp_provider_can_be_connected_before_it_lists_models() {
        let known = |id: &str| ChatProvider {
            id: id.into(),
            name: None,
            accounts: Vec::new(),
            methods: Vec::new(),
            adds_accounts: false,
            sign_out: false,
        };
        let mut models = option();
        let registry = [known("openrouter"), known("my-gateway")];
        let tabs = strip_tabs(&models, &[], &registry);
        let gateway = PickerTab::Provider(Some("my-gateway".into()));
        assert_eq!(tabs.last(), Some(&gateway));
        assert_eq!(
            tabs.iter()
                .filter(|tab| **tab == PickerTab::Provider(Some("openrouter".into())))
                .count(),
            1
        );
        models.choices.push(choice("my-gateway/google/gemini"));
        let layout = picker_layout(
            &models,
            "",
            &[],
            &ChatModels::default(),
            &gateway,
            ChatHarness::Omp,
        );
        let first = layout.choice(0).unwrap();
        assert_eq!(models.choices[first].value, "my-gateway/google/gemini");
        assert_eq!(layout.choice(1), None);
        models.current = models.choices[first].value.clone();
        assert_eq!(
            current_model_label(&models, ChatHarness::Omp),
            "My Gateway · gemini"
        );
    }

    #[test]
    fn the_strip_lists_subscriptions_first_then_the_current_provider_then_by_name() {
        let option = option();
        let tabs = strip_tabs(&option, &plans(), &[]);
        let names: Vec<String> = tabs
            .iter()
            .map(|tab| match tab {
                PickerTab::Saved => "saved".to_owned(),
                PickerTab::Provider(provider) => provider.clone().unwrap_or_default(),
            })
            .collect();
        assert_eq!(
            names,
            [
                "saved",
                "anthropic",
                "openai-codex",
                "openrouter",
                "amazon-bedrock"
            ]
        );
        let layout = picker_layout(
            &option,
            "",
            &plans(),
            &ChatModels::default(),
            &PickerTab::Provider(Some("anthropic".into())),
            ChatHarness::Omp,
        );
        assert_eq!(
            shown(&option, &layout),
            [
                "# Anthropic (Subscription · 5 Hour: 60% left)",
                "anthropic/opus",
                "anthropic/sonnet",
            ]
        );
        // Arrow keys step through models only.
        assert_eq!(layout.choice(1), Some(4));
        assert_eq!(layout.listed(4), Some(1));
    }

    #[test]
    fn the_saved_tab_lists_favorites_then_recent_once_and_search_spans_every_provider() {
        let option = option();
        let remembered = ChatModels {
            favorites: vec!["anthropic/sonnet".into(), "gone/model".into()],
            recents: vec![
                "anthropic/sonnet".into(),
                "openrouter/glm".into(),
                "amazon-bedrock/haiku".into(),
            ],
            ..ChatModels::default()
        };
        assert_eq!(opening_tab(&option, &remembered), PickerTab::Saved);
        let layout = picker_layout(
            &option,
            "",
            &[],
            &remembered,
            &PickerTab::Saved,
            ChatHarness::Omp,
        );
        assert_eq!(
            shown(&option, &layout),
            [
                "# Favorites ()",
                "anthropic/sonnet",
                "# Recent ()",
                "openrouter/glm",
                "amazon-bedrock/haiku",
            ]
        );
        // A search ignores the tab and lists matches in the strip's order, unlabelled
        // ("o" is in every provider's name).
        let layout = picker_layout(
            &option,
            "o",
            &plans(),
            &remembered,
            &PickerTab::Saved,
            ChatHarness::Omp,
        );
        assert_eq!(
            shown(&option, &layout),
            [
                "anthropic/opus",
                "anthropic/sonnet",
                "openai-codex/gpt",
                "openrouter/glm",
                "amazon-bedrock/haiku",
            ]
        );
        // With nothing saved, the picker opens on the current model's provider.
        assert_eq!(
            opening_tab(&option, &ChatModels::default()),
            PickerTab::Provider(Some("openrouter".into()))
        );
    }

    #[test]
    fn models_sharing_a_name_show_their_ids() {
        let mut option = option();
        option.choices.push(ChatChoice {
            name: "opus".into(),
            ..choice("anthropic/opus-20250929")
        });
        let layout = picker_layout(
            &option,
            "",
            &[],
            &ChatModels::default(),
            &PickerTab::Provider(Some("anthropic".into())),
            ChatHarness::Omp,
        );
        assert_eq!(
            shown(&option, &layout),
            [
                "# Anthropic ()",
                "anthropic/opus [id]",
                "anthropic/sonnet",
                "anthropic/opus-20250929 [id]",
            ]
        );
        assert_eq!(choice_id(&option.choices[5]), "opus-20250929");
    }

    #[test]
    fn openrouter_models_keep_their_makers_in_ids_and_say_their_provider_when_shared() {
        let mut option = option();
        option.choices.extend([
            choice("openrouter/anthropic/opus"),
            choice("openrouter/~anthropic/opus"),
        ]);
        assert_eq!(choice_id(&option.choices[5]), "anthropic/opus");
        assert_eq!(choice_id(&option.choices[6]), "~anthropic/opus");
        assert_eq!(choice_id(&choice("opus")), "opus");
        // Two OpenRouter models of one name tell apart by their IDs.
        let layout = picker_layout(
            &option,
            "",
            &[],
            &ChatModels::default(),
            &PickerTab::Provider(Some("openrouter".into())),
            ChatHarness::Omp,
        );
        assert_eq!(
            shown(&option, &layout),
            [
                "# OpenRouter ()",
                "openrouter/glm",
                "openrouter/anthropic/opus [id]",
                "openrouter/~anthropic/opus [id]",
            ]
        );
        assert_eq!(
            current_model_label(&option, ChatHarness::Omp),
            "OpenRouter · glm"
        );
        option.current = "openrouter/anthropic/opus".into();
        assert_eq!(
            current_model_label(&option, ChatHarness::Omp),
            "OpenRouter · opus"
        );
        assert_eq!(
            current_model_label(&option, ChatHarness::OpenCode),
            "opus · OpenRouter"
        );
        option.current = "anthropic/sonnet".into();
        assert_eq!(
            current_model_label(&option, ChatHarness::Omp),
            "Anthropic · sonnet"
        );
    }

    #[test]
    fn picking_a_model_leads_the_recent_and_stars_toggle() {
        let mut models = ChatModels::default();
        for value in ["a", "b", "c", "d", "e", "f", "b"] {
            models.picked_model(value);
        }
        assert_eq!(models.recents, ["b", "f", "e", "d", "c"]);
        assert_eq!(models.picks.model.as_deref(), Some("b"));
        models.toggle_favorite("a");
        models.toggle_favorite("c");
        models.toggle_favorite("a");
        assert_eq!(models.favorites, ["c"]);
    }

    #[test]
    fn claude_codes_models_name_no_provider_and_list_under_it() {
        let named = |value: &str, name: &str| ChatChoice {
            name: name.into(),
            ..choice(value)
        };
        let option = ChatOption {
            current: "default".into(),
            choices: vec![
                named("default", "Default (recommended)"),
                named("opus", "Opus"),
                named("haiku", "Haiku"),
            ],
            ..option()
        };
        let claude = ChatHarness::Claude;
        // One provider, the harness's own, with no plan to hover.
        assert_eq!(
            strip_tabs(&option, &[], &[]),
            [PickerTab::Saved, PickerTab::Provider(None)]
        );
        assert_eq!(
            opening_tab(&option, &ChatModels::default()),
            PickerTab::Provider(None)
        );
        let layout = picker_layout(
            &option,
            "",
            &[],
            &ChatModels::default(),
            &PickerTab::Provider(None),
            claude,
        );
        assert_eq!(
            shown(&option, &layout),
            ["# Claude Code ()", "default", "opus", "haiku"]
        );
        // OMP's models without a provider stay Other.
        assert_eq!(provider_title(None, ChatHarness::Omp), "Other");
        // Search, favorites and recents work on the bare IDs.
        let layout = picker_layout(
            &option,
            "opus",
            &[],
            &ChatModels::default(),
            &PickerTab::Saved,
            claude,
        );
        assert_eq!(shown(&option, &layout), ["opus"]);
        let mut remembered = ChatModels::default();
        remembered.picked_model("haiku");
        remembered.toggle_favorite("opus");
        let layout = picker_layout(&option, "", &[], &remembered, &PickerTab::Saved, claude);
        assert_eq!(
            shown(&option, &layout),
            ["# Favorites ()", "opus", "# Recent ()", "haiku"]
        );
        // Every model wears Claude's mark, named or not.
        assert!(
            option
                .choices
                .iter()
                .all(|choice| model_mark(choice, claude) == Some("models/claude.svg"))
        );
        assert_eq!(model_mark(&option.choices[0], ChatHarness::Omp), None);
        // Codex's own models wear OpenAI's mark, named for it or not.
        for choice in [named("gpt-5.5", "GPT-5.5"), named("custom", "Custom")] {
            assert_eq!(
                model_mark(&choice, ChatHarness::Codex),
                Some("models/openai.svg")
            );
        }
        assert_eq!(provider_title(None, ChatHarness::Codex), "Codex");
    }

    #[test]
    fn permissions_name_each_harness_own_modes() {
        let (omp, claude) = (ChatHarness::Omp, ChatHarness::Claude);
        assert_eq!(
            approval_face(ChatApproval::Harness, omp).1,
            "OMP's own setting"
        );
        assert_eq!(
            approval_face(ChatApproval::Harness, claude).1,
            "Same as Claude Code"
        );
        for (mode, name) in [
            ("default", "Ask before anything"),
            ("acceptEdits", "Edits allowed"),
            ("plan", "Plan"),
            ("bypassPermissions", "Full access"),
            ("dontAsk", "Same as Claude Code"),
        ] {
            assert_eq!(approval_mode_face(claude, mode).1, name, "{mode}");
        }
        assert_eq!(approval_mode_face(omp, "write").1, "Edits allowed");
        assert_eq!(
            approval_mode_face(omp, "always-ask-cached"),
            (IconName::ShieldCheck, "Ask once per tool")
        );
        assert_eq!(
            approval_mode_face(omp, "acceptEdits").1,
            "OMP's own setting"
        );
        let codex = ChatHarness::Codex;
        assert_eq!(
            approval_face(ChatApproval::Harness, codex).1,
            "Same as Codex"
        );
        for (mode, face) in [
            (
                "untrusted/read-only",
                (IconName::ShieldCheck, "Ask before anything"),
            ),
            (
                "on-request/workspace-write",
                (IconName::ShieldHalf, "Edits allowed"),
            ),
            (
                "never/danger-full-access",
                (IconName::ShieldOff, "Full access"),
            ),
            ("on-request/read-only", (IconName::ShieldCheck, "Read only")),
            (
                "on-request/danger-full-access",
                (IconName::ShieldOff, "Full access"),
            ),
            (
                "granular/workspace-write",
                (IconName::Shield, "Same as Codex"),
            ),
        ] {
            assert_eq!(approval_mode_face(codex, mode), face, "{mode}");
        }
        assert_eq!(
            approval_shown(ChatApproval::Harness, claude, Some("plan")).1,
            "Plan"
        );
        assert_eq!(
            approval_shown(ChatApproval::Yolo, claude, Some("plan")).1,
            "Full access"
        );
    }

    #[test]
    fn the_shield_shows_only_for_permissions_other_than_the_normal_ones() {
        for default in crate::config::CHAT_APPROVALS {
            // A chat that never picked follows the normal setting: no shield.
            assert!(!approval_differs(None, default));
            for chosen in crate::config::CHAT_APPROVALS {
                assert_eq!(approval_differs(Some(chosen), default), chosen != default);
            }
        }
    }

    #[test]
    fn composer_anchored_picker_rises_drops_and_stays_inside_window() {
        // Active chat with composer near the bottom: rises directly above composer.
        let above = place_picker_beside_composer(
            1610.0,
            1000.0,
            1.0,
            Some((120.0, 860.0, 560.0, 96.0)),
            true,
            true,
            2,
        );
        assert_eq!(above.side, PickerSide::Above);
        assert_eq!(above.left, 120.0);
        assert!((above.top + above.height - (860.0 - 8.0)).abs() < 1.0);
        assert!(above.top >= CHROME_HEIGHT + 8.0);

        // Draft composer sitting high in the window with more room below than above: drops below.
        let below = place_picker_beside_composer(
            1610.0,
            760.0,
            1.0,
            Some((120.0, 260.0, 560.0, 96.0)),
            true,
            true,
            2,
        );
        assert_eq!(below.side, PickerSide::Below);
        assert!((below.top - (260.0 + 96.0 + 8.0)).abs() < 1.0);
        assert!(below.top + below.height <= 760.0 - 8.0);

        // Narrow window: clamps horizontally inside window and switches to compact strip.
        let narrow = place_picker_beside_composer(
            420.0,
            520.0,
            1.0,
            Some((40.0, 380.0, 340.0, 96.0)),
            true,
            true,
            2,
        );
        assert!(narrow.left >= 8.0);
        assert!(narrow.left + narrow.width <= 420.0 - 8.0);
        assert!(narrow.compact_strip);
        assert!(narrow.top >= CHROME_HEIGHT + 8.0);
        assert!(narrow.top + narrow.height <= 380.0 - 8.0);
        assert!(narrow.footer_height >= 2.0 * HEIGHT_SEGMENTED);
    }

    #[test]
    fn thinking_fader_snaps_ratios_cleanly_to_detents() {
        assert_eq!(slider_step_for_ratio(-0.5, 7), 0);
        assert_eq!(slider_step_for_ratio(0.0, 7), 0);
        assert_eq!(slider_step_for_ratio(0.5, 7), 3);
        assert_eq!(slider_step_for_ratio(1.0, 7), 6);
        assert_eq!(slider_step_for_ratio(1.4, 7), 6);
        assert_eq!(slider_step_for_ratio(0.7, 1), 0);
    }

    #[test]
    fn thinking_stop_labels_stay_compact() {
        assert_eq!(short_thinking_stop_label("medium"), "Med");
        assert_eq!(short_thinking_stop_label("xhigh"), "XHigh");
        assert_eq!(short_thinking_stop_label("minimal"), "Min");
        assert_eq!(short_thinking_stop_label("Off"), "Off");
    }

    #[test]
    fn thinking_tiers_grow_monotonically_in_size() {
        let mut prev_circle = 0.0;
        let mut prev_brain = 0.0;
        for tier in 0..=6 {
            let (circle, brain) = thinking_tier_sizes(tier);
            assert!(circle > prev_circle, "tier {tier} circle should grow");
            assert!(brain > prev_brain, "tier {tier} brain should grow");
            prev_circle = circle;
            prev_brain = brain;
        }
    }
}
