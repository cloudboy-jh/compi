//! Settings' previews: the box under a section's heading that draws what the section's
//! settings do now (a window for General, a conversation for Chat, an alert for
//! Notifications) above a caption saying it in words. Each render reads the live
//! configuration, so a changed dropdown shows at once; nothing here animates or asks for
//! another frame.
use super::chat::{SECONDARY_KEY, harness_mark};
use super::notifications::{SYSTEM_NAME, channels};
use super::*;
use crate::config::{
    ChatEnter, ChatOpen, ChatWorktreeMode, NewTab, NotificationDelivery, NotificationSound,
};
use crate::gui::controls::IconName;
use compi_protocol::chat::ChatHarness;
use compi_protocol::program_status::ProgramState;
use compi_protocol::{SettingsSection, WindowsShell};
use gpui::{HighlightStyle, StyledText, img};

/// Padding around a preview's drawing.
const STAGE_PADDING: f32 = 14.0;
/// The corner radius of the frame, and of the panes and boxes drawn in it.
const PREVIEW_RADIUS: f32 = 8.0;
/// The gap between drawn tabs, panes and alerts.
const PREVIEW_GAP: f32 = 8.0;
/// The height of a drawn tab.
const TAB_HEIGHT: f32 = 26.0;
/// The height of General's drawn panes under the tabs.
const PANE_HEIGHT: f32 = 118.0;
/// The side of an agent's mark in a drawn tab or bubble.
const MARK_SIZE: f32 = 14.0;
/// The side of a drawn message's avatar.
const AVATAR_SIZE: f32 = 20.0;
/// The width of a drawn alert, as `render_toasts` draws a toast.
const ALERT_WIDTH: f32 = 300.0;
/// The folder the drawn terminals and threads are in.
const WINDOWS_FOLDER: &str = r"C:\Users\you\project";
const UNIX_FOLDER: &str = "~/project";

/// The user's initial on the drawn conversation's avatar.
static USER_INITIAL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    ["USERNAME", "USER"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find_map(|name| name.chars().next())
        .map_or_else(|| "Y".into(), |initial| initial.to_uppercase().collect())
});

/// The shell a drawn terminal runs.
#[derive(Clone, Copy)]
enum DrawnShell {
    PowerShell,
    Wsl,
    /// macOS's own shell.
    Unix,
}

impl DrawnShell {
    /// Its program, as a tab names it.
    fn program(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Wsl => "bash",
            Self::Unix => "zsh",
        }
    }

    /// The drawn project folder, as the shell writes it.
    fn folder(self) -> &'static str {
        match self {
            Self::PowerShell => WINDOWS_FOLDER,
            Self::Wsl | Self::Unix => UNIX_FOLDER,
        }
    }
}

/// How a drawn tab looks.
#[derive(Clone, Copy)]
enum TabLook {
    /// The tab the window shows.
    Current,
    /// A tab in the background.
    Other,
    /// The tab + would open.
    New,
}

/// Text in runs of their own color and weight, laid out and wrapped as one paragraph.
#[derive(Default)]
struct Runs {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

impl Runs {
    /// Appends `text` in `style`.
    fn push(&mut self, text: &str, style: HighlightStyle) {
        let start = self.text.len();
        self.text.push_str(text);
        if style != HighlightStyle::default() {
            self.highlights.push((start..self.text.len(), style));
        }
    }

    /// Appends `text` in `tint`.
    fn tinted(&mut self, text: &str, tint: Hsla) {
        self.push(
            text,
            HighlightStyle {
                color: Some(tint),
                ..Default::default()
            },
        );
    }

    /// Appends `text` in the element's own color.
    fn plain(&mut self, text: &str) {
        self.push(text, HighlightStyle::default());
    }

    fn into_text(self) -> StyledText {
        StyledText::new(self.text).with_highlights(self.highlights)
    }
}

/// A preview's caption: muted words, with the values the settings chose in the text color.
struct Caption {
    runs: Runs,
    value: HighlightStyle,
    separator: Hsla,
}

impl Caption {
    fn new(colors: &ThemeColors) -> Self {
        Self {
            runs: Runs::default(),
            value: HighlightStyle {
                color: Some(color(modal_text_color(colors.foreground, colors))),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            },
            separator: color(modal_text_color(colors.muted, colors)).opacity(0.6),
        }
    }

    fn text(mut self, text: &str) -> Self {
        self.runs.plain(text);
        self
    }

    /// A value from the settings.
    fn value(mut self, text: &str) -> Self {
        let style = self.value;
        self.runs.push(text, style);
        self
    }

    /// A dot between two clauses.
    fn separator(mut self) -> Self {
        let tint = self.separator;
        self.runs.tinted("  ·  ", tint);
        self
    }
}

/// The preview's backdrop: the app background a shade darker, so the drawing sits below
/// the cards around it.
fn stage_color(colors: &ThemeColors) -> Hsla {
    let background = colors.background & 0x00ff_ffff;
    let dark = relative_luminance(background) < 0.2;
    color(blend_rgb(background, 0, if dark { 0.25 } else { 0.04 }))
}

/// An agent's mark, `size` pixels square.
fn agent_mark(agent: ChatHarness, size: f32) -> impl IntoElement {
    img(harness_mark(agent)).flex_none().size(ui_rems(size))
}

impl CompiApp {
    /// The box under a section's heading showing what its settings do now; None for
    /// sections without one. `compact` (a narrow pane) stacks the drawing and leaves out
    /// its secondary parts.
    pub(super) fn render_settings_preview(
        &self,
        section: SettingsSection,
        compact: bool,
    ) -> Option<AnyElement> {
        let (stage, caption) = match section {
            SettingsSection::General => self.general_preview(compact),
            SettingsSection::Chat => self.chat_preview(),
            SettingsSection::Notifications => self.notifications_preview(compact),
            _ => return None,
        };
        let colors = *self.colors();
        Some(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(ui_rems(PREVIEW_RADIUS))
                .border_1()
                .border_color(color(colors.border))
                .bg(stage_color(&colors))
                .child(stage)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(ui_rems(STAGE_PADDING))
                        .py(ui_rems(9.0))
                        .rounded_b(ui_rems(PREVIEW_RADIUS - 1.0))
                        .border_t_1()
                        .border_color(color(colors.border))
                        .bg(color(colors.surface))
                        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                        .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                        .text_color(color(modal_text_color(colors.muted, &colors)))
                        .child(caption.runs.into_text()),
                )
                .into_any_element(),
        )
    }

    /// General: a window whose tab strip ends in the tab + would open, over the current
    /// terminal and the new tab's pane (only the new one when `compact`).
    fn general_preview(&self, compact: bool) -> (Div, Caption) {
        let colors = *self.colors();
        let foreground = color(colors.foreground);
        let muted = color(modal_text_color(colors.muted, &colors));
        let accent = color(colors.accent);
        let new_tab = self.config.new_tab.unwrap_or_default();
        let agent = self.config.chat_agent;
        let windows_shell = cfg!(windows)
            .then(|| self.config.launch.as_ref().ok())
            .flatten()
            .map(|launch| launch.profile.windows_shell);
        let shell = match windows_shell {
            _ if !cfg!(windows) => DrawnShell::Unix,
            Some(WindowsShell::Wsl) => DrawnShell::Wsl,
            _ => DrawnShell::PowerShell,
        };

        let current = self
            .drawn_tab(TabLook::Current)
            .child(controls::glyph(IconName::SquareTerminal, muted))
            .child(format!("project · {}", shell.program()));
        let new = match new_tab {
            NewTab::Chat => self
                .drawn_tab(TabLook::New)
                .child(controls::glyph(IconName::MessageSquare, foreground))
                .child("New thread ·")
                .child(agent_mark(agent, MARK_SIZE))
                .child(agent.name()),
            NewTab::Terminal => self
                .drawn_tab(TabLook::New)
                .child(controls::glyph(IconName::SquareTerminal, foreground))
                .child("New terminal"),
        };
        let plus = div()
            .flex_none()
            .size(ui_rems(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(6.0))
            .bg(accent.opacity(0.15))
            .child(controls::glyph(IconName::Plus, accent));
        let strip = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(ui_rems(6.0))
            .overflow_hidden()
            .child(current)
            .when(!compact, |strip| {
                strip.child(self.drawn_tab(TabLook::Other).child("notes"))
            })
            .child(new)
            .child(plus);
        let new_pane = match new_tab {
            NewTab::Chat => self.drawn_thread(agent),
            NewTab::Terminal => self.drawn_terminal(shell),
        };
        let panes = div()
            .flex()
            .gap(ui_rems(PREVIEW_GAP))
            .h(ui_rems(PANE_HEIGHT))
            .when(!compact, |panes| panes.child(self.drawn_terminal(shell)))
            .child(new_pane);
        let stage = div()
            .px(ui_rems(STAGE_PADDING))
            .pt(ui_rems(STAGE_PADDING))
            .flex()
            .flex_col()
            .gap(ui_rems(PREVIEW_GAP))
            .child(strip)
            .child(panes);

        let caption = Caption::new(&colors).value("+").text(" opens ");
        let caption = match new_tab {
            NewTab::Chat => caption.text("a chat with ").value(agent.name()),
            NewTab::Terminal => caption.value("a terminal"),
        };
        let caption = match windows_shell {
            None => caption,
            Some(windows_shell) => {
                let caption = caption.separator().text("terminals start in ");
                match windows_shell {
                    WindowsShell::Automatic => caption
                        .value("PowerShell")
                        .text(" here, ")
                        .value("WSL")
                        .text(" in Linux folders"),
                    WindowsShell::PowerShell => caption.value("PowerShell"),
                    WindowsShell::Wsl => caption.value("WSL"),
                }
            }
        };
        (stage, caption)
    }

    /// Chat: a turn at work, with a message typed into the composer and what Enter and
    /// the other key do with it.
    fn chat_preview(&self) -> (Div, Caption) {
        let colors = *self.colors();
        let foreground = color(colors.foreground);
        let muted = color(modal_text_color(colors.muted, &colors));
        let accent = color(colors.accent);
        let border = color(colors.border);
        let agent = self.config.chat_agent;

        let message = |avatar: AnyElement, body: Div| {
            div()
                .flex()
                .items_start()
                .gap(ui_rems(10.0))
                .child(avatar)
                .child(body)
        };
        let user = div()
            .flex_none()
            .size(ui_rems(AVATAR_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui_rems(5.0))
            .bg(color(colors.surface_hover))
            .text_color(foreground)
            .text_size(ui_rems(10.0))
            .font_weight(FontWeight::BOLD)
            .child(USER_INITIAL.as_str())
            .into_any_element();
        let mut tool = Runs::default();
        tool.plain("edit settings.rs  ");
        tool.tinted("+18", color(colors.added));
        tool.plain(" ");
        tool.tinted("−7", color(colors.removed));
        let work = div()
            .flex()
            .flex_col()
            .gap(ui_rems(6.0))
            .child(
                div()
                    .h(ui_rems(AVATAR_SIZE))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(muted)
                    .child(controls::spinner_still(self.config.spinner, accent, 12.0))
                    .child("Working · 42s"),
            )
            .child(
                div().flex().child(
                    div()
                        .flex_none()
                        .px(ui_rems(8.0))
                        .py(ui_rems(3.0))
                        .rounded(ui_rems(6.0))
                        .border_1()
                        .border_color(border)
                        .whitespace_nowrap()
                        .font(self.typography.font.clone())
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child(tool.into_text()),
                ),
            );

        let ((verb, rest), (other_verb, other_rest)) = match self.config.chat_enter {
            ChatEnter::Steer => (("steers", " into this turn"), ("queues", " it for after")),
            ChatEnter::Queue => (("queues", " it for after"), ("steers", " into this turn")),
        };
        let key = |key: &'static str| {
            div()
                .flex_none()
                .px(ui_rems(5.0))
                .rounded(ui_rems(4.0))
                .border_1()
                .border_color(border)
                .text_size(ui_rems(11.0))
                .line_height(ui_rems(16.0))
                .text_color(foreground)
                .child(key)
        };
        let hint = |cap: Div, text: StyledText| {
            div()
                .flex()
                .items_center()
                .gap(ui_rems(4.0))
                .whitespace_nowrap()
                .child(cap)
                .child(text)
        };
        let mut enter = Runs::default();
        enter.tinted(verb, accent);
        enter.plain(rest);
        let mut other = Runs::default();
        other.plain(other_verb);
        other.plain(other_rest);
        let composer = div()
            .mt(ui_rems(2.0))
            .flex()
            .flex_col()
            .gap(ui_rems(8.0))
            .px(ui_rems(12.0))
            .py(ui_rems(10.0))
            .rounded(ui_rems(10.0))
            .border_1()
            .border_color(accent)
            .bg(accent.opacity(0.06))
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_color(foreground)
                    .child("also keep the dropdowns aligned")
                    .child(
                        div()
                            .flex_none()
                            .ml(ui_rems(1.0))
                            .w(ui_rems(1.0))
                            .h(ui_rems(14.0))
                            .bg(accent),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(ui_rems(14.0))
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(hint(key("Enter"), enter.into_text()))
                    .child(hint(key(SECONDARY_KEY), other.into_text())),
            );
        let stage = div()
            .px(ui_rems(18.0))
            .pt(ui_rems(16.0))
            .pb(ui_rems(STAGE_PADDING))
            .flex()
            .flex_col()
            .gap(ui_rems(10.0))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
            .text_color(foreground)
            .child(message(
                user,
                div()
                    .min_w_0()
                    .line_height(ui_rems(AVATAR_SIZE))
                    .child("Fix the settings row spacing"),
            ))
            .child(message(
                agent_mark(agent, AVATAR_SIZE).into_any_element(),
                work,
            ))
            .child(composer);

        let open = match self.config.chat_open {
            ChatOpen::InPlace => "in place of the shell",
            ChatOpen::Beside => "beside the terminal",
        };
        let caption = Caption::new(&colors).text("Chats open ").value(open);
        let caption = caption
            .separator()
            .text("new threads in Git repos start in ");
        let caption = match self.config.chat_worktree {
            ChatWorktreeMode::Local => caption.text("the ").value("local checkout"),
            ChatWorktreeMode::Worktree => caption.value("a new worktree"),
        };
        (stage, caption)
    }

    /// Notifications: a background tab whose program needs the user, with its status
    /// glyph when tabs show status, and the alert it raises where alerts go: a Compi toast,
    /// the system's notification, or both.
    fn notifications_preview(&self, compact: bool) -> (Div, Caption) {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let settings = self.config.notifications;
        // The event the drawing shows: the first one that notifies.
        let event = if settings.attention {
            Some(ProgramState::Blocked)
        } else if settings.finished {
            Some(ProgramState::Done)
        } else {
            None
        };
        let state = event.unwrap_or(ProgramState::Blocked);
        let (icon, title, message) = match state {
            ProgramState::Done => (
                IconName::CircleCheck,
                "npm test finished",
                "42 tests passed",
            ),
            _ => (
                IconName::CircleAlert,
                "npm test needs permission",
                "Approve running the tests?",
            ),
        };
        let tint = color(self.program_state_color(state));

        let strip = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(ui_rems(6.0))
            .child(
                self.drawn_tab(TabLook::Current)
                    .child(controls::glyph(IconName::SquareTerminal, muted))
                    .child("project"),
            )
            .child(
                self.drawn_tab(TabLook::Other)
                    .child(controls::glyph(IconName::SquareTerminal, muted))
                    .child("npm test")
                    .when(self.config.program_status.tabs, |tab| {
                        tab.child(controls::glyph(icon, tint))
                    }),
            );
        let (in_app, system) = channels(settings.delivery, true);
        let alerts = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(ui_rems(PREVIEW_GAP))
            .when(!compact, |alerts| alerts.items_end())
            .when(event.is_some() && in_app, |alerts| {
                alerts.child(self.drawn_toast(icon, tint, title, message))
            })
            .when(event.is_some() && system, |alerts| {
                alerts.child(self.drawn_system_notification(title, message))
            });
        let stage = div()
            .p(ui_rems(STAGE_PADDING))
            .flex()
            .gap(ui_rems(2.0 * PREVIEW_GAP))
            .map(|stage| {
                if compact {
                    stage.flex_col()
                } else {
                    stage.items_start().justify_between()
                }
            })
            .child(strip)
            .child(alerts);

        let caption = Caption::new(&colors);
        let caption = match (settings.attention, settings.finished) {
            (false, false) => return (stage, caption.value("No events").text(" notify")),
            (true, false) => caption.text("Alerts when a program ").value("needs you"),
            (false, true) => caption.text("Alerts when a program ").value("finishes"),
            (true, true) => caption
                .text("Alerts when a program ")
                .value("needs you")
                .text(" or ")
                .value("finishes"),
        };
        let caption = caption.separator();
        let system_name = format!("from {SYSTEM_NAME}");
        let caption = match settings.delivery {
            NotificationDelivery::Automatic => caption
                .value("in Compi")
                .text(" while it's active, ")
                .value(&system_name)
                .text(" otherwise"),
            NotificationDelivery::InApp => caption.value("only in Compi"),
            NotificationDelivery::Os => caption.text("only ").value(&system_name),
            NotificationDelivery::Both => {
                caption.value("in Compi").text(" and ").value(&system_name)
            }
        };
        let caption = caption.separator();
        let caption = match settings.sound {
            NotificationSound::Off => caption.value("silent"),
            NotificationSound::Compi => caption.text("with ").value("Compi's own sounds"),
            sound => caption
                .text("with the ")
                .value(sound.on_this_system().label())
                .text(" sound"),
        };
        (stage, caption)
    }

    /// A tab chip in a preview's window; its icon and label are its children.
    fn drawn_tab(&self, look: TabLook) -> Div {
        let colors = *self.colors();
        let accent = color(colors.accent);
        let tab = div()
            .flex_none()
            .h(ui_rems(TAB_HEIGHT))
            .px(ui_rems(10.0))
            .flex()
            .items_center()
            .gap(ui_rems(6.0))
            .rounded(ui_rems(6.0))
            .border_1()
            .whitespace_nowrap()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE));
        match look {
            TabLook::Current => tab
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .text_color(color(colors.foreground)),
            TabLook::Other => tab
                .border_color(color(colors.border).opacity(0.0))
                .text_color(color(modal_text_color(colors.muted, &colors))),
            TabLook::New => tab
                .border_dashed()
                .border_color(accent)
                .bg(accent.opacity(0.08))
                .text_color(color(colors.foreground)),
        }
    }

    /// A pane in General's drawn window on `background`, open at the bottom where the
    /// window goes on; its contents are its children.
    fn drawn_pane(&self, background: Hsla) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(ui_rems(6.0))
            .px(ui_rems(12.0))
            .py(ui_rems(10.0))
            .rounded_t(ui_rems(PREVIEW_RADIUS))
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(color(self.colors().border))
            .bg(background)
    }

    /// A drawn pane's heading: where it is, small and faint.
    fn drawn_pane_heading(text: impl Into<SharedString>, tint: Hsla) -> Div {
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_size(ui_rems(11.0))
            .line_height(ui_rems(14.0))
            .text_color(tint)
            .child(text.into())
    }

    /// A terminal running `shell` in the project folder: its prompt in the terminal's font
    /// and colors, and the block cursor.
    fn drawn_terminal(&self, shell: DrawnShell) -> Div {
        let palette = self.terminal_theme.terminal();
        let foreground = color(palette.foreground);
        let (green, blue) = (color(palette.ansi[2]), color(palette.ansi[4]));
        let mut prompt = Runs::default();
        match shell {
            DrawnShell::PowerShell => {
                prompt.tinted("PS", blue);
                prompt.plain(&format!(" {WINDOWS_FOLDER}>"));
            }
            DrawnShell::Wsl | DrawnShell::Unix => {
                let host = match shell {
                    DrawnShell::Wsl => "you@ubuntu",
                    _ => "you@host",
                };
                prompt.tinted(host, green);
                prompt.plain(":");
                prompt.tinted(UNIX_FOLDER, blue);
                prompt.plain("$");
            }
        }
        self.drawn_pane(color(palette.background & 0x00ff_ffff))
            .text_color(foreground)
            .child(Self::drawn_pane_heading(
                shell.folder(),
                foreground.opacity(0.5),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(ui_rems(7.0))
                    .whitespace_nowrap()
                    .font(self.typography.font.clone())
                    .text_size(ui_rems(12.0))
                    .line_height(ui_rems(18.0))
                    .child(prompt.into_text())
                    .child(
                        div()
                            .flex_none()
                            .w(ui_rems(7.0))
                            .h(ui_rems(14.0))
                            .bg(color(palette.cursor)),
                    ),
            )
    }

    /// A new thread with `agent`: the agent ready, over an empty message box.
    fn drawn_thread(&self, agent: ChatHarness) -> Div {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let border = color(colors.border);
        self.drawn_pane(material_color(colors.background, 1.0))
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .child(Self::drawn_pane_heading(
                format!("New thread · {UNIX_FOLDER}"),
                muted,
            ))
            .child(
                div().flex().child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(ui_rems(6.0))
                        .px(ui_rems(9.0))
                        .py(ui_rems(4.0))
                        .rounded(ui_rems(PREVIEW_RADIUS))
                        .border_1()
                        .border_color(border)
                        .bg(color(colors.surface))
                        .text_color(color(colors.foreground))
                        .whitespace_nowrap()
                        .child(agent_mark(agent, MARK_SIZE))
                        .child(format!("{} is ready", agent.name())),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(ui_rems(9.0))
                    .py(ui_rems(5.0))
                    .rounded(ui_rems(PREVIEW_RADIUS))
                    .border_1()
                    .border_color(border)
                    .text_color(muted)
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!("Message {}…", agent.name())),
                    )
                    .child(controls::glyph(IconName::CornerDownLeft, muted)),
            )
    }

    /// A Compi toast as `render_toasts` draws one, for a tab named "npm test".
    fn drawn_toast(
        &self,
        icon: IconName,
        tint: Hsla,
        title: &'static str,
        message: &'static str,
    ) -> Div {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .w(ui_rems(ALERT_WIDTH))
            .max_w_full()
            .p_3()
            .flex()
            .items_start()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.surface))
            .shadow_lg()
            .text_color(color(colors.foreground))
            .child(
                gpui_component::Icon::new(icon)
                    .size(ui_rems(16.0))
                    .text_color(tint),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(ui_rems(2.0))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                            .text_color(muted)
                            .child(message),
                    )
                    .child(
                        div()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(muted)
                            .child("npm test"),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px_1()
                    .child(chrome_icon(ChromeIcon::Close, color(colors.muted))),
            )
    }

    /// The system's notification of the same event: Compi's name above the title, the
    /// message and the tab.
    fn drawn_system_notification(&self, title: &'static str, message: &'static str) -> Div {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .w(ui_rems(ALERT_WIDTH))
            .max_w_full()
            .p_3()
            .flex()
            .flex_col()
            .gap(ui_rems(2.0))
            .rounded(ui_rems(PREVIEW_RADIUS))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.surface_hover))
            .shadow_lg()
            .text_color(color(colors.foreground))
            .child(
                div()
                    .mb(ui_rems(4.0))
                    .flex()
                    .items_center()
                    .gap(ui_rems(6.0))
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(controls::glyph(IconName::Bell, muted))
                    .child("Compi"),
            )
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .children([message, "npm test"].map(|line| {
                div()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .line_height(ui_rems(UI_SMALL_LINE_HEIGHT))
                    .text_color(muted)
                    .child(line)
            }))
    }
}
