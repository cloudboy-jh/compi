//! Resolve history in the filesystem, without starting Git for each old folder. The
//! paths exposed to a client stay in the agent's namespace, including WSL drive mounts.
use crate::project;
use compi_protocol::chat::{ChatSessionInfo, SessionCheckout, ThreadInfo};
use compi_protocol::{ContentEnvironment, MAX_DIRECTORY_PATH_BYTES, Project};
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// On slow filesystems, keep listing the remaining folders without probing them.
const PROBE_TIME: Duration = Duration::from_millis(1500);

pub(super) fn sessions(environment: &ContentEnvironment, sessions: &mut [ChatSessionInfo]) {
    let mut listing = Listing::new();
    for session in sessions {
        let Some(folder) = &mut session.folder else {
            continue;
        };
        let Some(normalized) = normalized(environment, folder) else {
            continue;
        };
        if *folder != normalized {
            folder.clone_from(&normalized);
        }
        session.checkout = Some(listing.get(environment, normalized).checkout.clone());
    }
}

pub(super) fn threads(threads: &mut [ThreadInfo]) {
    let mut listing = Listing::new();
    for thread in threads {
        let chat = &thread.chat;
        let environment = &chat.environment;
        let Some(folder) = normalized(environment, &chat.folder) else {
            continue;
        };
        let found = listing.get(environment, folder);
        let mut checkout = found.checkout.clone();
        if let Some(tree) = &chat.worktree {
            // A removed checkout no longer has a .git file. Its owner and last known
            // branch live in the thread, not in the cache shared with other rows.
            checkout.linked = true;
            checkout.project.root.clone_from(&tree.repo);
            if !found.read_head {
                checkout.branch = Some(tree.branch.clone());
            }
        }
        // Preserve the tab/sidebar project of a manually created worktree. Only the
        // session picker groups those worktrees with the parent repository.
        let mut project = checkout.project.clone();
        if chat.worktree.is_none()
            && let Some(top) = &found.linked_top
        {
            project.root.clone_from(top);
        }
        thread.project = Some(project);
        thread.checkout = Some(checkout);
    }
}

fn normalized(environment: &ContentEnvironment, folder: &str) -> Option<String> {
    // A Windows agent can report an extended-length absolute drive path. Don't pass
    // through other verbatim paths (in particular device names).
    #[cfg(windows)]
    let folder = match (environment, folder.strip_prefix(r"\\?\")) {
        (ContentEnvironment::Host, Some(path)) if path.as_bytes().get(1) == Some(&b':') => path,
        _ => folder,
    };
    project::normalized(environment, folder)
}

struct Listing {
    folders: HashMap<Project, Found>,
    deadline: Instant,
}

impl Listing {
    fn new() -> Self {
        Self {
            folders: HashMap::new(),
            deadline: Instant::now() + PROBE_TIME,
        }
    }

    fn get(&mut self, environment: &ContentEnvironment, folder: String) -> &Found {
        self.folders
            .entry(Project {
                environment: environment.clone(),
                root: folder,
            })
            .or_insert_with_key(|location| inspect(location, self.deadline))
    }
}

struct Found {
    checkout: SessionCheckout,
    linked_top: Option<String>,
    read_head: bool,
}

fn inspect(location: &Project, deadline: Instant) -> Found {
    let mut found = Found {
        checkout: SessionCheckout {
            project: location.clone(),
            branch: None,
            linked: false,
            missing: false,
        },
        linked_top: None,
        read_head: false,
    };
    if Instant::now() >= deadline {
        return found;
    }
    let environment = &location.environment;
    let Some(root) = project::share_root(environment, &location.root) else {
        return found;
    };
    if !local(&root.host) {
        return found;
    }
    match fs::metadata(&root.host) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            found.checkout.missing = true;
            return found;
        }
        Err(error) => {
            found.checkout.missing = error.kind() == ErrorKind::NotFound;
            return found;
        }
    }
    for (depth, path) in root.host.ancestors().enumerate() {
        if Instant::now() >= deadline {
            break;
        }
        let dot_git = path.join(".git");
        let Ok(meta) = dot_git.symlink_metadata() else {
            continue;
        };
        let checkout = &mut found.checkout;
        checkout.project.root = project::ancestor(environment, &location.root, depth);
        let git = if meta.is_dir() {
            dot_git
        } else {
            let Some(git) = line(&dot_git)
                .and_then(|text| pointer(environment, path, text.strip_prefix("gitdir: ")?))
            else {
                break;
            };
            // Submodules also have a .git file, but no separate common directory.
            if let Some(repo) = line(&git.join("commondir"))
                .and_then(|text| pointer(environment, &git, &text))
                .and_then(|common| repository(environment, &common))
            {
                found.linked_top = Some(std::mem::replace(&mut checkout.project.root, repo));
                checkout.linked = true;
            }
            git
        };
        if let Some(head) = line(&git.join("HEAD")) {
            found.read_head = true;
            checkout.branch = head
                .strip_prefix("ref: refs/heads/")
                .filter(|name| compi_protocol::is_revision(name))
                .map(str::to_owned);
        }
        break;
    }
    found
}

/// Never read an unbounded file, symlink or special file as Git metadata.
fn line(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    const LIMIT: u64 = MAX_DIRECTORY_PATH_BYTES as u64 + 32;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut text = String::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > LIMIT as usize {
        return None;
    }
    text.truncate(text.trim_end_matches(['\r', '\n']).len());
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

/// A history entry or a .git file must not cause a connection to a network share.
fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(_) => true,
                Prefix::UNC(server, _) => server.to_str().is_some_and(|name| {
                    name.eq_ignore_ascii_case("wsl.localhost") || name.eq_ignore_ascii_case("wsl$")
                }),
                _ => false,
            },
            _ => false,
        }
    }
    #[cfg(unix)]
    path.is_absolute()
}

/// Git writes both absolute and relative pointers. Resolve `..` before deriving a
/// project name; never hand those components to a client as a project root.
fn pointer(environment: &ContentEnvironment, base: &Path, text: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let target = if text.starts_with('/') && !text.starts_with("//") {
        match environment {
            ContentEnvironment::Wsl { .. } => project::share_root(environment, text)?.host,
            ContentEnvironment::Host => match crate::launch::windows_directory(text) {
                Some(native) => PathBuf::from(native),
                None => base.ancestors().last()?.join(&text[1..]),
            },
        }
    } else {
        base.join(text)
    };
    #[cfg(unix)]
    let target = {
        let _ = environment;
        base.join(text)
    };
    if !target.is_absolute() || !local(&target) {
        return None;
    }
    let mut resolved = PathBuf::new();
    for part in target.components() {
        if part == Component::ParentDir {
            if !resolved.pop() {
                return None;
            }
        } else {
            resolved.push(part);
        }
    }
    Some(resolved)
}

/// The shared Git directory is normally `<main>/.git`, or the repository itself
/// for a bare repository. Return it in the same namespace as the original folder.
fn repository(environment: &ContentEnvironment, common: &Path) -> Option<String> {
    let repo = if common.ends_with(".git") {
        common.parent()?
    } else {
        common
    };
    #[cfg(windows)]
    if let ContentEnvironment::Wsl { distribution } = environment {
        use std::path::Prefix;
        let mut components = repo.components();
        let Component::Prefix(prefix) = components.next()? else {
            return None;
        };
        let tail = components.as_path().to_str()?.replace('\\', "/");
        return match prefix.kind() {
            Prefix::Disk(letter) => Some(format!(
                "/mnt/{}{tail}",
                letter.to_ascii_lowercase() as char
            )),
            Prefix::UNC(_, name) if name.to_str()?.eq_ignore_ascii_case(distribution) => Some(tail),
            _ => None,
        };
    }
    project::normalized(environment, repo.to_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_checkouts_group_manual_worktrees_without_changing_resume_folders() {
        let base = std::env::temp_dir().join(format!("compi-checkouts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let git = repo.join(".git");
        let admin = git.join("worktrees/topic");
        let tree = base.join("topic");
        let nested = tree.join("src");
        let module = repo.join("module");
        fs::create_dir_all(&admin).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&module).unwrap();
        fs::create_dir_all(git.join("modules/module")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/fix/topic\n").unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::write(tree.join(".git"), "gitdir: ../repo/.git/worktrees/topic\n").unwrap();
        fs::write(module.join(".git"), "gitdir: ../.git/modules/module\n").unwrap();
        fs::write(git.join("modules/module/HEAD"), "a".repeat(40)).unwrap();

        let mut rows: Vec<ChatSessionInfo> = serde_json::from_value(json!([
            {"id": "main", "folder": repo},
            {"id": "linked", "folder": nested},
            {"id": "submodule", "folder": module},
            {"id": "unknown"},
            {"id": "relative", "folder": "../wrong"},
        ]))
        .unwrap();
        sessions(&ContentEnvironment::Host, &mut rows);
        let main = rows[0].checkout.as_ref().unwrap();
        assert_eq!(main.branch.as_deref(), Some("main"));
        assert!(!main.linked && !main.missing);
        let linked = rows[1].checkout.as_ref().unwrap();
        assert_eq!(linked.project, main.project);
        assert!(linked.linked && !linked.missing);
        assert_eq!(linked.branch.as_deref(), Some("fix/topic"));
        assert_eq!(rows[1].folder.as_deref(), nested.to_str());
        let submodule = rows[2].checkout.as_ref().unwrap();
        assert!(!submodule.linked);
        assert_eq!(submodule.project.root, module.to_str().unwrap());
        assert_eq!(submodule.branch, None);
        assert!(rows[3].checkout.is_none() && rows[4].checkout.is_none());

        fs::write(admin.join("HEAD"), "b".repeat(40)).unwrap();
        sessions(&ContentEnvironment::Host, &mut rows);
        assert_eq!(rows[1].checkout.as_ref().unwrap().branch, None);
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn windows_checkout_paths_keep_the_agent_namespace_without_starting_wsl() {
        let wsl = ContentEnvironment::Wsl {
            distribution: "Ubuntu".into(),
        };
        assert_eq!(
            repository(&wsl, Path::new(r"C:\code\app\.git")).as_deref(),
            Some("/mnt/c/code/app")
        );
        assert_eq!(
            repository(&wsl, Path::new(r"\\wsl.localhost\Ubuntu\home\me\app\.git")).as_deref(),
            Some("/home/me/app")
        );
        assert_eq!(
            normalized(&ContentEnvironment::Host, r"\\?\C:\repo").as_deref(),
            Some(r"C:\repo")
        );
        assert!(!local(Path::new(r"\\remote\share\app")));
    }
}
