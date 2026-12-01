//! Linked Git worktrees for chat threads: created under `~/.compi/worktrees/<repo>/<slug>`
//! on a new `compi/<slug>` branch, and removed cleanly with dirty/unmerged checks.

use super::write::{HOOK_TIMEOUT, MAX_OUTPUT_BYTES, Repo, TIMEOUT, failed};
use super::{Access, git, run};
use crate::content_files::{self, Failure};
use compi_protocol::{ContentEnvironment, ErrorCode, GitWriteResult, is_revision};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static WORKTREE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Creates a new linked worktree of `repo` under `~/.compi/worktrees/<repo-name>/<slug>`
/// on a fresh `compi/<slug>` branch starting at `base` (or `HEAD` when `None`).
pub(super) fn create(
    request_env: &ContentEnvironment,
    request_repo: &str,
    repo: &Repo<'_>,
    base: Option<&str>,
    hint: Option<&str>,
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

    let prefix = hint
        .map(|text| sanitize_name(text.lines().next().unwrap_or(text), "thread", 24))
        .unwrap_or_else(|| "thread".to_owned());

    // Pick a unique branch and folder name.
    let (branch, site_path) = loop {
        let slug = format!("{prefix}-{}", unique_suffix());
        let candidate_branch = format!("compi/{slug}");
        if repo.has_ref(&format!("refs/heads/{candidate_branch}"))? {
            continue;
        }
        let candidate_path = join_env_path(repo.environment, &base_dir, &slug);
        if !path_exists(repo.environment, &candidate_path) {
            break (candidate_branch, candidate_path);
        }
    };

    let mut args = vec!["worktree", "add", "-b", &branch, &site_path];
    if let Some(base) = base {
        args.push(base);
    }
    repo.checked(&args, None, HOOK_TIMEOUT)?;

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

#[cfg(test)]
mod tests {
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
        let GitWriteResult::WorktreeCreated {
            repo: repo_a,
            path: path_a,
            branch: branch_a,
        } = write(
            &env,
            &root,
            GitAction::CreateWorktree {
                base: None,
                hint: Some("fix login".into()),
            },
        )
        .unwrap()
        else {
            panic!("expected WorktreeCreated");
        };
        repo.worktrees.push(PathBuf::from(&path_a));

        let GitWriteResult::WorktreeCreated {
            repo: repo_b,
            path: path_b,
            branch: branch_b,
        } = write(
            &env,
            &root,
            GitAction::CreateWorktree {
                base: None,
                hint: Some("fix login".into()),
            },
        )
        .unwrap()
        else {
            panic!("expected WorktreeCreated");
        };
        repo.worktrees.push(PathBuf::from(&path_b));

        assert_ne!(path_a, path_b);
        assert_ne!(branch_a, branch_b);
        assert!(branch_a.starts_with("compi/fix-login-"));
        assert!(branch_b.starts_with("compi/fix-login-"));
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
}
