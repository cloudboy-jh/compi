//! A work tree's commits since the point it was last reviewed, for Review: each commit's
//! lines per file type, its tags and whether the upstream has it, with the totals of the
//! work not committed yet.

use super::{
    MAX_LISTING_BYTES, MAX_TOP_LEVEL_BYTES, STAGED_NUMSTAT, STATUS, Site, TOP_LEVEL,
    UNSTAGED_NUMSTAT, git, joined, listing, parse_numstat, parse_status, top_level,
};
use crate::content_files::{self, Failure};
use compi_protocol::ContentEnvironment;
use compi_protocol::review::{
    FIRST_REVIEW_DAYS, MAX_REVIEW_COMMITS, MAX_REVIEW_KINDS, ReviewCommit, ReviewHistory,
    ReviewKind, ReviewMark, ReviewTotals,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

/// Starts each commit's record in `LOG_FORMAT` output.
const RECORD: u8 = 0x1e;
/// Fields of a commit's header in `LOG_FORMAT` output, each ended by a NUL.
const HEADER_FIELDS: usize = 7;
/// Separates a commit's `Co-authored-by` values.
const CO_AUTHOR_SEPARATOR: char = '\x1f';
/// Per commit: a record separator, then the full id, abbreviated id, parent ids, committer
/// time, tags, subject and `Co-authored-by` values, each ended by a NUL (none can hold
/// one), then its `--numstat` lines.
const LOG_FORMAT: &str = "--format=%x1e%H%x00%h%x00%P%x00%ct%x00%D%x00%s%x00\
    %(trailers:key=Co-authored-by,valueonly,separator=%x1f)%x00";
/// Commits newest first with their lines per file, renames found. Decorations are tags
/// alone. A merge lists no lines.
const LOG: &[&str] = &[
    "log",
    "--no-color",
    "--no-show-signature",
    "--no-ext-diff",
    "--no-textconv",
    "--decorate-refs=refs/tags/",
    "--numstat",
    "-M",
    LOG_FORMAT,
];

/// A work tree's history since its review point, its commits not credited yet, and each
/// commit's `Co-authored-by` values in the same order.
pub(crate) struct History {
    pub history: ReviewHistory,
    pub co_authors: Vec<Vec<String>>,
}

/// The commits of the work tree holding `folder` since `reviewed`, or since
/// `FIRST_REVIEW_DAYS` ago when it was never reviewed; `None` when `folder` is gone or not
/// inside a Git work tree. A review point Git no longer has counts from when it was marked.
pub(crate) fn read_history(
    environment: &ContentEnvironment,
    folder: &str,
    reviewed: Option<&ReviewMark>,
) -> Result<Option<History>, Failure> {
    let root = content_files::resolve(environment, folder)?;
    if !fs::metadata(&root.host).is_ok_and(|metadata| metadata.is_dir()) {
        return Ok(None);
    }
    let site = Site::of(environment, &root.shell);
    let (git_environment, git_folder) = (&site.environment, site.folder.as_str());
    let peeled = reviewed.map(|mark| format!("{}^{{commit}}", mark.commit));
    let (top, status, unstaged, staged, known) = thread::scope(|scope| {
        let spawn = |args: &'static [&'static str], limit: usize| {
            scope.spawn(move || git(git_environment, git_folder, args, limit))
        };
        let top = spawn(TOP_LEVEL, MAX_TOP_LEVEL_BYTES);
        let status = spawn(STATUS, MAX_LISTING_BYTES);
        let unstaged = spawn(UNSTAGED_NUMSTAT, MAX_LISTING_BYTES);
        let staged = spawn(STAGED_NUMSTAT, MAX_LISTING_BYTES);
        let known = peeled.as_deref().map(|peeled| {
            scope.spawn(move || {
                git(
                    git_environment,
                    git_folder,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        "--end-of-options",
                        peeled,
                    ],
                    MAX_TOP_LEVEL_BYTES,
                )
            })
        });
        (
            joined(top),
            joined(status),
            joined(unstaged),
            joined(staged),
            known.map(joined),
        )
    });
    let Some((repo, _)) = top_level(top?, environment, &site, &root.shell)? else {
        return Ok(None);
    };
    let status = parse_status(&listing(status?, "could not read the status")?.stdout);
    let unstaged = parse_numstat(&listing(unstaged?, "could not count unstaged lines")?.stdout);
    let staged = parse_numstat(&listing(staged?, "could not count staged lines")?.stdout);
    let (added, removed) =
        unstaged
            .values()
            .chain(staged.values())
            .fold((0, 0), |(added, removed), counts| {
                (
                    added + counts.0.unwrap_or(0),
                    removed + counts.1.unwrap_or(0),
                )
            });
    let files: HashSet<&str> = status
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    let mut history = ReviewHistory {
        repo,
        branch: status.branch,
        head: status.head,
        upstream: status.upstream,
        ahead: status.ahead,
        reviewed: reviewed.cloned(),
        uncommitted: ReviewTotals {
            files: files.len() as u32,
            added,
            removed,
        },
        ..ReviewHistory::default()
    };
    if history.head.is_none() {
        return Ok(Some(History {
            history,
            co_authors: Vec::new(),
        }));
    }

    let range = match (reviewed, known.transpose()?) {
        (Some(mark), Some(known)) if known.success => vec![format!("{}..HEAD", mark.commit)],
        _ => {
            let since_ms = reviewed.map_or_else(
                || now_secs().saturating_sub(FIRST_REVIEW_DAYS * 24 * 60 * 60) * 1000,
                |mark| mark.marked_ms,
            );
            vec![format!("--since=@{}", since_ms / 1000), "HEAD".to_owned()]
        }
    };
    let count = format!("--max-count={}", MAX_REVIEW_COMMITS + 1);
    let log_args: Vec<&str> = LOG
        .iter()
        .copied()
        .chain([count.as_str()])
        .chain(range.iter().map(String::as_str))
        .collect();
    // The commits the upstream lacks, walked like the log so that the ones it lists come
    // first.
    let unpushed_args: Vec<&str> = ["rev-list", count.as_str()]
        .into_iter()
        .chain(range.iter().map(String::as_str))
        .chain(["^@{upstream}"])
        .collect();
    let upstream = history.upstream.is_some();
    let (log, unpushed) = thread::scope(|scope| {
        let log = scope.spawn(|| git(git_environment, git_folder, &log_args, MAX_LISTING_BYTES));
        let unpushed = upstream.then(|| {
            scope.spawn(|| {
                git(
                    git_environment,
                    git_folder,
                    &unpushed_args,
                    MAX_LISTING_BYTES,
                )
            })
        });
        (joined(log), unpushed.map(joined))
    });
    let log = listing(log?, "could not list the commits")?;
    // An upstream branch that is gone has none of them.
    let unpushed = unpushed.transpose()?.filter(|run| run.success).map(|run| {
        String::from_utf8_lossy(&run.stdout)
            .lines()
            .map(str::to_owned)
            .collect::<HashSet<_>>()
    });

    let mut commits = parse_log(&log.stdout, log.cut);
    history.truncated = log.cut || commits.len() > MAX_REVIEW_COMMITS;
    commits.truncate(MAX_REVIEW_COMMITS);
    let mut co_authors = Vec::with_capacity(commits.len());
    history.commits = commits
        .into_iter()
        .map(|(mut commit, trailers)| {
            commit.pushed = unpushed
                .as_ref()
                .is_some_and(|unpushed| !unpushed.contains(&commit.id));
            co_authors.push(trailers);
            commit
        })
        .collect();
    Ok(Some(History {
        history,
        co_authors,
    }))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Commits from `LOG` output with their `Co-authored-by` values, not yet marked pushed.
/// Output `cut` short loses its last, partial commit.
fn parse_log(output: &[u8], cut: bool) -> Vec<(ReviewCommit, Vec<String>)> {
    let mut commits = Vec::new();
    let mut rest = output;
    while let Some(start) = rest.iter().position(|byte| *byte == RECORD) {
        rest = &rest[start + 1..];
        let mut fields = Vec::with_capacity(HEADER_FIELDS);
        for _ in 0..HEADER_FIELDS {
            let Some(end) = rest.iter().position(|byte| *byte == 0) else {
                break;
            };
            fields.push(String::from_utf8_lossy(&rest[..end]));
            rest = &rest[end + 1..];
        }
        let [id, short, parents, time, decorations, subject, trailers] = &fields[..] else {
            break;
        };
        // Paths are quoted when they hold control characters, so a record separator only
        // starts the next commit.
        let end = rest
            .iter()
            .position(|byte| *byte == RECORD)
            .unwrap_or(rest.len());
        if cut && end == rest.len() {
            break;
        }
        let mut commit = ReviewCommit {
            id: id.to_string(),
            short: short.to_string(),
            time: time.trim().parse().unwrap_or(0),
            summary: subject.to_string(),
            merge: parents.split_whitespace().count() > 1,
            tags: decorations
                .split(", ")
                .filter_map(|decoration| decoration.strip_prefix("tag: "))
                .map(str::to_owned)
                .collect(),
            ..ReviewCommit::default()
        };
        let mut lines = Vec::new();
        for line in String::from_utf8_lossy(&rest[..end]).lines() {
            let mut fields = line.splitn(3, '\t');
            let (Some(added), Some(removed), Some(path)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            // A binary file counts `-`.
            let (added, removed) = (added.parse().unwrap_or(0), removed.parse().unwrap_or(0));
            commit.added += added;
            commit.removed += removed;
            lines.push((file_kind(renamed_path(path)), added + removed));
        }
        commit.kinds = kinds(lines);
        let trailers = trailers
            .split(CO_AUTHOR_SEPARATOR)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        commits.push((commit, trailers));
        rest = &rest[end..];
    }
    commits
}

/// The path a `--numstat` line names after the change: a rename is `old => new` or
/// `dir/{old => new}/rest`, either side of the braces possibly empty.
fn renamed_path(path: &str) -> String {
    let path = path
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(path);
    if let (Some(open), Some(close)) = (path.find('{'), path.rfind('}'))
        && open < close
        && let Some((_, new)) = path[open + 1..close].split_once(" => ")
    {
        let joined = format!("{}{new}{}", &path[..open], &path[close + 1..]);
        return joined.replace("//", "/").trim_start_matches('/').to_owned();
    }
    match path.split_once(" => ") {
        Some((_, new)) => new.to_owned(),
        None => path.to_owned(),
    }
}

/// A file's type: its extension in lowercase, or its name when it has none.
fn file_kind(path: String) -> String {
    let name = path.rsplit('/').next().unwrap_or(&path);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            extension.to_lowercase()
        }
        _ => name.to_owned(),
    }
}

/// Changed lines per file type, most first, then by name, at most `MAX_REVIEW_KINDS`.
fn kinds(lines: Vec<(String, u32)>) -> Vec<ReviewKind> {
    let mut totals: HashMap<String, u32> = HashMap::new();
    for (kind, lines) in lines {
        *totals.entry(kind).or_default() += lines;
    }
    let mut kinds: Vec<ReviewKind> = totals
        .into_iter()
        .map(|(kind, lines)| ReviewKind { kind, lines })
        .collect();
    kinds.sort_by(|a, b| b.lines.cmp(&a.lines).then_with(|| a.kind.cmp(&b.kind)));
    kinds.truncate(MAX_REVIEW_KINDS);
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn kind(kind: &str, lines: u32) -> ReviewKind {
        ReviewKind {
            kind: kind.into(),
            lines,
        }
    }

    #[test]
    fn log_records_read_renames_binaries_merges_tags_and_co_authors() {
        let id = |digit: char| digit.to_string().repeat(40);
        let output = format!(
            "\x1e{a}\0aaaaaaa\0{b}\x001700000100\0tag: v1.2, tag: latest\0Fix \x1e the parser\0\
             Claude <noreply@anthropic.com>\x1f Bob <bob@example.com> \0\n\n\
             3\t1\tsrc/{{old => new}}/main.RS\n\
             -\t-\tlogo.png\n\
             2\t0\told.toml => Cargo.toml\n\
             1\t1\tdocs/{{ => guide}}/Dockerfile\n\
             \x1e{b}\0bbbbbbb\0{c} {d}\x001700000000\0\0Merge branch 'x'\0\0\n",
            a = id('a'),
            b = id('b'),
            c = id('c'),
            d = id('d'),
        );
        let commits = parse_log(output.as_bytes(), false);
        assert_eq!(commits.len(), 2);
        let (first, co_authors) = &commits[0];
        assert_eq!(first.id, id('a'));
        assert_eq!(first.short, "aaaaaaa");
        assert_eq!(first.time, 1_700_000_100);
        assert_eq!(first.summary, "Fix \x1e the parser");
        assert!(!first.merge);
        assert_eq!(first.tags, ["v1.2", "latest"]);
        assert_eq!((first.added, first.removed), (6, 2));
        assert_eq!(
            first.kinds,
            [
                kind("rs", 4),
                kind("Dockerfile", 2),
                kind("toml", 2),
                kind("png", 0)
            ]
        );
        assert_eq!(
            co_authors,
            &["Claude <noreply@anthropic.com>", "Bob <bob@example.com>"]
        );
        let (merge, co_authors) = &commits[1];
        assert!(merge.merge);
        assert!(merge.tags.is_empty() && merge.kinds.is_empty() && co_authors.is_empty());
        assert_eq!((merge.added, merge.removed), (0, 0));

        // Output cut short loses the commit it cut, whose lines may be missing.
        let cut = &output.as_bytes()[..output.find("Merge").unwrap()];
        assert_eq!(parse_log(cut, true).len(), 1);
        assert_eq!(parse_log(output.as_bytes(), true).len(), 1);
    }

    #[test]
    fn renamed_paths_name_the_new_file() {
        assert_eq!(renamed_path("a/b.rs"), "a/b.rs");
        assert_eq!(renamed_path("old.rs => new.md"), "new.md");
        assert_eq!(renamed_path("src/{a => b}/c.rs"), "src/b/c.rs");
        assert_eq!(renamed_path("src/{a => }/c.rs"), "src/c.rs");
        assert_eq!(renamed_path("{src => lib}/c.rs"), "lib/c.rs");
        assert_eq!(renamed_path("\"a\\tb.txt\""), "a\\tb.txt");
    }

    #[test]
    fn file_kinds_are_lowercase_extensions_or_names() {
        let of = |path: &str| file_kind(path.to_owned());
        assert_eq!(of("src/Main.RS"), "rs");
        assert_eq!(of("Dockerfile"), "Dockerfile");
        assert_eq!(of("app/.gitignore"), ".gitignore");
        assert_eq!(of("archive.tar.gz"), "gz");
        assert_eq!(of("trailing."), "trailing.");
    }

    #[test]
    fn kinds_sum_per_type_most_lines_first_and_are_capped() {
        let lines = (0..10)
            .map(|index| (format!("k{index}"), 10))
            .chain([
                ("rs".to_owned(), 5),
                ("rs".to_owned(), 20),
                ("md".into(), 25),
            ])
            .collect();
        let kinds = kinds(lines);
        assert_eq!(kinds.len(), MAX_REVIEW_KINDS);
        assert_eq!(kinds[..3], [kind("md", 25), kind("rs", 25), kind("k0", 10)]);
        assert_eq!(kinds[7], kind("k5", 10));
    }

    /// A fresh repository with a pinned identity in a temporary folder; setting it up must
    /// succeed.
    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "compi-git-history-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            let repo = Self(path);
            repo.git(&["init", "-q"], 0).expect("git init failed");
            repo.git(&["config", "core.autocrlf", "false"], 0)
                .expect("git config failed");
            repo
        }

        fn git(&self, args: &[&str], time: u64) -> Option<String> {
            let date = format!("{time} +0000");
            let output = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Compi")
                .env("GIT_AUTHOR_EMAIL", "compi@example.com")
                .env("GIT_COMMITTER_NAME", "Compi")
                .env("GIT_COMMITTER_EMAIL", "compi@example.com")
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date)
                .output()
                .ok()
                .filter(|output| output.status.success())?;
            Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
        }

        /// Commits `text` as `file` at `time`; its full id.
        fn commit(&self, file: &str, text: &str, time: u64) -> String {
            fs::write(self.0.join(file), text).unwrap();
            self.git(&["add", file], time).unwrap();
            self.git(&["commit", "-qm", file, "--no-gpg-sign"], time)
                .unwrap();
            self.git(&["rev-parse", "HEAD"], time).unwrap()
        }

        fn read(&self, reviewed: Option<&ReviewMark>) -> ReviewHistory {
            read_history(
                &ContentEnvironment::Host,
                self.0.to_str().unwrap(),
                reviewed,
            )
            .unwrap()
            .unwrap()
            .history
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_marked_repository_lists_the_commits_after_its_mark() {
        let repo = Repo::new();
        assert_eq!(repo.read(None).head, None);
        let now = now_secs();
        repo.commit("one.rs", "1\n", now - 300);
        let second = repo.commit("two.md", "1\n2\n", now - 200);
        let third = repo.commit("three.rs", "1\n2\n3\n", now - 100);
        fs::write(repo.0.join("loose.txt"), "x\n").unwrap();

        let unmarked = repo.read(None);
        assert_eq!(unmarked.head.as_deref(), Some(third.as_str()));
        assert_eq!(unmarked.commits.len(), 3);
        assert_eq!(
            unmarked.uncommitted,
            ReviewTotals {
                files: 1,
                added: 0,
                removed: 0
            }
        );

        let mark = ReviewMark {
            commit: second,
            marked_ms: (now - 150) * 1000,
        };
        let marked = repo.read(Some(&mark));
        assert_eq!(marked.reviewed.as_ref(), Some(&mark));
        let listed: Vec<_> = marked
            .commits
            .iter()
            .map(|commit| (commit.id.as_str(), commit.added, commit.kinds.clone()))
            .collect();
        assert_eq!(listed, [(third.as_str(), 3, vec![kind("rs", 3)])]);
        assert!(!marked.truncated && !marked.commits[0].pushed);

        // A mark Git does not have counts from when it was made.
        let gone = ReviewMark {
            commit: "f".repeat(40),
            marked_ms: (now - 250) * 1000,
        };
        assert_eq!(repo.read(Some(&gone)).commits.len(), 2);
    }
}
