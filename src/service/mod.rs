pub(crate) mod ipc;
pub(crate) mod policy;
pub(crate) mod shortcuts;

use std::{
    future::Future,
    io,
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
};

use tokio::io::{Interest, unix::AsyncFd};
use wayland_client::{Connection, backend::WaylandError};

use crate::{
    app,
    components::{clipboard, notifications},
    config::{self, Config},
};

#[derive(Clone, Copy)]
pub(crate) enum Process {
    Ui,
    Session,
    Display,
    Notifications,
    Clipboard,
}

impl Process {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "ui" => Self::Ui,
            "session-policy" => Self::Session,
            "display-policy" => Self::Display,
            "notifications" => Self::Notifications,
            "clipboard" => Self::Clipboard,
            _ => return None,
        })
    }

    pub(crate) fn run(
        self,
        config: Config,
        config_path: PathBuf,
        wallpaper_path: PathBuf,
    ) -> config::Result<()> {
        if std::env::var_os("WAYLAND_SOCKET").is_some() {
            return Err("Cubicle services need a named Wayland display; use cubicle run for an inherited socket".into());
        }
        if matches!(self, Self::Ui) {
            return app::run(config, config_path, wallpaper_path, true);
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(self.run_worker(config))
    }

    async fn run_worker(self, config: Config) -> config::Result<()> {
        use ipc::{Endpoint, Role};

        match self {
            Self::Ui => unreachable!("the UI owns its event loop"),
            Self::Session => policy::session(config, Endpoint::for_session(Role::Session)?).await,
            Self::Display if config.night_light.enabled => {
                policy::display(config, Endpoint::for_session(Role::Display)?).await
            }
            Self::Notifications if config.notifications.enabled => {
                notifications::run_managed(
                    config.notifications,
                    Endpoint::for_session(Role::Notifications)?,
                )
                .await
            }
            Self::Clipboard if config.clipboard.enabled => {
                let connection = Connection::connect_to_env()?;
                with_wayland(
                    &connection,
                    clipboard::run_managed(
                        connection.clone(),
                        config.clipboard,
                        Endpoint::for_session(Role::Clipboard)?,
                    ),
                )
                .await
            }
            Self::Display | Self::Notifications | Self::Clipboard => Ok(()),
        }
    }
}

// Iced reads the Wayland socket in foreground mode. A managed worker has no
// UI event loop, so it drives the socket while component queues dispatch.
pub(super) async fn with_wayland(
    connection: &Connection,
    worker: impl Future<Output = config::Result<()>>,
) -> config::Result<()> {
    let fd = connection.as_fd().try_clone_to_owned()?;
    // SAFETY: AsyncFd owns the duplicate and its raw descriptor stays valid
    // and unchanged for the entire registration.
    let socket = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE)? };
    tokio::select! {
        result = worker => result,
        error = read_wayland(connection, &socket) => Err(error.into()),
    }
}

async fn read_wayland(connection: &Connection, socket: &AsyncFd<OwnedFd>) -> io::Error {
    loop {
        let result = socket
            .async_io(Interest::READABLE, |_| {
                let dispatched = if let Some(guard) = connection.prepare_read() {
                    guard.read()
                } else {
                    connection.backend().dispatch_inner_queue()
                };
                match dispatched {
                    Ok(_) => Ok(()),
                    Err(WaylandError::Io(error)) => Err(error),
                    Err(error) => Err(io::Error::other(error)),
                }
            })
            .await;
        if let Err(error) = result {
            return error;
        }
    }
}
