use iced::{
    Alignment, Element, Length,
    widget::{Column, button, column, container, row, scrollable, text, text_input},
};

use crate::{
    config::Theme,
    ui::{fonts, style},
};

use super::{
    CodeInput, Device, Message, Panel,
    agent::{self, Prompt},
};

pub(crate) const WIDTH: u32 = 440;
pub(crate) const HEIGHT: u32 = 416;

impl Panel {
    pub(crate) fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        let mut body = column![
            row![
                text("Bluetooth")
                    .size(fonts::standard_size(17))
                    .width(Length::Fill),
                control("Close", theme, Some(Message::Close)),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(10);
        if let Some(error) = self.error {
            body = body.push(text(error.detail()).size(fonts::standard_size(13)));
        }
        let Some(adapter) = self.selected() else {
            let status = if self.snapshot.client.is_none() {
                "Bluetooth service unavailable"
            } else {
                "No Bluetooth adapter detected"
            };
            return frame(
                body.push(text(status).size(fonts::standard_size(13))),
                theme,
            );
        };
        if self.snapshot.adapters.len() > 1 {
            body = body.push(
                scrollable(
                    iced::widget::Row::with_children(self.snapshot.adapters.iter().map(|option| {
                        button(text(&option.label).size(fonts::standard_size(12)))
                            .style(style::control(theme, option.id == adapter.id))
                            .padding([4, 8])
                            .on_press_maybe(
                                (!self.busy() && option.id != adapter.id)
                                    .then(|| Message::SelectAdapter(option.id.clone())),
                            )
                            .into()
                    }))
                    .spacing(6),
                )
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::default(),
                )),
            );
        }
        if let Some(pairing) = &self.pairing {
            let operation = pairing.operation;
            let revision = pairing.revision;
            let accept = Message::AcceptPrompt {
                operation,
                revision,
            };
            body = body.push(
                text(format!("Pairing with {}", pairing.label)).size(fonts::standard_size(15)),
            );
            match &pairing.prompt {
                Some(Prompt::Compare(passkey)) => {
                    body = body
                        .push(
                            text("Check that the device shows the same passkey.")
                                .size(fonts::standard_size(13)),
                        )
                        .push(
                            text(format!("{passkey:06}"))
                                .font(fonts::monospace())
                                .size(fonts::monospace_size(23)),
                        )
                        .push(
                            row![
                                control("Passkeys match", theme, Some(accept)),
                                control("Cancel", theme, Some(Message::CancelPairing)),
                            ]
                            .spacing(8),
                        );
                }
                Some(Prompt::Display(code)) => {
                    body = body
                        .push(
                            text("Type this code on the device and press Enter.")
                                .size(fonts::standard_size(13)),
                        )
                        .push(
                            text(code)
                                .font(fonts::monospace())
                                .size(fonts::monospace_size(23)),
                        )
                        .push(control("Cancel", theme, Some(Message::CancelPairing)));
                }
                Some(prompt @ (Prompt::Passkey | Prompt::Pin)) => {
                    let instruction = if matches!(prompt, Prompt::Passkey) {
                        "Enter the device passkey"
                    } else {
                        "Enter the device PIN"
                    };
                    let valid = agent::valid_code(prompt, &pairing.code);
                    body = body
                        .push(
                            text_input(instruction, &pairing.code)
                                .secure(true)
                                .on_input(move |value| Message::Code {
                                    operation,
                                    revision,
                                    code: CodeInput(value),
                                })
                                .on_submit_maybe(valid.then_some(accept.clone())),
                        )
                        .push(
                            row![
                                control("Continue", theme, valid.then_some(accept.clone())),
                                control("Cancel", theme, Some(Message::CancelPairing)),
                            ]
                            .spacing(8),
                        );
                }
                None => {
                    body = body.push(control(
                        "Cancel pairing",
                        theme,
                        Some(Message::CancelPairing),
                    ));
                }
            }
            return frame(body, theme);
        }
        if let Some(device) = self.forget.as_ref().and_then(|id| self.device(id)) {
            body = body
                .push(text(format!("Forget {}?", device.label)).size(fonts::standard_size(15)))
                .push(
                    text("You’ll need to pair this device again to connect.")
                        .size(fonts::standard_size(13)),
                )
                .push(
                    row![
                        control(
                            "Forget device",
                            theme,
                            Some(Message::Forget(device.id.clone()))
                        ),
                        control("Cancel", theme, Some(Message::CancelForget)),
                    ]
                    .spacing(8),
                );
            return frame(body, theme);
        }
        body = body.push(
            row![
                text(if adapter.powered {
                    "Bluetooth is on"
                } else {
                    "Bluetooth is off"
                })
                .size(fonts::standard_size(13))
                .width(Length::Fill),
                control(
                    if adapter.powered {
                        "Turn off"
                    } else {
                        "Turn on"
                    },
                    theme,
                    (!self.busy()).then(|| Message::Power {
                        adapter: adapter.id.clone(),
                        enabled: !adapter.powered,
                    })
                ),
            ]
            .align_y(Alignment::Center),
        );
        if !adapter.powered {
            return frame(body, theme);
        }
        body = body.push(
            row![
                text("Devices")
                    .size(fonts::standard_size(14))
                    .width(Length::Fill),
                if let Some(scan) = &self.scan {
                    control("Stop scan", theme, Some(Message::StopScan(scan.operation)))
                } else {
                    control(
                        "Scan",
                        theme,
                        (!self.busy()).then(|| Message::StartScan(adapter.id.clone())),
                    )
                },
            ]
            .align_y(Alignment::Center),
        );
        let mut devices = self
            .snapshot
            .devices
            .iter()
            .filter(|device| device.adapter == adapter.id)
            .peekable();
        if devices.peek().is_none() {
            body = body.push(
                text(if self.scan.is_some() {
                    "Looking for nearby devices…"
                } else {
                    "No devices found"
                })
                .size(fonts::standard_size(13)),
            );
        }
        body = body.extend(devices.map(|device| device_row(device, self.busy(), theme)));
        frame(body, theme)
    }
}

fn frame<'a>(content: Column<'a, Message>, theme: &'a Theme) -> Element<'a, Message> {
    container(scrollable(content.width(Length::Fill)))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(move |_| style::panel(theme))
        .into()
}

fn device_row<'a>(device: &Device, busy: bool, theme: &'a Theme) -> Element<'a, Message> {
    let (state, label, action) = if device.connected {
        (
            "Connected",
            "Disconnect",
            Message::Disconnect(device.id.clone()),
        )
    } else if device.paired {
        ("Paired", "Connect", Message::Connect(device.id.clone()))
    } else {
        ("Nearby", "Pair", Message::Pair(device.id.clone()))
    };
    let mut item = row![
        column![
            text(device.label.clone()).size(fonts::standard_size(14)),
            text(state).size(fonts::standard_size(12)),
        ]
        .width(Length::Fill),
        control(label, theme, (!busy).then_some(action)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    if device.paired {
        item = item.push(control(
            "Forget",
            theme,
            (!busy).then(|| Message::ConfirmForget(device.id.clone())),
        ));
    }
    item.into()
}

fn control<'a>(
    label: &'static str,
    theme: &'a Theme,
    action: Option<Message>,
) -> Element<'a, Message> {
    button(text(label).size(fonts::standard_size(12)))
        .padding([4, 8])
        .style(style::control(theme, false))
        .on_press_maybe(action)
        .into()
}
