mod clock;
pub(crate) mod idle;
mod osd;
mod style;
mod tray_view;
mod wayland;

use std::time::Duration;

use iced::{
    Alignment, Color, Element, Length, Size, Subscription, Task, Theme, event,
    keyboard::{self, Key, key::Named},
    widget::{Row, button, container, row, scrollable, space, text},
    window::{self, Id},
};
use iced_exwlshell::{
    actions::IcedNewPopupSettings,
    reexport::{Anchor, KeyboardInteractivity, Layer, PixelSize, PopupAnchor, PopupGravity},
    settings::{LayerShellSettings, LayerSize, Settings, StartMode},
    to_exwlshell_message,
};
use iced_wayland_subscriber::shell::{self, ShellEvent, ShellReceiver, ShellType};

use crate::{
    compositor::{self, Connection, Discovery, Target, Workspace},
    config::{self, Backend, Config, Position},
    tray::{Action as TrayAction, Item, Tray},
};

use self::{
    clock::{CALENDAR_HEIGHT, CALENDAR_WIDTH, LocalTime, Month},
    tray_view::TrayItem,
};

pub fn run(config: Config) -> config::Result<()> {
    let compositor = Discovery::from_env(config.compositor.backend);
    let wayland = wayland::connect()?;
    let idle = config
        .idle
        .enabled
        .then(|| idle::Service::new(wayland.clone(), config.idle.clone()));
    let (shell_broadcast, shell_events) = shell::channel();
    let bar = &config.bar;
    let edge = match bar.position {
        Position::Top => Anchor::Top,
        Position::Bottom => Anchor::Bottom,
    };
    let settings = Settings {
        layer_settings: LayerShellSettings {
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
        },
        shell_broadcast,
        with_connection: Some(wayland.into()),
        ..Default::default()
    };
    iced_exwlshell::daemon(
        move || {
            Bar::new(
                config.clone(),
                compositor.clone(),
                shell_events.clone(),
                idle.clone(),
            )
        },
        "cubicle",
        Bar::update,
        Bar::view,
    )
    .settings(settings)
    .style(|state, _: &Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: style::color(state.config.theme.foreground),
    })
    .on_new_shell(|info| {
        (info.shell == ShellType::LayerShell).then_some(Message::PanelOpened(info.window))
    })
    .subscription(Bar::subscription)
    .run()?;
    Ok(())
}

#[to_exwlshell_message]
#[derive(Clone, Debug)]
enum Message {
    Tick,
    Workspace(compositor::Update),
    Switch(Target),
    TrayLoaded(Result<(Tray, Vec<Item>), String>),
    TrayAction(String, TrayAction),
    OperationDone(Result<(), String>),
    PanelOpened(Id),
    Resized(Id, Size),
    WindowClosed(Id),
    OutputChanged(Id, Option<String>),
    ShowCalendar,
    CloseCalendar,
    ShiftMonth(i32),
    CalendarToday,
    OsdEvent(osd::Event),
    OsdElapsed(Id),
    IdleStatus(idle::Status),
    ToggleAwake(bool),
}

struct Bar {
    config: Config,
    compositor: Discovery,
    shell_events: ShellReceiver,
    panel: Option<Id>,
    panel_width: f32,
    panel_output: Option<String>,
    workspaces: Vec<Workspace>,
    connection: Option<Connection>,
    now: Option<LocalTime>,
    calendar: Option<(Id, Month)>,
    osd: Option<osd::Overlay>,
    idle: Option<idle::Service>,
    idle_status: idle::Status,
    tray: Option<Tray>,
    tray_items: Vec<TrayItem>,
    tray_pending: bool,
    tray_error: Option<String>,
}

impl Bar {
    fn new(
        config: Config,
        compositor: Discovery,
        shell_events: ShellReceiver,
        idle: Option<idle::Service>,
    ) -> (Self, Task<Message>) {
        let mut state = Self {
            panel_output: config.bar.output.clone(),
            config,
            compositor,
            shell_events,
            panel: None,
            panel_width: 0.0,
            workspaces: Vec::new(),
            connection: None,
            now: LocalTime::now(),
            calendar: None,
            osd: None,
            idle,
            idle_status: idle::Status::default(),
            tray: None,
            tray_items: Vec::new(),
            tray_pending: false,
            tray_error: None,
        };
        let task = state.refresh_tray();
        (state, task)
    }

    fn refresh_tray(&mut self) -> Task<Message> {
        if !self.config.modules.tray || self.tray_pending {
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

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            window::close_events().map(Message::WindowClosed),
            window::resize_events().map(|(id, size)| Message::Resized(id, size)),
            self.shell_events.listen().filter_map(|event| match event {
                ShellEvent::WindowOutputChanged { window, output } => Some(Message::OutputChanged(
                    window,
                    output.and_then(|output| output.name),
                )),
                _ => None,
            }),
            osd::subscribe(self.config.osd),
        ];
        if let Some(idle) = &self.idle {
            subscriptions.push(idle.subscribe());
        }
        if self.config.modules.clock || self.config.modules.tray {
            subscriptions.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick));
        }
        if self.config.modules.workspaces && self.config.compositor.backend != Backend::None {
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

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::IdleStatus(status) => self.idle_status = status,
            Message::ToggleAwake(timed) => {
                if let Some(idle) = &self.idle {
                    idle.toggle(timed);
                }
            }
            Message::Tick => {
                if self.config.modules.clock {
                    self.now = LocalTime::now();
                }
                return self.refresh_tray();
            }
            Message::PanelOpened(id)
                if self.panel.is_none() && self.osd.as_ref().is_none_or(|osd| osd.id != id) =>
            {
                self.panel = Some(id);
                return window::size(id).map(move |size| Message::Resized(id, size));
            }
            Message::Resized(id, size) if Some(id) == self.panel => {
                self.panel_width = size.width;
            }
            Message::OutputChanged(id, output) if Some(id) == self.panel => {
                self.panel_output = output.or_else(|| self.config.bar.output.clone());
            }
            Message::WindowClosed(id) if Some(id) == self.panel => {
                self.panel = None;
                return iced::exit();
            }
            Message::WindowClosed(id) if self.calendar.is_some_and(|(popup, _)| popup == id) => {
                self.calendar = None;
            }
            Message::WindowClosed(id) if self.osd.as_ref().is_some_and(|osd| osd.id == id) => {
                self.osd = None;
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
                    return Task::perform(
                        async move {
                            connection
                                .activate(target)
                                .await
                                .map_err(|err| err.to_string())
                        },
                        Message::OperationDone,
                    );
                }
            }
            Message::TrayLoaded(result) => self.update_tray(result),
            Message::TrayAction(address, action) => {
                if let Some(tray) = self.tray.clone() {
                    return Task::perform(
                        async move {
                            tray.activate(&address, action)
                                .await
                                .map_err(|err| err.to_string())
                        },
                        Message::OperationDone,
                    );
                }
            }
            Message::OperationDone(Err(message)) => eprintln!("cubicle: {message}"),
            Message::ShowCalendar if self.calendar.is_none() => return self.open_calendar(),
            Message::ShowCalendar | Message::CloseCalendar => {
                if let Some((id, _)) = self.calendar.take() {
                    return window::close(id);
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
            Message::OsdEvent(event) => {
                if let Some(osd) = &mut self.osd {
                    osd.refresh(event, self.config.osd);
                } else {
                    let (osd, task) = osd::Overlay::open(event, self.config.osd);
                    self.osd = Some(osd);
                    return task;
                }
            }
            Message::OsdElapsed(id) => {
                if let Some(osd) = &self.osd
                    && osd.id == id
                {
                    if !osd.expired() {
                        return osd.timer();
                    }
                    self.osd = None;
                    return window::close(id);
                }
            }
            _ => {}
        }
        Task::none()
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

    fn open_calendar(&mut self) -> Task<Message> {
        let (Some(parent), Some(now)) = (self.panel, self.now) else {
            return Task::none();
        };
        let (anchor, gravity, y) = match self.config.bar.position {
            Position::Top => (
                PopupAnchor::Bottom,
                PopupGravity::Bottom,
                self.config.bar.height as i32 - 1,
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
        let (id, task) = Message::popup_open(settings);
        self.calendar = Some((id, now.month));
        task
    }

    fn view(&self, id: Id) -> Element<'_, Message> {
        if let Some(osd) = &self.osd
            && osd.id == id
        {
            return osd.view(&self.config.theme);
        }
        if let (Some((popup, month)), Some(now)) = (self.calendar, self.now)
            && id == popup
        {
            return clock::view(month, now, &self.config.theme);
        }
        if self.panel != Some(id) {
            return space::Space::new().into();
        }

        let theme = &self.config.theme;
        let bar = &self.config.bar;
        let workspaces = scrollable(self.workspaces_view())
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::hidden(),
            ))
            .width(Length::Fill);
        let clock: Element<'_, _> = match (self.config.modules.clock, self.now) {
            (true, Some(now)) => button(text(now.label(&self.config.clock)).size(14))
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
        .into()
    }

    fn workspaces_view(&self) -> Row<'_, Message> {
        let theme = &self.config.theme;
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
            .spacing(self.config.bar.spacing)
    }

    fn tray_view(&self) -> Row<'_, Message> {
        Row::with_children(
            self.idle
                .iter()
                .map(|idle| idle.view(self.idle_status, &self.config.theme))
                .chain(
                    self.tray_items
                        .iter()
                        .map(|item| item.view(&self.config.theme)),
                ),
        )
        .align_y(Alignment::Center)
        .spacing(self.config.bar.spacing)
    }
}
