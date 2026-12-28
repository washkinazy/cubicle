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

use super::{BarBorder, BarTray, Clock, Theme, presets, read_main};

pub(super) const MAX_CONFIG_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct LiveConfig {
    pub theme: Theme,
    pub clock: Clock,
    pub bar_padding: u16,
    pub bar_spacing: u32,
    pub bar_border: BarBorder,
    pub bar_tray: BarTray,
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
            "expected a regular YAML file of at most 256 KiB",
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

pub(crate) fn stream(
    path: &Path,
) -> impl iced::futures::Stream<Item = Result<Option<LiveConfig>, String>> + use<> {
    let path = path.to_path_buf();
    stream::channel(1, async move |mut output| {
        loop {
            // The selected-file watch follows a symlinked themes directory.
            // Also watch its name beside the main config for replacements.
            let watched = Watch::new(&path, Some(OsStr::new(presets::DIRECTORY)));
            let (configuration, theme_watch) = read_live(&path).await;
            if output.send(configuration).await.is_err() {
                return;
            }
            let theme_watch = match theme_watch {
                Ok(watched) => watched,
                Err(error) => {
                    if output
                        .send(Err(format!("theme watch unavailable: {error}")))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    None
                }
            };
            let result = match (watched, theme_watch) {
                (Ok(watched), Some(theme)) => tokio::select! {
                    result = watched.changed() => result,
                    result = theme.changed() => result,
                },
                (Ok(watched), None) => watched.changed().await,
                (Err(error), _) => Err(error),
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

async fn read_live(
    path: &Path,
) -> (
    Result<Option<LiveConfig>, String>,
    io::Result<Option<Watch>>,
) {
    let read_path = path.to_path_buf();
    let config = tokio::task::spawn_blocking(move || {
        read_main(&read_path).map_err(|_| "configuration failed validation".into())
    })
    .await
    .unwrap_or_else(|_| Err("configuration reload task stopped".into()));
    let mut config = match config {
        Ok(Some(config)) => config,
        Ok(None) => return (Ok(None), Ok(None)),
        Err(error) => return (Err(error), Ok(None)),
    };

    // Arm the selected palette's watch before reading it so replacement or
    // creation during the read gets another pass through the loader.
    let mut theme_watch = Ok(None);
    if let Some(path) = config.theme_path(path) {
        theme_watch = Watch::new(&path, None).map(Some);
        let theme = tokio::task::spawn_blocking(move || {
            presets::load(&path)
                .map_err(|_| "selected theme could not be read or failed validation")
        })
        .await;
        match theme {
            Ok(Ok(theme)) => config.theme = theme,
            Ok(Err(error)) => return (Err(error.into()), theme_watch),
            Err(_) => return (Err("theme reload task stopped".into()), theme_watch),
        }
    }
    (
        Ok(Some(LiveConfig {
            theme: config.surface_theme(),
            clock: config.bar.clock,
            bar_padding: config.bar.padding,
            bar_spacing: config.bar.spacing,
            bar_border: config.bar.border,
            bar_tray: config.bar.tray,
        })),
        theme_watch,
    )
}

pub(super) fn stream_with<T: Send + 'static>(
    path: &Path,
    read: fn(&Path) -> Result<T, String>,
) -> impl iced::futures::Stream<Item = Result<T, String>> + use<T> {
    let path = path.to_path_buf();
    stream::channel(1, async move |mut output| {
        loop {
            let watched = Watch::new(&path, None);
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
    sibling: Option<&'static OsStr>,
}

impl Watch {
    fn new(path: &Path, mut sibling: Option<&'static OsStr>) -> io::Result<Self> {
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
                    sibling = None;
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
            sibling,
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
                        || event.file_name().is_none_or(|name| {
                            let name = OsStr::from_bytes(name.to_bytes());
                            name == self.next || self.sibling == Some(name)
                        })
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

    fn replace(path: &Path, source: &str) {
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        staged.write_all(source.as_bytes()).unwrap();
        staged.persist(path).unwrap();
    }

    async fn next_config(
        events: &mut (impl iced::futures::Stream<Item = Result<Option<LiveConfig>, String>> + Unpin),
    ) -> Result<LiveConfig, String> {
        tokio::time::timeout(Duration::from_secs(3), events.next())
            .await
            .expect("configuration watch timed out")
            .expect("configuration watch stopped")
            .map(|config| config.expect("main config still exists"))
    }

    #[tokio::test]
    async fn reports_invalid_edits_and_recovers_on_atomic_replacement() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.yaml");
        fs::write(&path, "bar: {clock: {show_seconds: false}}\n").unwrap();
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

        replace(&path, "bar: {clock: {show_seconds: true}}\n");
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

    #[tokio::test]
    async fn reloading_a_requested_theme_recovers_after_creation_and_invalid_replacement() {
        use crate::config::Rgb;

        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.yaml");
        let themes = folder.path().join("themes");
        let theme = themes.join("fixture.yaml");
        fs::write(&config, "theme: {file: \"fixture.yaml\"}\n").unwrap();
        let mut events = std::pin::pin!(stream(&config));
        assert!(next_config(&mut events).await.is_err());

        fs::create_dir(&themes).unwrap();
        replace(&theme, "background: \"#123456\"\n");
        assert_eq!(
            next_config(&mut events).await.unwrap().theme.background,
            Rgb(0x12, 0x34, 0x56)
        );

        replace(&theme, "background: \"invalid\"\n");
        assert!(next_config(&mut events).await.is_err());
        replace(&theme, "background: \"#654321\"\n");
        assert_eq!(
            next_config(&mut events).await.unwrap().theme.background,
            Rgb(0x65, 0x43, 0x21)
        );
    }

    #[tokio::test]
    async fn reloading_follows_replacements_of_the_themes_directory() {
        use std::os::unix::fs::symlink;

        use crate::config::Rgb;

        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.yaml");
        let themes = folder.path().join("themes");
        let first = folder.path().join("first");
        let second = folder.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("fixture.yaml"), "background: \"#123456\"\n").unwrap();
        fs::write(second.join("fixture.yaml"), "background: \"#654321\"\n").unwrap();
        fs::write(&config, "theme: {file: \"fixture.yaml\"}\n").unwrap();
        symlink(&first, &themes).unwrap();
        let mut events = std::pin::pin!(stream(&config));
        assert_eq!(
            next_config(&mut events).await.unwrap().theme.background,
            Rgb(0x12, 0x34, 0x56)
        );

        let staged_link = folder.path().join("staged-link");
        symlink(&second, &staged_link).unwrap();
        fs::rename(&staged_link, &themes).unwrap();
        assert_eq!(
            next_config(&mut events).await.unwrap().theme.background,
            Rgb(0x65, 0x43, 0x21)
        );

        replace(&themes, "temporarily a regular file");
        assert!(next_config(&mut events).await.is_err());
        assert!(next_config(&mut events).await.is_err());

        symlink(&first, &staged_link).unwrap();
        fs::rename(&staged_link, &themes).unwrap();
        assert_eq!(
            next_config(&mut events).await.unwrap().theme.background,
            Rgb(0x12, 0x34, 0x56)
        );
    }
}
