//! Claude Code's saved sessions, read for the session list and export: it keeps a
//! folder's sessions as `<config>/projects/<folder key>/<session>.jsonl`, one JSON
//! entry a line, where the key is the folder with every character but letters and
//! digits as `-`, as the running `claude` names the folder (a Windows `claude` in WSL
//! names it by its `\\wsl.localhost` path). Pi keeps its sessions the same way, one file
//! a session, and lists them with the same reader in its own `Format`.
use compi_protocol::chat::{ChatHarness, ChatSessionInfo, MAX_CHAT_SESSION_PREVIEW_CHARS};
use compi_protocol::{ContentEnvironment, MAX_DIRECTORY_PATH_BYTES};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::SystemTime;
#[cfg(test)]
use std::time::UNIX_EPOCH;

use super::super::{SessionsReply, rfc3339};

/// How far into a file the first prompt and the title are looked for.
const HEAD_BYTES: u64 = 1024 * 1024;
/// How much of a file's end is read for the last reply and the latest title.
const TAIL_BYTES: u64 = 512 * 1024;
/// Bound the daemon's cache, not the number of sessions people can find.
const MAX_CACHED: usize = 4096;

/// How to recognize an agent's project folders, session filenames and entries.
pub(in crate::chat) struct Format {
    pub(in crate::chat) store: &'static str,
    pub(in crate::chat) project: fn(&str) -> bool,
    pub(in crate::chat) id: fn(&str) -> Option<&str>,
    pub(in crate::chat) cwd: fn(&Value) -> Option<&str>,
    /// Entry type and the field that names the session.
    pub(in crate::chat) titles: &'static [(&'static str, &'static str)],
    pub(in crate::chat) prompt: fn(&Value) -> Option<String>,
    pub(in crate::chat) reply: fn(&Value) -> Option<String>,
}

/// Claude Code's session files, each named by its session.
pub(super) const CLAUDE: Format = Format {
    store: "projects",
    project: |key| key.starts_with('-') || key.as_bytes().get(1..3) == Some(b"--"),
    id: |name| Some(name),
    cwd: |entry| {
        if entry["isSidechain"].as_bool() == Some(true) {
            return None;
        }
        entry["cwd"].as_str()
    },
    titles: &[
        ("custom-title", "customTitle"),
        ("ai-title", "aiTitle"),
        ("summary", "summary"),
    ],
    prompt,
    reply,
};

/// Both paths are as the running Claude Code sees them, even when the chat and
/// the program run on opposite sides of WSL.
pub(super) fn sessions_folder(
    environment: &ContentEnvironment,
    config: &str,
    cwd: &str,
) -> Result<PathBuf, String> {
    let config = reachable(environment, config)
        .filter(|_| !cwd.is_empty())
        .ok_or_else(|| {
            format!(
                "{}'s sessions can't be read from here",
                ChatHarness::Claude.name()
            )
        })?;
    Ok(config.join(CLAUDE.store).join(project_key(cwd)))
}

/// A Windows path: a drive's or a share's.
pub(in crate::chat) fn is_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(r"\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// `path`, as the chat's `claude` names it, as this daemon reaches it.
pub(in crate::chat) fn reachable(environment: &ContentEnvironment, path: &str) -> Option<PathBuf> {
    if is_windows_path(path) {
        return cfg!(windows).then(|| PathBuf::from(path));
    }
    if !path.starts_with('/') {
        return None;
    }
    match environment {
        ContentEnvironment::Host => cfg!(unix).then(|| PathBuf::from(path)),
        #[cfg(windows)]
        ContentEnvironment::Wsl { distribution } => {
            crate::file_tree::resolve_root(path, Some(distribution))
                .ok()
                .map(|root| root.host)
        }
        #[cfg(unix)]
        ContentEnvironment::Wsl { .. } => None,
    }
}

/// Claude Code's key for `folder`: every character but ASCII letters and digits as `-`.
fn project_key(folder: &str) -> String {
    folder
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// File I/O stays off the chat's thread.
pub(in crate::chat) fn list_sessions(
    harness: ChatHarness,
    folder: PathBuf,
    cwd: &str,
    format: &'static Format,
) -> Result<SessionsReply, String> {
    let cwd = cwd.to_owned();
    let (reply, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("compi-chat-sessions".into())
        .spawn(move || {
            let _ = reply.send(Ok(list(&folder, &cwd, format)));
        })
        .map_err(|error| format!("Couldn't list {}'s sessions: {error}", harness.name()))?;
    Ok(receiver)
}

/// Only look beside the active project when it belongs to the agent's usual
/// store. In particular, Pi can open a file in an arbitrary directory.
fn files(current: &Path, format: &Format) -> impl Iterator<Item = std::fs::DirEntry> {
    let key = current.file_name().and_then(|s| s.to_str());
    let root = current
        .parent()
        .filter(|root| root.ends_with(format.store) && key.is_some_and(format.project));
    let directory = |path: &&Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    let local = root
        .is_none()
        .then_some(current)
        .filter(directory)
        .map(Path::to_owned);
    root.filter(directory)
        .and_then(|root| std::fs::read_dir(root).ok())
        .into_iter()
        .flatten()
        .filter_map(move |project| {
            let project = project.ok()?;
            (project.file_name().to_str().is_some_and(format.project)
                && project.file_type().ok()?.is_dir())
            .then(|| project.path())
        })
        .chain(local)
        .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten())
        .filter_map(Result::ok)
}

fn session_id<'a>(name: &'a std::ffi::OsStr, format: &Format) -> Option<&'a str> {
    (format.id)(name.to_str()?.strip_suffix(".jsonl")?).filter(|id| valid_id(id))
}

/// Resolve only names enumerated by the agent's store, never a path from the client.
pub(in crate::chat) fn session_file(
    current: &Path,
    format: &Format,
    session: &str,
) -> Result<PathBuf, String> {
    files(current, format)
        .find(|entry| {
            session_id(&entry.file_name(), format) == Some(session)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
        .map(|entry| entry.path())
        .ok_or_else(|| "The saved session file is missing or inaccessible.".to_owned())
}

/// Keys are lossy: never decode one or substitute the open chat's folder for
/// another project's missing cwd. Do not descend into sub-agent directories.
fn list(current: &Path, cwd: &str, format: &Format) -> Vec<ChatSessionInfo> {
    files(current, format)
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = session_id(&name, format)?;
            let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let path = entry.path();
            let saved = read(&path, &metadata, format);
            if saved.first_prompt.is_none() && saved.last_reply.is_none() {
                return None;
            }
            let cwd = saved
                .cwd
                .or_else(|| (path.parent() == Some(current)).then(|| cwd.to_owned()))?;
            if !cwd.starts_with('/') && !is_windows_path(&cwd) {
                return None;
            }
            Some(ChatSessionInfo {
                id: id.to_owned(),
                title: saved.title,
                updated: metadata.modified().ok().map(rfc3339),
                folder: Some(cwd),
                checkout: None,
                size: Some(metadata.len()),
                first_prompt: saved.first_prompt,
                last_reply: saved.last_reply,
            })
        })
        .collect()
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

#[derive(Clone, Default)]
struct Saved {
    cwd: Option<String>,
    title: Option<String>,
    first_prompt: Option<String>,
    last_reply: Option<String>,
}

/// A file's length and last write, to tell whether it changed.
type Stamp = (u64, Option<SystemTime>);

/// What `path` holds, read again only once it changed.
fn read(path: &Path, metadata: &std::fs::Metadata, format: &Format) -> Saved {
    static READ: LazyLock<Mutex<HashMap<PathBuf, (Stamp, Saved)>>> =
        LazyLock::new(Default::default);
    let stamp = (metadata.len(), metadata.modified().ok());
    if let Some((read, saved)) = super::super::lock(&READ).get(path)
        && *read == stamp
    {
        return saved.clone();
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return Saved::default();
    };
    let mut saved = Saved::default();
    // Once the preview is known, skip decoding tool inputs, images and other
    // large entries that cannot carry a title.
    let may_title = |line: &str| format.titles.iter().any(|(kind, _)| line.contains(*kind));
    let mut reader = BufReader::new((&mut file).take(HEAD_BYTES));
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        if (saved.cwd.is_none() || saved.first_prompt.is_none() || may_title(&line))
            && let Ok(entry) = serde_json::from_str::<Value>(&line)
        {
            if saved.cwd.is_none()
                && let Some(cwd) = (format.cwd)(&entry)
            {
                if cwd.len() > MAX_DIRECTORY_PATH_BYTES || cwd.contains('\0') {
                    return Saved::default();
                }
                saved.cwd = Some(cwd.to_owned());
            }
            if let Some(found) = title(&entry, format) {
                saved.title = Some(found);
            }
            if saved.first_prompt.is_none() {
                saved.first_prompt = (format.prompt)(&entry).map(|text| head(&text));
            }
        }
        line.clear();
    }
    let start = stamp.0.saturating_sub(TAIL_BYTES);
    let mut tail = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_ok() {
        let _ = file.take(TAIL_BYTES).read_to_end(&mut tail);
    }
    let tail = String::from_utf8_lossy(&tail);
    // A read from the middle starts inside a line.
    let whole = if start > 0 {
        tail.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &tail
    };
    let mut tail_title = None;
    for line in whole.lines().rev() {
        if saved.last_reply.is_some() && !may_title(line) {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if tail_title.is_none() {
            tail_title = title(&entry, format);
        }
        if saved.last_reply.is_none() {
            saved.last_reply = (format.reply)(&entry).map(|text| end(&text));
        }
        if tail_title.is_some() && saved.last_reply.is_some() {
            break;
        }
    }
    saved.title = tail_title.or(saved.title);
    let mut cache = super::super::lock(&READ);
    if cache.len() < MAX_CACHED || cache.contains_key(path) {
        cache.insert(path.to_owned(), (stamp, saved.clone()));
    }
    saved
}

fn title(entry: &Value, format: &Format) -> Option<String> {
    let kind = entry["type"].as_str()?;
    let (_, field) = format.titles.iter().find(|(name, _)| *name == kind)?;
    let title = entry[*field].as_str()?.trim();
    (!title.is_empty()).then(|| head(title))
}

/// What the person typed, when the entry is a prompt of theirs: not a tool result, not
/// a command's output or Claude Code's own note, not a sub-agent's.
fn prompt(entry: &Value) -> Option<String> {
    if entry["type"] != "user"
        || entry["isMeta"].as_bool() == Some(true)
        || entry["isCompactSummary"].as_bool() == Some(true)
        || entry["isSidechain"].as_bool() == Some(true)
    {
        return None;
    }
    let text = message_text(&entry["message"]["content"])?;
    // A prompt can itself start with markup. Only hide Claude Code's own records.
    let hidden = [
        "<local-command-",
        "<command-name>",
        "<bash-input>",
        "<bash-stdout>",
        "<bash-stderr>",
        "<system-reminder>",
        "<task-notification>",
        "[Request interrupted",
    ];
    let start = text.trim_start();
    (!hidden.iter().any(|prefix| start.starts_with(*prefix))).then_some(text)
}

/// A reply's text, when the entry is one of the session's own replies.
fn reply(entry: &Value) -> Option<String> {
    if entry["type"] != "assistant" || entry["isSidechain"].as_bool() == Some(true) {
        return None;
    }
    text(&entry["message"]["content"])
}

/// A message's text blocks, joined and trimmed; none when blank.
pub(in crate::chat) fn text(content: &Value) -> Option<String> {
    let mut text = message_text(content)?;
    let end = text.trim_end().len();
    text.truncate(end);
    let start = text.len() - text.trim_start().len();
    text.drain(..start);
    Some(text)
}

/// Keep indentation in a saved prompt, including the first line of a code block.
fn message_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => return (!text.trim().is_empty()).then(|| text.clone()),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

/// `text`'s start, cut to the preview's length.
fn head(text: &str) -> String {
    match text.char_indices().nth(MAX_CHAT_SESSION_PREVIEW_CHARS) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text.to_owned(),
    }
}

/// `text`'s end, cut to the preview's length.
fn end(text: &str) -> String {
    let count = text.chars().count();
    match count.checked_sub(MAX_CHAT_SESSION_PREVIEW_CHARS) {
        Some(skip) if skip > 0 => {
            let (cut, _) = text.char_indices().nth(skip).expect("within the text");
            format!("…{}", text[cut..].trim_start())
        }
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_folder_s_key_is_its_name_with_every_other_character_a_dash() {
        assert_eq!(project_key(r"C:\Users\johns\compi"), "C--Users-johns-compi");
        assert_eq!(
            project_key(r"\\wsl.localhost\Ubuntu\tmp\cprobe"),
            "--wsl-localhost-Ubuntu-tmp-cprobe"
        );
        assert_eq!(project_key("/home/me/my proj"), "-home-me-my-proj");
    }

    #[test]
    fn stores_require_an_absolute_path_on_the_agents_side() {
        assert!(reachable(&ContentEnvironment::Host, "agent/sessions").is_none());
        assert!(is_windows_path(r"C:\Users\me\.claude"));
        assert!(is_windows_path(r"\\wsl.localhost\Ubuntu"));
        assert!(!is_windows_path("/home/me/.claude"));
    }

    #[test]
    fn times_are_rfc3339_in_utc() {
        assert_eq!(rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let time = UNIX_EPOCH + Duration::from_secs(1_795_209_588);
        assert_eq!(rfc3339(time), "2026-11-20T21:19:48Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(rfc3339(leap), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn only_the_active_project_can_supply_a_missing_cwd() {
        let root =
            std::env::temp_dir().join(format!("compi-claude-projects-{}", std::process::id()));
        let projects = root.join("projects");
        let current = projects.join("-work");
        let other = projects.join("-elsewhere");
        let nested = other.join("subagents");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let legacy = r#"{"type":"user","message":{"content":"legacy"}}"#;
        let known = r#"{"type":"user","cwd":"/elsewhere","message":{"content":"known"}}"#;
        std::fs::write(current.join("here.jsonl"), legacy).unwrap();
        std::fs::write(other.join("there.jsonl"), legacy).unwrap();
        std::fs::write(nested.join("agent.jsonl"), known).unwrap();
        std::fs::write(
            other.join("invalid.jsonl"),
            known.replace("/elsewhere", ".."),
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&nested, projects.join("-linked")).unwrap();
            std::os::unix::fs::symlink(nested.join("agent.jsonl"), other.join("link.jsonl"))
                .unwrap();
        }

        assert!(session_file(&current, &CLAUDE, "agent").is_err());
        assert!(session_file(&current, &CLAUDE, "link").is_err());
        assert!(session_file(&current, &CLAUDE, "../-elsewhere/there").is_err());
        let sessions = list(&current, "/work", &CLAUDE);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "here");
        assert_eq!(sessions[0].folder.as_deref(), Some("/work"));
        // A cached preview must not cache the previous chat's fallback.
        let sessions = list(&other, "/elsewhere", &CLAUDE);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "there");
        assert_eq!(sessions[0].folder.as_deref(), Some("/elsewhere"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_session_lists_with_its_title_first_prompt_and_last_reply() {
        let folder =
            std::env::temp_dir().join(format!("compi-claude-store-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let lines = [
            r#"{"type":"queue-operation","operation":"enqueue"}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>x</local-command-caveat>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"fix the picker"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":""},{"type":"text","text":"first answer"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"ok"}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"a sub-agent's"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
            r#"{"type":"custom-title","customTitle":"Picker fix"}"#,
        ];
        std::fs::write(folder.join("s1.jsonl"), lines.join("\n") + "\n").unwrap();
        // Nothing said yet: left out.
        std::fs::write(folder.join("s2.jsonl"), lines[0].to_owned() + "\n").unwrap();
        std::fs::create_dir_all(folder.join("memory")).unwrap();
        let sessions = list(&folder, "/work", &CLAUDE);
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.id, "s1");
        assert_eq!(session.folder.as_deref(), Some("/work"));
        assert_eq!(session.title.as_deref(), Some("Picker fix"));
        assert_eq!(session.first_prompt.as_deref(), Some("fix the picker"));
        assert_eq!(session.last_reply.as_deref(), Some("done"));
        assert!(
            session
                .updated
                .as_deref()
                .is_some_and(|time| time.ends_with('Z'))
        );
        assert!(session.size.is_some_and(|size| size > 0));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
