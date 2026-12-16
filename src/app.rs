pub(crate) mod wayland;

use std::path::PathBuf;

use iced::{
    Color, Element, Size, Subscription, Task, Theme, event,
    keyboard::{self, Key, key::Named},
    widget::space,
    window::{self, Id},
};
use iced_exwlshell::{
    ExWlSettings,
    reexport::{
        Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
        OutputOption,
    },
    settings::{LayerShellSettings, StartMode},
    to_exwlshell_message,
};
use iced_wayland_subscriber::shell::{self, ShellEvent, ShellReceiver, ShellType};

use crate::{
    components::{
        audio, bar, clipboard, control_center, idle, launcher, night_light, notifications, osd,
        settings, wallpaper,
    },
    compositor::Discovery,
    config::{self, Config},
    ui::{accent, style},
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
    let settings = ExWlSettings {
        layer_settings: LayerShellSettings {
            start_mode: StartMode::Background,
            ..Default::default()
        },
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
    .wl_settings(settings)
    .style(|state, _: &Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: style::color(state.theme.foreground),
    })
    .on_new_shell(|info| {
        (info.shell == ShellType::LayerShell).then_some(Message::LayerOpened(info.window))
    })
    .subscription(App::subscription)
    .run()?;
    Err("the Wayland event loop stopped unexpectedly".into())
}

#[to_exwlshell_message]
#[derive(Clone, Debug)]
enum Message {
    Bar(bar::Message),
    Osd(osd::Message),
    Audio(audio::Update),
    AudioChangeFinished { sequence: u64, success: bool },
    ControlCenter(control_center::Message),
    Notifications(notifications::Message),
    Settings(settings::Message),
    Clipboard(clipboard::Message),
    Launcher(launcher::Message),
    LauncherKey(Id, launcher::Message),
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
    Launcher,
    Clipboard,
    ControlCenter,
}

struct App {
    bar: bar::Bar,
    osd: osd::Osd,
    audio: Option<audio::Service>,
    control_center: control_center::ControlCenter,
    notifications: notifications::Notifications,
    idle: Option<idle::Service>,
    night_light: Option<night_light::Service>,
    wallpaper: Option<wallpaper::Wallpaper>,
    configured_theme: config::Theme,
    theme: config::Theme,
    shell_events: ShellReceiver,
    tool: Option<(Id, Tool)>,
    tool_bar: config::Bar,
    settings: settings::Settings,
    clipboard: Option<clipboard::Clipboard>,
    launcher: Option<launcher::Launcher>,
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
        let audio = audio::Service::new(audio::Sources {
            output: config.modules.control_center || (config.osd.enabled && config.osd.volume),
            microphone: config.modules.control_center
                || (config.osd.enabled && config.osd.microphone),
        });
        let control_center = control_center::ControlCenter::new(&config);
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
        let launcher = config
            .launcher
            .enabled
            .then(|| launcher::Launcher::new(&config));
        let (bar, task) = bar::Bar::new(config, compositor);
        let app = Self {
            bar,
            osd,
            audio,
            control_center,
            notifications,
            idle,
            night_light,
            wallpaper,
            configured_theme: theme.clone(),
            theme,
            shell_events,
            tool: None,
            tool_bar,
            settings,
            clipboard,
            launcher,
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
                    output.and_then(|output| output.name.clone()),
                )),
                ShellEvent::OutputAdded(output) | ShellEvent::OutputUpdated(output) => {
                    Some(Message::MonitorChanged {
                        id: output.id,
                        name: output.name.clone(),
                    })
                }
                ShellEvent::OutputRemoved(output) => Some(Message::MonitorRemoved(output.id)),
                _ => None,
            }),
            self.osd.subscription().map(Message::Osd),
            self.audio
                .as_ref()
                .map_or_else(Subscription::none, |service| {
                    Subscription::run_with(service.clone(), audio::Service::stream)
                        .map(Message::Audio)
                }),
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
            self.launcher.as_ref().map_or_else(Subscription::none, |_| {
                launcher::Launcher::subscription().map(Message::Launcher)
            }),
            if self.tool.is_some_and(|(_, tool)| tool == Tool::Launcher) {
                event::listen_with(|event, _, id| {
                    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
                        key, modifiers, ..
                    }) = event
                    else {
                        return None;
                    };
                    let message = match key {
                        Key::Named(Named::ArrowUp) => launcher::Message::Move(-1),
                        Key::Named(Named::ArrowDown) => launcher::Message::Move(1),
                        Key::Character(key) if modifiers.control() => match key.as_str() {
                            "1" => launcher::Message::Tab(launcher::Tab::Actions),
                            "2" => launcher::Message::Tab(launcher::Tab::Apps),
                            "3" => launcher::Message::Tab(launcher::Tab::Files),
                            _ => return None,
                        },
                        _ => return None,
                    };
                    Some(Message::LauncherKey(id, message))
                })
            } else {
                Subscription::none()
            },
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
                bar::Action::OpenPanel { id, settings } => {
                    return Task::done(Message::NewLayerShell { id, settings });
                }
                bar::Action::OpenPopup { id, settings } => {
                    return Task::done(Message::NewPopUp { id, settings });
                }
                bar::Action::NightLight { reset } => self.set_night_light(reset),
                bar::Action::OpenSettings => return self.open_tool(Tool::Settings),
                bar::Action::OpenLauncher if self.launcher.is_some() => {
                    return self.open_tool(Tool::Launcher);
                }
                bar::Action::OpenLauncher => {}
                bar::Action::OpenClipboard if self.clipboard.is_some() => {
                    return self.open_tool(Tool::Clipboard);
                }
                bar::Action::OpenClipboard => {}
                bar::Action::OpenControlCenter => return self.open_tool(Tool::ControlCenter),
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
                let actions = self.notifications.update(message);
                self.control_center.do_not_disturb = self.notifications.do_not_disturb();
                return notification_actions(actions);
            }
            Message::Osd(message) => return osd_action(self.osd.update(message)),
            Message::Audio(update) => {
                let previous = self.control_center.observe_audio(update);
                return osd_action(self.osd.audio_update(&previous, &self.control_center.audio));
            }
            Message::AudioChangeFinished { sequence, success } => {
                self.control_center.finish_audio_command(sequence, success);
                if let Some(audio) = &self.audio {
                    audio.confirm(sequence);
                }
            }
            Message::ControlCenter(message)
                if self
                    .tool
                    .is_some_and(|(_, tool)| tool == Tool::ControlCenter) =>
            {
                return self.control_action(message);
            }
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
                    self.configured_theme = config.theme.clone();
                    self.bar.apply_settings(&config);
                    self.resolve_theme();
                }
                return update.task.map(Message::Settings);
            }
            Message::Clipboard(message) => {
                if let Some(clipboard) = &mut self.clipboard {
                    clipboard.update(message);
                }
            }
            Message::Launcher(launcher::Message::Open) if self.launcher.is_some() => {
                if !self.tool.is_some_and(|(_, tool)| tool == Tool::Launcher) {
                    return self.open_tool(Tool::Launcher);
                }
            }
            Message::Launcher(launcher::Message::Close)
                if self.tool.is_some_and(|(_, tool)| tool == Tool::Launcher) =>
            {
                return self.close_tool();
            }
            Message::Launcher(message) => return self.launcher_message(message),
            Message::LauncherKey(id, message) if self.tool == Some((id, Tool::Launcher)) => {
                return self.launcher_message(message);
            }
            Message::CloseTool(id) if self.tool.is_some_and(|(window, _)| window == id) => {
                return self.close_tool();
            }
            Message::IdleStatus(status) => {
                self.bar.set_idle_status(status);
                self.control_center.idle = status;
            }
            Message::NightLightStatus(status) => {
                self.bar.set_night_light_status(status);
                self.control_center.night_light = status;
            }
            Message::MonitorChanged { id, name } => {
                let panel = self.bar.monitor_changed(id).map(Message::Bar);
                if let Some(wallpaper) = &mut self.wallpaper {
                    let action = wallpaper.output_changed(id, name.as_deref());
                    self.resolve_theme();
                    let load = action.task.map(Message::Wallpaper);
                    if let Some((id, settings)) = action.open {
                        return Task::batch([
                            panel,
                            Task::done(Message::NewLayerShell { id, settings }),
                            load,
                        ]);
                    }
                    return Task::batch([panel, load]);
                }
                return panel;
            }
            Message::MonitorRemoved(output) => {
                let panel = self.bar.monitor_removed(output).map(Message::Bar);
                if let Some(wallpaper) = &mut self.wallpaper {
                    let task = wallpaper.output_removed(output).map(Message::Wallpaper);
                    self.resolve_theme();
                    return Task::batch([panel, task]);
                }
                return panel;
            }
            Message::Wallpaper(message) => {
                if let Some(wallpaper) = &mut self.wallpaper {
                    let task = wallpaper.update(message).map(Message::Wallpaper);
                    self.resolve_theme();
                    return task;
                }
            }
            Message::LayerOpened(id) => {
                if self.bar.panel_opened(id) {
                    return window::size(id).map(move |size| Message::Resized(id, size));
                }
                if self.tool == Some((id, Tool::Launcher)) {
                    return launcher::Launcher::focus().map(Message::Launcher);
                }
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
                {
                    return window::close(id);
                }
            }
            Message::Resized(id, size) => self.bar.resized(id, size),
            Message::OutputChanged(id, output) => {
                self.bar.output_changed(id, output);
                self.resolve_theme();
            }
            Message::WindowClosed(id) => {
                if let Some(task) = self.bar.window_closed(id) {
                    self.resolve_theme();
                    return task.map(Message::Bar);
                }
                self.osd.window_closed(id);
                if self.tool.is_some_and(|(window, _)| window == id) {
                    self.take_tool();
                }
                if self.notifications.owns(id) {
                    return notification_actions(self.notifications.window_closed(id));
                }
                if let Some(wallpaper) = &mut self.wallpaper {
                    let task = wallpaper.window_closed(id).map(Message::Wallpaper);
                    self.resolve_theme();
                    return task;
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn set_night_light(&self, automatic: bool) {
        if let Some(service) = &self.night_light {
            if automatic {
                service.automatic();
            } else {
                service.toggle();
            }
        }
    }

    fn control_action(&mut self, message: control_center::Message) -> Task<Message> {
        use control_center::Message as Control;

        match message {
            Control::Audio(action) => {
                if let Some(sequence) = self.control_center.begin_audio_change(&action) {
                    return Task::perform(action.apply(), move |result| {
                        Message::AudioChangeFinished {
                            sequence,
                            success: result.is_ok(),
                        }
                    });
                }
            }
            Control::DoNotDisturb => self.notifications.toggle_do_not_disturb(),
            Control::KeepAwake { timed } => {
                if let Some(idle) = &self.idle {
                    idle.toggle(timed);
                }
            }
            Control::NightLight { automatic } => self.set_night_light(automatic),
            Control::Settings => return self.open_tool(Tool::Settings),
            Control::Clipboard if self.clipboard.is_some() => {
                return self.open_tool(Tool::Clipboard);
            }
            Control::Clipboard => {}
            Control::Notifications => {
                let close = self.close_tool();
                let history = notification_actions(self.notifications.show_history());
                return Task::batch([close, history]);
            }
            Control::Close => return self.close_tool(),
        }
        Task::none()
    }

    fn resolve_theme(&mut self) {
        let sample = self
            .wallpaper
            .as_ref()
            .and_then(|wallpaper| wallpaper.current_accent(self.bar.output_name()));
        let theme = accent::resolve(&self.configured_theme, sample);
        if self.theme != theme {
            self.bar.set_theme(theme.clone());
            self.theme = theme;
        }
    }

    fn launcher_message(&mut self, message: launcher::Message) -> Task<Message> {
        let Some(launcher) = &mut self.launcher else {
            return Task::none();
        };
        match launcher.update(message) {
            launcher::Update::None => Task::none(),
            launcher::Update::Close => self.close_tool(),
            launcher::Update::Task(task) => task.map(Message::Launcher),
            launcher::Update::Action(action) => match action {
                launcher::Action::Settings => self.open_tool(Tool::Settings),
                launcher::Action::ControlCenter => self.open_tool(Tool::ControlCenter),
                launcher::Action::Clipboard => self.open_tool(Tool::Clipboard),
                launcher::Action::Notifications => {
                    let close = self.close_tool();
                    let history = notification_actions(self.notifications.show_history());
                    Task::batch([close, history])
                }
                launcher::Action::KeepAwake => {
                    if let Some(idle) = &self.idle {
                        idle.toggle(false);
                    }
                    self.close_tool()
                }
                launcher::Action::NightLight => {
                    self.set_night_light(false);
                    self.close_tool()
                }
            },
        }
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
            Tool::Launcher => ("cubicle-launcher", 590, 440),
            Tool::Clipboard => ("cubicle-clipboard", 610, 460),
            Tool::ControlCenter => ("cubicle-control-center", 430, 420),
        };
        let gap = 8;
        let margin = self.tool_bar.height as i32 + gap;
        let (anchor, margin) = match self.tool_bar.position {
            config::Position::Top => (
                Anchor::Top,
                Margin {
                    top: margin,
                    right: gap,
                    ..Margin::default()
                },
            ),
            config::Position::Bottom => (
                Anchor::Bottom,
                Margin {
                    bottom: margin,
                    right: gap,
                    ..Margin::default()
                },
            ),
        };
        let output = if tool == Tool::ControlCenter {
            self.bar.output()
        } else {
            self.tool_bar.output.as_deref()
        };
        let (anchor, margin) = if tool == Tool::Launcher {
            (
                Anchor::Top,
                Margin {
                    top: 64,
                    ..Margin::default()
                },
            )
        } else {
            (anchor | Anchor::Right, margin)
        };
        let settings = NewLayerShellSettings {
            size: LayerSize::px(width, height),
            layer: Layer::Overlay,
            anchor,
            exclusive_zone: Some(-1),
            margin: Some(margin),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            output_option: output.map_or(OutputOption::LastOutput, |output| {
                OutputOption::OutputName(output.to_owned())
            }),
            events_transparent: false,
            namespace: Some(namespace.into()),
            blur_option: Default::default(),
        };
        let load = if tool == Tool::Settings {
            self.settings.opened().map(Message::Settings)
        } else {
            Task::none()
        };
        if tool == Tool::Launcher
            && let Some(launcher) = &mut self.launcher
        {
            launcher.opened();
        }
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
        if tool == Tool::Launcher
            && let Some(launcher) = &mut self.launcher
        {
            launcher.closed();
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
                Tool::Settings => {
                    let draft = self.settings.draft();
                    let output = draft.bar.output.as_deref().or(self.bar.output_name());
                    let sample = self
                        .wallpaper
                        .as_ref()
                        .and_then(|wallpaper| wallpaper.accent(&draft.wallpaper, output));
                    return self
                        .settings
                        .view(&self.theme, sample)
                        .map(Message::Settings);
                }
                Tool::Launcher => {
                    if let Some(launcher) = &self.launcher {
                        return launcher.view(&self.theme).map(Message::Launcher);
                    }
                }
                Tool::Clipboard => {
                    if let Some(clipboard) = &self.clipboard {
                        return clipboard.view(&self.theme).map(Message::Clipboard);
                    }
                }
                Tool::ControlCenter => {
                    return self
                        .control_center
                        .view(&self.theme)
                        .map(Message::ControlCenter);
                }
            }
        }
        self.bar
            .view(
                id,
                &self.control_center,
                self.tool
                    .is_some_and(|(_, tool)| tool == Tool::ControlCenter),
            )
            .map(|view| view.map(Message::Bar))
            .unwrap_or_else(|| space::Space::new().into())
    }
}

fn osd_action(action: osd::Action) -> Task<Message> {
    match action {
        osd::Action::Task(task) => task.map(Message::Osd),
        osd::Action::Open {
            id,
            settings,
            timer,
        } => Task::batch([
            Task::done(Message::NewLayerShell { id, settings }),
            timer.map(Message::Osd),
        ]),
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
