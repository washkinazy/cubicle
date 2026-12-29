mod hardware;

pub(crate) use hardware::backlight_available;

use std::time::Duration;

use iced::{
    Alignment, Element, Length, Subscription, Task, border,
    widget::{Row, Text, container, progress_bar, row, text},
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

const WIDTH: u32 = 232;
const HEIGHT: u32 = 52;
const ICON_SIZE: u16 = 20;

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
        let content = match self.event {
            Event::Volume { percent, muted } => level(
                fonts::Icon::speaker(percent, muted),
                if muted { "Volume muted" } else { "Volume" },
                if muted { 0 } else { percent },
                muted,
                theme,
            ),
            Event::Brightness(percent) => {
                level(fonts::Icon::Brightness, "Brightness", percent, false, theme)
            }
            Event::Microphone { muted } => {
                let (icon, label) = if muted {
                    (fonts::Icon::MicrophoneMuted, "Mic muted")
                } else {
                    (fonts::Icon::Microphone, "Mic on")
                };
                let color = state_color(theme, muted);
                let icon = fonts::icon_glyph(icon, ICON_SIZE)
                    .map(|glyph| Element::from(glyph.color(color)));
                Row::with_children(icon)
                    .push(text(label).size(fonts::standard_size(14)).color(color))
            }
            Event::Lock { key, enabled } => {
                let icon = fonts::icon_glyph(fonts::Icon::Keyboard, ICON_SIZE).map(Element::from);
                Row::with_children(icon)
                    .push(text(key.label()).size(fonts::standard_size(14)))
                    .push(
                        text(if enabled { "On" } else { "Off" })
                            .size(fonts::standard_size(14))
                            .color(state_color(theme, !enabled)),
                    )
            }
        };
        container(content.spacing(10).align_y(Alignment::Center))
            .padding([4, 12])
            .center(Length::Fill)
            .style(move |_| style::osd(theme))
            .into()
    }
}

fn level<'a>(
    icon: fonts::Icon,
    fallback: &'static str,
    percent: u16,
    muted: bool,
    theme: &Theme,
) -> Row<'a, Message> {
    let accent = state_color(theme, muted);
    let track = style::color(theme.background);
    row![
        symbol(icon, fallback).color(accent),
        progress_bar(0.0..=100.0, f32::from(percent.min(100)))
            .girth(8)
            .style(move |_| progress_bar::Style {
                background: track.into(),
                bar: accent.into(),
                border: border::rounded(0),
            }),
        text(format!("{percent}%"))
            .font(fonts::monospace())
            .size(fonts::monospace_size(13))
            .color(accent),
    ]
}

fn symbol(icon: fonts::Icon, fallback: &str) -> Text<'_> {
    fonts::icon_glyph(icon, ICON_SIZE)
        .unwrap_or_else(|| text(fallback).size(fonts::standard_size(14)))
}

fn state_color(theme: &Theme, inactive: bool) -> iced::Color {
    style::color(if inactive { theme.muted } else { theme.accent })
}

fn deadline(config: config::Osd) -> Instant {
    Instant::now() + Duration::from_millis(config.timeout_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_renders_distinct_states_and_square_accent_corners() {
        use iced::{
            Color, Font, Pixels, Rectangle, Size,
            advanced::{
                Layout, layout, mouse,
                renderer::{Headless, Style},
                widget::Tree,
            },
        };

        let theme = Theme::default();
        let render = |event| {
            let (overlay, _) = Overlay::open(event, config::Osd::default());
            let mut element = overlay.view(&theme);
            let mut renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
            let mut tree = Tree::new(element.as_widget());
            let bounds = Size::new(WIDTH as f32, HEIGHT as f32);
            let node = element.as_widget_mut().layout(
                &mut tree,
                &renderer,
                &layout::Limits::new(bounds, bounds),
            );
            if matches!(event, Event::Volume { .. } | Event::Brightness(_)) {
                let content = Layout::new(&node).children().next().unwrap();
                let mut children = content.children().skip(1);
                let meter = children.next().unwrap().bounds();
                let percent = children.next().unwrap().bounds();
                assert!(meter.width > 0.0 && percent.width > 0.0);
                assert!(percent.x >= meter.x + meter.width);
                assert!(percent.x + percent.width <= bounds.width);
            }
            element.as_widget().draw(
                &tree,
                &mut renderer,
                &iced::Theme::Dark,
                &Style {
                    text_color: Color::WHITE,
                },
                Layout::new(&node),
                mouse::Cursor::Unavailable,
                &Rectangle::with_size(bounds),
            );
            let pixels = renderer.screenshot(Size::new(WIDTH, HEIGHT), 1.0, Color::TRANSPARENT);
            let surface = [theme.surface.0, theme.surface.1, theme.surface.2, 255];
            let accent = [theme.accent.0, theme.accent.1, theme.accent.2, 255];
            let stride = WIDTH as usize * 4;
            let middle_row = (HEIGHT as usize / 2) * stride;
            let middle_column = (WIDTH as usize / 2) * 4;
            for offset in [
                0,
                stride - 4,
                pixels.len() - stride,
                pixels.len() - 4,
                middle_column,
                middle_row,
                middle_row + stride - 4,
                pixels.len() - stride + middle_column,
            ] {
                // The renderer can antialias the frame against the opaque fill.
                let pixel = &pixels[offset..offset + 4];
                assert_eq!(pixel[3], 255);
                assert_ne!(pixel, surface);
                for channel in 0..3 {
                    let fill = surface[channel];
                    let frame = accent[channel];
                    assert!((fill.min(frame)..=fill.max(frame)).contains(&pixel[channel]));
                }
            }
            let inner = 2 * stride + 8;
            assert_eq!(pixels[inner..inner + 4], surface);
            pixels
        };

        let meter_pixels = |level| {
            let accent = [theme.accent.0, theme.accent.1, theme.accent.2, 255];
            render(Event::Brightness(level))
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|&&pixel| pixel == accent)
                .count()
        };
        assert!(meter_pixels(80) > meter_pixels(20));

        let volume = |percent, muted| Event::Volume { percent, muted };
        assert!(render(volume(100, false)) != render(volume(126, false)));
        assert!(render(volume(100, true)) == render(volume(126, true)));

        let lock = |enabled| Event::Lock {
            key: LockKey::Caps,
            enabled,
        };
        assert!(render(lock(true)) != render(lock(false)));
    }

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
            ..audio::Snapshot::default()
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
