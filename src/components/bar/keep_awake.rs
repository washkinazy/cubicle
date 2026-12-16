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

pub(super) fn view(status: Status, theme: &Theme) -> Element<'_, Message> {
    let label = match status.phase {
        Phase::Idle => "Idle",
        Phase::Awake { timed: true } => "Awake · timed",
        Phase::Awake { timed: false } => "Awake",
        _ => "Keep awake",
    };
    let enabled = !matches!(status.phase, Phase::Connecting | Phase::Unavailable);
    let control = button(fonts::glyph(fonts::Icon::KeepAwake, label, 14))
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
