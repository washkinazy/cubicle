mod clock;
mod hover;
mod keep_awake;
mod night_light_view;
mod tray_menu;
mod tray_view;
mod workspace_scroll;

use std::{
    collections::BTreeSet,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use iced::futures::{SinkExt, Stream};

use iced::{
    Alignment, Element, Length, Size, Subscription, Task, alignment, event,
    keyboard::{self, Key, key::Named},
    mouse, touch,
    widget::{Row, button, container, mouse_area, row, rule, scrollable},
    window::{self, Id},
};
use iced_exwlshell::{
    actions::IcedNewPopupSettings,
    reexport::{
        Anchor, KeyboardInteractivity, Layer, LayerSize, NewLayerShellSettings, OutputOption,
        PixelSize, PopupAnchor, PopupGravity, Position as PopupPosition,
    },
};

use crate::{
    compositor::{self, Connection, Discovery, Target, Workspace},
    config::{self, Backend, BarItem, Config, Position},
    ui::{fonts, style},
};

use self::{
    clock::{CALENDAR_WIDTH, LocalTime, Month},
    hover::Target as HoverTarget,
    tray_menu::Menu,
    tray_view::TrayItem,
};
use super::{
    audio, bluetooth,
    control_center::ControlCenter,
    idle, network,
    night_light::Status as NightLightStatus,
    notifications::Indicator as NotificationIndicator,
    tray::{self, Action as TrayAction, MenuEntry, Tray, Update as TrayUpdate},
};

fn layer_settings(bar: &config::Bar) -> NewLayerShellSettings {
    let edge = match bar.position {
        Position::Top => Anchor::Top,
        Position::Bottom => Anchor::Bottom,
    };
    NewLayerShellSettings {
        anchor: edge | Anchor::Left | Anchor::Right,
        layer: Layer::Top,
        exclusive_zone: Some(if bar.reserve_space {
            bar.height as i32
        } else {
            0
        }),
        size: LayerSize::fill_width(bar.height),
        keyboard_interactivity: KeyboardInteractivity::None,
        output_option: bar
            .output
            .clone()
            .map(OutputOption::OutputName)
            .unwrap_or_default(),
        ..Default::default()
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Message {
    OpenPanel,
    HoverEnter(HoverTarget),
    HoverExit(HoverTarget),
    HoverReady(u64),
    HoverCursor(f32),
    HideHover,
    Tick,
    Workspace(compositor::Update),
    Switch(Target),
    ScrollWorkspaces(mouse::ScrollDelta),
    TrayUpdated(TrayUpdate),
    TrayMenuLoaded(u64, i32, Result<Vec<MenuEntry>, String>),
    TrayMenuEntry(i32),
    TrayMenuBack,
    ClosePopup,
    TrayAction(String, TrayAction),
    OperationDone(Result<(), String>),
    OpenBluetooth,
    ShowCalendar,
    CloseCalendar,
    ShiftMonth(i32),
    CalendarToday,
    ToggleAwake(bool),
    ToggleNotifications,
    NightLight { reset: bool },
    ResumeNightLight,
    OpenLauncher,
    OpenClipboard,
    OpenControlCenter,
    OpenNetwork,
    OpenAudio,
    OpenSession,
    OpenWallpaper,
}

pub(crate) enum Action {
    None,
    Task(Task<Message>),
    OpenPanel {
        id: Id,
        settings: NewLayerShellSettings,
    },
    OpenHover {
        id: Id,
        settings: NewLayerShellSettings,
    },
    OpenPopup {
        id: Id,
        settings: IcedNewPopupSettings,
    },
    ToggleAwake(bool),
    ToggleNotifications,
    NightLight {
        reset: bool,
    },
    ResumeNightLight,
    OpenBluetooth,
    OpenLauncher,
    OpenClipboard,
    OpenControlCenter,
    OpenNetwork,
    OpenAudio,
    OpenSession,
    OpenWallpaper,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Absent,
    Scheduled,
    Pending(Id),
    Open(Id),
}

pub(crate) struct Bar {
    settings: config::Bar,
    theme: config::Theme,
    backend: Backend,
    compositor: Discovery,
    panel: Panel,
    outputs: BTreeSet<u32>,
    panel_width: f32,
    panel_output: Option<String>,
    workspaces: Vec<Workspace>,
    workspace_scroll: workspace_scroll::Scroll,
    connection: Option<Connection>,
    now: Option<LocalTime>,
    calendar: Option<(Id, Month)>,
    hover: hover::Hover,
    keep_awake_enabled: bool,
    clipboard_enabled: bool,
    launcher_enabled: bool,
    idle_status: idle::Status,
    notification_indicator: Option<NotificationIndicator>,
    night_light_status: Option<NightLightStatus>,
    bluetooth_status: Option<bluetooth::Status>,
    network_status: network::Status,
    tray: Option<Tray>,
    tray_items: Vec<TrayItem>,
    tray_menu: Option<Menu>,
    tray_menu_revision: u64,
    tray_error: Option<String>,
}

impl Bar {
    pub fn new(config: Config, compositor: Discovery) -> (Self, Task<Message>) {
        let theme = config.surface_theme();
        let state = Self {
            panel_output: config.bar.output.clone(),
            settings: config.bar,
            theme,
            backend: config.compositor.backend,
            compositor,
            panel: Panel::Absent,
            outputs: BTreeSet::new(),
            panel_width: 0.0,
            workspaces: Vec::new(),
            workspace_scroll: workspace_scroll::Scroll::default(),
            connection: None,
            now: LocalTime::now(),
            calendar: None,
            hover: hover::Hover::default(),
            keep_awake_enabled: config.idle.enabled,
            clipboard_enabled: config.clipboard.enabled,
            launcher_enabled: config.launcher.enabled,
            idle_status: idle::Status::default(),
            notification_indicator: None,
            night_light_status: config.night_light.enabled.then(NightLightStatus::default),
            bluetooth_status: None,
            network_status: network::Status::default(),
            tray: None,
            tray_items: Vec::new(),
            tray_menu: None,
            tray_menu_revision: 0,
            tray_error: None,
        };
        (state, Task::none())
    }

    pub fn monitor_changed(&mut self, output: u32) -> Task<Message> {
        self.outputs.insert(output);
        self.schedule_panel()
    }

    pub fn monitor_removed(&mut self, output: u32) -> Task<Message> {
        if self.outputs.remove(&output)
            && let Panel::Pending(id) = self.panel
        {
            // A layer removed before its first configure may never report a close event.
            self.panel = Panel::Absent;
            return Task::batch([window::close(id), self.schedule_panel()]);
        }
        Task::none()
    }

    fn schedule_panel(&mut self) -> Task<Message> {
        if self.panel != Panel::Absent || self.outputs.is_empty() {
            return Task::none();
        }
        self.panel = Panel::Scheduled;
        // Let the compositor settle after output changes before asking for a new layer.
        Task::perform(
            async { tokio::time::sleep(Duration::from_millis(250)).await },
            |()| Message::OpenPanel,
        )
    }

    fn open_panel(&mut self) -> Action {
        if self.panel != Panel::Scheduled {
            return Action::None;
        }
        if self.outputs.is_empty() {
            self.panel = Panel::Absent;
            return Action::None;
        }
        let id = Id::unique();
        self.panel = Panel::Pending(id);
        Action::OpenPanel {
            id,
            settings: layer_settings(&self.settings),
        }
    }

    pub fn panel_opened(&mut self, id: Id) -> bool {
        if self.panel != Panel::Pending(id) {
            return false;
        }
        self.panel = Panel::Open(id);
        true
    }

    pub fn panel_id(&self) -> Option<Id> {
        match self.panel {
            Panel::Open(id) => Some(id),
            _ => None,
        }
    }

    pub fn resized(&mut self, id: Id, size: Size) {
        if self.panel == Panel::Open(id) {
            self.panel_width = size.width;
        }
    }

    pub fn output_changed(&mut self, id: Id, output: Option<String>) {
        if self.panel == Panel::Open(id) {
            let output = output.or_else(|| self.settings.output.clone());
            if self.panel_output != output {
                self.workspace_scroll = workspace_scroll::Scroll::default();
                self.panel_output = output;
            }
        }
    }

    pub fn output(&self) -> Option<&str> {
        self.panel_output.as_deref()
    }

    pub fn owns_hover(&self, id: Id) -> bool {
        self.hover.id() == Some(id)
    }

    pub fn dismiss_hover(&mut self) -> Task<Message> {
        self.hover.dismiss()
    }

    pub fn dismiss_audio_hover(&mut self) -> Task<Message> {
        if self.hover.target() == Some(HoverTarget::Audio) {
            self.dismiss_hover()
        } else {
            Task::none()
        }
    }

    pub fn dismiss_hidden_hover(&mut self) -> Task<Message> {
        if self.hover.target() == Some(HoverTarget::Network) && !self.network_status.available {
            return self.dismiss_hover();
        }
        if self.settings.layout.contains(BarItem::ControlCenter) {
            let gone = match self.hover.target() {
                Some(HoverTarget::Idle) if !self.settings.layout.contains(BarItem::KeepAwake) => {
                    !keep_awake::inhibited(self.idle_status)
                }
                Some(HoverTarget::NightLight)
                    if !self.settings.layout.contains(BarItem::NightLight) =>
                {
                    !self
                        .night_light_status
                        .is_some_and(night_light_view::is_paused)
                }
                _ => false,
            };
            if gone {
                return self.dismiss_hover();
            }
        }
        Task::none()
    }

    pub fn window_closed(&mut self, id: Id) -> Option<Task<Message>> {
        self.hover.closed(id);
        if self.panel == Panel::Open(id) || self.panel == Panel::Pending(id) {
            self.panel = Panel::Absent;
            self.panel_width = 0.0;
            self.panel_output = self.settings.output.clone();
            self.workspace_scroll = workspace_scroll::Scroll::default();
            let calendar = self.calendar.take().map(|(id, _)| id);
            let menu = self.take_tray_menu();
            return Some(Task::batch([
                calendar.map_or_else(Task::none, window::close),
                menu.map_or_else(Task::none, window::close),
                self.dismiss_hover(),
                self.schedule_panel(),
            ]));
        }
        if self.calendar.is_some_and(|(popup, _)| popup == id) {
            self.calendar = None;
        }
        if self
            .tray_menu
            .as_ref()
            .is_some_and(|menu| menu.popup == Some(id))
        {
            self.tray_menu = None;
        }
        None
    }

    pub fn apply_config(&mut self, config: &config::watch::LiveConfig) {
        self.settings.clock = config.clock.clone();
        self.settings.padding = config.bar_padding;
        self.settings.spacing = config.bar_spacing;
        self.settings.border = config.bar_border;
        self.settings.tray = config.bar_tray;
        self.now = LocalTime::now();
    }

    pub fn output_name(&self) -> Option<&str> {
        self.panel_output.as_deref()
    }

    pub fn set_theme(&mut self, theme: config::Theme) {
        self.theme = theme;
    }

    pub fn set_bluetooth_status(&mut self, status: Option<bluetooth::Status>) -> Task<Message> {
        self.bluetooth_status = status;
        if status.is_none() && self.hover.target() == Some(HoverTarget::Bluetooth) {
            self.dismiss_hover()
        } else {
            Task::none()
        }
    }

    pub fn set_idle_status(&mut self, status: idle::Status) {
        self.idle_status = status;
    }

    pub fn set_network_status(&mut self, status: network::Status) {
        self.network_status = status;
    }

    pub fn set_notification_indicator(
        &mut self,
        indicator: Option<NotificationIndicator>,
    ) -> Task<Message> {
        let previous = std::mem::replace(&mut self.notification_indicator, indicator);
        if previous != indicator
            && matches!(
                self.hover.target(),
                Some(HoverTarget::Notifications | HoverTarget::DoNotDisturb)
            )
        {
            self.dismiss_hover()
        } else {
            Task::none()
        }
    }

    pub fn set_night_light_status(&mut self, status: NightLightStatus) {
        self.night_light_status = Some(status);
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::new();
        if self.settings.layout.contains(BarItem::Clock) {
            subscriptions.push(
                Subscription::run_with(self.settings.clock.show_seconds, clock_ticks)
                    .map(|_| Message::Tick),
            );
        }
        if self.settings.layout.contains(BarItem::SystemTray) {
            subscriptions.push(Subscription::run(tray::subscribe).map(Message::TrayUpdated));
        }
        if self.settings.layout.contains(BarItem::Workspaces) && self.backend != Backend::None {
            subscriptions.push(
                Subscription::run_with(self.compositor.clone(), compositor::subscribe)
                    .map(Message::Workspace),
            );
        }
        if let Some(panel) = self.panel_id() {
            subscriptions.push(
                event::listen_with(|event, _, id| {
                    matches!(
                        event,
                        iced::Event::Mouse(
                            mouse::Event::ButtonPressed(_) | mouse::Event::WheelScrolled { .. }
                        ) | iced::Event::Touch(touch::Event::FingerPressed { .. })
                    )
                    .then_some(id)
                })
                .with(panel)
                .filter_map(|(panel, event)| (panel == event).then_some(Message::HideHover)),
            );
        }
        if self.calendar.is_some() || self.tray_menu.is_some() {
            subscriptions.push(event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(Named::Escape),
                    ..
                }) => Some(Message::ClosePopup),
                _ => None,
            }));
        }
        Subscription::batch(subscriptions)
    }

    pub fn update(&mut self, message: Message) -> Action {
        match message {
            Message::OpenPanel => return self.open_panel(),
            Message::HoverCursor(x) => self.hover.cursor(x),
            Message::HoverEnter(target) => {
                if self.calendar.is_none() && self.tray_menu.is_none() {
                    return Action::Task(self.hover.enter(target));
                }
            }
            Message::HoverExit(target) => {
                if self.hover.target() == Some(target) {
                    return Action::Task(self.dismiss_hover());
                }
            }
            Message::HideHover => return Action::Task(self.dismiss_hover()),
            Message::HoverReady(revision) => {
                if self.panel_id().is_some()
                    && self.calendar.is_none()
                    && self.tray_menu.is_none()
                    && let Some((id, settings)) = self.hover.ready(
                        revision,
                        &self.settings,
                        self.panel_width,
                        self.panel_output.as_deref(),
                    )
                {
                    return Action::OpenHover { id, settings };
                }
            }
            Message::NightLight { reset } => return Action::NightLight { reset },
            Message::ResumeNightLight => return Action::ResumeNightLight,
            Message::OpenBluetooth => return Action::OpenBluetooth,
            Message::OpenLauncher => return Action::OpenLauncher,
            Message::OpenClipboard => return Action::OpenClipboard,
            Message::OpenControlCenter => return Action::OpenControlCenter,
            Message::OpenNetwork => return Action::OpenNetwork,
            Message::OpenAudio => return Action::OpenAudio,
            Message::OpenSession => return Action::OpenSession,
            Message::OpenWallpaper => return Action::OpenWallpaper,
            Message::ToggleAwake(timed) => return Action::ToggleAwake(timed),
            Message::ToggleNotifications => return Action::ToggleNotifications,
            Message::Tick => self.now = LocalTime::now(),
            Message::Workspace(compositor::Update::Snapshot(connection, workspaces)) => {
                self.connection = Some(connection);
                self.workspaces = workspaces;
            }
            Message::Workspace(compositor::Update::Unavailable) => {
                self.connection = None;
                self.workspaces.clear();
                self.workspace_scroll = workspace_scroll::Scroll::default();
            }
            Message::Switch(target) => {
                self.workspace_scroll = workspace_scroll::Scroll::default();
                return self.switch_workspace(target);
            }
            Message::ScrollWorkspaces(delta) => {
                if self.connection.is_some()
                    && let Some(direction) = self.workspace_scroll.step(delta, Instant::now())
                    && let Some(target) =
                        workspace_scroll::adjacent(self.visible_workspaces(), direction)
                {
                    return self.switch_workspace(target);
                }
            }
            Message::TrayUpdated(update) => return Action::Task(self.update_tray(update)),
            Message::TrayAction(address, action) => return self.tray_action(&address, action),
            Message::TrayMenuLoaded(revision, page, result) => {
                return self.tray_menu_loaded(revision, page, result);
            }
            Message::TrayMenuEntry(id) => return self.tray_menu_entry(id),
            Message::TrayMenuBack => self.tray_menu_back(),
            Message::ClosePopup => {
                return Action::Task(self.take_popup().map_or_else(Task::none, window::close));
            }
            Message::OperationDone(Err(message)) => eprintln!("cubicle: {message}"),
            Message::ShowCalendar if self.calendar.is_none() => {
                if let Some(popup) = self.take_tray_menu() {
                    return Action::Task(
                        window::close(popup).chain(Task::done(Message::ShowCalendar)),
                    );
                }
                return self.open_calendar();
            }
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

    fn update_tray(&mut self, update: TrayUpdate) -> Task<Message> {
        match update {
            TrayUpdate::Ready(tray, items) => {
                self.tray = Some(tray);
                self.tray_error = None;
                let known_items = self.tray_items.iter().map(|item| &item.metadata);
                if !known_items.eq(items.iter()) {
                    self.tray_items = items.into_iter().map(TrayItem::new).collect();
                }
            }
            TrayUpdate::Unavailable(error) => {
                if self.tray_error.as_ref() != Some(&error) {
                    eprintln!("cubicle: system tray: {error}");
                    self.tray_error = Some(error);
                }
                self.tray = None;
                self.tray_items.clear();
            }
        }
        if self.tray_menu.as_ref().is_some_and(|menu| {
            !self.tray_items.iter().any(|item| {
                item.metadata.address == menu.item.address
                    && item.metadata.same_endpoint(&menu.item)
            })
        }) {
            return self.take_tray_menu().map_or_else(Task::none, window::close);
        }
        Task::none()
    }

    fn open_calendar(&mut self) -> Action {
        let (Some(parent), Some(now)) = (self.panel_id(), self.now) else {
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
            PixelSize::px(CALENDAR_WIDTH, clock::popup_height()),
            PopupPosition::new(self.calendar_x(), y),
            PixelSize::px(1, 1),
        )
        .anchor(anchor)
        .gravity(gravity);
        let id = Id::unique();
        self.calendar = Some((id, now.month));
        Action::OpenPopup { id, settings }
    }

    pub fn take_popup(&mut self) -> Option<Id> {
        let calendar = self.calendar.take().map(|(id, _)| id);
        let tray = self.take_tray_menu();
        calendar.or(tray)
    }

    pub fn right_popup(&self, size: PixelSize) -> Option<IcedNewPopupSettings> {
        let parent = self.panel_id()?;
        let (anchor, gravity, y) = match self.settings.position {
            Position::Top => (
                PopupAnchor::BottomRight,
                PopupGravity::BottomLeft,
                self.settings.height as i32 - 1,
            ),
            Position::Bottom => (PopupAnchor::TopRight, PopupGravity::TopLeft, 0),
        };
        let width = self.panel_width.round() as i32;
        let right = (width - i32::from(self.settings.padding)).clamp(0, (width - 1).max(0));
        Some(
            IcedNewPopupSettings::new(
                parent,
                size,
                PopupPosition::new(right, y),
                PixelSize::px(1, 1),
            )
            .anchor(anchor)
            .gravity(gravity),
        )
    }

    pub fn view<'a>(
        &'a self,
        id: Id,
        controls: &'a ControlCenter,
        open_item: Option<BarItem>,
    ) -> Option<Element<'a, Message>> {
        if self.owns_hover(id)
            && let Some(target) = self.hover.target()
        {
            let detail = match target {
                HoverTarget::Idle => Some(self.idle_status.detail()),
                HoverTarget::NightLight => self.night_light_status.map(|status| status.detail()),
                HoverTarget::Controls => {
                    controls.bar_detail(!self.settings.layout.contains(BarItem::Notifications))
                }
                HoverTarget::Audio => Some(controls.audio.detail()),
                HoverTarget::Bluetooth => self.bluetooth_status.map(bluetooth::Status::detail),
                HoverTarget::Network => Some(self.network_status.detail()),
                _ => None,
            };
            return Some(hover::view(target, detail, &self.theme));
        }
        if let Some(menu) = &self.tray_menu
            && menu.popup == Some(id)
        {
            return Some(menu.view(&self.theme));
        }
        if let (Some((popup, month)), Some(now)) = (self.calendar, self.now)
            && id == popup
        {
            return Some(clock::view(month, now, &self.theme));
        }
        if self.panel != Panel::Open(id) {
            return None;
        }

        let theme = &self.theme;
        let bar = &self.settings;
        let view = RegionView {
            controls,
            open_item,
        };
        let left = self.region_view(&bar.layout.left, alignment::Horizontal::Left, &view);
        let middle = self.region_view(&bar.layout.middle, alignment::Horizontal::Center, &view);
        let right = self.region_view(&bar.layout.right, alignment::Horizontal::Right, &view);

        Some(
            mouse_area(
                container(
                    row![left, middle, right]
                        .align_y(Alignment::Center)
                        .spacing(bar.spacing),
                )
                .padding([0, bar.padding])
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(Alignment::Center)
                .style(move |_| style::bar(theme, bar.border)),
            )
            .on_move(|point| Message::HoverCursor(point.x))
            .on_exit(Message::HideHover)
            .into(),
        )
    }

    fn calendar_x(&self) -> i32 {
        let layout = &self.settings.layout;
        if layout.middle.contains(&BarItem::Clock) {
            return (self.panel_width / 2.0).round() as i32;
        }
        self.hover
            .cursor_position()
            .unwrap_or_else(|| {
                let padding = f32::from(self.settings.padding);
                if layout.right.contains(&BarItem::Clock) {
                    self.panel_width - padding - 1.0
                } else {
                    padding
                }
            })
            .clamp(0.0, (self.panel_width - 1.0).max(0.0))
            .round() as i32
    }

    fn region_view<'a>(
        &'a self,
        items: &[BarItem],
        align: alignment::Horizontal,
        view: &RegionView<'a>,
    ) -> Element<'a, Message> {
        let mut children = Vec::new();
        let mut divider = false;
        for &item in items {
            if item == BarItem::Divider {
                divider = !children.is_empty();
            } else if let Some(element) = self.item_view(item, view) {
                if divider {
                    children.push(container(rule::vertical(1)).height(16).into());
                    divider = false;
                }
                children.push(element);
            }
        }
        let row = Row::with_children(children)
            .align_y(Alignment::Center)
            .spacing(self.settings.spacing);
        let content = scrollable(row).direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::hidden(),
        ));
        match align {
            alignment::Horizontal::Left => container(content).align_left(Length::Fill).into(),
            alignment::Horizontal::Center => content.into(),
            alignment::Horizontal::Right => container(content.anchor_right())
                .align_right(Length::Fill)
                .into(),
        }
    }

    fn item_view<'a>(
        &'a self,
        item: BarItem,
        view: &RegionView<'a>,
    ) -> Option<Element<'a, Message>> {
        use BarItem::*;

        let theme = &self.theme;
        let controls = view.controls;
        let open = view.open_item == Some(item);
        match item {
            Workspaces => self.workspaces_view(),
            Clock => Some(match self.now {
                Some(now) => hover::area(
                    HoverTarget::Calendar,
                    button(fonts::bar_text(now.label(&self.settings.clock)))
                        .style(style::bar_control(theme, self.calendar.is_some()))
                        .padding([2, 10])
                        .on_press(Message::ShowCalendar),
                ),
                None => fonts::bar_text("Clock unavailable").into(),
            }),
            ControlCenter => Some(self.grouped_controls(controls, open)),
            Audio => controls.separate_audio_visible().then(|| {
                hover::area(
                    HoverTarget::Audio,
                    button(audio::view::indicator(
                        &controls.audio,
                        fonts::Icon::speaker(0, false),
                        "Audio",
                    ))
                    .on_press(Message::OpenAudio)
                    .style(style::bar_control(theme, open))
                    .padding(style::BAR_CONTROL_PADDING),
                )
            }),
            Bluetooth => self
                .bluetooth_status
                .map(|status| bluetooth_button(status, open, theme)),
            Network if self.network_status.available => {
                let (icon, fallback) = self.network_status.icon();
                Some(bar_button(
                    HoverTarget::Network,
                    icon,
                    fallback,
                    Message::OpenNetwork,
                    open,
                    theme,
                ))
            }
            SystemTray if !self.tray_items.is_empty() => Some(
                Row::with_children(tray_view::section(
                    &self.tray_items,
                    theme,
                    self.settings.tray.icon_size,
                ))
                .into(),
            ),
            SessionMenu => Some(bar_button(
                HoverTarget::Session,
                fonts::Icon::Power,
                "Session",
                Message::OpenSession,
                open,
                theme,
            )),
            Launcher if self.launcher_enabled => Some(bar_button(
                HoverTarget::Launcher,
                fonts::Icon::Launcher,
                "Launcher",
                Message::OpenLauncher,
                open,
                theme,
            )),
            Wallpaper => Some(bar_button(
                HoverTarget::Wallpaper,
                fonts::Icon::Wallpaper,
                "Wallpaper",
                Message::OpenWallpaper,
                open,
                theme,
            )),
            Clipboard if self.clipboard_enabled => Some(bar_button(
                HoverTarget::Clipboard,
                fonts::Icon::Clipboard,
                "Clipboard",
                Message::OpenClipboard,
                open,
                theme,
            )),
            Notifications => self.notification_indicator.map(|indicator| {
                let (hover, icon, label) = match indicator {
                    NotificationIndicator::History => (
                        HoverTarget::Notifications,
                        fonts::Icon::Notifications,
                        "Notifications",
                    ),
                    NotificationIndicator::DoNotDisturb => (
                        HoverTarget::DoNotDisturb,
                        fonts::Icon::NotificationsMuted,
                        "Do Not Disturb",
                    ),
                };
                bar_button(
                    hover,
                    icon,
                    label,
                    Message::ToggleNotifications,
                    false,
                    theme,
                )
            }),
            KeepAwake if self.keep_awake_enabled => Some(keep_awake::view(self.idle_status, theme)),
            NightLight => self
                .night_light_status
                .map(|status| night_light_view::view(status, theme)),
            _ => None,
        }
    }

    fn switch_workspace(&self, target: Target) -> Action {
        let Some(connection) = self.connection.clone() else {
            return Action::None;
        };
        Action::Task(Task::perform(
            async move {
                connection
                    .activate(target)
                    .await
                    .map_err(|err| err.to_string())
            },
            Message::OperationDone,
        ))
    }

    fn visible_workspaces(&self) -> impl Iterator<Item = &Workspace> + Clone {
        self.workspaces.iter().filter(|workspace| {
            self.panel_output
                .as_ref()
                .is_none_or(|output| workspace.output.as_ref() == Some(output))
        })
    }

    fn workspaces_view(&self) -> Option<Element<'_, Message>> {
        let theme = &self.theme;
        let mut buttons = self
            .visible_workspaces()
            .map(|workspace| {
                button(fonts::bar_text(workspace.label.as_str()))
                    .on_press(Message::Switch(workspace.target.clone()))
                    .style(style::workspace(theme, workspace.active))
                    .padding([2, 8])
                    .into()
            })
            .peekable();
        buttons.peek()?;
        Some(
            mouse_area(
                Row::with_children(buttons)
                    .align_y(Alignment::Center)
                    .spacing(self.settings.spacing),
            )
            .on_scroll(Message::ScrollWorkspaces)
            .into(),
        )
    }

    fn grouped_controls<'a>(
        &'a self,
        controls: &'a ControlCenter,
        open: bool,
    ) -> Element<'a, Message> {
        let layout = &self.settings.layout;
        let theme = &self.theme;
        row![hover::area(
            HoverTarget::Controls,
            button(controls.bar_indicator(!layout.contains(BarItem::Notifications)))
                .on_press(Message::OpenControlCenter)
                .style(style::bar_control(theme, open))
                .padding(style::BAR_CONTROL_PADDING),
        )]
        .extend(
            self.night_light_status
                .filter(|_| !layout.contains(BarItem::NightLight))
                .and_then(|status| night_light_view::paused(status, theme)),
        )
        .extend(
            (self.keep_awake_enabled && !layout.contains(BarItem::KeepAwake))
                .then_some(self.idle_status)
                .and_then(|status| keep_awake::indicator(status, theme)),
        )
        .align_y(Alignment::Center)
        .spacing(self.settings.spacing)
        .into()
    }
}

struct RegionView<'a> {
    controls: &'a ControlCenter,
    open_item: Option<BarItem>,
}

fn bar_button<'a>(
    hover: HoverTarget,
    icon: fonts::Icon,
    label: &'static str,
    message: Message,
    active: bool,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    hover::area(
        hover,
        button(fonts::bar_glyph(icon, label))
            .on_press(message)
            .style(style::bar_control(theme, active))
            .padding(style::BAR_CONTROL_PADDING),
    )
}

fn bluetooth_button(
    status: bluetooth::Status,
    open: bool,
    theme: &config::Theme,
) -> Element<'_, Message> {
    use bluetooth::Status;
    let icon = match status {
        Status::Off => fonts::Icon::BluetoothOff,
        Status::On => fonts::Icon::Bluetooth,
        Status::Connected(_) => fonts::Icon::BluetoothConnected,
    };
    hover::area(
        HoverTarget::Bluetooth,
        button(fonts::bar_glyph(icon, "Bluetooth"))
            .style(style::bar_control(
                theme,
                open || matches!(status, Status::Connected(_)),
            ))
            .padding(style::BAR_CONTROL_PADDING)
            .on_press(Message::OpenBluetooth),
    )
}

fn clock_ticks(show_seconds: &bool) -> impl Stream<Item = ()> + use<> {
    let period = if *show_seconds { 1 } else { 60 };
    iced::stream::channel::<()>(1, async move |mut output| {
        loop {
            let wall_time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let elapsed = Duration::new(wall_time.as_secs() % period, wall_time.subsec_nanos());
            tokio::time::sleep(Duration::from_secs(period) - elapsed).await;
            if output.send(()).await.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod snapshots;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recreates_one_panel_after_all_outputs_disappear() {
        let (mut bar, _) = Bar::new(Config::default(), Discovery::from_env(Backend::None));
        assert!(matches!(bar.update(Message::OpenPanel), Action::None));

        drop(bar.monitor_changed(1));
        let Action::OpenPanel { id: first, .. } = bar.update(Message::OpenPanel) else {
            panic!("expected the first panel");
        };
        assert!(matches!(bar.update(Message::OpenPanel), Action::None));
        assert!(bar.panel_opened(first));
        bar.resized(first, Size::new(900.0, 36.0));
        assert!(bar.window_closed(first).is_some());
        drop(bar.monitor_removed(1));
        assert_eq!(bar.panel_id(), None);
        assert_eq!(bar.panel_width, 0.0);
        assert!(matches!(bar.update(Message::OpenPanel), Action::None));

        drop(bar.monitor_changed(2));
        let Action::OpenPanel { id: pending, .. } = bar.update(Message::OpenPanel) else {
            panic!("expected a panel after an output appeared");
        };
        drop(bar.monitor_removed(2));
        assert!(!bar.panel_opened(pending));

        drop(bar.monitor_changed(3));
        let Action::OpenPanel {
            id: replacement, ..
        } = bar.update(Message::OpenPanel)
        else {
            panic!("expected a replacement for the panel lost before configure");
        };
        assert_ne!(replacement, first);
        assert_ne!(replacement, pending);
        assert!(bar.window_closed(pending).is_none());
        assert!(matches!(bar.update(Message::OpenPanel), Action::None));
        assert!(bar.panel_opened(replacement));
        assert_eq!(bar.panel_id(), Some(replacement));
    }
}
