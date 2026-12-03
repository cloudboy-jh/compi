//! Review: what each project's Git history gained since you last looked, and which agent
//! made each commit. The daemon reads the history and keeps the point each project was
//! last reviewed up to; windows draw the list and open the existing diff views from it.
use crate::Project;
use crate::chat::ChatHarness;
use serde::{Deserialize, Serialize};

/// Projects one `ReadReview` may ask for.
pub const MAX_REVIEW_PROJECTS: usize = 256;
/// Commits one project's review lists, newest first; older ones are cut (`truncated`).
pub const MAX_REVIEW_COMMITS: usize = 200;
/// How far back a project never marked reviewed looks, in days.
pub const FIRST_REVIEW_DAYS: u64 = 7;
/// File types one commit names, most changed lines first.
pub const MAX_REVIEW_KINDS: usize = 8;

/// A content pane showing Review: every project, or `project` alone.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
}

impl ReviewContent {
    pub fn validate(&self) -> Result<(), String> {
        match &self.project {
            Some(project) if project.root.is_empty() => {
                Err("a review's project needs a folder".to_owned())
            }
            _ => Ok(()),
        }
    }
}

/// One project's review, in the order `ReadReview` asked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectReview {
    pub project: Project,
    pub state: ReviewState,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReviewState {
    /// The project's folder is not in a Git work tree, or is gone.
    NotRepository,
    /// Git failed; `message` is its own text.
    Failed {
        message: String,
    },
    Read(Box<ReviewHistory>),
}

/// A project's history since it was last reviewed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewHistory {
    /// The work tree's top level.
    pub repo: String,
    /// `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The full id of HEAD; `None` before the first commit. Marking reviewed marks this.
    pub head: Option<String>,
    /// The branch's upstream, such as `origin/main`.
    pub upstream: Option<String>,
    /// Commits on HEAD its upstream does not have.
    pub ahead: u32,
    /// The last time this project was marked reviewed; `None`: never, and the list goes
    /// back `FIRST_REVIEW_DAYS`.
    pub reviewed: Option<ReviewMark>,
    /// Commits since review, newest first.
    pub commits: Vec<ReviewCommit>,
    /// More commits than `MAX_REVIEW_COMMITS` came after the review point.
    pub truncated: bool,
    /// Work not committed yet; zero files when there is none.
    pub uncommitted: ReviewTotals,
}

/// The point a project was reviewed up to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewMark {
    /// The full id of HEAD when it was marked.
    pub commit: String,
    pub marked_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewTotals {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

/// One commit since review.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewCommit {
    pub id: String,
    pub short: String,
    /// When it was committed, in Unix seconds.
    pub time: i64,
    pub summary: String,
    /// It has more than one parent; its lines are not counted.
    pub merge: bool,
    /// Tags pointing at it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The upstream has it.
    pub pushed: bool,
    pub added: u32,
    pub removed: u32,
    /// Changed lines per file type, most first, at most `MAX_REVIEW_KINDS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<ReviewKind>,
    /// Who made it, when that is known for certain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<ReviewCredit>,
}

/// A file type a commit changed: a lowercase extension (`rs`), or the file name of a file
/// without one (`Dockerfile`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewKind {
    pub kind: String,
    pub lines: u32,
}

/// The agent a commit is credited to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewCredit {
    pub harness: ChatHarness,
    /// The native chat whose tool call made the commit; `None` when only the commit's
    /// `Co-Authored-By` trailer names the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
}
