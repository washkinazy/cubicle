mod clock;
mod keep_awake;
mod tray_view;

use std::time::Duration;

use iced::{
    Alignment, Element, Length, Size, Subscription, Task, event,
    keyboard::{self, Key, key::Named},
    widget::{Row, button, container, row, scrollable, space, text},
    window::{self, Id},
};
use iced_exwlshell::{
    actions::IcedNewPopupSettings,
    reexport::{Anchor, KeyboardInteractivity, Layer, PixelSize, PopupAnchor, PopupGravity},
    settings::{LayerShellSettings, LayerSize, StartMode},
};

use crate::{
    compositor::{self, Connection, Discovery, Target, Workspace},
    config::{self, Backend, Config, Position},
    ui::style,
};

use self::{
    clock::{CALENDAR_HEIGHT, CALENDAR_WIDTH, LocalTime, Month},
    tray_view::TrayItem,
};
use super::{
    idle,
    tray::{Action as TrayAction, Item, Tray},
};

pub fn layer_settings(bar: &config::Bar) -> LayerShellSettings {
    let edge = match bar.position {
        Position::Top => Anchor::Top,
        Position::Bottom => Anchor::Bottom,
    };
    LayerShellSettings {
        anchor: edge | Anchor::Left | Anchor::Right,
        layer: Layer::Top,
        exclusive_zone: if bar.reserve_space {
            bar.height as i32
        } else {
            0
        },
        size: LayerSize::fill_width(bar.height),
        keyboard_interactivity: KeyboardInteractivity::None,
        start_mode: bar
            .output
            .clone()
            .map(StartMode::TargetScreen)
            .unwrap_or_default(),
        ..Default::default()
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Message {
    Tick,
    Workspace(compositor::Update),
    Switch(Target),
    TrayLoaded(Result<(Tray, Vec<Item>), String>),
    TrayAction(String, TrayAction),
    OperationDone(Result<(), String>),
    ShowCalendar,
    CloseCalendar,
    ShiftMonth(i32),
    CalendarToday,
    ToggleAwake(bool),
    ToggleNotifications,
}

pub(crate) enum Action {
    None,
    Task(Task<Message>),
    OpenCalendar {
        id: Id,
        settings: IcedNewPopupSettings,
    },
    ToggleAwake(bool),
    ToggleNotifications,
}

pub(crate) struct Bar {
    settings: config::Bar,
    modules: config::Modules,
    clock: config::Clock,
    theme: config::Theme,
    backend: Backend,
    compositor: Discovery,
    panel: Option<Id>,
    panel_width: f32,
    panel_output: Option<String>,
    workspaces: Vec<Workspace>,
    connection: Option<Connection>,
    now: Option<LocalTime>,
    calendar: Option<(Id, Month)>,
    keep_awake_minutes: Option<u32>,
    idle_status: idle::Status,
    notifications_enabled: bool,
    tray: Option<Tray>,
    tray_items: Vec<TrayItem>,
    tray_pending: bool,
    tray_error: Option<String>,
}

impl Bar {
    pub fn new(config: Config, compositor: Discovery) -> (Self, Task<Message>) {
        let mut state = Self {
            panel_output: config.bar.output.clone(),
            settings: config.bar,
            modules: config.modules,
            clock: config.clock,
            theme: config.theme,
            backend: config.compositor.backend,
            compositor,
            panel: None,
            panel_width: 0.0,
            workspaces: Vec::new(),
            connection: None,
            now: LocalTime::now(),
            calendar: None,
            keep_awake_minutes: config
                .idle
                .enabled
                .then_some(config.idle.keep_awake_minutes),
            idle_status: idle::Status::default(),
            notifications_enabled: config.notifications.enabled,
            tray: None,
            tray_items: Vec::new(),
            tray_pending: false,
            tray_error: None,
        };
        let task = state.refresh_tray();
        (state, task)
    }

    /// Returns true when this layer becomes the panel.
    pub fn panel_opened(&mut self, id: Id) -> bool {
        if self.panel.is_some() {
            return false;
        }
        self.panel = Some(id);
        true
    }

    pub fn resized(&mut self, id: Id, size: Size) {
        if self.panel == Some(id) {
            self.panel_width = size.width;
        }
    }

    pub fn output_changed(&mut self, id: Id, output: Option<String>) {
        if self.panel == Some(id) {
            self.panel_output = output.or_else(|| self.settings.output.clone());
        }
    }

    /// Returns true when the main panel closed and the application should exit.
    pub fn window_closed(&mut self, id: Id) -> bool {
        if self.panel == Some(id) {
            self.panel = None;
            return true;
        }
        if self.calendar.is_some_and(|(popup, _)| popup == id) {
            self.calendar = None;
        }
        false
    }

    pub fn set_idle_status(&mut self, status: idle::Status) {
        self.idle_status = status;
    }

    fn refresh_tray(&mut self) -> Task<Message> {
        if !self.modules.tray || self.tray_pending {
            return Task::none();
        }
        self.tray_pending = true;
        let tray = self.tray.clone();
        Task::perform(
            async move {
                let tray = match tray {
                    Some(tray) => tray,
                    None => Tray::connect().await.map_err(|err| err.to_string())?,
                };
                let items = tray.items().await.map_err(|err| err.to_string())?;
                Ok((tray, items))
            },
            Message::TrayLoaded,
        )
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::new();
        if self.modules.clock || self.modules.tray {
            subscriptions.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick));
        }
        if self.modules.workspaces && self.backend != Backend::None {
            subscriptions.push(
                Subscription::run_with(self.compositor.clone(), compositor::subscribe)
                    .map(Message::Workspace),
            );
        }
        if self.calendar.is_some() {
            subscriptions.push(event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(Named::Escape),
                    ..
                }) => Some(Message::CloseCalendar),
                _ => None,
            }));
        }
        Subscription::batch(subscriptions)
    }

    pub fn update(&mut self, message: Message) -> Action {
        match message {
            Message::ToggleAwake(timed) => return Action::ToggleAwake(timed),
            Message::ToggleNotifications => return Action::ToggleNotifications,
            Message::Tick => {
                if self.modules.clock {
                    self.now = LocalTime::now();
                }
                return Action::Task(self.refresh_tray());
            }
            Message::Workspace(compositor::Update::Snapshot(connection, workspaces)) => {
                self.connection = Some(connection);
                self.workspaces = workspaces;
            }
            Message::Workspace(compositor::Update::Unavailable) => {
                self.connection = None;
                self.workspaces.clear();
            }
            Message::Switch(target) => {
                if let Some(connection) = self.connection.clone() {
                    return Action::Task(Task::perform(
                        async move {
                            connection
                                .activate(target)
                                .await
                                .map_err(|err| err.to_string())
                        },
                        Message::OperationDone,
                    ));
                }
            }
            Message::TrayLoaded(result) => self.update_tray(result),
            Message::TrayAction(address, action) => {
                if let Some(tray) = self.tray.clone() {
                    return Action::Task(Task::perform(
                        async move {
                            tray.activate(&address, action)
                                .await
                                .map_err(|err| err.to_string())
                        },
                        Message::OperationDone,
                    ));
                }
            }
            Message::OperationDone(Err(message)) => eprintln!("cubicle: {message}"),
            Message::ShowCalendar if self.calendar.is_none() => return self.open_calendar(),
            Message::ShowCalendar | Message::CloseCalendar => {
                if let Some((id, _)) = self.calendar.take() {
                    return Action::Task(window::close(id));
                }
            }
            Message::ShiftMonth(delta) => {
                if let Some((_, month)) = &mut self.calendar {
                    *month = month.shift(delta);
                }
            }
            Message::CalendarToday => {
                if let (Some((_, month)), Some(now)) = (&mut self.calendar, self.now) {
                    *month = now.month;
                }
            }
            Message::OperationDone(Ok(())) => {}
        }
        Action::None
    }

    fn update_tray(&mut self, result: Result<(Tray, Vec<Item>), String>) {
        self.tray_pending = false;
        match result {
            Ok((tray, items)) => {
                self.tray = Some(tray);
                self.tray_error = None;
                let known_items = self.tray_items.iter().map(|item| &item.metadata);
                if !known_items.eq(items.iter()) {
                    self.tray_items = items.into_iter().map(TrayItem::new).collect();
                }
            }
            Err(err) => {
                if self.tray_error.as_ref() != Some(&err) {
                    eprintln!("cubicle: system tray: {err}");
                    self.tray_error = Some(err);
                }
                self.tray = None;
                self.tray_items.clear();
            }
        }
    }

    fn open_calendar(&mut self) -> Action {
        let (Some(parent), Some(now)) = (self.panel, self.now) else {
            return Action::None;
        };
        let (anchor, gravity, y) = match self.settings.position {
            Position::Top => (
                PopupAnchor::Bottom,
                PopupGravity::Bottom,
                self.settings.height as i32 - 1,
            ),
            Position::Bottom => (PopupAnchor::Top, PopupGravity::Top, 0),
        };
        let settings = IcedNewPopupSettings::new(
            parent,
            PixelSize::px(CALENDAR_WIDTH, CALENDAR_HEIGHT),
            ((self.panel_width / 2.0).round() as i32, y),
            PixelSize::px(1, 1),
        )
        .anchor(anchor)
        .gravity(gravity);
        let id = Id::unique();
        self.calendar = Some((id, now.month));
        Action::OpenCalendar { id, settings }
    }

    pub fn view(&self, id: Id) -> Option<Element<'_, Message>> {
        if let (Some((popup, month)), Some(now)) = (self.calendar, self.now)
            && id == popup
        {
            return Some(clock::view(month, now, &self.theme));
        }
        if self.panel != Some(id) {
            return None;
        }

        let theme = &self.theme;
        let bar = &self.settings;
        let workspaces = scrollable(self.workspaces_view())
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::hidden(),
            ))
            .width(Length::Fill);
        let clock: Element<'_, _> = match (self.modules.clock, self.now) {
            (true, Some(now)) => button(text(now.label(&self.clock)).size(14))
                .style(style::control(theme, self.calendar.is_some()))
                .padding([4, 10])
                .on_press(Message::ShowCalendar)
                .into(),
            (true, None) => text("Clock unavailable").size(14).into(),
            _ => space::Space::new().into(),
        };
        let tray = container(
            scrollable(self.tray_view())
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::hidden(),
                ))
                .anchor_right(),
        )
        .align_right(Length::Fill);

        Some(
            container(
                row![workspaces, clock, tray]
                    .align_y(Alignment::Center)
                    .spacing(bar.spacing),
            )
            .padding([0, bar.padding])
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| style::backdrop(theme))
            .into(),
        )
    }

    fn workspaces_view(&self) -> Row<'_, Message> {
        let theme = &self.theme;
        let buttons = self
            .workspaces
            .iter()
            .filter(|workspace| {
                self.panel_output
                    .as_ref()
                    .is_none_or(|output| workspace.output.as_ref() == Some(output))
            })
            .map(|workspace| {
                button(text(&workspace.label).size(13))
                    .on_press(Message::Switch(workspace.target.clone()))
                    .style(style::control(theme, workspace.active))
                    .padding([4, 8])
                    .into()
            });
        Row::with_children(buttons)
            .align_y(Alignment::Center)
            .spacing(self.settings.spacing)
    }

    fn tray_view(&self) -> Row<'_, Message> {
        Row::with_children(
            self.keep_awake_minutes
                .into_iter()
                .map(|minutes| keep_awake::view(self.idle_status, minutes, &self.theme))
                .chain(self.notifications_enabled.then(|| {
                    button(text("Notifications").size(13))
                        .style(style::control(&self.theme, false))
                        .padding([4, 8])
                        .on_press(Message::ToggleNotifications)
                        .into()
                }))
                .chain(self.tray_items.iter().map(|item| item.view(&self.theme))),
        )
        .align_y(Alignment::Center)
        .spacing(self.settings.spacing)
    }
}
