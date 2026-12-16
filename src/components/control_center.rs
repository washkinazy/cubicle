use iced::{
    Alignment, Element, Length, border, mouse,
    widget::{
        Row, button, column, container, mouse_area, progress_bar, row, scrollable, space, text,
    },
};

use crate::{
    config,
    ui::{fonts, style},
};

use super::{audio, idle, night_light};

#[derive(Clone, Debug)]
pub(crate) enum Message {
    Audio(audio::Action),
    DoNotDisturb,
    KeepAwake { timed: bool },
    NightLight { automatic: bool },
    Clipboard,
    Notifications,
    Wallpaper,
    Close,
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
    audio_pending: Option<u64>,
    audio_sequence: u64,
    audio_failed: bool,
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
            audio_pending: None,
            audio_sequence: 0,
            audio_failed: false,
        }
    }

    pub fn bar_indicator<'a, Message: 'a>(&self) -> Row<'a, Message> {
        let mut content = match self.audio.output.as_ref().map(|device| &device.state) {
            Some(volume) => {
                let icon = fonts::Icon::speaker(volume.percent, volume.muted);
                let fallback = if volume.muted { "Muted" } else { "Vol" };
                let content = row![fonts::glyph(icon, fallback, 14)];
                if volume.muted {
                    content
                } else {
                    content.push(
                        text(format!("{}%", volume.percent))
                            .font(fonts::monospace())
                            .size(fonts::monospace_size(13)),
                    )
                }
            }
            None => row![fonts::glyph(fonts::Icon::Controls, "Controls", 14)],
        };
        for (active, icon, fallback) in [
            (
                self.audio.microphone.as_ref().is_some_and(|mic| mic.state),
                fonts::Icon::MicrophoneMuted,
                "Mic muted",
            ),
            (
                self.do_not_disturb == Some(true),
                fonts::Icon::NotificationsMuted,
                "DND",
            ),
            (
                matches!(self.idle.phase, idle::Phase::Awake { .. }),
                fonts::Icon::KeepAwake,
                "Awake",
            ),
            (
                self.idle.activity_paused
                    && matches!(self.idle.phase, idle::Phase::Active | idle::Phase::Idle),
                fonts::Icon::IdlePaused,
                "Automatic idle pause",
            ),
        ] {
            if active {
                content = content.push(fonts::glyph(icon, fallback, 14));
            }
        }
        content.spacing(5).align_y(Alignment::Center)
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
        if update.confirmation.is_some() && update.confirmation == self.audio_pending {
            self.audio_pending = None;
        }
        std::mem::replace(&mut self.audio, update.snapshot)
    }

    pub fn view<'a>(&self, theme: &'a config::Theme) -> Element<'a, Message> {
        let header = row![
            fonts::label(fonts::Icon::Controls, "Control Center", 23),
            space::horizontal(),
            control("Close", theme, false, Some(Message::Close)),
        ]
        .align_y(Alignment::Center);
        let mut contents = column![self.audio_controls(theme), self.session_controls(theme)]
            .width(Length::Fill)
            .spacing(12);

        let mut links =
            row![control("Wallpaper", theme, false, Some(Message::Wallpaper))].spacing(8);
        if self.has_clipboard {
            links = links.push(control("Clipboard", theme, false, Some(Message::Clipboard)));
        }
        if self.has_notifications {
            links = links.push(control(
                "Notifications",
                theme,
                false,
                Some(Message::Notifications),
            ));
        }
        contents = contents.push(links.wrap());

        container(column![header, scrollable(contents).height(Length::Fill)].spacing(14))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(16)
            .style(move |_| style::backdrop(theme))
            .into()
    }

    fn audio_controls<'a>(&self, theme: &'a config::Theme) -> Element<'a, Message> {
        let mut output = column![text("Output").size(fonts::standard_size(16))].spacing(8);
        output = if let Some(device) = &self.audio.output {
            let volume = &device.state;
            let target = |percent| {
                Some(audio::Action::OutputVolume {
                    target: device.clone(),
                    percent,
                })
            };
            let enabled = self.audio_pending.is_none();
            let volume_controls = row![
                audio_control(
                    "−5%",
                    theme,
                    false,
                    if enabled && volume.percent > 0 {
                        target(volume.percent.saturating_sub(5))
                    } else {
                        None
                    },
                ),
                audio_control(
                    "+5%",
                    theme,
                    false,
                    if enabled && volume.can_raise() {
                        target(volume.percent.saturating_add(5).min(100))
                    } else {
                        None
                    },
                ),
                space::horizontal(),
                text(format!("{}%", volume.percent))
                    .font(fonts::monospace())
                    .size(fonts::monospace_size(config::Fonts::BASE_SIZE)),
                audio_control(
                    if volume.muted { "Unmute" } else { "Mute" },
                    theme,
                    volume.muted,
                    enabled.then(|| audio::Action::OutputMute(device.clone())),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            let meter_color = if volume.muted {
                theme.muted
            } else {
                theme.accent
            };
            output
                .push(
                    progress_bar(0.0..=100.0, f32::from(volume.percent).min(100.0))
                        .girth(5)
                        .style(move |_| progress_bar::Style {
                            background: style::color(theme.background).into(),
                            bar: style::color(meter_color).into(),
                            border: border::rounded(theme.radius),
                        }),
                )
                .push(volume_controls)
        } else {
            output.push(detail("Audio output unavailable", theme))
        };
        let mic_label = match self.audio.microphone.as_ref().map(|mic| mic.state) {
            Some(true) => "Muted",
            Some(false) => "Unmuted",
            None => "Unavailable",
        };
        let mic_muted = self.audio.microphone.as_ref().is_some_and(|mic| mic.state);
        let microphone = row![
            column![
                text("Microphone").size(fonts::standard_size(16)),
                detail(mic_label, theme)
            ]
            .spacing(2)
            .width(Length::Fill),
            audio_control(
                if mic_muted { "Unmute mic" } else { "Mute mic" },
                theme,
                mic_muted,
                self.audio
                    .microphone
                    .as_ref()
                    .filter(|_| self.audio_pending.is_none())
                    .cloned()
                    .map(audio::Action::MicrophoneMute),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let mut audio = column![output, microphone].spacing(12);
        if self.audio_failed {
            audio = audio.push(detail("Could not change the audio device", theme));
        }
        card(audio.into(), theme)
    }

    fn session_controls<'a>(&self, theme: &'a config::Theme) -> Element<'a, Message> {
        let mut session = column![].spacing(10);
        if self.has_notifications {
            let label = match self.do_not_disturb {
                Some(true) => "On",
                Some(false) => "Off",
                None => "Notification service unavailable",
            };
            session = session.push(
                row![
                    column![
                        text("Do Not Disturb").size(fonts::standard_size(16)),
                        detail(label, theme)
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    control(
                        if self.do_not_disturb == Some(true) {
                            "Turn off"
                        } else {
                            "Turn on"
                        },
                        theme,
                        self.do_not_disturb == Some(true),
                        self.do_not_disturb.map(|_| Message::DoNotDisturb),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        if let Some(minutes) = self.keep_awake_minutes {
            let phase = self.idle.phase;
            let awake = matches!(phase, idle::Phase::Awake { .. });
            let enabled = !matches!(phase, idle::Phase::Connecting | idle::Phase::Unavailable);
            let label = match phase {
                idle::Phase::Connecting => "Checking idle support",
                idle::Phase::Unavailable => "Idle controls unavailable",
                idle::Phase::Awake { timed: true } => "Timed",
                idle::Phase::Awake { timed: false } => "On",
                idle::Phase::Idle | idle::Phase::Active if self.idle.activity_paused => {
                    "Automatic idle pause"
                }
                idle::Phase::Idle | idle::Phase::Active => "Off",
            };
            session = session.push(
                row![
                    column![
                        text("Keep Awake").size(fonts::standard_size(16)),
                        detail(label, theme)
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    control(
                        format!("{minutes} min"),
                        theme,
                        false,
                        (enabled && !awake).then_some(Message::KeepAwake { timed: true }),
                    ),
                    control(
                        if awake { "Turn off" } else { "Turn on" },
                        theme,
                        awake,
                        enabled.then_some(Message::KeepAwake { timed: false }),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let night_light = self.night_light;
        let label = match (
            self.has_night_light,
            night_light.discovered,
            night_light.available,
        ) {
            (false, _, _) => "Disabled in configuration".to_owned(),
            (_, false, _) => "Checking display support".to_owned(),
            (_, true, false) => "Gamma control unavailable".to_owned(),
            (_, true, true) if night_light.warm => {
                format!(
                    "Warmth applied on {} of {} outputs",
                    night_light.applied, night_light.outputs
                )
            }
            _ if night_light.location == Some(night_light::LocationStatus::Waiting) => {
                "Waiting for location".to_owned()
            }
            _ if night_light.location == Some(night_light::LocationStatus::Unavailable) => {
                "GeoClue location unavailable".to_owned()
            }
            _ if night_light.mode == night_light::Mode::Automatic => {
                "Automatic · warmth off".to_owned()
            }
            _ => "Warmth off".to_owned(),
        };
        session = session.push(
            row![
                column![
                    text("Night Light").size(fonts::standard_size(16)),
                    detail(label, theme)
                ]
                .spacing(2)
                .width(Length::Fill),
                control(
                    "Automatic",
                    theme,
                    night_light.available && night_light.mode == night_light::Mode::Automatic,
                    (night_light.available && night_light.mode != night_light::Mode::Automatic)
                        .then_some(Message::NightLight { automatic: true }),
                ),
                control(
                    if night_light.warm {
                        "Turn off"
                    } else {
                        "Turn on"
                    },
                    theme,
                    night_light.applied != 0,
                    night_light
                        .available
                        .then_some(Message::NightLight { automatic: false }),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        card(session.into(), theme)
    }
}

fn card<'a>(content: Element<'a, Message>, theme: &'a config::Theme) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(12)
        .style(move |_| style::card(theme))
        .into()
}

fn detail<'a>(label: impl Into<String>, theme: &config::Theme) -> Element<'a, Message> {
    text(label.into())
        .size(fonts::standard_size(13))
        .color(style::color(theme.muted))
        .into()
}

fn control<'a>(
    label: impl Into<String>,
    theme: &'a config::Theme,
    active: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    button(text(label.into()).size(fonts::standard_size(13)))
        .padding([5, 8])
        .style(move |iced_theme, status| {
            let mut appearance = style::control(theme, active)(iced_theme, status);
            if status == button::Status::Disabled && !active {
                appearance.text_color = style::color(theme.muted);
            }
            appearance
        })
        .on_press_maybe(message)
        .into()
}

// Bind the shown device and state on pointer press. A button that waits for
// release can reuse its pressed state after a device or label changes.
fn audio_control<'a>(
    label: &'static str,
    theme: &'a config::Theme,
    active: bool,
    action: Option<audio::Action>,
) -> Element<'a, Message> {
    let Some(action) = action else {
        return control(label, theme, active, None);
    };
    let appearance = move |iced_theme: &iced::Theme| {
        let appearance = style::control(theme, active)(iced_theme, button::Status::Active);
        container::Style {
            background: appearance.background,
            text_color: Some(appearance.text_color),
            border: appearance.border,
            ..container::Style::default()
        }
    };
    mouse_area(
        container(text(label).size(fonts::standard_size(13)))
            .padding([5, 8])
            .style(appearance),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Message::Audio(action))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
