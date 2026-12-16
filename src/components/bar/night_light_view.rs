use iced::{
    Element,
    widget::{button, mouse_area},
};

use crate::{
    components::night_light::{Mode, Status},
    config::Theme,
    ui::{fonts, style},
};

use super::Message;

pub(super) fn paused(status: Status, theme: &Theme) -> Option<Element<'_, Message>> {
    (status.available && status.mode == Mode::Off).then(|| {
        button(fonts::glyph(
            fonts::Icon::NightLightPaused,
            "Night Light off",
            14,
        ))
        .style(style::control(theme, false))
        .padding([4, 8])
        .on_press(Message::ToggleNightLightPause)
        .into()
    })
}

pub(super) fn view(status: Status, theme: &Theme) -> Element<'_, Message> {
    let control = button(fonts::glyph(fonts::Icon::NightLight, "Night Light", 14))
        .style(style::control(theme, status.applied != 0))
        .padding([4, 8])
        .on_press_maybe(
            status
                .available
                .then_some(Message::NightLight { reset: false }),
        );
    if status.available {
        mouse_area(control)
            .on_right_press(Message::NightLight { reset: true })
            .into()
    } else {
        control.into()
    }
}
