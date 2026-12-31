//! `compi threads`: list the daemon's chats and inspect or manage a thread by ID.
use super::human::{self, Fit};
use super::{CliError, Options, Output, shell_path};
use crate::DaemonClient;
use crate::chat::{age_label, now_ms, thread_status, thread_title};
use compi_protocol::chat::{ChatContent, MAX_CHAT_ID_BYTES, ThreadInfo, ThreadStatus};
use compi_protocol::{ClientMessage, LayoutNode, PaneContent, Project, WorkspaceSession};
use serde_json::{Value, json};
use std::collections::HashSet;

pub(super) fn validate_id(id: &str) -> Result<(), CliError> {
    if id.is_empty()
        || id.len() > MAX_CHAT_ID_BYTES
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(CliError::usage(format!(
            "a thread ID must be 1–{MAX_CHAT_ID_BYTES} letters, digits or '-'"
        )));
    }
    Ok(())
}

pub(super) fn run(client: &mut DaemonClient, options: &Options) -> Result<Output, CliError> {
    match options.args.get(1).map(String::as_str) {
        None => {
            let threads = client.list_threads()?;
            if options.json || !human::wanted() {
                let workspace = client.workspace()?;
                return Ok(Output::Readable {
                    value: thread_rows(&threads, &workspace.sessions),
                    text: String::new(),
                });
            }
            Ok(Output::Readable {
                text: table(&threads, now_ms(), human::width()),
                value: Value::Null,
            })
        }
        Some("rename") => {
            let chat = &options.args[2];
            let title = options.args[3].trim();
            client.chat_request(ClientMessage::RenameThread {
                chat: chat.clone(),
                title: title.to_owned(),
            })?;
            Ok(Output::Report {
                text: format!("Renamed thread {chat}\n"),
                value: json!({"chat": chat, "title": title}),
            })
        }
        Some("status") => {
            let status = client.thread_status(options.args[2].clone())?;
            if options.json || !human::wanted() {
                return Ok(Output::Readable {
                    text: String::new(),
                    value: json!(status),
                });
            }
            Ok(Output::Readable {
                text: status_text(status),
                value: Value::Null,
            })
        }
        Some("stop") => {
            let chat = &options.args[2];
            client.chat_request(ClientMessage::CancelChat { chat: chat.clone() })?;
            Ok(Output::Report {
                text: format!("Requested stop for thread {chat}\n"),
                value: json!({"chat": chat, "stop_requested": true}),
            })
        }
        Some("delete") => {
            let chat = &options.args[2];
            client.delete_thread(chat)?;
            Ok(Output::Report {
                text: format!("Deleted thread {chat}\n"),
                value: json!({"chat": chat, "deleted": true}),
            })
        }
        Some("export") => {
            let chat = &options.args[2];
            let export = client.export_thread(chat)?;
            let Some(file) = options.args.get(3) else {
                return Ok(Output::Report {
                    value: json!({"chat": chat, "title": export.title, "markdown": export.markdown}),
                    text: export.markdown,
                });
            };
            let path = shell_path(file)?;
            std::fs::write(&path, &export.markdown).map_err(|error| {
                CliError::new(
                    1,
                    "operation_failed",
                    format!("couldn't write {}: {error}", path.display()),
                )
            })?;
            Ok(Output::Report {
                text: format!("Saved thread {chat} to {}\n", path.display()),
                value: json!({"chat": chat, "title": export.title, "path": path}),
            })
        }
        Some(_) => unreachable!(),
    }
}

fn status_text(status: ThreadStatus) -> String {
    let progress = status.progress;
    let usage = match status.usage {
        None => "not reported".to_owned(),
        Some(usage) => {
            let mut text = format!("{}/{} context tokens", usage.used, usage.size);
            if let Some(cost) = usage.cost {
                text.push_str(&format!(", cost {cost}"));
                if let Some(currency) = usage.currency {
                    text.push(' ');
                    text.push_str(&currency);
                }
            }
            text
        }
    };
    human::fields(&[
        ("ID", status.chat),
        ("Title", status.title.unwrap_or_default()),
        ("Parent", status.parent.unwrap_or_default()),
        ("Status", status.status),
        ("Waiting for", progress.waiting_for.unwrap_or_default()),
        ("Agent", status.agent.name().to_owned()),
        ("Model", status.model.unwrap_or_default()),
        ("Thinking", status.thinking.unwrap_or_default()),
        ("Folder", status.folder),
        ("Worktree", status.worktree.unwrap_or_default()),
        (
            "Progress",
            format!(
                "{}/{} turns completed, {}/{} tools completed, {} queued",
                progress.completed_turns,
                progress.turns,
                progress.completed_tools,
                progress.tools,
                progress.queued
            ),
        ),
        ("Usage", usage),
    ])
}

/// Visit live content panes and terminal views (including hidden views), stopping at a match.
pub(super) fn find_open_chat<'a, T>(
    sessions: &'a [WorkspaceSession],
    mut visit: impl FnMut(&'a ChatContent, Option<&'a Project>) -> Option<T>,
) -> Option<T> {
    fn walk<'a, T>(
        layout: &'a LayoutNode,
        project: Option<&'a Project>,
        visit: &mut impl FnMut(&'a ChatContent, Option<&'a Project>) -> Option<T>,
    ) -> Option<T> {
        match layout {
            LayoutNode::Split { first, second, .. } => {
                walk(first, project, visit).or_else(|| walk(second, project, visit))
            }
            leaf => visit(leaf.content().and_then(PaneContent::chat)?, project),
        }
    }
    sessions
        .iter()
        .flat_map(|session| &session.tabs)
        .find_map(|tab| walk(&tab.layout, tab.project.as_ref(), &mut visit))
}

/// Drafts have no saved timestamps or transcript. Append them to the saved rows,
/// once per ID, keeping the saved threads in the order the daemon returned them.
fn thread_rows<'a>(threads: &'a [ThreadInfo], sessions: &'a [WorkspaceSession]) -> Value {
    let mut seen: HashSet<&str> = threads
        .iter()
        .map(|thread| thread.chat.id.as_str())
        .collect();
    let mut rows: Vec<_> = threads
        .iter()
        .map(|thread| {
            let mut row = json!(thread);
            row["draft"] = json!(false);
            row
        })
        .collect();
    let _ = find_open_chat(sessions, |chat, project| {
        if seen.insert(&chat.id) {
            rows.push(json!({"chat": chat, "project": project, "open": true, "draft": true}));
        }
        None::<()>
    });
    Value::Array(rows)
}

/// The threads as a table `width` columns wide: title, folder, age, status and id.
fn table(threads: &[ThreadInfo], now_ms: u64, width: usize) -> String {
    if threads.is_empty() {
        return "No threads.\n".to_owned();
    }
    let rows: Vec<Vec<String>> = threads
        .iter()
        .map(|thread| {
            vec![
                thread_title(thread).to_owned(),
                thread.chat.folder.clone(),
                age_label(thread.updated_ms, now_ms),
                thread_status(thread).to_owned(),
                thread.chat.id.clone(),
            ]
        })
        .collect();
    human::table(
        &[
            ("THREAD", Fit::End),
            ("FOLDER", Fit::Start),
            ("AGE", Fit::Keep),
            ("STATUS", Fit::Keep),
            ("ID", Fit::Keep),
        ],
        &rows,
        width,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::ContentEnvironment;
    use compi_protocol::chat::{ChatHarness, ThreadActivity};

    #[test]
    fn status_shows_partial_progress_waiting_reason_and_reported_usage() {
        use compi_protocol::chat::{ChatUsage, ThreadProgress};

        let status = ThreadStatus {
            chat: "chat-2".into(),
            agent: ChatHarness::Omp,
            title: Some("Check changes".into()),
            parent: Some("chat-1".into()),
            folder: "/work".into(),
            worktree: None,
            model: Some("provider/model".into()),
            thinking: Some("high".into()),
            status: "waiting".into(),
            usage: Some(ChatUsage {
                used: 320,
                size: 4096,
                cost: Some(0.25),
                currency: Some("USD".into()),
            }),
            progress: ThreadProgress {
                turns: 2,
                completed_turns: 1,
                tools: 5,
                completed_tools: 3,
                queued: 4,
                waiting_for: Some("permission".into()),
            },
        };
        let text = status_text(status);
        assert!(text.contains("permission"));
        assert!(text.contains("1/2 turns completed, 3/5 tools completed, 4 queued"));
        assert!(text.contains("320/4096 context tokens, cost 0.25 USD"));
        assert!(text.contains("chat-1"));
        assert!(text.contains("provider/model"));
        assert!(!text.contains("Worktree:"));
    }

    #[test]
    fn the_table_names_each_thread_with_its_id() {
        let mut chat = crate::chat::new_chat(
            ChatHarness::Omp,
            ContentEnvironment::Host,
            "/work/compi".into(),
            None,
        );
        chat.id = "chat-1".into();
        let now = 10 * 3_600_000;
        let threads = [ThreadInfo {
            checkout: None,
            chat,
            title: Some("Fix the build".into()),
            title_source: Some(compi_protocol::thread_metadata::TitleSource::Generated),
            model: None,
            created_ms: 0,
            updated_ms: now - 3 * 3_600_000,
            activity: ThreadActivity::Idle,
            project: None,
            open: false,
        }];
        assert_eq!(
            table(&threads, now, 100).lines().collect::<Vec<_>>(),
            [
                "THREAD         FOLDER       AGE  STATUS  ID",
                "Fix the build  /work/compi  3h   Ended   chat-1",
            ]
        );
        assert_eq!(table(&[], now, 100), "No threads.\n");
    }

    #[test]
    fn thread_discovery_appends_open_drafts_including_hidden_views_once() {
        use compi_protocol::{
            PaneId, PaneSide, PaneView, SessionId, SplitAxis, SurfaceId, TabId, WorkspaceTab,
        };

        let chat = |id: &str| {
            let mut chat = crate::chat::new_chat(
                ChatHarness::Omp,
                ContentEnvironment::Host,
                "/work".into(),
                None,
            );
            chat.id = id.into();
            chat
        };
        let pane = |id: &str, content| LayoutNode::Content {
            pane_id: PaneId::new(id),
            content: PaneContent::Chat(content),
        };
        let split = |first, second| LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        let project = Project {
            environment: ContentEnvironment::Host,
            root: "/work".into(),
        };
        let sessions = [WorkspaceSession {
            id: SessionId::new("ws"),
            label: "Work".into(),
            groups: vec![],
            tabs: vec![WorkspaceTab {
                id: TabId::new("tab"),
                label: "Chats".into(),
                project: Some(project.clone()),
                group: None,
                merge: None,
                previous_layout: None,
                layout: split(
                    pane("saved", chat("thread")),
                    split(
                        pane("pane-1", chat("draft")),
                        LayoutNode::Pane {
                            pane_id: PaneId::new("pane-2"),
                            surface_id: SurfaceId::new("surface"),
                            view: Some(PaneView {
                                content: PaneContent::Chat(chat("hidden")),
                                side: PaneSide::Terminal,
                            }),
                        },
                    ),
                ),
            }],
        }];
        let saved = [ThreadInfo {
            checkout: None,
            chat: chat("thread"),
            title: Some("Release notes".into()),
            title_source: Some(compi_protocol::thread_metadata::TitleSource::User),
            model: None,
            created_ms: 1,
            updated_ms: 2,
            activity: ThreadActivity::Idle,
            open: true,
            project: Some(project.clone()),
        }];
        let rows = thread_rows(&saved, &sessions);
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["chat"]["id"], "thread");
        assert_eq!(rows[0]["draft"], false);
        assert_eq!(rows[0]["title"], "Release notes");
        assert_eq!(rows[0]["title_source"], "user");
        for (row, id) in rows[1..].iter().zip(["draft", "hidden"]) {
            assert_eq!(row["chat"]["id"], id);
            assert_eq!(row["open"], true);
            assert_eq!(row["draft"], true);
            assert_eq!(row["project"], json!(project));
        }
    }
}
