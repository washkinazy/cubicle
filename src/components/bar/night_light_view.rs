use iced::{
    Element,
    widget::{button, mouse_area, text, tooltip},
};

use crate::{
    components::night_light::{Mode, Status},
    config::Theme,
    ui::{fonts, style},
};

use super::Message;

pub(super) fn view(status: Status, theme: &Theme) -> Element<'_, Message> {
    let state = if !status.discovered {
        "Checking display support".to_owned()
    } else if !status.available {
        "Gamma control is unavailable on this compositor".to_owned()
    } else if status.warm {
        format!(
            "Warmth applied on {} of {} outputs",
            status.applied, status.outputs
        )
    } else {
        "Warmth is off".to_owned()
    };

    let mode = match status.mode {
        Mode::Automatic => "Automatic",
        Mode::On => "Manual on",
        Mode::Off => "Manual off",
    };

    let control = button(text("Night Light").size(fonts::standard_size(13)))
        .style(style::control(theme, status.applied != 0))
        .padding([4, 8])
        .on_press_maybe(
            status
                .available
                .then_some(Message::NightLight { reset: false }),
        );
    let mut control = mouse_area(control);
    if status.available {
        control = control.on_right_press(Message::NightLight { reset: true });
    }
    tooltip(
        control,
        text(format!(
            "{mode} · {state}\nClick to toggle. Right-click for automatic mode."
        ))
        .size(fonts::standard_size(13)),
        tooltip::Position::FollowCursor,
    )
    .into()
}
