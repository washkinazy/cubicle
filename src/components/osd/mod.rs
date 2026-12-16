mod hardware;

pub(crate) use hardware::backlight_available;

use std::time::Duration;

use iced::{
    Alignment, Element, Length, Subscription, Task, border,
    widget::{column, container, progress_bar, row, space, text},
    window::{self, Id},
};
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
};
use tokio::time::{Instant, sleep_until};

use crate::{
    components::audio,
    config::{self, Theme},
    ui::{fonts, style},
};

const WIDTH: u32 = 288;
const HEIGHT: u32 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Volume { percent: u16, muted: bool },
    Microphone { muted: bool },
    Brightness(u16),
    Lock { key: LockKey, enabled: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockKey {
    Caps,
    Num,
    Scroll,
}

impl LockKey {
    const fn label(self) -> &'static str {
        match self {
            Self::Caps => "Caps Lock",
            Self::Num => "Num Lock",
            Self::Scroll => "Scroll Lock",
        }
    }
}

fn subscribe(config: config::Osd) -> Subscription<Message> {
    if !config.enabled || !(config.brightness || config.lock_keys) {
        return Subscription::none();
    }

    let sources = hardware::Sources {
        brightness: config.brightness,
        lock_keys: config.lock_keys,
    };
    Subscription::run_with(sources, hardware::subscribe).map(Message::Event)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Message {
    Event(Event),
    Elapsed(Id),
}

pub(crate) enum Action {
    Task(Task<Message>),
    Open {
        id: Id,
        settings: NewLayerShellSettings,
        timer: Task<Message>,
    },
}

pub(crate) struct Osd {
    config: config::Osd,
    overlay: Option<Overlay>,
}

impl Osd {
    pub fn new(config: config::Osd) -> Self {
        Self {
            config,
            overlay: None,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        subscribe(self.config)
    }

    pub fn audio_update(
        &mut self,
        previous: &audio::Snapshot,
        current: &audio::Snapshot,
    ) -> Action {
        let event = if self.config.enabled {
            audio_event(self.config, previous, current)
        } else {
            None
        };
        event.map_or_else(
            || Action::Task(Task::none()),
            |event| self.update(Message::Event(event)),
        )
    }

    pub fn update(&mut self, message: Message) -> Action {
        match message {
            Message::Event(event) => {
                if let Some(overlay) = &mut self.overlay {
                    overlay.refresh(event, self.config);
                } else {
                    let (overlay, settings) = Overlay::open(event, self.config);
                    let id = overlay.id;
                    let timer = overlay.timer();
                    self.overlay = Some(overlay);
                    return Action::Open {
                        id,
                        settings,
                        timer,
                    };
                }
            }
            Message::Elapsed(id) => {
                if let Some(overlay) = &self.overlay
                    && overlay.id == id
                {
                    if !overlay.expired() {
                        return Action::Task(overlay.timer());
                    }
                    self.overlay = None;
                    return Action::Task(window::close(id));
                }
            }
        }
        Action::Task(Task::none())
    }

    pub fn owns(&self, id: Id) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|overlay| overlay.id == id)
    }

    pub fn window_closed(&mut self, id: Id) {
        if self.owns(id) {
            self.overlay = None;
        }
    }

    pub fn view<'a>(&'a self, id: Id, theme: &'a Theme) -> Option<Element<'a, Message>> {
        self.overlay
            .as_ref()
            .filter(|overlay| overlay.id == id)
            .map(|overlay| overlay.view(theme))
    }
}

fn audio_event(
    config: config::Osd,
    previous: &audio::Snapshot,
    current: &audio::Snapshot,
) -> Option<Event> {
    if config.microphone
        && let (Some(old), Some(current)) = (&previous.microphone, &current.microphone)
        && old.name == current.name
        && old.state != current.state
    {
        return Some(Event::Microphone {
            muted: current.state,
        });
    }
    if config.volume
        && let (Some(old), Some(current)) = (&previous.output, &current.output)
        && old.name == current.name
        && (old.state.percent, old.state.muted) != (current.state.percent, current.state.muted)
    {
        return Some(Event::Volume {
            percent: current.state.percent,
            muted: current.state.muted,
        });
    }
    None
}

struct Overlay {
    id: Id,
    event: Event,
    deadline: Instant,
}

impl Overlay {
    fn open(event: Event, config: config::Osd) -> (Self, NewLayerShellSettings) {
        let settings = NewLayerShellSettings {
            size: LayerSize::px(WIDTH, HEIGHT),
            layer: Layer::Overlay,
            anchor: Anchor::Bottom,
            exclusive_zone: Some(0),
            margin: Some(Margin {
                bottom: i32::from(config.bottom_margin),
                ..Margin::default()
            }),
            keyboard_interactivity: KeyboardInteractivity::None,
            output_option: Default::default(),
            events_transparent: true,
            namespace: Some("cubicle-osd".to_string()),
            blur_option: Default::default(),
        };
        let overlay = Self {
            id: Id::unique(),
            event,
            deadline: deadline(config),
        };
        (overlay, settings)
    }

    fn refresh(&mut self, event: Event, config: config::Osd) {
        self.event = event;
        self.deadline = deadline(config);
    }

    fn timer(&self) -> Task<Message> {
        let id = self.id;
        Task::perform(sleep_until(self.deadline), move |()| Message::Elapsed(id))
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn view<'a>(&self, theme: &'a Theme) -> Element<'a, Message> {
        let (icon, label, status, meter) = match self.event {
            Event::Volume { percent, muted } => (
                fonts::Icon::Volume,
                "Volume",
                if muted {
                    "Muted".to_owned()
                } else {
                    format!("{percent}%")
                },
                Some((percent, muted)),
            ),
            Event::Microphone { muted } => (
                fonts::Icon::Microphone,
                "Microphone",
                if muted { "Muted" } else { "Unmuted" }.to_owned(),
                None,
            ),
            Event::Brightness(percent) => (
                fonts::Icon::Brightness,
                "Brightness",
                format!("{percent}%"),
                Some((percent, false)),
            ),
            Event::Lock { key, enabled } => (
                fonts::Icon::Keyboard,
                key.label(),
                if enabled { "On" } else { "Off" }.to_owned(),
                None,
            ),
        };

        let status_color = if matches!(
            self.event,
            Event::Lock { enabled: false, .. }
                | Event::Volume { muted: true, .. }
                | Event::Microphone { muted: true }
        ) {
            theme.muted
        } else {
            theme.accent
        };
        let status = if matches!(
            self.event,
            Event::Volume { muted: false, .. } | Event::Brightness(_)
        ) {
            text(status)
                .font(fonts::monospace())
                .size(fonts::monospace_size(15))
        } else {
            text(status).size(fonts::standard_size(15))
        };
        let heading = row![
            fonts::label(icon, label, 16),
            space::horizontal(),
            status.color(style::color(status_color)),
        ]
        .align_y(Alignment::Center);
        let mut content = column![heading].spacing(10);
        if let Some((percent, muted)) = meter {
            let accent = style::color(if muted { theme.muted } else { theme.accent });
            content = content.push(
                progress_bar(0.0..=100.0, f32::from(percent).min(100.0))
                    .girth(6)
                    .style(move |_| progress_bar::Style {
                        background: style::color(theme.background).into(),
                        bar: accent.into(),
                        border: border::rounded(3),
                    }),
            );
        }

        container(content)
            .width(Length::Fill)
            .center_y(Length::Fill)
            .padding([12, 16])
            .style(move |_| style::card(theme))
            .into()
    }
}

fn deadline(config: config::Osd) -> Instant {
    Instant::now() + Duration::from_millis(config.timeout_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_osd_ignores_baselines_and_respects_disabled_sources() {
        let track = |sink: &str, source: &str, muted| audio::Snapshot {
            output: Some(audio::Device {
                name: sink.into(),
                state: audio::Volume {
                    percent: 45,
                    muted,
                    channels: vec![29491],
                },
            }),
            microphone: Some(audio::Device {
                name: source.into(),
                state: muted,
            }),
        };
        let playing = track("speakers", "microphone", false);
        let muted = track("speakers", "microphone", true);
        let other = track("headphones", "headset", true);
        let mut config = config::Osd::default();
        assert_eq!(
            audio_event(config, &audio::Snapshot::default(), &playing),
            None
        );
        assert_eq!(
            audio_event(config, &playing, &audio::Snapshot::default()),
            None
        );
        assert_eq!(audio_event(config, &playing, &other), None);
        assert_eq!(
            audio_event(config, &playing, &muted),
            Some(Event::Microphone { muted: true })
        );
        config.microphone = false;
        assert_eq!(
            audio_event(config, &playing, &muted),
            Some(Event::Volume {
                percent: 45,
                muted: true
            })
        );
        config.volume = false;
        assert_eq!(audio_event(config, &playing, &muted), None);
    }

    #[tokio::test]
    async fn refreshing_overlay_reuses_surface_and_replaces_expired_deadline() {
        let config = config::Osd::default();
        let (mut overlay, _open) = Overlay::open(Event::Brightness(50), config);
        let id = overlay.id;

        overlay.deadline = Instant::now() - Duration::from_millis(1);
        assert!(overlay.expired());

        let next = Event::Volume {
            percent: 60,
            muted: true,
        };
        overlay.refresh(next, config);
        assert_eq!(overlay.id, id);
        assert_eq!(overlay.event, next);
        assert!(!overlay.expired());
    }
}
