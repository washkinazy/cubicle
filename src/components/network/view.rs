use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, text, text_input},
};

use crate::{
    config::Theme,
    ui::{fonts, style},
};

use super::{Message, Panel, Secret, Security, Target};

pub(crate) const WIDTH: u32 = 390;
pub(crate) const HEIGHT: u32 = 430;
pub(super) const PASSWORD_FIELD: &str = "cubicle-wifi-password";

pub(super) fn view<'a>(panel: &'a Panel, theme: &'a Theme) -> Element<'a, Message> {
    let mut content = column![
        row![
            text("Network")
                .size(fonts::standard_size(17))
                .width(Length::Fill),
            control("Close", theme, Some(Message::Close)),
        ]
        .align_y(Alignment::Center),
        text(panel.status().detail()).size(fonts::standard_size(13))
    ]
    .spacing(8);

    if let Some(error) = panel.error {
        content = content.push(text(error).size(fonts::standard_size(13)));
    }
    if panel.pending {
        content = content.push(text("Working…").size(fonts::standard_size(13)));
    }
    if let (Some(adapter), Some(owner)) = (panel.adapter(), &panel.snapshot.owner) {
        let target = Target {
            owner: owner.clone(),
            adapter: adapter.id.clone(),
        };
        let enabled = panel.status().wifi_enabled;
        let power =
            (!panel.pending && panel.snapshot.wifi_hardware).then(|| Message::SetWifiPower {
                owner: owner.clone(),
                enabled: !enabled,
            });
        let scan = (!panel.pending && enabled).then(|| Message::Scan(target.clone()));
        content = content.push(
            row![
                control(
                    if enabled {
                        "Turn Wi-Fi off"
                    } else {
                        "Turn Wi-Fi on"
                    },
                    theme,
                    power
                ),
                control("Scan", theme, scan),
            ]
            .spacing(6),
        );
        if !panel.snapshot.wifi_hardware {
            content =
                content.push(text("Wi-Fi is blocked by hardware.").size(fonts::standard_size(13)));
        }
        if panel.snapshot.adapters.len() > 1 {
            let interfaces = panel.snapshot.adapters.iter().map(|candidate| {
                button(text(&candidate.name).size(fonts::standard_size(13)))
                    .style(style::control(theme, candidate.id == adapter.id))
                    .padding([4, 8])
                    .on_press(Message::ChooseAdapter(candidate.id.clone()))
                    .into()
            });
            content = content.push(
                scrollable(iced::widget::Row::with_children(interfaces).spacing(6)).direction(
                    scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()),
                ),
            );
        }
        if let Some(connection) = &adapter.active_connection {
            content = content.push(control(
                "Disconnect Wi-Fi",
                theme,
                (!panel.pending).then(|| Message::Disconnect(target.clone(), connection.clone())),
            ));
        }
        if let Some(prompt) = &panel.prompt {
            let join = prompt.password.valid_for(prompt.target.security);
            content = content.push(
                text(format!("Join {}", prompt.target.label())).size(fonts::standard_size(14)),
            );
            let revision = prompt.revision;
            let input = text_input("Wi-Fi password", &prompt.password.0)
                .id(PASSWORD_FIELD)
                .secure(true)
                .size(fonts::standard_size(14))
                .on_input(move |value| Message::Password(revision, Secret::new(value)));
            content = content.push(if join {
                input.on_submit(Message::Join(revision))
            } else {
                input
            });
            content = content.push(
                row![
                    control("Connect", theme, join.then_some(Message::Join(revision))),
                    control("Cancel", theme, Some(Message::CancelJoin(revision))),
                ]
                .spacing(6),
            );
        } else if enabled {
            if panel.snapshot.networks_for.as_ref() == Some(&adapter.id)
                && !panel.snapshot.networks.is_empty()
            {
                for point in &panel.snapshot.networks {
                    let active = adapter.active_ap.as_ref() == Some(&point.id);
                    let usable = point.profile.is_some() || point.security != Security::Other;
                    let name = point.label();
                    let description = if active {
                        "Connected".into()
                    } else {
                        let saved = if point.profile.is_some() {
                            " · Saved"
                        } else {
                            ""
                        };
                        format!("{} · {}%{saved}", point.security.label(), point.strength)
                    };
                    content = content.push(
                        button(
                            column![
                                text(if name.is_empty() {
                                    "Unnamed network".into()
                                } else {
                                    name
                                })
                                .size(fonts::standard_size(14)),
                                text(description).size(fonts::standard_size(12)),
                            ]
                            .spacing(2),
                        )
                        .width(Length::Fill)
                        .style(style::control(theme, active))
                        .padding([5, 8])
                        .on_press_maybe(
                            (usable && !active && !panel.pending)
                                .then(|| Message::Choose(target.clone(), point.clone())),
                        ),
                    );
                }
            } else {
                content =
                    content.push(text("No Wi-Fi networks listed.").size(fonts::standard_size(13)));
            }
        }
    }
    container(scrollable(content.width(Length::Fill)))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(move |_| style::card(theme))
        .into()
}

fn control<'a>(
    label: &'static str,
    theme: &'a Theme,
    message: Option<Message>,
) -> iced::widget::Button<'a, Message> {
    button(text(label).size(fonts::standard_size(13)))
        .style(style::control(theme, false))
        .padding([4, 8])
        .on_press_maybe(message)
}
