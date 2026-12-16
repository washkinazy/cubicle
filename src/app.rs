pub(crate) mod wayland;

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use iced::{
    Color, Element, Size, Subscription, Task, Theme, event,
    keyboard::{self, Key, key::Named},
    mouse, touch,
    widget::space,
    window::{self, Id},
};
use iced_exwlshell::{
    ExWlSettings,
    reexport::{
        Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
        OutputOption, PixelSize,
    },
    settings::{LayerShellSettings, StartMode},
    to_exwlshell_message,
};
use iced_wayland_subscriber::shell::{self, ShellEvent, ShellReceiver, ShellType};

use crate::{
    components::{
        audio, bar, clipboard, control_center, idle, launcher, night_light, notifications, osd,
        wallpaper,
    },
    compositor::Discovery,
    config::{self, Config, Fonts},
    ui::{accent, fonts, style},
};

pub fn run(config: Config, config_path: PathBuf, wallpaper_path: PathBuf) -> config::Result<()> {
    let compositor = Discovery::from_env(config.compositor.backend);
    let built_in_locker = config.lock_screen.enabled && config.idle.logind.is_none();
    // wayland-client consumes WAYLAND_SOCKET when it adopts an inherited FD.
    // The named display in that environment may identify a different compositor.
    let inherited_socket = std::env::var_os("WAYLAND_SOCKET").is_some();
    if config.idle.enabled && built_in_locker && inherited_socket {
        eprintln!("cubicle: automatic locking needs a named Wayland socket");
    }
    let wayland = wayland::connect()?;
    let idle = config.idle.enabled.then(|| {
        idle::Service::new(
            wayland.clone(),
            config.idle.clone(),
            built_in_locker && !inherited_socket,
            compositor.clone(),
        )
    });
    let night_light = config
        .night_light
        .enabled
        .then(|| night_light::Service::new(wayland.clone(), config.night_light.clone()));
    let clipboard_connection = wayland.clone();
    let standard_font = fonts::initialize(&config.fonts);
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
                (config_path.clone(), wallpaper_path.clone()),
                clipboard_connection.clone(),
            )
        },
        "cubicle",
        App::update,
        App::view,
    )
    .wl_settings(settings)
    .default_font(standard_font)
    .default_text_size(fonts::standard_size(Fonts::BASE_SIZE))
    .style(|state, _: &Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: style::color(state.theme.foreground),
    })
    .on_new_shell(|info| match info.shell {
        ShellType::LayerShell => Some(Message::LayerOpened(info.window)),
        ShellType::PopUp => Some(Message::PopupOpened(info.window)),
        _ => None,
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
    ConfigChanged(Result<Option<config::watch::LiveConfig>, String>),
    Clipboard(clipboard::Message),
    Launcher(launcher::Message),
    LauncherKey(Id, launcher::Message),
    CloseTool(Id),
    DismissControlsFromBar(Id, Id),
    FocusControlsParent(Id, Id),
    ShowControlsPopup(Id, Id),
    IdleStatus(idle::Status),
    NightLightStatus(night_light::Status),
    Wallpaper(wallpaper::Message),
    WallpaperConfig(Result<config::wallpaper::Config, String>),
    WallpaperPicker(wallpaper::picker::Message),
    MonitorChanged { id: u32, name: Option<String> },
    MonitorRemoved(u32),
    LayerOpened(Id),
    PopupOpened(Id),
    Resized(Id, Size),
    WindowClosed(Id),
    OutputChanged(Id, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Launcher,
    Clipboard,
    ControlCenter,
    Wallpaper,
}

#[derive(PartialEq, Eq)]
enum ControlCenterPopup {
    Closed,
    WaitingForFocus,
    Requested,
}

struct App {
    bar: bar::Bar,
    osd: osd::Osd,
    audio: Option<audio::Service>,
    control_center: control_center::ControlCenter,
    notifications: notifications::Notifications,
    idle: Option<idle::Service>,
    night_light: Option<night_light::Service>,
    wallpaper: wallpaper::Wallpaper,
    wallpaper_path: PathBuf,
    wallpaper_picker: wallpaper::picker::Picker,
    monitors: BTreeMap<u32, Option<String>>,
    configured_theme: config::Theme,
    theme: config::Theme,
    shell_events: ShellReceiver,
    tool: Option<(Id, Tool)>,
    control_center_popup: ControlCenterPopup,
    closing_popup: Option<Id>,
    tool_bar: config::Bar,
    config_path: PathBuf,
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
        (config_path, wallpaper_path): (PathBuf, PathBuf),
        clipboard_connection: wayland_client::Connection,
    ) -> (Self, Task<Message>) {
        let theme = config.theme.clone();
        let audio = audio::Service::new(audio::Sources {
            output: config.bar.modules.control_center || (config.osd.enabled && config.osd.volume),
            microphone: config.bar.modules.control_center
                || (config.osd.enabled && config.osd.microphone),
        });
        let control_center = control_center::ControlCenter::new(&config);
        let osd = osd::Osd::new(config.osd);
        let notifications = notifications::Notifications::new(config.notifications, &config.bar);
        let wallpaper =
            wallpaper::Wallpaper::new(config::wallpaper::Config::default(), &wallpaper_path);
        let wallpaper_picker = wallpaper::picker::Picker::new(wallpaper_path.clone());
        let tool_bar = config.bar.clone();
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
            wallpaper_path,
            wallpaper_picker,
            monitors: BTreeMap::new(),
            configured_theme: theme.clone(),
            theme,
            shell_events,
            tool: None,
            control_center_popup: ControlCenterPopup::Closed,
            closing_popup: None,
            tool_bar,
            config_path,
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
            Subscription::run_with(self.config_path.clone(), |path| config::watch::stream(path))
                .map(Message::ConfigChanged),
            Subscription::run_with(self.wallpaper_path.clone(), |path| {
                config::wallpaper::stream(path)
            })
            .map(Message::WallpaperConfig),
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
            if let Some((popup, Tool::ControlCenter)) = self.tool {
                let dismiss = event::listen_with(|event, status, id| match (event, status) {
                    (
                        iced::Event::Mouse(mouse::Event::ButtonPressed(_))
                        | iced::Event::Touch(touch::Event::FingerPressed { .. }),
                        event::Status::Ignored,
                    )
                    | (
                        iced::Event::Keyboard(keyboard::Event::KeyPressed {
                            key: Key::Named(Named::Escape),
                            ..
                        }),
                        _,
                    ) => Some(id),
                    _ => None,
                })
                .with(popup)
                .map(|(popup, bar)| Message::DismissControlsFromBar(popup, bar));
                let focused = event::listen_with(|event, _, id| {
                    matches!(event, iced::Event::Window(window::Event::Focused)).then_some(id)
                })
                .with(popup)
                .map(|(popup, bar)| Message::ShowControlsPopup(popup, bar));
                Subscription::batch([dismiss, focused])
            } else {
                Subscription::none()
            },
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Bar(message @ (bar::Message::Switch(_) | bar::Message::TrayAction(_, _)))
                if self
                    .tool
                    .is_some_and(|(_, tool)| tool == Tool::ControlCenter) =>
            {
                return self.close_tool().chain(Task::done(Message::Bar(message)));
            }
            Message::Bar(message) => match self.bar.update(message) {
                bar::Action::None => {}
                bar::Action::Task(task) => return task.map(Message::Bar),
                bar::Action::OpenPanel { id, settings } => {
                    return Task::done(Message::NewLayerShell { id, settings });
                }
                bar::Action::OpenPopup { id, settings } => {
                    if self.closing_popup.is_some()
                        || self
                            .tool
                            .is_some_and(|(_, tool)| tool == Tool::ControlCenter)
                    {
                        // The dismissal click can reach the bar. Do not open a sibling
                        // popup while the compositor still holds the previous grab.
                        let _ = self.bar.window_closed(id);
                        if self
                            .tool
                            .is_some_and(|(_, tool)| tool == Tool::ControlCenter)
                        {
                            return self.close_tool();
                        }
                        return Task::none();
                    }
                    return Task::done(Message::NewPopUp { id, settings });
                }
                bar::Action::NightLight { reset } => self.set_night_light(reset),
                bar::Action::ResumeNightLight => {
                    if let Some(service) = &self.night_light {
                        service.resume_shortcut();
                    }
                }
                bar::Action::OpenLauncher if self.launcher.is_some() => {
                    return self.open_tool(Tool::Launcher);
                }
                bar::Action::OpenLauncher => {}
                bar::Action::OpenClipboard if self.clipboard.is_some() => {
                    return self.open_tool(Tool::Clipboard);
                }
                bar::Action::OpenClipboard => {}
                bar::Action::OpenControlCenter => return self.open_tool(Tool::ControlCenter),
                bar::Action::OpenWallpaper => return self.open_tool(Tool::Wallpaper),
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
            Message::Clipboard(clipboard::Message::Close)
                if self.tool.is_some_and(|(_, tool)| tool == Tool::Clipboard) =>
            {
                return self.close_tool();
            }
            Message::WallpaperPicker(wallpaper::picker::Message::Close)
                if self.tool.is_some_and(|(_, tool)| tool == Tool::Wallpaper) =>
            {
                return self.close_tool();
            }
            Message::WallpaperPicker(message) => {
                return self
                    .wallpaper_picker
                    .update(message)
                    .map(Message::WallpaperPicker);
            }
            Message::ConfigChanged(Ok(Some(config))) => {
                self.bar.apply_config(&config);
                self.configured_theme = config.theme;
                self.resolve_theme();
            }
            Message::ConfigChanged(Err(error)) => {
                eprintln!("cubicle: keeping the last valid configuration ({error})");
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
            Message::DismissControlsFromBar(popup, bar)
                if self.tool == Some((popup, Tool::ControlCenter))
                    && self.bar.panel_id() == Some(bar) =>
            {
                return self.close_tool();
            }
            Message::FocusControlsParent(popup, bar)
                if self.control_center_popup == ControlCenterPopup::Closed
                    && self.tool == Some((popup, Tool::ControlCenter))
                    && self.bar.panel_id() == Some(bar) =>
            {
                self.control_center_popup = ControlCenterPopup::WaitingForFocus;
                // Acquire keyboard focus before the popup takes the grab. The deadline
                // still opens the popup if the compositor keeps keyboard focus elsewhere.
                return self
                    .control_center_keyboard(KeyboardInteractivity::Exclusive)
                    .chain(Task::perform(
                        tokio::time::sleep(Duration::from_millis(150)),
                        move |()| Message::ShowControlsPopup(popup, bar),
                    ));
            }
            Message::ShowControlsPopup(popup, bar)
                if self.control_center_popup == ControlCenterPopup::WaitingForFocus
                    && self.tool == Some((popup, Tool::ControlCenter))
                    && self.bar.panel_id() == Some(bar) =>
            {
                self.control_center_popup = ControlCenterPopup::Requested;
                if let Some(settings) = self.bar.right_popup(PixelSize::px(430, 420)) {
                    return Task::done(Message::NewPopUp {
                        id: popup,
                        settings,
                    });
                }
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
                let action = self.wallpaper.output_changed(id, name.as_deref());
                self.monitors.insert(id, name);
                self.resolve_theme();
                return Task::batch([panel, wallpaper_layers(action.open, action.task)]);
            }
            Message::MonitorRemoved(output) => {
                let panel = self.bar.monitor_removed(output).map(Message::Bar);
                self.monitors.remove(&output);
                let task = self
                    .wallpaper
                    .output_removed(output)
                    .map(Message::Wallpaper);
                self.resolve_theme();
                return Task::batch([panel, task]);
            }
            Message::Wallpaper(message) => {
                let task = self.wallpaper.update(message).map(Message::Wallpaper);
                self.resolve_theme();
                return task;
            }
            Message::WallpaperConfig(Ok(config)) => {
                let (layers, task) = self.wallpaper.configure(config, &self.monitors);
                self.resolve_theme();
                return wallpaper_layers(layers, task);
            }
            Message::WallpaperConfig(Err(error)) => {
                eprintln!("cubicle: keeping the last valid wallpaper settings ({error})");
            }
            Message::LayerOpened(id) => {
                if self.bar.panel_opened(id) {
                    return window::size(id).map(move |size| Message::Resized(id, size));
                }
                if self.tool == Some((id, Tool::Launcher)) {
                    return launcher::Launcher::focus().map(Message::Launcher);
                }
                match self.wallpaper.layer_opened(id) {
                    wallpaper::LayerOpened::Other => {}
                    wallpaper::LayerOpened::Active => return Task::none(),
                    wallpaper::LayerOpened::Retired => return window::close(id),
                }
                if !self.osd.owns(id)
                    && !self.notifications.owns(id)
                    && self.tool.is_none_or(|(window, _)| window != id)
                {
                    return window::close(id);
                }
            }
            Message::PopupOpened(id) if self.closing_popup == Some(id) => {
                // A close can reach the backend before the pending popup does.
                // Retry once the native window is available and wait for WindowClosed.
                return window::close(id);
            }
            Message::Resized(id, size) => self.bar.resized(id, size),
            Message::OutputChanged(id, output) => {
                self.bar.output_changed(id, output);
                self.resolve_theme();
            }
            Message::WindowClosed(id) => {
                if self.closing_popup == Some(id) {
                    self.closing_popup = None;
                }
                if let Some(task) = self.bar.window_closed(id) {
                    self.resolve_theme();
                    let close = if self
                        .tool
                        .is_some_and(|(_, tool)| tool == Tool::ControlCenter)
                    {
                        self.close_tool()
                    } else {
                        Task::none()
                    };
                    self.closing_popup = None;
                    return Task::batch([task.map(Message::Bar), close]);
                }
                self.osd.window_closed(id);
                if self.tool.is_some_and(|(window, _)| window == id) {
                    return self
                        .take_tool()
                        .map_or_else(Task::none, |(_, cleanup)| cleanup);
                }
                if self.notifications.owns(id) {
                    return notification_actions(self.notifications.window_closed(id));
                }
                let task = self.wallpaper.window_closed(id).map(Message::Wallpaper);
                self.resolve_theme();
                return task;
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
            Control::Clipboard if self.clipboard.is_some() => {
                return self.open_tool(Tool::Clipboard);
            }
            Control::Clipboard => {}
            Control::Wallpaper => return self.open_tool(Tool::Wallpaper),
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
        let sample = self.wallpaper.current_accent(self.bar.output_name());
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
                launcher::Action::ControlCenter => self.open_tool(Tool::ControlCenter),
                launcher::Action::Wallpaper => self.open_tool(Tool::Wallpaper),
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
        if tool == Tool::ControlCenter {
            if self.closing_popup.is_some() {
                return Task::none();
            }
            if let Some(id) = self.bar.take_popup() {
                self.closing_popup = Some(id);
                return window::close(id);
            }
        }
        let close = self.close_tool();
        let id = Id::unique();
        let (namespace, width, height) = match tool {
            Tool::Launcher => ("cubicle-launcher", 590, 440),
            Tool::Clipboard => ("cubicle-clipboard", 610, 460),
            Tool::ControlCenter => {
                let Some(bar) = self.bar.panel_id() else {
                    return close;
                };
                self.tool = Some((id, tool));
                return close.chain(Task::done(Message::FocusControlsParent(id, bar)));
            }
            Tool::Wallpaper => ("cubicle-wallpaper-picker", 700, 510),
        };
        self.tool = Some((id, tool));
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
        let output = if tool == Tool::Wallpaper {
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
        if tool == Tool::Launcher
            && let Some(launcher) = &mut self.launcher
        {
            launcher.opened();
        }
        let open = Task::done(Message::NewLayerShell { id, settings });
        if tool == Tool::Wallpaper {
            let load = self
                .wallpaper_picker
                .opened(self.wallpaper.default_image())
                .map(Message::WallpaperPicker);
            return close.chain(Task::batch([open, load]));
        }
        close.chain(open)
    }

    fn take_tool(&mut self) -> Option<(Id, Task<Message>)> {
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
        let cleanup = if tool == Tool::ControlCenter {
            self.control_center_popup = ControlCenterPopup::Closed;
            self.control_center_keyboard(KeyboardInteractivity::None)
        } else {
            Task::none()
        };
        Some((id, cleanup))
    }

    fn close_tool(&mut self) -> Task<Message> {
        if let Some((id, Tool::ControlCenter)) = self.tool
            && self.control_center_popup == ControlCenterPopup::Requested
        {
            self.closing_popup = Some(id);
        }
        self.take_tool()
            .map_or_else(Task::none, |(id, cleanup)| window::close(id).chain(cleanup))
    }

    fn control_center_keyboard(
        &self,
        keyboard_interactivity: KeyboardInteractivity,
    ) -> Task<Message> {
        self.bar.panel_id().map_or_else(Task::none, |id| {
            Task::done(Message::KeyboardInteractivityChange {
                id,
                keyboard_interactivity,
            })
        })
    }

    fn view(&self, id: Id) -> Element<'_, Message> {
        if let Some(view) = self.osd.view(id, &self.theme) {
            return view.map(Message::Osd);
        }
        if let Some(view) = self.notifications.view(id, &self.theme) {
            return view.map(Message::Notifications);
        }
        if let Some(view) = self.wallpaper.view(id, &self.theme) {
            return view.map(Message::Wallpaper);
        }
        if let Some((window, tool)) = self.tool
            && window == id
        {
            match tool {
                Tool::Wallpaper => {
                    return self
                        .wallpaper_picker
                        .view(&self.theme)
                        .map(Message::WallpaperPicker);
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

fn wallpaper_layers(
    layers: impl IntoIterator<Item = (Id, NewLayerShellSettings)>,
    load: Task<wallpaper::Message>,
) -> Task<Message> {
    let open = layers
        .into_iter()
        .map(|(id, settings)| Task::done(Message::NewLayerShell { id, settings }));
    Task::batch(open.chain([load.map(Message::Wallpaper)]))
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
