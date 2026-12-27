//! Evidence from one turn's tool cards. Never send the strings behind the counts or
//! classify a turn from what the user, the model or a sub-agent says happened.
use compi_protocol::chat::{ChatDiff, ChatEntry, ChatTool, ChatToolStatus, MAX_CHAT_DIFF_BYTES};
use compi_protocol::thread_metadata::{Action, Changes, Evidence, TestResults, Workers};
use imara_diff::{Algorithm, Diff, InternedInput};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

/// The caller supplies the turn (including its steers) and clears the action when the
/// chat isn't working. A reply can stream while background workers are still open.
pub(super) fn observe(entries: &[ChatEntry]) -> Evidence {
    let mut action = match entries.last() {
        Some(ChatEntry::Agent { .. }) => Some(Action::Responding),
        Some(ChatEntry::Thought { ended_ms: None, .. }) => Some(Action::Working),
        _ => None,
    };
    let mut workers = None;
    let mut edits = Edits::default();
    let mut latest_run = None;
    for entry in entries.iter().rev() {
        let ChatEntry::Tool(tool) = entry else {
            continue;
        };
        // The harness updates the originating call in place. Wait calls and
        // AgentsFinished cards don't start another set of workers.
        for agent in &tool.agents {
            let counts = workers.get_or_insert_with(Workers::default);
            match agent.status {
                ChatToolStatus::Running | ChatToolStatus::Pending => counts.running += 1,
                ChatToolStatus::Completed => counts.completed += 1,
                ChatToolStatus::Failed => counts.failed += 1,
                ChatToolStatus::Stopped => counts.stopped += 1,
            }
        }
        let doing = tool_action(tool);
        if action.is_none() && tool.status.is_open() {
            action = Some(doing);
        }
        if doing == Action::Editing && tool.status == ChatToolStatus::Completed {
            edits.record(tool);
        }
        // A retry replaces the previous observation even when still open, stopped,
        // or missing output. Don't carry forward a green count from an older run.
        if doing == Action::RunningTests && latest_run.is_none() {
            latest_run = Some(tool.as_ref());
        }
    }
    Evidence {
        action,
        workers,
        changes: edits.counts(),
        tests: latest_run.and_then(test_results),
    }
}

fn tool_action(tool: &ChatTool) -> Action {
    if tool.waits_on_agents {
        return Action::WaitingForWorkers;
    }
    if !tool.agents.is_empty() {
        return Action::Delegating;
    }
    // Prefer the harness's classification (e.g. Codex's shell reads). Some ACP
    // calls report a tool name but no kind.
    let kind = match tool.kind.as_str() {
        "" | "other" => tool.name.as_deref().unwrap_or_default(),
        kind => kind,
    };
    match kind {
        "read" => Action::Reading,
        "search" | "grep" | "glob" | "find" | "ls" => Action::Searching,
        "edit" | "write" | "delete" | "move" | "apply_patch" | "ast_edit" => Action::Editing,
        "fetch" | "webfetch" | "websearch" | "web_search" => Action::Fetching,
        "task" | "subagent" => Action::Delegating,
        "agent_wait" => Action::WaitingForWorkers,
        "execute" | "bash" | "shell" | "powershell" => {
            if tool.input.as_deref().is_some_and(cargo_test) {
                Action::RunningTests
            } else {
                Action::RunningCommand
            }
        }
        _ => Action::Working,
    }
}

/// Count distinct reported paths, but line churn per edit, not a net Git diff. Never
/// interpret a missing old side as an empty file: it can also mean omitted text.
#[derive(Default)]
struct Edits<'a> {
    paths: HashSet<&'a str>,
    bytes: usize,
    lines: usize,
    additions: u64,
    deletions: u64,
    incomplete: bool,
}

impl<'a> Edits<'a> {
    fn record(&mut self, tool: &'a ChatTool) {
        if tool.diffs.is_empty() {
            self.incomplete = true;
            for path in &tool.locations {
                if !path.trim().is_empty() {
                    self.paths.insert(path);
                }
            }
        }
        for diff in &tool.diffs {
            if diff.old_text.is_some() && diff.old_text == diff.new_text && tool.kind != "move" {
                continue;
            }
            if diff.path.trim().is_empty() {
                self.incomplete = true;
                continue;
            }
            self.paths.insert(&diff.path);
            if !self.incomplete {
                self.compare(diff);
            }
        }
    }

    fn compare(&mut self, diff: &ChatDiff) {
        let (Some(old), Some(new)) = (&diff.old_text, &diff.new_text) else {
            self.incomplete = true;
            return;
        };
        // Bound work across the whole turn, including unusually dense inputs. File
        // counts remain available even when the line comparison is too expensive.
        self.bytes += old.len() + new.len();
        if self.bytes > 2 * MAX_CHAT_DIFF_BYTES {
            self.incomplete = true;
            return;
        }
        self.lines += old.lines().count() + new.lines().count();
        if self.lines > 16_384 {
            self.incomplete = true;
            return;
        }
        let input = InternedInput::new(old.as_str(), new.as_str());
        let diff = Diff::compute(Algorithm::Histogram, &input);
        self.additions += u64::from(diff.count_additions());
        self.deletions += u64::from(diff.count_removals());
    }

    fn counts(self) -> Option<Changes> {
        (!self.paths.is_empty()).then_some(Changes {
            files: self.paths.len() as u32,
            additions: (!self.incomplete).then_some(self.additions),
            deletions: (!self.incomplete).then_some(self.deletions),
        })
    }
}

/// Only a direct Cargo test invocation in the command argument, never a title,
/// quoted example or compound shell script whose output could come from elsewhere.
fn cargo_test(input: &str) -> bool {
    #[derive(Deserialize)]
    struct Shell<'a> {
        #[serde(borrow)]
        command: Cow<'a, str>,
    }
    if !input.contains("cargo") {
        return false;
    }
    let Ok(Shell { command }) = serde_json::from_str(input) else {
        return false;
    };
    let command = command.trim();
    if command.contains([';', '|', '&', '`', '$', '<', '>', '\n', '\r']) {
        return false;
    }
    let mut words = command.split_ascii_whitespace();
    if !matches!(words.next(), Some("cargo" | "cargo.exe")) {
        return false;
    }
    let mut subcommand = words.next();
    if subcommand.is_some_and(|word| word.starts_with('+')) {
        subcommand = words.next();
    }
    subcommand == Some("test")
        && !words.any(|word| matches!(word, "--no-run" | "--list" | "--help" | "-h"))
}

/// Sum libtest's suite summaries within one call. An exit status alone says nothing
/// about how many tests ran. A failed command can also fail outside the test suites.
fn test_results(tool: &ChatTool) -> Option<TestResults> {
    if !matches!(
        tool.status,
        ChatToolStatus::Completed | ChatToolStatus::Failed
    ) {
        return None;
    }
    let output = tool.output.as_deref()?;
    if output.starts_with('…') {
        return None; // `tail` omitted earlier output, possibly whole suites.
    }
    let mut totals = TestResults::default();
    let mut seen = false;
    for line in output
        .lines()
        .filter_map(|line| line.strip_prefix("test result: "))
    {
        let (status, counts) = line.split_once(". ")?;
        let mut fields = counts.split("; ");
        let mut count = |suffix: &str| fields.next()?.strip_suffix(suffix)?.parse::<u64>().ok();
        let passed = count(" passed")?;
        let failed = count(" failed")?;
        let ignored = count(" ignored")?;
        if !matches!((status, failed), ("ok", 0) | ("FAILED", 1..)) {
            return None;
        }
        totals.passed = totals.passed.checked_add(passed)?;
        totals.failed = totals.failed.checked_add(failed)?;
        totals.ignored = totals.ignored.checked_add(ignored)?;
        seen = true;
    }
    (seen && (tool.status == ChatToolStatus::Completed || totals.failed > 0)).then_some(totals)
}
