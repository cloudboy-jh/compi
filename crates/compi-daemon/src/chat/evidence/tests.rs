use super::*;
use crate::chat::Inner;
use serde_json::json;

const OK: &str =
    "test result: ok. 5 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const FAILED: &str = "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s";

#[test]
fn omp_shows_open_actions_and_worker_counts_without_worker_text() {
    let mut inner = Inner::default();
    inner.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "task", "name": "task", "kind": "other",
        "title": "PRIVATE", "status": "completed", "rawOutput": { "details": { "progress": [
            { "id": "PRIVATE-1", "status": "running", "assignment": "PRIVATE", "lastIntent": "PRIVATE" },
            { "id": "PRIVATE-2", "status": "pending" },
            { "id": "PRIVATE-3", "status": "completed" },
            { "id": "PRIVATE-4", "status": "failed" },
            { "id": "PRIVATE-5", "status": "aborted" }
        ] } }
    }));
    assert_eq!(
        observe(&inner.state.entries).action,
        Some(Action::Delegating)
    );
    inner.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "wait", "name": "wait", "status": "in_progress",
        "rawOutput": { "details": { "jobs": [
            { "id": "PRIVATE-1", "type": "task", "status": "completed", "resultText": OK }
        ] } }
    }));
    let evidence = observe(&inner.state.entries);
    assert_eq!(evidence.action, Some(Action::WaitingForWorkers));
    assert_eq!(
        evidence.workers,
        Some(Workers {
            running: 1,
            completed: 2,
            failed: 1,
            stopped: 1,
        })
    );
    assert_eq!(evidence.tests, None);
    assert!(
        !serde_json::to_string(&evidence)
            .unwrap()
            .contains("PRIVATE")
    );
    inner.update(&json!({
        "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": OK }
    }));
    let reply = observe(&inner.state.entries);
    assert_eq!(reply.action, Some(Action::Responding));
    assert_eq!(reply.workers, evidence.workers);
    assert_eq!(reply.tests, None);
}

#[test]
fn a_steer_keeps_the_open_action_and_the_harness_kind_beats_its_arguments() {
    let mut inner = Inner::default();
    inner.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "read", "name": "shell", "kind": "read",
        "status": "in_progress", "rawInput": { "command": "cargo test" }, "rawOutput": OK,
        "locations": [{ "path": "/PRIVATE/read" }]
    }));
    inner.update(&json!({
        "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": OK }
    }));
    let evidence = observe(&inner.state.entries);
    assert_eq!(evidence.action, Some(Action::Reading));
    assert_eq!(evidence.changes, None);
    assert_eq!(evidence.tests, None);
}

#[test]
fn completed_edits_count_each_path_once_and_exclude_context_lines() {
    let mut inner = Inner::default();
    for status in ["failed", "pending", "in_progress", "completed"] {
        inner.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": status, "kind": "edit", "status": status,
            "content": [{ "type": "diff", "path": format!("/PRIVATE/{status}"),
                "oldText": "a\nold\nb\n", "newText": "a\nnew\nmore\nb\n" }]
        }));
    }
    inner.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "second", "kind": "edit", "status": "completed",
        "content": [
            { "type": "diff", "path": "/PRIVATE/completed", "oldText": "more\n", "newText": "" },
            { "type": "diff", "path": "/PRIVATE/unchanged", "oldText": "same", "newText": "same" }
        ]
    }));
    let evidence = observe(&inner.state.entries);
    assert_eq!(evidence.action, Some(Action::Editing));
    assert_eq!(
        evidence.changes,
        Some(Changes {
            files: 1,
            additions: Some(2),
            deletions: Some(2),
        })
    );
    assert!(
        !serde_json::to_string(&evidence)
            .unwrap()
            .contains("PRIVATE")
    );
}

#[test]
fn missing_sides_locations_only_and_large_diffs_omit_line_totals() {
    for mut call in [
        json!({ "name": "write", "content": [{ "type": "diff", "path": "b", "newText": "x" }] }),
        json!({ "kind": "delete", "locations": [{ "path": "b" }] }),
        json!({ "kind": "edit", "content": [{ "type": "diff", "path": "b",
            "oldText": "x", "newText": "x\n".repeat(20_000) }] }),
    ] {
        call["sessionUpdate"] = "tool_call".into();
        call["toolCallId"] = "another".into();
        call["status"] = "completed".into();
        let mut turn = Inner::default();
        turn.update(&call);
        turn.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "edit", "kind": "edit", "status": "completed",
            "content": [{ "type": "diff", "path": "a", "oldText": "foo", "newText": "bar" }]
        }));
        assert_eq!(
            observe(&turn.state.entries).changes,
            Some(Changes {
                files: 2,
                additions: None,
                deletions: None,
            })
        );
    }
}

fn command(command: &str, output: &str, status: ChatToolStatus) -> ChatEntry {
    let mut tool = Inner::default().tool_call("command");
    tool.kind = "execute".into();
    tool.title = "cargo test".into();
    tool.input = Some(json!({ "command": command }).to_string());
    tool.output = Some(output.into());
    tool.status = status;
    ChatEntry::Tool(Box::new(tool))
}

#[test]
fn cargo_counts_observed_suites_including_failures() {
    let mut inner = Inner::default();
    inner.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "run", "kind": "execute", "name": "bash",
        "status": "in_progress", "rawInput": { "command": "cargo +stable test -p example" }
    }));
    let live = observe(&inner.state.entries);
    assert_eq!(live.action, Some(Action::RunningTests));
    assert_eq!(live.tests, None);
    inner.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "run", "status": "failed",
        "rawOutput": { "content": [{ "type": "text", "text": format!("{OK}\r\n\n{FAILED}\nerror: PRIVATE") }] }
    }));
    let evidence = observe(&inner.state.entries);
    assert_eq!(evidence.action, None);
    assert_eq!(
        evidence.tests,
        Some(TestResults {
            passed: 7,
            failed: 1,
            ignored: 2,
        })
    );
}

#[test]
fn examples_titles_and_exit_status_are_not_test_results() {
    let mut entries = vec![
        ChatEntry::Thought {
            text: OK.into(),
            started_ms: 1,
            ended_ms: Some(2),
        },
        ChatEntry::Agent { text: OK.into() },
        ChatEntry::Error { message: OK.into() },
    ];
    for cmd in [
        "echo cargo test",
        "cargo test; cat log",
        "cargo test --no-run",
    ] {
        entries.push(command(cmd, OK, ChatToolStatus::Completed));
    }
    assert_eq!(observe(&entries), Evidence::default());
    entries.push(command(
        "cargo test",
        "exit code 0",
        ChatToolStatus::Completed,
    ));
    assert_eq!(observe(&entries).tests, None);
}

#[test]
fn retries_without_reliable_results_clear_previous_counts() {
    use ChatToolStatus::*;
    for (status, output) in [
        (Running, OK),
        (Stopped, OK),
        (Failed, OK),
        (
            Completed,
            "…older output omitted\ntest result: ok. 1 passed; 0 failed; 0 ignored",
        ),
        (
            Completed,
            "test result: FAILED. 1 passed; 0 failed; 0 ignored",
        ),
    ] {
        let first = command("cargo test", OK, Completed);
        let retry = command("cargo test", output, status);
        assert_eq!(observe(&[first, retry]).tests, None);
    }
}
