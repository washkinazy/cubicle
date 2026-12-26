use iced::{
    Element,
    widget::{button, mouse_area},
};

use crate::{
    components::night_light::{Mode, Status},
    config::Theme,
    ui::{fonts, style},
};

use super::{
    Message,
    hover::{self, Target},
};

pub(super) fn is_paused(status: Status) -> bool {
    status.available && (status.mode == Mode::Off || status.paused_for.is_some())
}

pub(super) fn paused(status: Status, theme: &Theme) -> Option<Element<'_, Message>> {
    is_paused(status).then(|| {
        hover::area(
            Target::NightLight,
            button(fonts::bar_glyph(
                fonts::Icon::NightLightPaused,
                "Night Light paused",
            ))
            .style(style::bar_control(theme, false))
            .padding(style::BAR_CONTROL_PADDING)
            .on_press(if status.mode == Mode::Off {
                Message::ResumeNightLight
            } else {
                Message::OpenControlCenter
            }),
        )
    })
}

pub(super) fn view(status: Status, theme: &Theme) -> Element<'_, Message> {
    let control = button(fonts::bar_glyph(fonts::Icon::NightLight, "Night Light"))
        .style(style::bar_control(theme, status.applied != 0))
        .padding(style::BAR_CONTROL_PADDING)
        .on_press_maybe(
            status
                .available
                .then_some(Message::NightLight { reset: false }),
        );
    if status.available {
        hover::area(
            Target::NightLight,
            mouse_area(control).on_right_press(Message::NightLight { reset: true }),
        )
    } else {
        hover::area(Target::NightLight, control)
    }
}
