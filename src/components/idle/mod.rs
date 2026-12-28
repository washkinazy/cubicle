mod actions;
mod logind;
mod media;
mod timers;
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
    components::{media as playback, toplevel},
    compositor::Discovery,
    config::{self, Idle, IdleAction, IdleInhibitor},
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

const SOURCE_LABELS: [(IdleInhibitor, &str); 5] = [
    (IdleInhibitor::Playback, "Audio playback"),
    (IdleInhibitor::Recording, "Audio recording"),
    (IdleInhibitor::Media, "Media playback"),
    (IdleInhibitor::Fullscreen, "Fullscreen window"),
    (IdleInhibitor::Game, "Game running"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Inhibitors {
    active: u8,
    waiting: u8,
}

impl Inhibitors {
    pub(super) fn add(&mut self, source: IdleInhibitor, active: Option<bool>) {
        let mask = 1 << source as u8;
        match active {
            Some(true) => self.active |= mask,
            None => self.waiting |= mask,
            Some(false) => {}
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.active == 0 && self.waiting == 0
    }

    fn describe(self) -> String {
        let reasons: Vec<_> = SOURCE_LABELS
            .iter()
            .filter_map(|&(source, name)| {
                let mask = 1 << source as u8;
                if self.active & mask != 0 {
                    Some(name.to_owned())
                } else if self.waiting & mask != 0 {
                    Some(format!("Checking {}", name.to_ascii_lowercase()))
                } else {
                    None
                }
            })
            .collect();
        reasons.join(", ")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Status {
    pub phase: Phase,
    pub external: bool,
    pub inhibitors: Inhibitors,
}

impl Status {
    pub(crate) fn detail(self) -> String {
        match self.phase {
            Phase::Connecting => "Checking idle support".into(),
            Phase::Unavailable => "Idle tracking unavailable".into(),
            Phase::Awake { timed: true } => "Idle inhibited · Timed Keep Awake".into(),
            Phase::Awake { timed: false } => "Idle inhibited · Manual Keep Awake".into(),
            Phase::Idle | Phase::Active if !self.inhibitors.is_empty() => {
                format!("Idle inhibited · {}", self.inhibitors.describe())
            }
            Phase::Idle => "Idle timers running".into(),
            Phase::Active => "Idle timers ready".into(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: Idle,
    locker: Option<logind::Locker>,
    discovery: Discovery,
    requests: watch::Sender<Awake>,
    media: watch::Receiver<playback::Activity>,
    toplevel: watch::Receiver<toplevel::ToplevelActivity>,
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
        media: watch::Receiver<playback::Activity>,
        toplevel: watch::Receiver<toplevel::ToplevelActivity>,
    ) -> Self {
        Self(Arc::new(Setup {
            connection,
            locker: logind::Locker::configured(&config, built_in_locker),
            config,
            discovery,
            requests: watch::channel(Awake::Off).0,
            media,
            toplevel,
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
                (service.0.media.clone(), service.0.toplevel.clone()),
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
            watch::channel(playback::Activity::default()).1,
            watch::channel(toplevel::ToplevelActivity::default()).1,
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
