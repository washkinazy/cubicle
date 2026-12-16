mod solar;
mod wayland;

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use tokio::sync::watch;
use wayland_client::Connection;

use crate::{
    config::{NightLight, NightLightSchedule},
    local_time,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Automatic,
    On,
    Off,
}

impl Mode {
    fn evaluate(self, config: &NightLight) -> (bool, Option<Duration>) {
        if config.temperature == 6500 {
            return (false, None);
        }
        match self {
            Self::On => (true, None),
            Self::Off => (false, None),
            Self::Automatic if config.schedule.is_none() && config.solar.is_none() => (false, None),
            Self::Automatic => {
                let (warm, seconds) = sample_schedule(config).unwrap_or((false, 60));
                (warm, Some(Duration::from_secs(seconds)))
            }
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
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: NightLight,
    requests: watch::Sender<Mode>,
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
        }))
    }

    pub fn stream(&self) -> impl Stream<Item = Status> + use<> {
        let service = self.clone();
        let (mut sender, receiver) = mpsc::channel(4);
        let runner = stream::once(async move {
            if let Err(error) = wayland::run(
                service.0.connection.clone(),
                &service.0.config,
                service.0.requests.subscribe(),
                sender.clone(),
            )
            .await
            {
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
                Mode::Automatic if mode.evaluate(&self.0.config).0 => Mode::Off,
                _ => Mode::On,
            };
        });
    }

    pub fn automatic(&self) {
        self.0.requests.send_replace(Mode::Automatic);
    }
}

/// Schedule state and seconds to the next minute boundary, from one clock sample.
fn sample_schedule(config: &NightLight) -> Option<(bool, u64)> {
    let (warm, clock) = if let Some(location) = config.solar {
        let utc = local_time::utc_now()?;
        (solar::is_night(location, &utc), utc)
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
    fn only_automatic_schedules_arm_a_deadline() {
        let manual = NightLight::default();
        assert_eq!(Mode::Automatic.evaluate(&manual), (false, None));

        let fixed = NightLight {
            schedule: Some(schedule("20:00", "06:00")),
            ..manual.clone()
        };
        let solar = config::parse("[night_light.solar]\nlatitude = 0\nlongitude = 0")
            .unwrap()
            .night_light;

        for config in [fixed, solar] {
            assert_eq!(Mode::Off.evaluate(&config), (false, None));
            assert_eq!(Mode::On.evaluate(&config), (true, None));
            let delay = Mode::Automatic.evaluate(&config).1.unwrap();
            assert!((1..=60).contains(&delay.as_secs()));

            let neutral = NightLight {
                temperature: 6500,
                ..config
            };
            assert_eq!(Mode::Automatic.evaluate(&neutral), (false, None));
            assert_eq!(Mode::On.evaluate(&neutral), (false, None));
        }
    }
}
