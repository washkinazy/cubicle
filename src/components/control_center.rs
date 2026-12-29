use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use iced::{
    Alignment, Border, Color, Element, Length,
    widget::{
        Column, Row, Text, button, column, container, row, scrollable, slider, text, toggler,
    },
};

use crate::{
    config,
    ui::{fonts, style},
};

use super::{audio, bluetooth, idle, network, night_light};

pub(crate) const WIDTH: u32 = 420;
pub(crate) const HEIGHT: u32 = 324;
const GAIN_SETTLE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub(crate) enum Message {
    Audio(audio::Action),
    Gain(audio::Direction, Arc<str>, u16),
    GainReady,
    Network(network::Message),
    Bluetooth(bluetooth::Message),
    DoNotDisturb,
    ToggleIdles,
    ToggleNightLight,
}

pub(crate) struct ControlCenter {
    pub audio: audio::Snapshot,
    pub idle: idle::Status,
    pub night_light: night_light::Status,
    pub do_not_disturb: Option<bool>,
    has_idles: bool,
    has_night_light: bool,
    night_light_scheduled: bool,
    has_notifications: bool,
    separate_audio: bool,
    audio_pending: Option<u64>,
    audio_sequence: u64,
    audio_failed: bool,
    output_gain: Option<Gain>,
    input_gain: Option<Gain>,
    applying_gain: Option<Gain>,
    gain_timer: bool,
}

struct Gain {
    name: Arc<str>,
    percent: u16,
    ready: Instant,
    direction: audio::Direction,
}

pub(crate) enum GainUpdate {
    Idle,
    Wait(Duration),
    Apply(audio::Action),
}

impl ControlCenter {
    pub fn new(config: &config::Config) -> Self {
        Self {
            audio: audio::Snapshot::default(),
            idle: idle::Status::default(),
            night_light: night_light::Status::default(),
            do_not_disturb: None,
            has_idles: config.idle.enabled,
            has_night_light: config.night_light.enabled,
            night_light_scheduled: config.night_light.schedule.is_some()
                || config.night_light.solar.is_some(),
            has_notifications: config.notifications.enabled,
            separate_audio: config.bar.layout.contains(config::BarItem::Audio),
            audio_pending: None,
            audio_sequence: 0,
            audio_failed: false,
            output_gain: None,
            input_gain: None,
            applying_gain: None,
            gain_timer: false,
        }
    }

    pub fn separate_audio_visible(&self) -> bool {
        self.separate_audio && self.audio.available()
    }

    pub fn bar_detail(&self, show_dnd: bool) -> Option<String> {
        let mut status = Vec::new();
        if !self.separate_audio_visible() {
            if let Some(output) = &self.audio.output {
                status.push(if output.state.muted {
                    "Volume muted".to_owned()
                } else {
                    format!("Volume {}%", output.state.percent)
                });
            }
            if self.audio.microphone.as_ref().is_some_and(|mic| mic.state) {
                status.push("Mic muted".into());
            }
        }
        if show_dnd && self.do_not_disturb == Some(true) {
            status.push("Do Not Disturb on".into());
        }
        (!status.is_empty()).then(|| status.join(" · "))
    }

    pub fn bar_indicator<'a, Message: 'a>(&self, show_dnd: bool) -> Row<'a, Message> {
        let mut content = if self.separate_audio_visible() {
            row![fonts::bar_glyph(fonts::Icon::Controls, "Controls")]
        } else {
            audio::view::indicator(&self.audio, fonts::Icon::Controls, "Controls")
        };
        if show_dnd && self.do_not_disturb == Some(true) {
            content = content.push(fonts::bar_glyph(fonts::Icon::NotificationsMuted, "DND"));
        }
        content.spacing(5).align_y(Alignment::Center)
    }

    pub fn audio_panel<'a>(&self, theme: &'a config::Theme) -> Element<'a, audio::Action> {
        audio::view::panel(
            &self.audio,
            theme,
            self.audio_pending.is_none(),
            self.audio_failed,
        )
    }

    pub fn begin_audio_change(&mut self, action: &audio::Action) -> Option<u64> {
        if self.audio_pending.is_some() || !action.matches(&self.audio) {
            return None;
        }
        self.audio_failed = false;
        self.audio_sequence = self.audio_sequence.wrapping_add(1);
        self.audio_pending = Some(self.audio_sequence);
        Some(self.audio_sequence)
    }

    pub fn finish_audio_command(&mut self, sequence: u64, success: bool) {
        if self.audio_pending == Some(sequence) {
            self.audio_failed = !success;
        }
    }

    pub fn observe_audio(&mut self, update: audio::Update) -> audio::Snapshot {
        if let Some(confirmation) = update.confirmation
            && self.audio_pending == Some(confirmation)
        {
            self.audio_pending = None;
            self.applying_gain = None;
        }
        if self.output_gain.as_ref().is_some_and(|gain| {
            update
                .snapshot
                .output
                .as_ref()
                .is_none_or(|device| device.name != gain.name)
        }) {
            self.output_gain = None;
        }
        if self.input_gain.as_ref().is_some_and(|gain| {
            update
                .snapshot
                .input_volume
                .as_ref()
                .is_none_or(|device| device.name != gain.name)
        }) {
            self.input_gain = None;
        }
        std::mem::replace(&mut self.audio, update.snapshot)
    }

    fn gain_device(&self, direction: audio::Direction) -> Option<&audio::Device<audio::Volume>> {
        match direction {
            audio::Direction::Output => self.audio.output.as_ref(),
            audio::Direction::Input => self.audio.input_volume.as_ref(),
        }
    }

    pub(crate) fn queue_gain(
        &mut self,
        direction: audio::Direction,
        name: Arc<str>,
        percent: u16,
        now: Instant,
    ) {
        if !self
            .gain_device(direction)
            .is_some_and(|device| device.name == name)
        {
            return;
        }
        let gain = Some(Gain {
            direction,
            name,
            percent: percent.min(100),
            ready: now + GAIN_SETTLE,
        });
        match direction {
            audio::Direction::Output => self.output_gain = gain,
            audio::Direction::Input => self.input_gain = gain,
        }
    }

    pub(crate) fn gain_timer_elapsed(&mut self) {
        self.gain_timer = false;
    }

    pub(crate) fn closed(&mut self) {
        self.output_gain = None;
        self.input_gain = None;
        self.applying_gain = None;
        self.gain_timer = false;
    }

    pub(crate) fn next_gain(&mut self, now: Instant) -> GainUpdate {
        if self.audio_pending.is_some() || self.gain_timer {
            return GainUpdate::Idle;
        }
        let draft = match (&self.output_gain, &self.input_gain) {
            (Some(output), Some(input)) if input.ready < output.ready => &mut self.input_gain,
            (Some(_), _) => &mut self.output_gain,
            _ => &mut self.input_gain,
        };
        let Some(gain) = draft.as_ref() else {
            return GainUpdate::Idle;
        };
        if gain.ready > now {
            self.gain_timer = true;
            return GainUpdate::Wait(gain.ready - now);
        }
        let gain = draft.take().unwrap();
        let Some(target) = self.gain_device(gain.direction).cloned() else {
            return GainUpdate::Idle;
        };
        let percent = gain.percent;
        let action = match gain.direction {
            audio::Direction::Output => audio::Action::OutputVolume { target, percent },
            audio::Direction::Input => audio::Action::InputVolume { target, percent },
        };
        self.applying_gain = Some(gain);
        GainUpdate::Apply(action)
    }

    pub fn view<'a>(
        &self,
        theme: &'a config::Theme,
        network: Option<&network::Panel>,
        bluetooth: Option<&bluetooth::Panel>,
    ) -> Element<'a, Message> {
        let mut rows = Vec::new();
        if let Some((on, action)) = network.and_then(network::Panel::networking_power) {
            rows.push(compact_switch_row(
                fonts::Icon::Ethernet,
                "Network",
                on,
                action.map(Message::Network),
                theme,
            ));
        }
        if let Some((on, action)) = bluetooth.and_then(bluetooth::Panel::quick_power) {
            rows.push(compact_switch_row(
                fonts::Icon::Bluetooth,
                "Bluetooth",
                on,
                action.map(Message::Bluetooth),
                theme,
            ));
        }
        self.session_controls(&mut rows, theme);

        if let Some(output) = &self.audio.output {
            rows.push(self.gain_row(
                audio::Direction::Output,
                "Volume",
                fonts::Icon::speaker(output.state.percent, output.state.muted),
                output,
                Some(audio::Action::OutputMute(output.clone())),
                theme,
            ));
        }
        if let Some(mic) = &self.audio.microphone {
            let mute = audio::Action::MicrophoneMute(mic.clone());
            let icon = if mic.state {
                fonts::Icon::MicrophoneMuted
            } else {
                fonts::Icon::Microphone
            };
            if let Some(gain) = self
                .audio
                .input_volume
                .as_ref()
                .filter(|gain| gain.name == mic.name)
            {
                rows.push(self.gain_row(
                    audio::Direction::Input,
                    "Mic",
                    icon,
                    gain,
                    Some(mute),
                    theme,
                ));
            } else {
                let action = self.audio_pending.is_none().then_some(Message::Audio(mute));
                rows.push(compact_switch_row(
                    icon,
                    "Microphone",
                    !mic.state,
                    action,
                    theme,
                ));
            }
        }
        let mut contents = Column::new().width(Length::Fill);
        for (index, item) in rows.into_iter().enumerate() {
            if index != 0 {
                contents = contents.push(separator(theme));
            }
            contents = contents.push(container(item).padding([7, 2]));
        }
        if self.audio_failed {
            contents = contents.push(
                container(detail("Could not change the audio device", theme)).padding([4, 2]),
            );
        }
        container(
            scrollable(contents)
                .direction(style::panel_scrollbar())
                .style(style::panel_scroll(theme))
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([8, 14])
        .style(move |_| style::panel_backdrop(theme))
        .into()
    }

    fn session_controls<'a>(&self, rows: &mut Vec<Element<'a, Message>>, theme: &'a config::Theme) {
        if self.has_night_light {
            rows.push(compact_switch_row(
                fonts::Icon::NightLight,
                "Night Light",
                self.night_light_on(),
                self.night_light
                    .available
                    .then_some(Message::ToggleNightLight),
                theme,
            ));
        }
        if self.has_idles {
            let phase = self.idle.phase;
            let on = matches!(phase, idle::Phase::Active | idle::Phase::Idle);
            let enabled = !matches!(phase, idle::Phase::Connecting | idle::Phase::Unavailable);
            rows.push(compact_switch_row(
                fonts::Icon::KeepAwake,
                "Idles",
                on,
                enabled.then_some(Message::ToggleIdles),
                theme,
            ));
        }
        if self.has_notifications {
            rows.push(compact_switch_row(
                fonts::Icon::NotificationsMuted,
                "Do Not Disturb",
                self.do_not_disturb.unwrap_or(false),
                self.do_not_disturb.map(|_| Message::DoNotDisturb),
                theme,
            ));
        }
    }

    fn night_light_on(&self) -> bool {
        self.night_light.available
            && (self.night_light.mode == night_light::Mode::On
                || (self.night_light.mode == night_light::Mode::Automatic
                    && self.night_light_scheduled))
    }

    fn gain_row<'a>(
        &self,
        direction: audio::Direction,
        label: &'static str,
        icon: fonts::Icon,
        device: &audio::Device<audio::Volume>,
        mute: Option<audio::Action>,
        theme: &'a config::Theme,
    ) -> Element<'a, Message> {
        let draft = match direction {
            audio::Direction::Output => self.output_gain.as_ref(),
            audio::Direction::Input => self.input_gain.as_ref(),
        };
        let percent = draft
            .filter(|gain| gain.name == device.name)
            .or_else(|| {
                self.applying_gain
                    .as_ref()
                    .filter(|gain| gain.direction == direction && gain.name == device.name)
            })
            .map_or(device.state.percent, |gain| gain.percent);
        let name = device.name.clone();
        let muted = device.state.muted;
        let slider = slider(0..=100, percent.min(100), move |value| {
            Message::Gain(direction, name.clone(), value)
        })
        .height(24)
        .style(move |iced_theme, status| {
            let mut appearance = slider::default(iced_theme, status).with_circular_handle(6);
            appearance.rail.width = 5.0;
            appearance.rail.backgrounds = (
                style::color(if muted { theme.muted } else { theme.accent }).into(),
                style::color(theme.muted).scale_alpha(0.32).into(),
            );
            appearance.rail.border = Border::default();
            appearance.handle.background = style::color(theme.foreground).into();
            appearance.handle.border_width = 0.0;
            appearance
        });
        let mute_action = mute
            .filter(|_| self.audio_pending.is_none())
            .map(Message::Audio);
        let icon = fonts::icon_glyph(icon, 16);
        let has_icon = icon.is_some();
        let mute_label = if has_icon {
            icon_rail(icon)
        } else {
            let fallback = if muted {
                text(format!("{label} muted"))
            } else {
                text(label)
            };
            fallback.size(fonts::standard_size(13)).into()
        };
        let mute_button = button(mute_label)
            .padding([2, 0])
            .style(style::bar_control(theme, false))
            .on_press_maybe(mute_action);
        let (leading, gain): (Element<'_, Message>, Element<'_, Message>) = if has_icon {
            (mute_button.into(), slider.into())
        } else {
            (
                icon_rail(None),
                column![mute_button, slider].width(Length::Fill).into(),
            )
        };
        row![
            leading,
            gain,
            text(format!("{percent}%")).size(fonts::standard_size(13)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }
}

fn icon_rail(glyph: Option<Text<'_>>) -> Element<'_, Message> {
    glyph.map_or_else(
        || container(column![]).width(24).into(),
        |glyph| container(glyph).center_x(24).into(),
    )
}

fn separator<'a>(theme: &'a config::Theme) -> Element<'a, Message> {
    container(column![])
        .width(Length::Fill)
        .height(1)
        .style(move |_| {
            container::Style::default().background(style::color(theme.muted).scale_alpha(0.22))
        })
        .into()
}

fn row_label(icon: fonts::Icon, label: &'static str) -> Row<'static, Message> {
    row![
        icon_rail(fonts::icon_glyph(icon, 16)),
        text(label)
            .size(fonts::standard_size(15))
            .width(Length::Fill),
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .spacing(8)
}

fn compact_switch_row<'a>(
    icon: fonts::Icon,
    label: &'static str,
    on: bool,
    action: Option<Message>,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    row![row_label(icon, label), panel_toggle(on, action, theme),]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
}

fn panel_toggle(on: bool, action: Option<Message>, theme: &config::Theme) -> Element<'_, Message> {
    toggler(on)
        .size(17)
        .on_toggle_maybe(action.map(|message| move |_| message.clone()))
        .style(move |iced_theme, status| {
            let mut appearance = toggler::default(iced_theme, status);
            let enabled = !matches!(status, toggler::Status::Disabled { .. });
            let track = if on { theme.accent } else { theme.muted };
            appearance.background = style::color(track)
                .scale_alpha(if on { 0.95 } else { 0.35 })
                .scale_alpha(if enabled { 1.0 } else { 0.55 })
                .into();
            appearance.foreground = style::color(theme.foreground)
                .scale_alpha(if enabled { 1.0 } else { 0.65 })
                .into();
            appearance.background_border_width = 0.0;
            appearance.foreground_border_width = 0.0;
            appearance.background_border_color = Color::TRANSPARENT;
            appearance.foreground_border_color = Color::TRANSPARENT;
            appearance
        })
        .into()
}

fn detail<'a>(label: impl Into<String>, theme: &config::Theme) -> Element<'a, Message> {
    text(label.into())
        .size(fonts::standard_size(13))
        .color(style::color(theme.muted))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_light_switch_stays_on_during_scheduled_daylight() {
        let mut config = config::Config::default();
        let mut controls = ControlCenter::new(&config);
        controls.night_light.available = true;
        assert!(!controls.night_light_on());

        controls.night_light.mode = night_light::Mode::On;
        assert!(controls.night_light_on());

        config.night_light.solar = Some(config::NightLightSolar::GeoClue);
        let mut controls = ControlCenter::new(&config);
        controls.night_light.available = true;
        assert!(controls.night_light_on());

        controls.night_light.mode = night_light::Mode::Off;
        assert!(!controls.night_light_on());
    }

    fn fixture_output(name: &str) -> audio::Snapshot {
        audio::Snapshot {
            output: Some(audio::Device {
                name: name.into(),
                state: audio::Volume {
                    percent: 50,
                    muted: false,
                    channels: vec![32768, 32768],
                },
            }),
            ..audio::Snapshot::default()
        }
    }

    #[test]
    fn slider_changes_coalesce_and_wait_for_the_active_write() {
        let mut center = ControlCenter::new(&config::Config::default());
        center.audio = fixture_output("fixture");
        let now = Instant::now();
        let direction = audio::Direction::Output;
        center.queue_gain(direction, "fixture".into(), 60, now);
        assert!(matches!(
            center.next_gain(now),
            GainUpdate::Wait(GAIN_SETTLE)
        ));

        center.queue_gain(direction, "fixture".into(), 70, now + GAIN_SETTLE / 2);
        center.gain_timer_elapsed();
        assert!(matches!(
            center.next_gain(now + GAIN_SETTLE),
            GainUpdate::Wait(_)
        ));
        center.gain_timer_elapsed();
        let write_at = now + GAIN_SETTLE * 2;
        let GainUpdate::Apply(action) = center.next_gain(write_at) else {
            panic!("expected the settled slider value");
        };
        assert!(matches!(
            action,
            audio::Action::OutputVolume { percent: 70, .. }
        ));
        let sequence = center.begin_audio_change(&action).unwrap();
        center.queue_gain(direction, "fixture".into(), 80, write_at);
        let next_write = write_at + GAIN_SETTLE;
        let mut snapshot = fixture_output("fixture");
        snapshot.output.as_mut().unwrap().state.percent = 70;
        let mute = audio::Action::OutputMute(snapshot.output.clone().unwrap());
        center.finish_audio_command(sequence, true);
        for confirmation in [None, Some(sequence.wrapping_add(1))] {
            center.observe_audio(audio::Update {
                snapshot: snapshot.clone(),
                confirmation,
            });
            assert!(matches!(center.next_gain(next_write), GainUpdate::Idle));
            assert!(center.begin_audio_change(&mute).is_none());
        }
        center.observe_audio(audio::Update {
            snapshot: snapshot.clone(),
            confirmation: Some(sequence),
        });
        let GainUpdate::Apply(action) = center.next_gain(next_write) else {
            panic!("expected the queued slider value after confirmation");
        };
        assert!(matches!(
            &action,
            audio::Action::OutputVolume { target, percent: 80 }
                if Some(target) == snapshot.output.as_ref()
        ));
        assert!(center.begin_audio_change(&action).is_some());
    }

    #[test]
    fn closing_or_replacing_a_device_discards_slider_drafts() {
        let mut center = ControlCenter::new(&config::Config::default());
        center.audio = fixture_output("fixture");
        let now = Instant::now();
        center.queue_gain(audio::Direction::Output, "fixture".into(), 60, now);
        for device in ["replacement", "fixture"] {
            center.observe_audio(audio::Update {
                snapshot: fixture_output(device),
                confirmation: None,
            });
        }
        assert!(matches!(
            center.next_gain(now + GAIN_SETTLE),
            GainUpdate::Idle
        ));
        center.queue_gain(audio::Direction::Output, "fixture".into(), 65, now);
        center.closed();
        assert!(matches!(
            center.next_gain(now + GAIN_SETTLE),
            GainUpdate::Idle
        ));
    }
}
