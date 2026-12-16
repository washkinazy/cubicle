mod actions;
mod logind;
mod media;
mod timers;
mod toplevel;
mod wayland;

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use tokio::{sync::watch, time::Instant};
use wayland_client::Connection;

use crate::{
    compositor::Discovery,
    config::{self, Idle, IdleAction},
};

#[derive(Clone)]
pub(crate) struct PowerActions {
    locker: Option<logind::Locker>,
}

impl PowerActions {
    pub(crate) fn new(config: &config::Config, named_wayland_display: bool) -> Self {
        let built_in_locker = config.lock_screen.enabled && named_wayland_display;
        Self {
            locker: logind::Locker::configured(&config.idle, built_in_locker),
        }
    }

    pub(crate) async fn perform(
        &self,
        action: IdleAction,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let locker = self.locker.as_ref().ok_or(
            "enable lock_screen.enabled or configure idle.logind.lock_unit before locking",
        )?;
        logind::lock(locker).await?;
        if action == IdleAction::Suspend {
            logind::request_suspend().await?;
        }
        Ok(())
    }
}

pub(crate) fn run_power_action(config: &config::Config, action: IdleAction) -> config::Result<()> {
    let power = PowerActions::new(config, true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime
        .block_on(power.perform(action))
        .map_err(|error| error as Box<dyn std::error::Error>)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Awake {
    Off,
    Indefinite,
    Timed(Instant),
}

impl Awake {
    fn current(self) -> Self {
        match self {
            Self::Timed(deadline) if Instant::now() >= deadline => Self::Off,
            awake => awake,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Connecting,
    Unavailable,
    Active,
    Idle,
    Awake {
        timed: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub phase: Phase,
    pub external: bool,
    pub activity_paused: bool,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: Idle,
    locker: Option<logind::Locker>,
    discovery: Discovery,
    requests: watch::Sender<Awake>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub fn new(
        connection: Connection,
        config: Idle,
        built_in_locker: bool,
        discovery: Discovery,
    ) -> Self {
        Self(Arc::new(Setup {
            connection,
            locker: logind::Locker::configured(&config, built_in_locker),
            config,
            discovery,
            requests: watch::channel(Awake::Off).0,
        }))
    }

    pub fn stream(&self) -> impl Stream<Item = Status> + use<> {
        let service = self.clone();
        let (mut sender, receiver) = mpsc::channel(4);
        let runner = stream::once(async move {
            if let Err(error) = wayland::run(
                service.0.connection.clone(),
                service.0.config.clone(),
                service.0.locker.clone(),
                service.0.discovery.clone(),
                service.0.requests.subscribe(),
                sender.clone(),
            )
            .await
            {
                eprintln!("cubicle: Wayland idle tracking stopped: {error}");
                let _ = sender
                    .send(Status {
                        phase: Phase::Unavailable,
                        ..Status::default()
                    })
                    .await;
            }
        });
        stream::select(receiver, runner.filter_map(|()| async { None }))
    }

    pub fn toggle(&self, timed: bool) {
        self.0.requests.send_modify(|awake| {
            *awake = if awake.current() != Awake::Off {
                Awake::Off
            } else if timed {
                let duration =
                    Duration::from_secs(u64::from(self.0.config.keep_awake_minutes) * 60);
                Awake::Timed(Instant::now() + duration)
            } else {
                Awake::Indefinite
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn keep_awake_toggles_indefinite_and_timed_modes() {
        let (client, _server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(client).unwrap();
        let service = Service::new(
            connection,
            Idle::default(),
            false,
            Discovery::from_env(config::Backend::None),
        );
        let awake = || *service.0.requests.borrow();

        assert_eq!(awake(), Awake::Off);
        service.toggle(false);
        assert_eq!(awake(), Awake::Indefinite);
        service.toggle(true);
        assert_eq!(awake(), Awake::Off);

        let before = Instant::now();
        service.toggle(true);
        let Awake::Timed(deadline) = awake() else {
            panic!("expected timed Keep awake");
        };
        let duration = Duration::from_secs(30 * 60);
        assert!((before + duration..=Instant::now() + duration).contains(&deadline));
        service.toggle(true);
        assert_eq!(awake(), Awake::Off);

        service
            .0
            .requests
            .send_replace(Awake::Timed(Instant::now() - Duration::from_secs(1)));
        assert_eq!(awake().current(), Awake::Off);
        service.toggle(false);
        assert_eq!(awake(), Awake::Indefinite);
    }
}
