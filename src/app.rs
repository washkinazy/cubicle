mod wayland;

use iced::{
    Color, Element, Size, Subscription, Task, Theme,
    widget::space,
    window::{self, Id},
};
use iced_exwlshell::{settings::Settings, to_exwlshell_message};
use iced_wayland_subscriber::shell::{self, ShellEvent, ShellReceiver, ShellType};

use crate::{
    components::{bar, idle, notifications, osd},
    compositor::Discovery,
    config::{self, Config},
    ui::style,
};

pub fn run(config: Config) -> config::Result<()> {
    let compositor = Discovery::from_env(config.compositor.backend);
    let wayland = wayland::connect()?;
    let idle = config
        .idle
        .enabled
        .then(|| idle::Service::new(wayland.clone(), config.idle.clone()));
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
    IdleStatus(idle::Status),
    LayerOpened(Id),
    Resized(Id, Size),
    WindowClosed(Id),
    OutputChanged(Id, Option<String>),
}

struct App {
    bar: bar::Bar,
    osd: osd::Osd,
    notifications: notifications::Notifications,
    idle: Option<idle::Service>,
    theme: config::Theme,
    shell_events: ShellReceiver,
}

impl App {
    fn new(
        config: Config,
        compositor: Discovery,
        shell_events: ShellReceiver,
        idle: Option<idle::Service>,
    ) -> (Self, Task<Message>) {
        let theme = config.theme.clone();
        let osd = osd::Osd::new(config.osd);
        let notifications = notifications::Notifications::new(config.notifications, &config.bar);
        let (bar, task) = bar::Bar::new(config, compositor);
        let app = Self {
            bar,
            osd,
            notifications,
            idle,
            theme,
            shell_events,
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
            self.bar.subscription().map(Message::Bar),
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Bar(message) => match self.bar.update(message) {
                bar::Action::None => {}
                bar::Action::Task(task) => return task.map(Message::Bar),
                bar::Action::OpenCalendar { id, settings } => {
                    return Task::done(Message::NewPopUp { id, settings });
                }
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
            Message::IdleStatus(status) => self.bar.set_idle_status(status),
            Message::LayerOpened(id) => {
                if !self.osd.owns(id) && !self.notifications.owns(id) && self.bar.panel_opened(id) {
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
                if self.notifications.owns(id) {
                    return notification_actions(self.notifications.window_closed(id));
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn view(&self, id: Id) -> Element<'_, Message> {
        if let Some(view) = self.osd.view(id, &self.theme) {
            return view.map(Message::Osd);
        }
        if let Some(view) = self.notifications.view(id, &self.theme) {
            return view.map(Message::Notifications);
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
