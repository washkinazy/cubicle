use std::{
    future::{Future, pending},
    time::Duration,
};

use futures::{StreamExt, pin_mut};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use wayland_client::Connection;

use crate::{
    components::{idle, media, night_light, session, toplevel},
    compositor::Discovery,
    config::{self, Config, IdleInhibitor},
};

use super::ipc::{self, Endpoint, Generation, Request, Update};

#[derive(Clone)]
pub(crate) struct Client {
    pub(crate) endpoint: Endpoint,
    generation: Option<Generation>,
}

impl Client {
    pub(crate) fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            generation: None,
        }
    }

    pub(crate) fn update<S>(&mut self, update: Update<S>) -> Option<S> {
        match update {
            Update::Snapshot { generation, value } => {
                self.generation = Some(generation);
                Some(value)
            }
            Update::Disconnected => {
                self.generation = None;
                None
            }
        }
    }

    pub(crate) fn command<C>(
        &self,
        command: C,
        deadline: Duration,
    ) -> impl Future<Output = Result<(), String>> + use<C>
    where
        C: Serialize,
    {
        let client = self.clone();
        async move {
            let generation = client.generation.ok_or("Cubicle service unavailable")?;
            ipc::request(&client.endpoint, &generation, command, deadline)
                .await
                .map_err(|error| error.to_string())?
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) enum SessionCommand {
    ToggleAwake(bool),
    Power(session::Action),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) enum DisplayCommand {
    Toggle,
    ToggleShortcut,
    Automatic,
    Resume,
}

impl DisplayCommand {
    pub(crate) fn apply(self, service: &night_light::Service) {
        match self {
            Self::Toggle => service.toggle(),
            Self::ToggleShortcut => service.toggle_shortcut(),
            Self::Automatic => service.automatic(),
            Self::Resume => service.resume_shortcut(),
        }
    }
}

pub(super) async fn session(config: Config, endpoint: Endpoint) -> config::Result<()> {
    let discovery = Discovery::from_env(config.compositor.backend);
    let power = session::Service::new(&config, discovery.clone(), true);
    let (status, snapshots) = watch::channel(idle::Status::default());
    let (commands, mut requests) = mpsc::channel::<Request<SessionCommand, Result<(), String>>>(4);
    let connection = Connection::connect_to_env()?;
    let observe_media = config
        .idle
        .inhibitors()
        .any(|source| source == IdleInhibitor::Media);
    let observe_windows = config
        .idle
        .inhibitors()
        .any(|source| matches!(source, IdleInhibitor::Fullscreen | IdleInhibitor::Game));
    let media = media::Service::new(false);
    let windows = toplevel::Service::new(
        connection.clone(),
        config.idle.activity.game_app_ids.clone(),
    );
    let idle = config.idle.enabled.then(|| {
        idle::Service::new(
            connection.clone(),
            config.idle.clone(),
            config.lock_screen.enabled && config.idle.logind.is_none(),
            discovery,
            media.subscribe(),
            windows.subscribe(),
        )
    });
    let engine = async {
        let Some(idle) = &idle else {
            return pending::<()>().await;
        };
        let stream = idle.stream();
        pin_mut!(stream);
        while let Some(value) = stream.next().await {
            status.send_replace(value);
        }
    };
    let controls = async {
        while let Some(Request { payload, reply }) = requests.recv().await {
            if reply.is_closed() {
                continue;
            }
            let result = match payload {
                SessionCommand::ToggleAwake(timed) => idle
                    .as_ref()
                    .map(|idle| idle.toggle(timed))
                    .ok_or_else(|| "Idle tracking is disabled".into()),
                SessionCommand::Power(action) => power.clone().perform(action).await,
            };
            let _ = reply.send(result);
        }
    };
    let observe = observe_activity(
        &media,
        &windows,
        config.idle.enabled && observe_media,
        config.idle.enabled && observe_windows,
    );
    super::with_wayland(&connection, async {
        tokio::select! {
            result = ipc::serve(endpoint, snapshots, commands) => result?,
            () = engine => return Err("session policy stopped".into()),
            () = controls => return Err("session policy command queue closed".into()),
            () = observe => unreachable!("activity observer is kept pending after exit"),
        }
        Err("session policy socket stopped".into())
    })
    .await
}

pub(super) async fn display(config: Config, endpoint: Endpoint) -> config::Result<()> {
    let connection = Connection::connect_to_env()?;
    let scheduled = config.night_light.has_active_schedule();
    let observe_media = scheduled && config.night_light.pause_on_media;
    let observe_windows = scheduled && config.night_light.pause_for_fullscreen_and_games;
    let media = media::Service::new(observe_media);
    let windows = toplevel::Service::new(connection.clone(), config.idle.activity.game_app_ids);
    let service = night_light::Service::new(
        connection.clone(),
        config.night_light,
        media.subscribe(),
        windows.subscribe(),
    );
    let (status, snapshots) = watch::channel(night_light::Status::default());
    let (commands, mut requests) = mpsc::channel::<Request<DisplayCommand, Result<(), String>>>(8);
    let engine = async {
        let stream = service.stream();
        pin_mut!(stream);
        while let Some(value) = stream.next().await {
            status.send_replace(value);
        }
    };
    let controls = async {
        while let Some(Request { payload, reply }) = requests.recv().await {
            if !reply.is_closed() {
                payload.apply(&service);
                let _ = reply.send(Ok(()));
            }
        }
    };
    let observe = observe_activity(&media, &windows, observe_media, observe_windows);
    super::with_wayland(&connection, async {
        tokio::select! {
            result = ipc::serve(endpoint, snapshots, commands) => result?,
            () = engine => return Err("display policy stopped".into()),
            () = controls => return Err("display policy command queue closed".into()),
            () = observe => unreachable!("activity observer is kept pending after exit"),
        }
        Err("display policy socket stopped".into())
    })
    .await
}

async fn observe_activity(
    media: &media::Service,
    windows: &toplevel::Service,
    observe_media: bool,
    observe_windows: bool,
) {
    tokio::join!(
        async {
            if observe_media {
                media.stream().for_each(|()| async {}).await;
            }
        },
        async {
            if observe_windows {
                windows.stream().for_each(|()| async {}).await;
            }
        },
    );
    pending::<()>().await;
}
