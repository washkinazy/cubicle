use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, text},
};

use crate::{
    config::Theme,
    ui::{fonts, style},
};

use super::Action;

pub(crate) const WIDTH: u32 = 240;
pub(crate) const HEIGHT: u32 = 278;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Run(Action),
    CancelLogout,
    Close,
}

pub(crate) fn view(
    theme: &Theme,
    failed: Option<Action>,
    confirm_logout: bool,
) -> Element<'_, Message> {
    let mut menu = column![
        row![
            text("Session")
                .size(fonts::standard_size(16))
                .width(Length::Fill),
            button(text("Close").size(fonts::standard_size(12)))
                .style(style::control(theme, false))
                .padding([3, 8])
                .on_press(Message::Close),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(6);

    if confirm_logout {
        menu = menu
            .push(text("Log out of this Hyprland session?").size(fonts::standard_size(14)))
            .push(
                row![
                    button("Cancel")
                        .style(style::control(theme, false))
                        .on_press(Message::CancelLogout),
                    button("Log out")
                        .style(style::control(theme, true))
                        .on_press(Message::Run(Action::LogoutConfirmed)),
                ]
                .spacing(6),
            );
        return panel(theme, menu);
    }

    if let Some(action) = failed {
        menu = menu.push(text(format!("{} failed", label(action))).size(fonts::standard_size(13)));
    }

    for action in [
        Action::Lock,
        Action::Suspend,
        Action::Restart,
        Action::Logout,
        Action::Shutdown,
    ] {
        menu = menu.push(
            button(text(label(action)).size(fonts::standard_size(14)))
                .width(Length::Fill)
                .padding([8, 10])
                .style(style::control(theme, false))
                .on_press(Message::Run(action)),
        );
    }

    panel(theme, menu)
}

fn panel<'a>(theme: &'a Theme, menu: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    container(scrollable(menu.width(Length::Fill)))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(move |_| style::panel(theme))
        .into()
}

fn label(action: Action) -> &'static str {
    match action {
        Action::Lock => "Lock",
        Action::Suspend => "Suspend",
        Action::Restart => "Restart",
        Action::Logout | Action::LogoutConfirmed => "Log out",
        Action::Shutdown => "Shut down",
    }
}
