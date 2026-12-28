//! A configured launch has no public draft. A window watching a draft could
//! otherwise start it on different defaults or submit before validation.
use super::{Chat, ChatHub, Driver, Inner, Prompt, handoff, lock};
use crate::surface::SurfaceManager;
use compi_protocol::chat::{
    ChatContent, ChatLaunch, ChatPicks, ChatStatus, ThreadStatus, draft_worktree_base,
    validate_thread_title,
};
use compi_protocol::{MutationId, MutationRequest, SessionId, WorkspaceMutation};
use std::sync::mpsc;
use std::time::{Duration, Instant};

impl ChatHub {
    pub(crate) fn launch_chat(
        &self,
        manager: &SurfaceManager,
        launch: ChatLaunch,
    ) -> Result<ThreadStatus, String> {
        let ChatLaunch {
            session_id,
            chat,
            text,
            title,
            parent,
            worktree,
            approval,
            picks,
            required,
        } = launch;
        chat.validate()?;
        if chat.session.is_some() || chat.worktree.is_some() {
            return Err(
                "A new thread cannot resume a session or claim an existing worktree.".into(),
            );
        }
        let title = title.as_deref().map(validate_thread_title).transpose()?;
        let prompt = Prompt {
            text,
            files: Vec::new(),
            images: Vec::new(),
        };
        prompt.check()?;
        self.check_parent(&chat.id, parent.as_deref())?;
        let start = |content: &ChatContent| {
            // Only hold the hub lock to register the process for shutdown and
            // later to publish it. Other threads can be starting in parallel.
            let running = {
                let chats = self.accepting_chats()?;
                let mut launching = lock(&self.launching);
                if chats.contains_key(&chat.id)
                    || launching.contains_key(&chat.id)
                    || self.threads.contains(&chat.id)
                {
                    return Err(format!("Thread {} already exists.", chat.id));
                }
                let running = Chat::start(
                    content.clone(),
                    self.instance.get().cloned().flatten(),
                    approval,
                    ChatPicks {
                        model: required.model.clone().or(picks.model),
                        thought_level: required.thought_level.clone().or(picks.thought_level),
                    },
                    None,
                    None,
                    None,
                );
                launching.insert(chat.id.clone(), running.clone());
                running
            };
            let result = running.wait_for_start().and_then(|()| {
                let mut chats = self.accepting_chats()?;
                self.check_parent(&chat.id, parent.as_deref())?;
                if chats.contains_key(&chat.id) || self.threads.contains(&chat.id) {
                    return Err(format!("Thread {} already exists.", chat.id));
                }
                let mut inner = running.lock();
                if let ChatStatus::Failed { message } = &inner.state.status {
                    return Err(message.clone());
                }
                running.ready(&inner)?;
                inner.begin_launch(&required, title, parent, prompt, || {
                    open_thread(manager, session_id, content)
                })?;
                chats.insert(chat.id.clone(), running.clone());
                Ok(inner.thread_status(content))
            });
            lock(&self.launching).remove(&chat.id);
            if result.is_err() {
                running.close();
            }
            result
        };
        match draft_worktree_base(chat.draft_location.as_ref(), worktree) {
            Some(base) => handoff::with_checkout(&chat, base, start),
            None => start(&chat),
        }
    }

    fn check_parent(&self, id: &str, parent: Option<&str>) -> Result<(), String> {
        if let Some(parent) = parent
            && (parent == id || !self.threads.contains(parent))
        {
            return Err(format!("No parent thread with ID {parent}."));
        }
        Ok(())
    }
}

/// OpenThread appends a tab; unlike a terminal-to-chat conversion this never
/// changes the selected pane or sends a focus request to a window.
fn open_thread(
    manager: &SurfaceManager,
    session_id: SessionId,
    content: &ChatContent,
) -> Result<u64, String> {
    let workspace = manager.snapshot().map_err(|error| error.to_string())?;
    if handoff::open_chat(&workspace, &content.id).is_some() {
        return Err(format!("Thread {} is already open.", content.id));
    }
    manager
        .mutate(MutationRequest {
            server_id: workspace.server_id,
            expected_generation: workspace.server_generation,
            expected_revision: workspace.revision,
            mutation_id: MutationId::new(format!("launch-{}-{}", content.id, workspace.revision)),
            operation: WorkspaceMutation::OpenThread {
                session_id,
                chat: content.clone(),
            },
            launch: None,
        })
        .map(|receipt| receipt.revision)
        .map_err(|error| error.to_string())
}

impl Chat {
    fn wait_for_start(&self) -> Result<(), String> {
        let (sender, receiver) = mpsc::channel();
        let mut inner = lock(&self.inner);
        inner.watchers.push(sender);
        let deadline = Instant::now() + Duration::from_secs(60);
        while inner.state.status == ChatStatus::Starting && !inner.closed {
            drop(inner);
            receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => format!(
                        "{} did not confirm session settings within 60 seconds.",
                        self.content.harness.name()
                    ),
                    mpsc::RecvTimeoutError::Disconnected => {
                        "The chat closed during launch.".to_owned()
                    }
                })?;
            inner = lock(&self.inner);
        }
        if inner.closed {
            return Err("The chat closed during launch.".into());
        }
        Ok(())
    }
}

impl Inner {
    /// Check the final pair, not the model list from before a switch. Drivers
    /// apply model first and may otherwise ignore an unsupported saved pick.
    fn begin_launch(
        &mut self,
        required: &ChatPicks,
        title: Option<&str>,
        parent: Option<String>,
        prompt: Prompt,
        open: impl FnOnce() -> Result<u64, String>,
    ) -> Result<(), String> {
        if let Some(message) = self.model_refusal() {
            return Err(message.to_owned());
        }
        for (category, flag, value) in [
            ("model", "--model", required.model.as_deref()),
            (
                "thought_level",
                "--thinking",
                required.thought_level.as_deref(),
            ),
        ] {
            let Some(value) = value else { continue };
            let confirmed = match (&self.driver, category) {
                (Driver::Pi(pi), "thought_level") => pi.confirmed_level(value),
                (Driver::Codex(codex), "thought_level") => codex.confirmed_effort(value),
                _ => self.state.option(category).is_some_and(|option| {
                    option.current == value
                        && option.choices.iter().any(|choice| choice.value == value)
                }),
            };
            if value.trim().is_empty() || !confirmed {
                let model = self
                    .state
                    .option("model")
                    .map_or("unknown", |option| &option.current);
                return Err(format!(
                    "{} did not confirm {flag} {value:?} (active model: {model}). No prompt was sent.",
                    self.state.harness.name()
                ));
            }
        }
        self.opened_revision = open()?;
        self.parent = parent;
        if let Some(title) = title {
            self.set_title(title);
        }
        self.start_prompt(prompt);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEvent, ThreadRecord, ThreadStore, acp::Pending, metadata};
    use compi_protocol::ContentEnvironment;
    use compi_protocol::chat::{ChatEntry, ChatHarness, DraftLocation};
    use serde_json::json;
    use std::sync::Arc;

    fn content() -> ChatContent {
        ChatContent {
            id: "worker".into(),
            harness: ChatHarness::Omp,
            environment: ContentEnvironment::Host,
            folder: "/work".into(),
            prefer: None,
            session: None,
            worktree: None,
            draft_location: None,
        }
    }

    fn first() -> Prompt {
        Prompt {
            text: "Review the code".into(),
            files: vec![],
            images: vec![],
        }
    }

    fn configured() -> Inner {
        let mut inner = Inner::default();
        inner.session_opened(&json!({
            "sessionId":"session",
            "configOptions":[
                {"type":"select", "id":"m", "category":"model", "currentValue":"p/model",
                    "options":[{"value":"p/model","name":"Shared"},{"value":"other/model","name":"Shared"}]},
                {"type":"select", "id":"t", "category":"thought_level", "currentValue":"low",
                    "options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}
            ]
        }));
        inner.emit(ChatEvent::Status {
            status: ChatStatus::Ready,
        });
        inner
    }

    #[test]
    fn rejected_or_clamped_settings_never_open_a_tab_or_submit_a_prompt() {
        for (model, thinking, flag) in [
            ("other/model", "low", "--model"),
            ("Shared", "low", "--model"),
            ("missing", "low", "--model"),
            ("p/model", "high", "--thinking"),
            ("p/model", "max", "--thinking"),
        ] {
            let mut inner = configured();
            let picks = ChatPicks {
                model: Some(model.into()),
                thought_level: Some(thinking.into()),
            };
            let error = inner
                .begin_launch(&picks, None, None, first(), || panic!("opened a tab"))
                .unwrap_err();
            assert!(error.contains(flag), "{error}");
            assert!(inner.state.entries.is_empty());
            assert!(inner.acp_state().pending.is_empty());
        }
    }

    #[test]
    fn only_a_committed_tab_gets_the_prompt_with_its_name_and_parent() {
        let mut inner = configured();
        let picks = ChatPicks {
            model: Some("p/model".into()),
            thought_level: Some("low".into()),
        };
        let launch = |inner: &mut Inner, result| {
            inner.begin_launch(&picks, Some("Parser"), Some("lead".into()), first(), || {
                result
            })
        };
        assert!(launch(&mut inner, Err("workspace closed".into())).is_err());
        assert!(inner.state.entries.is_empty());
        assert!(inner.acp_state().pending.is_empty());
        launch(&mut inner, Ok(7)).unwrap();
        assert!(inner.state.working());
        assert!(
            matches!(inner.state.entries.as_slice(), [ChatEntry::User { text, .. }] if text == "Review the code")
        );
        assert!(
            inner
                .acp_state()
                .pending
                .values()
                .any(|p| matches!(p, Pending::Prompt))
        );
        inner.emit(ChatEvent::Title {
            title: Some("Agent suggestion".into()),
        });
        let status = inner.thread_status(&content());
        assert_eq!(status.title.as_deref(), Some("Parser"));
        assert_eq!(status.parent.as_deref(), Some("lead"));
        assert_eq!(status.model, picks.model);
        assert_eq!(status.thinking, picks.thought_level);
    }

    #[test]
    fn rename_closed_parent_without_resuming_and_reject_self_or_unknown_parent() {
        let folder = std::env::temp_dir().join(format!("compi-parent-{}", metadata::next_id()));
        let hub = ChatHub {
            threads: Arc::new(ThreadStore::at(folder.clone())),
            ..ChatHub::default()
        };
        hub.threads.save(ThreadRecord::new(
            content(),
            None,
            1,
            2,
            vec![first().entry(1)],
        ));
        assert!(hub.check_parent("worker", Some("worker")).is_err());
        assert!(hub.check_parent("child", Some("absent")).is_err());
        hub.check_parent("child", Some("worker")).unwrap();
        hub.rename_thread("worker", "  Orchestrator  ".into())
            .unwrap();
        assert!(hub.rename_thread("worker", " ".into()).is_err());
        assert!(hub.rename_thread("worker", "é".repeat(201)).is_err());
        hub.shutdown();
        let saved = ThreadStore::at(folder.clone()).load("worker").unwrap();
        assert!(saved.named);
        assert_eq!(saved.title.as_deref(), Some("Orchestrator"));
        assert_eq!(saved.entries, [first().entry(1)]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn explicit_worktree_outside_git_never_launches_in_place() {
        let folder = std::env::temp_dir().join(format!("compi-nongit-{}", metadata::next_id()));
        std::fs::create_dir(&folder).unwrap();
        let mut chat = content();
        chat.folder = folder.to_string_lossy().into_owned();
        chat.draft_location = Some(DraftLocation::Worktree { base: None });
        let error =
            handoff::with_checkout::<()>(&chat, None, |_| panic!("launched in place")).unwrap_err();
        assert!(error.contains("Git repository"), "{error}");
        chat.draft_location = None;
        let used = handoff::with_checkout(&chat, None, |c| Ok(c.folder.clone())).unwrap();
        assert_eq!(used, chat.folder);
        std::fs::remove_dir(folder).unwrap();
    }
}
