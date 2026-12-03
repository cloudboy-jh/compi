//! `compi review list [PROJECT]`: each project's commits since it was last reviewed, with
//! the agent that made each, and the projects `compi review [PROJECT]` shows.
use super::human::{self, Fit};
use super::{CliError, Options, Output, content, targets};
use crate::DaemonClient;
use crate::chat::{age_label, now_ms};
use crate::config::{self, LoadedConfig};
use compi_protocol::review::{ProjectReview, ReviewHistory, ReviewState};
use compi_protocol::{Project, WorkspaceSnapshot};
use serde_json::{Value, json};

pub(super) fn list(
    client: &mut DaemonClient,
    options: &Options,
    config: &LoadedConfig,
) -> Result<Output, CliError> {
    let projects = match options.args.get(2) {
        None => config.review_projects(),
        Some(name) if name == "." => {
            let state = client.workspace()?;
            targets::validate_context(&state, options)?;
            vec![here(client, &state, options, config)?]
        }
        Some(name) => vec![named(config, name)?],
    };
    let reviews = client.read_review(projects)?;
    if options.json || !human::wanted() {
        return Ok(Output::Readable {
            value: json!(reviews),
            text: String::new(),
        });
    }
    Ok(Output::Readable {
        text: text(
            &reviews,
            |project| name(config, project),
            now_ms(),
            human::width(),
        ),
        value: Value::Null,
    })
}

/// The project PROJECT names: `.` for the selected terminal's, else one Review lists by
/// its name or folder.
pub(super) fn project(
    client: &mut DaemonClient,
    state: &WorkspaceSnapshot,
    options: &Options,
    config: &LoadedConfig,
    name: &str,
) -> Result<Project, CliError> {
    if name == "." {
        here(client, state, options, config)
    } else {
        named(config, name)
    }
}

/// The name a project goes by: the one you gave it, else "Home" for Home and the folder's
/// for the rest.
pub(super) fn name(config: &LoadedConfig, project: &Project) -> String {
    config
        .project_settings_or_new(project)
        .name
        .unwrap_or_else(|| {
            if config.is_home_project(project) {
                "Home".to_owned()
            } else {
                project.name().to_owned()
            }
        })
}

/// The project Review lists that `argument` names, ignoring case, else whose folder it is.
fn named(config: &LoadedConfig, argument: &str) -> Result<Project, CliError> {
    let projects = config.review_projects();
    let mut by_name = projects
        .iter()
        .filter(|project| name(config, project).eq_ignore_ascii_case(argument));
    if let Some(project) = by_name.next() {
        if let Some(other) = by_name.next() {
            return Err(CliError::target(format!(
                "more than one project is called {argument}: {}, {}; name its folder",
                project.root, other.root
            )));
        }
        return Ok(project.clone());
    }
    projects
        .iter()
        .find(|project| {
            let folder = Project {
                environment: project.environment.clone(),
                root: argument.to_owned(),
            };
            config::project_folder_key(project) == config::project_folder_key(&folder)
        })
        .cloned()
        .ok_or_else(|| unknown(config, argument, &projects))
}

/// The innermost project Review lists that holds the selected terminal's directory.
fn here(
    client: &mut DaemonClient,
    state: &WorkspaceSnapshot,
    options: &Options,
    config: &LoadedConfig,
) -> Result<Project, CliError> {
    let caller = content::caller(client, state, options)?;
    let folder = Project {
        environment: caller.environment.clone(),
        root: caller.directory()?.to_owned(),
    };
    let projects = config.review_projects();
    projects
        .iter()
        .filter(|project| config::folder_in_project(project, &folder))
        .max_by_key(|project| config::project_folder_key(project).len())
        .cloned()
        .ok_or_else(|| unknown(config, &folder.root, &projects))
}

fn unknown(config: &LoadedConfig, argument: &str, projects: &[Project]) -> CliError {
    let names: Vec<String> = projects
        .iter()
        .map(|project| name(config, project))
        .collect();
    CliError::new(
        3,
        "unknown_project",
        format!(
            "unknown project {argument}; use one of {}",
            names.join(", ")
        ),
    )
}

/// Each project with something new as a heading and a table `width` columns wide of its
/// uncommitted work and commits, newest first; then how many have nothing new. Folders
/// outside Git are left out.
fn text(
    reviews: &[ProjectReview],
    name: impl Fn(&Project) -> String,
    now_ms: u64,
    width: usize,
) -> String {
    let mut blocks = Vec::new();
    let mut current = 0;
    for review in reviews {
        let name = name(&review.project);
        match &review.state {
            ReviewState::NotRepository => {}
            ReviewState::Failed { message } => {
                blocks.push(format!("{name} · Git failed: {}\n", message.trim()));
            }
            ReviewState::Read(history)
                if history.commits.is_empty() && history.uncommitted.files == 0 =>
            {
                current += 1;
            }
            ReviewState::Read(history) => {
                blocks.push(format!(
                    "{}\n{}",
                    heading(&name, history),
                    table(history, now_ms, width)
                ));
            }
        }
    }
    match current {
        0 => {}
        1 => blocks.push("1 project up to date\n".to_owned()),
        _ => blocks.push(format!("{current} projects up to date\n")),
    }
    if blocks.is_empty() {
        return "No Git projects.\n".to_owned();
    }
    blocks.join("\n")
}

/// `name · branch · ↑N not pushed · N commits · +A −R`, leaving out what is not there.
fn heading(name: &str, history: &ReviewHistory) -> String {
    let mut parts = vec![
        name.to_owned(),
        history
            .branch
            .clone()
            .unwrap_or_else(|| "detached HEAD".to_owned()),
    ];
    if history.ahead > 0 {
        parts.push(format!("↑{} not pushed", history.ahead));
    }
    let commits = &history.commits;
    if !commits.is_empty() {
        let more = if history.truncated { "+" } else { "" };
        parts.push(match commits.len() {
            1 => "1 commit".to_owned(),
            count => format!("{count}{more} commits"),
        });
        let added = commits.iter().map(|commit| commit.added).sum();
        let removed = commits.iter().map(|commit| commit.removed).sum();
        parts.push(lines(added, removed));
    }
    parts.join(" · ")
}

/// Uncommitted work, then each commit with the agent that made it; a row says where the
/// commits the upstream has begin.
fn table(history: &ReviewHistory, now_ms: u64, width: usize) -> String {
    let mut rows = Vec::new();
    let uncommitted = history.uncommitted;
    if uncommitted.files > 0 {
        let files = match uncommitted.files {
            1 => "1 file".to_owned(),
            count => format!("{count} files"),
        };
        rows.push(vec![
            String::new(),
            String::new(),
            String::new(),
            lines(uncommitted.added, uncommitted.removed),
            format!("Uncommitted · {files}"),
        ]);
    }
    let mut pushed = false;
    for commit in &history.commits {
        if commit.pushed && !pushed {
            pushed = true;
            let upstream = history.upstream.as_deref().unwrap_or("upstream");
            rows.push(vec![
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                format!("Pushed to {upstream}"),
            ]);
        }
        let tags: String = commit.tags.iter().map(|tag| format!("[{tag}] ")).collect();
        rows.push(vec![
            commit
                .by
                .as_ref()
                .map_or("", |credit| credit.harness.name())
                .to_owned(),
            commit.short.clone(),
            age_label(u64::try_from(commit.time).unwrap_or(0) * 1000, now_ms),
            if commit.merge {
                String::new()
            } else {
                lines(commit.added, commit.removed)
            },
            format!("{tags}{}", commit.summary),
        ]);
    }
    human::table(
        &[
            ("AGENT", Fit::Keep),
            ("COMMIT", Fit::Keep),
            ("AGE", Fit::Keep),
            ("+/−", Fit::Keep),
            ("MESSAGE", Fit::End),
        ],
        &rows,
        width,
    )
}

fn lines(added: u32, removed: u32) -> String {
    format!("+{added} −{removed}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::ContentEnvironment;
    use compi_protocol::chat::ChatHarness;
    use compi_protocol::review::{ReviewCommit, ReviewCredit, ReviewTotals};

    #[test]
    fn the_text_lists_new_work_and_folds_projects_with_none() {
        let project = |root: &str| Project {
            environment: ContentEnvironment::Host,
            root: root.into(),
        };
        let now = 100 * 3_600_000;
        let commit = |short: &str, hours: i64, summary: &str, pushed: bool| ReviewCommit {
            id: format!("{short}0000"),
            short: short.into(),
            time: 100 * 3600 - hours * 3600,
            summary: summary.into(),
            pushed,
            added: 10,
            removed: 2,
            ..ReviewCommit::default()
        };
        let read = |history: ReviewHistory| ReviewState::Read(Box::new(history));
        let reviews = [
            ProjectReview {
                project: project("/work/compi"),
                state: read(ReviewHistory {
                    branch: Some("main".into()),
                    upstream: Some("origin/main".into()),
                    ahead: 2,
                    uncommitted: ReviewTotals {
                        files: 3,
                        added: 24,
                        removed: 6,
                    },
                    commits: vec![
                        ReviewCommit {
                            by: Some(ReviewCredit {
                                harness: ChatHarness::Claude,
                                chat: None,
                            }),
                            ..commit("a1b2c3d", 2, "Raise save wait", false)
                        },
                        commit("e4f5a6b", 3, "Review view design draft", false),
                        ReviewCommit {
                            tags: vec!["v0.9.4".into()],
                            ..commit("889e2b5", 19, "release", true)
                        },
                        ReviewCommit {
                            merge: true,
                            added: 0,
                            removed: 0,
                            ..commit("3c41b7a", 21, "Merge branch pi-driver", true)
                        },
                    ],
                    ..ReviewHistory::default()
                }),
            },
            ProjectReview {
                project: project("/work/notes"),
                state: ReviewState::NotRepository,
            },
            ProjectReview {
                project: project("/work/mimir"),
                state: read(ReviewHistory {
                    branch: Some("main".into()),
                    ..ReviewHistory::default()
                }),
            },
            ProjectReview {
                project: project("/work/site"),
                state: read(ReviewHistory::default()),
            },
        ];
        let name = |project: &Project| project.name().to_owned();
        assert_eq!(
            text(&reviews, name, now, 100).lines().collect::<Vec<_>>(),
            [
                "compi · main · ↑2 not pushed · 4 commits · +30 −6",
                "AGENT        COMMIT   AGE  +/−     MESSAGE",
                "                           +24 −6  Uncommitted · 3 files",
                "Claude Code  a1b2c3d  2h   +10 −2  Raise save wait",
                "             e4f5a6b  3h   +10 −2  Review view design draft",
                "                                   Pushed to origin/main",
                "             889e2b5  19h  +10 −2  [v0.9.4] release",
                "             3c41b7a  21h          Merge branch pi-driver",
                "",
                "2 projects up to date",
            ]
        );
        assert_eq!(text(&reviews[1..2], name, now, 100), "No Git projects.\n");
    }
}
