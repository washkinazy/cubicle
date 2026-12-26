use iced::{
    Alignment, Element, Length,
    widget::{Row, button, column, container, row, scrollable, text},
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
        if update.confirmation.is_some() && update.confirmation == self.audio_pending {
            self.audio_pending = None;
        }
        std::mem::replace(&mut self.audio, update.snapshot)
    }

    pub fn view<'a>(&self, theme: &'a config::Theme) -> Element<'a, Message> {
        let header = fonts::label(fonts::Icon::Controls, "Control Center", 23);
        let audio = audio::view::controls(
            &self.audio,
            theme,
            self.audio_pending.is_none(),
            self.audio_failed,
            false,
        )
        .map(Message::Audio);
        let mut contents = column![audio, self.session_controls(theme)]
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

        container(
            column![
                header,
                scrollable(contents)
                    .direction(style::panel_scrollbar())
                    .style(style::panel_scroll(theme))
                    .height(Length::Fill)
            ]
            .spacing(14),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(16)
        .style(move |_| style::panel_backdrop(theme))
        .into()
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
            let label = self.idle.detail();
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
        let label = if self.has_night_light {
            night_light.detail()
        } else {
            "Disabled in configuration".to_owned()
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
