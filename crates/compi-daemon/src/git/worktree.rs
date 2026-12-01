//! Linked Git worktrees for chat threads: created at `~/.compi/worktrees/<repo>/<id>` on a
//! new `compi/<id>` branch, the branch renamed once to `compi/<slug>` when the thread has
//! a name, and removed cleanly with dirty/unmerged checks.

use super::write::{HOOK_TIMEOUT, MAX_OUTPUT_BYTES, Repo, TIMEOUT, failed, repo_lock};
use super::{Access, Site, git, run};
use crate::content_files::{self, Failure};
use compi_protocol::chat::unnamed_worktree_branch;
use compi_protocol::{ContentEnvironment, ErrorCode, GitWriteResult, is_revision};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static WORKTREE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Most words of a branch slug made from a thread's title.
pub const TITLE_SLUG_WORDS: usize = 6;
/// Most words of a branch slug made from a thread's first prompt.
pub const PROMPT_SLUG_WORDS: usize = 4;
/// Longest branch slug, in bytes.
const MAX_SLUG_BYTES: usize = 40;
/// Most `-2`, `-3`… suffixes tried when `compi/<slug>` is taken.
const MAX_SLUG_SUFFIX: usize = 100;
/// Words a branch slug leaves out of a prompt, apostrophes removed.
const FILLER_WORDS: [&str; 16] = [
    "please", "can", "you", "could", "would", "the", "a", "an", "i", "me", "my", "we", "lets",
    "just", "hey", "hi",
];

/// Creates a new linked worktree of `repo` at `~/.compi/worktrees/<repo-name>/<id>` on a
/// fresh `compi/<id>` branch starting at `base` (or `HEAD` when `None`), `<id>` six hex
/// digits. The folder keeps its name while an agent works in it; the branch is renamed
/// once the thread has a name (`rename_worktree_branch`).
pub(super) fn create(
    request_env: &ContentEnvironment,
    request_repo: &str,
    repo: &Repo<'_>,
    base: Option<&str>,
) -> Result<GitWriteResult, Failure> {
    if repo.unborn()? {
        return Err((
            ErrorCode::InvalidRequest,
            "Make an initial commit before creating a worktree.".into(),
        ));
    }
    if let Some(base) = base
        && !is_revision(base)
    {
        return Err((
            ErrorCode::InvalidRequest,
            format!("{base:?} is not a valid base branch"),
        ));
    }

    let listed = list_worktrees(repo)?;
    let main_site = listed
        .first()
        .map(String::as_str)
        .unwrap_or(repo.folder)
        .to_owned();
    let parent_repo = to_request_path(request_env, repo.environment, &main_site)
        .unwrap_or_else(|| request_repo.to_owned());

    let repo_name = sanitize_name(file_name(&main_site), "repo", 40);
    let base_dir = ensure_worktree_base(repo.environment, &repo_name)?;

    // Pick a unique branch and folder name.
    let (branch, site_path) = loop {
        let id = unique_suffix();
        let candidate_branch = format!("compi/{id}");
        if repo.has_ref(&format!("refs/heads/{candidate_branch}"))? {
            continue;
        }
        let candidate_path = join_env_path(repo.environment, &base_dir, &id);
        if !path_exists(repo.environment, &candidate_path) {
            break (candidate_branch, candidate_path);
        }
    };

    let mut args = vec!["worktree", "add", "-b", &branch, &site_path];
    if let Some(base) = base {
        args.push(base);
    }
    repo.checked(&args, None, HOOK_TIMEOUT)?;
    if *repo.environment == ContentEnvironment::Host
        && let Err(error) = relative_git_pointer(Path::new(&site_path))
    {
        eprintln!("compi-daemon: worktree {site_path} keeps its absolute .git pointer: {error}");
    }

    let returned_path =
        to_request_path(request_env, repo.environment, &site_path).ok_or_else(|| {
            (
                ErrorCode::Internal,
                format!("Could not translate worktree path {site_path}"),
            )
        })?;

    Ok(GitWriteResult::WorktreeCreated {
        repo: parent_repo,
        path: returned_path,
        branch,
    })
}

/// Removes a linked worktree at `path` and deletes `branch` when provided.
/// Without `force`, returns `GitWriteResult::WorktreeDirty` if there are uncommitted
/// changes or unmerged commits on `branch` without modifying disk.
pub(super) fn remove(
    request_env: &ContentEnvironment,
    repo: &Repo<'_>,
    path: &str,
    branch: Option<&str>,
    force: bool,
) -> Result<GitWriteResult, Failure> {
    if path.trim().is_empty() {
        return Err((ErrorCode::InvalidRequest, "Worktree path is empty.".into()));
    }
    if let Some(branch) = branch {
        repo.check_branch_name(branch)?;
    }
    let resolved = content_files::resolve(request_env, path)?.shell;
    let site_path = to_site_path(request_env, repo.environment, &resolved)?;

    let listed = list_worktrees(repo)?;
    if let Some(main) = listed.first()
        && same_path(repo.environment, main, &site_path)
    {
        return Err((
            ErrorCode::InvalidRequest,
            "Cannot remove the main repository checkout.".into(),
        ));
    }

    let registered = listed
        .iter()
        .skip(1)
        .find(|entry| same_path(repo.environment, entry, &site_path))
        .cloned();

    let exists = path_exists(repo.environment, &site_path);

    if !force {
        if exists && registered.is_some() {
            let status = git(
                repo.environment,
                &site_path,
                &["status", "--porcelain=v1"],
                MAX_OUTPUT_BYTES,
            )?;
            if !status.success {
                return Err(failed(&status));
            }
            if !status.stdout.is_empty() {
                return Ok(GitWriteResult::WorktreeDirty {
                    reason: "This worktree has uncommitted changes.".into(),
                });
            }
        }
        if let Some(branch) = branch
            && branch_has_unmerged_commits(repo, branch)?
        {
            return Ok(GitWriteResult::WorktreeDirty {
                reason: format!("Branch '{branch}' has unmerged commits."),
            });
        }
    }

    if let Some(target) = registered {
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&target);
        let removed = run(
            repo.environment,
            repo.folder,
            &args,
            MAX_OUTPUT_BYTES,
            Access::Write {
                input: None,
                timeout: HOOK_TIMEOUT,
            },
        )?;
        if !removed.success {
            // If the directory was already deleted externally, prune instead.
            if !path_exists(repo.environment, &target) {
                repo.checked(&["worktree", "prune"], None, TIMEOUT)?;
            } else {
                return Err(failed(&removed));
            }
        }
    } else {
        repo.checked(&["worktree", "prune"], None, TIMEOUT)?;
    }

    if let Some(branch) = branch
        && repo.has_ref(&format!("refs/heads/{branch}"))?
    {
        // Either `force` was set, or the check above confirmed every commit on `branch`
        // is already reachable from another local or remote branch, so `-D` is safe.
        repo.checked(&["branch", "-D", branch], None, TIMEOUT)?;
    }

    // Best-effort cleanup of the parent `<repo-name>` folder when empty.
    if *repo.environment == ContentEnvironment::Host
        && let Some(parent) = Path::new(&site_path).parent()
    {
        let _ = std::fs::remove_dir(parent);
    }

    Ok(GitWriteResult::Done)
}

/// Lists worktree paths of `repo` in Git's order (main worktree first).
fn list_worktrees(repo: &Repo<'_>) -> Result<Vec<String>, Failure> {
    let listed = repo.read(&["worktree", "list", "--porcelain"], MAX_OUTPUT_BYTES)?;
    let text = String::from_utf8_lossy(&listed.stdout);
    let paths = text
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(|path| path.trim_end_matches('\r').to_owned())
        .collect();
    Ok(paths)
}

/// Whether `branch` has commits not reachable from any other local or remote branch.
fn branch_has_unmerged_commits(repo: &Repo<'_>, branch: &str) -> Result<bool, Failure> {
    let full = format!("refs/heads/{branch}");
    if !repo.has_ref(&full)? {
        return Ok(false);
    }
    // `--branches` strips `refs/heads/` before matching `--exclude=`.
    let exclude = format!("--exclude={branch}");
    let out = git(
        repo.environment,
        repo.folder,
        &[
            "rev-list",
            "-n",
            "1",
            &full,
            "--not",
            &exclude,
            "--branches",
            "--remotes",
        ],
        MAX_OUTPUT_BYTES,
    )?;
    if !out.success {
        return Err(failed(&out));
    }
    Ok(!String::from_utf8_lossy(&out.stdout).trim().is_empty())
}

fn ensure_worktree_base(
    environment: &ContentEnvironment,
    repo_name: &str,
) -> Result<String, Failure> {
    match environment {
        ContentEnvironment::Host => {
            let home = std::env::home_dir().ok_or_else(|| {
                (
                    ErrorCode::Internal,
                    "Could not find the home directory for worktrees.".into(),
                )
            })?;
            let dir: PathBuf = home.join(".compi").join("worktrees").join(repo_name);
            std::fs::create_dir_all(&dir).map_err(|error| {
                (
                    ErrorCode::Internal,
                    format!(
                        "Could not create worktree folder {}: {error}",
                        dir.display()
                    ),
                )
            })?;
            Ok(dir.to_string_lossy().into_owned())
        }
        #[cfg(windows)]
        ContentEnvironment::Wsl { distribution } => {
            let home = wsl_home(distribution)?;
            let dir = format!(
                "{}/.compi/worktrees/{repo_name}",
                home.trim_end_matches('/')
            );
            let mut command = wsl_command(distribution);
            command.args(["--exec", "mkdir", "-p", "--", &dir]);
            let output = command.output().map_err(|error| {
                (
                    ErrorCode::Internal,
                    format!("Could not create WSL worktree folder {dir}: {error}"),
                )
            })?;
            if !output.status.success() {
                return Err((
                    ErrorCode::Internal,
                    format!(
                        "Could not create WSL worktree folder {dir}: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                ));
            }
            Ok(dir)
        }
        #[cfg(not(windows))]
        ContentEnvironment::Wsl { .. } => Err((
            ErrorCode::InvalidRequest,
            "WSL worktrees require a Windows host.".into(),
        )),
    }
}

#[cfg(windows)]
fn wsl_home(distribution: &str) -> Result<String, Failure> {
    let mut command = wsl_command(distribution);
    command.args(["--cd", "~", "--exec", "pwd"]);
    let output = command.output().map_err(|error| {
        (
            ErrorCode::Internal,
            format!("Could not resolve WSL home directory: {error}"),
        )
    })?;
    if !output.status.success() {
        return Err((
            ErrorCode::Internal,
            format!(
                "Could not resolve WSL home directory: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let home = String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\n', '\r'])
        .to_owned();
    if home.is_empty() || !home.starts_with('/') {
        return Err((
            ErrorCode::Internal,
            format!("Unexpected WSL home directory {home:?}"),
        ));
    }
    Ok(home)
}

#[cfg(windows)]
fn wsl_command(distribution: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;
    let mut command = std::process::Command::new(r"C:\Windows\System32\wsl.exe");
    command
        .args(["-d", distribution])
        .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    command
}

fn path_exists(environment: &ContentEnvironment, path: &str) -> bool {
    match environment {
        ContentEnvironment::Host => Path::new(path).exists(),
        #[cfg(windows)]
        ContentEnvironment::Wsl { distribution } => {
            let mut command = wsl_command(distribution);
            command.args(["--exec", "test", "-e", path]);
            command.status().is_ok_and(|status| status.success())
        }
        #[cfg(not(windows))]
        ContentEnvironment::Wsl { .. } => false,
    }
}

fn join_env_path(environment: &ContentEnvironment, base: &str, child: &str) -> String {
    match environment {
        ContentEnvironment::Host if cfg!(windows) => {
            format!("{}\\{child}", base.trim_end_matches(['\\', '/']))
        }
        _ => format!("{}/{child}", base.trim_end_matches('/')),
    }
}

fn to_request_path(
    request_env: &ContentEnvironment,
    site_env: &ContentEnvironment,
    site_path: &str,
) -> Option<String> {
    if request_env == site_env {
        return Some(site_path.to_owned());
    }
    #[cfg(windows)]
    if let (ContentEnvironment::Wsl { distribution }, ContentEnvironment::Host) =
        (request_env, site_env)
    {
        return compi_protocol::wsl::wsl_path_for_windows(site_path, distribution).ok();
    }
    None
}

fn to_site_path(
    request_env: &ContentEnvironment,
    site_env: &ContentEnvironment,
    request_path: &str,
) -> Result<String, Failure> {
    if request_env == site_env {
        return Ok(request_path.to_owned());
    }
    #[cfg(windows)]
    if let (ContentEnvironment::Wsl { distribution }, ContentEnvironment::Host) =
        (request_env, site_env)
    {
        return compi_protocol::wsl::windows_path_for_wsl(request_path, distribution)
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| {
                (
                    ErrorCode::InvalidRequest,
                    format!("Could not map WSL path {request_path}: {error}"),
                )
            });
    }
    Err((
        ErrorCode::InvalidRequest,
        "Worktree path environment does not match repository.".into(),
    ))
}

/// Whether `a` and `b` name the same folder. Host paths are compared resolved, since
/// git lists worktrees by their real path (`/private/var` for macOS's `/var`, long
/// names for Windows' 8.3 ones) while requests may name them another way.
fn same_path(environment: &ContentEnvironment, a: &str, b: &str) -> bool {
    let norm = |path: &str| {
        let path = real_path(environment, path);
        let trimmed = path.trim_end_matches(['/', '\\']);
        if cfg!(windows) && *environment == ContentEnvironment::Host {
            trimmed.replace('\\', "/").to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    norm(a) == norm(b)
}

/// `path` with links and short names resolved, when it is a host folder that exists.
fn real_path(environment: &ContentEnvironment, path: &str) -> String {
    if *environment == ContentEnvironment::Host
        && let Ok(real) = std::fs::canonicalize(path)
    {
        let real = real.to_string_lossy().into_owned();
        return match real.strip_prefix(r"\\?\") {
            Some(plain) if !plain.starts_with("UNC\\") => plain.to_owned(),
            _ => real,
        };
    }
    path.to_owned()
}

fn file_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

/// Lowercase ASCII slug of `raw`, bounded to `max_len`, falling back to `fallback`.
fn sanitize_name(raw: &str, fallback: &str, max_len: usize) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in raw.chars() {
        if slug.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && (ch.is_whitespace() || matches!(ch, '-' | '_' | '/' | '.' | ':')) {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        fallback.to_owned()
    } else {
        slug.to_owned()
    }
}

fn unique_suffix() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64);
    let count = WORKTREE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = millis
        .wrapping_mul(6364136223846793005)
        .wrapping_add(count ^ (std::process::id() as u64));
    format!("{:06x}", mixed & 0xff_ffff)
}

/// Renames the branch `compi/<id>` of the thread worktree at `folder` once, to
/// `compi/<slug>`, or `compi/<slug>-2`, `-3`… when that is taken; returns the new name.
/// `None` when it is left alone: renamed already, or another branch is checked out there.
pub fn rename_worktree_branch(
    environment: &ContentEnvironment,
    folder: &str,
    branch: &str,
    slug: &str,
) -> Result<Option<String>, Failure> {
    if !unnamed_worktree_branch(folder, branch) {
        return Ok(None);
    }
    let folder = content_files::resolve(environment, folder)?.shell;
    let site = Site::of(environment, &folder);
    let repo = Repo {
        environment: &site.environment,
        folder: &site.folder,
    };
    let lock = repo_lock(&site);
    let _held = lock.lock();
    let head = git(
        repo.environment,
        repo.folder,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        MAX_OUTPUT_BYTES,
    )?;
    if !head.success || String::from_utf8_lossy(&head.stdout).trim_end() != branch {
        return Ok(None);
    }
    for count in 1..=MAX_SLUG_SUFFIX {
        let name = if count == 1 {
            format!("compi/{slug}")
        } else {
            format!("compi/{slug}-{count}")
        };
        if repo.has_ref(&format!("refs/heads/{name}"))? {
            continue;
        }
        repo.check_branch_name(&name)?;
        repo.checked(&["branch", "-m", branch, &name], None, TIMEOUT)?;
        return Ok(Some(name));
    }
    Ok(None)
}

/// A branch slug of `text`: lowercase ASCII words joined by `-`, at most `words` of them
/// and `MAX_SLUG_BYTES`. URLs and filler words are left out, a path counts as its last
/// component and a file name as its stem: `review C:\x\notes.md please` is
/// `review-notes`. `None` when no word is left.
pub fn branch_slug(text: &str, words: usize) -> Option<String> {
    let mut slug = String::new();
    let mut taken = 0;
    for token in text.split_whitespace() {
        if taken == words {
            break;
        }
        if token.contains("://") || token.starts_with("www.") {
            continue;
        }
        let token = match token.as_bytes() {
            [letter, b':', ..] if letter.is_ascii_alphabetic() => &token[2..],
            _ => token,
        };
        let name = token
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(token)
            .trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        let name = match name.rsplit_once('.') {
            Some((stem, extension))
                if !stem.is_empty()
                    && extension.len() <= 5
                    && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    && extension.bytes().any(|byte| byte.is_ascii_alphabetic()) =>
            {
                stem
            }
            _ => name,
        };
        let plain = name.replace(['\'', '’'], "").to_ascii_lowercase();
        if FILLER_WORDS.contains(&plain.as_str()) {
            continue;
        }
        let word = sanitize_name(&plain, "", MAX_SLUG_BYTES);
        if word.is_empty() {
            continue;
        }
        if !slug.is_empty() {
            if slug.len() + 1 + word.len() > MAX_SLUG_BYTES {
                break;
            }
            slug.push('-');
        }
        slug.push_str(&word);
        taken += 1;
    }
    (!slug.is_empty()).then_some(slug)
}

/// Points the worktree at `site_path` to its repository by a relative path when there is
/// one (the same drive), where `git worktree add` wrote an absolute one: the
/// distribution's git cannot read Git for Windows' `C:/…` from WSL. The repository's
/// back-pointer (`.git/worktrees/<id>/gitdir`) stays absolute, and no
/// `extensions.relativeWorktrees` is set, which git before 2.48 refuses.
fn relative_git_pointer(site_path: &Path) -> std::io::Result<()> {
    let file = site_path.join(".git");
    let text = std::fs::read_to_string(&file)?;
    let Some(gitdir) = text.trim_end().strip_prefix("gitdir: ").map(Path::new) else {
        return Ok(());
    };
    if !gitdir.is_absolute() {
        return Ok(());
    }
    let from = std::fs::canonicalize(site_path)?;
    let to = std::fs::canonicalize(gitdir)?;
    match relative_path(&from, &to) {
        Some(relative) => std::fs::write(&file, format!("gitdir: {relative}\n")),
        None => Ok(()),
    }
}

/// `to` relative to the folder `from`, `/`-separated; `None` on another drive or share.
fn relative_path(from: &Path, to: &Path) -> Option<String> {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    if from.first() != to.first() {
        return None;
    }
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - common];
    for part in &to[common..] {
        parts.push(part.as_os_str().to_str()?);
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::{
        PROMPT_SLUG_WORDS, TITLE_SLUG_WORDS, branch_slug, file_name, rename_worktree_branch,
        unnamed_worktree_branch,
    };
    use crate::git::{read_changes, read_file, write};
    use compi_protocol::{
        ContentEnvironment, GitAction, GitFileContent, GitRevision, GitWriteResult,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempRepo {
        dir: PathBuf,
        worktrees: Vec<PathBuf>,
        /// A link to `dir` the test names the repository by, as macOS's `/var` is
        /// one: git lists worktrees by their real path.
        link: Option<PathBuf>,
    }

    impl TempRepo {
        fn new() -> Option<Self> {
            static ID: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "compi-worktree-test-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).ok()?;
            let ok = Command::new("git")
                .args(["init", "-q"])
                .current_dir(&dir)
                .status()
                .ok()?
                .success();
            if !ok {
                let _ = fs::remove_dir_all(&dir);
                return None;
            }
            #[cfg(unix)]
            let link = {
                let link = dir.with_extension("link");
                let _ = fs::remove_file(&link);
                std::os::unix::fs::symlink(&dir, &link).ok().map(|()| link)
            };
            #[cfg(not(unix))]
            let link = None;
            let repo = Self {
                dir,
                worktrees: Vec::new(),
                link,
            };
            repo.git(&["config", "user.name", "Test"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo.write("shared.txt", "original\n");
            repo.git(&["add", "."]);
            repo.git(&["commit", "-qm", "initial"]);
            Some(repo)
        }

        fn root(&self) -> String {
            self.link
                .as_ref()
                .unwrap_or(&self.dir)
                .to_string_lossy()
                .into_owned()
        }

        fn write(&self, rel: &str, text: &str) {
            fs::write(self.dir.join(rel), text).unwrap();
        }

        fn git(&self, args: &[&str]) {
            let out = Command::new("git")
                .args(args)
                .current_dir(&self.dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        /// A new thread worktree: its parent repository, folder and branch.
        fn create_worktree(&mut self) -> (String, String, String) {
            let GitWriteResult::WorktreeCreated { repo, path, branch } = write(
                &ContentEnvironment::Host,
                &self.root(),
                GitAction::CreateWorktree { base: None },
            )
            .unwrap() else {
                panic!("expected WorktreeCreated");
            };
            self.worktrees.push(PathBuf::from(&path));
            (repo, path, branch)
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            for wt in &self.worktrees {
                let _ = Command::new("git")
                    .args(["worktree", "remove", "--force"])
                    .arg(wt)
                    .current_dir(&self.dir)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                let _ = fs::remove_dir_all(wt);
                if let Some(parent) = wt.parent() {
                    let _ = fs::remove_dir(parent);
                }
            }
            let _ = fs::remove_dir_all(&self.dir);
            if let Some(link) = &self.link {
                let _ = fs::remove_file(link);
            }
        }
    }

    #[test]
    fn two_worktrees_isolate_concurrent_edits_and_warn_before_force_removal() {
        let Some(mut repo) = TempRepo::new() else {
            return;
        };
        let env = ContentEnvironment::Host;
        let root = repo.root();

        // Create two independent worktrees from the same repo.
        let (repo_a, path_a, branch_a) = repo.create_worktree();
        let (repo_b, path_b, branch_b) = repo.create_worktree();
        assert_ne!(path_a, path_b);
        assert_ne!(branch_a, branch_b);
        // Folder `<id>` on branch `compi/<id>`.
        for (path, branch) in [(&path_a, &branch_a), (&path_b, &branch_b)] {
            assert!(unnamed_worktree_branch(path, branch), "{path} on {branch}");
        }
        assert_eq!(repo_a, repo_b);

        // Edit the same file differently in each worktree simultaneously.
        fs::write(PathBuf::from(&path_a).join("shared.txt"), "agent A edit\n").unwrap();
        fs::write(PathBuf::from(&path_b).join("shared.txt"), "agent B edit\n").unwrap();

        // Each worktree sees only its own edit; the main checkout stays untouched.
        let main_changes = read_changes(&env, &root).unwrap().unwrap();
        assert!(main_changes.changes.is_empty());
        let changes_a = read_changes(&env, &path_a).unwrap().unwrap();
        let changes_b = read_changes(&env, &path_b).unwrap().unwrap();
        assert_eq!(changes_a.branch.as_deref(), Some(branch_a.as_str()));
        assert_eq!(changes_b.branch.as_deref(), Some(branch_b.as_str()));
        assert_eq!(changes_a.changes.len(), 1);
        assert_eq!(changes_b.changes.len(), 1);
        assert_eq!(
            read_file(&env, &path_a, "shared.txt", &GitRevision::WorkTree).unwrap(),
            GitFileContent::Text {
                text: "agent A edit\n".into()
            }
        );
        assert_eq!(
            read_file(&env, &path_b, "shared.txt", &GitRevision::WorkTree).unwrap(),
            GitFileContent::Text {
                text: "agent B edit\n".into()
            }
        );

        // Non-forced remove refuses when dirty and leaves files intact.
        let dirty = write(
            &env,
            &root,
            GitAction::RemoveWorktree {
                path: path_a.clone(),
                branch: Some(branch_a.clone()),
                force: false,
            },
        )
        .unwrap();
        assert!(matches!(dirty, GitWriteResult::WorktreeDirty { .. }));
        assert!(PathBuf::from(&path_a).exists());

        // Forced remove cleans up worktree folder and branch.
        let removed = write(
            &env,
            &root,
            GitAction::RemoveWorktree {
                path: path_a.clone(),
                branch: Some(branch_a.clone()),
                force: true,
            },
        )
        .unwrap();
        assert_eq!(removed, GitWriteResult::Done);
        assert!(!PathBuf::from(&path_a).exists());

        // Committing in worktree B makes it clean of uncommitted edits, but unmerged commits
        // still trigger WorktreeDirty without force.
        write(
            &env,
            &path_b,
            GitAction::Stage {
                paths: vec!["shared.txt".into()],
            },
        )
        .unwrap();
        write(
            &env,
            &path_b,
            GitAction::Commit {
                message: "agent B work".into(),
                amend: false,
            },
        )
        .unwrap();
        let unmerged = write(
            &env,
            &root,
            GitAction::RemoveWorktree {
                path: path_b.clone(),
                branch: Some(branch_b.clone()),
                force: false,
            },
        )
        .unwrap();
        assert!(matches!(unmerged, GitWriteResult::WorktreeDirty { .. }));
        assert!(PathBuf::from(&path_b).exists());

        // Forced remove cleans up B as well.
        let removed_b = write(
            &env,
            &root,
            GitAction::RemoveWorktree {
                path: path_b.clone(),
                branch: Some(branch_b.clone()),
                force: true,
            },
        )
        .unwrap();
        assert_eq!(removed_b, GitWriteResult::Done);
        assert!(!PathBuf::from(&path_b).exists());

        // Refuses to remove the main checkout.
        assert!(
            write(
                &env,
                &root,
                GitAction::RemoveWorktree {
                    path: root.clone(),
                    branch: None,
                    force: true,
                },
            )
            .is_err()
        );
    }

    /// `git <args>` in `dir`, which must succeed; its standard output.
    fn git_in(dir: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} in {dir} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn a_host_worktree_points_at_its_repository_by_a_relative_path() {
        let Some(mut repo) = TempRepo::new() else {
            return;
        };
        let (_, path, branch) = repo.create_worktree();
        let pointer = fs::read_to_string(PathBuf::from(&path).join(".git")).unwrap();
        let gitdir = pointer.trim_end().strip_prefix("gitdir: ").unwrap();
        assert!(gitdir.starts_with("../"), "{pointer}");
        // The repository's back-pointer stays absolute.
        let back = repo
            .dir
            .join(".git")
            .join("worktrees")
            .join(file_name(&path))
            .join("gitdir");
        let back = fs::read_to_string(back).unwrap();
        assert!(PathBuf::from(back.trim_end()).is_absolute(), "{back}");
        // Git reads the worktree through it.
        git_in(&path, &["status", "--porcelain"]);
        assert_eq!(
            git_in(&path, &["symbolic-ref", "--short", "HEAD"]).trim_end(),
            branch
        );
        let changes = read_changes(&ContentEnvironment::Host, &path)
            .unwrap()
            .unwrap();
        assert_eq!(changes.branch.as_deref(), Some(branch.as_str()));
    }

    #[test]
    fn a_worktree_branch_is_renamed_once_with_a_suffix_when_taken_and_removed_by_its_new_name() {
        let Some(mut repo) = TempRepo::new() else {
            return;
        };
        let env = ContentEnvironment::Host;
        let root = repo.root();
        let (_, path_a, branch_a) = repo.create_worktree();
        let (_, path_b, branch_b) = repo.create_worktree();
        let (_, path_c, branch_c) = repo.create_worktree();
        let rename = |path: &str, branch: &str, slug: &str| {
            rename_worktree_branch(&env, path, branch, slug).unwrap()
        };

        assert_eq!(
            rename(&path_a, &branch_a, "fix-sidebar-crash").as_deref(),
            Some("compi/fix-sidebar-crash")
        );
        let changes = read_changes(&env, &path_a).unwrap().unwrap();
        assert_eq!(changes.branch.as_deref(), Some("compi/fix-sidebar-crash"));
        // The name is taken: the next one gets `-2`.
        assert_eq!(
            rename(&path_b, &branch_b, "fix-sidebar-crash").as_deref(),
            Some("compi/fix-sidebar-crash-2")
        );
        // Once only: a renamed branch keeps its name, and so does a stale request.
        assert_eq!(rename(&path_a, "compi/fix-sidebar-crash", "other"), None);
        assert_eq!(rename(&path_a, &branch_a, "other"), None);
        // Another branch checked out in the worktree is left alone.
        git_in(&path_c, &["switch", "-q", "-c", "mine"]);
        assert_eq!(rename(&path_c, &branch_c, "other"), None);

        // Removing by the new name deletes the renamed branch.
        let removed = write(
            &env,
            &root,
            GitAction::RemoveWorktree {
                path: path_a.clone(),
                branch: Some("compi/fix-sidebar-crash".into()),
                force: false,
            },
        )
        .unwrap();
        assert_eq!(removed, GitWriteResult::Done);
        assert!(!PathBuf::from(&path_a).exists());
        let left = git_in(&root, &["branch", "--list", "compi/*"]);
        assert!(!left.contains("compi/fix-sidebar-crash\n"), "{left}");
        assert!(left.contains("compi/fix-sidebar-crash-2"), "{left}");
    }

    #[test]
    fn branch_slugs_keep_the_first_meaningful_words() {
        let prompt = |text: &str| branch_slug(text, PROMPT_SLUG_WORDS);
        assert_eq!(
            prompt(
                r"review C:\Users\johns\OneDrive\Documents\x\feat and bugs.md and present a plan"
            )
            .as_deref(),
            Some("review-feat-and-bugs")
        );
        assert_eq!(
            prompt("can you fix the sidebar crash please").as_deref(),
            Some("fix-sidebar-crash")
        );
        assert_eq!(
            prompt("Hey, let's port https://example.com/a to /mnt/c/src/main.rs").as_deref(),
            Some("port-to-main")
        );
        assert_eq!(
            branch_slug("Fix the login redirect", TITLE_SLUG_WORDS).as_deref(),
            Some("fix-login-redirect")
        );
        assert_eq!(
            branch_slug(
                "internationalization localization accessibility",
                TITLE_SLUG_WORDS
            )
            .as_deref(),
            Some("internationalization-localization")
        );
        assert_eq!(prompt("can you please"), None);
        assert_eq!(prompt("日本語"), None);
    }
}
