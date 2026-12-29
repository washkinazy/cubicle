mod control;
mod fade;
mod geoclue;
mod solar;
mod system_sleep;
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
    components::{media, toplevel},
    config::{NightLight, NightLightSchedule, NightLightSolar, SolarCoordinates},
    local_time,
};

pub(crate) use control::toggle as toggle_from_session;

const NEUTRAL_KELVIN: u16 = 6500;
const WARM_UP_SECONDS: u32 = 30 * 60;
const WARM_UP_STEP_SECONDS: u32 = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

    fn evaluate(self, config: &NightLight, location: Location) -> (Option<u16>, Option<Duration>) {
        if config.temperature == NEUTRAL_KELVIN {
            return (None, None);
        }
        match self {
            Self::On => (Some(config.temperature), None),
            Self::Off => (None, None),
            Self::Automatic if config.schedule.is_none() && config.solar.is_none() => (None, None),
            Self::Automatic
                if config.solar == Some(NightLightSolar::GeoClue)
                    && location.coordinates().is_none() =>
            {
                (None, None)
            }
            Self::Automatic => {
                let (temperature, seconds) =
                    sample_schedule(config, location).unwrap_or((None, 60));
                (temperature, Some(Duration::from_secs(u64::from(seconds))))
            }
        }
    }
}

const LOCATION_REFRESH: Duration = Duration::from_secs(60 * 60);
const LOCATION_RETRY: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

fn fixed_elapsed(schedule: &NightLightSchedule, clock: &libc::tm) -> Option<u32> {
    const DAY_SECONDS: u32 = 24 * 60 * 60;

    let start = u32::from(schedule.start.minutes()) * 60;
    let end = u32::from(schedule.end.minutes()) * 60;
    let now = (clock.tm_hour * 3600 + clock.tm_min * 60) as u32 + clock_second(clock);
    let elapsed = (now + DAY_SECONDS - start) % DAY_SECONDS;
    let duration = (end + DAY_SECONDS - start) % DAY_SECONDS;
    (elapsed < duration).then_some(elapsed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum PauseReason {
    Playback(media::PauseReason),
    Fullscreen,
    Game,
}

impl PauseReason {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Playback(reason) => reason.label(),
            Self::Fullscreen => "Fullscreen app",
            Self::Game => "Game running",
        }
    }
}

fn pause_reason(
    mode: Mode,
    config: &NightLight,
    temperature: Option<u16>,
    playback: media::Activity,
    windows: toplevel::ToplevelActivity,
) -> Option<PauseReason> {
    if mode != Mode::Automatic || temperature.is_none() {
        return None;
    }
    if config.pause_for_fullscreen_and_games && windows.ready && windows.game {
        return Some(PauseReason::Game);
    }
    if config.pause_on_media
        && let Some(reason) = playback.pause
    {
        return Some(PauseReason::Playback(reason));
    }
    if config.pause_for_fullscreen_and_games && windows.ready && windows.fullscreen {
        return Some(PauseReason::Fullscreen);
    }
    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Status {
    pub mode: Mode,
    pub discovered: bool,
    pub available: bool,
    pub warm: bool,
    pub outputs: usize,
    pub applied: usize,
    pub location: Option<LocationStatus>,
    pub paused_for: Option<PauseReason>,
}

impl Status {
    pub(crate) fn detail(self) -> String {
        if !self.discovered {
            return "Checking display support".into();
        }
        if !self.available {
            return "Gamma control unavailable".into();
        }
        if self.mode == Mode::Off {
            return "Paused manually".into();
        }
        if let Some(reason) = self.paused_for {
            return format!("Paused · {}", reason.label());
        }
        if self.warm {
            return format!(
                "Warmth applied on {} of {} outputs",
                self.applied, self.outputs
            );
        }
        match self.location {
            Some(LocationStatus::Waiting) => "Waiting for location".into(),
            Some(LocationStatus::Unavailable) => "GeoClue location unavailable".into(),
            None => "Automatic · warmth off".into(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    config: NightLight,
    requests: watch::Sender<Mode>,
    location: watch::Sender<Location>,
    media: watch::Receiver<media::Activity>,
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
        config: NightLight,
        media: watch::Receiver<media::Activity>,
        toplevel: watch::Receiver<toplevel::ToplevelActivity>,
    ) -> Self {
        Self(Arc::new(Setup {
            connection,
            config,
            requests: watch::channel(Mode::Automatic).0,
            location: watch::channel(Location::Waiting).0,
            media,
            toplevel,
        }))
    }

    pub fn stream(&self) -> impl Stream<Item = Status> + use<> {
        let service = self.clone();
        let (mut sender, receiver) = mpsc::channel(4);
        let runner = stream::once(async move {
            let (track_location, tracking) = watch::channel(false);
            let (notify_wake, wakeups) = watch::channel(());
            let wayland = wayland::run(
                service.0.connection.clone(),
                &service.0.config,
                service.0.requests.subscribe(),
                sender.clone(),
                (service.0.location.subscribe(), track_location),
                wakeups,
                (service.0.media.clone(), service.0.toplevel.clone()),
            );
            let outcome = tokio::select! {
                biased;
                outcome = wayland => outcome,
                () = async {
                    tokio::join!(
                        follow_location(tracking, &service.0.location),
                        control::serve(service.0.requests.clone(), service.has_schedule()),
                        system_sleep::watch_resume(notify_wake),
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
            let temperature = mode.evaluate(&self.0.config, *self.0.location.borrow()).0;
            let paused = pause_reason(
                *mode,
                &self.0.config,
                temperature,
                *self.0.media.borrow(),
                *self.0.toplevel.borrow(),
            );
            *mode = if *mode == Mode::On || (temperature.is_some() && paused.is_none()) {
                Mode::Off
            } else {
                Mode::On
            };
        });
    }

    pub fn automatic(&self) {
        self.0.requests.send_replace(Mode::Automatic);
    }

    pub fn toggle_shortcut(&self) {
        toggle_shortcut(&self.0.requests, self.has_schedule());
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

fn clock_second(clock: &libc::tm) -> u32 {
    clock.tm_sec.clamp(0, 59) as u32
}

/// Effective Kelvin and seconds to the next update, from one clock sample.
fn sample_schedule(config: &NightLight, location: Location) -> Option<(Option<u16>, u32)> {
    let (elapsed, clock) = if let Some(solar) = config.solar {
        let coordinates = match solar {
            NightLightSolar::Coordinates(coordinates) => coordinates,
            NightLightSolar::GeoClue => location.coordinates()?,
        };
        let utc = local_time::utc_now()?;
        (solar::night_elapsed(coordinates, &utc), utc)
    } else {
        let schedule = config.schedule.as_ref()?;
        let local = local_time::now()?;
        (fixed_elapsed(schedule, &local), local)
    };
    Some(scheduled_temperature(config.temperature, elapsed, &clock))
}

fn scheduled_temperature(
    target: u16,
    elapsed: Option<u32>,
    clock: &libc::tm,
) -> (Option<u16>, u32) {
    let next_minute = 60 - clock_second(clock);
    match elapsed {
        Some(elapsed) if elapsed < WARM_UP_SECONDS => {
            let cooling = u32::from(NEUTRAL_KELVIN - target) * elapsed / WARM_UP_SECONDS;
            let next_step = WARM_UP_STEP_SECONDS.min(WARM_UP_SECONDS - elapsed);
            (
                Some(NEUTRAL_KELVIN - cooling as u16),
                next_step.min(next_minute),
            )
        }
        Some(_) => (Some(target), next_minute),
        None => (None, next_minute),
    }
}

#[cfg(test)]
mod tests {
    use crate::config;

    use super::*;

    fn schedule(start: &str, end: &str) -> NightLightSchedule {
        config::parse(&format!(
            "night_light: {{schedule: {{start: \"{start}\", end: \"{end}\"}}}}\n",
        ))
        .unwrap()
        .night_light
        .schedule
        .unwrap()
    }

    fn wall_clock(hour: i32, minute: i32, second: i32) -> libc::tm {
        libc::tm {
            tm_hour: hour,
            tm_min: minute,
            tm_sec: second,
            tm_year: 124,
            tm_mon: 0,
            tm_mday: 1,
            tm_wday: 1,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        }
    }

    #[test]
    fn fixed_intervals_include_the_start_and_exclude_the_end() {
        let daytime = schedule("08:00", "11:30");
        assert_eq!(fixed_elapsed(&daytime, &wall_clock(7, 59, 59)), None);
        assert_eq!(fixed_elapsed(&daytime, &wall_clock(8, 0, 0)), Some(0));
        assert_eq!(
            fixed_elapsed(&daytime, &wall_clock(11, 29, 59)),
            Some(12_599)
        );
        assert_eq!(fixed_elapsed(&daytime, &wall_clock(11, 30, 0)), None);

        let overnight = schedule("23:45", "06:25");
        assert_eq!(fixed_elapsed(&overnight, &wall_clock(23, 44, 59)), None);
        assert_eq!(fixed_elapsed(&overnight, &wall_clock(23, 45, 0)), Some(0));
        assert_eq!(fixed_elapsed(&overnight, &wall_clock(0, 0, 0)), Some(900));
        assert_eq!(
            fixed_elapsed(&overnight, &wall_clock(6, 24, 59)),
            Some(23_999)
        );
        assert_eq!(fixed_elapsed(&overnight, &wall_clock(6, 25, 0)), None);
    }

    #[test]
    fn scheduled_warmth_depends_on_the_current_time() {
        let evening = schedule("17:30", "07:00");
        let sample = |hour, minute, second| {
            let clock = wall_clock(hour, minute, second);
            scheduled_temperature(4500, fixed_elapsed(&evening, &clock), &clock)
        };

        assert_eq!(sample(17, 29, 59), (None, 1));
        assert_eq!(sample(17, 30, 0), (Some(6500), 10));
        assert_eq!(sample(17, 45, 0), (Some(5500), 10));
        assert_eq!(sample(17, 59, 59), (Some(4502), 1));
        assert_eq!(sample(18, 0, 0), (Some(4500), 60));
        assert_eq!(sample(18, 30, 15), (Some(4500), 45));
        assert_eq!(sample(7, 0, 0), (None, 60));
    }

    #[test]
    fn short_schedule_ends_before_warmup_completes() {
        let short = schedule("17:30", "17:40");
        let before_end = wall_clock(17, 39, 59);
        let at_end = wall_clock(17, 40, 0);
        assert_eq!(
            scheduled_temperature(4500, fixed_elapsed(&short, &before_end), &before_end),
            (Some(5835), 1),
        );
        assert_eq!(
            scheduled_temperature(4500, fixed_elapsed(&short, &at_end), &at_end),
            (None, 60),
        );
    }

    #[test]
    fn only_scheduled_warmth_is_suppressed_by_playback_and_windows() {
        let config = NightLight::default();
        let playback = media::Activity {
            playing: Some(true),
            pause: Some(media::PauseReason::Video),
        };
        let fullscreen = toplevel::ToplevelActivity {
            ready: true,
            fullscreen: true,
            game: false,
        };
        let game = toplevel::ToplevelActivity {
            game: true,
            ..fullscreen
        };
        let no_window = toplevel::ToplevelActivity {
            fullscreen: false,
            ..fullscreen
        };
        let reason =
            |mode, temp, playback, windows| pause_reason(mode, &config, temp, playback, windows);

        assert_eq!(
            reason(Mode::Automatic, Some(4500), playback, game),
            Some(PauseReason::Game)
        );
        assert_eq!(
            reason(Mode::Automatic, Some(4500), playback, fullscreen),
            Some(PauseReason::Playback(media::PauseReason::Video)),
        );
        assert_eq!(
            reason(
                Mode::Automatic,
                Some(4500),
                media::Activity::default(),
                fullscreen
            ),
            Some(PauseReason::Fullscreen),
        );
        assert_eq!(
            reason(
                Mode::Automatic,
                Some(4500),
                media::Activity::default(),
                no_window
            ),
            None
        );
        assert_eq!(reason(Mode::Automatic, None, playback, game), None);
        assert_eq!(reason(Mode::On, Some(4500), playback, game), None);
        assert_eq!(reason(Mode::Off, None, playback, game), None);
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
            (None, None)
        );

        let fixed = NightLight {
            schedule: Some(schedule("20:00", "06:00")),
            ..manual.clone()
        };
        let solar = config::parse("night_light: {solar: {latitude: 0, longitude: 0}}\n")
            .unwrap()
            .night_light;

        for config in [fixed, solar] {
            assert_eq!(Mode::Off.evaluate(&config, Location::Waiting), (None, None));
            assert_eq!(
                Mode::On.evaluate(&config, Location::Waiting),
                (Some(config.temperature), None)
            );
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
                (None, None)
            );
            assert_eq!(Mode::On.evaluate(&neutral, Location::Waiting), (None, None));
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
            assert_eq!(Mode::Automatic.evaluate(&automatic, location), (None, None));
            assert_eq!(
                Mode::On.evaluate(&automatic, location),
                (Some(automatic.temperature), None)
            );
        }

        let coords = SolarCoordinates {
            latitude: 0.0,
            longitude: 0.0,
        };
        let location = Location::Fix(coords);
        let (_, next) = Mode::Automatic.evaluate(&automatic, location);
        assert!((1..=60).contains(&next.unwrap().as_secs()));
        assert_eq!(Mode::Off.evaluate(&automatic, location), (None, None));
    }
}
