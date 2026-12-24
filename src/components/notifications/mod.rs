mod model;
mod service;

use std::{sync::Arc, time::Duration};

use iced::{
    Alignment, Element, Length, Subscription, event,
    keyboard::{Event as KeyEvent, Key, key::Named},
    mouse,
    widget::{Column, button, column, container, mouse_area, row, scrollable, space, text},
    window::Id,
};
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings, OutputOption,
};
use tokio::time::timeout;

use crate::{
    config,
    ui::{fonts, style},
};

use self::{
    model::{Availability, Notice, Snapshot, UiCommand},
    service::Service,
};

#[derive(Clone, Debug)]
pub(crate) struct Message(Event);

#[derive(Clone, Debug)]
enum Event {
    Updated(Arc<Snapshot>),
    CloseHistory,
    Escape(Id),
    Command(UiCommand),
}

pub(crate) enum Action {
    Open(Id, NewLayerShellSettings),
    Close(Id),
}

pub(crate) struct Notifications {
    service: Option<Service>,
    snapshot: Arc<Snapshot>,
    edge: config::Position,
    placement: config::NotificationPlacement,
    output: Option<String>,
    panel_height: u32,
    wants_history: bool,
    toast: Window,
    history: Window,
}

impl Notifications {
    pub fn new(config: config::Notifications, bar: &config::Bar) -> Self {
        Self {
            service: config.enabled.then(|| Service::new(config)),
            snapshot: Arc::new(Snapshot::starting(config.do_not_disturb)),
            edge: bar.position,
            placement: config.placement,
            output: bar.output.clone(),
            panel_height: bar.height,
            wants_history: false,
            toast: Window::default(),
            history: Window::default(),
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let Some(service) = &self.service else {
            return Subscription::none();
        };
        let snapshots = Subscription::run_with(service.clone(), Service::stream)
            .map(|snapshot| Message(Event::Updated(snapshot)));
        let escape = if self.history.id.is_some() {
            event::listen_with(|event, _, id| match event {
                iced::Event::Keyboard(KeyEvent::KeyPressed {
                    key: Key::Named(Named::Escape),
                    ..
                }) => Some(Message(Event::Escape(id))),
                _ => None,
            })
        } else {
            Subscription::none()
        };
        Subscription::batch([snapshots, escape])
    }

    pub fn update(&mut self, message: Message) -> Vec<Action> {
        let Some(service) = &self.service else {
            return Vec::new();
        };
        match message.0 {
            Event::Updated(snapshot) => {
                if snapshot.open_request != self.snapshot.open_request {
                    self.wants_history = true;
                }
                self.snapshot = snapshot;
            }
            Event::CloseHistory => self.wants_history = false,
            Event::Escape(id) if self.history.id == Some(id) => self.wants_history = false,
            Event::Command(command) if self.snapshot.availability == Availability::Ready => {
                service.submit(command);
            }
            _ => {}
        }
        self.reconcile()
    }

    pub fn toggle_history(&mut self) -> Vec<Action> {
        if self.service.is_none() {
            return Vec::new();
        }
        self.wants_history = !self.wants_history;
        self.reconcile()
    }

    pub fn show_history(&mut self) -> Vec<Action> {
        if self.service.is_none() {
            return Vec::new();
        }
        self.wants_history = true;
        self.reconcile()
    }

    pub fn do_not_disturb(&self) -> Option<bool> {
        (self.snapshot.availability == Availability::Ready).then_some(self.snapshot.do_not_disturb)
    }

    pub fn toggle_do_not_disturb(&self) {
        if self.do_not_disturb().is_some()
            && let Some(service) = &self.service
        {
            service.submit(UiCommand::ToggleDoNotDisturb);
        }
    }

    pub fn owns(&self, id: Id) -> bool {
        self.toast.id == Some(id) || self.history.id == Some(id)
    }

    pub fn window_closed(&mut self, id: Id) -> Vec<Action> {
        if self.history.id == Some(id) {
            if !self.history.closing {
                self.wants_history = false;
            }
            self.history = Window::default();
        }
        if self.toast.id == Some(id) {
            if !self.toast.closing {
                if let Some(notice) = &self.snapshot.toast
                    && let Some(service) = &self.service
                {
                    service.submit(UiCommand::Dismiss(notice.token));
                }
                // Wait for the next service snapshot after a compositor-initiated close.
                self.toast = Window::default();
                return Vec::new();
            }
            self.toast = Window::default();
        }
        self.reconcile()
    }

    fn reconcile(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        let config = layout(
            self.edge,
            &self.output,
            self.panel_height,
            true,
            self.placement,
        );
        self.history
            .set_visible(self.wants_history, config, &mut actions);
        let config = layout(
            self.edge,
            &self.output,
            self.panel_height,
            false,
            self.placement,
        );
        self.toast.set_visible(
            !self.wants_history && self.snapshot.toast.is_some(),
            config,
            &mut actions,
        );
        actions
    }

    pub fn view<'a>(&'a self, id: Id, theme: &'a config::Theme) -> Option<Element<'a, Message>> {
        if self.history.id == Some(id) {
            return Some(self.history_view(theme));
        }
        if self.toast.id == Some(id) {
            return self
                .snapshot
                .toast
                .as_ref()
                .map(|notice| toast_view(notice, theme));
        }
        None
    }

    fn history_view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let ready = self.snapshot.availability == Availability::Ready;
        let header = row![
            text("Notifications").size(fonts::standard_size(21)),
            space::horizontal(),
            button(text("Close").size(fonts::standard_size(13)))
                .style(style::control(theme, false))
                .on_press(Message(Event::CloseHistory)),
        ]
        .align_y(Alignment::Center);
        let controls = row![
            button(text("Do Not Disturb").size(fonts::standard_size(13)))
                .style(style::control(theme, self.snapshot.do_not_disturb))
                .on_press_maybe(
                    ready.then_some(Message(Event::Command(UiCommand::ToggleDoNotDisturb)))
                ),
            space::horizontal(),
            button(text("Clear history").size(fonts::standard_size(13)))
                .style(style::control(theme, false))
                .on_press_maybe(
                    (ready && !self.snapshot.history.is_empty())
                        .then_some(Message(Event::Command(UiCommand::ClearHistory)))
                ),
        ]
        .align_y(Alignment::Center);
        let mut entries = Column::new().spacing(12);
        let status = match self.snapshot.availability {
            Availability::Starting => Some("Connecting to the notification service…"),
            Availability::Ready if self.snapshot.history.is_empty() => Some("No notifications yet"),
            Availability::NameTaken => Some(
                "Another desktop notification service is active. Restart Cubicle after stopping it.",
            ),
            Availability::Disconnected => Some("The notification service is unavailable."),
            Availability::Ready => None,
        };
        if let Some(status) = status {
            entries = entries.push(
                text(status)
                    .size(fonts::standard_size(14))
                    .color(style::color(theme.muted)),
            );
        }
        for entry in &self.snapshot.history {
            let notice = &entry.notice;
            let mut details = column![summary(notice, theme)].padding(8).spacing(8);
            if entry.active && !notice.actions.is_empty() {
                details = details.push(action_buttons(notice, theme));
            }
            entries = entries.push(
                container(details)
                    .width(Length::Fill)
                    .style(move |_| style::card(theme)),
            );
        }
        let content = column![header, controls, scrollable(entries).height(Length::Fill)]
            .height(Length::Fill)
            .spacing(12)
            .padding(16);
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| style::notification_history(theme))
            .into()
    }
}

#[derive(Default)]
struct Window {
    id: Option<Id>,
    closing: bool,
}

impl Window {
    fn set_visible(
        &mut self,
        visible: bool,
        settings: NewLayerShellSettings,
        actions: &mut Vec<Action>,
    ) {
        match (visible, self.id) {
            (true, None) => {
                let id = Id::unique();
                self.id = Some(id);
                actions.push(Action::Open(id, settings));
            }
            (false, Some(id)) if !self.closing => {
                self.closing = true;
                actions.push(Action::Close(id));
            }
            _ => {}
        }
    }
}

fn layout(
    bar_edge: config::Position,
    output: &Option<String>,
    panel_height: u32,
    history: bool,
    placement: config::NotificationPlacement,
) -> NewLayerShellSettings {
    use config::{NotificationPlacement as Place, Position};

    let (edge, horizontal) = match (history, placement) {
        (true, _) | (false, Place::FollowBar) => (bar_edge, Anchor::Right),
        (false, Place::TopLeft) => (Position::Top, Anchor::Left),
        (false, Place::TopCenter) => (Position::Top, Anchor::empty()),
        (false, Place::TopRight) => (Position::Top, Anchor::Right),
        (false, Place::BottomLeft) => (Position::Bottom, Anchor::Left),
        (false, Place::BottomCenter) => (Position::Bottom, Anchor::empty()),
        (false, Place::BottomRight) => (Position::Bottom, Anchor::Right),
    };
    const INSET: i32 = 12;
    let vertical_inset = INSET
        + if edge == bar_edge {
            panel_height as i32
        } else {
            0
        };
    let mut margin = Margin::default();
    let anchor = match edge {
        Position::Top => {
            margin.top = vertical_inset;
            Anchor::Top
        }
        Position::Bottom => {
            margin.bottom = vertical_inset;
            Anchor::Bottom
        }
    };
    if horizontal == Anchor::Left {
        margin.left = INSET;
    } else if horizontal == Anchor::Right {
        margin.right = INSET;
    }
    NewLayerShellSettings {
        size: if history {
            LayerSize::px(396, 500)
        } else {
            LayerSize::px(368, 172)
        },
        layer: Layer::Overlay,
        anchor: anchor | horizontal,
        // Zero tells the compositor to position the surface within its usable area.
        // Use -1 so the explicit margin works with both reserved and floating bars.
        exclusive_zone: Some(-1),
        margin: Some(margin),
        keyboard_interactivity: if history {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        },
        output_option: output.as_ref().map_or(OutputOption::LastOutput, |name| {
            OutputOption::OutputName(name.clone())
        }),
        events_transparent: false,
        namespace: Some(if history {
            "cubicle-notification-history".into()
        } else {
            "cubicle-notification".into()
        }),
        blur_option: Default::default(),
    }
}

fn toast_view<'a>(notice: &'a Notice, theme: &'a config::Theme) -> Element<'a, Message> {
    let origin = row![
        text(app_label(notice))
            .size(fonts::standard_size(13))
            .width(Length::Fill)
            .wrapping(text::Wrapping::WordOrGlyph)
            .color(style::color(if notice.critical {
                theme.accent
            } else {
                theme.muted
            })),
        notice_button("Dismiss", UiCommand::Dismiss(notice.token), theme),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut details = column![notice_text(notice)].spacing(6);
    if !notice.actions.is_empty() {
        details = details.push(action_buttons(notice, theme));
    }
    let content = column![origin, scrollable(details).height(Length::Fill)]
        .spacing(8)
        .padding(12)
        .height(Length::Fill);
    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| style::notification_toast(theme))
        .into()
}

fn app_label(notice: &Notice) -> String {
    if notice.app_name.trim().is_empty() {
        "Application".into()
    } else {
        notice.app_name.chars().take(32).collect()
    }
}

fn summary<'a>(notice: &'a Notice, theme: &'a config::Theme) -> Element<'a, Message> {
    column![
        text(app_label(notice))
            .size(fonts::standard_size(12))
            .color(style::color(if notice.critical {
                theme.accent
            } else {
                theme.muted
            })),
        notice_text(notice),
    ]
    .spacing(4)
    .into()
}

fn notice_text(notice: &Notice) -> Element<'_, Message> {
    let content = column![text(&notice.summary).size(fonts::standard_size(16))].spacing(4);
    if notice.body.is_empty() {
        content.into()
    } else {
        content
            .push(text(&notice.body).size(fonts::standard_size(14)))
            .into()
    }
}

fn action_buttons<'a>(notice: &'a Notice, theme: &'a config::Theme) -> Element<'a, Message> {
    Column::with_children(notice.actions.iter().map(|(key, label)| {
        notice_button(label, UiCommand::Invoke(notice.token, key.clone()), theme)
    }))
    .spacing(4)
    .into()
}

fn notice_button<'a>(
    label: &'a str,
    command: UiCommand,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    // A newer notice can reuse this position before the pointer is released.
    // Capture its token on press, with no armed button state to transfer.
    mouse_area(
        container(text(label).size(fonts::standard_size(13)))
            .padding([5, 10])
            .style(move |_| {
                let mut appearance = style::card(theme);
                appearance.background = Some(style::color(theme.background).into());
                appearance
            }),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Message(Event::Command(command)))
    .into()
}

pub(crate) fn open_history() -> config::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        timeout(Duration::from_secs(3), service::open_history())
            .await
            .map_err(|_| "notification history request timed out")?
            .map_err(|error| format!("could not open notification history: {error}").into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::{NotificationPlacement as Place, Position};

    #[test]
    fn placement_anchors_to_requested_edge_and_accounts_for_the_bar() {
        for (placement, anchor, insets) in [
            (
                Place::FollowBar,
                Anchor::Top | Anchor::Right,
                [48, 12, 0, 0],
            ),
            (Place::TopLeft, Anchor::Top | Anchor::Left, [48, 0, 0, 12]),
            (Place::TopCenter, Anchor::Top, [48, 0, 0, 0]),
            (Place::TopRight, Anchor::Top | Anchor::Right, [48, 12, 0, 0]),
            (
                Place::BottomLeft,
                Anchor::Bottom | Anchor::Left,
                [0, 0, 12, 12],
            ),
            (Place::BottomCenter, Anchor::Bottom, [0, 0, 12, 0]),
            (
                Place::BottomRight,
                Anchor::Bottom | Anchor::Right,
                [0, 12, 12, 0],
            ),
        ] {
            let settings = layout(Position::Top, &Some("DP-1".into()), 36, false, placement);
            let margin = settings.margin.unwrap();
            assert_eq!(settings.anchor, anchor);
            assert_eq!(
                [margin.top, margin.right, margin.bottom, margin.left],
                insets
            );
            assert_eq!(settings.exclusive_zone, Some(-1));
            assert!(
                matches!(settings.output_option, OutputOption::OutputName(name) if name == "DP-1")
            );
        }
    }

    #[test]
    fn follow_bar_and_history_remain_on_the_bar_side() {
        for (history, placement) in [(false, Place::FollowBar), (true, Place::TopLeft)] {
            let settings = layout(Position::Bottom, &None, 40, history, placement);
            assert_eq!(settings.anchor, Anchor::Bottom | Anchor::Right);
            let margin = settings.margin.unwrap();
            assert_eq!(margin.bottom, 52);
            assert_eq!(margin.right, 12);
        }
    }
}
