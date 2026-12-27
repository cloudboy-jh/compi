use super::*;
use compi_protocol::thread_metadata::{
    Action, Decision, Outcome, State, ThreadMetadata, TitleSource,
};

fn one(hub: &ChatHub) -> ThreadMetadata {
    let [row]: [_; 1] = hub.thread_metadata().try_into().unwrap();
    row
}

fn running(hub: &ChatHub, id: &str, text: &str) -> Arc<Chat> {
    let chat = provider_chat(id);
    let mut inner = lock(&chat.inner);
    inner.chat_id = id.into();
    inner.approval = ChatApproval::AlwaysAsk;
    inner.state.session = Some(format!("/Users/PRIVATE/{id}.jsonl"));
    inner.start_prompt(text_prompt(text));
    drop(inner);
    lock(&hub.chats).insert(id.into(), chat.clone());
    chat
}

#[test]
fn omp_progress_survives_ack_close_restart_and_reopen_without_a_watch() {
    let folder = std::env::temp_dir().join(format!(
        "compi-metadata-{}",
        crate::chat::metadata::next_id()
    ));
    let open = || ChatHub {
        threads: Arc::new(ThreadStore::at(folder.clone())),
        ..ChatHub::default()
    };
    let hub = open();
    let chat = running(
        &hub,
        "chat-one",
        "Please fix the login redirect for PRIVATE",
    );
    let first = one(&hub);
    assert_eq!(first.title_source, TitleSource::Generated);
    assert!(first.title.as_deref().unwrap().contains("sign-in"));
    assert_eq!(first.harness_name, "OMP");
    assert_eq!(first.model_name.as_deref(), Some("Gemini"));
    assert_eq!(first.model_id.as_deref(), Some("google/gemini"));
    assert_eq!(first.state, State::Working);
    assert!(!first.follow_up_available);
    {
        let mut inner = lock(&chat.inner);
        inner.update(&json!({"sessionUpdate":"session_info_update", "title":null}));
        inner.update(&json!({"sessionUpdate":"agent_thought_chunk", "content":{"type":"text", "text":"PRIVATE"}}));
        inner.update(
            &json!({"sessionUpdate":"tool_call", "toolCallId":"PRIVATE", "kind":"edit",
            "title":"PRIVATE", "rawInput":{"path":"/PRIVATE"}, "status":"in_progress"}),
        );
    }
    assert_eq!(one(&hub).evidence.action, Some(Action::Editing));
    {
        let mut inner = lock(&chat.inner);
        inner.update(&json!({"sessionUpdate":"tool_call_update", "toolCallId":"PRIVATE", "status":"completed",
            "content":[{"type":"diff", "path":"/PRIVATE/key", "oldText":"a\n", "newText":"b\nc\n"}]}));
        inner.push_prompt(&text_prompt("PRIVATE steer"));
        inner.update(&json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text", "text":"PRIVATE result"}}));
        inner.prompt_ended(Ok(json!({"stopReason":"end_turn"})));
    }
    let before = one(&hub);
    let turn = before.turn.as_ref().unwrap();
    assert_eq!(turn.id, first.turn.unwrap().id);
    assert_eq!(turn.outcome, Some(Outcome::Ended));
    assert!(turn.ended_ms.is_some());
    assert_eq!(before.evidence.action, None);
    let edits = before.evidence.changes.unwrap();
    assert_eq!(
        (edits.files, edits.additions, edits.deletions),
        (1, Some(2), Some(1))
    );
    assert_eq!(before.evidence.tests, None);
    assert_eq!(before.state, State::Idle);
    assert!(!serde_json::to_string(&before).unwrap().contains("PRIVATE"));
    {
        let inner = lock(&chat.inner);
        assert!(matches!(inner.unseen, Some(Unseen::Done)));
        assert_eq!(inner.approval, ChatApproval::AlwaysAsk);
        assert!(inner.watchers.is_empty());
    }
    hub.acknowledge("chat-one");
    assert!(lock(&chat.inner).status_shown().is_none());
    assert_eq!(one(&hub), before);
    hub.shutdown();
    let reopened = open();
    let closed = one(&reopened);
    assert_eq!(closed.state, State::Closed);
    assert_eq!(closed.title, first.title);
    assert_eq!(closed.session_id, first.session_id);
    assert_eq!(closed.turn, before.turn);
    assert_eq!(closed.evidence, before.evidence);
    assert!(lock(&reopened.chats).is_empty());
    let restored = provider_chat("chat-one");
    lock(&restored.inner).seed(reopened.threads.load("chat-one").unwrap());
    lock(&reopened.chats).insert("chat-one".into(), restored.clone());
    assert_eq!(one(&reopened).title, closed.title);
    lock(&restored.inner)
        .update(&json!({"sessionUpdate":"session_info_update", "title":"Sign-in flow"}));
    assert_eq!(one(&reopened).title_source, TitleSource::Harness);
    reopened
        .rename_thread("chat-one", "Customer access".into())
        .unwrap();
    lock(&restored.inner)
        .update(&json!({"sessionUpdate":"session_info_update", "title":"Late title"}));
    reopened.shutdown();
    let renamed = one(&open());
    assert_eq!(renamed.title_source, TitleSource::User);
    assert_eq!(renamed.title.as_deref(), Some("Customer access"));
    assert_eq!(renamed.turn, closed.turn);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn identical_asks_are_single_use_across_turns_and_reopens_not_presentation_changes() {
    let hub = ChatHub::default();
    let chat = running(&hub, "chat-ask", "Review the API");
    let ask = |chat: &Chat| {
        let mut inner = lock(&chat.inner);
        inner.permission(
            json!(7),
            &json!({"toolCall":{"toolCallId":"p", "title":"PRIVATE"},
            "options":[{"optionId":"yes", "name":"PRIVATE"}]}),
        );
        inner.state.permission.as_ref().unwrap().id
    };
    let old = ask(&chat);
    ask(&chat);
    let first = one(&hub);
    assert_eq!(first.decision, Some(Decision::Permission));
    assert!(first.reply_id.is_some());
    assert!(!serde_json::to_string(&first).unwrap().contains("PRIVATE"));
    hub.rename_thread("chat-ask", "Release review".into())
        .unwrap();
    lock(&chat.inner).update(
        &json!({"sessionUpdate":"tool_call_update", "toolCallId":"p", "status":"in_progress"}),
    );
    assert_eq!(first.reply_id, one(&hub).reply_id);
    hub.answer("chat-ask", old, None).unwrap();
    let next = one(&hub);
    assert_ne!(first.reply_id, next.reply_id);
    assert_eq!(first.turn, next.turn);
    assert!(hub.answer("chat-ask", old, Some("yes".into())).is_err());
    assert_eq!(one(&hub).reply_id, next.reply_id);
    let question = |chat: &Chat| {
        let mut inner = lock(&chat.inner);
        inner.question(
            json!(8),
            &json!({"message":"PRIVATE", "requestedSchema":{"type":"object","properties":{}}}),
        );
        inner.state.question.as_ref().unwrap().id
    };
    lock(&chat.inner).cancel_requests();
    let old_question = question(&chat);
    let waiting = one(&hub);
    assert_eq!(waiting.decision, Some(Decision::Question));
    assert_ne!(waiting.reply_id, next.reply_id);
    lock(&chat.inner).prompt_ended(Ok(json!({"stopReason":"cancelled"})));
    assert_eq!(one(&hub).turn.unwrap().outcome, Some(Outcome::Cancelled));
    assert!(one(&hub).reply_id.is_none());
    lock(&chat.inner).start_prompt(text_prompt("Another turn"));
    question(&chat);
    assert_ne!(one(&hub).turn, waiting.turn);
    assert!(hub.answer_question("chat-ask", old_question, None).is_err());
    let replacement = running(&hub, "chat-ask", "Review the API");
    ask(&replacement);
    assert!(hub.answer("chat-ask", old, None).is_err());
    assert_ne!(one(&hub).reply_id, first.reply_id);
}

#[test]
fn simultaneous_threads_do_not_share_turns_decisions_or_errors() {
    let hub = ChatHub::default();
    let left = running(&hub, "chat-a", "Investigate the build");
    let right = running(&hub, "chat-b", "Add search");
    lock(&left.inner).prompt_ended(Err("PRIVATE raw error".into()));
    lock(&right.inner).question(json!(1), &json!({"message":"PRIVATE"}));
    let rows = hub.thread_metadata();
    assert_eq!(rows.len(), 2);
    assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
    let a = rows.iter().find(|row| row.thread_id == "chat-a").unwrap();
    let b = rows.iter().find(|row| row.thread_id == "chat-b").unwrap();
    assert_eq!(a.project, b.project);
    assert_ne!(a.session_id, b.session_id);
    assert_ne!(a.title, b.title);
    assert_ne!(a.turn.as_ref().unwrap().id, b.turn.as_ref().unwrap().id);
    assert_eq!(a.turn.as_ref().unwrap().outcome, Some(Outcome::Failed));
    assert!(a.reply_id.is_none());
    assert_eq!(b.decision, Some(Decision::Question));
    assert_eq!(b.state, State::Waiting);
    assert!(!b.follow_up_available);
}

#[cfg(unix)]
fn ready_chat(hub: &ChatHub, id: &str) -> Arc<Chat> {
    let chat = running(hub, id, "Fix search");
    let mut child = std::process::Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut inner = lock(&chat.inner);
        inner.initialized = true;
        inner.agent = Some(Agent {
            input: child.stdin.take().unwrap(),
            child,
        });
        inner.prompt_ended(Ok(json!({})));
    }
    chat
}

#[cfg(unix)]
fn submitted(chat: &Chat) -> Vec<Value> {
    let agent = lock(&chat.inner).agent.take().unwrap();
    drop(agent.input);
    let output = agent.child.wait_with_output().unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[cfg(unix)]
fn follow_up(hub: &ChatHub, row: &ThreadMetadata, text: &str) -> Result<(), String> {
    hub.send_thread_follow_up(
        &row.thread_id,
        row.session_id.as_deref().unwrap(),
        row.reply_id.as_deref().unwrap(),
        text.into(),
    )
}

#[cfg(unix)]
#[test]
fn follow_up_requires_a_ready_live_session_and_expires_at_the_next_turn() {
    let hub = ChatHub::default();
    let chat = ready_chat(&hub, "chat-live");
    let idle = one(&hub);
    assert!(idle.follow_up_available && idle.reply_id.is_some());
    hub.rename_thread("chat-live", "Search results".into())
        .unwrap();
    assert_eq!(idle.reply_id, one(&hub).reply_id);
    chat.send(text_prompt("Test it"), ChatDelivery::Prompt)
        .unwrap();
    assert!(!one(&hub).follow_up_available);
    assert_eq!(one(&hub).reply_id, None);
    assert!(follow_up(&hub, &idle, "Don't steer").is_err());
    lock(&chat.inner).prompt_ended(Ok(json!({})));
    let fresh = one(&hub);
    assert_ne!(idle.reply_id, fresh.reply_id);
    assert!(follow_up(&hub, &idle, "Too late").is_err());
    assert!(follow_up(&hub, &fresh, "   ").is_err());
    assert!(follow_up(&hub, &fresh, &"a".repeat(MAX_CHAT_PROMPT_BYTES + 1)).is_err());
    let mut wrong = fresh.clone();
    wrong.session_id = lock(&chat.inner).state.session.clone();
    assert!(follow_up(&hub, &wrong, "Raw session").is_err());
    assert_eq!(one(&hub), fresh);
    let _switch = lock(&chat.inner)
        .switch_model("active_model".into(), "openrouter/gemini".into())
        .unwrap();
    assert!(follow_up(&hub, &fresh, "Don't queue").is_err());
    assert!(lock(&chat.inner).queue.is_empty());
    lock(&chat.inner).reject_model("PRIVATE".into());
    assert!(!one(&hub).follow_up_available);
    assert!(follow_up(&hub, &fresh, "Unavailable").is_err());
    let requests = submitted(&chat);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["method"], "session/prompt");
    assert_eq!(requests[0]["params"]["prompt"][0]["text"], "Test it");
    assert_eq!(requests[1]["method"], "session/set_config_option");
}

#[cfg(unix)]
#[test]
fn simultaneous_follow_ups_deliver_exactly_one_prompt_even_after_a_rename() {
    let hub = ChatHub::default();
    let chat = ready_chat(&hub, "chat-secret");
    let idle = one(&hub);
    assert_ne!(idle.thread_id, chat.content.id);
    hub.rename_thread(&chat.content.id, "New name".into())
        .unwrap();
    let barrier = std::sync::Barrier::new(2);
    let send = || {
        barrier.wait();
        follow_up(&hub, &idle, "Check the tests")
    };
    thread::scope(|scope| {
        let first = scope.spawn(send);
        let second = send();
        assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
    });
    assert_eq!(one(&hub).state, State::Working);
    assert!(lock(&chat.inner).queue.is_empty());
    lock(&chat.inner).prompt_ended(Ok(json!({})));
    assert!(follow_up(&hub, &idle, "Duplicate").is_err());
    let requests = submitted(&chat);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["method"], "session/prompt");
    assert_eq!(
        requests[0]["params"]["sessionId"],
        "/Users/PRIVATE/chat-secret.jsonl"
    );
    assert_eq!(
        requests[0]["params"]["prompt"],
        json!([{"type":"text","text":"Check the tests"}])
    );
}

#[cfg(unix)]
#[test]
fn follow_up_cannot_answer_a_decision_or_resume_a_thread() {
    let hub = ChatHub::default();
    let chat = ready_chat(&hub, "chat-guard");
    let idle = one(&hub);
    lock(&chat.inner).question(json!(9), &json!({"message":"Which?"}));
    let waiting = one(&hub);
    assert_eq!(waiting.decision, Some(Decision::Question));
    assert!(follow_up(&hub, &idle, "Stale").is_err());
    assert!(follow_up(&hub, &waiting, "Not an answer").is_err());
    assert_eq!(one(&hub), waiting);
    lock(&chat.inner).cancel_requests();
    let next = one(&hub);
    assert!(follow_up(&hub, &idle, "Old").is_err());
    lock(&chat.inner).emit(ChatEvent::Session {
        session: Some("replacement".into()),
    });
    assert!(follow_up(&hub, &next, "Switched").is_err());
    let switched = one(&hub);
    assert!(lock(&chat.inner).queue.is_empty());
    let requests = submitted(&chat);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["id"], 9,
        "only the explicit cancellation reached ACP"
    );
    assert!(follow_up(&hub, &switched, "Stopped").is_err());
    hub.shutdown();
    assert!(follow_up(&hub, &switched, "Closed").is_err());
    assert!(lock(&hub.chats).is_empty());
}
