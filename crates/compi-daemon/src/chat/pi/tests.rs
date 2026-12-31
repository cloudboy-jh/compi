//! Pi 0.84.1's RPC mode, as recorded from the installed program (`pi --mode rpc` on
//! Windows, `probe.jsonl`): a run that runs a command, writes and edits a file, a stopped
//! run, a steered one, a failed one and a prompt Pi turned down.
use super::*;
use compi_protocol::chat::{ChatPicks, ChatState};

const PROBE: &str = include_str!("probe.jsonl");

/// The recorded lines of section `name` (`# name` in `probe.jsonl`).
fn recorded(name: &str) -> Vec<Value> {
    PROBE
        .split("\n# ")
        .map(|section| section.trim_start_matches("# "))
        .find_map(|section| section.strip_prefix(name)?.strip_prefix('\n'))
        .unwrap_or_else(|| panic!("no section {name}"))
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn feed(inner: &mut Inner, lines: Vec<Value>) {
    for line in lines {
        handle(inner, line);
    }
}

fn sent(inner: &mut Inner) -> Vec<Value> {
    std::mem::take(&mut inner.pi().sent)
}

/// Answers the last command of type `kind` Compi sent with `answer`, a recorded response.
fn answer(inner: &mut Inner, kind: &str, mut answer: Value) {
    let command = inner
        .pi_state()
        .sent
        .iter()
        .rev()
        .find(|command| command["type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} sent"))
        .clone();
    answer["id"] = command["id"].clone();
    handle(inner, answer);
}

fn pi_chat() -> Inner {
    Inner {
        state: ChatState {
            harness: ChatHarness::Pi,
            status: ChatStatus::Ready,
            session: Some("01a22fcc-34e5-7376-912c-6ea3c67fa117".into()),
            ..ChatState::default()
        },
        initialized: true,
        driver: Driver::Pi(Box::default()),
        ..Inner::default()
    }
}

fn start_prompt(inner: &mut Inner, text: &str) {
    inner.start_prompt(Prompt {
        text: text.into(),
        files: Vec::new(),
        images: Vec::new(),
    });
}

fn tool(inner: &Inner, index: usize) -> &ChatTool {
    match &inner.state.entries[index] {
        ChatEntry::Tool(tool) => tool,
        other => panic!("not a tool call: {other:?}"),
    }
}

#[test]
fn a_new_session_lists_models_reads_the_state_and_takes_the_picks() {
    let mut inner = Inner {
        state: ChatState {
            harness: ChatHarness::Pi,
            ..ChatState::default()
        },
        picks: ChatPicks {
            model: Some("openai-codex/gpt-6-luna".into()),
            thought_level: Some("xhigh".into()),
        },
        driver: Driver::Pi(Box::default()),
        ..Inner::default()
    };
    let args = launch_args(&mut inner);
    assert_eq!(
        args,
        [
            Arg::word("--mode"),
            Arg::word("rpc"),
            Arg::Note("--append-system-prompt")
        ]
    );
    start(&mut inner);
    let started: Vec<Value> = sent(&mut inner);
    assert_eq!(started[0]["type"], "get_available_models");
    assert_eq!(started[1]["type"], "get_commands");
    inner.pi().sent = started;
    let [state, models, levels, commands] = <[Value; 4]>::try_from(recorded("start")).unwrap();
    answer(&mut inner, "get_available_models", models);
    answer(&mut inner, "get_commands", commands);
    assert!(inner.initialized);
    assert_eq!(inner.state.commands[0].name, "llama");
    answer(&mut inner, "get_state", state);
    assert_eq!(
        inner.state.session.as_deref(),
        Some("01a22fc7-db20-7918-8a0c-e910dce17f61")
    );
    assert_eq!(
        inner.state.option("model").unwrap().current,
        "openrouter/deepseek/deepseek-v4-flash"
    );
    // The user's model, which Pi lists.
    let pick = sent(&mut inner).pop().unwrap();
    assert_eq!(pick["type"], "set_model");
    assert_eq!(pick["provider"], "openai-codex");
    assert_eq!(pick["modelId"], "gpt-6-luna");
    inner.pi().sent.push(pick);
    answer(
        &mut inner,
        "set_model",
        json!({ "type": "response", "command": "set_model", "success": true, "data": {} }),
    );
    answer(
        &mut inner,
        "get_state",
        json!({"type":"response","success":true,"data":{
            "model":{"provider":"openai-codex","id":"gpt-6-luna"}, "thinkingLevel":"low"
        }}),
    );
    answer(&mut inner, "get_available_thinking_levels", levels);
    let level = sent(&mut inner).pop().unwrap();
    assert_eq!(level["type"], "set_thinking_level");
    assert_eq!(level["level"], "xhigh");
    assert_eq!(inner.state.status, ChatStatus::Starting);
    inner.pi().sent.push(level);
    answer(
        &mut inner,
        "set_thinking_level",
        json!({ "type": "response", "command": "set_thinking_level", "success": true }),
    );
    assert_eq!(inner.state.status, ChatStatus::Ready);
    let model = inner.state.option("model").unwrap();
    assert_eq!(model.current, "openai-codex/gpt-6-luna");
    assert_eq!(model.current_name(), "GPT-6 Luna");
    assert_eq!(model.choices.len(), 3);
    let thinking = inner.state.option("thought_level").unwrap();
    assert_eq!(thinking.current, "xhigh");
    assert_eq!(thinking.current_name(), "Extra high");
}

#[test]
fn a_run_shows_its_command_write_and_edit_then_its_reply_and_usage() {
    let mut inner = pi_chat();
    start_prompt(&mut inner, "Use your bash tool to run: echo hello-from-pi.");
    let prompt = sent(&mut inner).pop().unwrap();
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(
        prompt["message"],
        "Use your bash tool to run: echo hello-from-pi."
    );
    feed(&mut inner, recorded("run"));
    let entries = &inner.state.entries;
    assert_eq!(entries.len(), 5, "{entries:#?}");
    let bash = tool(&inner, 1);
    assert_eq!(bash.kind, "execute");
    assert_eq!(bash.title, "echo hello-from-pi");
    assert_eq!(bash.output.as_deref(), Some("hello-from-pi\n"));
    assert_eq!(bash.status, ChatToolStatus::Completed);
    let write = tool(&inner, 2);
    assert_eq!(write.kind, "edit");
    assert_eq!(write.title, "Write note.txt");
    assert_eq!(write.locations, ["note.txt"]);
    assert_eq!(
        write.diffs,
        [ChatDiff {
            path: "note.txt".into(),
            old_text: None,
            new_text: Some("one\n".into()),
        }]
    );
    // An edit's diff is Pi's patch.
    let edit = tool(&inner, 3);
    assert_eq!(edit.title, "Edit note.txt");
    assert_eq!(
        edit.diffs,
        [ChatDiff {
            path: "note.txt".into(),
            old_text: Some("one\n".into()),
            new_text: Some("two\n".into()),
        }]
    );
    assert_eq!(
        inner.state.entries[4],
        ChatEntry::Agent {
            text: "done".into()
        }
    );
    assert_eq!(inner.state.status, ChatStatus::Ready);
    assert_eq!(inner.unseen, Some(super::super::Unseen::Done));
    let stats = recorded("stats").remove(0);
    answer(&mut inner, "get_session_stats", stats);
    let usage = inner.state.usage.as_ref().unwrap();
    assert_eq!((usage.used, usage.size), (3839, 272_000));
    assert!(usage.cost.is_some_and(|cost| cost > 0.0));
}

#[test]
fn a_stopped_run_ends_cancelled_with_its_command_stopped() {
    let mut inner = pi_chat();
    start_prompt(
        &mut inner,
        "Use your bash tool to run: sleep 30 && echo slept.",
    );
    let lines = recorded("stopped");
    let stop = lines
        .iter()
        .position(|line| line["type"] == "tool_execution_end")
        .unwrap();
    let mut lines = lines.into_iter();
    feed(&mut inner, lines.by_ref().take(stop).collect());
    cancel(&mut inner);
    assert_eq!(sent(&mut inner).pop().unwrap()["type"], "abort");
    feed(&mut inner, lines.collect());
    let sleep = tool(&inner, 1);
    assert_eq!(sleep.status, ChatToolStatus::Stopped);
    assert_eq!(sleep.output.as_deref(), Some("Command aborted"));
    assert_eq!(inner.state.entries.last(), Some(&ChatEntry::Cancelled));
    assert_eq!(inner.state.status, ChatStatus::Ready);
}

#[test]
fn a_steered_prompt_shows_once_pi_takes_it() {
    let mut inner = pi_chat();
    start_prompt(
        &mut inner,
        "Use your bash tool to run: sleep 4 && echo four.",
    );
    let lines = recorded("steered");
    let queued = lines
        .iter()
        .position(|line| line["type"] == "queue_update")
        .unwrap();
    let mut lines = lines.into_iter();
    feed(&mut inner, lines.by_ref().take(queued).collect());
    let (can, send) = WIRE.steer.unwrap();
    assert!(can(&inner));
    send(
        &mut inner,
        "Pi",
        Prompt {
            text: "Also, end your reply with the word steered.".into(),
            files: Vec::new(),
            images: Vec::new(),
        },
    )
    .unwrap();
    let steer = sent(&mut inner).pop().unwrap();
    assert_eq!(steer["streamingBehavior"], "steer");
    // Only the run's prompt shows until Pi takes the steered one.
    assert_eq!(inner.state.entries.len(), 2);
    feed(&mut inner, lines.collect());
    let entries = &inner.state.entries;
    assert!(matches!(
        &entries[2],
        ChatEntry::User { text, .. } if text == "Also, end your reply with the word steered."
    ));
    assert_eq!(
        entries[3],
        ChatEntry::Agent {
            text: "four steered".into()
        }
    );
    assert!(inner.pi_state().steering.is_empty());
    assert_eq!(inner.state.status, ChatStatus::Ready);
}

#[test]
fn a_failed_reply_and_a_turned_down_prompt_end_with_their_errors() {
    let mut inner = pi_chat();
    start_prompt(&mut inner, "hello");
    feed(&mut inner, recorded("failed"));
    assert_eq!(
        inner.state.entries.last(),
        Some(&ChatEntry::Error {
            message: "405 status code (no body)".into()
        })
    );
    start_prompt(&mut inner, "hello");
    let rejected = recorded("rejected").remove(0);
    answer(&mut inner, "prompt", rejected);
    assert!(matches!(
        inner.state.entries.last(),
        Some(ChatEntry::Error { message }) if message.starts_with("No API key found")
    ));
    assert_eq!(inner.state.status, ChatStatus::Ready);
}

#[test]
fn reasoning_streams_into_a_thought_that_ends_with_the_reply() {
    let mut inner = pi_chat();
    start_prompt(&mut inner, "think");
    // `thinking_start` and `thinking_end` as Pi 0.84.1 sent them; `thinking_delta` as its
    // RPC documentation gives it (the recorded model shared no reasoning text).
    feed(
        &mut inner,
        vec![
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"The ball "}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"costs 0.05."}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_end","contentIndex":0,"content":""}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"0.05"}}),
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"The ball costs 0.05."},{"type":"text","text":"0.05"}],"stopReason":"stop"}}),
            json!({"type":"thinking_level_changed","level":"high"}),
            json!({"type":"session_info_changed","name":"Probe session"}),
            json!({"type":"agent_settled"}),
        ],
    );
    assert!(matches!(
        &inner.state.entries[1],
        ChatEntry::Thought { text, ended_ms: Some(_), .. } if text == "The ball costs 0.05."
    ));
    assert_eq!(
        inner.state.entries[2],
        ChatEntry::Agent {
            text: "0.05".into()
        }
    );
    assert_eq!(inner.state.entries.len(), 3);
    assert_eq!(inner.state.title.as_deref(), Some("Probe session"));
}

#[test]
fn a_resumed_session_opens_by_its_id_and_replays_unless_compi_kept_it() {
    let mut inner = pi_chat();
    inner.state.status = ChatStatus::Starting;
    inner.initialized = false;
    let args = launch_args(&mut inner);
    assert_eq!(
        args[3..],
        [
            Arg::word("--session-id"),
            Arg::word("01a22fcc-34e5-7376-912c-6ea3c67fa117")
        ]
    );
    start(&mut inner);
    let [state, models, levels, _] = <[Value; 4]>::try_from(recorded("start")).unwrap();
    answer(&mut inner, "get_available_models", models);
    answer(&mut inner, "get_state", state);
    // Pi's messages, replayed: Compi kept no transcript.
    let messages = recorded("messages").remove(0);
    answer(&mut inner, "get_messages", messages);
    answer(&mut inner, "get_available_thinking_levels", levels);
    // A resumed session keeps its own model and level: nothing set.
    assert!(
        !sent(&mut inner).iter().any(
            |command| command["type"] == "set_model" || command["type"] == "set_thinking_level"
        )
    );
    assert_eq!(inner.state.status, ChatStatus::Ready);
    let entries = &inner.state.entries;
    assert!(matches!(
        &entries[0],
        ChatEntry::User { text, sent_ms: None, .. } if text.starts_with("Use your bash tool")
    ));
    assert_eq!(tool(&inner, 1).output.as_deref(), Some("hello-from-pi\n"));
    assert_eq!(tool(&inner, 3).diffs[0].new_text.as_deref(), Some("two\n"));
    assert!(entries.contains(&ChatEntry::Agent {
        text: "four steered".into()
    }));
    assert!(inner.thread.is_some());
}

#[test]
fn an_extension_dialog_is_a_question_answered_in_its_kind() {
    let mut inner = pi_chat();
    handle(
        &mut inner,
        json!({"type":"extension_ui_request","id":"uuid-1","method":"select","title":"Allow dangerous command?","options":["Allow","Block"]}),
    );
    handle(
        &mut inner,
        json!({"type":"extension_ui_request","id":"uuid-2","method":"confirm","title":"Clear session?","message":"All messages will be lost."}),
    );
    handle(
        &mut inner,
        json!({"type":"extension_ui_request","id":"uuid-5","method":"notify","message":"Command blocked"}),
    );
    let question = inner.state.question.clone().unwrap();
    assert_eq!(question.message, "Allow dangerous command?");
    assert_eq!(question.fields[0].choices.len(), 2);
    let answers = ChatAnswers::from([(
        "value".to_owned(),
        ChatAnswer::Choices {
            values: vec!["Block".into()],
        },
    )]);
    answer_question(&mut inner, Some(answers)).unwrap();
    assert_eq!(
        sent(&mut inner),
        [json!({"type":"extension_ui_response","id":"uuid-1","value":"Block"})]
    );
    let confirm = inner.state.question.clone().unwrap();
    assert_eq!(
        confirm.message,
        "Clear session?\n\nAll messages will be lost."
    );
    cancel(&mut inner);
    let replies = sent(&mut inner);
    assert_eq!(
        replies[0],
        json!({"type":"extension_ui_response","id":"uuid-2","cancelled":true})
    );
    assert_eq!(replies[1]["type"], "abort");
    assert!(inner.state.question.is_none());
}

#[test]
fn the_session_header_locates_another_checkout_only_in_pis_own_store() {
    let root = std::env::temp_dir().join(format!("compi-pi-discovery-{}", std::process::id()));
    let lines = [
        r#"{"type":"session","id":"other","cwd":"/my.project/work-tree"}"#,
        r#"{"type":"message","cwd":"/changed","message":{"role":"user","content":"fix it"}}"#,
    ];
    for parent in ["sessions", "custom"] {
        let store = root.join(parent);
        let here = store.join("--here--");
        let there = store.join("--my.project-work-tree--");
        let unrelated = store.join("exports");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::create_dir_all(&there).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(there.join("time_other.jsonl"), lines.join("\n")).unwrap();
        std::fs::write(there.join("time_noheader.jsonl"), lines[1]).unwrap();
        std::fs::write(unrelated.join("time_export.jsonl"), lines.join("\n")).unwrap();

        let mut picker = pi_chat();
        picker.pi().session_file = Some(here.join("time_current.jsonl").display().to_string());
        let sessions = list_sessions(&picker).unwrap().recv().unwrap().unwrap();
        if parent == "custom" {
            assert!(sessions.is_empty());
            continue;
        }
        let [session] = <[_; 1]>::try_from(sessions).unwrap();
        assert_eq!(session.folder.as_deref(), Some("/my.project/work-tree"));
        assert_eq!(session.id, "other");
        assert_eq!(session_path(&picker, &session.id), None);
        let mut resumed = pi_chat();
        resumed.folder = Some((
            compi_protocol::ContentEnvironment::Host,
            session.folder.unwrap(),
        ));
        resumed.state.session = Some(session.id);
        assert!(
            launch_args(&mut resumed).ends_with(&[Arg::word("--session-id"), Arg::word("other")])
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn session_files_list_by_their_id_with_name_first_prompt_and_last_reply() {
    let folder = std::env::temp_dir().join(format!("compi-pi-store-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let lines = [
        r#"{"type":"session","version":3,"id":"01a22fcd-220c","timestamp":"2026-12-01T04:11:42.476Z","cwd":"C:\\Users\\johns\\AppData\\Local\\Temp\\pi-probe"}"#,
        r#"{"type":"model_change","id":"6df698db","parentId":null,"provider":"openai-codex","modelId":"gpt-6-luna"}"#,
        r#"{"type":"session_info","id":"8a7ae65a","parentId":"6df698db","name":"Probe session"}"#,
        r#"{"type":"message","id":"f20e3fe4","parentId":"8a7ae65a","message":{"role":"user","content":[{"type":"text","text":"fix the picker"}]}}"#,
        r#"{"type":"message","id":"0729bf56","parentId":"f20e3fe4","message":{"role":"assistant","content":[{"type":"toolCall","id":"c","name":"bash","arguments":{}}]}}"#,
        r#"{"type":"message","id":"1729bf56","parentId":"0729bf56","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
    ];
    std::fs::write(
        folder.join("2026-12-01T04-11-42-476Z_01a22fcd-220c.jsonl"),
        lines.join("\n") + "\n",
    )
    .unwrap();
    // A session nothing was said in yet: left out.
    std::fs::write(
        folder.join("2026-12-01T04-12-00-000Z_01a22fcd-9999.jsonl"),
        lines[0].to_owned() + "\n",
    )
    .unwrap();
    let mut inner = pi_chat();
    inner.pi().session_file = Some(folder.join("time_current.jsonl").display().to_string());
    let sessions = list_sessions(&inner).unwrap().recv().unwrap().unwrap();
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.id, "01a22fcd-220c");
    assert_eq!(
        session.folder.as_deref(),
        Some(r"C:\Users\johns\AppData\Local\Temp\pi-probe")
    );
    assert_eq!(session.title.as_deref(), Some("Probe session"));
    assert_eq!(session.first_prompt.as_deref(), Some("fix the picker"));
    assert_eq!(session.last_reply.as_deref(), Some("done"));
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(
        parent_folder(r"C:\Users\me\.pi\agent\sessions\--C--x--\a_b.jsonl"),
        Some(r"C:\Users\me\.pi\agent\sessions\--C--x--")
    );
}
