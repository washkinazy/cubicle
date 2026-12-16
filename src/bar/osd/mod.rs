mod audio;
mod hardware;

use std::time::Duration;

use iced::{
    Alignment, Element, Length, Subscription, Task, border,
    widget::{column, container, progress_bar, row, space, text},
    window::Id,
};
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, NewLayerShellSettings,
};
use tokio::time::{Instant, sleep_until};

use crate::config::{Osd, Theme};

use super::{Message, style};

const WIDTH: u32 = 288;
const HEIGHT: u32 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Volume { percent: u16, muted: bool },
    Microphone { muted: bool },
    Brightness(u16),
    Lock { key: LockKey, enabled: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LockKey {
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

pub(super) fn subscribe(config: Osd) -> Subscription<Message> {
    if !config.enabled {
        return Subscription::none();
    }

    let mut subscriptions = Vec::new();
    if config.volume || config.microphone {
        let sources = audio::Sources {
            output: config.volume,
            microphone: config.microphone,
        };
        subscriptions
            .push(Subscription::run_with(sources, audio::subscribe).map(Message::OsdEvent));
    }
    if config.brightness || config.lock_keys {
        let sources = hardware::Sources {
            brightness: config.brightness,
            lock_keys: config.lock_keys,
        };
        subscriptions
            .push(Subscription::run_with(sources, hardware::subscribe).map(Message::OsdEvent));
    }
    Subscription::batch(subscriptions)
}

pub(super) struct Overlay {
    pub id: Id,
    event: Event,
    deadline: Instant,
}

impl Overlay {
    pub fn open(event: Event, config: Osd) -> (Self, Task<Message>) {
        let (id, open) = Message::layershell_open(NewLayerShellSettings {
            size: LayerSize::px(WIDTH, HEIGHT),
            layer: Layer::Overlay,
            anchor: Anchor::Bottom,
            exclusive_zone: Some(0),
            margin: Some((0, 0, i32::from(config.bottom_margin), 0)),
            keyboard_interactivity: KeyboardInteractivity::None,
            output_option: Default::default(),
            events_transparent: true,
            namespace: Some("cubicle-osd".to_string()),
            blur_option: Default::default(),
        });
        let overlay = Self {
            id,
            event,
            deadline: deadline(config),
        };
        let task = Task::batch([open, overlay.timer()]);
        (overlay, task)
    }

    pub fn refresh(&mut self, event: Event, config: Osd) {
        self.event = event;
        self.deadline = deadline(config);
    }

    pub fn timer(&self) -> Task<Message> {
        let id = self.id;
        Task::perform(sleep_until(self.deadline), move |()| {
            Message::OsdElapsed(id)
        })
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub fn view<'a>(&self, theme: &'a Theme) -> Element<'a, Message> {
        let (label, status, meter) = match self.event {
            Event::Volume { percent, muted } => (
                "Volume",
                if muted {
                    "Muted".to_owned()
                } else {
                    format!("{percent}%")
                },
                Some((percent, muted)),
            ),
            Event::Microphone { muted } => (
                "Microphone",
                if muted { "Muted" } else { "Unmuted" }.to_owned(),
                None,
            ),
            Event::Brightness(percent) => {
                ("Brightness", format!("{percent}%"), Some((percent, false)))
            }
            Event::Lock { key, enabled } => (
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
        let heading = row![
            text(label).size(16),
            space::horizontal(),
            text(status).size(15).color(style::color(status_color)),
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

fn deadline(config: Osd) -> Instant {
    Instant::now() + Duration::from_millis(config.timeout_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refreshing_overlay_reuses_surface_and_replaces_expired_deadline() {
        let config = Osd::default();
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
