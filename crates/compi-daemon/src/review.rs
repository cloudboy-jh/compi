//! Review: each project's commits since it was last reviewed (`git::read_history`), and
//! the agent that made each. A commit made while the calls of one chat of the project ran
//! `git commit` is that chat's; otherwise its `Co-authored-by` trailers name the agent when
//! they name exactly one, and nothing else does. The point each project was reviewed up
//! to is kept per daemon instance in `<data dir>/review[-<instance>].json`, replaced whole
//! on each mark (written beside it first, then renamed over it).
use crate::chat::ChatCommits;
use crate::content_files::Failure;
use crate::git::{self, History};
use compi_protocol::chat::ChatHarness;
use compi_protocol::review::{
    MAX_REVIEW_PROJECTS, ProjectReview, ReviewCommit, ReviewCredit, ReviewMark, ReviewState,
};
use compi_protocol::{ErrorCode, Project, is_commit_id};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

/// Projects read at once.
const PARALLEL_READS: usize = 8;

/// Each of `projects`' commits since it was last reviewed, in the same order.
pub(crate) fn read(projects: &[Project]) -> Result<Vec<ProjectReview>, Failure> {
    if projects.len() > MAX_REVIEW_PROJECTS {
        return Err((
            ErrorCode::InvalidRequest,
            format!("at most {MAX_REVIEW_PROJECTS} projects can be reviewed at once"),
        ));
    }
    let mut reviews = Vec::with_capacity(projects.len());
    for chunk in projects.chunks(PARALLEL_READS) {
        thread::scope(|scope| {
            let readers: Vec<_> = chunk
                .iter()
                .map(|project| scope.spawn(|| read_project(project)))
                .collect();
            reviews.extend(readers.into_iter().zip(chunk).map(|(reader, project)| {
                reader.join().unwrap_or_else(|_| ProjectReview {
                    project: project.clone(),
                    state: ReviewState::Failed {
                        message: "review reader failed".into(),
                    },
                })
            }));
        });
    }
    Ok(reviews)
}

/// Marks `project` reviewed up to `commit`, the full id of the HEAD its review showed, and
/// reads it from there.
pub(crate) fn mark_reviewed(project: &Project, commit: String) -> Result<ProjectReview, Failure> {
    if !is_commit_id(&commit) {
        return Err((
            ErrorCode::InvalidRequest,
            format!("{commit:?} is not a full commit id"),
        ));
    }
    let marked_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    store().set(project, ReviewMark { commit, marked_ms })?;
    Ok(read_project(project))
}

fn read_project(project: &Project) -> ProjectReview {
    let reviewed = store().mark(project);
    let state = match git::read_history(&project.environment, &project.root, reviewed.as_ref()) {
        Ok(None) => ReviewState::NotRepository,
        Ok(Some(History {
            mut history,
            co_authors,
        })) => {
            let times = history.commits.iter().map(|commit| time_ms(commit.time));
            if let (Some(from_ms), Some(to_ms)) = (times.clone().min(), times.max()) {
                let chats = crate::chat::hub().commits(project, from_ms, to_ms);
                credit(&mut history.commits, &co_authors, &chats);
            }
            ReviewState::Read(Box::new(history))
        }
        Err((_, message)) => ReviewState::Failed { message },
    };
    ProjectReview {
        project: project.clone(),
        state,
    }
}

/// A commit time, in Unix seconds, in milliseconds.
fn time_ms(time: i64) -> u64 {
    u64::try_from(time).unwrap_or(0).saturating_mul(1000)
}

/// Credits each of `commits`, whose `Co-authored-by` values `co_authors` holds in the same
/// order: to the one chat of `chats` whose calls ran `git commit` when it was made, else to
/// the one agent its values name.
fn credit(commits: &mut [ReviewCommit], co_authors: &[Vec<String>], chats: &[ChatCommits]) {
    for (commit, co_authors) in commits.iter_mut().zip(co_authors) {
        let made_ms = time_ms(commit.time);
        let mut making = chats
            .iter()
            .filter(|chat| chat.spans.iter().any(|span| span.contains(made_ms)));
        commit.by = match (making.next(), making.next()) {
            (Some(chat), None) => Some(ReviewCredit {
                harness: chat.harness,
                chat: Some(chat.chat.clone()),
            }),
            _ => trailer_harness(co_authors).map(|harness| ReviewCredit {
                harness,
                chat: None,
            }),
        };
    }
}

/// The agent `co_authors` name, when they name exactly one.
fn trailer_harness(co_authors: &[String]) -> Option<ChatHarness> {
    let mut named = co_authors.iter().flat_map(|value| {
        let value = value.to_lowercase();
        ChatHarness::ALL
            .into_iter()
            .filter(move |harness| names(&value, *harness))
    });
    let first = named.next()?;
    named.all(|other| other == first).then_some(first)
}

/// Whether the lowercase `Co-authored-by` value `value` names `harness`.
fn names(value: &str, harness: ChatHarness) -> bool {
    let words: Vec<&str> = value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let oh_my_pi = |end: usize| end >= 2 && words[end - 2..end] == ["oh", "my"];
    match harness {
        ChatHarness::Claude => value.contains("claude") || value.contains("anthropic"),
        ChatHarness::Codex => ["codex", "openai", "chatgpt"]
            .iter()
            .any(|name| value.contains(name)),
        ChatHarness::OpenCode => value.contains("opencode"),
        ChatHarness::Omp => words
            .iter()
            .enumerate()
            .any(|(index, word)| *word == "omp" || (*word == "pi" && oh_my_pi(index))),
        ChatHarness::Pi => words
            .iter()
            .enumerate()
            .any(|(index, word)| *word == "pi" && !oh_my_pi(index)),
    }
}

/// The point each project was reviewed up to.
#[derive(Default)]
pub(crate) struct ReviewStore {
    /// The file marks are kept in; until it is set, they are kept in memory alone.
    path: OnceLock<PathBuf>,
    marks: Mutex<HashMap<Project, ReviewMark>>,
}

/// One project's mark as the file holds it.
#[derive(Serialize, Deserialize)]
struct StoredMark<'a> {
    project: Cow<'a, Project>,
    commit: Cow<'a, str>,
    marked_ms: u64,
}

/// The daemon's review marks.
pub(crate) fn store() -> &'static ReviewStore {
    static STORE: LazyLock<ReviewStore> = LazyLock::new(ReviewStore::default);
    &STORE
}

impl ReviewStore {
    /// Keeps marks in the data folder from now on, apart for each `instance`, starting
    /// from the ones kept there.
    pub fn open(&self, instance: Option<&str>) {
        match compi_protocol::paths::data_dir() {
            Ok(directory) => {
                let suffix = instance
                    .map(|instance| format!("-{instance}"))
                    .unwrap_or_default();
                self.load(directory.join(format!("review{suffix}.json")));
            }
            Err(error) => eprintln!("compi-daemon: review marks will not be kept: {error}"),
        }
    }

    /// Keeps marks in `path` from now on, starting from the ones it holds.
    fn load(&self, path: PathBuf) {
        let stored = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<Vec<StoredMark<'_>>>(&bytes).unwrap_or_else(|error| {
                    eprintln!(
                        "compi-daemon: couldn't read review marks {}: {error}",
                        path.display()
                    );
                    Vec::new()
                })
            }
            Err(_) => Vec::new(),
        };
        *self.marks() = stored
            .into_iter()
            .map(|stored| {
                (
                    stored.project.into_owned(),
                    ReviewMark {
                        commit: stored.commit.into_owned(),
                        marked_ms: stored.marked_ms,
                    },
                )
            })
            .collect();
        let _ = self.path.set(path);
    }

    fn marks(&self) -> MutexGuard<'_, HashMap<Project, ReviewMark>> {
        self.marks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The point `project` was last reviewed up to.
    fn mark(&self, project: &Project) -> Option<ReviewMark> {
        self.marks().get(project).cloned()
    }

    /// Marks `project` reviewed up to `mark`, once the file holds it.
    fn set(&self, project: &Project, mark: ReviewMark) -> Result<(), Failure> {
        let mut marks = self.marks();
        if let Some(path) = self.path.get() {
            let stored: Vec<StoredMark<'_>> = marks
                .iter()
                .filter(|(kept, _)| *kept != project)
                .chain([(project, &mark)])
                .map(|(project, mark)| StoredMark {
                    project: Cow::Borrowed(project),
                    commit: Cow::Borrowed(&mark.commit),
                    marked_ms: mark.marked_ms,
                })
                .collect();
            write(path, &stored).map_err(|error| {
                (
                    ErrorCode::Internal,
                    format!("could not save the review mark: {error}"),
                )
            })?;
        }
        marks.insert(project.clone(), mark);
        Ok(())
    }
}

/// Writes `marks` beside `path`, then puts them in its place.
fn write(path: &Path, marks: &[StoredMark<'_>]) -> crate::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let bytes = serde_json::to_vec(marks)?;
    let temporary = path.with_extension("json.tmp");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    crate::workspace_store::replace_file(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::CommitSpan;
    use compi_protocol::ContentEnvironment;
    use std::sync::Arc;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn trailers_credit_the_one_agent_they_name() {
        let named: [(&[&str], ChatHarness); 11] = [
            (&["Claude <noreply@anthropic.com>"], ChatHarness::Claude),
            (
                &["Claude Opus 4.5 <noreply@example.com>"],
                ChatHarness::Claude,
            ),
            (&["Codex <codex@openai.com>"], ChatHarness::Codex),
            (&["ChatGPT <bot@example.com>"], ChatHarness::Codex),
            (&["OpenCode <noreply@opencode.ai>"], ChatHarness::OpenCode),
            (&["Oh My Pi <omp@example.com>"], ChatHarness::Omp),
            (&["omp-agent <bot@example.com>"], ChatHarness::Omp),
            (&["Pi <pi@example.com>"], ChatHarness::Pi),
            (&["pi-agent <bot@example.com>"], ChatHarness::Pi),
            (
                &["Jane <jane@example.com>", "Claude <noreply@anthropic.com>"],
                ChatHarness::Claude,
            ),
            (
                &["Claude <a@anthropic.com>", "Claude Code <b@anthropic.com>"],
                ChatHarness::Claude,
            ),
        ];
        for (values, harness) in named {
            assert_eq!(
                trailer_harness(&strings(values)),
                Some(harness),
                "{values:?}"
            );
        }
        let unnamed: [&[&str]; 5] = [
            &[],
            &["Jane <jane@example.com>"],
            &["Claude <noreply@anthropic.com>", "Codex <codex@openai.com>"],
            &["Pipeline <ci@example.com>", "Epic <epic@example.com>"],
            &["Claude and Codex <bots@example.com>"],
        ];
        for values in unnamed {
            assert_eq!(trailer_harness(&strings(values)), None, "{values:?}");
        }
    }

    fn chat(id: &str, harness: ChatHarness, spans: &[(u64, u64)]) -> ChatCommits {
        ChatCommits {
            chat: id.into(),
            harness,
            spans: spans
                .iter()
                .map(|&(from_ms, to_ms)| CommitSpan { from_ms, to_ms })
                .collect::<Arc<[_]>>(),
        }
    }

    #[test]
    fn a_commit_goes_to_the_one_chat_committing_then_else_to_its_trailer() {
        let mut commits: Vec<ReviewCommit> = [10, 20, 30, 40]
            .into_iter()
            .map(|time| ReviewCommit {
                time,
                ..ReviewCommit::default()
            })
            .collect();
        let co_authors = [
            strings(&["Claude <noreply@anthropic.com>"]),
            strings(&["Claude <noreply@anthropic.com>"]),
            Vec::new(),
            Vec::new(),
        ];
        let chats = [
            chat(
                "chat-codex",
                ChatHarness::Codex,
                &[(9_000, 11_000), (19_000, 21_000)],
            ),
            chat("chat-pi", ChatHarness::Pi, &[(15_000, 25_000)]),
        ];
        credit(&mut commits, &co_authors, &chats);
        let credits: Vec<_> = commits.into_iter().map(|commit| commit.by).collect();
        assert_eq!(
            credits,
            [
                // One chat committing beats the trailer.
                Some(ReviewCredit {
                    harness: ChatHarness::Codex,
                    chat: Some("chat-codex".into()),
                }),
                // Two chats committing leave it to the trailer.
                Some(ReviewCredit {
                    harness: ChatHarness::Claude,
                    chat: None,
                }),
                None,
                None,
            ]
        );
    }

    #[test]
    fn marks_survive_reopen_per_project() {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "compi-review-{}-{}.json",
            std::process::id(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let host = Project {
            environment: ContentEnvironment::Host,
            root: "/home/me/project".into(),
        };
        let wsl = Project {
            environment: ContentEnvironment::Wsl {
                distribution: "Ubuntu".into(),
            },
            ..host.clone()
        };
        let mark = |digit: &str, marked_ms| ReviewMark {
            commit: digit.repeat(40),
            marked_ms,
        };
        let store = ReviewStore::default();
        store.load(path.clone());
        assert_eq!(store.mark(&host), None);
        store.set(&host, mark("a", 1)).unwrap();
        store.set(&wsl, mark("b", 2)).unwrap();
        store.set(&host, mark("c", 3)).unwrap();

        let reopened = ReviewStore::default();
        reopened.load(path.clone());
        assert_eq!(reopened.mark(&host), Some(mark("c", 3)));
        assert_eq!(reopened.mark(&wsl), Some(mark("b", 2)));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn marking_takes_full_commit_ids_alone() {
        let project = Project {
            environment: ContentEnvironment::Host,
            root: "/nowhere".into(),
        };
        for commit in ["HEAD", "abc1234", "--all"] {
            assert_eq!(
                mark_reviewed(&project, commit.into()).map(|_| ()),
                Err((
                    ErrorCode::InvalidRequest,
                    format!("{commit:?} is not a full commit id")
                ))
            );
        }
    }
}
