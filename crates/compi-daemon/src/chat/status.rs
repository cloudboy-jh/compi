//! A single-thread snapshot for orchestration. Unlike the UI's unread indicator,
//! the last turn's result survives acknowledgement and closing the pane.
use super::metadata::{TurnRecord, decision};
use super::{ChatHub, Inner, ThreadRecord, lock};
use compi_protocol::chat::{
    ChatContent, ChatEntry, ChatStatus, ChatToolStatus, ThreadProgress, ThreadStatus,
};
use compi_protocol::thread_metadata::{Decision, Outcome};

impl ChatHub {
    pub fn thread_status(&self, id: &str) -> Result<ThreadStatus, String> {
        let running = lock(&self.chats).get(id).cloned();
        if let Some(chat) = running {
            // Chat::lock publishes alerts and may save on drop. This is a read.
            let inner = lock(&chat.inner);
            if !inner.closed {
                return Ok(inner.thread_status(&chat.content));
            }
        }
        self.threads
            .status(id)
            .ok_or_else(|| format!("there is no thread {id}"))
    }
}

impl Inner {
    pub(super) fn thread_status(&self, content: &ChatContent) -> ThreadStatus {
        let turn = self.progress.turn.as_ref();
        let mut progress = progress(turn, &self.state.entries);
        progress.queued = self.state.queued.len();
        progress.waiting_for = decision(self).map(|(kind, _)| {
            match kind {
                Decision::Permission => "permission",
                Decision::Question => "question",
                Decision::SignIn => "sign_in",
            }
            .to_owned()
        });
        let status = match self.state.status {
            ChatStatus::Failed { .. } => "failed",
            _ if progress.waiting_for.is_some() => "waiting",
            ChatStatus::Starting => "starting",
            ChatStatus::Working { .. } => "working",
            ChatStatus::Ready if self.opening.is_some() => "starting",
            ChatStatus::Ready => result(turn),
        };
        ThreadStatus {
            chat: content.id.clone(),
            agent: content.harness,
            title: self.thread_name().0,
            parent: self.parent.clone(),
            folder: content.folder.clone(),
            worktree: self.state.worktree.as_ref().map(|_| content.folder.clone()),
            model: self.model.as_ref().map(|model| model.value.clone()),
            thinking: self.thread_thinking(),
            status: status.to_owned(),
            usage: self.state.usage.clone(),
            progress,
        }
    }
}

impl ThreadRecord {
    pub(super) fn thread_status(&self) -> ThreadStatus {
        let turn = self.last_turn();
        ThreadStatus {
            chat: self.chat.id.clone(),
            agent: self.chat.harness,
            title: self.name().0,
            parent: self.parent.clone(),
            folder: self.chat.folder.clone(),
            worktree: self
                .chat
                .worktree
                .as_ref()
                .map(|_| self.chat.folder.clone()),
            model: self.model.as_ref().map(|model| model.value.clone()),
            thinking: self.thinking.clone(),
            status: result(turn.as_ref()).to_owned(),
            usage: self.usage.clone(),
            progress: progress(turn.as_ref(), &self.entries),
        }
    }
}

fn result(turn: Option<&TurnRecord>) -> &'static str {
    let Some(record) = turn else {
        return "idle";
    };
    match record.turn.outcome {
        Some(Outcome::Ended) => "completed",
        Some(Outcome::Failed) => "failed",
        Some(Outcome::Cancelled) => "cancelled",
        Some(Outcome::Interrupted) => "interrupted",
        // A legacy transcript may only have the end time.
        None if record.turn.ended_ms.is_some() => "completed",
        None => "idle",
    }
}

fn progress(turn: Option<&TurnRecord>, entries: &[ChatEntry]) -> ThreadProgress {
    let mut progress = ThreadProgress::default();
    if let Some(turn) = turn {
        progress.turns = turn.turns;
        progress.completed_turns = turn.completed_turns;
        for entry in turn.entries(entries) {
            if let ChatEntry::Tool(tool) = entry {
                progress.tools += 1;
                progress.completed_tools += usize::from(tool.status == ChatToolStatus::Completed);
            }
        }
    }
    progress
}
