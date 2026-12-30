//! How the transcript folds, after T3 Code's timeline (behaviour only; the rows keep
//! Compi's look). A settled turn's work before its last reply folds into one "Worked ·
//! 2m" line; two or more calls in a row fold under one line naming what they did
//! ("Ran 2 commands, edited 3 files"). The status line owns live activity and parsed
//! plan updates until the reader asks for details. Failures, decisions and sub-agent
//! cards stay visible. All indices refer to the original, searchable transcript.
use super::*;
use compi_protocol::chat::{ChatTool, ChatToolStatus};
use std::collections::{HashMap, HashSet};

/// How one transcript entry shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shown {
    /// A folded turn's line, drawn over this entry, the first of the turn's work.
    pub(super) fold: Option<FoldLine>,
    /// A run of calls' line, drawn over this entry, the run's first.
    pub(super) group: Option<GroupLine>,
    /// The card of the turn's sub-agents, drawn in place of this entry, the turn's first
    /// call that started any.
    pub(super) card: Option<AgentCard>,
    /// Consecutive finished sibling thoughts folded onto the lead thought row.
    pub(super) thought_chain: Option<ThoughtChain>,
    pub(super) body: Body,
    /// The open folded turn whose work this entry belongs to (its fold line's index).
    pub(super) turn: Option<usize>,
    /// The open run of calls whose unfolding revealed this entry (its group line's index).
    pub(super) run: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Body {
    /// As itself.
    #[default]
    Shown,
    /// As itself, inside an unfolded run of calls (or a running run's latest).
    Member,
    /// Folded away.
    Hidden,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FoldLine {
    pub(super) label: String,
    pub(super) open: bool,
    /// Transcript entry range covered by this folded turn's work.
    pub(super) range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GroupLine {
    pub(super) label: String,
    /// The verb of what the run did most of, for its icon.
    pub(super) verb: &'static str,
    pub(super) open: bool,
    /// At least one call failed.
    pub(super) failed: bool,
    /// Transcript entry range covered by this run of calls.
    pub(super) range: Range<usize>,
}

/// A turn's sub-agents as one card: the calls that started them, and whether it shows
/// them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AgentCard {
    pub(super) calls: Vec<usize>,
    pub(super) open: bool,
}

/// Consecutive finished thoughts merged into a single disclosure on the first thought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ThoughtChain {
    /// Entry indices in chronological order (lead first).
    pub(super) members: Vec<usize>,
    /// Summed thinking duration in milliseconds across the chain.
    pub(super) total_ms: u64,
}

/// What the reader unfolded: folded turns and runs, by the entry their line sits on;
/// and sub-agent cards they opened or closed (`true` open), which otherwise show while
/// an agent runs.
#[derive(Clone, Debug, Default)]
pub(super) struct Unfolded {
    pub(super) turns: HashSet<usize>,
    pub(super) runs: HashSet<usize>,
    pub(super) cards: HashMap<usize, bool>,
    /// Temporarily show this entry, without changing the reader's disclosure choices.
    pub(super) revealed: Option<usize>,
    /// A question or permission takes precedence over the activity line.
    pub(super) decision: bool,
}

/// Whether `entry` is a call that started sub-agents.
fn starts_agents(entry: &ChatEntry) -> bool {
    matches!(entry, ChatEntry::Tool(tool) if !tool.agents.is_empty())
}

/// The newest live activity since the last prompt, shared with the status line.
pub(super) fn activity_index(entries: &[ChatEntry]) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, entry)| !matches!(entry, ChatEntry::User { .. }))
        .find_map(|(index, entry)| match entry {
            ChatEntry::Thought { ended_ms: None, .. } => Some(index),
            ChatEntry::Tool(tool) if tool.status.is_open() => Some(index),
            _ => None,
        })
}

/// The transcript's `entries` as they show: `working` while the last turn runs, with
/// `permission` the call a permission waits on.
pub(super) fn plan(
    entries: &[ChatEntry],
    working: bool,
    permission: Option<&str>,
    unfolded: &Unfolded,
) -> Vec<Shown> {
    let mut shown = vec![Shown::default(); entries.len()];
    let mut start = 0;
    for end in (0..entries.len())
        .filter(|&at| matches!(entries[at], ChatEntry::User { .. }))
        .chain(std::iter::once(entries.len()))
    {
        if start < end {
            plan_turn(
                entries,
                start..end,
                working && end == entries.len(),
                permission,
                unfolded,
                &mut shown,
            );
        }
        start = end + 1;
    }
    shown
}

/// Entries already represented by the checklist, activity line or agent card. Decide
/// before folding so they cannot create a heading or displace the latest real call.
fn redundant(entry: &ChatEntry, current: bool, permission: Option<&str>) -> bool {
    match entry {
        ChatEntry::Thought { .. } => current,
        ChatEntry::Tool(tool) => {
            if permission == Some(tool.id.as_str())
                || !tool.agents.is_empty()
                || !tool.diffs.is_empty()
                || matches!(
                    tool.status,
                    ChatToolStatus::Failed | ChatToolStatus::Stopped
                )
            {
                return false;
            }
            if plan_strip::is_plan_tool(tool) {
                return plan_strip::absorbed(tool);
            }
            (tool.waits_on_agents && !tool.status.is_open())
                || ((current || tool.waits_on_agents)
                    && tool
                        .output
                        .as_deref()
                        .is_none_or(|text| text.trim().is_empty()))
        }
        _ => false,
    }
}

/// Among non-redundant entries, these must also survive turn and run folding.
fn pinned(entry: &ChatEntry, permission: Option<&str>) -> bool {
    match entry {
        ChatEntry::Error { .. } | ChatEntry::Thought { ended_ms: None, .. } => true,
        ChatEntry::Tool(tool) => {
            tool.status != ChatToolStatus::Completed
                || permission == Some(tool.id.as_str())
                || !tool.agents.is_empty()
                || plan_strip::is_plan_tool(tool)
        }
        _ => false,
    }
}

fn plan_turn(
    entries: &[ChatEntry],
    mut turn: Range<usize>,
    active: bool,
    permission: Option<&str>,
    unfolded: &Unfolded,
    shown: &mut [Shown],
) {
    let activity = if active && !unfolded.decision && permission.is_none() {
        activity_index(entries)
    } else {
        None
    };
    let mut can_fold = !active;
    let mut reply = None;
    for at in turn.clone() {
        let entry = &entries[at];
        if redundant(entry, Some(at) == activity, permission) {
            shown[at].body = Body::Hidden;
        } else if can_fold {
            if pinned(entry, permission) {
                can_fold = false;
            } else if matches!(entry, ChatEntry::Agent { .. }) {
                reply = Some(at);
            }
        }
    }
    if can_fold && let Some(reply) = reply {
        let work = turn.start..reply;
        let worked = work.clone().any(|at| {
            shown[at].body != Body::Hidden
                && matches!(entries[at], ChatEntry::Tool(_) | ChatEntry::Thought { .. })
        });
        if worked {
            let open = unfolded.turns.contains(&work.start)
                || unfolded.revealed.is_some_and(|at| work.contains(&at));
            let stopped = entries[turn.clone()]
                .iter()
                .any(|entry| matches!(entry, ChatEntry::Cancelled));
            shown[work.start].fold = Some(FoldLine {
                label: fold_label(stopped, prompt_span(entries, &turn)),
                open,
                range: work.clone(),
            });
            if open {
                for row in &mut shown[work] {
                    row.turn = Some(turn.start);
                }
            } else {
                for row in &mut shown[work] {
                    row.body = Body::Hidden;
                }
                turn.start = reply;
            }
        }
    }
    let cards: Vec<usize> = turn
        .clone()
        // A pending permission is drawn on the tool row, not inside a card.
        .filter(|&at| {
            matches!(&entries[at], ChatEntry::Tool(tool)
            if !tool.agents.is_empty() && permission != Some(tool.id.as_str()))
        })
        .collect();
    if let Some(&first) = cards.first() {
        let open = unfolded.revealed.is_some_and(|at| cards.contains(&at))
            || unfolded.cards.get(&first).copied().unwrap_or_else(|| {
                cards.iter().any(|&at| {
                    matches!(&entries[at], ChatEntry::Tool(tool)
                    if matches!(tool.status, ChatToolStatus::Failed | ChatToolStatus::Stopped)
                        || tool.agents.iter().any(|agent| agent.status.is_open()))
                })
            });
        for &index in &cards[1..] {
            shown[index].body = Body::Hidden;
        }
        shown[first].card = Some(AgentCard { open, calls: cards });
    }
    // A run is calls (but those that started sub-agents, which are the card) and the
    // thoughts between them.
    let member = |entry: &ChatEntry| {
        matches!(entry, ChatEntry::Tool(_) | ChatEntry::Thought { .. }) && !starts_agents(entry)
    };
    let mut index = turn.start;
    while index < turn.end {
        if !member(&entries[index]) {
            index += 1;
            continue;
        }
        let run_start = index;
        while index < turn.end && member(&entries[index]) {
            index += 1;
        }
        plan_run(
            entries,
            run_start..index,
            active && index == turn.end,
            permission,
            unfolded,
            shown,
        );
    }
    chain_finished_thoughts(entries, turn, shown);
}

/// Group only the calls that would otherwise be visible. Keep the original range
/// so opening the group can still expose the full record in order.
fn plan_run(
    entries: &[ChatEntry],
    run: Range<usize>,
    preview: bool,
    permission: Option<&str>,
    unfolded: &Unfolded,
    shown: &mut [Shown],
) {
    let calls = run.clone().filter_map(|at| match &entries[at] {
        ChatEntry::Tool(tool) if shown[at].body != Body::Hidden => Some((at, tool.as_ref())),
        _ => None,
    });
    let latest = if preview {
        calls.clone().next_back().map(|(at, _)| at)
    } else {
        None
    };
    let stays = |at| latest == Some(at) || pinned(&entries[at], permission);
    // No disclosure when it would hide nothing (for example, a failed call and
    // the only other call's live preview).
    if calls.clone().nth(1).is_none()
        || !run
            .clone()
            .any(|at| shown[at].body != Body::Hidden && !stays(at))
    {
        for at in run {
            if unfolded.revealed == Some(at)
                || shown[at]
                    .turn
                    .is_some_and(|start| unfolded.turns.contains(&start))
            {
                shown[at].body = Body::Shown;
            }
        }
        return;
    }

    let start = run.start;
    let explicit = unfolded.runs.contains(&start);
    let open = explicit || unfolded.revealed.is_some_and(|at| run.contains(&at));
    let calls: Vec<_> = calls.map(|(_, tool)| tool).collect();
    let (label, verb) = run_label(&calls);
    shown[start].group = Some(GroupLine {
        label,
        verb,
        open,
        failed: calls
            .iter()
            .any(|tool| tool.status == ChatToolStatus::Failed),
        range: run.clone(),
    });
    for at in run {
        let omitted = shown[at].body == Body::Hidden;
        let always = !omitted && stays(at);
        let keep = always || explicit || unfolded.revealed == Some(at) || (open && !omitted);
        shown[at].body = if keep { Body::Member } else { Body::Hidden };
        if keep && !always {
            shown[at].run = Some(start);
        }
    }
}

/// Chains consecutive visible finished thoughts into one disclosure on the lead thought.
/// Live thoughts (`ended_ms.is_none()`) remain independent until they finish.
fn chain_finished_thoughts(entries: &[ChatEntry], turn: Range<usize>, shown: &mut [Shown]) {
    let mut index = turn.start;
    while index < turn.end {
        let Some(lead_ms) = finished_thought_ms(&entries[index]) else {
            index += 1;
            continue;
        };
        let lead_body = shown[index].body;
        if lead_body == Body::Hidden {
            index += 1;
            continue;
        }
        let mut members = vec![index];
        let mut total_ms = lead_ms;
        let mut cursor = index + 1;
        while cursor < turn.end {
            // Stop if a fold/group/card header sits on this entry.
            if shown[cursor].fold.is_some()
                || shown[cursor].group.is_some()
                || shown[cursor].card.is_some()
            {
                break;
            }
            if shown[cursor].body == Body::Hidden {
                cursor += 1;
                continue;
            }
            if shown[cursor].body != lead_body {
                break;
            }
            let Some(took) = finished_thought_ms(&entries[cursor]) else {
                break;
            };
            members.push(cursor);
            total_ms = total_ms.saturating_add(took);
            cursor += 1;
        }
        if members.len() >= 2 {
            for &follower in &members[1..] {
                shown[follower].body = Body::Hidden;
            }
            shown[index].thought_chain = Some(ThoughtChain { members, total_ms });
        }
        index = cursor;
    }
}

fn finished_thought_ms(entry: &ChatEntry) -> Option<u64> {
    match entry {
        ChatEntry::Thought {
            started_ms,
            ended_ms: Some(ended),
            ..
        } => Some(ended.saturating_sub(*started_ms)),
        _ => None,
    }
}

/// When the prompt that began `turn` was sent and when its turn ended, when the daemon
/// timed it (prompts a resumed session replays are not).
fn prompt_span(entries: &[ChatEntry], turn: &Range<usize>) -> Option<(u64, u64)> {
    match entries.get(turn.start.checked_sub(1)?)? {
        ChatEntry::User {
            sent_ms: Some(sent),
            ended_ms: Some(ended),
            ..
        } => Some((*sent, *ended)),
        _ => None,
    }
}

/// "Worked · 2m 10s", or "Stopped · 40s" when the reader stopped the turn: from its
/// prompt to its end, as the running turn's "Working · 21s" reads. A turn a resumed
/// session replays has no times, so it reads "Worked" (or "Stopped").
fn fold_label(stopped: bool, prompt: Option<(u64, u64)>) -> String {
    let verb = if stopped { "Stopped" } else { "Worked" };
    match prompt.map(|(start, end)| end.saturating_sub(start)) {
        Some(ms) => format!("{verb} · {}", duration_label(ms)),
        None => verb.to_owned(),
    }
}

/// What a run of calls did, by kind, the weightiest first, at most two kinds named:
/// "Ran 2 commands, edited 3 files and 2 more"; with the verb of the first named.
fn run_label(calls: &[&ChatTool]) -> (String, &'static str) {
    // Kinds in the order they are named, with how a count of them reads.
    const KINDS: [(&str, &str, &str); 8] = [
        ("Run", "ran", "command"),
        ("Edit", "edited", "file"),
        ("Delete", "deleted", "file"),
        ("Move", "moved", "file"),
        ("Agents", "ran", "sub-agent"),
        ("Fetch", "fetched", "page"),
        ("Search", "ran", "search"),
        ("Read", "read", "file"),
    ];
    let mut parts: Vec<(&'static str, String)> = Vec::new();
    for (verb, done, noun) in KINDS {
        let of_kind: Vec<&&ChatTool> = calls
            .iter()
            .filter(|tool| rows::tool_kind(tool).0 == verb)
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        let count = match verb {
            // Files count once however often they were touched.
            "Edit" | "Read" | "Delete" | "Move" => {
                let mut paths: Vec<Option<String>> = Vec::new();
                for tool in &of_kind {
                    let path = tool_path(tool);
                    if path.is_none() || !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                paths.len()
            }
            "Agents" => of_kind.iter().map(|tool| tool.agents.len().max(1)).sum(),
            _ => of_kind.len(),
        };
        let noun = match (noun, count) {
            (noun, 1) => noun.to_owned(),
            ("search", _) => "searches".to_owned(),
            (noun, _) => format!("{noun}s"),
        };
        parts.push((verb, format!("{done} {count} {noun}")));
    }
    let others = calls
        .iter()
        .filter(|tool| {
            !KINDS
                .iter()
                .any(|(verb, ..)| rows::tool_kind(tool).0 == *verb)
        })
        .count();
    if others > 0 {
        parts.push((
            "Tool",
            format!(
                "used {others} {}",
                if others == 1 { "tool" } else { "tools" }
            ),
        ));
    }
    let verb = parts.first().map_or("Tool", |(verb, _)| *verb);
    let mut label = parts
        .iter()
        .take(2)
        .map(|(_, part)| part.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if parts.len() > 2 {
        label.push_str(&format!(" and {} more", parts.len() - 2));
    }
    let mut letters = label.chars();
    let label = letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default();
    (label, verb)
}

/// The file a call works on: where it reported, else its input's path.
fn tool_path(tool: &ChatTool) -> Option<String> {
    if let Some(path) = tool
        .locations
        .first()
        .or_else(|| tool.diffs.first().map(|edit| &edit.path))
    {
        return Some(path.clone());
    }
    let input: serde_json::Value = serde_json::from_str(tool.input.as_deref()?).ok()?;
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|key| input.get(*key)?.as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::ChatAgent;

    fn user() -> ChatEntry {
        ChatEntry::User {
            text: "go".into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: None,
            ended_ms: None,
        }
    }

    fn reply() -> ChatEntry {
        ChatEntry::Agent {
            text: "done".into(),
        }
    }

    fn call(kind: &str, path: &str, started: u64, ended: u64) -> ChatEntry {
        ChatEntry::Tool(Box::new(ChatTool {
            id: format!("{kind}-{path}-{started}"),
            name: None,
            title: kind.into(),
            kind: kind.into(),
            status: ChatToolStatus::Completed,
            input: Some(format!(r#"{{ "path": "{path}" }}"#)),
            output: None,
            diffs: Vec::new(),
            locations: Vec::new(),
            started_ms: started,
            ended_ms: Some(ended),
            agents: Vec::new(),
            waits_on_agents: false,
        }))
    }

    fn todo(status: ChatToolStatus, output: &str) -> ChatEntry {
        let mut entry = call("other", "", 0, 1);
        if let ChatEntry::Tool(tool) = &mut entry {
            tool.id = "todo-1".into();
            tool.name = Some("todo".into());
            tool.status = status;
            tool.output = Some(output.into());
        }
        entry
    }

    fn running() -> ChatEntry {
        let mut entry = call("execute", "", 0, 1);
        if let ChatEntry::Tool(tool) = &mut entry {
            tool.status = ChatToolStatus::Running;
            tool.ended_ms = None;
        }
        entry
    }

    fn bodies(plan: &[Shown]) -> Vec<char> {
        plan.iter()
            .map(|shown| match shown.body {
                Body::Shown => 's',
                Body::Member => 'm',
                Body::Hidden => '-',
            })
            .collect()
    }

    #[test]
    fn a_settled_turn_folds_its_work_before_the_last_reply() {
        let entries = [
            user(),
            call("execute", "", 1_000, 2_000),
            reply(),
            call("edit", "a.rs", 2_000, 3_000),
            call("edit", "a.rs", 3_000, 61_000),
            reply(),
        ];
        let plan = plan(&entries, false, None, &Unfolded::default());
        assert_eq!(bodies(&plan), ['s', '-', '-', '-', '-', 's']);
        assert_eq!(
            plan[1].fold,
            Some(FoldLine {
                label: "Worked".into(),
                open: false,
                range: 1..5,
            })
        );
        // Unfolded, the edits in a row fold under their own line.
        let mut unfolded = Unfolded::default();
        unfolded.turns.insert(1);
        let plan = super::plan(&entries, false, None, &unfolded);
        assert_eq!(bodies(&plan), ['s', 's', 's', '-', '-', 's']);
        assert_eq!(
            plan[3].group.as_ref().map(|group| group.label.as_str()),
            Some("Edited 1 file")
        );
    }

    #[test]
    fn a_timed_prompt_counts_the_whole_turn() {
        let timed = ChatEntry::User {
            text: "go".into(),
            files: Vec::new(),
            images: Vec::new(),
            sent_ms: Some(10_000),
            ended_ms: Some(25_000),
        };
        let entries = [timed, call("read", "a.rs", 12_000, 12_100), reply()];
        let plan = plan(&entries, false, None, &Unfolded::default());
        assert_eq!(
            plan[1].fold.as_ref().map(|fold| fold.label.as_str()),
            Some("Worked · 15s")
        );
    }

    #[test]
    fn a_running_turn_shows_its_runs_latest_call_and_never_folds() {
        let entries = [
            user(),
            call("read", "a.rs", 0, 1),
            call("read", "b.rs", 1, 2),
            call("execute", "", 2, 3),
        ];
        let plan = plan(&entries, true, None, &Unfolded::default());
        assert_eq!(bodies(&plan), ['s', '-', '-', 'm']);
        assert!(plan[1].fold.is_none());
        assert_eq!(
            plan[1].group.as_ref().map(|group| group.label.as_str()),
            Some("Ran 1 command, read 2 files")
        );
    }

    #[test]
    fn status_only_work_makes_no_fold_or_group_and_remains_searchable() {
        let update = todo(ChatToolStatus::Completed, "- [ ] Patch parser");
        let entries = [user(), update.clone(), update, reply()];
        let shown = plan(&entries, false, None, &Unfolded::default());
        assert_eq!(bodies(&shown), ['s', '-', '-', 's']);
        assert!(
            shown
                .iter()
                .all(|row| row.fold.is_none() && row.group.is_none())
        );

        let matches = search::find_matching_rows(&entries, "parser");
        assert_eq!(matches, [1, 2]);
        let unfolded = Unfolded {
            revealed: Some(matches[1]),
            ..Default::default()
        };
        let shown = plan(&entries, false, None, &unfolded);
        assert_eq!(bodies(&shown), ['s', '-', 's', 's']);
        assert!(
            shown
                .iter()
                .all(|row| row.fold.is_none() && row.group.is_none())
        );
    }

    #[test]
    fn a_plan_and_bare_activity_do_not_count_or_replace_a_runs_latest_result() {
        let entries = [
            user(),
            call("read", "a", 0, 1),
            todo(ChatToolStatus::Completed, "[x] Read a"),
            call("read", "b", 2, 3),
            todo(ChatToolStatus::Completed, "[x] Read b"),
            running(),
        ];
        let mut unfolded = Unfolded::default();
        let shown = plan(&entries, true, None, &unfolded);
        assert_eq!(bodies(&shown), ['s', '-', '-', 'm', '-', '-']);
        assert_eq!(shown[1].group.as_ref().unwrap().label, "Read 2 files");
        unfolded.revealed = Some(5);
        let shown = plan(&entries, true, None, &unfolded);
        assert_eq!(shown[5].run, Some(1));
        assert_eq!(bodies(&shown), ['s', 'm', '-', 'm', '-', 'm']);
        unfolded.revealed = None;
        unfolded.runs.insert(1);
        let shown = plan(&entries, true, None, &unfolded);
        assert_eq!(bodies(&shown), ['s', 'm', 'm', 'm', 'm', 'm']);

        let shown = plan(&entries[..3], true, None, &Unfolded::default());
        assert_eq!(bodies(&shown), ['s', 's', '-']);
        assert!(shown[1].group.is_none());
    }

    #[test]
    fn reveal_reaches_through_both_folds_without_opening_unrelated_work() {
        let entries = [
            user(),
            call("read", "a", 0, 1),
            todo(ChatToolStatus::Completed, "[x] Read a"),
            call("read", "b", 1, 2),
            reply(),
            user(),
            todo(ChatToolStatus::Completed, "[ ] New task"),
        ];
        let mut unfolded = Unfolded {
            revealed: Some(2),
            ..Default::default()
        };
        let shown = plan(&entries, false, None, &unfolded);
        assert!(shown[1].fold.as_ref().unwrap().open);
        assert!(shown[1].group.as_ref().unwrap().open);
        assert_eq!(shown[2].body, Body::Member);
        assert_eq!(shown[6].body, Body::Hidden);

        unfolded.revealed = Some(6);
        let shown = plan(&entries, false, None, &unfolded);
        assert!(!shown[1].fold.as_ref().unwrap().open);
        assert_eq!(shown[2].body, Body::Hidden);
        assert_eq!(shown[6].body, Body::Shown);
    }

    #[test]
    fn failed_stopped_unparsed_and_permission_bound_calls_survive_both_folds() {
        let mut failed = call("execute", "", 0, 1);
        if let ChatEntry::Tool(tool) = &mut failed {
            tool.status = ChatToolStatus::Failed;
            tool.waits_on_agents = true;
        }
        for (entry, permission) in [
            (failed, None),
            (todo(ChatToolStatus::Failed, "[x] Try"), None),
            (todo(ChatToolStatus::Stopped, "[x] Try"), None),
            (todo(ChatToolStatus::Completed, "not a checklist"), None),
            (todo(ChatToolStatus::Completed, "[x] Try"), Some("todo-1")),
        ] {
            let entries = [user(), entry, call("read", "a", 1, 2), reply()];
            let shown = plan(&entries, false, permission, &Unfolded::default());
            assert_eq!(bodies(&shown), ['s', 'm', '-', 's']);
            assert!(shown[1].fold.is_none());
            let group = shown[1].group.as_ref().unwrap();
            assert_eq!(
                group.failed,
                matches!(&entries[1], ChatEntry::Tool(tool) if tool.status == ChatToolStatus::Failed)
            );
        }
    }

    #[test]
    fn only_the_current_bare_call_is_redundant() {
        let entries = [running(), user(), running()];
        assert_eq!(activity_index(&entries[..2]), None);
        assert_eq!(activity_index(&entries), Some(2));
        let unfolded = Unfolded::default();
        assert_eq!(
            bodies(&plan(&entries, true, None, &unfolded)),
            ['s', 's', '-']
        );
        assert_eq!(plan(&entries, false, None, &unfolded)[2].body, Body::Shown);
        let decision = Unfolded {
            decision: true,
            ..Default::default()
        };
        assert_eq!(plan(&entries, true, None, &decision)[2].body, Body::Shown);

        let mut output = running();
        let mut diff = running();
        if let ChatEntry::Tool(tool) = &mut output {
            tool.output = Some("Compiling…".into());
        }
        if let ChatEntry::Tool(tool) = &mut diff {
            tool.diffs.push(compi_protocol::chat::ChatDiff {
                path: "main.rs".into(),
                old_text: None,
                new_text: Some("fn main() {}".into()),
            });
        }
        let entries = [user(), output, diff];
        let shown = plan(&entries, true, None, &unfolded);
        assert_eq!(bodies(&shown), ['s', 's', 's']);
        assert!(shown[1].group.is_none());
        assert_eq!(
            plan(&entries[..2], true, None, &unfolded)[1].body,
            Body::Shown
        );
    }

    #[test]
    fn failed_turns_waiting_calls_and_running_agents_stay_in_view() {
        let failed = [
            user(),
            call("execute", "", 0, 1),
            ChatEntry::Error {
                message: "boom".into(),
            },
            reply(),
        ];
        assert!(
            plan(&failed, false, None, &Unfolded::default())[1]
                .fold
                .is_none()
        );
        let task = |status: ChatToolStatus| {
            let mut task = call("other", "", 0, 1);
            if let ChatEntry::Tool(tool) = &mut task {
                tool.id = format!("task-{status:?}");
                tool.agents.push(ChatAgent {
                    id: "A".into(),
                    agent: "task".into(),
                    status,
                    activity: None,
                    tool_count: 0,
                    started_ms: None,
                    duration_ms: 0,
                    cost: None,
                    model: None,
                    assignment: None,
                    result: None,
                    steps: Vec::new(),
                });
            }
            task
        };
        let mut entries = vec![
            user(),
            call("read", "a.rs", 0, 1),
            task(ChatToolStatus::Running),
            call("read", "b", 1, 2),
            task(ChatToolStatus::Completed),
            reply(),
        ];
        // The turn's sub-agents are one card, on its first call that started any, open
        // while one runs; the turn does not fold, and the card splits the reads' run.
        let shown = plan(&entries, false, None, &Unfolded::default());
        assert!(shown[1].fold.is_none());
        assert_eq!(bodies(&shown), ['s', 's', 's', 's', '-', 's']);
        assert_eq!(
            shown[2].card,
            Some(AgentCard {
                calls: vec![2, 4],
                open: true
            })
        );
        // A bound approval must appear on the original tool row, not inside a card.
        let waiting = plan(&entries, true, Some("task-Running"), &Unfolded::default());
        assert_eq!(waiting[2].body, Body::Shown);
        assert!(waiting[2].card.is_none());
        assert_eq!(waiting[4].card.as_ref().unwrap().calls, [4]);

        // Once all finished, the card stays available but closes until opened.
        entries[2] = task(ChatToolStatus::Completed);
        let mut unfolded = Unfolded::default();
        let shown = plan(&entries, false, None, &unfolded);
        assert_eq!(shown[2].card.as_ref().map(|card| card.open), Some(false));
        unfolded.cards.insert(2, true);
        let shown = plan(&entries, false, None, &unfolded);
        assert_eq!(shown[2].card.as_ref().map(|card| card.open), Some(true));
    }

    #[test]
    fn a_run_names_its_weightiest_kinds_first() {
        let calls = [
            call("read", "a", 0, 1),
            call("read", "b", 0, 1),
            call("search", "", 0, 1),
            call("edit", "a", 0, 1),
            call("execute", "", 0, 1),
        ];
        let calls: Vec<&ChatTool> = calls
            .iter()
            .filter_map(|entry| match entry {
                ChatEntry::Tool(tool) => Some(tool.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            run_label(&calls),
            ("Ran 1 command, edited 1 file and 2 more".to_owned(), "Run")
        );
    }

    #[test]
    fn consecutive_finished_thoughts_chain_and_sum_duration() {
        let thought = |started, ended| ChatEntry::Thought {
            text: "step".into(),
            started_ms: started,
            ended_ms: ended,
        };
        let entries = vec![
            user(),
            thought(1_000, Some(3_000)),
            thought(3_000, Some(5_500)),
            thought(5_500, None),
        ];
        let shown = plan(&entries, true, None, &Unfolded::default());
        assert_eq!(
            shown[1].thought_chain,
            Some(ThoughtChain {
                members: vec![1, 2],
                total_ms: 4_500,
            })
        );
        assert_eq!(shown[1].body, Body::Shown);
        assert_eq!(shown[2].body, Body::Hidden);
        // The status line owns the live thought until it finishes or is requested.
        assert_eq!(shown[3].body, Body::Hidden);
        assert!(shown[3].thought_chain.is_none());
        let unfolded = Unfolded {
            revealed: Some(3),
            ..Default::default()
        };
        assert_eq!(plan(&entries, true, None, &unfolded)[3].body, Body::Shown);
    }
}
