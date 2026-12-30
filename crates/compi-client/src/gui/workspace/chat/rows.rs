//! The transcript's rows: one per entry. Messages are Markdown views; a thought is a dim
//! line that unfolds to its text; a tool call is a line that unfolds, with its edits as
//! inline diffs, its sub-agents as a line each, and the permission it waits on drawn on
//! it.
use super::*;
use crate::diff::{self, FileDiff, LineKind, Side, Whitespace};
use crate::gui::language_icons::LanguageIcon;
use crate::gui::workspace::content::{LanguageHint, language_for, language_icon};
use crate::gui::workspace::diff_view::line_styles;
use compi_protocol::chat::{ChatAgent, ChatChange, ChatDiff, ChatTool, ChatToolStatus};
use gpui::{AnimationExt as _, HighlightStyle, StyledText};
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_component::input::Rope;
use gpui_component::text::TextViewStyle;
use gpui_component::theme::Theme;
use std::cell::RefCell;

mod mermaid;

/// An edit is unfolded at first while it changes at most this many lines.
const SMALL_EDIT_LINES: u32 = 30;
/// Diff lines a card draws at most; Open in diff shows the rest.
const MAX_DIFF_LINES: usize = 400;
/// How tall a tool's input or output gets before it scrolls.
const TOOL_TEXT_MAX_HEIGHT: f32 = 240.0;
/// Lines of a tool's output that show until the reader asks for all of it: its last.
const TOOL_OUTPUT_TAIL_LINES: usize = 12;
/// Characters of a failed call's error its line keeps; the line ends in `…` well before.
const FAILURE_CHARS: usize = 300;
/// Gap under a row, and under a tool card followed by another.
const ROW_GAP: f32 = 12.0;
const PACKED_GAP: f32 = 2.0;
/// How long a code block's Copy button shows its check after a copy.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_secs(2);
/// Where a message's code starts in its block: under the language and Copy button in
/// the block's corner, which sit 8 px down and are 20 px tall.
const CODE_CORNER_HEIGHT: f32 = 30.0;
/// Widest a card that waits on the reader (a permission, a question, a sign-in) gets in
/// a wide pane: its question, subject and answers stay together in one reading span.
pub(super) const CARD_MAX_WIDTH: f32 = 720.0;
/// Steps an open sub-agent lists until the reader asks for the earlier ones: its latest.
const LATEST_AGENT_STEPS: usize = 10;
/// A sub-agent's task shows this many of its lines and characters until the reader asks
/// for all of it.
const TASK_PREVIEW_LINES: usize = 3;
const TASK_PREVIEW_CHARS: usize = 240;

/// One transcript entry as drawn: cheap to clone into the transcript's row renderer,
/// with what the reader unfolded.
#[derive(Clone)]
pub(super) enum ChatRow {
    User {
        text: Entity<TextViewState>,
        raw: String,
        files: Rc<[SharedString]>,
        images: Rc<[SharedString]>,
        sent_ms: Option<u64>,
        ended_ms: Option<u64>,
    },
    Agent {
        text: Entity<TextViewState>,
        raw: String,
        diagrams: mermaid::Diagrams,
    },
    Thought {
        text: Entity<TextViewState>,
        raw: String,
        started_ms: u64,
        ended_ms: Option<u64>,
        open: bool,
    },
    Tool {
        tool: Rc<ToolRow>,
        /// The reader's fold, else the card's own (`ToolRow::opens`).
        open: Option<bool>,
        /// The sub-agent lines the reader unfolded.
        open_agents: Vec<OpenAgent>,
    },
    /// The chat's sub-agents all finished; their turn's card already says so.
    AgentsFinished,
    Error(SharedString),
    Cancelled,
    /// The model or thinking level changed before the next prompt: `old → new`.
    Switch(SharedString),
}

impl ChatRow {
    /// The Markdown view streamed text goes to.
    pub(super) fn text_view(&self) -> Option<&Entity<TextViewState>> {
        match self {
            Self::User { text, .. } | Self::Agent { text, .. } | Self::Thought { text, .. } => {
                Some(text)
            }
            Self::Tool { .. }
            | Self::AgentsFinished
            | Self::Error(_)
            | Self::Cancelled
            | Self::Switch(_) => None,
        }
    }

    /// Appends a streamed chunk to the row's raw Markdown copy.
    pub(super) fn push_raw(&mut self, chunk: &str) {
        match self {
            Self::User { raw, .. } | Self::Agent { raw, .. } | Self::Thought { raw, .. } => {
                raw.push_str(chunk);
            }
            _ => {}
        }
    }

    /// Raw Markdown text for User, Agent, or Thought rows.
    pub(super) fn raw_text(&self) -> Option<&str> {
        match self {
            Self::User { raw, .. } | Self::Agent { raw, .. } | Self::Thought { raw, .. } => {
                Some(raw.as_str())
            }
            _ => None,
        }
    }

    /// Whether this row is an actively streaming thought (its live rail updates on stream).
    pub(super) fn is_live_thought(&self) -> bool {
        matches!(self, Self::Thought { ended_ms: None, .. })
    }

    /// Every Markdown view the row draws: its text, or a tool card's input, output and
    /// sub-agents' answers. Their text changes notify them, not the window.
    pub(super) fn views(&self) -> impl Iterator<Item = &Entity<TextViewState>> {
        let tool = match self {
            Self::Tool { tool, .. } => Some(tool),
            _ => None,
        };
        self.text_view()
            .into_iter()
            .chain(tool.into_iter().flat_map(|tool| {
                tool.input
                    .iter()
                    .chain(&tool.output)
                    .chain(tool.agents.iter().filter_map(|agent| agent.result.as_ref()))
            }))
    }

    /// Folds or unfolds a tool card or a thought. Returns whether it is now open.
    pub(super) fn toggle(&mut self) -> bool {
        match self {
            Self::Thought { open, .. } => {
                *open = !*open;
                *open
            }
            Self::Tool { tool, open, .. } => {
                let next = !open.unwrap_or_else(|| tool.opens());
                *open = Some(next);
                next
            }
            Self::User { .. }
            | Self::Agent { .. }
            | Self::AgentsFinished
            | Self::Error(_)
            | Self::Cancelled
            | Self::Switch(_) => false,
        }
    }

    /// Unfolds a tool card and its named sub-agent, or all its sub-agents. Returns
    /// whether the tool body newly opened, and any sub-agent lines newly opened.
    pub(super) fn unfold(&mut self, agent: Option<&str>) -> (bool, Vec<String>) {
        if let Self::Tool {
            tool,
            open,
            open_agents,
        } = self
        {
            let was_open = open.unwrap_or_else(|| tool.opens());
            *open = Some(true);
            let mut opened_agents = Vec::new();
            for agent in tool
                .agents
                .iter()
                .filter(|row| agent.is_none_or(|id| row.agent.id == id))
            {
                if !open_agents.iter().any(|open| open.id == agent.agent.id) {
                    open_agents.push(OpenAgent::new(&agent.agent.id));
                    opened_agents.push(agent.agent.id.clone());
                }
            }
            return (!was_open, opened_agents);
        }
        (false, Vec::new())
    }

    /// Folds or unfolds `part` of a tool card's sub-agent `agent`. A line folded forgets
    /// how much of its task and steps showed. Returns whether `part` is now open.
    pub(super) fn toggle_agent(&mut self, agent: &str, part: AgentPart) -> bool {
        let Self::Tool { open_agents, .. } = self else {
            return false;
        };
        let position = open_agents.iter().position(|open| open.id == agent);
        match (part, position) {
            (AgentPart::Line, Some(position)) => {
                open_agents.remove(position);
                false
            }
            (AgentPart::Line, None) => {
                open_agents.push(OpenAgent::new(agent));
                true
            }
            (AgentPart::Task, Some(position)) => {
                let whole = &mut open_agents[position].whole_task;
                *whole = !*whole;
                *whole
            }
            (AgentPart::Steps, Some(position)) => {
                let all = &mut open_agents[position].all_steps;
                *all = !*all;
                *all
            }
            (AgentPart::Task | AgentPart::Steps, None) => false,
        }
    }

    /// Shows all of a tool card's output, or only its last lines again.
    pub(super) fn toggle_output(&mut self, folder: &str, cx: &mut App) {
        if let Self::Tool { tool, .. } = self {
            let before: &ToolRow = tool;
            let next = ToolRow::new(&before.tool, folder, Some(before), !before.all_output, cx);
            *tool = Rc::new(next);
        }
    }
}

/// A sub-agent line the reader unfolded, and how much of it they asked for.
#[derive(Clone)]
pub(super) struct OpenAgent {
    id: String,
    /// All of a long task shows, not only its first lines.
    whole_task: bool,
    /// Every step the daemon holds shows, not only the latest.
    all_steps: bool,
}

impl OpenAgent {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            whole_task: false,
            all_steps: false,
        }
    }
}

/// What a click in a sub-agent's line folds or unfolds.
#[derive(Clone, Copy)]
pub(super) enum AgentPart {
    /// The line itself: its task, steps and answer.
    Line,
    /// The rest of a long task.
    Task,
    /// The steps before the latest.
    Steps,
}

/// A tool call as its card draws it.
pub(super) struct ToolRow {
    pub(super) tool: ChatTool,
    verb: &'static str,
    icon: IconName,
    /// The language icon of the file it reads or edits, drawn in place of `icon`.
    language: Option<LanguageIcon>,
    /// What it works on: a path (relative to the chat's folder), a command, a query.
    target: Option<SharedString>,
    pub(super) diffs: Vec<DiffBlock>,
    /// Lines its edits add and remove.
    added: u32,
    removed: u32,
    /// The command it runs, shown in place of its input.
    command: Option<SharedString>,
    /// What went wrong, when it failed: the first line of its error output.
    failure: Option<SharedString>,
    /// Its input (only a call of a kind Compi has no view for) and output as selectable
    /// code blocks; the output's last lines only, unless `all_output`.
    input: Option<Entity<TextViewState>>,
    output: Option<Entity<TextViewState>>,
    /// The file a finished edit that reported no diff changed, for Open in diff.
    open_diff: Option<String>,
    /// The reader asked for all of its output.
    all_output: bool,
    /// Lines its whole output has.
    output_lines: usize,
    agents: Vec<AgentRow>,
}

/// A sub-agent as its line draws it, with its result as a Markdown view.
struct AgentRow {
    agent: ChatAgent,
    result: Option<Entity<TextViewState>>,
}

/// One file an edit changed, as the card draws it.
#[derive(Clone)]
pub(super) struct DiffBlock {
    /// As the harness named it.
    pub(super) path: String,
    /// Relative to the chat's folder when inside it.
    pub(super) label: SharedString,
    /// The file's language icon, when Compi has one.
    language: Option<LanguageIcon>,
    /// `None` when a side was too large to keep.
    lines: Option<Rc<[DiffText]>>,
    /// The lines' syntax colours, as last drawn; see [`DiffBlock::syntax`].
    syntax: Rc<RefCell<Option<DiffSyntax>>>,
    /// Lines past `MAX_DIFF_LINES`.
    more: usize,
    pub(super) added: u32,
    pub(super) removed: u32,
}

enum DiffText {
    Line {
        kind: LineKind,
        /// The side the line is from, and the byte it starts at in that side's text.
        side: Side,
        start: usize,
        text: SharedString,
    },
    /// Unchanged lines not shown.
    Fold(u32),
}

/// The syntax styles of one line, by bytes of the line.
type LineStyles = Vec<(Range<usize>, HighlightStyle)>;

/// A diff's syntax colours in one theme: the styles of each of its lines.
struct DiffSyntax {
    theme: Arc<HighlightTheme>,
    lines: Rc<[LineStyles]>,
}

impl ToolRow {
    fn new(
        tool: &ChatTool,
        folder: &str,
        before: Option<&ToolRow>,
        all_output: bool,
        cx: &mut App,
    ) -> Self {
        let (verb, icon) = tool_kind(tool);
        // An update with the same edits keeps the diffs already built.
        let diffs = match before.filter(|before| before.tool.diffs == tool.diffs) {
            Some(before) => before.diffs.clone(),
            None => tool
                .diffs
                .iter()
                .map(|edit| DiffBlock::new(edit, folder))
                .collect(),
        };
        let added = diffs.iter().map(|block| block.added).sum();
        let removed = diffs.iter().map(|block| block.removed).sum();
        // Calls show by kind, never as their raw input unless Compi has no view for the
        // kind. An edit is a file change: its diffs, or Open in diff; its output only
        // when it failed or changed nothing, which the output says why. A read shows its
        // file in its head, and its output only when it failed. A command shows in place
        // of its input. A card with sub-agents shows them in place of both, unless it
        // failed.
        let agents = !tool.agents.is_empty();
        let failed = tool.status == ChatToolStatus::Failed;
        let edits = matches!(verb, "Edit" | "Delete" | "Move");
        let command = tool_command(tool).filter(|_| !agents && !edits && diffs.is_empty());
        let typed = edits || matches!(verb, "Read" | "Search" | "Fetch" | "Agents");
        let input = tool
            .input
            .as_ref()
            .filter(|_| !typed && !agents && diffs.is_empty() && command.is_none());
        let target = tool_target(tool, folder);
        let output = tool.output.as_deref().filter(|_| {
            failed
                || !agents
                    && match verb {
                        "Read" => false,
                        _ if edits => !diffs.is_empty() && added + removed == 0,
                        _ => diffs.is_empty() || added + removed == 0,
                    }
        });
        let open_diff = edits
            .then(|| {
                tool.locations
                    .first()
                    .cloned()
                    .or_else(|| tool_input_path(tool))
            })
            .flatten()
            .filter(|_| diffs.is_empty() && tool.status == ChatToolStatus::Completed);
        let (output, output_lines) = match output {
            Some(text) => {
                let (view, lines) = output_view(text, all_output, before, cx);
                (Some(view), lines)
            }
            None => (None, 0),
        };
        Self {
            language: tool_language(tool, folder),
            target,
            command,
            failure: tool
                .output
                .as_deref()
                .filter(|_| failed)
                .and_then(failure_line),
            input: tool_view(
                input,
                before.map(|before| (before.tool.input.as_ref(), before.input.as_ref())),
                tool_markdown,
                cx,
            ),
            output,
            open_diff,
            all_output,
            output_lines,
            agents: tool
                .agents
                .iter()
                .map(|agent| {
                    let shown = before.and_then(|before| {
                        before.agents.iter().find(|row| row.agent.id == agent.id)
                    });
                    AgentRow {
                        result: tool_view(
                            agent.result.as_ref(),
                            shown.map(|row| (row.agent.result.as_ref(), row.result.as_ref())),
                            str::to_owned,
                            cx,
                        ),
                        agent: agent.clone(),
                    }
                })
                .collect(),
            tool: tool.clone(),
            verb,
            icon,
            diffs,
            added,
            removed,
        }
    }

    /// Unfolded until the reader folds it: a small edit. A failed call stays one line,
    /// which says what went wrong.
    fn opens(&self) -> bool {
        !self.diffs.is_empty() && self.added + self.removed <= SMALL_EDIT_LINES
    }

    /// Whether unfolding shows anything.
    fn has_body(&self) -> bool {
        !self.diffs.is_empty()
            || self.command.is_some()
            || self.input.is_some()
            || self.output.is_some()
            || self.open_diff.is_some()
    }
}

impl DiffBlock {
    pub(super) fn new(edit: &ChatDiff, folder: &str) -> Self {
        let label = relative_to(&edit.path, folder).into();
        let Some(new) = &edit.new_text else {
            return Self {
                path: edit.path.clone(),
                label,
                language: language_icon(LanguageHint::Path(&edit.path)),
                lines: None,
                syntax: Rc::default(),
                more: 0,
                added: 0,
                removed: 0,
            };
        };
        let file = FileDiff::new(
            edit.old_text.as_deref().unwrap_or_default(),
            new,
            Whitespace::Exact,
        );
        let rows = diff::rows(&file, &diff::Context::default(), diff::Layout::Unified);
        let more = rows.len().saturating_sub(MAX_DIFF_LINES);
        let lines = rows
            .iter()
            .take(MAX_DIFF_LINES)
            .filter_map(|row| match row {
                diff::Row::Unified { line, .. } => Some(DiffText::Line {
                    kind: line.kind,
                    side: line.side,
                    start: file.line_start(line.side, line.ix),
                    text: file.line(line.side, line.ix).to_owned().into(),
                }),
                diff::Row::Fold { hidden, .. } => Some(DiffText::Fold(*hidden)),
                diff::Row::Split { .. } => None,
            })
            .collect();
        Self {
            path: edit.path.clone(),
            label,
            language: language_icon(LanguageHint::Path(&edit.path)),
            lines: Some(lines),
            syntax: Rc::default(),
            more,
            added: file.added(),
            removed: file.removed(),
        }
    }

    /// Each line's syntax colours in `theme`, by the file's language as in the diff view.
    /// They are made from `edit`'s texts when the block is first drawn, and again when
    /// the theme's colours change.
    fn syntax(&self, edit: &ChatDiff, theme: &Arc<HighlightTheme>) -> Rc<[LineStyles]> {
        let mut syntax = self.syntax.borrow_mut();
        if let Some(made) = syntax
            .as_ref()
            .filter(|made| Arc::ptr_eq(&made.theme, theme) || *made.theme == **theme)
        {
            return made.lines.clone();
        }
        let lines = self.lines.as_deref().unwrap_or_default();
        let language = language_for(&self.path);
        // A side's lines are in the order of its text: from the first shown to the last
        // is all the highlighter has to colour.
        let side_styles = |side: Side, text: Option<&str>| {
            let mut shown = lines.iter().filter_map(|line| match line {
                DiffText::Line {
                    side: from,
                    start,
                    text,
                    ..
                } if *from == side => Some(*start..*start + text.len()),
                _ => None,
            });
            let (Some(first), Some(text)) = (shown.next(), text) else {
                return Vec::new();
            };
            let end = shown.next_back().map_or(first.end, |last| last.end);
            highlight(text, first.start..end, language, theme)
        };
        let old = side_styles(Side::Old, edit.old_text.as_deref());
        let new = side_styles(Side::New, edit.new_text.as_deref());
        let lines: Rc<[LineStyles]> = lines
            .iter()
            .map(|line| match line {
                DiffText::Line {
                    side, start, text, ..
                } => {
                    let styles = match side {
                        Side::Old => &old,
                        Side::New => &new,
                    };
                    line_styles(styles, *start..*start + text.len())
                        .into_iter()
                        .filter_map(|(range, style)| Some((range, style?)))
                        .collect()
                }
                DiffText::Fold(_) => Vec::new(),
            })
            .collect();
        *syntax = Some(DiffSyntax {
            theme: theme.clone(),
            lines: lines.clone(),
        });
        lines
    }
}

/// Syntax styles over `span` of `text`, sorted and disjoint, from the diff view's
/// highlighter. One highlighter is kept per language: making one compiles the grammar's
/// queries, which is too slow to do again for every diff a chat draws.
fn highlight(
    text: &str,
    span: Range<usize>,
    language: &'static str,
    theme: &HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    thread_local! {
        static HIGHLIGHTERS: RefCell<HashMap<&'static str, SyntaxHighlighter>> =
            RefCell::new(HashMap::new());
    }
    if language == "text" || span.is_empty() {
        return Vec::new();
    }
    HIGHLIGHTERS.with_borrow_mut(|highlighters| {
        let highlighter = highlighters
            .entry(language)
            .or_insert_with(|| SyntaxHighlighter::new(language));
        highlighter.update(None, &Rope::from(text), None);
        highlighter.styles(&span, theme)
    })
}

/// `path` relative to `folder` when it lies inside it.
pub(super) fn relative_to(path: &str, folder: &str) -> String {
    const SEPARATORS: [char; 2] = ['/', '\\'];
    path.strip_prefix(folder.trim_end_matches(SEPARATORS))
        .filter(|rest| rest.starts_with(SEPARATORS))
        .map_or(path, |rest| rest.trim_start_matches(SEPARATORS))
        .to_owned()
}

/// The verb and icon of a tool call, by its ACP kind (or its name, for `other`).
pub(super) fn tool_kind(tool: &ChatTool) -> (&'static str, IconName) {
    match tool.kind.as_str() {
        "read" => ("Read", IconName::FileText),
        "edit" => ("Edit", IconName::FilePen),
        "delete" => ("Delete", IconName::Delete),
        "move" => ("Move", IconName::MoveRight),
        "search" => ("Search", IconName::FileSearch),
        "execute" => ("Run", IconName::Terminal),
        "fetch" => ("Fetch", IconName::Globe),
        "think" => ("Think", IconName::Brain),
        "switch_mode" => ("Mode", IconName::Settings2),
        _ => match tool.name.as_deref() {
            Some("bash" | "shell") => ("Run", IconName::Terminal),
            Some("read") => ("Read", IconName::FileText),
            Some("edit" | "write") => ("Edit", IconName::FilePen),
            Some("grep" | "glob" | "find" | "search") => ("Search", IconName::FileSearch),
            Some("fetch" | "web_search") => ("Fetch", IconName::Globe),
            Some("task") => ("Agents", IconName::Bot),
            _ => ("Tool", IconName::Wrench),
        },
    }
}

/// The language icon of the file a Read or Edit works on. What other tools work on is a
/// command, a pattern or an address, which may end like a file's name.
fn tool_language(tool: &ChatTool, folder: &str) -> Option<LanguageIcon> {
    let (_, icon) = tool_kind(tool);
    if !matches!(icon, IconName::FileText | IconName::FilePen) {
        return None;
    }
    language_icon(LanguageHint::Path(&tool_target(tool, folder)?))
}

/// What a tool call works on: the file it touched, else the command, path, pattern,
/// query or address in its input.
fn tool_target(tool: &ChatTool, folder: &str) -> Option<SharedString> {
    if let Some(location) = tool
        .locations
        .first()
        .or_else(|| tool.diffs.first().map(|edit| &edit.path))
    {
        return Some(relative_to(location, folder).into());
    }
    let input: serde_json::Value = serde_json::from_str(tool.input.as_deref()?).ok()?;
    [
        "command",
        "cmd",
        "path",
        "file_path",
        "filePath",
        "pattern",
        "query",
        "url",
    ]
    .iter()
    .find_map(|key| input.get(*key)?.as_str())
    .map(|value| relative_to(value, folder).into())
}

/// The path in a call's input, as the harness gave it.
fn tool_input_path(tool: &ChatTool) -> Option<String> {
    let input: serde_json::Value = serde_json::from_str(tool.input.as_deref()?).ok()?;
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|key| input.get(*key)?.as_str())
        .map(str::to_owned)
}

/// The view of a tool's input or output, or an agent's result, `text` as `source` makes it
/// Markdown: `before`'s view when it showed the same text, or that view given the new
/// text, else a new one.
fn tool_view(
    text: Option<&String>,
    before: Option<(Option<&String>, Option<&Entity<TextViewState>>)>,
    source: fn(&str) -> String,
    cx: &mut App,
) -> Option<Entity<TextViewState>> {
    let text = text?;
    match before {
        Some((shown, Some(view))) if shown == Some(text) => Some(view.clone()),
        Some((_, Some(view))) => {
            let source = source(text);
            view.update(cx, |view, cx| view.set_text(&source, cx));
            Some(view.clone())
        }
        _ => Some(markdown(&source(text), cx)),
    }
}

/// The view of a tool's output `text`: all of it, or its last `TOOL_OUTPUT_TAIL_LINES`
/// lines; `before`'s view when it showed the same, or that view given the new text, else
/// a new one. With it, how many lines the whole output has.
fn output_view(
    text: &str,
    all: bool,
    before: Option<&ToolRow>,
    cx: &mut App,
) -> (Entity<TextViewState>, usize) {
    let shown = before.and_then(|before| Some((before, before.output.as_ref()?)));
    if let Some((before, view)) = shown
        && before.all_output == all
        && before.tool.output.as_deref() == Some(text)
    {
        return (view.clone(), before.output_lines);
    }
    let (language, body) = tool_body(text);
    let lines = body.lines().count();
    let source = fenced(
        language,
        if all {
            body.as_str()
        } else {
            last_lines(&body, TOOL_OUTPUT_TAIL_LINES)
        },
    );
    let view = match shown {
        Some((_, view)) => {
            view.update(cx, |view, cx| view.set_text(&source, cx));
            view.clone()
        }
        None => markdown(&source, cx),
    };
    (view, lines)
}

/// A tool's input or output as one fenced code block; see [`tool_body`].
fn tool_markdown(text: &str) -> String {
    let (language, body) = tool_body(text);
    fenced(language, &body)
}

/// A tool's input or output as its code block shows it, with the block's language:
/// YAML-like when it is a JSON object or list, else the text as it came.
fn tool_body(text: &str) -> (&'static str, String) {
    match json_text(text) {
        Some(body) => ("yaml", body),
        None => ("", text.trim_end().to_owned()),
    }
}

/// `body` as a fenced code block in `language`, its fence longer than any run of
/// backticks in it.
fn fenced(language: &str, body: &str) -> String {
    let longest = body
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{body}\n{fence}")
}

/// The last `count` lines of `text`; all of it when it has no more.
fn last_lines(text: &str, count: usize) -> &str {
    text.match_indices('\n')
        .rev()
        .nth(count.saturating_sub(1))
        .map_or(text, |(at, _)| &text[at + 1..])
}

/// The command a call runs, when its input is one: a Run's input text, or the `command`
/// field of a call's input (a Run's `cmd` too; a list of words joined with spaces).
fn tool_command(tool: &ChatTool) -> Option<SharedString> {
    let input = tool.input.as_deref()?;
    let runs = tool_kind(tool).0 == "Run";
    let command = match serde_json::from_str::<serde_json::Value>(input) {
        Ok(value) => {
            let field = value
                .get("command")
                .or_else(|| value.get("cmd").filter(|_| runs))?;
            match field {
                serde_json::Value::String(command) => command.clone(),
                serde_json::Value::Array(words) => words
                    .iter()
                    .map(serde_json::Value::as_str)
                    .collect::<Option<Vec<_>>>()?
                    .join(" "),
                _ => return None,
            }
        }
        Err(_) if runs => input.to_owned(),
        Err(_) => return None,
    };
    let command = command.trim();
    (!command.is_empty()).then(|| command.to_owned().into())
}

/// What a failed call's line says went wrong: the first line with text of its error
/// output (of its `error`, `message` or `stderr` when it is JSON), cut to
/// `FAILURE_CHARS`.
fn failure_line(output: &str) -> Option<SharedString> {
    let value = serde_json::from_str::<serde_json::Value>(output).ok();
    let field = value.as_ref().and_then(|value| {
        ["error", "message", "stderr"]
            .iter()
            .find_map(|key| value.get(*key)?.as_str())
    });
    let converted;
    let text = match field {
        Some(field) => field,
        None => {
            converted = value.is_some().then(|| json_text(output)).flatten();
            converted.as_deref().unwrap_or(output)
        }
    };
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let end = line
        .char_indices()
        .nth(FAILURE_CHARS)
        .map_or(line.len(), |(end, _)| end);
    Some(line[..end].to_owned().into())
}

/// A JSON object or list as `key: value` lines: values unquoted and aligned, lists of
/// plain values joined with commas, nested objects and list items (`- `) indented under
/// their key, text of several lines as a `|` block.
fn json_text(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if !(value.is_object() || value.is_array()) {
        return None;
    }
    let mut out = String::new();
    write_nested(&value, 0, &mut out);
    Some(out.trim_end().to_owned())
}

/// An object's fields, or a list's items, at `indent`.
fn write_nested(value: &serde_json::Value, indent: usize, out: &mut String) {
    match value {
        serde_json::Value::Object(map) => write_fields(map, indent, false, out),
        serde_json::Value::Array(items) => {
            for item in items {
                match item {
                    serde_json::Value::Object(map) if !map.is_empty() => {
                        write_fields(map, indent, true, out)
                    }
                    item => {
                        out.push_str(&" ".repeat(indent));
                        out.push('-');
                        write_value(item, indent + 2, out);
                    }
                }
            }
        }
        _ => {}
    }
}

/// An object's `key: value` lines at `indent`; as a list `item`, the first starts `- `.
fn write_fields(
    map: &serde_json::Map<String, serde_json::Value>,
    indent: usize,
    item: bool,
    out: &mut String,
) {
    let width = map
        .iter()
        .filter(|(_, value)| inline_value(value).is_some_and(|text| !text.contains('\n')))
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0);
    let body = indent + if item { 2 } else { 0 };
    for (index, (key, value)) in map.iter().enumerate() {
        out.push_str(&" ".repeat(indent));
        if item {
            out.push_str(if index == 0 { "- " } else { "  " });
        }
        out.push_str(key);
        out.push(':');
        if inline_value(value).is_some_and(|text| !text.contains('\n')) {
            out.push_str(&" ".repeat(width - key.chars().count()));
        }
        write_value(value, body + 2, out);
    }
}

/// What follows a key or a list's `-`: an inline value on the line, a `|` block, or the
/// nested fields on the lines under it, at `indent`.
fn write_value(value: &serde_json::Value, indent: usize, out: &mut String) {
    match inline_value(value) {
        Some(text) if text.contains('\n') => {
            out.push_str(" |\n");
            for line in text.lines() {
                out.push_str(&" ".repeat(indent));
                out.push_str(line);
                out.push('\n');
            }
        }
        Some(text) => {
            out.push(' ');
            out.push_str(&text);
            out.push('\n');
        }
        None => {
            out.push('\n');
            write_nested(value, indent, out);
        }
    }
}

/// A value that fits on its key's line: text without quotes, a number, true or false,
/// none, or a list of those (or of one-field objects, by that field) joined with commas.
fn inline_value(value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let scalar = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        Value::Null => Some("none".to_owned()),
        Value::Array(_) | Value::Object(_) => None,
    };
    match value {
        Value::Array(items) if items.is_empty() => Some("none".to_owned()),
        Value::Object(map) if map.is_empty() => Some("none".to_owned()),
        Value::Array(items) => {
            // `[{ "label": "Red" }, { "label": "Blue" }]` reads as `Red, Blue`.
            let field = items.first()?.as_object().and_then(|first| {
                (first.len() == 1)
                    .then(|| first.keys().next().cloned())
                    .flatten()
            });
            items
                .iter()
                .map(|item| match (&field, item) {
                    (Some(key), Value::Object(map)) if map.len() == 1 => {
                        map.get(key).and_then(scalar)
                    }
                    _ => scalar(item),
                })
                .collect::<Option<Vec<_>>>()
                .filter(|items| items.iter().all(|item| !item.contains('\n')))
                .map(|items| items.join(", "))
        }
        _ => scalar(value),
    }
}

/// Whether `now` is `was` as it went on: the same kind, with more text, or the same tool
/// call reported further.
pub(super) fn continues(was: &ChatEntry, now: &ChatEntry) -> bool {
    match (was, now) {
        (ChatEntry::User { text: was, .. }, ChatEntry::User { text: now, .. })
        | (ChatEntry::Agent { text: was }, ChatEntry::Agent { text: now })
        | (ChatEntry::Thought { text: was, .. }, ChatEntry::Thought { text: now, .. }) => {
            now.starts_with(was.as_str())
        }
        (ChatEntry::Tool(was), ChatEntry::Tool(now)) => was.id == now.id,
        (ChatEntry::AgentsFinished(_), ChatEntry::AgentsFinished(_))
        | (ChatEntry::Error { .. }, ChatEntry::Error { .. })
        | (ChatEntry::Cancelled, ChatEntry::Cancelled)
        | (ChatEntry::Switch { .. }, ChatEntry::Switch { .. }) => was == now,
        _ => false,
    }
}

fn markdown(text: &str, cx: &mut App) -> Entity<TextViewState> {
    cx.new(|cx| TextViewState::markdown(text, cx))
}

pub(super) fn chat_row(entry: &ChatEntry, folder: &str, cx: &mut App) -> ChatRow {
    match entry {
        ChatEntry::User {
            text,
            files,
            images,
            sent_ms,
            ended_ms,
        } => ChatRow::User {
            text: markdown(text, cx),
            raw: text.clone(),
            files: files
                .iter()
                .map(|file| SharedString::from(relative_to(file, folder)))
                .collect(),
            images: images
                .iter()
                .map(|name| SharedString::from(name.clone()))
                .collect(),
            sent_ms: *sent_ms,
            ended_ms: *ended_ms,
        },
        ChatEntry::Agent { text } => ChatRow::Agent {
            text: markdown(text, cx),
            raw: text.clone(),
            diagrams: Default::default(),
        },
        ChatEntry::Thought {
            text,
            started_ms,
            ended_ms,
        } => ChatRow::Thought {
            text: markdown(text, cx),
            raw: text.clone(),
            started_ms: *started_ms,
            ended_ms: *ended_ms,
            open: false,
        },
        ChatEntry::Tool(tool) => ChatRow::Tool {
            tool: Rc::new(ToolRow::new(tool, folder, None, false, cx)),
            open: None,
            open_agents: Vec::new(),
        },
        ChatEntry::AgentsFinished(_) => ChatRow::AgentsFinished,
        ChatEntry::Error { message } => ChatRow::Error(message.clone().into()),
        ChatEntry::Cancelled => ChatRow::Cancelled,
        ChatEntry::Switch {
            model,
            thought_level,
        } => ChatRow::Switch(switch_label(model.as_ref(), thought_level.as_ref())),
    }
}

/// A switch's line: `Claude Opus 5.5 → Claude Sonnet 4.5 · Thinking high → low`, with
/// only the settings that changed.
fn switch_label(model: Option<&ChatChange>, thinking: Option<&ChatChange>) -> SharedString {
    let parts: Vec<String> = [
        model.map(|change| format!("{} → {}", change.from, change.to)),
        thinking.map(|change| format!("Thinking {} → {}", change.from, change.to)),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join(" · ").into()
}

/// The sub-agents in `entries` that have not finished, each with the entry of its call.
pub(super) fn running_agents(entries: &[ChatEntry]) -> Vec<(usize, &ChatAgent)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            ChatEntry::Tool(tool) => Some((index, &tool.agents)),
            _ => None,
        })
        .flat_map(|(index, agents)| {
            agents
                .iter()
                .filter(|agent| agent.status.is_open())
                .map(move |agent| (index, agent))
        })
        .collect()
}

/// How long a sub-agent has run: counting while it runs, else as it reported.
pub(super) fn agent_time(agent: &ChatAgent) -> Option<String> {
    let ms = match agent.started_ms {
        Some(started) if agent.status.is_open() => now_ms().saturating_sub(started),
        _ => agent.duration_ms,
    };
    (ms > 0).then(|| duration_label(ms))
}

/// Brings `row`, drawn from `was`, up to `now`: views keep their text (grown, or set
/// anew), and what the reader unfolded stays.
pub(super) fn update_row(
    row: &mut ChatRow,
    was: &ChatEntry,
    now: &ChatEntry,
    folder: &str,
    cx: &mut App,
) {
    let text = |entry: &ChatEntry| match entry {
        ChatEntry::User { text, .. }
        | ChatEntry::Agent { text }
        | ChatEntry::Thought { text, .. } => Some(text.clone()),
        _ => None,
    };
    let same_kind = std::mem::discriminant(was) == std::mem::discriminant(now);
    match (&mut *row, now) {
        (ChatRow::Tool { tool, .. }, ChatEntry::Tool(now)) if tool.tool.id == now.id => {
            let all_output = tool.all_output;
            *tool = Rc::new(ToolRow::new(now, folder, Some(tool), all_output, cx));
        }
        (
            ChatRow::Thought {
                raw,
                started_ms,
                ended_ms,
                ..
            },
            ChatEntry::Thought {
                text: now_text,
                started_ms: started,
                ended_ms: ended,
            },
        ) => {
            *raw = now_text.clone();
            *started_ms = *started;
            *ended_ms = *ended;
        }
        (
            ChatRow::User {
                raw,
                files,
                images,
                sent_ms,
                ended_ms,
                ..
            },
            ChatEntry::User {
                text: now_text,
                files: now,
                images: now_images,
                sent_ms: now_sent,
                ended_ms: now_ended,
            },
        ) => {
            *raw = now_text.clone();
            *files = now
                .iter()
                .map(|file| SharedString::from(relative_to(file, folder)))
                .collect();
            *images = now_images
                .iter()
                .map(|name| SharedString::from(name.clone()))
                .collect();
            *sent_ms = *now_sent;
            *ended_ms = *now_ended;
        }
        (ChatRow::Agent { raw, diagrams, .. }, ChatEntry::Agent { text: now_text }) => {
            *raw = now_text.clone();
            if !continues(was, now) {
                *diagrams = Default::default();
            }
        }
        _ => {
            *row = chat_row(now, folder, cx);
            return;
        }
    }
    if let (true, Some(view), Some(shown), Some(full)) =
        (same_kind, row.text_view(), text(was), text(now))
    {
        if let Some(more) = full.strip_prefix(shown.as_str()) {
            if !more.is_empty() {
                view.update(cx, |view, cx| view.push_str(more, cx));
            }
        } else {
            view.update(cx, |view, cx| view.set_text(&full, cx));
        }
    }
}

/// What every row of one draw needs.
pub(super) struct RowFrame {
    pub(super) app: WeakEntity<CompiApp>,
    pub(super) chat: Arc<str>,
    pub(super) colors: ThemeColors,
    /// Message text's size at the chat's text size, which headings step up from.
    pub(super) body_size: Pixels,
    pub(super) scale_factor: f32,
    /// The terminal's font, for paths, commands and code.
    pub(super) mono: SharedString,
    /// The harness's mark, which sub-agents' lines lead with.
    pub(super) mark: &'static str,
    pub(super) permission: Option<ChatPermission>,
    /// A prompt can be sent: Retry after a failed turn acts.
    pub(super) retry: bool,
    /// Why Open in diff cannot act.
    pub(super) diff_refusal: Option<&'static str>,
    /// The theme is dark, for the flavour of language icons.
    pub(super) dark: bool,
    /// The theme's syntax colours, for inline diffs.
    pub(super) syntax: Arc<HighlightTheme>,
    /// Disclosures the reader just opened, fading in over `motion::layout()`.
    pub(super) disclosures: Rc<DisclosureFades>,
    /// Timestamp of this draw pass, shared across every row.
    pub(super) now: Instant,
    /// Active row matched by `Ctrl+F` in-chat find, if any.
    pub(super) find_match: Option<usize>,
}

impl RowFrame {
    fn muted(&self) -> Hsla {
        color(modal_text_color(self.colors.muted, &self.colors))
    }

    fn disclosure_opacity(&self, key: Disclosure) -> Option<f32> {
        self.disclosures.opacity(key, self.now)
    }

    fn agent_line_opacity(&self, index: usize, agent: &str) -> Option<f32> {
        self.disclosures.agent_line_opacity(index, agent, self.now)
    }

    /// A clickable line's background, fading in as the pointer comes over it: the
    /// first child of a `.relative()` line.
    fn hover_fill(&self) -> controls::HoverFill {
        controls::hover_fill(
            "hover",
            controls::CLEAR,
            self.colors.surface_hover,
            self.colors.pressed,
        )
        .rounded(ui_rems(RADIUS_CONTROL))
    }

    /// A click handler running `act` on the app, for chat `chat`.
    fn act(
        &self,
        act: impl Fn(&mut CompiApp, &str, &mut Window, &mut Context<CompiApp>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (app, chat) = (self.app.clone(), self.chat.clone());
        move |_, window, cx| {
            app.update(cx, |this, cx| {
                act(this, &chat, window, cx);
                cx.notify();
            })
            .ok();
        }
    }

    fn message(&self, view: &Entity<TextViewState>) -> TextView {
        let (app, chat) = (self.app.clone(), self.chat.clone());
        TextView::new(view)
            .selectable(true)
            .code_block_actions(self.code_corner())
            .style(message_style(self.body_size, self.scale_factor))
            .on_link_click(move |url, event, window, cx| {
                match event {
                    ClickEvent::Mouse(click)
                        if matches!(click.up.button, MouseButton::Navigate(_)) =>
                    {
                        return;
                    }
                    ClickEvent::Touch(click) if click.long_press => return,
                    _ => {}
                }
                app.update(cx, |app, cx| {
                    if let Some((pane, content)) = app.chat_pane(&chat) {
                        app.open_chat_link(&pane, content, url, event, window, cx);
                        cx.notify();
                    }
                })
                .ok();
            })
    }

    /// What a message's code blocks show in their corner; see [`code_block_corner`].
    fn code_corner(
        &self,
    ) -> impl Fn(&gpui_base::text::CodeBlock, &mut Window, &mut App) -> Div + Send + Sync + 'static
    {
        let (dark, muted) = (self.dark, self.muted());
        move |block, window, cx| code_block_corner(block, dark, muted, window, cx)
    }
}

/// A row the transcript leaves out: a wait on sub-agents only, unless it failed (their
/// call and the status line show the same); a wave's end, which its card shows.
fn hidden(row: &ChatRow) -> bool {
    match row {
        ChatRow::Tool { tool, .. } => {
            tool.tool.waits_on_agents && tool.tool.status != ChatToolStatus::Failed
        }
        ChatRow::AgentsFinished => true,
        _ => false,
    }
}

/// Row `index` of `rows` as `plan` shows it: the "Worked" line of a folded turn and
/// the line of a run of calls when they sit on it, then the entry itself unless folded
/// away (indented under its run's line); with the gap under it: work in a row (calls
/// and those lines) packs tightly.
pub(super) fn render_row(
    rows: &[ChatRow],
    plan: &[timeline::Shown],
    index: usize,
    frame: &RowFrame,
    cx: &App,
) -> AnyElement {
    let Some(row) = rows.get(index) else {
        return div().into_any_element();
    };
    let unplanned = timeline::Shown::default();
    let shown_at = |at: usize| plan.get(at).unwrap_or(&unplanned);
    let body_at = |at: usize| shown_at(at).body != timeline::Body::Hidden && !hidden(&rows[at]);
    let line_at = |at: usize| shown_at(at).fold.is_some() || shown_at(at).group.is_some();
    let shown = shown_at(index);
    let body_shown = body_at(index);
    if !body_shown && !line_at(index) {
        return div().into_any_element();
    }
    let next = (index + 1..rows.len()).find(|&at| body_at(at) || line_at(at));
    let work_starts = |at: usize| line_at(at) || matches!(rows[at], ChatRow::Tool { .. });
    let work_ends = !body_shown || matches!(row, ChatRow::Tool { .. });
    let packed = work_ends && next.is_some_and(work_starts);
    let last = next.is_none();
    let card = shown
        .card
        .as_ref()
        .map(|card| render_agent_card(index, card, rows, frame));
    let body = card.or_else(|| {
        body_shown.then(|| match row {
            ChatRow::User {
                text,
                raw,
                files,
                images,
                ..
            } => render_user(index, text, raw, files, images, frame),
            ChatRow::Agent {
                text,
                raw,
                diagrams,
            } => render_agent_message(
                index,
                text,
                raw,
                diagrams,
                turn_duration_for_reply(rows, index),
                frame,
            ),
            ChatRow::Thought {
                text,
                raw,
                started_ms,
                ended_ms,
                open,
            } => render_thought(
                index,
                text,
                raw,
                *started_ms,
                *ended_ms,
                *open,
                shown.thought_chain.as_ref(),
                rows,
                frame,
            ),
            ChatRow::Tool { tool, open, .. } => {
                render_tool(index, tool, open.unwrap_or_else(|| tool.opens()), frame)
            }
            ChatRow::AgentsFinished => div().into_any_element(),
            ChatRow::Error(message) => render_error(message, last && frame.retry, frame, cx),
            ChatRow::Cancelled => div()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .text_color(frame.muted())
                .child("Stopped")
                .into_any_element(),
            ChatRow::Switch(label) => render_switch(label, frame),
        })
    });
    // A member of a run hangs off its line, a rule down its left.
    let body = body.map(|body| match shown.body {
        timeline::Body::Member => div()
            .ml(ui_rems(7.0))
            .pl(ui_rems(10.0))
            .border_l_1()
            .border_color(color(frame.colors.border))
            .child(body)
            .into_any_element(),
        _ => body,
    });
    let turn_alpha = shown
        .turn
        .and_then(|turn| frame.disclosure_opacity(Disclosure::Turn(turn)));
    let run_alpha = shown
        .run
        .and_then(|run| frame.disclosure_opacity(Disclosure::Run(run)));
    let body_alpha = match (turn_alpha, run_alpha) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let fade = |element: AnyElement, alpha: Option<f32>| match alpha {
        Some(alpha) => div()
            .w_full()
            .opacity(alpha)
            .child(element)
            .into_any_element(),
        None => element,
    };
    let is_find_match = frame.find_match.is_some_and(|target| {
        target == index
            || shown
                .thought_chain
                .as_ref()
                .is_some_and(|chain| chain.members.contains(&target))
    });
    div()
        .w_full()
        .pb(ui_rems(if packed { PACKED_GAP } else { ROW_GAP }))
        .when(is_find_match, |row| {
            row.pl_2()
                .border_l_2()
                .border_color(color(frame.colors.accent))
                .rounded_r(ui_rems(RADIUS_CONTROL))
                .bg(color(frame.colors.accent).opacity(0.08))
        })
        .flex()
        .flex_col()
        .gap(ui_rems(PACKED_GAP))
        .when_some(shown.fold.as_ref(), |row, fold| {
            row.child(render_fold_line(index, fold, rows, frame))
        })
        .when_some(shown.group.as_ref(), |row, group| {
            row.child(fade(
                render_group_line(index, group, rows, frame),
                turn_alpha,
            ))
        })
        .children(body.map(|body| fade(body, body_alpha)))
        .into_any_element()
}

/// Clickable `+added −removed · N files` pill beside a folded turn or work run that
/// previews touched files on hover and opens the multi-file diff modal on click.
fn render_run_diff_pill(
    id: (&'static str, usize),
    title: String,
    range: std::ops::Range<usize>,
    stats: run_review::RunDiffStats,
    frame: &RowFrame,
) -> AnyElement {
    let muted = frame.muted();
    let file_count = match stats.files.len() {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    let preview = stats
        .files
        .iter()
        .take(6)
        .map(SharedString::as_ref)
        .collect::<Vec<_>>()
        .join("\n");
    let preview = if stats.files.len() > 6 {
        format!("{preview}\n…and {} more", stats.files.len() - 6)
    } else {
        preview
    };
    div()
        .id(id)
        .flex_none()
        .ml_2()
        .px_1p5()
        .h(ui_rems(18.0))
        .rounded(ui_rems(4.0))
        .bg(color(frame.colors.surface_hover))
        .border_1()
        .border_color(color(frame.colors.line_subtle()))
        .hover(|style| style.border_color(color(frame.colors.border)))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1()
        .font_family(frame.mono.clone())
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
        .child(
            div()
                .text_color(color(frame.colors.added))
                .child(format!("+{}", stats.added)),
        )
        .child(
            div()
                .text_color(color(frame.colors.removed))
                .child(format!("−{}", stats.removed)),
        )
        .child(div().text_color(muted).child(format!("· {file_count}")))
        .tooltip_show_delay(controls::tooltip_delay())
        .tooltip(controls::tooltip(
            format!("Review changes ({file_count})"),
            Some(preview.into()),
            None,
        ))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(frame.act(move |this, chat, _, cx| {
            this.open_chat_run_review(chat, title.clone(), range.clone(), cx);
        }))
        .into_any_element()
}

/// A folded turn's line: "Worked · 2m 10s", unfolding the work under it.
fn render_fold_line(
    index: usize,
    fold: &timeline::FoldLine,
    rows: &[ChatRow],
    frame: &RowFrame,
) -> AnyElement {
    let muted = frame.muted();
    let diff_pill = run_review::summarize_range_diffs(rows, fold.range.clone()).map(|stats| {
        render_run_diff_pill(
            ("chat-fold-review", index),
            fold.label.clone(),
            fold.range.clone(),
            stats,
            frame,
        )
    });
    div()
        .id(("chat-fold", index))
        .relative()
        .h(ui_rems(HEIGHT_CONTROL))
        .px_1()
        .flex()
        .items_center()
        .rounded(ui_rems(RADIUS_CONTROL))
        .cursor_pointer()
        .child(frame.hover_fill())
        .child(status_line(
            controls::glyph(
                if fold.open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                muted,
            ),
            fold.label.clone(),
            muted,
        ))
        .children(diff_pill)
        .on_click(frame.act(move |this, chat, _, _| this.toggle_chat_turn(chat, index)))
        .into_any_element()
}

/// How a turn or a call stands, the same way while it runs and once it ended: its mark
/// (a spinner, a check, a chevron), then its words ("Working · 21s", "Worked · 21s", a
/// call's time), small and muted.
pub(super) fn status_line(
    icon: impl IntoElement,
    text: impl Into<SharedString>,
    muted: Hsla,
) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .text_color(muted)
        .whitespace_nowrap()
        .child(div().flex_none().child(icon))
        .child(text.into())
}

/// A run of calls' line: what they did ("Ran 2 commands, edited 3 files"), marked when
/// the latest failed, unfolding the calls under it.
fn render_group_line(
    index: usize,
    group: &timeline::GroupLine,
    rows: &[ChatRow],
    frame: &RowFrame,
) -> AnyElement {
    let muted = frame.muted();
    let diff_pill = run_review::summarize_range_diffs(rows, group.range.clone()).map(|stats| {
        render_run_diff_pill(
            ("chat-run-review", index),
            group.label.clone(),
            group.range.clone(),
            stats,
            frame,
        )
    });
    let icon = match group.verb {
        "Run" => IconName::Terminal,
        "Edit" => IconName::FilePen,
        "Delete" => IconName::Delete,
        "Move" => IconName::MoveRight,
        "Agents" => IconName::Bot,
        "Fetch" => IconName::Globe,
        "Search" => IconName::FileSearch,
        "Read" => IconName::FileText,
        _ => IconName::Wrench,
    };
    div()
        .id(("chat-run", index))
        .relative()
        .h(ui_rems(HEIGHT_CONTROL))
        .px_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(ui_rems(RADIUS_CONTROL))
        .cursor_pointer()
        .child(frame.hover_fill())
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .child(controls::glyph(
            if group.open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            muted,
        ))
        .child(controls::glyph(icon, muted))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(group.label.clone()),
        )
        .children(diff_pill)
        .when(group.failed, |line| {
            line.child(controls::glyph(IconName::Close, color(frame.colors.error)))
        })
        .on_click(frame.act(move |this, chat, _, _| this.toggle_chat_run(chat, index)))
        .into_any_element()
}

/// A switch between prompts: its line centred between two rules.
fn render_switch(label: &SharedString, frame: &RowFrame) -> AnyElement {
    let rule = || div().flex_1().h(px(1.0)).bg(color(frame.colors.border));
    div()
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .text_color(frame.muted())
        .child(rule())
        .child(div().flex_none().child(label.clone()))
        .child(rule())
        .into_any_element()
}

/// A user or agent message as Markdown: selectable, links open, code highlighted with
/// its language and a Copy button.
fn chat_text(view: &Entity<TextViewState>, tint: u32, frame: &RowFrame) -> TextView {
    frame
        .message(view)
        .text_size(ui_rems(UI_BODY_TEXT_SIZE))
        // The window's chrome is medium; reading text is regular, so bold and headings
        // stand out from it.
        .font_weight(FontWeight::NORMAL)
        .text_color(color(modal_text_color(tint, &frame.colors)))
}

/// Messages' Markdown: headings a clear step above the body, and code that scales with
/// the chat's text size like the rest and starts below its corner's language and Copy
/// button, so they never cover the first line.
fn message_style(body_size: Pixels, scale_factor: f32) -> TextViewStyle {
    // Kit measures an unspecified cell inset as 12 px, but draws px_3 (0.75
    // of the chat's scaled rem). Give both passes the same inset, snapped per
    // side as GPUI lays it out, so even a fractional pixel can't cost a glyph.
    let inset = 12.0 * f32::from(body_size) / UI_BODY_TEXT_SIZE;
    let inset = px((inset * scale_factor).round() / scale_factor);
    // Wrap long cells first, then scroll below the columns' readable widths.
    let mut table = StyleRefinement::default();
    table.overflow.x = Some(gpui::Overflow::Scroll);
    TextViewStyle {
        heading_base_font_size: body_size,
        ..TextViewStyle::default()
    }
    .table(table)
    .table_cell(StyleRefinement::default().px(inset).whitespace_normal())
    .paragraph_gap(gpui::rems(0.75))
    .heading_font_size(|level, body| {
        body * match level {
            1 => 1.75,
            2 => 1.45,
            3 => 1.25,
            4 => 1.1,
            _ => 1.0,
        }
    })
    .code_block(
        StyleRefinement::default()
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .pt(ui_rems(CODE_CORNER_HEIGHT)),
    )
}

/// The Copy button in a code block's corner; a check for [`COPIED_FOR`] after a copy.
fn copy_code_button(
    block: &gpui_base::text::CodeBlock,
    window: &mut Window,
    cx: &mut App,
) -> controls::Control {
    copy_source_button(block.code(), window, cx)
}

fn copy_source_button(code: SharedString, window: &mut Window, cx: &mut App) -> controls::Control {
    use std::hash::{Hash as _, Hasher as _};
    // Keyed by the code, so two blocks of one message keep their own state.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    code.hash(&mut hasher);
    let id = ElementId::NamedInteger("copy-code".into(), hasher.finish());
    let copied = window.use_keyed_state(id.clone(), cx, |_, _| false);
    if *copied.read(cx) {
        return icon_button(id, IconName::Check, "Copied");
    }
    icon_button(id, IconName::Copy, "Copy").on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
        copied.update(cx, |copied, cx| {
            *copied = true;
            cx.notify();
        });
        let copied = copied.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            copied.update(cx, |copied, cx| {
                *copied = false;
                cx.notify();
            });
        })
        .detach();
    })
}

/// The corner of a message's code block: the icon and name of its language, when the
/// tag after the fence names one Compi has an icon for, then the Copy button.
fn code_block_corner(
    block: &gpui_base::text::CodeBlock,
    dark: bool,
    muted: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let language = block
        .lang()
        .and_then(|tag| language_icon(LanguageHint::Fence(&tag)));
    // The block's own font is the code's; the name reads as a label.
    let label_font = Theme::global(cx).font_family.clone();
    div()
        .flex()
        .items_center()
        .gap_1()
        .when_some(language, |corner, icon| {
            corner.pl_1().child(icon.image(dark)).child(
                div()
                    .font_family(label_font)
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(icon.name()),
            )
        })
        .child(copy_code_button(block, window, cx))
}

/// A file attached to a prompt, or about to be.
pub(super) fn file_chip(label: SharedString, frame_colors: &ThemeColors) -> Div {
    chip(IconName::Paperclip, label, frame_colors)
}

/// An image sent with a prompt, or about to be.
pub(super) fn image_chip(label: SharedString, frame_colors: &ThemeColors) -> Div {
    chip(IconName::Image, label, frame_colors)
}

fn chip(icon: IconName, label: SharedString, frame_colors: &ThemeColors) -> Div {
    div()
        .flex_none()
        .max_w(ui_rems(260.0))
        .h(ui_rems(HEIGHT_INLINE))
        .px_1p5()
        .flex()
        .items_center()
        .gap_1()
        .rounded(ui_rems(RADIUS_CONTROL))
        .bg(color(frame_colors.surface_hover))
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .child(controls::glyph(
            icon,
            color(modal_text_color(frame_colors.muted, frame_colors)),
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
}

/// If `index` is the final assistant reply of a settled turn, returns that turn's
/// duration from the preceding `ChatRow::User`'s `sent_ms..ended_ms`.
fn turn_duration_for_reply(rows: &[ChatRow], index: usize) -> Option<u64> {
    // Only decorate the final Agent reply before the next User prompt (or end).
    for later in &rows[index + 1..] {
        match later {
            ChatRow::User { .. } => break,
            ChatRow::Agent { .. } => return None,
            _ => {}
        }
    }
    for earlier in rows[..index].iter().rev() {
        if let ChatRow::User {
            sent_ms: Some(sent),
            ended_ms: Some(ended),
            ..
        } = earlier
        {
            let ms = ended.saturating_sub(*sent);
            return (ms >= 1000).then_some(ms);
        }
        if matches!(earlier, ChatRow::User { .. }) {
            return None;
        }
    }
    None
}

fn render_user(
    index: usize,
    text: &Entity<TextViewState>,
    raw: &str,
    files: &[SharedString],
    images: &[SharedString],
    frame: &RowFrame,
) -> AnyElement {
    let group_name: SharedString = format!("chat-user-row-{index}").into();
    let has_text = !raw.trim().is_empty();
    let copy_text: SharedString = raw.to_owned().into();
    let edit_text = raw.to_owned();
    div()
        .id(("chat-user", index))
        .group(group_name.clone())
        .relative()
        .w_full()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1p5()
        .rounded(ui_rems(RADIUS_CARD))
        .bg(color(frame.colors.surface_hover))
        .child(chat_text(text, frame.colors.foreground, frame))
        .when(!files.is_empty() || !images.is_empty(), |message| {
            message.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(
                        files
                            .iter()
                            .map(|file| file_chip(file.clone(), &frame.colors)),
                    )
                    .children(
                        images
                            .iter()
                            .map(|name| image_chip(name.clone(), &frame.colors)),
                    ),
            )
        })
        .when(has_text, |bubble| {
            bubble.child(
                div()
                    .absolute()
                    .top(ui_rems(4.0))
                    .right(ui_rems(4.0))
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .px_0p5()
                    .rounded(ui_rems(RADIUS_CONTROL))
                    .bg(color(frame.colors.surface).opacity(0.92))
                    .border_1()
                    .border_color(color(frame.colors.line_subtle()))
                    .opacity(0.0)
                    .group_hover(group_name.clone(), |style| style.opacity(1.0))
                    .child(
                        icon_button(("chat-user-copy", index), IconName::Copy, "Copy message")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_text.to_string(),
                                ));
                            }),
                    )
                    .child(
                        icon_button(
                            ("chat-user-edit", index),
                            IconName::Pencil,
                            "Edit in composer",
                        )
                        .on_click(frame.act(
                            move |this, chat, window, cx| {
                                this.load_prompt_into_composer(chat, edit_text.clone(), window, cx);
                            },
                        )),
                    ),
            )
        })
        .into_any_element()
}

fn render_agent_message(
    index: usize,
    text: &Entity<TextViewState>,
    raw: &str,
    diagrams: &mermaid::Diagrams,
    turn_ms: Option<u64>,
    frame: &RowFrame,
) -> AnyElement {
    let group_name: SharedString = format!("chat-agent-row-{index}").into();
    let has_text = !raw.trim().is_empty();
    let copy_text: SharedString = raw.to_owned().into();
    let muted = frame.muted();
    let show_footer = has_text || turn_ms.is_some();

    div()
        .id(("chat-agent-msg", index))
        .group(group_name.clone())
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            chat_text(text, frame.colors.foreground, frame)
                .markdown_extensions(diagrams.extensions(index, frame)),
        )
        .when(show_footer, |col| {
            col.child(
                div()
                    .w_full()
                    .h(ui_rems(20.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(has_text, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .opacity(0.0)
                                .group_hover(group_name.clone(), |style| style.opacity(1.0))
                                .child(
                                    icon_button(
                                        ("chat-agent-copy", index),
                                        IconName::Copy,
                                        "Copy reply",
                                    )
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_text.to_string(),
                                            ));
                                        },
                                    ),
                                ),
                        )
                    })
                    .when_some(turn_ms, |row, ms| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                                .text_color(muted.opacity(0.70))
                                .child(duration_label(ms)),
                        )
                    }),
            )
        })
        .into_any_element()
}

/// One step parsed from a thought block for the vertical thinking rail.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ThoughtStep {
    title: String,
    body: String,
    count: usize,
}

/// Splits thought Markdown into compact rail steps: bold lead paragraphs (`**Title**`)
/// and Markdown headings open named steps; plain paragraphs use their first line;
/// leading `"Still "` is stripped and capitalized; identical adjacent steps collapse.
fn parse_thought_steps(raw: &str) -> Vec<ThoughtStep> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_fence = false;
    for line in raw.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence && line.trim().is_empty() {
            if !current.trim().is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    if !current.trim().is_empty() {
        blocks.push(current);
    }

    let mut steps: Vec<ThoughtStep> = Vec::new();
    for block in blocks {
        let trimmed = block.trim();
        let (raw_title, body) = extract_thought_heading(trimmed);
        let title = clean_thought_title(raw_title);
        if title.is_empty() && body.is_empty() {
            continue;
        }
        if let Some(last) = steps.last_mut()
            && last.title == title
            && (last.body == body || body.is_empty())
        {
            last.count += 1;
            continue;
        }
        steps.push(ThoughtStep {
            title,
            body,
            count: 1,
        });
    }
    steps
}

fn extract_thought_heading(block: &str) -> (&str, String) {
    // Bold lead: `**Heading**` or `**Heading**\nbody` or `**Heading** body`
    if let Some(after_open) = block.strip_prefix("**")
        && let Some(close) = after_open.find("**")
    {
        let heading = after_open[..close].trim();
        let rest = after_open[close + 2..].trim_start_matches([':', ' ', '\t', '\n']);
        if !heading.is_empty() {
            return (heading, rest.trim().to_owned());
        }
    }
    // Markdown heading: `# Heading`
    if block.starts_with('#') {
        let mut lines = block.lines();
        if let Some(first) = lines.next() {
            let heading = first.trim_start_matches('#').trim();
            let rest = lines.collect::<Vec<_>>().join("\n");
            if !heading.is_empty() {
                return (heading, rest.trim().to_owned());
            }
        }
    }
    // Plain paragraph: first line (or first sentence) as title, remainder as body.
    let mut lines = block.lines();
    let first = lines.next().unwrap_or_default().trim();
    let rest = lines.collect::<Vec<_>>().join("\n");
    (first, rest.trim().to_owned())
}

fn clean_thought_title(raw: &str) -> String {
    let stripped = raw.strip_prefix("Still ").unwrap_or(raw).trim();
    let mut chars = stripped.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_thought(
    index: usize,
    text: &Entity<TextViewState>,
    raw: &str,
    started_ms: u64,
    ended_ms: Option<u64>,
    open: bool,
    chain: Option<&timeline::ThoughtChain>,
    rows: &[ChatRow],
    frame: &RowFrame,
) -> AnyElement {
    let live = ended_ms.is_none();
    let muted = frame.muted();
    let accent = color(frame.colors.accent);
    let fg = color(modal_text_color(frame.colors.foreground, &frame.colors));

    let combined_raw: String = match chain {
        Some(chain) => chain
            .members
            .iter()
            .filter_map(|&at| rows.get(at).and_then(ChatRow::raw_text))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        None => raw.trim().to_owned(),
    };
    let steps = parse_thought_steps(&combined_raw);

    let label = if live {
        "Thinking…".to_owned()
    } else if let Some(chain) = chain {
        if chain.total_ms < 1000 {
            format!("Thought · {} parts", chain.members.len())
        } else {
            format!("Thought for {}", duration_label(chain.total_ms))
        }
    } else {
        match ended_ms.map(|ended| ended.saturating_sub(started_ms)) {
            Some(took) if took < 1000 => "Thought".to_owned(),
            Some(took) => format!("Thought for {}", duration_label(took)),
            None => "Thinking…".to_owned(),
        }
    };

    // Live thoughts stream their vertical step rail open automatically; finished thoughts
    // follow the user's disclosure state.
    let show_body = live || open;
    let show_rail = (live && !steps.is_empty()) || steps.len() > 1 || chain.is_some();

    let brain_glyph = if live {
        let icon = controls::glyph(IconName::Brain, accent);
        if super::super::motion::reduced() {
            icon.into_any_element()
        } else {
            div()
                .flex_none()
                .child(icon)
                .with_animation(
                    ("chat-thought-brain-pulse", index),
                    gpui::Animation::new(Duration::from_millis(1800))
                        .repeat()
                        .with_easing(gpui::pulsating_between(0.45, 1.0)),
                    |el, alpha| el.opacity(alpha),
                )
                .into_any_element()
        }
    } else {
        controls::glyph(IconName::Brain, muted.opacity(0.8)).into_any_element()
    };

    let copy_text: SharedString = combined_raw.clone().into();
    let has_copy = !combined_raw.is_empty();
    let group_name: SharedString = format!("chat-thought-row-{index}").into();

    let header = div()
        .id(("chat-thought", index))
        .group(group_name.clone())
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .text_color(if live { fg } else { muted })
        .child(div().flex_none().child(brain_glyph))
        .when(!live, |row| {
            row.child(controls::glyph(
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                muted,
            ))
        })
        .child(div().min_w_0().truncate().child(label))
        .when(has_copy, |row| {
            row.child(
                div()
                    .flex_none()
                    .ml_1()
                    .opacity(0.0)
                    .group_hover(group_name.clone(), |style| style.opacity(1.0))
                    .child(
                        icon_button(
                            ("chat-thought-copy", index),
                            IconName::Copy,
                            "Copy thoughts",
                        )
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.to_string()));
                        }),
                    ),
            )
        })
        .on_click(frame.act(move |this, chat, _, _| this.toggle_chat_row(chat, index)));

    let body = show_body.then(|| {
        if show_rail && !steps.is_empty() {
            let last_step = steps.len().saturating_sub(1);
            let rail_items = steps.into_iter().enumerate().map(|(si, step)| {
                let is_live_step = live && si == last_step;
                let dot_color = if is_live_step {
                    accent
                } else {
                    muted.opacity(0.55)
                };
                div()
                    .id(("chat-thought-step", index * 1024 + si))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div().flex_none().pt(px(6.0)).child(
                            div()
                                .size(ui_rems(if is_live_step { 5.5 } else { 4.5 }))
                                .rounded_full()
                                .bg(dot_color),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                            .text_color(if is_live_step { fg } else { muted })
                                            .when(is_live_step, |d| {
                                                d.font_weight(FontWeight::MEDIUM)
                                            })
                                            .child(step.title),
                                    )
                                    .when(step.count > 1, |row| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .px_1()
                                                .rounded(ui_rems(3.0))
                                                .bg(color(frame.colors.surface_hover))
                                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE - 1.0))
                                                .text_color(muted)
                                                .child(format!("×{}", step.count)),
                                        )
                                    }),
                            )
                            .when(!step.body.is_empty(), |col| {
                                col.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                        .text_color(muted.opacity(0.85))
                                        .child(step.body),
                                )
                            }),
                    )
            });
            div()
                .ml(ui_rems(6.0))
                .pl(ui_rems(10.0))
                .border_l_1()
                .border_color(color(frame.colors.line_subtle()))
                .flex()
                .flex_col()
                .gap_1p5()
                .when_some(
                    (!live)
                        .then(|| frame.disclosure_opacity(Disclosure::RowBody(index)))
                        .flatten(),
                    |body, alpha| body.opacity(alpha),
                )
                .children(rail_items)
                .into_any_element()
        } else {
            div()
                .ml(ui_rems(6.0))
                .pl(ui_rems(10.0))
                .border_l_1()
                .border_color(color(frame.colors.line_subtle()))
                .when_some(
                    (!live)
                        .then(|| frame.disclosure_opacity(Disclosure::RowBody(index)))
                        .flatten(),
                    |body, alpha| body.opacity(alpha),
                )
                .child(chat_text(text, frame.colors.muted, frame))
                .into_any_element()
        }
    });

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(header)
        .children(body)
        .into_any_element()
}

fn render_error(message: &SharedString, retry: bool, frame: &RowFrame, cx: &App) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            controls::inline_error(message.clone(), frame.colors.background, cx)
                .flex_1()
                .min_w_0(),
        )
        .when(retry, |row| {
            row.child(
                text_button("chat-retry", "Retry").on_click(
                    frame.act(|this, chat, window, cx| this.retry_chat(chat, window, cx)),
                ),
            )
        })
        .into_any_element()
}

/// A tool call's status: a spinner while it runs, then a check, a cross or a stop mark.
fn tool_status(status: ChatToolStatus, frame: &RowFrame) -> AnyElement {
    let muted = frame.muted();
    match status {
        ChatToolStatus::Pending | ChatToolStatus::Running => controls::spinner(muted),
        ChatToolStatus::Completed => controls::glyph(IconName::Check, muted).into_any_element(),
        ChatToolStatus::Failed => {
            controls::glyph(IconName::CircleX, color(frame.colors.error)).into_any_element()
        }
        ChatToolStatus::Stopped => controls::glyph(IconName::Ban, muted).into_any_element(),
    }
}

/// `+N −M` in the diff colours.
fn change_counts(added: u32, removed: u32, frame: &RowFrame) -> Div {
    div()
        .flex_none()
        .flex()
        .gap_1()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .font_family(frame.mono.clone())
        .child(
            div()
                .text_color(color(frame.colors.added))
                .child(format!("+{added}")),
        )
        .child(
            div()
                .text_color(color(frame.colors.removed))
                .child(format!("−{removed}")),
        )
}

/// `text`'s first non-blank line, with `…` when more follows.
fn first_line(text: &str) -> SharedString {
    let mut lines = text
        .lines()
        .map(str::trim_end)
        .skip_while(|line| line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    if lines.any(|line| !line.trim().is_empty()) {
        format!("{first} …").into()
    } else {
        first.to_owned().into()
    }
}

/// What the running turn does now, as its status line says it, with the entry it reads
/// from: the thought being written or the call still running, whichever began last since
/// the turn's prompt; `None` while neither is.
pub(super) fn live_activity(entries: &[ChatEntry], folder: &str) -> Option<(usize, String)> {
    entries
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, entry)| !matches!(entry, ChatEntry::User { .. }))
        .find_map(|(index, entry)| match entry {
            ChatEntry::Thought { ended_ms: None, .. } => Some((index, "Thinking…".to_owned())),
            ChatEntry::Tool(tool) if tool.status.is_open() => {
                Some((index, tool_activity(tool, folder)))
            }
            _ => None,
        })
}

/// A running call as the status line says it: "Running cargo test", "Editing src/a.rs".
fn tool_activity(tool: &ChatTool, folder: &str) -> String {
    let (verb, _) = tool_kind(tool);
    let doing = match verb {
        "Read" => "Reading",
        "Edit" => "Editing",
        "Delete" => "Deleting",
        "Move" => "Moving",
        "Search" => "Searching",
        "Fetch" => "Fetching",
        "Think" => return "Thinking…".to_owned(),
        "Mode" => return "Switching mode".to_owned(),
        "Agents" => return "Running agents".to_owned(),
        _ => "Running",
    };
    let target = tool_target(tool, folder)
        .or_else(|| (!tool.title.trim().is_empty()).then(|| first_line(&tool.title)));
    match target {
        Some(target) => format!("{doing} {target}"),
        None => doing.to_owned(),
    }
}

/// A tool call: one line (icon, verb, target, what went wrong, changes, duration,
/// status) that unfolds to its edits, or its command or input and output; the
/// permission it waits on is drawn on it. Calls that started sub-agents draw as their
/// turn's card instead.
fn render_tool(index: usize, row: &ToolRow, open: bool, frame: &RowFrame) -> AnyElement {
    let tool = &row.tool;
    let muted = frame.muted();
    let failed = tool.status == ChatToolStatus::Failed;
    // A running call's time is the status line's, under the transcript.
    let duration = tool
        .ended_ms
        .map(|end| duration_label(end.saturating_sub(tool.started_ms)));
    let permission = frame
        .permission
        .as_ref()
        .filter(|permission| permission.tool.as_deref() == Some(tool.id.as_str()));
    // The head is one line high: a title or target with line breaks (OMP's `eval` title
    // carries its code) shows its first line, or it draws over the rows below.
    let (verb, target) = match &row.target {
        Some(target) => (SharedString::from(row.verb), Some(first_line(target))),
        None => (first_line(&tool.title), None),
    };
    // A call with nothing more to show does not unfold.
    let unfolds = row.has_body();
    let head = div()
        .id(("chat-tool", index))
        .relative()
        .h(ui_rems(HEIGHT_CONTROL))
        .px_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(ui_rems(RADIUS_CONTROL))
        .when(unfolds, |head| {
            head.cursor_pointer().child(frame.hover_fill())
        })
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .map(|head| {
            if let Some(language) = row.language {
                // In the glyph's box, which the larger icon is centred on, so the verb
                // stays in line with other tools'.
                head.child(
                    div()
                        .flex_none()
                        .w(ui_rems(ICON_GLYPH))
                        .flex()
                        .justify_center()
                        .child(language.image(frame.dark)),
                )
            } else {
                head.child(controls::glyph(
                    row.icon,
                    if failed {
                        color(frame.colors.error)
                    } else {
                        muted
                    },
                ))
            }
        })
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .map(|verb| match target {
                    Some(_) => verb.flex_none(),
                    None => verb.min_w_0().overflow_hidden().text_ellipsis(),
                })
                .whitespace_nowrap()
                .child(verb),
        )
        .when_some(target, |head, target| {
            head.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(frame.mono.clone())
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(target),
            )
        })
        .when_some(row.failure.clone(), |head, failure| {
            head.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(color(frame.colors.error))
                    .child(failure),
            )
        })
        .child(div().flex_1())
        .when(!row.diffs.is_empty(), |head| {
            head.child(change_counts(row.added, row.removed, frame))
        })
        .child(status_line(
            tool_status(tool.status, frame),
            duration.unwrap_or_default(),
            muted,
        ))
        .when(unfolds, |head| {
            head.on_click(frame.act(move |this, chat, _, _| this.toggle_chat_row(chat, index)))
        });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(head)
        .when_some(permission, |card, permission| {
            let subject = row.target.clone();
            card.child(
                div()
                    .ml_6()
                    .child(render_permission_block(subject, permission, frame)),
            )
        })
        .when(open, |card| card.child(render_tool_body(index, row, frame)))
        .into_any_element()
}

/// A permission the harness waits on: its title, what the call would run or touch, in
/// full, and the harness's answers, allowing ones first: the first allowing one filled,
/// the refusing ones quiet. The answers wrap onto more lines and a long one ends in "…"
/// where the pane is narrow.
pub(super) fn render_permission_block(
    subject: Option<SharedString>,
    permission: &ChatPermission,
    frame: &RowFrame,
) -> AnyElement {
    let refuses = |kind: &str| kind.starts_with("reject");
    // The ones Enter and Esc answer (`chat_key_down`): the first of each in the harness's order.
    let enter = permission
        .options
        .iter()
        .position(|option| matches!(option.kind.as_str(), "allow_once" | "allow_always"));
    let escape = permission
        .options
        .iter()
        .position(|option| matches!(option.kind.as_str(), "reject_once" | "reject_always"));
    let mut allowing = true;
    let options: Vec<_> = permission
        .options
        .iter()
        .enumerate()
        .filter(|(_, option)| !refuses(&option.kind))
        .chain(
            permission
                .options
                .iter()
                .enumerate()
                .filter(|(_, option)| refuses(&option.kind)),
        )
        .map(|(index, option)| {
            let id = option.id.clone();
            let button = text_button(("chat-permission", index), option.name.clone())
                .header()
                .shrink();
            let button = if refuses(&option.kind) {
                button.ghost()
            } else if std::mem::take(&mut allowing) {
                button.primary()
            } else {
                button
            };
            let button = if enter == Some(index) {
                button.key("enter")
            } else if escape == Some(index) {
                button.key("escape")
            } else {
                button
            };
            button.on_click(frame.act(move |this, chat, window, cx| {
                this.answer_chat_permission(chat, id.clone(), window, cx);
            }))
        })
        .collect();
    div()
        .w_full()
        .max_w(ui_rems(CARD_MAX_WIDTH))
        .min_w_0()
        .px_3()
        .py_2p5()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(ui_rems(RADIUS_CARD))
        .bg(color(frame.colors.surface))
        .child(
            div()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .font_weight(FontWeight::MEDIUM)
                .child(permission.title.clone()),
        )
        // The subject is the command or path in full; one the title already shows is dropped.
        .when_some(
            subject.filter(|subject| subject.trim() != permission.title.trim()),
            |block, subject| {
                block.child(
                    div()
                        .font_family(frame.mono.clone())
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .child(subject),
                )
            },
        )
        .child(
            div()
                .pt_0p5()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(options),
        )
        .into_any_element()
}

/// A turn's sub-agents as one card: a line with their mark, how many and how they
/// stand ("3 sub-agents · 2 running · 1 done"), how long they have run and what they
/// cost; opened, each agent's line, which unfolds to its task, steps and answer, and
/// what went wrong with a call that failed.
fn render_agent_card(
    index: usize,
    card: &timeline::AgentCard,
    rows: &[ChatRow],
    frame: &RowFrame,
) -> AnyElement {
    let muted = frame.muted();
    let calls: Vec<(usize, &ToolRow, &[OpenAgent])> = card
        .calls
        .iter()
        .filter_map(|&at| match rows.get(at) {
            Some(ChatRow::Tool {
                tool, open_agents, ..
            }) => Some((at, tool.as_ref(), open_agents.as_slice())),
            _ => None,
        })
        .collect();
    let agents: Vec<&ChatAgent> = calls
        .iter()
        .flat_map(|(_, tool, _)| tool.agents.iter().map(|row| &row.agent))
        .collect();
    let count = |status: ChatToolStatus| {
        agents
            .iter()
            .filter(|agent| match status {
                ChatToolStatus::Running => agent.status.is_open(),
                status => agent.status == status,
            })
            .count()
    };
    let mut label = vec![format!(
        "{} {}",
        agents.len(),
        if agents.len() == 1 {
            "sub-agent"
        } else {
            "sub-agents"
        }
    )];
    for (status, word) in [
        (ChatToolStatus::Running, "running"),
        (ChatToolStatus::Completed, "done"),
        (ChatToolStatus::Failed, "failed"),
        (ChatToolStatus::Stopped, "stopped"),
    ] {
        let count = count(status);
        if count > 0 {
            label.push(format!("{count} {word}"));
        }
    }
    // From the first start to the last end, still counting while one runs.
    let (mut start, mut end) = (u64::MAX, 0);
    for agent in &agents {
        if let Some(started) = agent.started_ms {
            start = start.min(started);
            end = end.max(if agent.status.is_open() {
                now_ms()
            } else {
                started + agent.duration_ms
            });
        }
    }
    let elapsed = if end > start {
        Some(duration_label(end - start))
    } else {
        agents
            .iter()
            .map(|agent| agent.duration_ms)
            .max()
            .filter(|ms| *ms > 0)
            .map(duration_label)
    };
    let costs: Vec<f64> = agents.iter().filter_map(|agent| agent.cost).collect();
    let cost = (!costs.is_empty()).then(|| cost_label(costs.iter().sum(), None));
    let micro = |text: String| {
        div()
            .flex_none()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(muted)
            .child(text)
    };
    let head = div()
        .id(("chat-agent-card", index))
        .relative()
        .h(ui_rems(HEIGHT_CONTROL))
        .px_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(ui_rems(RADIUS_CONTROL))
        .cursor_pointer()
        .child(frame.hover_fill())
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .child(controls::glyph(
            if card.open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            muted,
        ))
        .child(agents_mark(
            frame.mark,
            agents.iter().map(|agent| agent.status),
            &frame.colors,
        ))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(label.remove(0)),
        )
        .when(!label.is_empty(), |head| {
            head.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .child(label.join(" · ")),
            )
        })
        .child(div().flex_1())
        .children(elapsed.map(micro))
        .children(cost.map(micro))
        .on_click(frame.act(move |this, chat, _, _| this.toggle_chat_card(chat, index)));
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(head)
        .when(card.open, |card| {
            card.child(
                div()
                    .ml_6()
                    .flex()
                    .flex_col()
                    .when_some(
                        frame.disclosure_opacity(Disclosure::AgentCard(index)),
                        |body, alpha| body.opacity(alpha),
                    )
                    .children(calls.iter().flat_map(|(at, tool, open_agents)| {
                        let agents = tool.agents.iter().enumerate().map(|(position, agent)| {
                            let open = open_agents.iter().find(|open| open.id == agent.agent.id);
                            render_agent(*at, position, agent, open, frame)
                        });
                        let failure = tool.failure.clone().map(|failure| {
                            div()
                                .px_1()
                                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                                .text_color(color(frame.colors.error))
                                .child(failure)
                                .into_any_element()
                        });
                        agents.chain(failure).collect::<Vec<_>>()
                    })),
            )
        })
        .into_any_element()
}

/// Most dots the agents' mark draws; more agents show as `+N`.
const MAX_AGENT_DOTS: usize = 8;

/// Sub-agents' mark: the harness's own mark, muted (they are more of it), then a dot
/// per agent: a ring while it waits (muted) or runs (accent), filled once it ends: green
/// when done, red when it failed, muted when stopped. Static, so it never repaints by
/// itself.
pub(super) fn agents_mark(
    mark: &'static str,
    statuses: impl IntoIterator<Item = ChatToolStatus>,
    colors: &ThemeColors,
) -> Div {
    let statuses: Vec<ChatToolStatus> = statuses.into_iter().collect();
    let more = statuses.len().saturating_sub(MAX_AGENT_DOTS);
    let ghost = color(modal_text_color(colors.muted, colors));
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(ui_rems(3.0))
        .child(
            gpui::svg()
                .path(mark)
                .flex_none()
                .size(ui_rems(ICON_GLYPH))
                .text_color(ghost),
        )
        .children(statuses.into_iter().take(MAX_AGENT_DOTS).map(|status| {
            let (tint, ring) = match status {
                ChatToolStatus::Pending => (colors.muted, true),
                ChatToolStatus::Running => (colors.accent, true),
                ChatToolStatus::Completed => (colors.added, false),
                ChatToolStatus::Failed => (colors.error, false),
                ChatToolStatus::Stopped => (colors.muted, false),
            };
            let dot = div().flex_none().size(ui_rems(DOT)).rounded_full();
            if ring {
                dot.border_1().border_color(color(tint))
            } else {
                dot.bg(color(tint))
            }
        }))
        .when(more > 0, |mark| {
            mark.child(
                div()
                    .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                    .text_color(color(modal_text_color(colors.muted, colors)))
                    .child(format!("+{more}")),
            )
        })
}

/// An unfolded tool call: its edits as diffs, else its command or input; then its
/// output.
fn render_tool_body(index: usize, row: &ToolRow, frame: &RowFrame) -> AnyElement {
    let tool = &row.tool;
    div()
        .ml_6()
        .flex()
        .flex_col()
        .gap_1()
        .when_some(
            frame.disclosure_opacity(Disclosure::RowBody(index)),
            |body, alpha| body.opacity(alpha),
        )
        .children(
            row.diffs
                .iter()
                .zip(&tool.diffs)
                .enumerate()
                .map(|(block, (diff, edit))| render_diff(index, block, diff, edit, frame)),
        )
        .when_some(row.command.clone(), |body, command| {
            body.child(command_line(index, command, frame))
        })
        .when_some(row.input.as_ref(), |body, input| {
            body.child(tool_text(input, false, frame))
        })
        .when_some(row.output.as_ref(), |body, output| {
            body.child(tool_output(index, row, output, frame))
        })
        .when_some(row.open_diff.clone(), |body, path| {
            body.child(
                div().child(
                    text_button(("chat-open-edit", index), "Open in diff")
                        .ghost()
                        .disabled_because(frame.diff_refusal)
                        .on_click(frame.act(move |this, chat, window, cx| {
                            this.open_chat_diff(chat, &path, window, cx);
                        })),
                ),
            )
        })
        .into_any_element()
}

/// A sub-agent: one line (a disclosure chevron, status, name, type, what it does or
/// answered, time, cost) that unfolds anywhere on it, running or not, to its task, its
/// steps and, once it answered, its answer.
fn render_agent(
    index: usize,
    position: usize,
    row: &AgentRow,
    open: Option<&OpenAgent>,
    frame: &RowFrame,
) -> AnyElement {
    let agent = &row.agent;
    let muted = frame.muted();
    let doing = match (&agent.result, agent.status.is_open()) {
        (Some(result), false) => Some(first_line(result)),
        _ => agent.activity.as_deref().map(SharedString::from),
    };
    let micro = |text: SharedString| {
        div()
            .flex_none()
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(muted)
            .child(text)
    };
    let id = agent.id.clone();
    let head = div()
        .id(("chat-agent", index * 1000 + position))
        .relative()
        .h(ui_rems(HEIGHT_CONTROL))
        .px_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(ui_rems(RADIUS_CONTROL))
        .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
        .child(frame.hover_fill())
        .child(controls::glyph(
            if open.is_some() {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            muted,
        ))
        .child(div().flex_none().child(tool_status(agent.status, frame)))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .child(agent.id.clone()),
        )
        .when(!agent.agent.is_empty(), |head| {
            head.child(micro(agent.agent.clone().into()))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(muted)
                .children(doing),
        )
        .when_some(agent_time(agent), |head, time| {
            head.child(micro(time.into()))
        })
        .when_some(agent.cost, |head, cost| {
            head.child(micro(cost_label(cost, None).into()))
        })
        .cursor_pointer()
        .on_click(frame.act(move |this, chat, _, _| {
            this.toggle_chat_agent(chat, index, &id, AgentPart::Line);
        }));
    div()
        .flex()
        .flex_col()
        .child(head)
        .when_some(open, |agent_row, open| {
            let task = agent
                .assignment
                .as_deref()
                .filter(|task| !task.trim().is_empty());
            agent_row.child(
                div()
                    .ml_6()
                    .pt_0p5()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(frame.agent_line_opacity(index, &agent.id), |body, alpha| {
                        body.opacity(alpha)
                    })
                    .children(task.map(|task| {
                        agent_task(index, position, agent, task, open.whole_task, frame)
                    }))
                    .children(agent_steps(index, position, agent, open.all_steps, frame))
                    .when_some(row.result.as_ref(), |body, result| {
                        body.child(agent_result(agent, result, frame))
                    }),
            )
        })
        .into_any_element()
}

/// A muted line of an open sub-agent, as high as a step: its task's label, how many
/// steps came before the ones listed. With `fold` (the line's element name and the part)
/// a click folds or unfolds that part of sub-agent `agent` of the call at row `index`,
/// and the line looks clickable as the agent's own does.
fn agent_note(
    label: SharedString,
    fold: Option<(&'static str, AgentPart)>,
    index: usize,
    position: usize,
    agent: &str,
    frame: &RowFrame,
) -> AnyElement {
    let note = div()
        .h(ui_rems(HEIGHT_INLINE))
        .px_1()
        .flex()
        .items_center()
        .rounded(ui_rems(RADIUS_CONTROL))
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .text_color(frame.muted())
        .whitespace_nowrap();
    let Some((name, part)) = fold else {
        return note.child(label).into_any_element();
    };
    let agent = agent.to_owned();
    note.id((name, index * 1000 + position))
        .relative()
        .cursor_pointer()
        .child(frame.hover_fill())
        .child(label)
        .on_click(frame.act(move |this, chat, _, _| {
            this.toggle_chat_agent(chat, index, &agent, part);
        }))
        .into_any_element()
}

/// The start of a sub-agent's `task` that shows at first: its first lines with text, up
/// to `TASK_PREVIEW_CHARS` characters, ending in `…` when more follows; and whether
/// more does.
fn task_preview(task: &str) -> (SharedString, bool) {
    let mut lines = task
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty());
    let mut preview = lines
        .by_ref()
        .take(TASK_PREVIEW_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let mut more = lines.next().is_some();
    let cut = preview
        .char_indices()
        .nth(TASK_PREVIEW_CHARS)
        .map(|(end, _)| end);
    if let Some(end) = cut {
        preview.truncate(end);
        preview.truncate(preview.trim_end().len());
        more = true;
    }
    if more {
        preview.push_str(" …");
    }
    (preview.into(), more)
}

/// A sub-agent's task under its label: muted, its first lines until the reader asks for
/// all of a long one.
fn agent_task(
    index: usize,
    position: usize,
    agent: &ChatAgent,
    task: &str,
    whole: bool,
    frame: &RowFrame,
) -> AnyElement {
    let (preview, long) = task_preview(task);
    let label = match (long, whole) {
        (false, _) => "Task",
        (true, false) => "Task · Show all",
        (true, true) => "Task · Show less",
    };
    div()
        .flex()
        .flex_col()
        .child(agent_note(
            label.into(),
            long.then_some(("chat-agent-task", AgentPart::Task)),
            index,
            position,
            &agent.id,
            frame,
        ))
        .child(
            div()
                .px_1()
                .min_w_0()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(frame.muted())
                .child(if long && whole {
                    SharedString::from(task.trim().to_owned())
                } else {
                    preview
                }),
        )
        .into_any_element()
}

/// Which of the `held` steps the daemon sent for a sub-agent its open line lists: the
/// latest `LATEST_AGENT_STEPS`, or all once the reader asked (`all`). With them the
/// muted line over the list and whether a click on it switches between the two: how
/// many earlier steps a click shows (or the way back), and how many of the agent's
/// `calls` are older than what the daemon holds.
fn shown_steps(held: usize, calls: u64, all: bool) -> (Range<usize>, Option<(String, bool)>) {
    let earlier = |count: u64| {
        if count == 1 {
            "1 earlier step".to_owned()
        } else {
            format!("{count} earlier steps")
        }
    };
    let dropped = calls.saturating_sub(held as u64);
    // One step more than the latest is listed: a line saying so would take its place.
    let folds = held > LATEST_AGENT_STEPS + 1;
    let start = if folds && !all {
        held - LATEST_AGENT_STEPS
    } else {
        0
    };
    let line = match (folds, dropped) {
        (false, 0) => None,
        (false, _) if held == 0 => Some((
            format!(
                "{dropped} {} no longer kept",
                if dropped == 1 { "step" } else { "steps" }
            ),
            false,
        )),
        (false, _) => Some((format!("{} no longer kept", earlier(dropped)), false)),
        (true, 0) if all => Some((format!("Show only the latest {LATEST_AGENT_STEPS}"), true)),
        (true, 0) => Some((earlier(start as u64), true)),
        (true, _) if all => Some((
            format!(
                "Show only the latest {LATEST_AGENT_STEPS} · {} no longer kept",
                earlier(dropped)
            ),
            true,
        )),
        (true, _) => Some((
            format!(
                "{} · {dropped} before them no longer kept",
                earlier(start as u64)
            ),
            true,
        )),
    };
    (start..held, line)
}

/// A step's status as its mark shows it: one still running once its agent ended did not
/// finish, so it shows as stopped instead of spinning.
fn step_status(step: ChatToolStatus, agent: ChatToolStatus) -> ChatToolStatus {
    if step.is_open() && !agent.is_open() {
        ChatToolStatus::Stopped
    } else {
        step
    }
}

/// An open sub-agent's steps, a line each (the tool rows' status mark, then its text cut
/// to the line): the latest under a line saying how many came before, which a click
/// shows. Nothing when it made no step, but a note while it may still make one.
fn agent_steps(
    index: usize,
    position: usize,
    agent: &ChatAgent,
    all: bool,
    frame: &RowFrame,
) -> Option<Div> {
    let (shown, line) = shown_steps(agent.steps.len(), agent.tool_count, all);
    let line: Option<(SharedString, Option<(&'static str, AgentPart)>)> = match line {
        Some((label, folds)) => Some((
            label.into(),
            folds.then_some(("chat-agent-steps", AgentPart::Steps)),
        )),
        None if shown.is_empty() && agent.status.is_open() => Some(("No steps yet".into(), None)),
        None => None,
    };
    if shown.is_empty() && line.is_none() {
        return None;
    }
    let muted = frame.muted();
    Some(
        div()
            .flex()
            .flex_col()
            .children(
                line.map(|(label, fold)| {
                    agent_note(label, fold, index, position, &agent.id, frame)
                }),
            )
            .children(agent.steps[shown].iter().map(|step| {
                div()
                    .h(ui_rems(HEIGHT_INLINE))
                    .px_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .child(tool_status(step_status(step.status, agent.status), frame)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(muted)
                            .child(step.text.clone()),
                    )
            })),
    )
}

/// What a sub-agent answered: a label naming its model and tool calls over the Markdown,
/// selectable, links open.
fn agent_result(agent: &ChatAgent, view: &Entity<TextViewState>, frame: &RowFrame) -> AnyElement {
    let mut label = String::from("Result");
    if let Some(model) = &agent.model {
        label.push_str(" · ");
        label.push_str(model);
    }
    match agent.tool_count {
        0 => {}
        1 => label.push_str(" · 1 tool call"),
        count => label.push_str(&format!(" · {count} tool calls")),
    }
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(frame.muted())
                .child(label),
        )
        .child(
            frame
                .message(view)
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .font_weight(FontWeight::NORMAL)
                .text_color(color(modal_text_color(
                    if agent.status == ChatToolStatus::Failed {
                        frame.colors.error
                    } else {
                        frame.colors.foreground
                    },
                    &frame.colors,
                ))),
        )
        .into_any_element()
}

/// A tool's input or output: its code block, selectable with Copy, which scrolls once
/// tall; on a quiet fill without a border, as tool activity stays light.
fn tool_text(view: &Entity<TextViewState>, error: bool, frame: &RowFrame) -> AnyElement {
    let mut code_block = StyleRefinement::default()
        .max_h(ui_rems(TOOL_TEXT_MAX_HEIGHT))
        .px_2()
        .py_1p5()
        .border_0()
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE));
    code_block.overflow.y = Some(gpui::Overflow::Scroll);
    TextView::new(view)
        .selectable(true)
        .code_block_actions(copy_code_button)
        .style(TextViewStyle::default().code_block(code_block))
        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
        .when(error, |text| text.text_color(color(frame.colors.error)))
        .into_any_element()
}

/// The command a call runs, whole, in the code font after a `$`, with a button that
/// copies it.
fn command_line(index: usize, command: SharedString, frame: &RowFrame) -> AnyElement {
    let copied = command.clone();
    div()
        .flex()
        .items_start()
        .gap_1()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_1()
                .py_0p5()
                .overflow_hidden()
                .font_family(frame.mono.clone())
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .text_color(frame.muted())
                .child(format!("$ {command}")),
        )
        .child(
            icon_button(("chat-copy-command", index), IconName::Copy, "Copy command").on_click(
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string()));
                },
            ),
        )
        .into_any_element()
}

/// A call's output, error-tinted when it failed: its last `TOOL_OUTPUT_TAIL_LINES`
/// lines under a line saying how many came before, which a click shows; once shown, the
/// line folds them again.
fn tool_output(
    index: usize,
    row: &ToolRow,
    view: &Entity<TextViewState>,
    frame: &RowFrame,
) -> AnyElement {
    let earlier = row.output_lines.saturating_sub(TOOL_OUTPUT_TAIL_LINES);
    let fold = (earlier > 0).then(|| {
        let label = match (row.all_output, earlier) {
            (true, _) => format!("Show only the last {TOOL_OUTPUT_TAIL_LINES} lines"),
            (false, 1) => "1 earlier line · Show all".to_owned(),
            (false, _) => format!("{earlier} earlier lines · Show all"),
        };
        div()
            .id(("chat-tool-output", index))
            .relative()
            .h(ui_rems(HEIGHT_INLINE))
            .px_1()
            .flex()
            .items_center()
            .rounded(ui_rems(RADIUS_CONTROL))
            .cursor_pointer()
            .child(frame.hover_fill())
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .text_color(frame.muted())
            .whitespace_nowrap()
            .child(label)
            .on_click(frame.act(move |this, chat, _, cx| {
                this.toggle_chat_output(chat, index, cx);
            }))
    });
    div()
        .flex()
        .flex_col()
        .children(fold)
        .child(tool_text(
            view,
            row.tool.status == ChatToolStatus::Failed,
            frame,
        ))
        .into_any_element()
}

/// One edited file: its language, path and changes with Open in diff, then its lines
/// in the diff view's colours: syntax by the file's language, `+` and `−` as added and
/// removed. `edit` holds the texts `diff` was made from.
pub(super) fn render_diff(
    index: usize,
    block: usize,
    diff: &DiffBlock,
    edit: &ChatDiff,
    frame: &RowFrame,
) -> AnyElement {
    let path = diff.path.clone();
    let open = text_button(("chat-open-diff", index * 1000 + block), "Open in diff")
        .ghost()
        .disabled_because(frame.diff_refusal)
        .on_click(frame.act(move |this, chat, window, cx| {
            this.open_chat_diff(chat, &path, window, cx);
        }));
    let added = color(frame.colors.added);
    let removed = color(frame.colors.removed);
    let syntax = diff.syntax(edit, &frame.syntax);
    let lines = diff.lines.as_ref().map(|lines| {
        lines
            .iter()
            .zip(syntax.iter())
            .map(|(line, styles)| match line {
                DiffText::Line { kind, text, .. } => {
                    let (marker, tint, background) = match kind {
                        LineKind::Added => ("+", added, Some(added.opacity(0.12))),
                        LineKind::Removed => ("−", removed, Some(removed.opacity(0.12))),
                        LineKind::Context | LineKind::Formatting => (" ", frame.muted(), None),
                    };
                    div()
                        .flex()
                        .px_1()
                        .when_some(background, |line, background| line.bg(background))
                        .child(
                            div()
                                .flex_none()
                                .w(ui_rems(14.0))
                                .text_color(tint)
                                .child(marker),
                        )
                        .child(div().min_w_0().child(
                            StyledText::new(text.clone()).with_highlights(styles.iter().cloned()),
                        ))
                        .into_any_element()
                }
                DiffText::Fold(hidden) => div()
                    .px_1()
                    .text_color(frame.muted())
                    .child(format!("⋯ {hidden} unchanged lines"))
                    .into_any_element(),
            })
    });
    div()
        .flex()
        .flex_col()
        .rounded(ui_rems(RADIUS_CARD))
        .border_1()
        .border_color(color(frame.colors.border))
        .overflow_hidden()
        .child(
            div()
                .h(ui_rems(HEIGHT_ROW))
                .pl_2()
                .pr_1()
                .flex()
                .items_center()
                .gap_2()
                .bg(color(frame.colors.surface))
                .when_some(diff.language, |head, language| {
                    head.child(language.image(frame.dark))
                })
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(frame.mono.clone())
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .child(diff.label.clone()),
                )
                .child(change_counts(diff.added, diff.removed, frame))
                .child(div().flex_1())
                .child(open),
        )
        .child(
            div()
                .py_1()
                .flex()
                .flex_col()
                .font_family(frame.mono.clone())
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .map(|body| match lines {
                    Some(lines) => body.children(lines),
                    None => body.child(
                        div()
                            .px_2()
                            .text_color(frame.muted())
                            .child("Too large to show here"),
                    ),
                })
                .when(diff.more > 0, |body| {
                    body.child(
                        div()
                            .px_2()
                            .text_color(frame.muted())
                            .child(format!("{} more lines in the diff view", diff.more)),
                    )
                }),
        )
        .into_any_element()
}

#[cfg(test)]
pub(super) fn test_tool_row_with_diffs(diffs: Vec<DiffBlock>, raw_diffs: Vec<ChatDiff>) -> ChatRow {
    ChatRow::Tool {
        tool: Rc::new(ToolRow {
            tool: ChatTool {
                id: "t".into(),
                name: Some("edit".into()),
                title: "Edit".into(),
                kind: "edit".into(),
                status: ChatToolStatus::Completed,
                input: None,
                output: None,
                locations: Vec::new(),
                diffs: raw_diffs,
                agents: Vec::new(),
                waits_on_agents: false,
                started_ms: 0,
                ended_ms: Some(1),
            },
            verb: "Edit",
            icon: IconName::FilePen,
            language: None,
            target: None,
            diffs,
            added: 0,
            removed: 0,
            command: None,
            failure: None,
            input: None,
            output: None,
            open_diff: None,
            all_output: false,
            output_lines: 0,
            agents: Vec::new(),
        }),
        open: None,
        open_agents: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_table_preserves_the_measured_word_width_at_chat_and_display_zoom() {
        // Kit rounds the whole column up, but layout rounds each inset
        // separately. At 17 px, two 13.6 px insets would take 28 px from
        // a 122 px column and split a word that measured 94.375 px.
        for (body, scale) in [(10.0, 1.25), (17.0, 1.0), (19.0, 1.5), (32.0, 2.0)] {
            let style = message_style(px(body), scale);
            let rem = px(DEFAULT_REM * body / UI_BODY_TEXT_SIZE);
            let side = |padding| {
                let Some(gpui::DefiniteLength::Absolute(length)) = padding else {
                    panic!("Kit needs an explicit inset to measure a scaled cell");
                };
                f32::from(length.to_pixels(rem)) * scale
            };
            let left = side(style.table_cell.padding.left);
            let right = side(style.table_cell.padding.right);
            let expected = f32::from(gpui::rems(0.75).to_pixels(rem)) * scale;
            assert!((left - expected).abs() <= 0.5 && (right - expected).abs() <= 0.5);
            let word = 94.375;
            let column = (word + left + right).ceil();
            assert!(
                column - left.round() - right.round() >= word,
                "{body}@{scale}"
            );
        }
    }

    #[test]
    fn a_tool_head_shows_the_first_line_of_a_title_with_line_breaks() {
        assert_eq!(
            first_line("[py] Listing commands\nimport json\n"),
            "[py] Listing commands …"
        );
        assert_eq!(first_line("\n  \ncargo test\n\n"), "cargo test");
        assert_eq!(first_line("ls -la"), "ls -la");
    }

    fn tool(id: &str, kind: &str, input: Option<&str>) -> ChatTool {
        ChatTool {
            id: id.into(),
            name: None,
            title: "Tool".into(),
            kind: kind.into(),
            status: ChatToolStatus::Running,
            input: input.map(str::to_owned),
            output: None,
            diffs: Vec::new(),
            locations: Vec::new(),
            started_ms: 1,
            ended_ms: None,
            agents: Vec::new(),
            waits_on_agents: false,
        }
    }

    #[test]
    fn wave_navigation_opens_running_and_finished_agent_details() {
        let call = |id: &str| {
            let mut task = tool(id, "other", None);
            task.agents.push(ChatAgent {
                id: id.into(),
                agent: "sonic".into(),
                status: ChatToolStatus::Running,
                activity: Some("Reading the sample".into()),
                tool_count: 1,
                started_ms: Some(1),
                duration_ms: 0,
                cost: None,
                model: None,
                assignment: Some("Review the sample".into()),
                result: None,
                steps: Vec::new(),
            });
            ChatRow::Tool {
                tool: Rc::new(ToolRow {
                    agents: task
                        .agents
                        .iter()
                        .cloned()
                        .map(|agent| AgentRow {
                            agent,
                            result: None,
                        })
                        .collect(),
                    tool: task,
                    verb: "Task",
                    icon: IconName::Check,
                    language: None,
                    target: None,
                    diffs: Vec::new(),
                    added: 0,
                    removed: 0,
                    command: None,
                    failure: None,
                    input: None,
                    output: None,
                    open_diff: None,
                    all_output: false,
                    output_lines: 0,
                }),
                open: Some(false),
                open_agents: Vec::new(),
            }
        };
        let mut rows = [call("old"), call("A"), call("B")];
        let tools = [1, 2];
        for &index in &tools {
            rows[index].unfold(None);
            let ChatRow::Tool {
                tool,
                open,
                open_agents,
            } = &mut rows[index]
            else {
                unreachable!();
            };
            assert_eq!(*open, Some(true));
            assert_eq!(open_agents.len(), 1);
            assert_eq!(open_agents[0].id, tool.agents[0].agent.id);
            open_agents[0].whole_task = true;
            // The same expanded line survives its running-to-completed transition.
            let tool = Rc::get_mut(tool).unwrap();
            tool.agents[0].agent.status = ChatToolStatus::Completed;
            tool.agents[0].agent.result = Some("Review complete".into());
            rows[index].unfold(None);
            let ChatRow::Tool { open_agents, .. } = &rows[index] else {
                unreachable!();
            };
            assert_eq!(open_agents.len(), 1);
            assert!(open_agents[0].whole_task);
            let id = open_agents[0].id.clone();
            rows[index].toggle_agent(&id, AgentPart::Line);
            let ChatRow::Tool { open_agents, .. } = &rows[index] else {
                unreachable!();
            };
            assert!(open_agents.is_empty());
            rows[index].unfold(Some(&id));
        }
    }

    #[test]
    fn running_agents_and_their_summary_read_short() {
        let agent = |id: &str, status: ChatToolStatus| ChatAgent {
            id: id.into(),
            agent: "sonic".into(),
            status,
            activity: None,
            tool_count: 0,
            started_ms: None,
            duration_ms: 12_000,
            cost: None,
            model: None,
            assignment: None,
            result: None,
            steps: Vec::new(),
        };
        let mut task = tool("t", "other", None);
        task.agents = vec![
            agent("TaskA", ChatToolStatus::Completed),
            agent("TaskB", ChatToolStatus::Running),
        ];
        let entries = [
            ChatEntry::Cancelled,
            ChatEntry::Tool(Box::new(task.clone())),
        ];
        let running = running_agents(&entries);
        assert_eq!(running.len(), 1);
        assert_eq!((running[0].0, running[0].1.id.as_str()), (1, "TaskB"));
        assert_eq!(agent_time(&task.agents[0]).as_deref(), Some("12s"));
        let summary = |count, cost| compi_protocol::chat::ChatAgentsFinished {
            tool: 1,
            count,
            duration_ms: 15_000,
            cost,
        };
        let finished = |count| ChatEntry::AgentsFinished(summary(count, None));
        assert!(continues(&finished(2), &finished(2)));
        assert!(!continues(&finished(2), &finished(3)));
    }

    #[test]
    fn an_open_agent_lists_its_latest_steps_under_a_count_of_the_earlier() {
        let line = |label: &str, folds: bool| Some((label.to_owned(), folds));
        // A few steps all show, with nothing over them.
        assert_eq!(shown_steps(0, 0, false), (0..0, None));
        assert_eq!(shown_steps(10, 10, false), (0..10, None));
        // One more than the latest shows too: a line saying so would take its place.
        assert_eq!(shown_steps(11, 11, false), (0..11, None));
        assert_eq!(
            shown_steps(12, 12, false),
            (2..12, line("2 earlier steps", true))
        );
        assert_eq!(
            shown_steps(44, 44, false),
            (34..44, line("34 earlier steps", true))
        );
        // Asked for, they all show, with the way back.
        assert_eq!(
            shown_steps(44, 44, true),
            (0..44, line("Show only the latest 10", true))
        );
        // The daemon holds only an agent's latest steps: the line counts the ones it
        // dropped apart, as a click cannot show them.
        let held = compi_protocol::chat::MAX_CHAT_AGENT_STEPS;
        assert_eq!(
            shown_steps(held, held as u64 + 34, false),
            (
                held - 10..held,
                line("190 earlier steps · 34 before them no longer kept", true)
            )
        );
        assert_eq!(
            shown_steps(held, held as u64 + 34, true),
            (
                0..held,
                line(
                    "Show only the latest 10 · 34 earlier steps no longer kept",
                    true
                )
            )
        );
        // With too few left to fold, the line only says so.
        assert_eq!(
            shown_steps(5, 6, false),
            (0..5, line("1 earlier step no longer kept", false))
        );
        assert_eq!(
            shown_steps(0, 12, false),
            (0..0, line("12 steps no longer kept", false))
        );
        // A count behind the steps drops nothing.
        assert_eq!(shown_steps(3, 2, false), (0..3, None));
        // A step still running once its agent ended did not finish.
        let (running, done) = (ChatToolStatus::Running, ChatToolStatus::Completed);
        assert_eq!(step_status(running, running), running);
        assert_eq!(step_status(running, done), ChatToolStatus::Stopped);
        assert_eq!(
            step_status(ChatToolStatus::Pending, ChatToolStatus::Failed),
            ChatToolStatus::Stopped
        );
        assert_eq!(
            step_status(ChatToolStatus::Failed, done),
            ChatToolStatus::Failed
        );
    }

    #[test]
    fn a_long_task_shows_its_start_until_asked_for() {
        let preview = |task: &str| {
            let (text, long) = task_preview(task);
            (text.to_string(), long)
        };
        assert_eq!(preview("Fix the bug"), ("Fix the bug".to_owned(), false));
        // Blank lines are left out, so three lines with text all show.
        assert_eq!(
            preview("\n# Goal\n\nOne\n  Two  \n"),
            ("# Goal\nOne\n  Two".to_owned(), false)
        );
        assert_eq!(preview("A\nB\nC\nD"), ("A\nB\nC …".to_owned(), true));
        // One long line is cut between characters, not inside one.
        assert_eq!(
            preview(&"é".repeat(TASK_PREVIEW_CHARS + 60)),
            (format!("{} …", "é".repeat(TASK_PREVIEW_CHARS)), true)
        );
    }

    #[test]
    fn entries_that_went_on_keep_their_rows() {
        let agent = |text: &str| ChatEntry::Agent { text: text.into() };
        let call = |id: &str| ChatEntry::Tool(Box::new(tool(id, "read", None)));
        assert!(continues(&agent("Hel"), &agent("Hello")));
        assert!(!continues(&agent("Hello"), &agent("Help")));
        assert!(!continues(
            &agent("Hi"),
            &ChatEntry::User {
                text: "Hi".into(),
                files: Vec::new(),
                images: Vec::new(),
                sent_ms: None,
                ended_ms: None,
            }
        ));
        assert!(continues(&call("1"), &call("1")));
        assert!(!continues(&call("1"), &call("2")));
        assert!(continues(&ChatEntry::Cancelled, &ChatEntry::Cancelled));
    }

    #[test]
    fn tool_targets_are_paths_in_the_folder_or_the_input() {
        let mut read = tool("1", "read", None);
        read.locations = vec!["/work/src/main.rs".into()];
        assert_eq!(tool_target(&read, "/work").as_deref(), Some("src/main.rs"));
        let run = tool("2", "execute", Some(r#"{ "command": "cargo test" }"#));
        assert_eq!(tool_target(&run, "/work").as_deref(), Some("cargo test"));
        assert_eq!(tool_kind(&run).0, "Run");
        assert_eq!(tool_target(&tool("3", "other", None), "/work"), None);
        assert_eq!(relative_to(r"C:\work\a.rs", r"C:\work\"), "a.rs");
        assert_eq!(relative_to("/elsewhere/a.rs", "/work"), "/elsewhere/a.rs");
    }

    #[test]
    fn only_a_file_read_or_edited_takes_a_language_icon() {
        let mut read = tool("1", "read", None);
        read.locations = vec!["/work/src/main.rs".into()];
        assert_eq!(tool_language(&read, "/work"), Some(LanguageIcon::Rust));
        read.locations = vec!["/work/App/ContentView.swift".into()];
        assert_eq!(tool_language(&read, "/work"), Some(LanguageIcon::Swift));
        let edit = tool("2", "edit", Some(r#"{ "path": "/work/web/app.ts" }"#));
        assert_eq!(
            tool_language(&edit, "/work"),
            Some(LanguageIcon::TypeScript)
        );
        let notes = tool("3", "read", Some(r#"{ "path": "/work/notes.txt" }"#));
        assert_eq!(tool_language(&notes, "/work"), None);
        // A command or a pattern that ends like a file's name is not a file.
        let run = tool("4", "execute", Some(r#"{ "command": "python build.py" }"#));
        assert_eq!(tool_language(&run, "/work"), None);
        let search = tool("5", "search", Some(r#"{ "pattern": "*.rs" }"#));
        assert_eq!(tool_language(&search, "/work"), None);
    }

    #[test]
    fn json_tool_text_reads_as_aligned_fields() {
        let text = json_text(
            r#"{
                "i": "Asking color preference",
                "questions": [{
                    "id": "color",
                    "question": "Red or blue?",
                    "options": [{ "label": "Red" }, { "label": "Blue" }],
                    "multi": false
                }],
                "command": "ls -la\npwd",
                "env": { "CI": true, "skip": null },
                "tags": []
            }"#,
        );
        // In the harness's order.
        assert_eq!(
            text.as_deref(),
            Some(
                "i:    Asking color preference\n\
                 questions:\n  \
                   - id:       color\n    \
                     question: Red or blue?\n    \
                     options:  Red, Blue\n    \
                     multi:    false\n\
                 command: |\n  \
                   ls -la\n  \
                   pwd\n\
                 env:\n  \
                   CI:   true\n  \
                   skip: none\n\
                 tags: none"
            )
        );
        // Plain text, a lone JSON number and cut-off JSON stay as they are.
        assert_eq!(json_text("total 8"), None);
        assert_eq!(json_text("42"), None);
        assert_eq!(json_text(r#"{"command": "ls"#), None);
        // A fence outlasts any backticks in the text.
        assert_eq!(tool_markdown("a ``` b"), "````\na ``` b\n````");
    }

    #[test]
    fn a_tool_output_shows_its_last_lines() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a\nb\nc", 3), "a\nb\nc");
        assert_eq!(last_lines("a\nb\nc", 12), "a\nb\nc");
        assert_eq!(last_lines("", 12), "");
    }

    #[test]
    fn a_failed_call_says_its_first_error_line() {
        let line = |output: &str| failure_line(output).map(|line| line.to_string());
        assert_eq!(
            line("\n  \nerror: no such file\nmore detail\n").as_deref(),
            Some("error: no such file")
        );
        assert_eq!(
            line(r#"{ "error": "Permission denied\nat line 2" }"#).as_deref(),
            Some("Permission denied")
        );
        // JSON without an error field reads as its fields do.
        assert_eq!(
            line(r#"{ "code": 2, "text": "x" }"#).as_deref(),
            Some("code: 2")
        );
        assert_eq!(line("   \n"), None);
        let long = "é".repeat(FAILURE_CHARS + 10);
        assert_eq!(
            line(&long).map(|line| line.chars().count()),
            Some(FAILURE_CHARS)
        );
    }

    #[test]
    fn a_command_shows_in_place_of_its_input() {
        let command = |kind: &str, input: &str| {
            tool_command(&tool("1", kind, Some(input))).map(|command| command.to_string())
        };
        assert_eq!(
            command("execute", r#"{ "command": "cargo test", "timeout": 60 }"#).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            command("execute", r#"{ "command": ["bash", "-lc", "ls"] }"#).as_deref(),
            Some("bash -lc ls")
        );
        assert_eq!(command("execute", "ls -la\n").as_deref(), Some("ls -la"));
        assert_eq!(
            command("other", r#"{ "command": "make" }"#).as_deref(),
            Some("make")
        );
        // Only a Run's `cmd` or text is a command.
        assert_eq!(command("other", r#"{ "cmd": "make" }"#), None);
        assert_eq!(command("read", "notes.txt"), None);
    }

    #[test]
    fn the_status_line_reads_the_latest_live_thought_or_call_of_the_running_turn() {
        let user = || ChatEntry::User {
            text: "go".into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: Some(1),
            ended_ms: None,
        };
        let thought = |ended_ms| ChatEntry::Thought {
            text: "hmm".into(),
            started_ms: 1,
            ended_ms,
        };
        let mut run = tool("1", "execute", Some(r#"{ "command": "cargo test" }"#));
        let running = ChatEntry::Tool(Box::new(run.clone()));
        run.status = ChatToolStatus::Completed;
        let finished = ChatEntry::Tool(Box::new(run));

        let entries = [user(), thought(Some(2)), running.clone()];
        assert_eq!(
            live_activity(&entries, "/work"),
            Some((2, "Running cargo test".to_owned()))
        );
        // A thought begun after the call reads first.
        let entries = [user(), running.clone(), thought(None)];
        assert_eq!(
            live_activity(&entries, "/work"),
            Some((2, "Thinking…".to_owned()))
        );
        // Nothing live: the line says Working.
        let entries = [user(), thought(Some(2)), finished];
        assert_eq!(live_activity(&entries, "/work"), None);
        // An earlier turn's call left open does not speak for this one.
        let entries = [running, user()];
        assert_eq!(live_activity(&entries, "/work"), None);
    }

    #[test]
    fn thought_rail_parses_bold_steps_strips_still_and_collapses_repeats() {
        let md = "**Inspecting layout**\nChecking margins.\n\n**Still checking margins**\n\n**Checking margins**\n\nPlain step line";
        let steps = parse_thought_steps(md);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].title, "Inspecting layout");
        assert_eq!(steps[0].body, "Checking margins.");
        assert_eq!(steps[0].count, 1);
        assert_eq!(steps[1].title, "Checking margins");
        assert_eq!(steps[1].count, 2);
        assert_eq!(steps[2].title, "Plain step line");
    }
}
