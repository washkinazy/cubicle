mod control;
mod geoclue;
mod solar;
mod wayland;

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use tokio::{sync::watch, time::sleep};
use wayland_client::Connection;

use crate::{
    config::{NightLight, NightLightSchedule, NightLightSolar, SolarCoordinates},
    local_time,
};

pub(crate) use control::toggle as toggle_from_session;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Automatic,
    On,
    Off,
}

impl Mode {
    fn shortcut(self, has_schedule: bool) -> Self {
        match (self, has_schedule) {
            (Self::Off, true) => Self::Automatic,
            (Self::Automatic | Self::Off, false) => Self::On,
            (Self::Automatic | Self::On, _) => Self::Off,
        }
    }

    fn evaluate(self, config: &NightLight, location: Location) -> (bool, Option<Duration>) {
        if config.temperature == 6500 {
            return (false, None);
        }
        match self {
            Self::On => (true, None),
            Self::Off => (false, None),
            Self::Automatic if config.schedule.is_none() && config.solar.is_none() => (false, None),
            Self::Automatic
                if config.solar == Some(NightLightSolar::GeoClue)
                    && location.coordinates().is_none() =>
            {
                (false, None)
            }
            Self::Automatic => {
                let (warm, seconds) = sample_schedule(config, location).unwrap_or((false, 60));
                (warm, Some(Duration::from_secs(seconds)))
            }
        }
    }
}

const LOCATION_REFRESH: Duration = Duration::from_secs(60 * 60);
const LOCATION_RETRY: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocationStatus {
    Waiting,
    Unavailable,
}

#[derive(Clone, Copy)]
enum Location {
    Waiting,
    Unavailable,
    Fix(SolarCoordinates),
}

impl Location {
    fn coordinates(self) -> Option<SolarCoordinates> {
        match self {
            Self::Fix(coordinates) => Some(coordinates),
            _ => None,
        }
    }

    fn status(self) -> Option<LocationStatus> {
        match self {
            Self::Waiting => Some(LocationStatus::Waiting),
            Self::Unavailable => Some(LocationStatus::Unavailable),
            Self::Fix(_) => None,
        }
    }
}

fn scheduled(schedule: &NightLightSchedule, minute: u16) -> bool {
    let start = schedule.start.minutes();
    let end = schedule.end.minutes();
    if start < end {
        (start..end).contains(&minute)
    } else {
        minute >= start || minute < end
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub mode: Mode,
    pub discovered: bool,
    pub available: bool,
    pub warm: bool,
    pub outputs: usize,
    pub applied: usize,
    pub location: Option<LocationStatus>,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: NightLight,
    requests: watch::Sender<Mode>,
    location: watch::Sender<Location>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub fn new(connection: Connection, config: NightLight) -> Self {
        Self(Arc::new(Setup {
            connection,
            config,
            requests: watch::channel(Mode::Automatic).0,
            location: watch::channel(Location::Waiting).0,
        }))
    }

    pub fn stream(&self) -> impl Stream<Item = Status> + use<> {
        let service = self.clone();
        let (mut sender, receiver) = mpsc::channel(4);
        let runner = stream::once(async move {
            let (track_location, tracking) = watch::channel(false);
            let wayland = wayland::run(
                service.0.connection.clone(),
                &service.0.config,
                service.0.requests.subscribe(),
                sender.clone(),
                service.0.location.subscribe(),
                track_location,
            );
            let outcome = tokio::select! {
                biased;
                outcome = wayland => outcome,
                () = async {
                    tokio::join!(
                        follow_location(tracking, &service.0.location),
                        control::serve(service.0.requests.clone(), service.has_schedule()),
                    );
                } => return,
            };
            if let Err(error) = outcome {
                eprintln!("cubicle: Night Light stopped: {error}");
                let _ = sender
                    .send(Status {
                        discovered: true,
                        ..Default::default()
                    })
                    .await;
            }
        });
        stream::select(receiver, runner.filter_map(|()| async { None }))
    }

    pub fn toggle(&self) {
        self.0.requests.send_modify(|mode| {
            *mode = match *mode {
                Mode::On => Mode::Off,
                Mode::Automatic if mode.evaluate(&self.0.config, *self.0.location.borrow()).0 => {
                    Mode::Off
                }
                _ => Mode::On,
            };
        });
    }

    pub fn automatic(&self) {
        self.0.requests.send_replace(Mode::Automatic);
    }

    pub fn resume_shortcut(&self) {
        resume_shortcut(&self.0.requests, self.has_schedule());
    }

    fn has_schedule(&self) -> bool {
        self.0.config.schedule.is_some() || self.0.config.solar.is_some()
    }
}

fn toggle_shortcut(requests: &watch::Sender<Mode>, has_schedule: bool) {
    requests.send_modify(|mode| *mode = mode.shortcut(has_schedule));
}

fn resume_shortcut(requests: &watch::Sender<Mode>, has_schedule: bool) {
    requests.send_if_modified(|mode| {
        if *mode != Mode::Off {
            return false;
        }
        *mode = mode.shortcut(has_schedule);
        true
    });
}

async fn follow_location(mut tracking: watch::Receiver<bool>, location: &watch::Sender<Location>) {
    while tracking.wait_for(|active| *active).await.is_ok() {
        tokio::select! {
            biased;
            _ = tracking.wait_for(|active| !*active) => {}
            _ = async {
                loop {
                    let (result, delay) = match geoclue::locate().await {
                        Some(coordinates) => (Location::Fix(coordinates), LOCATION_REFRESH),
                        None => (Location::Unavailable, LOCATION_RETRY),
                    };
                    location.send_replace(result);
                    sleep(delay).await;
                }
            } => {}
        }
        location.send_replace(Location::Waiting);
    }
}

/// Schedule state and seconds to the next minute boundary, from one clock sample.
fn sample_schedule(config: &NightLight, location: Location) -> Option<(bool, u64)> {
    let (warm, clock) = if let Some(solar) = config.solar {
        let coordinates = match solar {
            NightLightSolar::Coordinates(coordinates) => coordinates,
            NightLightSolar::GeoClue => location.coordinates()?,
        };
        let utc = local_time::utc_now()?;
        (solar::is_night(coordinates, &utc), utc)
    } else {
        let schedule = config.schedule.as_ref()?;
        let local = local_time::now()?;
        let minute = u16::try_from(local.tm_hour * 60 + local.tm_min).ok()?;
        (scheduled(schedule, minute), local)
    };
    Some((warm, 60 - clock.tm_sec.clamp(0, 59) as u64))
}

#[cfg(test)]
mod tests {
    use crate::config;

    use super::*;

    fn schedule(start: &str, end: &str) -> NightLightSchedule {
        config::parse(&format!(
            "[night_light.schedule]\nstart = \"{start}\"\nend = \"{end}\"",
        ))
        .unwrap()
        .night_light
        .schedule
        .unwrap()
    }

    #[test]
    fn fixed_intervals_include_the_start_and_exclude_the_end() {
        let daytime = schedule("08:00", "11:30");
        assert!(!scheduled(&daytime, 479));
        assert!(scheduled(&daytime, 480));
        assert!(scheduled(&daytime, 689));
        assert!(!scheduled(&daytime, 690));

        let overnight = schedule("20:00", "06:25");
        assert!(!scheduled(&overnight, 1199));
        assert!(scheduled(&overnight, 1200));
        assert!(scheduled(&overnight, 0));
        assert!(scheduled(&overnight, 384));
        assert!(!scheduled(&overnight, 385));
    }

    #[test]
    fn shortcut_pauses_the_schedule_and_toggles_manual_warmth() {
        assert_eq!(Mode::Automatic.shortcut(true), Mode::Off);
        assert_eq!(Mode::Off.shortcut(true), Mode::Automatic);
        assert_eq!(Mode::On.shortcut(true), Mode::Off);

        assert_eq!(Mode::Automatic.shortcut(false), Mode::On);
        assert_eq!(Mode::Off.shortcut(false), Mode::On);
        assert_eq!(Mode::On.shortcut(false), Mode::Off);
    }

    #[test]
    fn stale_resume_click_does_not_pause_a_resumed_night_light() {
        for (has_schedule, resumed) in [(true, Mode::Automatic), (false, Mode::On)] {
            let (requests, mut state) = watch::channel(Mode::Off);
            resume_shortcut(&requests, has_schedule);
            assert_eq!(*state.borrow_and_update(), resumed);

            resume_shortcut(&requests, has_schedule);
            assert_eq!(*state.borrow(), resumed);
            assert!(!state.has_changed().unwrap());

            requests.send_replace(Mode::Off);
            toggle_shortcut(&requests, has_schedule);
            assert_eq!(*state.borrow_and_update(), resumed);

            resume_shortcut(&requests, has_schedule);
            assert_eq!(*state.borrow(), resumed);
            assert!(!state.has_changed().unwrap());
        }
    }

    #[test]
    fn only_automatic_schedules_arm_a_deadline() {
        let manual = NightLight::default();
        assert_eq!(
            Mode::Automatic.evaluate(&manual, Location::Waiting),
            (false, None)
        );

        let fixed = NightLight {
            schedule: Some(schedule("20:00", "06:00")),
            ..manual.clone()
        };
        let solar = config::parse("[night_light.solar]\nlatitude = 0\nlongitude = 0")
            .unwrap()
            .night_light;

        for config in [fixed, solar] {
            assert_eq!(
                Mode::Off.evaluate(&config, Location::Waiting),
                (false, None)
            );
            assert_eq!(Mode::On.evaluate(&config, Location::Waiting), (true, None));
            let delay = Mode::Automatic
                .evaluate(&config, Location::Waiting)
                .1
                .unwrap();
            assert!((1..=60).contains(&delay.as_secs()));

            let neutral = NightLight {
                temperature: 6500,
                ..config
            };
            assert_eq!(
                Mode::Automatic.evaluate(&neutral, Location::Waiting),
                (false, None)
            );
            assert_eq!(
                Mode::On.evaluate(&neutral, Location::Waiting),
                (false, None)
            );
        }
    }

    #[test]
    fn geo_sunrise_waits_for_coordinates_without_blocking_manual_warmth() {
        let automatic = NightLight {
            enabled: true,
            solar: Some(NightLightSolar::GeoClue),
            ..NightLight::default()
        };
        for location in [Location::Waiting, Location::Unavailable] {
            assert_eq!(
                Mode::Automatic.evaluate(&automatic, location),
                (false, None)
            );
            assert_eq!(Mode::On.evaluate(&automatic, location), (true, None));
        }

        let coords = SolarCoordinates {
            latitude: 0.0,
            longitude: 0.0,
        };
        let location = Location::Fix(coords);
        let (_, next) = Mode::Automatic.evaluate(&automatic, location);
        assert!((1..=60).contains(&next.unwrap().as_secs()));
        assert_eq!(Mode::Off.evaluate(&automatic, location), (false, None));
    }
}
