use std::{
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
    time::Duration,
};

use iced::{futures::SinkExt, stream};
use rustix::{
    fs::{self as unix, FlockOperation, Mode, OFlags, inotify},
    io::Errno,
};
use tokio::io::unix::AsyncFd;

use crate::{
    config::{self, Config},
    local_fd,
};

pub(super) const MAX_CONFIG_BYTES: usize = 256 * 1024;
const POSIX_ACL_ACCESS: &str = "system.posix_acl_access";

fn open_read(path: &Path, follow: bool) -> io::Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    Ok(unix::open(path, flags, Mode::empty())
        .map_err(io::Error::from)?
        .into())
}

fn read_file(path: &Path, follow: bool) -> io::Result<Option<(String, Metadata)>> {
    let file = match open_read(path, follow) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES as u64 {
        return Err(io::Error::other(
            "expected a regular TOML file of at most 256 KiB",
        ));
    }
    if !follow {
        match unix::fgetxattr_query(&file, POSIX_ACL_ACCESS) {
            Ok(_) => {
                return Err(io::Error::other(
                    "configuration has a POSIX access ACL; edit it with your usual editor",
                ));
            }
            Err(Errno::NODATA | Errno::NOTSUP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut input = String::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut input)?;
    if input.len() > MAX_CONFIG_BYTES {
        return Err(io::Error::other("configuration exceeds 256 KiB"));
    }
    Ok(Some((input, metadata)))
}

pub(super) fn read(path: &Path) -> Result<Option<String>, String> {
    read_file(path, true)
        .map(|file| file.map(|(text, _)| text))
        .map_err(|error| format!("Could not read configuration: {error}"))
}

pub(super) fn validate(input: &str) -> Result<Config, String> {
    if input.len() > MAX_CONFIG_BYTES {
        return Err("Configuration exceeds 256 KiB.".into());
    }
    config::parse(input).map_err(|error| error.to_string())
}

pub(super) fn save(path: &Path, previous: Option<&str>, draft: &str) -> Result<Config, String> {
    let config = validate(draft)?;
    save_validated(path, previous, draft)
        .map_err(|error| format!("Could not save configuration: {error}"))?;
    Ok(config)
}

fn save_validated(path: &Path, previous: Option<&str>, draft: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing filename"))?;
    fs::create_dir_all(parent)?;

    let mut lock_name = name.to_os_string();
    lock_name.push(".lock");
    let lock = unix::open(
        parent.join(lock_name),
        OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )?;
    let lock = File::from(lock);
    let lock_metadata = lock.metadata()?;
    let user = rustix::process::geteuid();
    if !lock_metadata.is_file()
        || lock_metadata.uid() != user.as_raw()
        || lock_metadata.nlink() != 1
    {
        return Err(io::Error::other(
            "expected a regular lock file owned by this user",
        ));
    }
    unix::flock(&lock, FlockOperation::NonBlockingLockExclusive)?;

    let existing = read_file(path, false).map_err(|error| {
        if error.raw_os_error() == Some(Errno::LOOP.raw_os_error()) {
            io::Error::other("configuration is a symbolic link; edit its target instead")
        } else {
            error
        }
    })?;
    compare(previous, &existing)?;

    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    // A directory default ACL can be inherited even though the temporary
    // file starts at mode 0600. Remove it before restoring an older mode.
    match unix::fremovexattr(pending.as_file(), POSIX_ACL_ACCESS) {
        Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => {}
        Err(error) => return Err(error.into()),
    }
    pending.write_all(draft.as_bytes())?;
    if let Some((_, metadata)) = &existing {
        if metadata.uid() != user.as_raw() || metadata.nlink() != 1 {
            return Err(io::Error::other(
                "expected a file owned by this user with one link",
            ));
        }
        if metadata.gid() != pending.as_file().metadata()?.gid() {
            unix::fchown(
                pending.as_file(),
                None,
                Some(rustix::process::Gid::from_raw(metadata.gid())),
            )?;
        }
        pending
            .as_file()
            .set_permissions(fs::Permissions::from_mode(metadata.mode() & 0o777))?;
    }
    pending.as_file().sync_all()?;

    if let Some((_, before)) = &existing {
        let latest = read_file(path, false)?;
        compare(previous, &latest)?;
        if latest.as_ref().is_none_or(|(_, latest)| {
            (
                latest.dev(),
                latest.ino(),
                latest.mode(),
                latest.uid(),
                latest.gid(),
                latest.nlink(),
                latest.ctime(),
                latest.ctime_nsec(),
            ) != (
                before.dev(),
                before.ino(),
                before.mode(),
                before.uid(),
                before.gid(),
                before.nlink(),
                before.ctime(),
                before.ctime_nsec(),
            )
        }) {
            return Err(conflict());
        }
        pending.persist(path).map_err(|error| error.error)?;
    } else {
        pending.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                error.error
            }
        })?;
    }
    Ok(())
}

fn compare(previous: Option<&str>, current: &Option<(String, Metadata)>) -> io::Result<()> {
    if previous != current.as_ref().map(|(text, _)| text.as_str()) {
        Err(conflict())
    } else {
        Ok(())
    }
}

fn conflict() -> io::Error {
    io::Error::other(
        "configuration changed on disk. Copy your draft or reload the file and reapply your edits",
    )
}

pub(super) fn watch(
    path: &Path,
) -> impl iced::futures::Stream<Item = Result<Option<Config>, String>> + use<> {
    let path = path.to_path_buf();
    stream::channel(1, async move |mut output| {
        loop {
            let watched = Watch::new(&path);
            let configuration = super::worker({
                let path = path.clone();
                move || read(&path).and_then(|source| source.as_deref().map(validate).transpose())
            })
            .await;
            if output.send(configuration).await.is_err() {
                return;
            }
            let result = match watched {
                Ok(watched) => watched.changed().await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                let _ = output
                    .send(Err(format!("Configuration watch unavailable: {error}")))
                    .await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
}

struct Watch {
    fd: AsyncFd<rustix::fd::OwnedFd>,
    directory: i32,
    next: std::ffi::OsString,
}

impl Watch {
    fn new(path: &Path) -> io::Result<Self> {
        let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let flags = inotify::WatchFlags::CREATE
            | inotify::WatchFlags::DELETE
            | inotify::WatchFlags::MOVED_TO
            | inotify::WatchFlags::MOVED_FROM
            | inotify::WatchFlags::MOVE_SELF
            | inotify::WatchFlags::DELETE_SELF
            | inotify::WatchFlags::CLOSE_WRITE
            | inotify::WatchFlags::ATTRIB;
        let mut next = path
            .file_name()
            .ok_or_else(|| io::Error::other("missing filename"))?;
        let mut parent = path
            .parent()
            .ok_or_else(|| io::Error::other("missing directory"))?;
        let directory = loop {
            match inotify::add_watch(&fd, parent, flags | inotify::WatchFlags::ONLYDIR) {
                Ok(directory) => break directory,
                Err(Errno::NOENT) => {
                    next = parent
                        .file_name()
                        .ok_or_else(|| io::Error::other("missing directory"))?;
                    parent = parent
                        .parent()
                        .ok_or_else(|| io::Error::other("missing directory"))?;
                }
                Err(error) => return Err(error.into()),
            }
        };
        // Also follow the target inode so edits through an existing symbolic link are observed.
        let _ = inotify::add_watch(
            &fd,
            path,
            inotify::WatchFlags::CLOSE_WRITE
                | inotify::WatchFlags::ATTRIB
                | inotify::WatchFlags::MOVE_SELF
                | inotify::WatchFlags::DELETE_SELF,
        );
        Ok(Self {
            fd: local_fd::register(fd, tokio::io::Interest::READABLE)?,
            directory,
            next: next.into(),
        })
    }

    async fn changed(&self) -> io::Result<()> {
        self.fd
            .async_io(tokio::io::Interest::READABLE, |fd| {
                let mut buffer = [MaybeUninit::uninit(); 4096];
                let mut events = inotify::Reader::new(fd, &mut buffer);
                for _ in 0..128 {
                    let event = events.next()?;
                    if event.wd() != self.directory
                        || event
                            .file_name()
                            .is_none_or(|name| OsStr::from_bytes(name.to_bytes()) == self.next)
                    {
                        return Ok(());
                    }
                }
                // Rescan after a burst of unrelated events instead of monopolizing the runtime.
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use iced::futures::StreamExt;

    use super::*;

    #[test]
    fn settings_save_is_atomic_and_detects_stale_or_invalid_drafts() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        let original = "# original comment\n[clock]\nshow_seconds = false\n";
        let changed = "# original comment\n[clock]\nshow_seconds = true\n";
        save(&path, None, original).unwrap();
        let original_file = File::open(&path).unwrap();
        assert_eq!(original_file.metadata().unwrap().mode() & 0o777, 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

        assert!(
            save(&path, None, changed)
                .unwrap_err()
                .contains("changed on disk")
        );
        assert!(save(&path, Some(original), "[clock").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let result = save(&path, Some(original), changed).unwrap();
        assert!(result.clock.show_seconds);
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        let mut original_contents = String::new();
        (&original_file)
            .read_to_string(&mut original_contents)
            .unwrap();
        assert_eq!(original_contents, original);

        let external = "# external edit\n";
        fs::write(&path, external).unwrap();
        assert!(
            save(&path, Some(changed), original)
                .unwrap_err()
                .contains("changed on disk")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), external);

        let symlink_path = folder.path().join("link.toml");
        symlink(&path, &symlink_path).unwrap();
        assert_eq!(read(&symlink_path).unwrap().as_deref(), Some(external));
        assert!(
            save(&symlink_path, Some(external), original)
                .unwrap_err()
                .contains("symbolic link")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
    }

    #[test]
    fn settings_save_refuses_existing_acls_and_strips_inherited_acls() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("protected.toml");
        let other_path = folder.path().join("replace.toml");
        let new_path = folder.path().join("new.toml");
        let original = "# before\n";
        let update = "# after\n";
        for path in [&path, &other_path] {
            fs::write(path, original).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
        }

        // A user namespace may map only our UID. A named entry for that UID
        // still creates an extended ACL and works in both test environments.
        let named_user = rustix::process::geteuid().as_raw();
        let entries = [
            (0x01_u16, 6_u16, u32::MAX), // ACL_USER_OBJ
            (0x02, 4, named_user),       // ACL_USER
            (0x04, 0, u32::MAX),         // ACL_GROUP_OBJ
            (0x10, 4, u32::MAX),         // ACL_MASK
            (0x20, 0, u32::MAX),         // ACL_OTHER
        ];
        let mut acl = 2_u32.to_le_bytes().to_vec(); // POSIX ACL xattr version
        for (tag, mask, id) in entries {
            acl.extend(tag.to_le_bytes());
            acl.extend(mask.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        let protected = File::open(&path).unwrap();
        match unix::fsetxattr(
            &protected,
            POSIX_ACL_ACCESS,
            &acl,
            unix::XattrFlags::empty(),
        ) {
            Ok(()) => {}
            Err(Errno::NOTSUP) => return, // Some test filesystems do not implement POSIX ACLs.
            Err(error) => panic!("could not create ACL fixture: {error}"),
        }
        assert!(
            save(&path, Some(original), update)
                .unwrap_err()
                .contains("POSIX access ACL")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(
            unix::fgetxattr_query(File::open(&path).unwrap(), POSIX_ACL_ACCESS).unwrap(),
            acl.len()
        );

        unix::fsetxattr(
            File::open(folder.path()).unwrap(),
            "system.posix_acl_default",
            &acl,
            unix::XattrFlags::empty(),
        )
        .unwrap();
        save(&other_path, Some(original), update).unwrap();
        save(&new_path, None, update).unwrap();
        for (path, mode) in [(other_path, 0o640), (new_path, 0o600)] {
            assert_eq!(fs::read_to_string(&path).unwrap(), update);
            let file = File::open(&path).unwrap();
            assert_eq!(file.metadata().unwrap().mode() & 0o777, mode);
            assert_eq!(
                unix::fgetxattr_query(&file, POSIX_ACL_ACCESS),
                Err(Errno::NODATA)
            );
        }
    }

    #[tokio::test]
    async fn settings_watcher_reports_invalid_edits_and_recovers_on_atomic_replacement() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, "[clock]\nshow_seconds = false\n").unwrap();
        let mut events = std::pin::pin!(watch(&path));
        assert!(
            !tokio::time::timeout(Duration::from_secs(3), events.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .unwrap()
                .clock
                .show_seconds
        );

        fs::write(&path, "[clock\n").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), events.next())
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );

        let mut replacement = tempfile::NamedTempFile::new_in(folder.path()).unwrap();
        replacement
            .write_all(b"[clock]\nshow_seconds = true\n")
            .unwrap();
        replacement.persist(&path).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), events.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .unwrap()
                .clock
                .show_seconds
        );
    }
}
