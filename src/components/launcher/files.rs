use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
};

use rustix::fs::{self as unix, AtFlags, FileType, OFlags};

use super::{
    RESULT_LIMIT, SearchBudget,
    walk::{Root, visible_name},
};

const MAX_DEPTH: u8 = 12;

#[derive(Clone, Debug)]
pub(super) struct FileHit {
    pub path: PathBuf,
    pub root: PathBuf,
    identity: (u64, u64),
}

pub(super) fn search(roots: &[PathBuf], query: &str, budget: &mut SearchBudget) -> Vec<FileHit> {
    let query = query.to_lowercase();
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let mut directories = VecDeque::new();
    let roots: Vec<_> = roots.iter().filter_map(|root| Root::open(root)).collect();
    for index in 0..roots.len() {
        directories.push_back((index, PathBuf::from("."), 0));
    }
    while let Some((root_index, relative, depth)) = directories.pop_front() {
        if !budget.take() {
            break;
        }
        let root = &roots[root_index];
        let Ok(mut directory) = root.directory(&relative) else {
            continue;
        };
        while let Some(entry) = directory.next() {
            if !budget.take() || results.len() >= RESULT_LIMIT {
                return results;
            }
            let Ok(entry) = entry else { continue };
            let Some(name) = visible_name(entry.file_name()) else {
                continue;
            };
            let Ok(fd) = directory.fd() else { break };
            let Ok(metadata) = unix::statat(fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
            else {
                continue;
            };
            let kind = FileType::from_raw_mode(metadata.st_mode);
            if !root.local(&metadata)
                || !matches!(kind, FileType::Directory | FileType::RegularFile)
            {
                continue;
            }
            let identity = (metadata.st_dev, metadata.st_ino);
            let path = if relative == Path::new(".") {
                PathBuf::from(name)
            } else {
                relative.join(name)
            };
            if kind == FileType::Directory && depth < MAX_DEPTH && seen.insert(identity) {
                directories.push_back((root_index, path.clone(), depth + 1));
            }
            if name.to_string_lossy().to_lowercase().contains(&query) {
                results.push(FileHit {
                    path: root.path.join(path),
                    root: root.path.clone(),
                    identity,
                });
            }
        }
    }
    results
}

pub(super) fn reopen(hit: &FileHit) -> Option<&Path> {
    // Re-resolve and compare the selected inode before invoking the file handler.
    let relative = hit.path.strip_prefix(&hit.root).ok()?;
    let root = Root::open(&hit.root)?;
    if root.path != hit.root {
        return None;
    }
    let fd = root
        .open_relative(relative, OFlags::PATH | OFlags::CLOEXEC)
        .ok()?;
    let info = unix::fstat(fd).ok()?;
    (matches!(
        FileType::from_raw_mode(info.st_mode),
        FileType::RegularFile | FileType::Directory
    ) && (info.st_dev, info.st_ino) == hit.identity)
        .then_some(&hit.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, sync::atomic::Ordering};

    #[test]
    fn search_excludes_hidden_and_symlink_paths_and_respects_cancel() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(root.path().join("visible-note.txt"), "").unwrap();
        fs::write(root.path().join(".hidden-note.txt"), "").unwrap();
        fs::write(outside.path().join("outside-note.txt"), "").unwrap();
        symlink(outside.path(), root.path().join("linked-directory")).unwrap();
        let hits = search(&[root.path().into()], "note", &mut SearchBudget::new());
        assert_eq!(hits.len(), 1);
        assert!(hits[0].path.ends_with("visible-note.txt"));
        assert!(reopen(&hits[0]).is_some());
        fs::remove_file(&hits[0].path).unwrap();
        symlink(outside.path().join("outside-note.txt"), &hits[0].path).unwrap();
        assert!(reopen(&hits[0]).is_none());

        let mut budget = SearchBudget::new();
        budget.cancelled.store(true, Ordering::Relaxed);
        assert!(search(&[root.path().into()], "note", &mut budget).is_empty());
    }
}
