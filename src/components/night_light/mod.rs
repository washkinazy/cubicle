mod wayland;

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use tokio::sync::watch;
use wayland_client::Connection;

use crate::config::{NightLight, NightLightSchedule};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Automatic,
    On,
    Off,
}

impl Mode {
    fn warm(self, schedule: Option<&NightLightSchedule>, minute: u16) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Automatic => schedule.is_some_and(|schedule| scheduled(schedule, minute)),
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
        let schedule = self.0.config.schedule.as_ref();
        self.0.requests.send_modify(|mode| {
            let minute = local_minute().map(|(minute, _)| minute);
            let warm = *mode == Mode::On
                || (*mode == Mode::Automatic
                    && minute.is_some_and(|minute| mode.warm(schedule, minute)));
            *mode = if warm { Mode::Off } else { Mode::On };
        });
    }

    pub fn automatic(&self) {
        self.0.requests.send_replace(Mode::Automatic);
    }
}

/// Minute of the current local day plus seconds until the next minute boundary.
fn local_minute() -> Option<(u16, u64)> {
    let now = crate::local_time::now()?;
    let minute = u16::try_from(now.tm_hour * 60 + now.tm_min).ok()?;
    let seconds = 60 - now.tm_sec.clamp(0, 59) as u64;
    Some((minute, seconds))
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
    fn manual_mode_overrides_the_schedule() {
        let overnight = schedule("20:00", "06:00");
        assert!(Mode::Automatic.warm(Some(&overnight), 0));
        assert!(!Mode::Off.warm(Some(&overnight), 0));
        assert!(Mode::On.warm(Some(&overnight), 600));
        assert!(!Mode::Automatic.warm(None, 600));
    }
}
