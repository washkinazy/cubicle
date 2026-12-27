use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use iced::{
    Alignment, Border, Color, Element, Length,
    widget::{Column, Row, button, column, container, row, scrollable, slider, text, toggler},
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
    Wifi(network::Message),
    Bluetooth(bluetooth::Message),
    NetworkDetails,
    BluetoothDetails,
    DoNotDisturb,
    KeepAwake { timed: bool },
    NightLight { automatic: bool },
    Clipboard,
    Notifications,
    Wallpaper,
}

pub(crate) struct ControlCenter {
    pub audio: audio::Snapshot,
    pub idle: idle::Status,
    pub night_light: night_light::Status,
    pub do_not_disturb: Option<bool>,
    keep_awake_minutes: Option<u32>,
    has_night_light: bool,
    has_notifications: bool,
    has_clipboard: bool,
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
            keep_awake_minutes: config
                .idle
                .enabled
                .then_some(config.idle.keep_awake_minutes),
            has_night_light: config.night_light.enabled,
            has_notifications: config.notifications.enabled,
            has_clipboard: config.clipboard.enabled,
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

    pub fn bar_detail(&self) -> Option<String> {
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
        if self.do_not_disturb == Some(true) {
            status.push("Do Not Disturb on".into());
        }
        (!status.is_empty()).then(|| status.join(" · "))
    }

    pub fn bar_indicator<'a, Message: 'a>(&self) -> Row<'a, Message> {
        let mut content = if self.separate_audio_visible() {
            row![fonts::bar_glyph(fonts::Icon::Controls, "Controls")]
        } else {
            audio::view::indicator(&self.audio, fonts::Icon::Controls, "Controls")
        };
        if self.do_not_disturb == Some(true) {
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
        if let Some((on, action, status)) = network.and_then(network::Panel::quick_power) {
            rows.push(switch_row(
                fonts::Icon::Wifi,
                "Wi-Fi",
                on,
                action.map(Message::Wifi),
                status.map(str::to_owned),
                link("Networks", Some(Message::NetworkDetails), theme),
                theme,
            ));
        } else if network.is_some_and(|panel| panel.status().available) {
            rows.push(
                row![
                    row_label(fonts::Icon::Ethernet, "Network", None, theme),
                    link("Networks", Some(Message::NetworkDetails), theme),
                ]
                .align_y(Alignment::Center)
                .into(),
            );
        }
        if let Some((on, action, status)) = bluetooth.and_then(bluetooth::Panel::quick_power) {
            rows.push(switch_row(
                fonts::Icon::Bluetooth,
                "Bluetooth",
                on,
                action.map(Message::Bluetooth),
                status.map(str::to_owned),
                link("Devices", Some(Message::BluetoothDetails), theme),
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
                rows.push(switch_row(
                    icon,
                    "Microphone",
                    !mic.state,
                    self.audio_pending.is_none().then_some(Message::Audio(mute)),
                    None,
                    column![].into(),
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
        let mut links = row![link("Wallpaper", Some(Message::Wallpaper), theme)].spacing(8);
        if self.has_clipboard {
            links = links.push(link("Clipboard", Some(Message::Clipboard), theme));
        }
        if self.has_notifications {
            links = links.push(link("Notifications", Some(Message::Notifications), theme));
        }
        contents = contents
            .push(separator(theme))
            .push(container(links.wrap()).padding([5, 2]));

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
            let status = self.night_light;
            let detail =
                (!status.available || status.paused_for.is_some() || status.location.is_some())
                    .then(|| status.detail());
            rows.push(switch_row(
                fonts::Icon::NightLight,
                "Night Light",
                status.warm,
                status
                    .available
                    .then_some(Message::NightLight { automatic: false }),
                detail,
                link(
                    if status.mode == night_light::Mode::Automatic {
                        "Auto"
                    } else {
                        "Automatic"
                    },
                    (status.available && status.mode != night_light::Mode::Automatic)
                        .then_some(Message::NightLight { automatic: true }),
                    theme,
                ),
                theme,
            ));
        }
        if let Some(minutes) = self.keep_awake_minutes {
            let phase = self.idle.phase;
            let awake = matches!(phase, idle::Phase::Awake { .. });
            let enabled = !matches!(phase, idle::Phase::Connecting | idle::Phase::Unavailable);
            rows.push(switch_row(
                fonts::Icon::KeepAwake,
                "Keep Awake",
                awake,
                enabled.then_some(Message::KeepAwake { timed: false }),
                (awake || !enabled).then(|| self.idle.detail()),
                link(
                    format!("{minutes} min"),
                    (enabled && !awake).then_some(Message::KeepAwake { timed: true }),
                    theme,
                ),
                theme,
            ));
        }
        if self.has_notifications {
            rows.push(switch_row(
                fonts::Icon::NotificationsMuted,
                "Do Not Disturb",
                self.do_not_disturb.unwrap_or(false),
                self.do_not_disturb.map(|_| Message::DoNotDisturb),
                self.do_not_disturb
                    .is_none()
                    .then(|| "Notification service unavailable".to_owned()),
                column![].into(),
                theme,
            ));
        }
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
        row![
            fonts::glyph(icon, label, 16),
            slider,
            text(format!("{percent}%")).size(fonts::standard_size(13)),
            link(if muted { "Unmute" } else { "Mute" }, mute_action, theme),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }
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

fn row_label<'a>(
    icon: fonts::Icon,
    label: &'static str,
    status: Option<String>,
    theme: &'a config::Theme,
) -> Row<'a, Message> {
    let icon = fonts::icon_glyph(icon, 16).map_or_else(
        || container(column![]).width(24),
        |glyph| container(glyph).center_x(24),
    );
    let mut label = column![text(label).size(fonts::standard_size(15))];
    if let Some(status) = status {
        label = label.push(detail(status, theme));
    }
    row![icon, label.width(Length::Fill)]
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .spacing(8)
}

fn switch_row<'a>(
    icon: fonts::Icon,
    label: &'static str,
    on: bool,
    action: Option<Message>,
    status: Option<String>,
    secondary: Element<'a, Message>,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    let toggle = toggler(on)
        .size(17)
        .on_toggle_maybe(action.clone().map(|message| move |_| message.clone()))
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
        });
    row![
        row_label(icon, label, status, theme),
        secondary,
        detail(if on { "On" } else { "Off" }, theme),
        toggle,
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn detail<'a>(label: impl Into<String>, theme: &config::Theme) -> Element<'a, Message> {
    text(label.into())
        .size(fonts::standard_size(13))
        .color(style::color(theme.muted))
        .into()
}

fn link<'a>(
    label: impl Into<String>,
    message: Option<Message>,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    button(text(label.into()).size(fonts::standard_size(13)))
        .padding([3, 4])
        .style(style::bar_control(theme, false))
        .on_press_maybe(message)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(matches!(center.next_gain(next_write), GainUpdate::Idle));

        let mut snapshot = fixture_output("fixture");
        snapshot.output.as_mut().unwrap().state.percent = 70;
        center.observe_audio(audio::Update {
            snapshot: snapshot.clone(),
            confirmation: Some(sequence),
        });
        assert!(matches!(
            center.next_gain(next_write),
            GainUpdate::Apply(audio::Action::OutputVolume { target, percent: 80 })
                if Some(&target) == snapshot.output.as_ref()
        ));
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

    #[test]
    fn audio_controls_wait_for_the_requested_observer_confirmation() {
        let mut center = ControlCenter::new(&config::Config::default());
        let muted = audio::Device {
            name: "fixture_input".into(),
            state: true,
        };
        let snapshot = audio::Snapshot {
            output: None,
            microphone: Some(muted.clone()),
            ..audio::Snapshot::default()
        };
        let action = audio::Action::MicrophoneMute(muted);
        center.observe_audio(audio::Update {
            snapshot: snapshot.clone(),
            confirmation: None,
        });
        let sequence = center.begin_audio_change(&action).unwrap();
        center.finish_audio_command(sequence, true);
        for confirmation in [None, Some(sequence.wrapping_add(1))] {
            center.observe_audio(audio::Update {
                snapshot: snapshot.clone(),
                confirmation,
            });
            assert!(center.begin_audio_change(&action).is_none());
        }
        center.observe_audio(audio::Update {
            snapshot,
            confirmation: Some(sequence),
        });
        assert!(center.begin_audio_change(&action).is_some());
    }
}
