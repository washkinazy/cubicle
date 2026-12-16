use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io::{self, Read},
    mem::MaybeUninit,
    os::unix::ffi::OsStrExt,
    path::Path,
    time::Duration,
};

use iced::{futures::SinkExt, stream};
use rustix::{
    fs::{self as unix, Mode, OFlags, inotify},
    io::Errno,
};
use tokio::io::unix::AsyncFd;

use crate::local_fd;

use super::{Clock, Theme};

pub(super) const MAX_CONFIG_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct LiveConfig {
    pub theme: Theme,
    pub clock: Clock,
    pub bar_padding: u16,
    pub bar_spacing: u32,
}

pub(super) fn read_source(path: &Path, follow: bool) -> io::Result<Option<(String, Metadata)>> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    let file = match unix::open(path, flags, Mode::empty()).map_err(io::Error::from) {
        Ok(fd) => File::from(fd),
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
        match unix::fgetxattr_query(&file, "system.posix_acl_access") {
            Ok(_) => {
                return Err(io::Error::other(
                    "edit configurations with a POSIX access ACL by hand",
                ));
            }
            Err(Errno::NODATA | Errno::NOTSUP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut source = String::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut source)?;
    if source.len() > MAX_CONFIG_BYTES {
        return Err(io::Error::other("configuration exceeds 256 KiB"));
    }
    Ok(Some((source, metadata)))
}

fn read(path: &Path) -> Result<Option<LiveConfig>, String> {
    let Some((source, _)) = read_source(path, true).map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    let config = super::parse(&source).map_err(|_| "configuration failed validation")?;
    Ok(Some(LiveConfig {
        theme: config.theme,
        clock: config.clock,
        bar_padding: config.bar.padding,
        bar_spacing: config.bar.spacing,
    }))
}

pub(crate) fn stream(
    path: &Path,
) -> impl iced::futures::Stream<Item = Result<Option<LiveConfig>, String>> + use<> {
    stream_with(path, read)
}

pub(super) fn stream_with<T: Send + 'static>(
    path: &Path,
    read: fn(&Path) -> Result<T, String>,
) -> impl iced::futures::Stream<Item = Result<T, String>> + use<T> {
    let path = path.to_path_buf();
    stream::channel(1, async move |mut output| {
        loop {
            let watched = Watch::new(&path);
            let read_path = path.clone();
            let configuration = tokio::task::spawn_blocking(move || read(&read_path))
                .await
                .unwrap_or_else(|_| Err("configuration reload task stopped".into()));
            if output.send(configuration).await.is_err() {
                return;
            }
            let result = match watched {
                Ok(watched) => watched.changed().await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                let _ = output
                    .send(Err(format!("configuration watch unavailable: {error}")))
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
    use std::{fs, io::Write};

    use iced::futures::StreamExt;

    use super::*;

    #[tokio::test]
    async fn reports_invalid_edits_and_recovers_on_atomic_replacement() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, "[clock]\nshow_seconds = false\n").unwrap();
        let mut events = std::pin::pin!(stream(&path));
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
