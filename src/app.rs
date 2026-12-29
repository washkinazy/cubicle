mod panel_backdrop;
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
        audio, bar, bluetooth, clipboard, control_center, idle, launcher, media, network,
        night_light, notifications, osd, session, toplevel, wallpaper,
    },
    compositor::Discovery,
    config::{self, BarItem, Config, Fonts},
    service::{
        ipc::{self, Endpoint, Role, Update},
        policy::{Client, DisplayCommand, SessionCommand},
        shortcuts::{self, UiServer},
    },
    ui::{accent, fonts, style},
};

#[derive(Clone)]
struct ManagedEndpoints {
    session: Endpoint,
    scoped_app_launches: bool,
    display: Option<Endpoint>,
    notifications: Option<Endpoint>,
    clipboard: Option<Endpoint>,
}

impl ManagedEndpoints {
    fn new(config: &Config) -> config::Result<Self> {
        Ok(Self {
            session: Endpoint::for_session(Role::Session)?,
            scoped_app_launches: std::env::var_os("CUBICLE_SYSTEMD_APP_SCOPES")
                .is_some_and(|value| value == "1"),
            display: config
                .night_light
                .enabled
                .then(|| Endpoint::for_session(Role::Display))
                .transpose()?,
            notifications: config
                .notifications
                .enabled
                .then(|| Endpoint::for_session(Role::Notifications))
                .transpose()?,
            clipboard: config
                .clipboard
                .enabled
                .then(|| Endpoint::for_session(Role::Clipboard))
                .transpose()?,
        })
    }
}

pub fn run(
    config: Config,
    config_path: PathBuf,
    wallpaper_path: PathBuf,
    managed: bool,
) -> config::Result<()> {
    let endpoints = managed
        .then(|| ManagedEndpoints::new(&config))
        .transpose()?;
    let compositor = Discovery::from_env(config.compositor.backend);
    let built_in_locker = config.lock_screen.enabled && config.idle.logind.is_none();
    // wayland-client consumes WAYLAND_SOCKET when it adopts an inherited FD.
    // The named display in that environment may identify a different compositor.
    let inherited_socket = std::env::var_os("WAYLAND_SOCKET").is_some();
    if !managed && config.idle.enabled && built_in_locker && inherited_socket {
        eprintln!("cubicle: automatic locking needs a named Wayland socket");
    }
    let wayland = wayland::connect()?;
    let scheduled_night_light = config.night_light.has_active_schedule();
    let classify_media = scheduled_night_light && config.night_light.pause_on_media;
    let observe_media = classify_media
        || (config.idle.enabled
            && config
                .idle
                .inhibitors()
                .any(|source| source == config::IdleInhibitor::Media));
    let observe_toplevel = (scheduled_night_light
        && config.night_light.pause_for_fullscreen_and_games)
        || (config.idle.enabled
            && config.idle.inhibitors().any(|source| {
                matches!(
                    source,
                    config::IdleInhibitor::Fullscreen | config::IdleInhibitor::Game
                )
            }));
    let media = media::Service::new(classify_media);
    let toplevel =
        toplevel::Service::new(wayland.clone(), config.idle.activity.game_app_ids.clone());
    let idle = (!managed && config.idle.enabled).then(|| {
        idle::Service::new(
            wayland.clone(),
            config.idle.clone(),
            built_in_locker && !inherited_socket,
            compositor.clone(),
            media.subscribe(),
            toplevel.subscribe(),
        )
    });
    let night_light = (!managed && config.night_light.enabled).then(|| {
        night_light::Service::new(
            wayland.clone(),
            config.night_light.clone(),
            media.subscribe(),
            toplevel.subscribe(),
        )
    });
    let shortcut_endpoint = (!inherited_socket)
        .then(|| Endpoint::for_session(Role::Ui))
        .transpose();
    let shortcut_endpoint = if managed {
        shortcut_endpoint?
    } else {
        shortcut_endpoint.ok().flatten()
    };
    let shortcuts = shortcut_endpoint.map(|endpoint| UiServer {
        endpoint,
        launcher: config.launcher.enabled,
        notifications: config.notifications.enabled,
        local_idle: idle.is_some(),
    });
    let session = session::Service::new(&config, compositor.clone(), !inherited_socket);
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
                (idle.clone(), night_light.clone(), session.clone()),
                (
                    (!managed && observe_media).then(|| media.clone()),
                    (!managed && observe_toplevel).then(|| toplevel.clone()),
                ),
                (config_path.clone(), wallpaper_path.clone()),
                (
                    clipboard_connection.clone(),
                    endpoints.clone(),
                    shortcuts.clone(),
                ),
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
    AudioPanel(Id, audio::Action),
    AudioChangeFinished { sequence: u64, success: bool },
    ControlCenter(Id, control_center::Message),
    Notifications(notifications::Message),
    ConfigChanged(Result<Option<config::watch::LiveConfig>, String>),
    Clipboard(clipboard::Message),
    Launcher(launcher::Message),
    LauncherKey(Id, launcher::Message),
    OpenSession,
    Shortcut(shortcuts::Command),
    SessionMenu(Id, session::view::Message),
    SessionFinished(Tool, session::Action, Result<(), String>),
    CloseTool(Id),
    DismissBarPopup(Id, Id),
    FocusBarPopupParent(Id, Id),
    ShowBarPopup(Id, Id),
    ActivityObserverStopped,
    IdleStatus(idle::Status),
    SessionUpdate(Update<idle::Status>),
    DisplayUpdate(Update<night_light::Status>),
    PolicyFinished(Result<(), String>),
    NightLightStatus(night_light::Status),
    BluetoothSnapshot(bluetooth::Snapshot),
    BluetoothEvent(bluetooth::Message),
    BluetoothPanel(Id, bluetooth::Message),
    NetworkStatus(network::Snapshot),
    Network(Id, network::Message),
    Wallpaper(wallpaper::Message),
    WallpaperConfig(Result<config::wallpaper::Config, String>),
    WallpaperPicker(wallpaper::picker::Message),
    MonitorChanged { id: u32, name: Option<String> },
    MonitorRemoved(u32),
    LayerOpened(Id),
    PopupOpened(Id),
    Resized(Id, Size),
    WindowClosed(Id),
    OutputChanged(Id, Option<(u32, Option<String>)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Launcher,
    Clipboard,
    ControlCenter,
    Audio,
    Bluetooth,
    Network,
    SessionBar,
    SessionCentered,
    Wallpaper,
}

impl Tool {
    fn popup_size(self) -> Option<PixelSize> {
        match self {
            Self::ControlCenter => {
                Some(PixelSize::px(control_center::WIDTH, control_center::HEIGHT))
            }
            Self::Audio => Some(PixelSize::px(audio::view::WIDTH, audio::view::HEIGHT)),
            Self::SessionBar => Some(PixelSize::px(session::view::WIDTH, session::view::HEIGHT)),
            _ => None,
        }
    }

    fn is_bar_popup(self) -> bool {
        self.popup_size().is_some()
    }

    fn management_size(self) -> Option<(&'static str, u32, u32)> {
        match self {
            Self::Bluetooth => Some(("cubicle-bluetooth", bluetooth::WIDTH, bluetooth::HEIGHT)),
            Self::Network => Some(("cubicle-network", network::WIDTH, network::HEIGHT)),
            _ => None,
        }
    }

    fn is_bar_tool(self) -> bool {
        self.is_bar_popup() || self.management_size().is_some()
    }

    fn is_session(self) -> bool {
        matches!(self, Self::SessionBar | Self::SessionCentered)
    }

    fn bar_item(self) -> BarItem {
        match self {
            Self::Launcher => BarItem::Launcher,
            Self::Clipboard => BarItem::Clipboard,
            Self::ControlCenter => BarItem::ControlCenter,
            Self::Audio => BarItem::Audio,
            Self::Bluetooth => BarItem::Bluetooth,
            Self::Network => BarItem::Network,
            Self::SessionBar | Self::SessionCentered => BarItem::SessionMenu,
            Self::Wallpaper => BarItem::Wallpaper,
        }
    }
}

enum SessionAction {
    Closing {
        window: Id,
        tool: Tool,
        action: session::Action,
        client: Option<Client>,
    },
    Running,
}

#[derive(PartialEq, Eq)]
enum BarPopup {
    Closed,
    WaitingForFocus,
    Requested,
}

struct App {
    bar: bar::Bar,
    bar_output: Option<u32>,
    panel_backdrop: panel_backdrop::Backdrop,
    bluetooth: Option<bluetooth::Panel>,
    osd: osd::Osd,
    audio: Option<audio::Service>,
    control_center: control_center::ControlCenter,
    network: Option<network::Panel>,
    session: session::Service,
    session_action: Option<SessionAction>,
    session_error: Option<session::Action>,
    session_confirm_logout: bool,
    notifications: notifications::Notifications,
    idle: Option<idle::Service>,
    night_light: Option<night_light::Service>,
    shortcuts: Option<UiServer>,
    session_client: Option<Client>,
    display_client: Option<Client>,
    media: Option<media::Service>,
    toplevel: Option<toplevel::Service>,
    wallpaper: wallpaper::Wallpaper,
    wallpaper_path: PathBuf,
    wallpaper_picker: wallpaper::picker::Picker,
    monitors: BTreeMap<u32, Option<String>>,
    configured_theme: config::Theme,
    theme: config::Theme,
    shell_events: ShellReceiver,
    tool: Option<(Id, Tool)>,
    bar_popup: BarPopup,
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
        (idle, night_light, session): (
            Option<idle::Service>,
            Option<night_light::Service>,
            session::Service,
        ),
        (media, toplevel): (Option<media::Service>, Option<toplevel::Service>),
        (config_path, wallpaper_path): (PathBuf, PathBuf),
        (clipboard_connection, endpoints, shortcuts): (
            wayland_client::Connection,
            Option<ManagedEndpoints>,
            Option<UiServer>,
        ),
    ) -> (Self, Task<Message>) {
        let theme = config.surface_theme();
        let audio = audio::Service::new(audio::Sources {
            output: config.bar.layout.contains(config::BarItem::Audio)
                || config.bar.layout.contains(config::BarItem::ControlCenter)
                || (config.osd.enabled && config.osd.volume),
            microphone: config.bar.layout.contains(config::BarItem::Audio)
                || config.bar.layout.contains(config::BarItem::ControlCenter)
                || (config.osd.enabled && config.osd.microphone),
        });
        let control_center = control_center::ControlCenter::new(&config);
        let has_controls = config.bar.layout.contains(config::BarItem::ControlCenter);
        let network = (has_controls || config.bar.layout.contains(config::BarItem::Network))
            .then(network::Panel::new);
        let osd = osd::Osd::new(config.osd);
        let notifications =
            if let Some(endpoint) = endpoints.as_ref().and_then(|set| set.notifications.clone()) {
                notifications::Notifications::managed(config.notifications, &config.bar, endpoint)
            } else {
                notifications::Notifications::new(config.notifications, &config.bar)
            };
        let wallpaper =
            wallpaper::Wallpaper::new(config::wallpaper::Config::default(), &wallpaper_path);
        let wallpaper_picker = wallpaper::picker::Picker::new(wallpaper_path.clone());
        let tool_bar = config.bar.clone();
        let panel_backdrop = panel_backdrop::Backdrop::new(clipboard_connection.clone());
        let clipboard = config.clipboard.enabled.then(|| {
            if let Some(endpoint) = endpoints.as_ref().and_then(|set| set.clipboard.clone()) {
                clipboard::Clipboard::managed(config.clipboard, endpoint)
            } else {
                clipboard::Clipboard::new(clipboard_connection, config.clipboard)
            }
        });
        let launcher = config.launcher.enabled.then(|| {
            let scoped = endpoints
                .as_ref()
                .is_some_and(|endpoints| endpoints.scoped_app_launches);
            launcher::Launcher::new(&config, scoped)
        });
        let bluetooth = (has_controls || config.bar.layout.contains(config::BarItem::Bluetooth))
            .then(bluetooth::Panel::default);
        let (bar, task) = bar::Bar::new(config, compositor);
        let app = Self {
            bar,
            bar_output: None,
            panel_backdrop,
            bluetooth,
            osd,
            audio,
            control_center,
            network,
            session,
            session_action: None,
            session_error: None,
            session_confirm_logout: false,
            notifications,
            idle,
            night_light,
            shortcuts,
            session_client: endpoints
                .as_ref()
                .map(|set| Client::new(set.session.clone())),
            display_client: endpoints.and_then(|set| set.display.map(Client::new)),
            media,
            toplevel,
            wallpaper,
            wallpaper_path,
            wallpaper_picker,
            monitors: BTreeMap::new(),
            configured_theme: theme.clone(),
            theme,
            shell_events,
            tool: None,
            bar_popup: BarPopup::Closed,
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
                    output.map(|output| (output.id, output.name.clone())),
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
            self.session_client
                .as_ref()
                .map_or_else(Subscription::none, |client| {
                    Subscription::run_with(client.endpoint.clone(), |endpoint| {
                        ipc::watch(endpoint.clone())
                    })
                    .map(Message::SessionUpdate)
                }),
            self.display_client
                .as_ref()
                .map_or_else(Subscription::none, |client| {
                    Subscription::run_with(client.endpoint.clone(), |endpoint| {
                        ipc::watch(endpoint.clone())
                    })
                    .map(Message::DisplayUpdate)
                }),
            self.media
                .as_ref()
                .map_or_else(Subscription::none, |service| {
                    Subscription::run_with(service.clone(), media::Service::stream)
                        .map(|()| Message::ActivityObserverStopped)
                }),
            self.toplevel
                .as_ref()
                .map_or_else(Subscription::none, |service| {
                    Subscription::run_with(service.clone(), toplevel::Service::stream)
                        .map(|()| Message::ActivityObserverStopped)
                }),
            self.bar.subscription().map(Message::Bar),
            if self.bluetooth.is_some() || self.network.is_some() {
                Subscription::run_with(
                    self.panel_backdrop.clone(),
                    panel_backdrop::Backdrop::stream,
                )
                .map(Message::CloseTool)
            } else {
                Subscription::none()
            },
            if self.bluetooth.is_some() {
                Subscription::run(bluetooth::watch).map(Message::BluetoothSnapshot)
            } else {
                Subscription::none()
            },
            self.network
                .as_ref()
                .map_or_else(Subscription::none, |network| {
                    Subscription::run_with(network.service.clone(), network::Service::stream)
                        .map(Message::NetworkStatus)
                }),
            Subscription::run(session::watch).map(|()| Message::OpenSession),
            self.shortcuts
                .as_ref()
                .map_or_else(Subscription::none, |server| {
                    Subscription::run_with(server.clone(), UiServer::stream).map(Message::Shortcut)
                }),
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
                    let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event
                    else {
                        return None;
                    };
                    let message = match key {
                        Key::Named(Named::ArrowUp) => launcher::Message::Move(-1),
                        Key::Named(Named::ArrowDown) => launcher::Message::Move(1),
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
            if let Some((popup, tool)) = self.tool
                && tool.is_bar_popup()
            {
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
                .map(|(popup, bar)| Message::DismissBarPopup(popup, bar));
                let focused = event::listen_with(|event, _, id| {
                    matches!(event, iced::Event::Window(window::Event::Focused)).then_some(id)
                })
                .with(popup)
                .map(|(popup, bar)| Message::ShowBarPopup(popup, bar));
                Subscription::batch([dismiss, focused])
            } else {
                Subscription::none()
            },
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Bar(message @ (bar::Message::Switch(_) | bar::Message::TrayAction(_, _)))
                if self.tool.is_some_and(|(_, tool)| tool.is_bar_tool()) =>
            {
                return self.close_tool().chain(Task::done(Message::Bar(message)));
            }
            Message::Bar(bar::Message::HoverEnter(_) | bar::Message::HoverReady(_))
                if self.tool.is_some() || self.closing_popup.is_some() =>
            {
                return self.bar.dismiss_hover().map(Message::Bar);
            }
            Message::BluetoothSnapshot(snapshot) => {
                let status = snapshot.status();
                if let Some(bluetooth) = &mut self.bluetooth {
                    bluetooth.set_snapshot(snapshot);
                }
                return self.bar.set_bluetooth_status(status).map(Message::Bar);
            }
            Message::BluetoothPanel(id, message) if self.tool == Some((id, Tool::Bluetooth)) => {
                if let Some(bluetooth) = &mut self.bluetooth {
                    return bluetooth.update(message).map(Message::BluetoothEvent);
                }
            }
            Message::BluetoothEvent(message) => {
                if let Some(bluetooth) = &mut self.bluetooth {
                    return bluetooth.update(message).map(Message::BluetoothEvent);
                }
            }
            Message::Bar(message) => match self.bar.update(message) {
                bar::Action::None => {}
                bar::Action::Task(task) => return task.map(Message::Bar),
                bar::Action::OpenPanel { id, settings }
                | bar::Action::OpenHover { id, settings } => {
                    return Task::done(Message::NewLayerShell { id, settings });
                }
                bar::Action::OpenPopup { id, settings } => {
                    if self.closing_popup.is_some()
                        || self.tool.is_some_and(|(_, tool)| tool.is_bar_tool())
                    {
                        // The dismissal click can reach the bar. Do not open a sibling
                        // popup while the compositor still holds the previous grab.
                        let _ = self.bar.window_closed(id);
                        if self.tool.is_some_and(|(_, tool)| tool.is_bar_tool()) {
                            return self.close_tool();
                        }
                        return Task::none();
                    }
                    return Task::done(Message::NewPopUp { id, settings });
                }
                bar::Action::NightLight { reset } => return self.set_night_light(reset),
                bar::Action::ResumeNightLight => {
                    return self.display_command(DisplayCommand::Resume);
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
                bar::Action::OpenAudio => return self.open_tool(Tool::Audio),
                bar::Action::OpenBluetooth => return self.open_tool(Tool::Bluetooth),
                bar::Action::OpenNetwork
                    if self
                        .network
                        .as_ref()
                        .is_some_and(|panel| panel.status().available) =>
                {
                    return self.open_tool(Tool::Network);
                }
                bar::Action::OpenNetwork => {}
                bar::Action::OpenSession => return self.open_tool(Tool::SessionBar),
                bar::Action::OpenWallpaper => return self.open_tool(Tool::Wallpaper),
                bar::Action::ToggleAwake(timed) => return self.toggle_awake(timed),
                bar::Action::ToggleNotifications => {
                    return notification_actions(self.notifications.toggle_history());
                }
            },
            Message::Notifications(message) => {
                let actions = self.notifications.update(message);
                self.control_center.do_not_disturb = self.notifications.do_not_disturb();
                let indicator = self
                    .bar
                    .set_notification_indicator(self.notifications.indicator());
                return Task::batch([notification_actions(actions), indicator.map(Message::Bar)]);
            }
            Message::Osd(message) => return osd_action(self.osd.update(message)),
            Message::Audio(update) => {
                let previous = self.control_center.observe_audio(update);
                let osd = osd_action(self.osd.audio_update(&previous, &self.control_center.audio));
                let hover = if self.control_center.separate_audio_visible() {
                    Task::none()
                } else {
                    self.bar.dismiss_audio_hover().map(Message::Bar)
                };
                let gain = match self.tool {
                    Some((id, Tool::ControlCenter)) => self.advance_quick_gain(id),
                    _ => Task::none(),
                };
                return Task::batch([osd, hover, gain]);
            }
            Message::AudioPanel(id, action) if self.tool == Some((id, Tool::Audio)) => {
                return self.audio_action(action);
            }
            Message::AudioChangeFinished { sequence, success } => {
                self.control_center.finish_audio_command(sequence, success);
                if let Some(audio) = &self.audio {
                    audio.confirm(sequence);
                }
            }
            Message::ControlCenter(id, message) if self.tool == Some((id, Tool::ControlCenter)) => {
                return self.control_action(id, message);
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
                self.tool_bar.padding = config.bar_padding;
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
            Message::Launcher(launcher::Message::Open(mode))
            | Message::Shortcut(shortcuts::Command::Launcher(mode)) => {
                if let Some(launcher) = &mut self.launcher {
                    if self.tool.is_some_and(|(_, tool)| tool == Tool::Launcher) {
                        return launcher.opened(mode).map(Message::Launcher);
                    }
                    return self.open_tool_in_mode(Tool::Launcher, mode);
                }
            }
            Message::Launcher(message) => return self.launcher_message(message),
            Message::LauncherKey(id, message) if self.tool == Some((id, Tool::Launcher)) => {
                return self.launcher_message(message);
            }
            Message::Shortcut(shortcuts::Command::NotificationHistory) => {
                return notification_actions(self.notifications.show_history());
            }
            Message::Shortcut(shortcuts::Command::WallpaperPicker) => {
                if !self.tool.is_some_and(|(_, tool)| tool == Tool::Wallpaper) {
                    return self.open_tool(Tool::Wallpaper);
                }
            }
            Message::Shortcut(shortcuts::Command::ToggleIdles) => {
                return self.toggle_awake(false);
            }
            Message::OpenSession | Message::Shortcut(shortcuts::Command::SessionMenu) => {
                if !self
                    .tool
                    .is_some_and(|(_, tool)| tool == Tool::SessionCentered)
                {
                    return self.open_tool(Tool::SessionCentered);
                }
            }
            Message::SessionMenu(id, message)
                if let Some((window, tool)) = self.tool
                    && window == id
                    && tool.is_session() =>
            {
                match message {
                    session::view::Message::Close => return self.close_tool(),
                    session::view::Message::CancelLogout => self.session_confirm_logout = false,
                    session::view::Message::Run(session::Action::Logout)
                        if self.session_action.is_none()
                            && self.session.needs_logout_confirmation() =>
                    {
                        self.session_error = None;
                        self.session_confirm_logout = true;
                    }
                    session::view::Message::Run(action)
                        if self.session_action.is_none()
                            && (action == session::Action::LogoutConfirmed)
                                == self.session_confirm_logout =>
                    {
                        self.session_error = None;
                        self.session_action = Some(SessionAction::Closing {
                            window,
                            tool,
                            action,
                            client: self.session_client.clone(),
                        });
                        return self.close_tool();
                    }
                    session::view::Message::Run(_) => {}
                }
            }
            Message::SessionFinished(tool, action, result) => {
                self.session_action = None;
                if let Err(error) = result {
                    eprintln!("cubicle: {error}");
                    self.session_error = Some(action);
                    if self.tool.is_none() {
                        return self.open_tool(tool);
                    }
                }
            }
            Message::CloseTool(id) if self.tool.is_some_and(|(window, _)| window == id) => {
                return self.close_tool();
            }
            Message::DismissBarPopup(popup, bar)
                if self.is_bar_popup(popup) && self.bar.panel_id() == Some(bar) =>
            {
                return self.close_tool();
            }
            Message::FocusBarPopupParent(popup, bar)
                if self.bar_popup == BarPopup::Closed
                    && self.is_bar_popup(popup)
                    && self.bar.panel_id() == Some(bar) =>
            {
                self.bar_popup = BarPopup::WaitingForFocus;
                // Acquire keyboard focus before the popup takes the grab. The deadline
                // still opens the popup if the compositor keeps keyboard focus elsewhere.
                return self
                    .bar_popup_keyboard(KeyboardInteractivity::Exclusive)
                    .chain(Task::perform(
                        tokio::time::sleep(Duration::from_millis(150)),
                        move |()| Message::ShowBarPopup(popup, bar),
                    ));
            }
            Message::ShowBarPopup(popup, bar)
                if self.bar_popup == BarPopup::WaitingForFocus
                    && self.bar.panel_id() == Some(bar)
                    && let Some((id, tool)) = self.tool
                    && id == popup
                    && let Some(size) = tool.popup_size() =>
            {
                self.bar_popup = BarPopup::Requested;
                if let Some(settings) = self.bar.right_popup(size) {
                    return Task::done(Message::NewPopUp {
                        id: popup,
                        settings,
                    });
                }
            }
            Message::SessionUpdate(update) => {
                if let Some(client) = &mut self.session_client {
                    let status = client.update(update).unwrap_or(idle::Status {
                        phase: idle::Phase::Unavailable,
                        ..Default::default()
                    });
                    self.bar.set_idle_status(status);
                    self.control_center.idle = status;
                    return self.bar.dismiss_hidden_hover().map(Message::Bar);
                }
            }
            Message::DisplayUpdate(update) => {
                if let Some(client) = &mut self.display_client {
                    let status = client.update(update).unwrap_or(night_light::Status {
                        discovered: true,
                        ..Default::default()
                    });
                    self.bar.set_night_light_status(status);
                    self.control_center.night_light = status;
                    return self.bar.dismiss_hidden_hover().map(Message::Bar);
                }
            }
            Message::PolicyFinished(Err(error)) => eprintln!("cubicle: {error}"),
            Message::IdleStatus(status) => {
                self.bar.set_idle_status(status);
                self.control_center.idle = status;
                return self.bar.dismiss_hidden_hover().map(Message::Bar);
            }
            Message::NightLightStatus(status) => {
                self.bar.set_night_light_status(status);
                self.control_center.night_light = status;
                return self.bar.dismiss_hidden_hover().map(Message::Bar);
            }
            Message::NetworkStatus(status) => {
                if let Some(panel) = &mut self.network {
                    panel.status_changed(status);
                    self.bar.set_network_status(panel.status().clone());
                }
                return self.bar.dismiss_hidden_hover().map(Message::Bar);
            }
            Message::Network(id, message) => {
                let opened = self.tool == Some((id, Tool::Network));
                if (opened || matches!(message, network::Message::Finished(..)))
                    && let Some(panel) = &mut self.network
                {
                    return panel
                        .update(message)
                        .map(move |message| Message::Network(id, message));
                }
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
                    && !self.bar.owns_hover(id)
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
                let output_id = output.as_ref().map(|(output, _)| *output);
                self.bar
                    .output_changed(id, output.and_then(|(_, name)| name));
                self.resolve_theme();
                if self.bar.panel_id() == Some(id) {
                    let previous = std::mem::replace(&mut self.bar_output, output_id);
                    let hover = self.bar.dismiss_hover().map(Message::Bar);
                    if previous != output_id
                        && self
                            .tool
                            .is_some_and(|(_, tool)| tool.management_size().is_some())
                    {
                        return Task::batch([hover, self.close_tool()]);
                    }
                    return hover;
                }
            }
            Message::WindowClosed(id) => {
                if self.closing_popup == Some(id) {
                    self.closing_popup = None;
                }
                if let Some(task) = self.bar.window_closed(id) {
                    self.bar_output = None;
                    self.resolve_theme();
                    let close = if self.tool.is_some_and(|(_, tool)| tool.is_bar_tool()) {
                        self.close_tool()
                    } else {
                        Task::none()
                    };
                    self.closing_popup = None;
                    return Task::batch([task.map(Message::Bar), close]);
                }
                self.osd.window_closed(id);
                if let Some(SessionAction::Closing {
                    window,
                    tool,
                    action,
                    ref client,
                }) = self.session_action
                    && window == id
                {
                    // The compositor has released the session menu's focus and popup grab.
                    let client = client.clone();
                    self.session_action = Some(SessionAction::Running);
                    let session = self.session.clone();
                    return Task::perform(
                        async move {
                            if let Some(client) = client {
                                client
                                    .command(SessionCommand::Power(action), Duration::from_secs(25))
                                    .await
                            } else {
                                session.perform(action).await
                            }
                        },
                        move |result| Message::SessionFinished(tool, action, result),
                    );
                }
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

    fn toggle_awake(&self, timed: bool) -> Task<Message> {
        if let Some(client) = &self.session_client {
            return Task::perform(
                client.command(SessionCommand::ToggleAwake(timed), Duration::from_secs(2)),
                Message::PolicyFinished,
            );
        }
        if let Some(idle) = &self.idle {
            idle.toggle(timed);
        }
        Task::none()
    }

    fn set_night_light(&self, automatic: bool) -> Task<Message> {
        self.display_command(if automatic {
            DisplayCommand::Automatic
        } else {
            DisplayCommand::Toggle
        })
    }

    fn display_command(&self, command: DisplayCommand) -> Task<Message> {
        if let Some(client) = &self.display_client {
            return Task::perform(
                client.command(command, Duration::from_secs(2)),
                Message::PolicyFinished,
            );
        }
        if let Some(service) = &self.night_light {
            command.apply(service);
        }
        Task::none()
    }

    fn control_action(&mut self, id: Id, message: control_center::Message) -> Task<Message> {
        use control_center::Message as Control;

        match message {
            Control::Audio(action) => return self.audio_action(action),
            Control::Gain(direction, name, percent) => {
                self.control_center
                    .queue_gain(direction, name, percent, std::time::Instant::now());
                return self.advance_quick_gain(id);
            }
            Control::GainReady => {
                self.control_center.gain_timer_elapsed();
                return self.advance_quick_gain(id);
            }
            Control::Network(message) => {
                if let Some(panel) = &mut self.network {
                    return panel
                        .update(message)
                        .map(move |message| Message::Network(id, message));
                }
            }
            Control::Bluetooth(message) => {
                if let Some(panel) = &mut self.bluetooth {
                    return panel.update(message).map(Message::BluetoothEvent);
                }
            }
            Control::DoNotDisturb => self.notifications.toggle_do_not_disturb(),
            Control::ToggleIdles => return self.toggle_awake(false),
            Control::ToggleNightLight => {
                return self.display_command(DisplayCommand::ToggleShortcut);
            }
        }
        Task::none()
    }

    fn advance_quick_gain(&mut self, id: Id) -> Task<Message> {
        match self.control_center.next_gain(std::time::Instant::now()) {
            control_center::GainUpdate::Idle => Task::none(),
            control_center::GainUpdate::Wait(delay) => {
                Task::perform(tokio::time::sleep(delay), move |()| {
                    Message::ControlCenter(id, control_center::Message::GainReady)
                })
            }
            control_center::GainUpdate::Apply(action) => self.audio_action(action),
        }
    }

    fn audio_action(&mut self, action: audio::Action) -> Task<Message> {
        let Some(sequence) = self.control_center.begin_audio_change(&action) else {
            return Task::none();
        };
        Task::perform(action.apply(), move |result| Message::AudioChangeFinished {
            sequence,
            success: result.is_ok(),
        })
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
                    Task::batch([self.toggle_awake(false), self.close_tool()])
                }
                launcher::Action::NightLight => {
                    Task::batch([self.set_night_light(false), self.close_tool()])
                }
            },
        }
    }

    fn open_tool(&mut self, tool: Tool) -> Task<Message> {
        self.open_tool_in_mode(tool, launcher::Mode::default())
    }

    fn open_tool_in_mode(&mut self, tool: Tool, launcher_mode: launcher::Mode) -> Task<Message> {
        let hover = self.bar.dismiss_hover().map(Message::Bar);
        hover.chain(self.open_tool_after_hover(tool, launcher_mode))
    }

    fn open_tool_after_hover(
        &mut self,
        tool: Tool,
        launcher_mode: launcher::Mode,
    ) -> Task<Message> {
        // Keep the menu closed while the system or compositor can prompt for an action.
        if tool.is_session() && self.session_action.is_some() {
            return Task::none();
        }
        if self.tool.is_some_and(|(_, current)| current == tool) {
            return self.close_tool();
        }
        if tool.is_bar_tool() {
            if self.closing_popup.is_some() {
                return Task::none();
            }
            if let Some(id) = self.bar.take_popup() {
                self.closing_popup = Some(id);
                return window::close(id);
            }
            if self.bar_popup == BarPopup::Requested {
                // A dismissal click can reach a different bar button. Release
                // the current popup grab before opening a sibling popup.
                return self.close_tool();
            }
        }
        let close = self.close_tool();
        let id = Id::unique();
        let (namespace, width, height) = match tool {
            Tool::Launcher => ("cubicle-launcher", launcher::WIDTH, launcher::HEIGHT),
            Tool::Clipboard => ("cubicle-clipboard", 610, 460),
            Tool::ControlCenter | Tool::Audio | Tool::SessionBar => {
                let Some(bar) = self.bar.panel_id() else {
                    return close;
                };
                self.tool = Some((id, tool));
                if matches!(tool, Tool::Audio | Tool::ControlCenter)
                    && let Some(audio) = &self.audio
                {
                    audio.set_panel_open(true);
                }
                return close.chain(Task::done(Message::FocusBarPopupParent(id, bar)));
            }
            Tool::Bluetooth | Tool::Network => {
                return close.chain(self.open_management_panel(id, tool));
            }
            Tool::SessionCentered => (
                "cubicle-session",
                session::view::WIDTH,
                session::view::HEIGHT,
            ),
            Tool::Wallpaper => ("cubicle-wallpaper-picker", 700, 510),
        };
        self.tool = Some((id, tool));
        if tool == Tool::Clipboard
            && let Some(clipboard) = &mut self.clipboard
        {
            clipboard.opened();
        }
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
        let (anchor, margin) = match tool {
            Tool::Launcher | Tool::SessionCentered => (Anchor::empty(), Margin::default()),
            _ => (anchor | Anchor::Right, margin),
        };
        let settings = NewLayerShellSettings {
            size: LayerSize::px(width, height),
            layer: Layer::Overlay,
            anchor,
            exclusive_zone: Some(-1),
            margin: Some(margin),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            output_option: if matches!(tool, Tool::Launcher | Tool::SessionCentered) {
                OutputOption::Active
            } else {
                output.map_or(OutputOption::LastOutput, |output| {
                    OutputOption::OutputName(output.to_owned())
                })
            },
            events_transparent: false,
            namespace: Some(namespace.into()),
            blur_option: Default::default(),
        };
        let open = Task::done(Message::NewLayerShell { id, settings });
        if tool == Tool::Launcher
            && let Some(launcher) = &mut self.launcher
        {
            let load = launcher.opened(launcher_mode).map(Message::Launcher);
            return close.chain(Task::batch([open, load]));
        }
        if tool == Tool::Wallpaper {
            let load = self
                .wallpaper_picker
                .opened(self.wallpaper.default_image())
                .map(Message::WallpaperPicker);
            return close.chain(Task::batch([open, load]));
        }
        close.chain(open)
    }

    fn open_management_panel(&mut self, id: Id, tool: Tool) -> Task<Message> {
        let Some((namespace, width, height)) = tool.management_size() else {
            return Task::none();
        };
        if self.bar.panel_id().is_none() {
            return Task::none();
        }
        self.tool = Some((id, tool));
        if tool == Tool::Network
            && let Some(panel) = &mut self.network
        {
            panel.opened();
        }
        let output = self.bar_output.or_else(|| {
            let name = self.bar.output()?;
            self.monitors
                .iter()
                .find_map(|(id, output)| (output.as_deref() == Some(name)).then_some(*id))
        });
        self.panel_backdrop.open(id, output);
        let mut margin = Margin {
            right: i32::from(self.tool_bar.padding),
            ..Margin::default()
        };
        let edge = match self.tool_bar.position {
            config::Position::Top => {
                margin.top = self.tool_bar.height as i32;
                Anchor::Top
            }
            config::Position::Bottom => {
                margin.bottom = self.tool_bar.height as i32;
                Anchor::Bottom
            }
        };
        // The sized card receives keyboard input. The backdrop independently
        // receives outside presses without an opaque fullscreen render.
        let settings = NewLayerShellSettings {
            size: LayerSize::px(width, height),
            layer: Layer::Overlay,
            anchor: edge | Anchor::Right,
            exclusive_zone: Some(-1),
            margin: Some(margin),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            output_option: output.map_or(OutputOption::LastOutput, OutputOption::GlobalName),
            namespace: Some(namespace.into()),
            ..Default::default()
        };
        Task::done(Message::NewLayerShell { id, settings })
    }

    fn take_tool(&mut self) -> Option<(Id, Task<Message>)> {
        let (id, tool) = self.tool.take()?;
        if tool.is_session() {
            self.session_confirm_logout = false;
        }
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
        if tool == Tool::Bluetooth
            && let Some(bluetooth) = &mut self.bluetooth
        {
            bluetooth.closed();
        }
        if tool == Tool::Network
            && let Some(panel) = &mut self.network
        {
            panel.closed();
        }
        if tool.management_size().is_some() {
            self.panel_backdrop.close();
        }
        if tool == Tool::ControlCenter {
            self.control_center.closed();
        }
        if matches!(tool, Tool::Audio | Tool::ControlCenter)
            && let Some(audio) = &self.audio
        {
            audio.set_panel_open(false);
        }
        let cleanup = if tool.is_bar_popup() {
            self.bar_popup = BarPopup::Closed;
            self.bar_popup_keyboard(KeyboardInteractivity::None)
        } else {
            Task::none()
        };
        Some((id, cleanup))
    }

    fn close_tool(&mut self) -> Task<Message> {
        if let Some((id, tool)) = self.tool
            && tool.is_bar_popup()
            && self.bar_popup == BarPopup::Requested
        {
            self.closing_popup = Some(id);
        }
        self.take_tool()
            .map_or_else(Task::none, |(id, cleanup)| cleanup.chain(window::close(id)))
    }

    fn is_bar_popup(&self, id: Id) -> bool {
        self.tool
            .is_some_and(|(window, tool)| window == id && tool.is_bar_popup())
    }

    fn bar_popup_keyboard(&self, keyboard_interactivity: KeyboardInteractivity) -> Task<Message> {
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
                Tool::Audio => {
                    return self
                        .control_center
                        .audio_panel(&self.theme)
                        .map(move |action| Message::AudioPanel(id, action));
                }
                Tool::ControlCenter => {
                    return self
                        .control_center
                        .view(&self.theme, self.network.as_ref(), self.bluetooth.as_ref())
                        .map(move |message| Message::ControlCenter(id, message));
                }
                Tool::Bluetooth => {
                    if let Some(bluetooth) = &self.bluetooth {
                        return bluetooth
                            .view(&self.theme)
                            .map(move |message| Message::BluetoothPanel(id, message));
                    }
                }
                Tool::Network => {
                    if let Some(panel) = &self.network {
                        return panel
                            .view(&self.theme)
                            .map(move |message| Message::Network(id, message));
                    }
                }
                Tool::SessionBar | Tool::SessionCentered => {
                    return session::view::view(
                        &self.theme,
                        self.session_error,
                        self.session_confirm_logout,
                    )
                    .map(move |message| Message::SessionMenu(id, message));
                }
            }
        }
        self.bar
            .view(
                id,
                &self.control_center,
                self.tool.map(|(_, tool)| tool.bar_item()),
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
