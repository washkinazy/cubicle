use iced::{
    Alignment, Element, Length, border, mouse,
    widget::{
        Column, Row, button, column, container, mouse_area, progress_bar, row, scrollable, space,
        text,
    },
};

use crate::{
    config::{Fonts, Theme},
    ui::{fonts, style},
};

use super::{Action, Device, DeviceChoice, Direction, Snapshot, Volume};

pub(crate) const WIDTH: u32 = 390;
pub(crate) const HEIGHT: u32 = 430;

pub(crate) fn indicator<'a, Message: 'a>(
    snapshot: &Snapshot,
    fallback: fonts::Icon,
    fallback_label: &'static str,
) -> Row<'a, Message> {
    let mut content = if let Some(output) = &snapshot.output {
        let volume = &output.state;
        let icon = fonts::Icon::speaker(volume.percent, volume.muted);
        let label = if volume.muted { "Muted" } else { "Vol" };
        let speaker = row![fonts::bar_glyph(icon, label)];
        if volume.muted {
            speaker
        } else {
            speaker.push(
                text(format!("{}%", volume.percent))
                    .font(fonts::monospace())
                    .size(fonts::monospace_size(Fonts::BASE_SIZE))
                    .line_height(style::BAR_ICON_SLOT),
            )
        }
    } else {
        row![fonts::bar_glyph(fallback, fallback_label)]
    };
    if snapshot.microphone.as_ref().is_some_and(|mic| mic.state) {
        content = content.push(fonts::bar_glyph(fonts::Icon::MicrophoneMuted, "Mic muted"));
    }
    content.spacing(5).align_y(Alignment::Center)
}

pub(crate) fn panel<'a>(
    snapshot: &Snapshot,
    theme: &'a Theme,
    enabled: bool,
    failed: bool,
) -> Element<'a, Action> {
    container(
        column![
            fonts::label(fonts::Icon::speaker(65, false), "Audio", 23),
            scrollable(controls(snapshot, theme, enabled, failed, true)).height(Length::Fill),
        ]
        .spacing(12),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(14)
    .style(move |_| style::panel(theme))
    .into()
}

pub(crate) fn controls<'a>(
    snapshot: &Snapshot,
    theme: &'a Theme,
    enabled: bool,
    failed: bool,
    expanded: bool,
) -> Element<'a, Action> {
    let mut output = column![text("Output").size(fonts::standard_size(16))].spacing(8);
    if let Some(device) = &snapshot.output {
        if expanded {
            output = output.push(device_selection(
                Direction::Output,
                device,
                &snapshot.outputs,
                enabled,
                theme,
            ));
        }
        output = output.push(volume_controls(
            &device.state,
            enabled,
            |percent| Action::OutputVolume {
                target: device.clone(),
                percent,
            },
            Some(Action::OutputMute(device.clone())),
            theme,
        ));
    } else {
        output = output.push(detail("Audio output unavailable", theme));
    }

    let mut microphone = column![text("Microphone").size(fonts::standard_size(16))].spacing(8);
    if let Some(device) = &snapshot.microphone {
        if expanded {
            microphone = microphone.push(device_selection(
                Direction::Input,
                device,
                &snapshot.inputs,
                enabled,
                theme,
            ));
        }
        if let Some(gain) = snapshot
            .input_volume
            .as_ref()
            .filter(|gain| expanded && gain.name == device.name)
        {
            microphone = microphone.push(volume_controls(
                &gain.state,
                enabled,
                |percent| Action::InputVolume {
                    target: gain.clone(),
                    percent,
                },
                Some(Action::MicrophoneMute(device.clone())),
                theme,
            ));
        } else {
            let label = if device.state { "Muted" } else { "Unmuted" };
            microphone = microphone.push(
                row![
                    detail(label, theme).width(Length::Fill),
                    action_button(
                        if device.state {
                            "Unmute mic"
                        } else {
                            "Mute mic"
                        },
                        device.state,
                        enabled.then(|| Action::MicrophoneMute(device.clone())),
                        Length::Shrink,
                        theme,
                    )
                ]
                .align_y(Alignment::Center),
            );
        }
    } else {
        microphone = microphone.push(detail("Unavailable", theme));
    }
    let mut audio = column![output, microphone].spacing(12).width(Length::Fill);
    if failed {
        audio = audio.push(detail("Could not change the audio device", theme));
    }
    if expanded {
        audio.into()
    } else {
        container(audio)
            .width(Length::Fill)
            .padding(12)
            .style(move |_| style::card(theme))
            .into()
    }
}

fn volume_controls<'a>(
    volume: &Volume,
    enabled: bool,
    action: impl Fn(u16) -> Action,
    mute: Option<Action>,
    theme: &'a Theme,
) -> Element<'a, Action> {
    let meter_color = if volume.muted {
        theme.muted
    } else {
        theme.accent
    };
    column![
        progress_bar(0.0..=100.0, f32::from(volume.percent).min(100.0))
            .girth(5)
            .style(move |_| progress_bar::Style {
                background: style::color(theme.background).into(),
                bar: style::color(meter_color).into(),
                border: border::rounded(theme.radius),
            }),
        row![
            action_button(
                "−5%",
                false,
                (enabled && volume.percent > 0).then(|| action(volume.percent.saturating_sub(5))),
                Length::Shrink,
                theme,
            ),
            action_button(
                "+5%",
                false,
                (enabled && volume.can_raise())
                    .then(|| action(volume.percent.saturating_add(5).min(100))),
                Length::Shrink,
                theme,
            ),
            space::horizontal(),
            text(format!("{}%", volume.percent))
                .font(fonts::monospace())
                .size(fonts::monospace_size(Fonts::BASE_SIZE)),
            action_button(
                if volume.muted { "Unmute" } else { "Mute" },
                volume.muted,
                if enabled { mute } else { None },
                Length::Shrink,
                theme,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(8)
    .into()
}

fn device_selection<'a, T>(
    direction: Direction,
    current: &Device<T>,
    choices: &[DeviceChoice],
    enabled: bool,
    theme: &'a Theme,
) -> Element<'a, Action> {
    let selected = choices.iter().find(|choice| choice.name == current.name);
    let current_name = || format!("Current: {}", current.name);
    if !enabled || !choices.iter().any(|choice| choice.name != current.name) {
        let name = selected.map_or_else(current_name, |choice| choice.label.clone());
        return detail(name, theme).into();
    }
    let mut rows = Column::new().spacing(2);
    if selected.is_none() {
        rows = rows.push(detail(current_name(), theme));
    }
    let choices = choices.iter().map(|choice| {
        let selected = choice.name == current.name;
        action_button(
            choice.label.clone(),
            selected,
            (!selected).then(|| Action::DefaultDevice {
                direction,
                previous: current.name.clone(),
                name: choice.name.clone(),
            }),
            Length::Fill,
            theme,
        )
    });
    rows.extend(choices).into()
}

fn detail<'a>(label: impl Into<String>, theme: &Theme) -> iced::widget::Text<'a> {
    text(label.into())
        .size(fonts::standard_size(13))
        .color(style::color(theme.muted))
}

// Bind to the value and device rendered when the pointer goes down, just as
// the original Control Center controls do when a subscription updates mid-click.
fn action_button<'a>(
    label: impl Into<String>,
    active: bool,
    action: Option<Action>,
    width: Length,
    theme: &'a Theme,
) -> Element<'a, Action> {
    let label = text(label.into()).size(fonts::standard_size(13));
    let Some(action) = action else {
        return button(label)
            .width(width)
            .padding([5, 8])
            .style(move |iced_theme, status| {
                let mut appearance = style::control(theme, active)(iced_theme, status);
                if !active {
                    appearance.text_color = style::color(theme.muted);
                }
                appearance
            })
            .into();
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
        container(label)
            .width(width)
            .padding([5, 8])
            .style(appearance),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(action)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_selectable_device_is_offered_when_current_monitor_is_filtered_out() {
        let current = Device {
            name: "speaker.monitor".into(),
            state: false,
        };
        let choices = [DeviceChoice {
            name: "microphone".into(),
            label: "Microphone".into(),
        }];
        let theme = Theme::default();
        let selection = device_selection(Direction::Input, &current, &choices, true, &theme);
        assert_eq!(selection.as_widget().children().len(), 2);
    }
}
