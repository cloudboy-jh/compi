use crate::Result;
use std::fs;
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MAX_PATH_BYTES: usize = 4096;
const MAX_DIRECTORY_ENTRIES: usize = 4096;
const MAX_SEARCH_ENTRIES: usize = 20_000;
const MAX_SEARCH_RESULTS: usize = 256;
const MAX_SEARCH_DEPTH: usize = 8;
const MAX_QUERY_BYTES: usize = 256;
const MAX_SCAN_TIME: Duration = Duration::from_secs(5);
const MAX_REPLY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_directory: bool,
    pub online_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEntry {
    pub path: String,
    pub is_directory: bool,
}

/// A folder or file resolved to the path this host opens, keeping the requested path for
/// messages and WSL symlink resolution.
pub(crate) struct Root {
    pub(crate) host: PathBuf,
    pub(crate) shell: String,
    /// The WSL distribution whose share holds `host`; `None` for native Windows paths.
    #[cfg(windows)]
    pub(crate) distribution: Option<String>,
}

struct ScannedEntry {
    name: String,
    is_directory: bool,
    /// A symbolic link or junction: listed as what it points at, never searched through,
    /// so a link to an ancestor cannot loop a walk.
    linked: bool,
    online_only: bool,
}

/// List immediate children of an absolute path in the terminal's path namespace.
/// On Windows, the path is a WSL path and `distribution` selects its WSL2 share.
pub fn list_directory(path: &str, distribution: Option<&str>) -> Result<Vec<DirectoryEntry>> {
    list_root(resolve_root(path, distribution)?)
}

/// List immediate children of a resolved folder, directories first.
pub(crate) fn list_root(root: Root) -> Result<Vec<DirectoryEntry>> {
    #[cfg(windows)]
    let mut root = root;
    let mut count = 0;
    let entries = scan_directory(
        #[cfg(windows)]
        &mut root.host,
        #[cfg(not(windows))]
        root.host.as_path(),
        &root.shell,
        #[cfg(windows)]
        root.distribution.as_deref(),
        Instant::now(),
        &mut count,
        MAX_DIRECTORY_ENTRIES,
        false,
    )?;
    let mut bytes = 0;
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        // JSON can escape one byte into six characters (for example, a control byte).
        bytes += entry.name.len() * 6 + 96;
        if bytes > MAX_REPLY_BYTES {
            return Err(format!(
                "directory listing for {:?} exceeds its size limit",
                root.shell
            )
            .into());
        }
        result.push(DirectoryEntry {
            name: entry.name,
            is_directory: entry.is_directory,
            online_only: entry.online_only,
        });
    }
    Ok(result)
}

/// Search descendant names and root-relative paths, including hidden entries.
/// The bounded result contains absolute terminal-native paths, never host UNC paths.
pub fn search_files(
    root: &str,
    distribution: Option<&str>,
    query: &str,
) -> Result<Vec<SearchEntry>> {
    search_root(resolve_root(root, distribution)?, query)
}

/// `list_directory` for a folder on the Windows host itself, such as `C:\folder`.
#[cfg(windows)]
pub fn list_host_directory(path: &str) -> Result<Vec<DirectoryEntry>> {
    list_root(resolve_host_root(path)?)
}

/// `search_files` under a folder on the Windows host itself; results are Windows paths.
#[cfg(windows)]
pub fn search_host_files(root: &str, query: &str) -> Result<Vec<SearchEntry>> {
    search_root(resolve_host_root(root)?, query)
}

fn search_root(root: Root, query: &str) -> Result<Vec<SearchEntry>> {
    if query.is_empty() || query.len() > MAX_QUERY_BYTES || query.contains('\0') {
        return Err("search query must contain 1–256 bytes and no NUL".into());
    }
    #[cfg(windows)]
    let separator = if root.distribution.is_none() {
        '\\'
    } else {
        '/'
    };
    #[cfg(not(windows))]
    let separator = '/';
    let needle = query.to_lowercase();
    let started = Instant::now();
    let mut count = 0;
    let mut matches = Vec::new();
    let mut result_bytes = 0;
    let mut pending = vec![(root.host, root.shell, String::new(), 0_usize)];

    while let Some((host, shell, relative, depth)) = pending.pop() {
        #[cfg(windows)]
        let mut host = host;
        let entries = scan_directory(
            #[cfg(windows)]
            &mut host,
            #[cfg(not(windows))]
            host.as_path(),
            &shell,
            #[cfg(windows)]
            root.distribution.as_deref(),
            started,
            &mut count,
            MAX_SEARCH_ENTRIES,
            depth > 0,
        )?;
        let mut children = Vec::new();
        for entry in entries {
            if entry.is_directory && entry.name == ".git" {
                continue;
            }
            let relative_path = if relative.is_empty() {
                entry.name.clone()
            } else {
                format!("{relative}/{}", entry.name)
            };
            let found = relative_path.to_lowercase().contains(&needle);
            if !found && !(entry.is_directory && depth < MAX_SEARCH_DEPTH) {
                continue;
            }
            let shell_path = if shell.ends_with(separator) {
                format!("{shell}{name}", name = entry.name)
            } else {
                format!("{shell}{separator}{name}", name = entry.name)
            };
            if shell_path.len() > MAX_PATH_BYTES {
                continue;
            }
            if found {
                result_bytes += shell_path.len() * 6 + 96;
                if result_bytes > MAX_REPLY_BYTES {
                    return Ok(matches);
                }
                matches.push(SearchEntry {
                    path: shell_path.clone(),
                    is_directory: entry.is_directory,
                });
                if matches.len() == MAX_SEARCH_RESULTS {
                    return Ok(matches);
                }
            }
            if entry.is_directory && !entry.linked && depth < MAX_SEARCH_DEPTH && !found {
                children.push((host.join(&entry.name), shell_path, relative_path, depth + 1));
            }
        }
        pending.extend(children.into_iter().rev());
    }
    Ok(matches)
}

/// The files below `root` as root-relative, `/`-separated paths, leaving out folders named
/// in `skip`, within the search limits: `MAX_SEARCH_ENTRIES` entries read, folders up to
/// `MAX_SEARCH_DEPTH` deep and `MAX_SCAN_TIME`. A limit stops the walk with what it read;
/// unreadable folders are passed over. `found` gets each file as it is read.
pub(crate) fn walk_files(root: Root, skip: &[&str], found: &mut dyn FnMut(String)) {
    let started = Instant::now();
    let mut count = 0;
    let mut pending = vec![(root.host, root.shell, String::new(), 0_usize)];
    while let Some((host, shell, relative, depth)) = pending.pop() {
        #[cfg(windows)]
        let mut host = host;
        let entries = match scan_directory(
            #[cfg(windows)]
            &mut host,
            #[cfg(not(windows))]
            host.as_path(),
            &shell,
            #[cfg(windows)]
            root.distribution.as_deref(),
            started,
            &mut count,
            MAX_SEARCH_ENTRIES,
            depth > 0,
        ) {
            Ok(entries) => entries,
            Err(_) if count > MAX_SEARCH_ENTRIES || started.elapsed() >= MAX_SCAN_TIME => return,
            Err(_) => continue,
        };
        let mut children = Vec::new();
        for entry in entries {
            let relative_path = if relative.is_empty() {
                entry.name.clone()
            } else {
                format!("{relative}/{}", entry.name)
            };
            if !entry.is_directory {
                found(relative_path);
            } else if depth < MAX_SEARCH_DEPTH
                && !entry.linked
                && !skip.contains(&entry.name.as_str())
            {
                let shell_path = format!("{}/{}", shell.trim_end_matches('/'), entry.name);
                children.push((host.join(&entry.name), shell_path, relative_path, depth + 1));
            }
        }
        pending.extend(children.into_iter().rev());
    }
}

fn scan_directory(
    #[cfg(windows)] host: &mut PathBuf,
    #[cfg(not(windows))] host: &std::path::Path,
    shell: &str,
    #[cfg(windows)] distribution: Option<&str>,
    started: Instant,
    count: &mut usize,
    max_entries: usize,
    skip_unreadable: bool,
) -> Result<Vec<ScannedEntry>> {
    check_time(started)?;
    #[cfg(windows)]
    let directory = match (fs::read_dir(host.as_path()), distribution) {
        // A search skips unreadable descendants without starting WSL for each one.
        (Err(error), Some(distribution))
            if needs_wsl_resolution(&error)
                && !(skip_unreadable && error.kind() == std::io::ErrorKind::PermissionDenied) =>
        {
            // Resolve only failed listings, keeping ordinary directories on the share.
            *host = compi_protocol::wsl::windows_path_for_wsl(shell, distribution)?;
            fs::read_dir(host.as_path())
        }
        (directory, _) => directory,
    };
    #[cfg(not(windows))]
    let directory = fs::read_dir(host);
    let directory = match directory {
        Ok(directory) => directory,
        Err(error)
            if skip_unreadable
                && matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                ) =>
        {
            return Ok(Vec::new());
        }
        Err(error) => return Err(format!("cannot open directory {shell:?}: {error}").into()),
    };
    let mut entries = Vec::new();
    for item in directory {
        check_time(started)?;
        *count += 1;
        if *count > max_entries || entries.len() >= MAX_DIRECTORY_ENTRIES {
            return Err(format!("too many entries while reading {shell:?}").into());
        }
        let item = item.map_err(|error| format!("cannot read directory {shell:?}: {error}"))?;
        let Some(name) = item.file_name().into_string().ok() else {
            // Names not representable in protocol UTF-8 cannot be opened by the client.
            continue;
        };
        let file_type = item
            .file_type()
            .map_err(|error| format!("cannot inspect {shell:?}/{name}: {error}"))?;
        let linked = file_type.is_symlink();
        // A link is the folder it points at; a broken one stays a file.
        let is_directory = if linked {
            fs::metadata(item.path()).is_ok_and(|metadata| metadata.is_dir())
        } else {
            file_type.is_dir()
        };
        entries.push(ScannedEntry {
            online_only: online_only(&item),
            name,
            is_directory,
            linked,
        });
    }
    entries.sort_unstable_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

fn check_time(started: Instant) -> Result<()> {
    if started.elapsed() >= MAX_SCAN_TIME {
        return Err("directory scan exceeded its time limit".into());
    }
    Ok(())
}

/// Whether a cloud file provider (OneDrive's Files On-Demand) holds only a placeholder
/// for `item`, so reading it downloads it. Windows reads the attributes with the listing.
#[cfg(windows)]
fn online_only(item: &fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    };
    item.metadata().is_ok_and(|metadata| {
        metadata.file_attributes()
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0)
            != 0
    })
}

#[cfg(not(windows))]
fn online_only(_item: &fs::DirEntry) -> bool {
    false
}

/// Whether a failed access through the WSL share may succeed on the path WSL resolves.
/// Windows cannot follow a Linux symlink on the share (a link into a mounted drive reads as
/// a file and its descendants as missing), and the share denies access to drive mounts such
/// as `/mnt/c`, which `wslpath` maps to native Windows paths.
#[cfg(windows)]
pub(crate) fn needs_wsl_resolution(error: &std::io::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DIRECTORY, ERROR_PATH_NOT_FOUND};
    matches!(error.raw_os_error(), Some(code)
        if [ERROR_ACCESS_DENIED, ERROR_DIRECTORY, ERROR_PATH_NOT_FOUND]
            .iter()
            .any(|known| code == known.0 as i32))
}

fn validate_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.contains('\0')
        || !path.starts_with('/')
    {
        return Err("path must be an absolute Unix path (up to 4096 bytes) without NUL".into());
    }
    Ok(())
}

/// Resolve an absolute path in the terminal's path namespace: the host's own on Unix,
/// and on Windows a WSL path inside `distribution` (or the default distribution).
#[cfg(unix)]
pub(crate) fn resolve_root(path: &str, distribution: Option<&str>) -> Result<Root> {
    validate_path(path)?;
    if distribution.is_some() {
        return Err("WSL distribution is not supported on this host".into());
    }
    Ok(Root {
        host: PathBuf::from(path),
        shell: match path.trim_end_matches('/') {
            "" => "/".to_owned(),
            trimmed => trimmed.to_owned(),
        },
    })
}

#[cfg(windows)]
pub(crate) fn resolve_root(path: &str, distribution: Option<&str>) -> Result<Root> {
    let segments = wsl_segments(path)?;
    let name = wsl_directory_distribution(distribution)?;
    let mut host = PathBuf::from(r"\\wsl.localhost");
    host.push(&name);
    for segment in &segments {
        host.push(segment);
    }
    let shell = if segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", segments.join("/"))
    };
    Ok(Root {
        host,
        shell,
        distribution: Some(name),
    })
}

#[cfg(windows)]
pub(crate) fn wsl_directory_distribution(distribution: Option<&str>) -> Result<String> {
    // Explicit distributions are attached to the surface; their WSL2 status
    // need only be checked once. Never cache the default: it can change while
    // this daemon has terminals belonging to different distributions.
    static SELECTED: LazyLock<Mutex<std::collections::HashSet<String>>> =
        LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));
    if let Some(name) = distribution {
        validate_distribution(name)?;
        let mut selected = SELECTED
            .lock()
            .map_err(|_| "WSL distribution cache lock was poisoned")?;
        if !selected.contains(name) {
            compi_protocol::wsl::directory_distribution(Some(name))?;
            selected.insert(name.to_owned());
        }
        Ok(name.to_owned())
    } else {
        // The native registry lookup avoids a WSL CLI process on the common path.
        let name = compi_protocol::wsl::directory_distribution(None)?;
        validate_distribution(&name)?;
        Ok(name)
    }
}

/// Resolve an absolute native Windows path: a drive path such as `C:\folder` or a UNC share.
/// Verbatim (`\\?\`) and device (`\\.\`) paths are not folders a user browses.
#[cfg(windows)]
pub(crate) fn resolve_host_root(path: &str) -> Result<Root> {
    use std::path::{Component, Prefix};
    let host = PathBuf::from(path);
    let mut components = host.components();
    let absolute = matches!(
        components.next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(..))
    ) && components.next() == Some(Component::RootDir);
    if !absolute || path.len() > MAX_PATH_BYTES || path.contains('\0') {
        return Err(
            "path must be an absolute Windows path such as C:\\folder (up to 4096 bytes) without NUL"
                .into(),
        );
    }
    Ok(Root {
        host,
        shell: path.to_owned(),
        distribution: None,
    })
}

#[cfg(windows)]
fn wsl_segments(path: &str) -> Result<Vec<&str>> {
    validate_path(path)?;
    let mut segments = Vec::new();
    for segment in path.split('/').filter(|part| !part.is_empty()) {
        if segment == ".."
            || segment.chars().any(|c| {
                matches!(c, '\\' | ':' | '*' | '?' | '<' | '>' | '|' | '"') || c.is_control()
            })
            || segment.ends_with(' ')
            || (segment.ends_with('.') && segment != ".")
        {
            return Err(
                "directory path contains a segment unsafe for WSL filesystem access".into(),
            );
        }
        if segment != "." {
            segments.push(segment);
        }
    }
    Ok(segments)
}

#[cfg(windows)]
fn validate_distribution(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name == "."
        || name == ".."
        || name.ends_with(' ')
        || name.ends_with('.')
        || name.chars().any(|c| {
            matches!(c, '/' | '\\' | ':' | '*' | '?' | '<' | '>' | '|' | '\"') || c.is_control()
        })
    {
        return Err("invalid WSL distribution name".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_paths_and_queries() {
        assert!(list_directory("relative/path", None).is_err());
        assert!(list_directory("/bad\0path", None).is_err());
        assert!(search_files("/", None, "").is_err());
        assert!(search_files("/", None, "bad\0query").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unsafe_wsl_share_and_path_segments() {
        for invalid in [
            "",
            "..",
            "Ubuntu\\evil",
            "Ubuntu/evil",
            "Ubuntu:",
            "Ubuntu.",
        ] {
            assert!(validate_distribution(invalid).is_err(), "{invalid:?}");
        }
        assert!(validate_distribution("Ubuntu Dev-π").is_ok());
        for invalid in [
            "/../etc",
            "/home\\user",
            "/foo:bar",
            "/name.",
            "/quote\"name",
        ] {
            assert!(wsl_segments(invalid).is_err(), "{invalid:?}");
        }
        assert_eq!(
            wsl_segments("//home/./π folder").unwrap(),
            ["home", "π folder"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn lists_hidden_names_directories_first_and_searches_relative_paths() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "compi-tree-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        fs::create_dir(root.join("π folder")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".hidden"), b"").unwrap();
        fs::write(root.join("a file"), b"").unwrap();
        fs::write(root.join("π folder").join("Nested.txt"), b"").unwrap();
        fs::write(root.join(".git").join("Nested.txt"), b"").unwrap();
        let path = root.to_str().unwrap();
        assert_eq!(
            list_directory(path, None).unwrap(),
            vec![
                DirectoryEntry {
                    name: ".git".into(),
                    is_directory: true,
                    online_only: false,
                },
                DirectoryEntry {
                    name: "π folder".into(),
                    is_directory: true,
                    online_only: false,
                },
                DirectoryEntry {
                    name: ".hidden".into(),
                    is_directory: false,
                    online_only: false,
                },
                DirectoryEntry {
                    name: "a file".into(),
                    is_directory: false,
                    online_only: false,
                },
            ]
        );
        assert_eq!(
            search_files(path, None, "Π FOLDER/NESTED").unwrap(),
            vec![SearchEntry {
                path: format!("{path}/π folder/Nested.txt"),
                is_directory: false,
            }]
        );
        assert_eq!(
            search_files(path, None, "π folder").unwrap(),
            vec![SearchEntry {
                path: format!("{path}/π folder"),
                is_directory: true,
            }]
        );
        assert!(search_files(path, None, ".git/Nested").unwrap().is_empty());
        assert!(
            list_directory(&format!("{path}/missing"), None)
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        assert!(list_directory(path, Some("Ubuntu")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_folder_lists_as_a_folder_without_looping_a_search() {
        let root = std::env::temp_dir().join(format!("compi-tree-links-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real").join("inside.txt"), b"").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("linked")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("real").join("up")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), root.join("broken")).unwrap();
        let path = root.to_str().unwrap();
        let listed: Vec<(String, bool)> = list_directory(path, None)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.name, entry.is_directory))
            .collect();
        assert_eq!(
            listed,
            [
                (String::from("linked"), true),
                (String::from("real"), true),
                (String::from("broken"), false),
            ]
        );
        // The link back up to the root is not followed, so each file is found once.
        assert_eq!(
            search_files(path, None, "inside").unwrap(),
            vec![SearchEntry {
                path: format!("{path}/real/inside.txt"),
                is_directory: false,
            }]
        );
    }
}
