//! Submit GUI and CLI first messages against the same workspace draft, never the focused pane.
use super::{Chat, ChatHub, Inner, Prompt, lock};
use crate::{git, surface::SurfaceManager};
use compi_protocol::chat::{
    ChatApproval, ChatContent, ChatDelivery, ChatEvent, ChatImage, ChatPicks, ChatStatus,
    ChatWorktree, draft_worktree_base,
};
use compi_protocol::{
    GitAction, GitWriteResult, LayoutNode, MutationId, MutationRequest, PaneContent, PaneId,
    SurfaceId, WorkspaceMutation, WorkspaceSnapshot,
};
use std::sync::Arc;

fn open_chat<'a>(
    workspace: &'a WorkspaceSnapshot,
    id: &str,
) -> Option<(&'a PaneId, &'a ChatContent, Option<&'a SurfaceId>)> {
    fn find<'a>(
        node: &'a LayoutNode,
        id: &str,
    ) -> Option<(&'a PaneId, &'a ChatContent, Option<&'a SurfaceId>)> {
        if let LayoutNode::Split { first, second, .. } = node {
            return find(first, id).or_else(|| find(second, id));
        }
        let chat = node.content()?.chat()?;
        (chat.id == id).then_some((node.leaf_pane()?, chat, node.surface_id()))
    }
    workspace
        .sessions
        .iter()
        .flat_map(|session| &session.tabs)
        .find_map(|tab| find(&tab.layout, id))
}

fn unused(inner: &Inner) -> bool {
    inner.thread.is_none()
        && inner.opening.is_none()
        && inner.queue.is_empty()
        && !inner.state.working()
        && !inner.closed
}

impl Chat {
    /// Hands over a new thread's first prompt: it starts a turn as soon as the agent can
    /// take one (it may still be starting, or confirming the picks), shown as sent
    /// rather than queued. A chat already in use queues it.
    fn hand_off(&self, prompt: Prompt) -> Result<(), String> {
        let mut inner = self.lock();
        if !unused(&inner) {
            return self.send_locked(&mut inner, prompt, ChatDelivery::Queue);
        }
        if let ChatStatus::Failed { .. } = inner.state.status {
            return Err(format!("{} isn't running", self.content.harness.name()));
        }
        if !inner.switching_model()
            && let Some(message) = inner.model_refusal()
        {
            return Err(message.to_owned());
        }
        inner.opening = Some(prompt);
        inner.send_queued();
        Ok(())
    }
}

impl ChatHub {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handoff(
        &self,
        manager: &SurfaceManager,
        id: String,
        text: String,
        files: Vec<String>,
        images: Vec<ChatImage>,
        worktree: bool,
        approval: ChatApproval,
        picks: ChatPicks,
    ) -> Result<(), String> {
        let prompt = Prompt {
            text,
            files,
            images,
        };
        prompt.check()?;
        if !lock(&self.handoffs).insert(id.clone()) {
            return Err(format!("Another message is being submitted to {id}."));
        }
        let result = self
            .handoff_target(manager, &id, worktree, approval, picks)
            .and_then(|chat| chat.hand_off(prompt));
        lock(&self.handoffs).remove(&id);
        result
    }

    fn handoff_target(
        &self,
        manager: &SurfaceManager,
        id: &str,
        worktree: bool,
        approval: ChatApproval,
        picks: ChatPicks,
    ) -> Result<Arc<Chat>, String> {
        let workspace = manager.snapshot().map_err(|error| error.to_string())?;
        let (_, content, surface) =
            open_chat(&workspace, id).ok_or_else(|| format!("No open chat with ID {id}."))?;
        let base = draft_worktree_base(content.draft_location.as_ref(), worktree);
        if content.worktree.is_none()
            && let Some(base) = base
        {
            let running = lock(&self.chats).get(id).cloned();
            let draft = if let Some(chat) = running {
                let inner = chat.lock();
                if let Some(message) = inner.model_refusal() {
                    return Err(message.to_owned());
                }
                unused(&inner)
            } else {
                !self.threads.contains(id)
            };
            if draft {
                match git::repository(&content.environment, &content.folder).map_err(|(_, e)| e)? {
                    Some(top) => {
                        let GitWriteResult::WorktreeCreated { repo, path, branch } = git::write(
                            &content.environment,
                            &top,
                            GitAction::CreateWorktree {
                                base: base.map(str::to_owned),
                            },
                        )
                        .map_err(|(_, e)| e)?
                        else {
                            return Err("Git did not return a worktree.".into());
                        };
                        let next = ChatContent {
                            folder: path,
                            session: None,
                            worktree: Some(ChatWorktree { repo, branch }),
                            draft_location: None,
                            ..content.clone()
                        };
                        return match self.move_draft(manager, content, &next, approval, picks) {
                            Ok(chat) => Ok(chat),
                            Err(error) => {
                                let cleanup = git::write(
                                    &next.environment,
                                    &top,
                                    GitAction::RemoveWorktree {
                                        path: next.folder.clone(),
                                        branch: next.worktree.map(|tree| tree.branch),
                                        force: false,
                                    },
                                );
                                if matches!(cleanup, Ok(GitWriteResult::Done)) {
                                    Err(error)
                                } else {
                                    Err(format!(
                                        "{error} The unused worktree was left at {}.",
                                        next.folder
                                    ))
                                }
                            }
                        };
                    }
                    None if content.draft_location.is_some() => {
                        return Err("The selected worktree needs a Git repository.".into());
                    }
                    None => {} // The default only applies to Git folders.
                }
            }
        }
        Ok(self.get_or_start(
            &mut lock(&self.chats),
            content,
            approval,
            &picks,
            surface.cloned(),
        ))
    }

    /// Git ran without locking the workspace. Recheck the draft and commit its location
    /// before replacing its idle agent. The same pane, ID and watchers receive the new chat.
    fn move_draft(
        &self,
        manager: &SurfaceManager,
        before: &ChatContent,
        next: &ChatContent,
        mut approval: ChatApproval,
        mut picks: ChatPicks,
    ) -> Result<Arc<Chat>, String> {
        let workspace = manager.snapshot().map_err(|error| error.to_string())?;
        let (pane, current, surface) = open_chat(&workspace, &before.id)
            .ok_or("The draft closed while Git was creating the worktree.")?;
        if current.folder != before.folder
            || current.draft_location != before.draft_location
            || current.worktree.is_some()
            || current.harness != before.harness
            || current.environment != before.environment
        {
            return Err("The draft changed while Git was creating the worktree.".into());
        }
        let mut chats = lock(&self.chats);
        let old = chats.get(&before.id).cloned();
        let mut inner = old.as_ref().map(|old| old.lock());
        if let Some(message) = inner.as_ref().and_then(|inner| inner.model_refusal()) {
            return Err(message.to_owned());
        }
        if inner.as_ref().is_some_and(|inner| !unused(inner)) {
            return Err("The draft was already sent.".into());
        }
        manager
            .mutate(MutationRequest {
                server_id: workspace.server_id.clone(),
                expected_generation: workspace.server_generation.clone(),
                expected_revision: workspace.revision,
                mutation_id: MutationId::new(format!(
                    "handoff-{}-{}",
                    before.id, workspace.revision
                )),
                operation: WorkspaceMutation::UpdateContent {
                    pane_id: pane.clone(),
                    content: PaneContent::Chat(next.clone()),
                },
                launch: None,
            })
            .map_err(|error| error.to_string())?;
        let mut watchers = Vec::new();
        let mut required_model = None;
        if let Some(inner) = &mut inner {
            approval = inner.approval;
            required_model = inner.required_model().map(str::to_owned);
            for (category, value) in [
                ("model", &mut picks.model),
                ("thought_level", &mut picks.thought_level),
            ] {
                if let Some(option) = inner
                    .state
                    .option(category)
                    .filter(|option| !option.current.is_empty())
                {
                    *value = Some(option.current.clone());
                }
            }
            watchers = std::mem::take(&mut inner.watchers);
            inner.closed = true;
            inner.stop();
            inner.stop_sign_in(false);
        }
        drop(inner);
        let chat = Chat::start(
            next.clone(),
            self.instance.get().cloned().flatten(),
            approval,
            picks,
            required_model,
            surface.cloned(),
            None,
        );
        if !watchers.is_empty() {
            let mut inner = chat.lock();
            let reset = ChatEvent::Reset {
                state: Box::new(inner.state.clone()),
            };
            watchers.retain(|watcher| watcher.send(reset.clone()).is_ok());
            inner.watchers = watchers;
        }
        chats.insert(next.id.clone(), chat.clone());
        Ok(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Driver;
    use super::*;
    use compi_protocol::ContentEnvironment;
    use compi_protocol::chat::{ChatEntry, ChatHarness};
    use std::sync::Mutex;

    fn prompt(text: &str) -> Prompt {
        Prompt {
            text: text.into(),
            files: Vec::new(),
            images: Vec::new(),
        }
    }

    fn starting_chat() -> Arc<Chat> {
        Arc::new(Chat {
            content: ChatContent {
                id: "handoff-test".into(),
                harness: ChatHarness::Claude,
                environment: ContentEnvironment::Host,
                folder: "/work".into(),
                prefer: None,
                session: None,
                worktree: None,
                draft_location: None,
            },
            instance: None,
            inner: Mutex::new(Inner {
                driver: Driver::Claude(Box::default()),
                ..Inner::default()
            }),
        })
    }

    fn user_texts(inner: &Inner) -> Vec<&str> {
        inner
            .state
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ChatEntry::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_first_prompt_handed_to_a_starting_agent_is_sent_once_ready_never_queued() {
        let chat = starting_chat();
        chat.hand_off(prompt("first")).unwrap();
        // Another prompt while the first waits queues behind it.
        chat.hand_off(prompt("second")).unwrap();
        let mut inner = chat.lock();
        assert!(
            inner.state.entries.is_empty(),
            "nothing is sent while starting"
        );
        let queued: Vec<_> = inner.state.queued.iter().map(|item| &item.text).collect();
        assert_eq!(queued, ["second"], "the first prompt never shows as queued");

        inner.emit(ChatEvent::Status {
            status: ChatStatus::Ready,
        });
        inner.send_queued();
        assert!(inner.state.working());
        assert_eq!(user_texts(&inner), ["first"]);
        assert_eq!(inner.state.queued.len(), 1, "the queue waits for the turn");
    }

    #[test]
    fn a_first_prompt_handed_to_a_ready_agent_starts_its_turn_at_once() {
        let chat = starting_chat();
        chat.lock().emit(ChatEvent::Status {
            status: ChatStatus::Ready,
        });
        chat.hand_off(prompt("first")).unwrap();
        let inner = chat.lock();
        assert!(inner.state.working());
        assert_eq!(user_texts(&inner), ["first"]);
        assert!(inner.state.queued.is_empty());
    }
}
