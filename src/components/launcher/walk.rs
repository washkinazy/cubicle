use std::{
    ffi::{CStr, OsStr},
    fs,
    os::unix::ffi::OsStrExt,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::{
    fd::OwnedFd,
    fs::{self as unix, Dir, Mode, OFlags, ResolveFlags},
    io,
};

pub(super) struct Root {
    pub path: PathBuf,
    fd: OwnedFd,
    device: u64,
}

impl Root {
    pub fn open(path: &Path) -> Option<Self> {
        let fd = unix::open(path, directory_flags(), Mode::empty()).ok()?;
        let opened = unix::fstat(&fd).ok()?;
        let path = fs::canonicalize(path).ok()?;
        let named = fs::symlink_metadata(&path).ok()?;
        if opened.st_dev != named.dev() || opened.st_ino != named.ino() {
            return None;
        }
        Some(Self {
            path,
            device: named.dev(),
            fd,
        })
    }

    pub fn directory(&self, relative: &Path) -> io::Result<Dir> {
        let relative = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let fd = self.open_relative(relative, directory_flags())?;
        Dir::new(fd)
    }

    pub fn open_relative(&self, relative: &Path, flags: OFlags) -> io::Result<OwnedFd> {
        // Resolve a queued directory from the original root descriptor, even
        // if a parent was renamed or replaced between enumeration and opening.
        unix::openat2(
            &self.fd,
            relative,
            flags,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
    }

    pub fn local(&self, stat: &unix::Stat) -> bool {
        self.device == stat.st_dev
    }
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW
}

pub(super) fn visible_name(name: &CStr) -> Option<&OsStr> {
    let bytes = name.to_bytes();
    (!bytes.starts_with(b".")).then(|| OsStr::from_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn rejects_a_queued_directory_when_its_parent_becomes_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("parent/child")).unwrap();
        fs::create_dir(outside.path().join("child")).unwrap();
        let directory = Root::open(root.path()).unwrap();
        let queued = Path::new("parent/child");
        assert!(directory.directory(queued).is_ok());

        fs::rename(root.path().join("parent"), root.path().join("old")).unwrap();
        symlink(outside.path(), root.path().join("parent")).unwrap();
        assert!(directory.directory(queued).is_err());
    }
}
