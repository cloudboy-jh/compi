//! The tool calls of a chat that ran `git commit`, which Review credits commits to: a
//! commit made while such a call ran is that chat's.
use compi_protocol::chat::{ChatEntry, ChatHarness, ChatTool};
use serde_json::Value;
use std::sync::Arc;

/// How far a commit's time may lie outside the call that made it: Git's clock and the
/// daemon's can differ, a WSL one most.
const SLACK_MS: u64 = 2_000;
/// Words before a command that leave it the same command: `env`, `time`, a shell keyword.
const PREFIXES: [&str; 9] = [
    "env", "command", "exec", "time", "then", "do", "else", "{", "!",
];
/// Git's own options that take the next word as their value.
const VALUED_OPTIONS: [&str; 6] = [
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];

/// When a call that made a commit ran, in Unix milliseconds, widened by `SLACK_MS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommitSpan {
    pub from_ms: u64,
    pub to_ms: u64,
}

impl CommitSpan {
    pub fn contains(&self, time_ms: u64) -> bool {
        (self.from_ms..=self.to_ms).contains(&time_ms)
    }
}

/// A chat whose calls ran `git commit`, and when they ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChatCommits {
    pub chat: String,
    pub harness: ChatHarness,
    pub spans: Arc<[CommitSpan]>,
}

/// Whether `[from_ms, until_ms]`, when a thread ran, meets `[window_from_ms, window_to_ms]`
/// once both are widened by `SLACK_MS`.
pub(super) fn overlaps(
    (from_ms, until_ms): (u64, u64),
    (window_from_ms, window_to_ms): (u64, u64),
) -> bool {
    from_ms <= window_to_ms + 2 * SLACK_MS && window_from_ms <= until_ms + 2 * SLACK_MS
}

/// When each call in `entries` that ran `git commit` ran: itself, or a sub-agent it
/// started. A call without an end, still running or left open, runs until `open_until_ms`.
pub(super) fn commit_spans(entries: &[ChatEntry], open_until_ms: u64) -> Vec<CommitSpan> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            ChatEntry::Tool(tool) if made_commit(tool) => Some(CommitSpan {
                from_ms: tool.started_ms.saturating_sub(SLACK_MS),
                to_ms: tool.ended_ms.unwrap_or(open_until_ms) + SLACK_MS,
            }),
            _ => None,
        })
        .collect()
}

/// Whether `tool`'s command ran `git commit`, or one of its sub-agents' steps did. A
/// command is its input's `command`, else its title; a step is its tool's name, then
/// what it ran.
fn made_commit(tool: &ChatTool) -> bool {
    let mentions = |text: &str| text.contains("commit");
    let ran = if tool.input.as_deref().is_some_and(mentions) || mentions(&tool.title) {
        let input = tool
            .input
            .as_deref()
            .and_then(|input| serde_json::from_str::<Value>(input).ok());
        match input.as_ref().map(|input| &input["command"]) {
            Some(Value::String(command)) => is_commit_command(command),
            Some(Value::Array(words)) => is_commit_command(
                &words
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => is_commit_command(&tool.title),
        }
    } else {
        false
    };
    ran || tool
        .agents
        .iter()
        .flat_map(|agent| &agent.steps)
        .filter(|step| mentions(&step.text))
        .any(|step| {
            step.text
                .split_once(' ')
                .is_some_and(|(_, command)| is_commit_command(command))
                || is_commit_command(&step.text)
        })
}

/// Whether the shell command `line` runs `git commit`: one of its simple commands, between
/// `&&`, `;`, pipes or in `$(…)`, runs Git with `commit` as its subcommand, after Git's own
/// options (`git -C repo commit`).
pub(crate) fn is_commit_command(line: &str) -> bool {
    commands(line).iter().any(|words| {
        let mut words = words
            .iter()
            .map(String::as_str)
            .skip_while(|word| PREFIXES.contains(word) || is_assignment(word));
        let Some(program) = words.next() else {
            return false;
        };
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        if !name.eq_ignore_ascii_case("git") && !name.eq_ignore_ascii_case("git.exe") {
            return false;
        }
        while let Some(word) = words.next() {
            if VALUED_OPTIONS.contains(&word) {
                words.next();
            } else if !word.starts_with('-') {
                return word == "commit";
            }
        }
        false
    })
}

/// `NAME=value`, which sets a variable for the command after it.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The simple commands of the shell command `line`, each as its words with their quotes
/// taken off. Separators inside quotes stay in their word.
fn commands(line: &str) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote = None;
    let mut chars = line.chars();
    let end_word = |words: &mut Vec<String>, word: &mut String, in_word: &mut bool| {
        if std::mem::take(in_word) {
            words.push(std::mem::take(word));
        }
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(escaped) = chars.next() {
                    word.push(escaped);
                }
                in_word = true;
            }
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, ';' | '&' | '|' | '(' | ')' | '`' | '\n') => {
                end_word(&mut words, &mut word, &mut in_word);
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            (None, c) if c.is_whitespace() => end_word(&mut words, &mut word, &mut in_word),
            (None, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    end_word(&mut words, &mut word, &mut in_word);
    if !words.is_empty() {
        commands.push(words);
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::{ChatAgent, ChatAgentStep, ChatToolStatus};

    #[test]
    fn git_commit_is_found_in_command_lines() {
        for line in [
            "git commit -m 'Fix the parser'",
            "cd crates && git add . && git commit -qm \"done\"",
            "git -C /repo -c user.name=x commit --amend --no-edit",
            "GIT_AUTHOR_DATE=now git --no-pager commit -m x",
            "/usr/bin/git commit -m x; git push",
            "git status | cat; env FOO=1 git.exe commit -am x",
            "git commit -m \"$(cat <<'EOF'\nTitle && more\n\nCo-Authored-By: Claude\nEOF\n)\"",
            "if true; then git commit -m x; fi",
        ] {
            assert!(is_commit_command(line), "{line}");
        }
        for line in [
            "git commit-tree HEAD^{tree} -m x",
            "git log --grep commit",
            "git show HEAD --stat # commit",
            "echo git commit",
            "echo 'git commit -m x'",
            "git -C commit status",
            "gitcommit",
            "rg 'git commit' src",
        ] {
            assert!(!is_commit_command(line), "{line}");
        }
    }

    fn tool(input: Option<&str>, title: &str, started_ms: u64, ended_ms: Option<u64>) -> ChatEntry {
        ChatEntry::Tool(Box::new(ChatTool {
            id: "call".into(),
            name: Some("bash".into()),
            title: title.into(),
            kind: "execute".into(),
            status: ChatToolStatus::Completed,
            input: input.map(str::to_owned),
            output: None,
            diffs: Vec::new(),
            locations: Vec::new(),
            started_ms,
            ended_ms,
            agents: Vec::new(),
            waits_on_agents: false,
        }))
    }

    #[test]
    fn calls_and_sub_agents_that_commit_give_spans() {
        let mut task = tool(None, "Task", 50_000, Some(60_000));
        if let ChatEntry::Tool(task) = &mut task {
            task.agents.push(ChatAgent {
                id: "TaskA".into(),
                agent: String::new(),
                status: ChatToolStatus::Completed,
                activity: None,
                tool_count: 2,
                started_ms: None,
                duration_ms: 0,
                cost: None,
                model: None,
                assignment: None,
                result: None,
                steps: vec![
                    ChatAgentStep {
                        text: "Read src/commit.rs".into(),
                        status: ChatToolStatus::Completed,
                    },
                    ChatAgentStep {
                        text: "Bash git commit -m 'sub-agent work'".into(),
                        status: ChatToolStatus::Completed,
                    },
                ],
            });
        }
        let entries = [
            tool(
                Some("{\n  \"command\": \"git add -A && git commit -m x\"\n}"),
                "Commit",
                10_000,
                Some(11_000),
            ),
            tool(
                Some("{\"command\": \"git log\"}"),
                "git commit",
                20_000,
                None,
            ),
            tool(None, "git commit -m 'from the title'", 30_000, None),
            task,
            tool(
                Some("{\"command\": [\"git\", \"commit\"]}"),
                "",
                70_000,
                Some(70_500),
            ),
        ];
        assert_eq!(
            commit_spans(&entries, 40_000),
            [
                CommitSpan {
                    from_ms: 8_000,
                    to_ms: 13_000
                },
                CommitSpan {
                    from_ms: 28_000,
                    to_ms: 42_000
                },
                CommitSpan {
                    from_ms: 48_000,
                    to_ms: 62_000
                },
                CommitSpan {
                    from_ms: 68_000,
                    to_ms: 72_500
                },
            ]
        );
    }
}
