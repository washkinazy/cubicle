use iced::{
    Element,
    widget::{button, mouse_area},
};

use crate::{
    components::idle::{Phase, Status},
    config::Theme,
    ui::{fonts, style},
};

use super::Message;

fn inhibited_icon(status: Status) -> Option<(fonts::Icon, &'static str)> {
    match status.phase {
        Phase::Awake { timed: true } => Some((fonts::Icon::KeepAwakeTimed, "Awake · timed")),
        Phase::Awake { timed: false } => Some((fonts::Icon::KeepAwake, "Awake")),
        Phase::Idle | Phase::Active if status.activity_paused => {
            Some((fonts::Icon::IdlePaused, "Automatic idle pause"))
        }
        _ => None,
    }
}

pub(super) fn indicator(status: Status, theme: &Theme) -> Option<Element<'_, Message>> {
    let (icon, label) = inhibited_icon(status)?;
    Some(
        button(fonts::glyph(icon, label, 14))
            .style(style::control(theme, false))
            .padding([4, 8])
            .on_press(Message::OpenControlCenter)
            .into(),
    )
}

pub(super) fn view(status: Status, theme: &Theme) -> Element<'_, Message> {
    let (icon, label) = inhibited_icon(status).unwrap_or(match status.phase {
        Phase::Idle => (fonts::Icon::Idle, "Idle"),
        _ => (fonts::Icon::KeepAwake, "Keep awake"),
    });
    let enabled = !matches!(status.phase, Phase::Connecting | Phase::Unavailable);
    let control = button(fonts::glyph(icon, label, 14))
        .padding([4, 8])
        .style(style::control(
            theme,
            matches!(status.phase, Phase::Awake { .. }),
        ))
        .on_press_maybe(enabled.then_some(Message::ToggleAwake(false)));
    if enabled {
        mouse_area(control)
            .on_right_release(Message::ToggleAwake(true))
            .into()
    } else {
        control.into()
    }
}
