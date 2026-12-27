//! Local names. Only vocabulary selected here, never a prompt substring, is used
//! to fill in a missing name. In particular paths, tickets and code stay private.
use compi_protocol::chat::ChatEntry;
use compi_protocol::thread_metadata::TitleSource;

pub(super) fn resolve(
    title: Option<&str>,
    named: bool,
    generated: bool,
    entries: &[ChatEntry],
) -> (Option<String>, TitleSource) {
    if let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) {
        if named {
            return (Some(title.to_owned()), TitleSource::User);
        }
        if generated {
            return (Some(title.to_owned()), TitleSource::Generated);
        }
        if harness_title(title, entries) {
            return (Some(title.to_owned()), TitleSource::Harness);
        }
    }
    match generate(entries) {
        Some(title) => (Some(title), TitleSource::Generated),
        None => (None, TitleSource::Untitled),
    }
}

fn first_prompt(entries: &[ChatEntry]) -> Option<&str> {
    entries.iter().find_map(|entry| match entry {
        ChatEntry::User { text, .. } => Some(text.trim()),
        _ => None,
    })
}

/// Some agents use a session id or a truncated first message as a title.
pub(super) fn harness_title(title: &str, entries: &[ChatEntry]) -> bool {
    let title = title.trim();
    !title.is_empty()
        && !matches!(
            title.to_ascii_lowercase().as_str(),
            "untitled" | "new session" | "new chat" | "new thread"
        )
        && !identifier(title)
        && !echo(title, entries)
}

pub(super) fn echo(title: &str, entries: &[ChatEntry]) -> bool {
    let prefix = title.trim_end_matches(['…', '.']).trim_end();
    first_prompt(entries).is_some_and(|text| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    })
}

pub(super) fn identifier(text: &str) -> bool {
    text.len() >= 6 && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(super) fn generate(entries: &[ChatEntry]) -> Option<String> {
    let prompt = first_prompt(entries)?;
    let mut action = None;
    let mut topic = None;
    let mut detail = None;
    for word in prompt.split(|c: char| !c.is_alphanumeric()).take(48) {
        if word.is_empty() || word.len() > 24 {
            continue;
        }
        let word = word.to_ascii_lowercase();
        let verb = match word.as_str() {
            "fix" | "repair" | "broken" | "resolve" => "Fix",
            "debug" | "investigate" | "trace" | "diagnose" | "why" => "Investigate",
            "add" | "implement" | "create" | "introduce" => "Add",
            "change" | "update" | "improve" | "redesign" | "polish" => "Update",
            "review" | "audit" | "check" | "inspect" => "Review",
            "remove" | "delete" => "Remove",
            "refactor" | "simplify" => "Refactor",
            "explain" | "describe" => "Explain",
            _ => "",
        };
        if !verb.is_empty() {
            action.get_or_insert(verb);
            continue;
        }
        let subject = match word.as_str() {
            "optimize" | "speed" | "performance" | "slow" => "performance",
            "login" | "auth" | "oauth" | "authentication" => "sign-in",
            "redirect" | "redirects" => "redirects",
            "sync" | "synchronization" => "sync",
            "session" | "sessions" => "sessions",
            "threads" | "thread" => "threads",
            "name" | "names" | "naming" | "title" | "titles" => "naming",
            "notification" | "notifications" | "alerts" => "notifications",
            "status" | "progress" => "progress",
            "approval" | "approvals" | "permissions" => "permissions",
            "agent" | "agents" => "agents",
            "model" | "models" => "models",
            "chat" | "chats" => "chat",
            "terminal" | "shell" => "terminal",
            "sidebar" => "sidebar",
            "editor" => "editor",
            "palette" => "palette",
            "search" => "search",
            "layout" | "spacing" => "layout",
            "theme" | "colors" | "colour" => "theme",
            "settings" | "config" | "configuration" => "settings",
            "tab" | "tabs" => "tabs",
            "keyboard" | "shortcuts" => "shortcuts",
            "scroll" | "scrolling" => "scrolling",
            "crash" | "crashes" | "panic" => "crash",
            "memory" | "leak" => "memory",
            "startup" | "launch" => "startup",
            "api" | "endpoint" | "endpoints" => "API",
            "protocol" => "protocol",
            "cache" | "caching" => "cache",
            "database" | "sql" | "migration" | "migrations" => "database",
            "server" | "backend" | "daemon" => "server",
            "ui" | "frontend" | "interface" => "interface",
            "ios" | "iphone" | "mobile" => "mobile",
            "mac" | "macos" => "macOS",
            "windows" => "Windows",
            "git" => "Git",
            "branch" | "branches" => "branches",
            "worktree" | "worktrees" => "worktrees",
            "diff" | "diffs" => "diffs",
            "files" | "file" => "files",
            "export" => "export",
            "import" => "import",
            "upload" | "uploads" => "uploads",
            "build" | "compile" | "compilation" => "build",
            "ci" => "CI",
            "release" | "deploy" | "deployment" => "release",
            "test" | "tests" | "testing" => "tests",
            "docs" | "documentation" | "readme" => "documentation",
            "security" => "security",
            "connection" | "connect" | "reconnect" => "connection",
            "network" | "networking" => "network",
            "billing" | "payments" => "payments",
            "checkout" => "checkout",
            "dashboard" => "dashboard",
            "website" | "homepage" => "website",
            "animation" | "motion" => "animation",
            "game" => "game",
            "image" | "images" | "photos" => "images",
            "audio" | "sound" => "audio",
            "email" | "mail" => "email",
            "installer" | "install" | "installation" => "installation",
            "dependency" | "dependencies" => "dependencies",
            "logs" | "logging" => "logging",
            "error" | "errors" => "errors",
            "parser" | "parsing" => "parser",
            "cli" => "CLI",
            "plugin" | "plugins" => "plugins",
            "browser" => "browser",
            "copy" | "paste" | "clipboard" => "clipboard",
            "proxy" => "proxy",
            "backup" | "backups" => "backups",
            "accessibility" => "accessibility",
            "bug" | "regression" => "regression",
            _ => continue,
        };
        if let Some(first) = topic {
            if first != subject {
                detail = Some(subject);
                break;
            }
        } else {
            topic = Some(subject);
        }
    }
    if detail.is_some() {
        topic = match topic {
            Some("sessions") => Some("session"),
            Some("threads") => Some("thread"),
            Some("agents") => Some("agent"),
            Some("models") => Some("model"),
            Some("files") => Some("file"),
            Some("tabs") => Some("tab"),
            Some("tests") => Some("test"),
            other => other,
        };
    }
    let mut title = match (action, topic) {
        (Some(action), Some(topic)) => format!("{action} {topic}"),
        (None, Some(topic)) => {
            let mut title = topic.to_owned();
            title[..1].make_ascii_uppercase();
            title
        }
        (Some("Review"), None) => "Code review".into(),
        (Some("Fix"), None) => "Bug fix".into(),
        (Some("Add"), None) => "New feature".into(),
        (Some("Investigate"), None) => "Investigation".into(),
        (Some("Refactor"), None) => "Code cleanup".into(),
        (_, None) if prompt.is_empty() => "Attachments".into(),
        _ => "Agent request".into(),
    };
    if let Some(detail) = detail {
        title.push(' ');
        title.push_str(detail);
    }
    Some(title)
}
