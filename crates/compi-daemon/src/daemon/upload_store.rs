//! Remote terminal pastes share a content-addressed directory across daemon instances.
//! Cleanup runs under the store lock, before publishing a new path, never on pane close.
use super::upload_extension;
use crate::Result;
use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const KEEP_RECENT: Duration = Duration::from_secs(24 * 60 * 60);

struct Candidate {
    path: PathBuf,
    digest: [u8; 64],
    modified: SystemTime,
    bytes: u64,
}

pub(super) fn make_room(root: &Path, current: &Path, incoming: u64) -> Result<()> {
    reserve(root, current, incoming, MAX_FILES, MAX_BYTES)
}

fn reserve(
    root: &Path,
    current: &Path,
    incoming: u64,
    max_files: usize,
    max_bytes: u64,
) -> Result<()> {
    let cutoff = SystemTime::now() - KEEP_RECENT;
    let mut bytes = incoming;
    let mut files = 1;
    let mut candidates = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            if let Some(id) = name
                .strip_prefix(".upload-")
                .and_then(|s| s.strip_suffix(".part"))
                && let Some((pid, nonce)) = id.split_once('-')
                && [pid, nonce]
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && entry.path() != current
            {
                // A concurrent disconnect can remove the part between listing and opening.
                if let Err(error) = remove_abandoned(&entry.path(), cutoff)
                    && error.kind() != io::ErrorKind::NotFound
                {
                    return Err(error.into());
                }
            }
            continue;
        }
        let metadata = entry.metadata()?;
        if !metadata.is_file() {
            return Err("remote image storage contains an unexpected entry".into());
        }
        files += 1;
        bytes = bytes.saturating_add(metadata.len());
        let modified = metadata.modified()?;
        if modified < cutoff
            && let Some((digest, ext)) = name.split_once('.')
            && let Ok(digest) = <[u8; 64]>::try_from(digest.as_bytes())
            && digest
                .iter()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && upload_extension(&name).is_ok_and(|extension| extension == ext)
        {
            candidates.push(Candidate {
                path: entry.path(),
                digest,
                modified,
                bytes: metadata.len(),
            });
        }
    }
    if files <= max_files && bytes <= max_bytes {
        return Ok(());
    }
    if !candidates.is_empty() {
        exclude_saved(
            root.parent().ok_or("missing image data directory")?,
            &mut candidates,
        )?;
        candidates.sort_unstable_by_key(|item| item.modified);
    }
    // Don't discard anything if even evicting every eligible file couldn't admit this upload.
    for (index, item) in candidates.iter().enumerate() {
        bytes -= item.bytes;
        files -= 1;
        if files <= max_files && bytes <= max_bytes {
            for old in &candidates[..=index] {
                fs::remove_file(&old.path)?;
            }
            return Ok(());
        }
    }
    Err(format!("remote image storage is full ({max_bytes} bytes or {max_files} files); no room after keeping recent and saved images").into())
}

fn remove_abandoned(path: &Path, cutoff: SystemTime) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.modified()? >= cutoff {
        return Ok(());
    }
    let file = File::options().write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => fs::remove_file(path),
        Err(TryLockError::WouldBlock) => Ok(()),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Chat images travel inline, but a pasted path can appear in any saved message or file
/// reference. Digests survive JSON escaping, even in Windows paths and older thread formats.
fn exclude_saved(data: &Path, candidates: &mut Vec<Candidate>) -> io::Result<()> {
    // Bound the index by the size of the store, not the number of chat messages.
    let mut unused: HashSet<_> = candidates.iter().map(|item| item.digest).collect();
    let mut bytes = Vec::new();
    for directory in fs::read_dir(data)? {
        let directory = directory?;
        let name = directory.file_name();
        if (name != "threads" && !name.to_string_lossy().starts_with("threads-"))
            || !directory.file_type()?.is_dir()
        {
            continue;
        }
        for entry in fs::read_dir(directory.path())? {
            let entry = entry?;
            if !entry.file_type()?.is_file()
                || !entry.file_name().to_string_lossy().ends_with(".json")
            {
                continue;
            }
            bytes.clear();
            File::open(entry.path())?.read_to_end(&mut bytes)?;
            for token in bytes.split(|b| !b.is_ascii_hexdigit()) {
                if token.len() == 64 {
                    unused.remove(token);
                }
            }
        }
    }
    candidates.retain(|item| unused.contains(&item.digest));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{digest_hex, verify_image_file};
    use sha2::{Digest, Sha256};

    #[test]
    fn oldest_unused_uploads_make_room_without_losing_saved_recent_or_active_files() {
        let data = std::env::temp_dir().join(format!("compi-upload-test-{}", std::process::id()));
        let root = data.join("uploaded-images");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&root).unwrap();
        let age = |path: &Path, days| {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now() - KEEP_RECENT * days)
                .unwrap();
        };
        let image = |byte: u8, days| {
            let path = root.join(format!("{}.png", digest_hex(&Sha256::digest([byte]))));
            fs::write(&path, [byte]).unwrap();
            age(&path, days);
            path
        };
        let saved = image(1, 8);
        let threads = data.join("threads-another");
        fs::create_dir(&threads).unwrap();
        fs::write(
            threads.join("chat.json"),
            serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
        let reused = image(2, 7);
        verify_image_file(&reused, 1, &Sha256::digest([2]).into()).unwrap();
        let oldest = image(3, 6);
        let next = image(4, 5);
        let recent = image(5, 0);
        let other = root.join("user.png");
        fs::write(&other, b"x").unwrap();
        age(&other, 9);
        let part = root.join(".upload-a-1.part");
        let active = File::create(&part).unwrap();
        age(&part, 3);
        active.lock().unwrap();
        let current = root.join(".upload-b-2.part");
        reserve(&root, &current, 1, 7, 7).unwrap();
        assert!(part.exists() && oldest.exists());
        drop(active);
        reserve(&root, &current, 1, 6, 7).unwrap();
        assert!(!part.exists() && !oldest.exists() && next.exists());
        assert!(reserve(&root, &current, 3, 6, 6).is_err());
        assert!(next.exists());
        reserve(&root, &current, 2, 6, 6).unwrap();
        assert!(!next.exists());
        for path in [saved, reused, recent, other] {
            assert!(path.exists(), "{}", path.display());
        }
        fs::remove_dir_all(data).unwrap();
    }
}
