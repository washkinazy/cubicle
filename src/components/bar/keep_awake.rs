use iced::{
    Element,
    widget::{button, mouse_area, text, tooltip},
};

use crate::{
    components::idle::{Phase, Status},
    config::Theme,
    ui::{fonts, style},
};

use super::Message;

pub(super) fn view(status: Status, minutes: u32, theme: &Theme) -> Element<'_, Message> {
    let (label, description) = match status.phase {
        Phase::Connecting => (
            "Keep awake",
            "Connecting to Wayland idle controls".to_owned(),
        ),
        Phase::Unavailable => (
            "Keep awake",
            "Wayland idle controls are unavailable".to_owned(),
        ),
        Phase::Active | Phase::Idle => (
            if status.phase == Phase::Idle {
                "Idle"
            } else {
                "Keep awake"
            },
            format!(
                "Click to keep awake until turned off. Right-click to keep awake for {} min.",
                minutes,
            ),
        ),
        Phase::Awake { timed } => (
            if timed { "Awake · timed" } else { "Awake" },
            if status.external {
                "Click to resume automatic inactivity timers.".to_owned()
            } else {
                "Cubicle timers paused. Click to resume them.".to_owned()
            },
        ),
    };
    let enabled = !matches!(status.phase, Phase::Connecting | Phase::Unavailable);
    let control = button(text(label).size(fonts::standard_size(13)))
        .padding([4, 8])
        .style(style::control(
            theme,
            matches!(status.phase, Phase::Awake { .. }),
        ))
        .on_press_maybe(enabled.then_some(Message::ToggleAwake(false)));
    let control = if enabled {
        mouse_area(control).on_right_release(Message::ToggleAwake(true))
    } else {
        mouse_area(control)
    };
    tooltip(
        control,
        text(description).size(fonts::standard_size(13)),
        tooltip::Position::FollowCursor,
    )
    .style(move |_| style::card(theme))
    .into()
}
