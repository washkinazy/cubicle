mod actions;
mod logind;
mod media;
mod wayland;

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use iced::{
    Element, Subscription, stream,
    widget::{button, mouse_area, text, tooltip},
};
use tokio::{sync::watch, time::Instant};
use wayland_client::Connection;

use crate::config::{self, Idle, IdleAction, Theme};

use super::{Message, style};

pub(crate) fn run_power_action(config: &Idle, action: IdleAction) -> config::Result<()> {
    let locker = config
        .logind
        .as_ref()
        .ok_or("configure idle.logind.lock_unit before using Cubicle lock or suspend")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        logind::lock(locker)
            .await
            .map_err(|error| error as Box<dyn std::error::Error>)?;
        if action == IdleAction::Suspend {
            logind::request_suspend()
                .await
                .map_err(|error| error as Box<dyn std::error::Error>)?;
        }
        Ok(())
    })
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
enum Phase {
    #[default]
    Connecting,
    Unavailable,
    Active,
    Idle,
    Awake(Awake),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Status {
    phase: Phase,
    external: bool,
}

#[derive(Clone)]
pub(super) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: Idle,
    requests: watch::Sender<Awake>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub fn new(connection: Connection, config: Idle) -> Self {
        Self(Arc::new(Setup {
            connection,
            config,
            requests: watch::channel(Awake::Off).0,
        }))
    }

    pub fn subscribe(&self) -> Subscription<Message> {
        Subscription::run_with(self.clone(), Self::stream).map(Message::IdleStatus)
    }

    fn stream(service: &Self) -> impl futures::Stream<Item = Status> + use<> {
        let service = service.clone();
        stream::channel(4, async move |mut sender| {
            if let Err(error) = wayland::run(
                service.0.connection.clone(),
                service.0.config.clone(),
                service.0.requests.subscribe(),
                sender.clone(),
            )
            .await
            {
                eprintln!("cubicle: Wayland idle tracking stopped: {error}");
                use futures::SinkExt;
                let _ = sender
                    .send(Status {
                        phase: Phase::Unavailable,
                        external: false,
                    })
                    .await;
            }
        })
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

    pub fn view<'a>(&self, status: Status, theme: &'a Theme) -> Element<'a, Message> {
        let (label, description) = match status.phase {
            Phase::Connecting => (
                "Keep awake",
                "Connecting to Wayland idle controls".to_owned(),
            ),
            Phase::Unavailable => (
                "Keep awake",
                "Wayland idle controls are unavailable".to_owned(),
            ),
            Phase::Active | Phase::Idle => (
                if status.phase == Phase::Idle {
                    "Idle"
                } else {
                    "Keep awake"
                },
                format!(
                    "Click to keep awake until turned off. Right-click to keep awake for {} min.",
                    self.0.config.keep_awake_minutes,
                ),
            ),
            Phase::Awake(awake) => (
                if matches!(awake, Awake::Timed(_)) {
                    "Awake · timed"
                } else {
                    "Awake"
                },
                if status.external {
                    "Click to resume automatic inactivity timers.".to_owned()
                } else {
                    "Cubicle timers paused. Click to resume them.".to_owned()
                },
            ),
        };
        let enabled = !matches!(status.phase, Phase::Connecting | Phase::Unavailable);
        let control = button(text(label).size(13))
            .padding([4, 8])
            .style(style::control(
                theme,
                matches!(status.phase, Phase::Awake(_)),
            ))
            .on_press_maybe(enabled.then_some(Message::ToggleAwake(false)));
        let control = if enabled {
            mouse_area(control).on_right_release(Message::ToggleAwake(true))
        } else {
            mouse_area(control)
        };
        tooltip(
            control,
            text(description).size(13),
            tooltip::Position::FollowCursor,
        )
        .style(move |_| style::card(theme))
        .into()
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
        let service = Service::new(connection, Idle::default());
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
