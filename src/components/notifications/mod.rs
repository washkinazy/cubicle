mod model;
mod remote;
mod service;

use std::{collections::HashMap, fmt, sync::Arc, time::Duration};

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
    service::ipc,
    ui::{fonts, style},
};

use self::{
    model::{Availability, Entry, Notice, Snapshot, Token, UiCommand},
    service::Service,
};

pub(crate) use remote::run_managed;

#[derive(Clone)]
pub(crate) struct Message(Event);

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NotificationEvent")
    }
}

#[derive(Clone)]
enum Event {
    Updated(Arc<Snapshot>),
    ManagedUpdate(Arc<ipc::Update<remote::Status>>),
    ManagedNotice(remote::Read, Option<Arc<Notice>>),
    OpenHistory,
    CloseHistory,
    Escape(Id),
    Command(UiCommand, Option<String>),
}

pub(crate) enum Action {
    Open(Id, NewLayerShellSettings),
    Close(Id),
}

enum Backend {
    Local(Service),
    Managed(Box<Managed>),
}

struct Managed {
    client: remote::Client,
    generation: Option<String>,
    history: Vec<remote::HistoryItem>,
    notices: HashMap<Token, Option<Arc<Notice>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Indicator {
    History,
    DoNotDisturb,
}

pub(crate) struct Notifications {
    backend: Option<Backend>,
    snapshot: Arc<Snapshot>,
    edge: config::Position,
    placement: config::NotificationPlacement,
    output: Option<String>,
    panel_height: u32,
    wants_history: bool,
    toast: Window,
    toast_generation: Option<String>,
    history: Window,
}

impl Notifications {
    pub fn new(config: config::Notifications, bar: &config::Bar) -> Self {
        let backend = config.enabled.then(|| Backend::Local(Service::new(config)));
        Self::with_backend(config, bar, backend)
    }

    pub fn managed(
        config: config::Notifications,
        bar: &config::Bar,
        endpoint: ipc::Endpoint,
    ) -> Self {
        let backend = config.enabled.then(|| {
            Backend::Managed(Box::new(Managed {
                client: remote::Client::new(endpoint),
                generation: None,
                history: Vec::new(),
                notices: HashMap::new(),
            }))
        });
        Self::with_backend(config, bar, backend)
    }

    fn with_backend(
        config: config::Notifications,
        bar: &config::Bar,
        backend: Option<Backend>,
    ) -> Self {
        Self {
            backend,
            snapshot: Arc::new(Snapshot::starting(config.do_not_disturb)),
            edge: bar.position,
            placement: config.placement,
            output: bar.output.clone(),
            panel_height: bar.height,
            wants_history: false,
            toast: Window::default(),
            toast_generation: None,
            history: Window::default(),
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let snapshots = match &self.backend {
            Some(Backend::Local(service)) => {
                Subscription::run_with(service.clone(), Service::stream)
                    .map(|snapshot| Message(Event::Updated(snapshot)))
            }
            Some(Backend::Managed(managed)) => Subscription::batch([
                Subscription::run_with(managed.client.clone(), remote::Client::stream).map(Message),
                Subscription::run(service::watch_history_requests)
                    .map(|()| Message(Event::OpenHistory)),
            ]),
            None => return Subscription::none(),
        };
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
        if self.backend.is_none() {
            return Vec::new();
        }
        match message.0 {
            Event::Updated(snapshot) => {
                if snapshot.open_request != self.snapshot.open_request {
                    self.wants_history = true;
                }
                self.snapshot = snapshot;
            }
            Event::ManagedUpdate(update) => self.update_managed(&update),
            Event::ManagedNotice(request, notice) => {
                if let Some(Backend::Managed(managed)) = &mut self.backend
                    && managed.generation.as_ref() == Some(&request.generation)
                    && managed
                        .history
                        .iter()
                        .any(|entry| entry.token == request.token)
                {
                    managed.notices.insert(request.token, notice);
                }
            }
            Event::OpenHistory => self.wants_history = true,
            Event::CloseHistory => self.wants_history = false,
            Event::Escape(id) if self.history.id == Some(id) => self.wants_history = false,
            Event::Command(command, generation)
                if self.snapshot.availability == Availability::Ready =>
            {
                self.submit(command, generation.as_deref());
            }
            _ => {}
        }
        self.reconcile()
    }

    fn update_managed(&mut self, update: &ipc::Update<remote::Status>) {
        let Some(Backend::Managed(managed)) = &mut self.backend else {
            return;
        };
        self.snapshot = Arc::new(match update {
            ipc::Update::Snapshot { generation, value } => {
                if managed.generation.as_ref() != Some(generation) {
                    managed.notices.clear();
                }
                managed.generation = Some(generation.clone());
                managed.history.clone_from(&value.history);
                managed.notices.retain(|token, item| {
                    item.is_some() && managed.history.iter().any(|entry| entry.token == *token)
                });
                Snapshot {
                    availability: value.availability,
                    do_not_disturb: value.do_not_disturb,
                    open_request: 0,
                    toast: value.toast.clone().map(Arc::new),
                    history: Vec::new(),
                }
            }
            ipc::Update::Disconnected => {
                managed.generation = None;
                managed.history.clear();
                managed.notices.clear();
                Snapshot {
                    availability: Availability::Disconnected,
                    ..Snapshot::starting(false)
                }
            }
        });
    }

    fn refresh_managed_history(&mut self) {
        let Some(Backend::Managed(managed)) = &mut self.backend else {
            return;
        };
        let mut history = Vec::new();
        let mut next = None;
        if self.wants_history {
            for item in &managed.history {
                match managed.notices.get(&item.token) {
                    Some(Some(notice)) => history.push(Entry {
                        notice: Arc::clone(notice),
                        active: item.active,
                    }),
                    None if next.is_none() => {
                        next = managed.generation.as_ref().map(|generation| remote::Read {
                            generation: generation.clone(),
                            token: item.token,
                        });
                    }
                    _ => {}
                }
            }
        } else {
            managed.notices.clear();
        }
        managed.client.read(next);
        Arc::make_mut(&mut self.snapshot).history = history;
    }

    fn generation(&self) -> Option<&str> {
        match &self.backend {
            Some(Backend::Managed(managed)) => managed.generation.as_deref(),
            _ => None,
        }
    }

    fn submit(&self, command: UiCommand, generation: Option<&str>) {
        match &self.backend {
            Some(Backend::Local(service)) => service.submit(command),
            Some(Backend::Managed(managed)) => {
                if let Some(generation) = generation
                    && managed.generation.as_deref() == Some(generation)
                {
                    managed.client.apply(generation, command);
                }
            }
            None => {}
        }
    }

    pub fn toggle_history(&mut self) -> Vec<Action> {
        if self.backend.is_none() {
            return Vec::new();
        }
        self.wants_history = !self.wants_history;
        self.reconcile()
    }

    pub fn show_history(&mut self) -> Vec<Action> {
        if self.backend.is_none() {
            return Vec::new();
        }
        self.wants_history = true;
        self.reconcile()
    }

    pub fn do_not_disturb(&self) -> Option<bool> {
        (self.snapshot.availability == Availability::Ready).then_some(self.snapshot.do_not_disturb)
    }

    pub fn indicator(&self) -> Option<Indicator> {
        let backend = self.backend.as_ref()?;
        if self.do_not_disturb() == Some(true) {
            return Some(Indicator::DoNotDisturb);
        }
        let has_history = match backend {
            Backend::Local(_) => !self.snapshot.history.is_empty(),
            Backend::Managed(managed) => !managed.history.is_empty(),
        };
        has_history.then_some(Indicator::History)
    }

    pub fn toggle_do_not_disturb(&self) {
        if self.do_not_disturb().is_some() {
            self.submit(UiCommand::ToggleDoNotDisturb, self.generation());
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
                if let Some(notice) = &self.snapshot.toast {
                    self.submit(
                        UiCommand::Dismiss(notice.token),
                        self.toast_generation.as_deref(),
                    );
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
        self.refresh_managed_history();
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
        if self.toast.id.is_none() {
            self.toast_generation = self.generation().map(str::to_owned);
        }
        let current = self.toast_generation.as_deref() == self.generation();
        self.toast.set_visible(
            current && !self.wants_history && self.snapshot.toast.is_some(),
            config,
            &mut actions,
        );
        actions
    }

    pub fn view<'a>(&'a self, id: Id, theme: &'a config::Theme) -> Option<Element<'a, Message>> {
        if self.history.id == Some(id) {
            return Some(self.history_view(theme));
        }
        if self.toast.id == Some(id) && self.toast_generation.as_deref() == self.generation() {
            return self
                .snapshot
                .toast
                .as_ref()
                .map(|notice| toast_view(notice, self.toast_generation.as_deref(), theme));
        }
        None
    }

    fn history_view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let ready = self.snapshot.availability == Availability::Ready;
        let generation = self.generation();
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
                    ready.then_some(command(UiCommand::ToggleDoNotDisturb, generation))
                ),
            space::horizontal(),
            button(text("Clear history").size(fonts::standard_size(13)))
                .style(style::control(theme, false))
                .on_press_maybe(
                    (ready && !self.snapshot.history.is_empty())
                        .then_some(command(UiCommand::ClearHistory, generation))
                ),
        ]
        .align_y(Alignment::Center);
        let mut entries = Column::new().spacing(12);
        let status = match self.snapshot.availability {
            Availability::Starting => Some("Connecting to the notification service…"),
            Availability::Ready if self.loading_history() => Some("Loading notification history…"),
            Availability::Ready if self.snapshot.history.is_empty() => Some("No notifications yet"),
            Availability::NameTaken => Some(
                "Another desktop notification service is active. Cubicle will retry when it stops.",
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
                details = details.push(action_buttons(notice, generation, theme));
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

    fn loading_history(&self) -> bool {
        matches!(&self.backend, Some(Backend::Managed(managed)) if
            self.snapshot.history.is_empty()
                && managed.history.iter().any(|item| !managed.notices.contains_key(&item.token)))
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

fn toast_view<'a>(
    notice: &'a Notice,
    generation: Option<&str>,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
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
        notice_button(
            "Dismiss",
            UiCommand::Dismiss(notice.token),
            generation,
            theme
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut details = column![notice_text(notice)].spacing(6);
    if !notice.actions.is_empty() {
        details = details.push(action_buttons(notice, generation, theme));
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

fn action_buttons<'a>(
    notice: &'a Notice,
    generation: Option<&str>,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    Column::with_children(notice.actions.iter().map(|(key, label)| {
        notice_button(
            label,
            UiCommand::Invoke(notice.token, key.clone()),
            generation,
            theme,
        )
    }))
    .spacing(4)
    .into()
}

fn notice_button<'a>(
    label: &'a str,
    action: UiCommand,
    generation: Option<&str>,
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
    .on_press(command(action, generation))
    .into()
}

fn command(action: UiCommand, generation: Option<&str>) -> Message {
    Message(Event::Command(action, generation.map(str::to_owned)))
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
    fn indicator_uses_managed_history_with_the_panel_closed_and_prioritizes_dnd() {
        let endpoint =
            ipc::Endpoint::for_test(std::path::Path::new("/fixture"), ipc::Role::Notifications);
        let mut notifications = Notifications::managed(
            config::Notifications::default(),
            &config::Bar::default(),
            endpoint,
        );
        let entry = remote::HistoryItem {
            token: Token { id: 1, revision: 1 },
            active: false,
        };
        for (dnd, has_history, expected) in [
            (false, false, None),
            (false, true, Some(Indicator::History)),
            (true, true, Some(Indicator::DoNotDisturb)),
            (true, false, Some(Indicator::DoNotDisturb)),
            (false, false, None),
        ] {
            notifications.update(Message(Event::ManagedUpdate(Arc::new(
                ipc::Update::Snapshot {
                    generation: "fixture".into(),
                    value: remote::Status {
                        availability: Availability::Ready,
                        do_not_disturb: dnd,
                        toast: None,
                        history: has_history.then_some(entry).into_iter().collect(),
                    },
                },
            ))));
            assert!(notifications.snapshot.history.is_empty());
            assert_eq!(notifications.indicator(), expected);
        }
    }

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
