use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};

use crate::{
    components::{idle, launcher, notifications, session},
    config,
};

use super::{
    ipc::{self, Endpoint, Request, Role},
    policy::SessionCommand,
};

const DEADLINE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) enum Command {
    Launcher(launcher::Mode),
    SessionMenu,
    NotificationHistory,
    WallpaperPicker,
    ToggleIdles,
}

#[derive(Clone, Debug, Hash)]
pub(crate) struct UiServer {
    pub(crate) endpoint: Endpoint,
    pub(crate) launcher: bool,
    pub(crate) notifications: bool,
    pub(crate) local_idle: bool,
}

impl UiServer {
    pub(crate) fn stream(&self) -> impl futures::Stream<Item = Command> + use<> {
        let server = self.clone();
        iced::stream::channel(4, async move |mut output| {
            let (_online, state) = watch::channel(());
            let (enqueue, mut requests) = mpsc::channel::<Request<Command, Result<(), String>>>(4);
            let forward = async {
                while let Some(Request { payload, reply }) = requests.recv().await {
                    if reply.is_closed() {
                        continue;
                    }
                    let disabled = match payload {
                        Command::Launcher(_) if !server.launcher => Some("Launcher is disabled"),
                        Command::NotificationHistory if !server.notifications => {
                            Some("Notifications are disabled")
                        }
                        Command::ToggleIdles if !server.local_idle => {
                            Some("Local idle tracking is unavailable")
                        }
                        _ => None,
                    };
                    let result = if let Some(reason) = disabled {
                        Err(reason.into())
                    } else {
                        output.try_send(payload).map_err(|error| {
                            if error.is_full() {
                                "Shell UI shortcut queue is busy"
                            } else {
                                "Shell UI stopped"
                            }
                            .into()
                        })
                    };
                    let _ = reply.send(result);
                }
            };
            let serve = async {
                let mut reported_error = false;
                loop {
                    if let Err(error) =
                        ipc::serve(server.endpoint.clone(), state.clone(), enqueue.clone()).await
                        && !reported_error
                    {
                        eprintln!("cubicle: could not serve shell shortcuts; retrying: {error}");
                        reported_error = true;
                    }
                    sleep(RETRY).await;
                }
            };
            tokio::select! {
                () = serve => {}
                () = forward => {}
            }
        })
    }
}

pub(crate) fn run(command: Command) -> config::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        if matches!(command, Command::ToggleIdles)
            && let Some(result) = ipc::request_current::<idle::Status, _, Result<(), String>>(
                Role::Session,
                SessionCommand::ToggleAwake(false),
                DEADLINE,
            )
            .await
        {
            return Some(result);
        }
        ipc::request_current::<(), _, Result<(), String>>(Role::Ui, command, DEADLINE).await
    });
    match result {
        Some(reply) => reply?.map_err(Into::into),
        None => match command {
            Command::Launcher(mode) => launcher::open(mode),
            Command::SessionMenu => session::open(),
            Command::NotificationHistory => notifications::open_history(),
            Command::WallpaperPicker => {
                Err("could not contact Cubicle's wallpaper picker for this Wayland display".into())
            }
            Command::ToggleIdles => {
                Err("could not contact idle tracking for this Wayland display".into())
            }
        },
    }
}
