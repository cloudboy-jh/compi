//! A thread as Markdown, to read or keep outside Compi: its title, agent, folder and
//! dates, then each prompt and reply in full, every run of tool calls folded into one
//! list with a line per call. The model's reasoning and the tools' output stay out.
use compi_protocol::chat::{
    ChatContent, ChatEntry, ChatTool, ChatToolStatus, SessionExportSource, ThreadExport,
};
use std::time::{Duration, UNIX_EPOCH};

/// The longest tool line, in characters.
const TOOL_LINE_CHARS: usize = 200;

/// Only a tool's label and outcome belong in an exported transcript.
pub(super) fn tool(name: &str, title: &str, failed: bool) -> ChatEntry {
    ChatEntry::Tool(Box::new(ChatTool {
        id: String::new(),
        name: (name != title).then(|| name.to_owned()),
        title: title.to_owned(),
        kind: String::new(),
        status: if failed {
            ChatToolStatus::Failed
        } else {
            ChatToolStatus::Completed
        },
        input: None,
        output: None,
        diffs: Vec::new(),
        locations: Vec::new(),
        started_ms: 0,
        ended_ms: None,
        agents: Vec::new(),
        waits_on_agents: false,
    }))
}

pub(super) fn session(
    chat: &ChatContent,
    source: SessionExportSource,
    entries: &[ChatEntry],
) -> Result<ThreadExport, String> {
    if !entries.iter().any(|entry| match entry {
        ChatEntry::User {
            text,
            files,
            images,
            ..
        } => !text.trim().is_empty() || !files.is_empty() || !images.is_empty(),
        ChatEntry::Agent { text } => !text.trim().is_empty(),
        _ => false,
    }) {
        return Err(format!(
            "{} has no readable messages for this session",
            chat.harness.name()
        ));
    }
    let updated = source
        .updated_ms
        .filter(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(*ms)).is_some());
    let times = updated.map(|end| {
        let start = entries.iter().find_map(|entry| match entry {
            ChatEntry::User { sent_ms, .. } => *sent_ms,
            _ => None,
        });
        (start.unwrap_or(end).min(end), end)
    });
    let export = ThreadExport {
        markdown: render(
            Some(&source.title),
            chat.harness.name(),
            source.folder.as_deref().unwrap_or("Unknown folder"),
            times,
            entries,
        ),
        title: Some(source.title),
        updated_ms: updated.unwrap_or_else(super::now_ms),
    };
    if export.markdown.len() > super::HISTORY_BYTES / 6
        && super::json_bytes(&export) > super::HISTORY_BYTES
    {
        return Err("The Markdown exceeds Compi's 8 MiB transfer limit".into());
    }
    Ok(export)
}

/// What a heading last introduced.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Speaker {
    You,
    Agent,
}

/// Thread `chat`, titled `title`, created and last changed at `times` (milliseconds since
/// the epoch), its transcript `entries`, as Markdown.
pub(super) fn markdown(
    title: Option<&str>,
    chat: &ChatContent,
    times: Option<(u64, u64)>,
    entries: &[ChatEntry],
) -> String {
    render(title, chat.harness.name(), &chat.folder, times, entries)
}

fn render(
    title: Option<&str>,
    agent: &str,
    folder: &str,
    times: Option<(u64, u64)>,
    entries: &[ChatEntry],
) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(&one_line(title.unwrap_or("Untitled thread")));
    let mut about = format!("{agent} · {}", code_span(folder));
    if let Some((created_ms, updated_ms)) = times {
        let (created, updated) = (date(created_ms), date(updated_ms));
        about.push_str(" · ");
        about.push_str(&created);
        if updated != created {
            about.push_str(" – ");
            about.push_str(&updated);
        }
    }
    block(&mut out, &about);
    let mut speaker = None;
    let mut tools: Vec<String> = Vec::new();
    let heading = |out: &mut String, speaker: &mut Option<Speaker>, now: Speaker| {
        if *speaker != Some(now) {
            block(
                out,
                &match now {
                    Speaker::You => "## You".to_owned(),
                    Speaker::Agent => format!("## {agent}"),
                },
            );
            *speaker = Some(now);
        }
    };
    for entry in entries {
        // Reasoning and sub-agent totals show nothing, so they don't split a run of calls.
        let silent = match entry {
            ChatEntry::Tool(_) | ChatEntry::Thought { .. } | ChatEntry::AgentsFinished(_) => true,
            ChatEntry::Agent { text } => text.trim().is_empty(),
            _ => false,
        };
        if !silent {
            fold_tools(&mut out, &mut tools);
        }
        match entry {
            ChatEntry::User {
                text,
                files,
                images,
                ..
            } => {
                // Each prompt starts its own section, even one right after another.
                speaker = None;
                heading(&mut out, &mut speaker, Speaker::You);
                if !text.trim().is_empty() {
                    block(&mut out, text.trim_end());
                }
                if !files.is_empty() {
                    let files: Vec<String> = files.iter().map(|file| code_span(file)).collect();
                    block(&mut out, &format!("_Attached: {}_", files.join(", ")));
                }
                if !images.is_empty() {
                    let images: Vec<String> = images.iter().map(|image| code_span(image)).collect();
                    block(&mut out, &format!("_Images: {}_", images.join(", ")));
                }
            }
            ChatEntry::Agent { text } if !text.trim().is_empty() => {
                heading(&mut out, &mut speaker, Speaker::Agent);
                block(&mut out, text.trim_end());
            }
            ChatEntry::Tool(tool) => {
                heading(&mut out, &mut speaker, Speaker::Agent);
                tools.push(tool_line(tool));
            }
            ChatEntry::Error { message } => {
                heading(&mut out, &mut speaker, Speaker::Agent);
                let quoted: Vec<String> = format!("**Error:** {}", message.trim())
                    .lines()
                    .map(|line| format!("> {line}"))
                    .collect();
                block(&mut out, &quoted.join("\n"));
            }
            ChatEntry::Cancelled => block(&mut out, "_Stopped._"),
            ChatEntry::Switch {
                model,
                thought_level,
            } => {
                let changes: Vec<String> = [("Model", model), ("Thinking", thought_level)]
                    .into_iter()
                    .filter_map(|(name, change)| {
                        let change = change.as_ref()?;
                        Some(format!(
                            "{name}: {} → {}",
                            one_line(&change.from),
                            one_line(&change.to)
                        ))
                    })
                    .collect();
                if !changes.is_empty() {
                    block(&mut out, &format!("_{}_", changes.join(" · ")));
                }
            }
            ChatEntry::Agent { .. } | ChatEntry::Thought { .. } | ChatEntry::AgentsFinished(_) => {}
        }
    }
    fold_tools(&mut out, &mut tools);
    out.push('\n');
    out
}

/// Starts `text` as a block of its own, a blank line after what came before.
fn block(out: &mut String, text: &str) {
    if !out.is_empty() {
        while !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    out.push_str(text);
}

/// The tool calls waiting in `tools`, folded into one list.
fn fold_tools(out: &mut String, tools: &mut Vec<String>) {
    if tools.is_empty() {
        return;
    }
    let count = match tools.len() {
        1 => "1 tool call".to_owned(),
        count => format!("{count} tool calls"),
    };
    let mut list = format!("<details><summary>{count}</summary>\n\n");
    for line in tools.drain(..) {
        list.push_str("- ");
        list.push_str(&line);
        list.push('\n');
    }
    list.push_str("\n</details>");
    block(out, &list);
}

/// One line for `tool`: its name, what it did, and how it ended when not well.
fn tool_line(tool: &ChatTool) -> String {
    let mut title = one_line(&tool.title);
    if let Some((end, _)) = title.char_indices().nth(TOOL_LINE_CHARS) {
        title.truncate(end);
        title.push('…');
    }
    let mut line = match tool.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() && name != title => {
            format!("{}: {}", code_span(name), code_span(&title))
        }
        _ => code_span(&title),
    };
    match tool.status {
        ChatToolStatus::Failed => line.push_str(" (failed)"),
        ChatToolStatus::Stopped => line.push_str(" (stopped)"),
        ChatToolStatus::Pending | ChatToolStatus::Running | ChatToolStatus::Completed => {}
    }
    line
}

/// `text` on one line, its whitespace runs single spaces.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` as inline code, fenced by more backticks than any run it holds.
fn code_span(text: &str) -> String {
    let text = one_line(text);
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// The UTC date of `ms` (milliseconds since the epoch), `YYYY-MM-DD`.
fn date(ms: u64) -> String {
    let mut stamp = super::rfc3339(UNIX_EPOCH + Duration::from_millis(ms));
    stamp.truncate(10);
    stamp
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::ContentEnvironment;
    use compi_protocol::chat::{ChatChange, ChatHarness};

    fn chat() -> ChatContent {
        ChatContent {
            id: "chat-1".into(),
            harness: ChatHarness::Claude,
            environment: ContentEnvironment::Host,
            folder: "C:\\work\\app".into(),
            prefer: None,
            session: None,
            worktree: None,
            draft_location: None,
        }
    }

    fn tool(name: Option<&str>, title: &str, status: ChatToolStatus) -> ChatEntry {
        ChatEntry::Tool(Box::new(ChatTool {
            id: title.into(),
            name: name.map(str::to_owned),
            title: title.into(),
            kind: "execute".into(),
            status,
            input: Some("{\"command\": \"secret input\"}".into()),
            output: Some("tool output stays out".into()),
            diffs: Vec::new(),
            locations: Vec::new(),
            started_ms: 0,
            ended_ms: None,
            agents: Vec::new(),
            waits_on_agents: false,
        }))
    }

    fn user(text: &str) -> ChatEntry {
        ChatEntry::User {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: None,
            ended_ms: None,
        }
    }

    #[test]
    fn external_export_uses_the_selected_folder_and_never_saves_an_empty_preview() {
        let source = SessionExportSource {
            id: "external".into(),
            title: "Removed worktree".into(),
            folder: Some("/old/worktree".into()),
            updated_ms: Some(1_765_300_000_000),
        };
        assert!(session(&chat(), source.clone(), &[]).is_err());
        let export = session(&chat(), source, &[user("Original prompt")]).unwrap();
        assert!(
            export
                .markdown
                .starts_with("# Removed worktree\n\nClaude Code · `/old/worktree` · 2025-12-09")
        );
        assert!(export.markdown.contains("## You\n\nOriginal prompt"));
        assert!(!export.markdown.contains(&chat().folder));
    }

    #[test]
    fn prompts_replies_and_tools_read_in_order_without_reasoning_or_output() {
        let entries = vec![
            user("Fix the **build**\n\nIt fails on CI."),
            tool(Some("bash"), "cargo check", ChatToolStatus::Completed),
            ChatEntry::Thought {
                text: "private reasoning".into(),
                started_ms: 0,
                ended_ms: Some(1),
            },
            tool(Some("read"), "Read src/lib.rs", ChatToolStatus::Failed),
            ChatEntry::Agent {
                text: "Fixed it.\n".into(),
            },
            tool(None, "git diff", ChatToolStatus::Completed),
            ChatEntry::Agent {
                text: "Done.".into(),
            },
        ];
        let markdown = markdown(
            Some("Fix build"),
            &chat(),
            Some((1_765_100_000_000, 1_765_300_000_000)),
            &entries,
        );
        assert_eq!(
            markdown,
            "# Fix build\n\
             \n\
             Claude Code · `C:\\work\\app` · 2025-12-07 – 2025-12-09\n\
             \n\
             ## You\n\
             \n\
             Fix the **build**\n\
             \n\
             It fails on CI.\n\
             \n\
             ## Claude Code\n\
             \n\
             <details><summary>2 tool calls</summary>\n\
             \n\
             - `bash`: `cargo check`\n\
             - `read`: `Read src/lib.rs` (failed)\n\
             \n\
             </details>\n\
             \n\
             Fixed it.\n\
             \n\
             <details><summary>1 tool call</summary>\n\
             \n\
             - `git diff`\n\
             \n\
             </details>\n\
             \n\
             Done.\n"
        );
    }

    #[test]
    fn each_prompt_starts_its_own_section_and_notes_attachments_errors_and_switches() {
        let entries = vec![
            ChatEntry::User {
                text: "Look".into(),
                files: vec!["src/a.rs".into()],
                images: vec!["shot.png".into()],
                sent_ms: None,
                ended_ms: None,
            },
            ChatEntry::Cancelled,
            ChatEntry::Switch {
                model: Some(ChatChange {
                    from: "Sonnet".into(),
                    to: "Opus".into(),
                }),
                thought_level: None,
            },
            user("Again"),
            ChatEntry::Error {
                message: "Rate limited\nTry later".into(),
            },
        ];
        let markdown = markdown(None, &chat(), None, &entries);
        assert_eq!(
            markdown,
            "# Untitled thread\n\
             \n\
             Claude Code · `C:\\work\\app`\n\
             \n\
             ## You\n\
             \n\
             Look\n\
             \n\
             _Attached: `src/a.rs`_\n\
             \n\
             _Images: `shot.png`_\n\
             \n\
             _Stopped._\n\
             \n\
             _Model: Sonnet → Opus_\n\
             \n\
             ## You\n\
             \n\
             Again\n\
             \n\
             ## Claude Code\n\
             \n\
             > **Error:** Rate limited\n\
             > Try later\n"
        );
    }

    #[test]
    fn tool_titles_with_backticks_stay_one_code_span() {
        assert_eq!(code_span("echo `date`"), "`` echo `date` ``");
        assert_eq!(code_span("`x`"), "`` `x` ``");
        assert_eq!(code_span("a\n  b"), "`a b`");
    }
}
