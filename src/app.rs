mod wayland;

use std::path::PathBuf;

use iced::{
    Color, Element, Size, Subscription, Task, Theme, event,
    keyboard::{self, Key, key::Named},
    widget::space,
    window::{self, Id},
};
use iced_exwlshell::{
    reexport::{
        Anchor, KeyboardInteractivity, Layer, LayerSize, NewLayerShellSettings, OutputOption,
    },
    settings::Settings,
    to_exwlshell_message,
};
use iced_wayland_subscriber::shell::{self, ShellEvent, ShellReceiver, ShellType};

use crate::{
    components::{bar, clipboard, idle, night_light, notifications, osd, settings, wallpaper},
    compositor::Discovery,
    config::{self, Config},
    ui::style,
};

pub fn run(config: Config, config_path: PathBuf) -> config::Result<()> {
    let compositor = Discovery::from_env(config.compositor.backend);
    let wayland = wayland::connect()?;
    let idle = config
        .idle
        .enabled
        .then(|| idle::Service::new(wayland.clone(), config.idle.clone()));
    let night_light = config
        .night_light
        .enabled
        .then(|| night_light::Service::new(wayland.clone(), config.night_light.clone()));
    let clipboard_connection = wayland.clone();
    let (shell_broadcast, shell_events) = shell::channel();
    let settings = Settings {
        layer_settings: bar::layer_settings(&config.bar),
        shell_broadcast,
        with_connection: Some(wayland.into()),
        ..Default::default()
    };
    iced_exwlshell::daemon(
        move || {
            App::new(
                config.clone(),
                compositor.clone(),
                shell_events.clone(),
                idle.clone(),
                night_light.clone(),
                config_path.clone(),
                clipboard_connection.clone(),
            )
        },
        "cubicle",
        App::update,
        App::view,
    )
    .settings(settings)
    .style(|state, _: &Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: style::color(state.theme.foreground),
    })
    .on_new_shell(|info| {
        (info.shell == ShellType::LayerShell).then_some(Message::LayerOpened(info.window))
    })
    .subscription(App::subscription)
    .run()?;
    Ok(())
}

#[to_exwlshell_message]
#[derive(Clone, Debug)]
enum Message {
    Bar(bar::Message),
    Osd(osd::Message),
    Notifications(notifications::Message),
    Settings(settings::Message),
    Clipboard(clipboard::Message),
    CloseTool(Id),
    IdleStatus(idle::Status),
    NightLightStatus(night_light::Status),
    Wallpaper(wallpaper::Message),
    MonitorChanged { id: u32, name: Option<String> },
    MonitorRemoved(u32),
    LayerOpened(Id),
    Resized(Id, Size),
    WindowClosed(Id),
    OutputChanged(Id, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Settings,
    Clipboard,
}

struct App {
    bar: bar::Bar,
    osd: osd::Osd,
    notifications: notifications::Notifications,
    idle: Option<idle::Service>,
    night_light: Option<night_light::Service>,
    wallpaper: Option<wallpaper::Wallpaper>,
    theme: config::Theme,
    shell_events: ShellReceiver,
    tool: Option<(Id, Tool)>,
    tool_bar: config::Bar,
    settings: settings::Settings,
    clipboard: Option<clipboard::Clipboard>,
}

impl App {
    fn new(
        config: Config,
        compositor: Discovery,
        shell_events: ShellReceiver,
        idle: Option<idle::Service>,
        night_light: Option<night_light::Service>,
        config_path: PathBuf,
        clipboard_connection: wayland_client::Connection,
    ) -> (Self, Task<Message>) {
        let theme = config.theme.clone();
        let osd = osd::Osd::new(config.osd);
        let notifications = notifications::Notifications::new(config.notifications, &config.bar);
        let wallpaper = config
            .wallpaper
            .enabled
            .then(|| wallpaper::Wallpaper::new(config.wallpaper.clone(), &config_path));
        let tool_bar = config.bar.clone();
        let settings = settings::Settings::new(config_path, config.clone());
        let clipboard = config
            .clipboard
            .enabled
            .then(|| clipboard::Clipboard::new(clipboard_connection, config.clipboard));
        let (bar, task) = bar::Bar::new(config, compositor);
        let app = Self {
            bar,
            osd,
            notifications,
            idle,
            night_light,
            wallpaper,
            theme,
            shell_events,
            tool: None,
            tool_bar,
            settings,
            clipboard,
        };
        (app, task.map(Message::Bar))
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            window::close_events().map(Message::WindowClosed),
            window::resize_events().map(|(id, size)| Message::Resized(id, size)),
            self.shell_events.listen().filter_map(|event| match event {
                ShellEvent::WindowOutputChanged { window, output } => Some(Message::OutputChanged(
                    window,
                    output.and_then(|output| output.name),
                )),
                ShellEvent::OutputAdded(output) | ShellEvent::OutputUpdated(output) => {
                    Some(Message::MonitorChanged {
                        id: output.id,
                        name: output.name,
                    })
                }
                ShellEvent::OutputRemoved(output) => Some(Message::MonitorRemoved(output.id)),
                _ => None,
            }),
            self.osd.subscription().map(Message::Osd),
            self.notifications
                .subscription()
                .map(Message::Notifications),
            self.idle
                .as_ref()
                .map_or_else(Subscription::none, |service| {
                    Subscription::run_with(service.clone(), idle::Service::stream)
                        .map(Message::IdleStatus)
                }),
            self.night_light
                .as_ref()
                .map_or_else(Subscription::none, |service| {
                    Subscription::run_with(service.clone(), night_light::Service::stream)
                        .map(Message::NightLightStatus)
                }),
            self.bar.subscription().map(Message::Bar),
            self.settings.subscription().map(Message::Settings),
            self.clipboard
                .as_ref()
                .map_or_else(Subscription::none, |clipboard| {
                    clipboard.subscription().map(Message::Clipboard)
                }),
            if self.tool.is_some() {
                event::listen_with(|event, _, id| match event {
                    iced::Event::Keyboard(keyboard::Event::KeyPressed {
                        key: Key::Named(Named::Escape),
                        ..
                    }) => Some(Message::CloseTool(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Bar(message) => match self.bar.update(message) {
                bar::Action::None => {}
                bar::Action::Task(task) => return task.map(Message::Bar),
                bar::Action::OpenPopup { id, settings } => {
                    return Task::done(Message::NewPopUp { id, settings });
                }
                bar::Action::NightLight { reset } => {
                    if let Some(service) = &self.night_light {
                        if reset {
                            service.automatic();
                        } else {
                            service.toggle();
                        }
                    }
                }
                bar::Action::OpenSettings => return self.open_tool(Tool::Settings),
                bar::Action::OpenClipboard if self.clipboard.is_some() => {
                    return self.open_tool(Tool::Clipboard);
                }
                bar::Action::OpenClipboard => {}
                bar::Action::ToggleAwake(timed) => {
                    if let Some(idle) = &self.idle {
                        idle.toggle(timed);
                    }
                }
                bar::Action::ToggleNotifications => {
                    return notification_actions(self.notifications.toggle_history());
                }
            },
            Message::Notifications(message) => {
                return notification_actions(self.notifications.update(message));
            }
            Message::Osd(message) => match self.osd.update(message) {
                osd::Action::Task(task) => return task.map(Message::Osd),
                osd::Action::Open {
                    id,
                    settings,
                    timer,
                } => {
                    return Task::batch([
                        Task::done(Message::NewLayerShell { id, settings }),
                        timer.map(Message::Osd),
                    ]);
                }
            },
            Message::Settings(settings::Message::Close)
                if self.tool.is_some_and(|(_, tool)| tool == Tool::Settings) =>
            {
                return self.close_tool();
            }
            Message::Clipboard(clipboard::Message::Close)
                if self.tool.is_some_and(|(_, tool)| tool == Tool::Clipboard) =>
            {
                return self.close_tool();
            }
            Message::Settings(message) => {
                let update = self.settings.update(message);
                if let Some(config) = update.apply {
                    self.theme = config.theme.clone();
                    self.bar.apply_settings(&config);
                }
                return update.task.map(Message::Settings);
            }
            Message::Clipboard(message) => {
                if let Some(clipboard) = &mut self.clipboard {
                    clipboard.update(message);
                }
            }
            Message::CloseTool(id) if self.tool.is_some_and(|(window, _)| window == id) => {
                return self.close_tool();
            }
            Message::IdleStatus(status) => self.bar.set_idle_status(status),
            Message::NightLightStatus(status) => self.bar.set_night_light_status(status),
            Message::MonitorChanged { id, name } => {
                if let Some(wallpaper) = &mut self.wallpaper {
                    let action = wallpaper.output_changed(id, name.as_deref());
                    let load = action.task.map(Message::Wallpaper);
                    if let Some((id, settings)) = action.open {
                        return Task::batch([
                            Task::done(Message::NewLayerShell { id, settings }),
                            load,
                        ]);
                    }
                    return load;
                }
            }
            Message::MonitorRemoved(output) => {
                if let Some(wallpaper) = &mut self.wallpaper {
                    return wallpaper.output_removed(output).map(Message::Wallpaper);
                }
            }
            Message::Wallpaper(message) => {
                if let Some(wallpaper) = &mut self.wallpaper {
                    return wallpaper.update(message).map(Message::Wallpaper);
                }
            }
            Message::LayerOpened(id) => {
                if let Some(wallpaper) = &mut self.wallpaper {
                    match wallpaper.layer_opened(id) {
                        wallpaper::LayerOpened::Other => {}
                        wallpaper::LayerOpened::Active => return Task::none(),
                        wallpaper::LayerOpened::Retired => return window::close(id),
                    }
                }
                if !self.osd.owns(id)
                    && !self.notifications.owns(id)
                    && self.tool.is_none_or(|(window, _)| window != id)
                    && self.bar.panel_opened(id)
                {
                    return window::size(id).map(move |size| Message::Resized(id, size));
                }
            }
            Message::Resized(id, size) => self.bar.resized(id, size),
            Message::OutputChanged(id, output) => self.bar.output_changed(id, output),
            Message::WindowClosed(id) => {
                if self.bar.window_closed(id) {
                    return iced::exit();
                }
                self.osd.window_closed(id);
                if self.tool.is_some_and(|(window, _)| window == id) {
                    self.take_tool();
                }
                if self.notifications.owns(id) {
                    return notification_actions(self.notifications.window_closed(id));
                }
                if let Some(wallpaper) = &mut self.wallpaper {
                    return wallpaper.window_closed(id).map(Message::Wallpaper);
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn open_tool(&mut self, tool: Tool) -> Task<Message> {
        if self.tool.is_some_and(|(_, current)| current == tool) {
            return self.close_tool();
        }
        let close = self.close_tool();
        let id = Id::unique();
        self.tool = Some((id, tool));
        let (namespace, width, height) = match tool {
            Tool::Settings => ("cubicle-settings", 700, 530),
            Tool::Clipboard => ("cubicle-clipboard", 610, 460),
        };
        let gap = 8;
        let margin = self.tool_bar.height as i32 + gap;
        let (anchor, margin) = match self.tool_bar.position {
            config::Position::Top => (Anchor::Top, (margin, gap, 0, 0)),
            config::Position::Bottom => (Anchor::Bottom, (0, gap, margin, 0)),
        };
        let settings = NewLayerShellSettings {
            size: LayerSize::px(width, height),
            layer: Layer::Overlay,
            anchor: anchor | Anchor::Right,
            exclusive_zone: Some(-1),
            margin: Some(margin),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            output_option: self
                .tool_bar
                .output
                .clone()
                .map_or(OutputOption::LastOutput, OutputOption::OutputName),
            events_transparent: false,
            namespace: Some(namespace.into()),
            blur_option: Default::default(),
        };
        let load = if tool == Tool::Settings {
            self.settings.opened().map(Message::Settings)
        } else {
            Task::none()
        };
        Task::batch([
            close,
            load,
            Task::done(Message::NewLayerShell { id, settings }),
        ])
    }

    fn take_tool(&mut self) -> Option<Id> {
        let (id, tool) = self.tool.take()?;
        if tool == Tool::Clipboard
            && let Some(clipboard) = &mut self.clipboard
        {
            clipboard.closed();
        }
        Some(id)
    }

    fn close_tool(&mut self) -> Task<Message> {
        self.take_tool().map_or_else(Task::none, window::close)
    }

    fn view(&self, id: Id) -> Element<'_, Message> {
        if let Some(view) = self.osd.view(id, &self.theme) {
            return view.map(Message::Osd);
        }
        if let Some(view) = self.notifications.view(id, &self.theme) {
            return view.map(Message::Notifications);
        }
        if let Some(view) = self
            .wallpaper
            .as_ref()
            .and_then(|wallpaper| wallpaper.view(id, &self.theme))
        {
            return view.map(Message::Wallpaper);
        }
        if let Some((window, tool)) = self.tool
            && window == id
        {
            match tool {
                Tool::Settings => return self.settings.view(&self.theme).map(Message::Settings),
                Tool::Clipboard => {
                    if let Some(clipboard) = &self.clipboard {
                        return clipboard.view(&self.theme).map(Message::Clipboard);
                    }
                }
            }
        }
        self.bar
            .view(id)
            .map(|view| view.map(Message::Bar))
            .unwrap_or_else(|| space::Space::new().into())
    }
}

fn notification_actions(actions: Vec<notifications::Action>) -> Task<Message> {
    Task::batch(actions.into_iter().map(|action| match action {
        notifications::Action::Open(id, settings) => {
            Task::done(Message::NewLayerShell { id, settings })
        }
        notifications::Action::Close(id) => window::close(id),
    }))
}
