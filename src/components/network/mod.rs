mod dbus;
mod view;

use std::{
    fmt,
    hash::{Hash, Hasher},
    sync::Arc,
};

use futures::{Stream, StreamExt, channel::mpsc, stream};
use iced::{Element, Task};
use tokio::sync::watch;

use crate::{config::Theme, ui::fonts::Icon};

pub(crate) use view::{HEIGHT, WIDTH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Down,
    Ethernet,
    Wifi,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Connectivity {
    #[default]
    Unknown,
    None,
    Portal,
    Limited,
    Internet,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) available: bool,
    kind: Kind,
    connectivity: Connectivity,
    ssid: Option<String>,
    strength: Option<u8>,
    networking_enabled: Option<bool>,
    wifi_enabled: bool,
}

impl Status {
    pub(crate) fn icon(&self) -> (Icon, &'static str) {
        if self.networking_enabled == Some(false) {
            return (Icon::NetworkOff, "Network off");
        }
        match self.kind {
            Kind::Wifi => match self.strength {
                Some(0..=32) => (Icon::WifiLow, "Wi-Fi"),
                Some(33..=66) => (Icon::WifiMedium, "Wi-Fi"),
                _ => (Icon::Wifi, "Wi-Fi"),
            },
            Kind::Ethernet => (Icon::Ethernet, "Ethernet"),
            Kind::Other => (Icon::Ethernet, "Network"),
            Kind::Down => (Icon::NetworkOff, "Offline"),
        }
    }

    pub(crate) fn detail(&self) -> String {
        if !self.available {
            return "NetworkManager unavailable".into();
        }
        if self.networking_enabled == Some(false) {
            return "Networking off".into();
        }
        let mut detail = match (self.kind, &self.ssid) {
            (Kind::Wifi, Some(ssid)) => format!("Wi-Fi · {ssid}"),
            (Kind::Wifi, None) => "Wi-Fi".into(),
            (Kind::Ethernet, _) => "Ethernet".into(),
            (Kind::Other, _) => "Network connected".into(),
            (Kind::Down, _) if self.wifi_enabled => "Disconnected".into(),
            (Kind::Down, _) => "Disconnected · Wi-Fi off".into(),
        };
        if let Some(strength) = self.strength {
            detail.push_str(&format!(" · {strength}%"));
        }
        if self.kind != Kind::Down {
            detail.push_str(match self.connectivity {
                Connectivity::Internet => " · Internet",
                Connectivity::None => " · No Internet",
                Connectivity::Portal => " · Sign-in required",
                Connectivity::Limited => " · Limited connectivity",
                Connectivity::Unknown => "",
            });
        }
        detail
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Id(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Security {
    Open,
    Psk,
    Transition,
    Sae,
    Other,
}

impl Security {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Psk => "WPA Personal",
            Self::Transition => "WPA2/WPA3 Personal",
            Self::Sae => "WPA3 Personal",
            Self::Other => "Other security",
        }
    }

    fn new_key_management(self) -> Option<&'static str> {
        match self {
            Self::Psk => Some("wpa-psk"),
            Self::Transition | Self::Sae => Some("sae"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Adapter {
    id: Id,
    name: String,
    active_connection: Option<Id>,
    active_ap: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AccessPoint {
    id: Id,
    ssid: Vec<u8>,
    strength: u8,
    security: Security,
    profile: Option<Id>,
}

impl AccessPoint {
    fn label(&self) -> String {
        display_text(&String::from_utf8_lossy(&self.ssid), 32)
    }

    fn same_target(&self, other: &Self) -> bool {
        self.id == other.id && self.ssid == other.ssid && self.security == other.security
    }
}

fn display_text(label: &str, limit: usize) -> String {
    // Keep device advertisements from inserting line breaks or directional
    // overrides in a control that asks the user to choose a network.
    label
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(limit)
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    status: Status,
    owner: Option<String>,
    wifi_hardware: bool,
    adapters: Vec<Adapter>,
    networks_for: Option<Id>,
    networks: Vec<AccessPoint>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Monitor {
    opened: bool,
    adapter: Option<Id>,
    revision: u64,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<watch::Sender<Monitor>>);

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    fn new() -> Self {
        Self(Arc::new(watch::channel(Monitor::default()).0))
    }

    fn refresh(&self) {
        self.0
            .send_modify(|monitor| monitor.revision = monitor.revision.wrapping_add(1));
    }

    fn set_panel(&self, opened: bool, adapter: Option<Id>) {
        self.0.send_if_modified(|monitor| {
            if (monitor.opened, &monitor.adapter) == (opened, &adapter) {
                return false;
            }
            monitor.opened = opened;
            monitor.adapter = adapter;
            true
        });
    }

    pub(crate) fn stream(&self) -> impl Stream<Item = Snapshot> + use<> {
        let monitor = self.0.subscribe();
        let (sender, receiver) = mpsc::channel(2);
        let runner = stream::once(dbus::observe(monitor, sender));
        stream::select(receiver, runner.filter_map(|()| async { None }))
    }
}

#[derive(Clone)]
pub(crate) struct Secret(String);

impl Secret {
    fn new(input: String) -> Self {
        Self(input)
    }

    fn valid_for(&self, security: Security) -> bool {
        let bytes = self.0.as_bytes();
        (match security {
            Security::Psk => {
                (8..=63).contains(&bytes.len()) && self.0.is_ascii()
                    || bytes.len() == 64 && bytes.iter().all(u8::is_ascii_hexdigit)
            }
            Security::Transition | Security::Sae => (1..=63).contains(&bytes.len()),
            _ => false,
        }) && !self.0.chars().any(char::is_control)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Target {
    owner: String,
    adapter: Id,
}

#[derive(Clone, Debug)]
pub(crate) enum Message {
    ChooseAdapter(Id),
    SetWifiPower { owner: String, enabled: bool },
    SetNetworkingPower { owner: String, enabled: bool },
    Scan(Target),
    Disconnect(Target, Id),
    Choose(Target, AccessPoint),
    Password(u64, Secret),
    Join(u64),
    CancelJoin(u64),
    Finished(u64, Result<(), &'static str>),
}

enum Operation {
    Power(bool),
    NetworkingPower(bool),
    Scan(Id),
    Disconnect(Id, Id),
    Join {
        adapter: Id,
        point: AccessPoint,
        password: Option<Secret>,
    },
}

struct Prompt {
    revision: u64,
    adapter: Target,
    target: AccessPoint,
    password: Secret,
}

pub(crate) struct Panel {
    pub(crate) service: Service,
    snapshot: Snapshot,
    preferred_adapter: Option<Id>,
    prompt: Option<Prompt>,
    error: Option<&'static str>,
    pending: bool,
    revision: u64,
}

impl Panel {
    pub(crate) fn new() -> Self {
        Self {
            service: Service::new(),
            snapshot: Snapshot::default(),
            preferred_adapter: None,
            prompt: None,
            error: None,
            pending: false,
            revision: 0,
        }
    }

    pub(crate) fn status(&self) -> &Status {
        &self.snapshot.status
    }

    pub(crate) fn networking_power(&self) -> Option<(bool, Option<Message>)> {
        let owner = self.snapshot.owner.as_ref()?;
        let enabled = self.status().networking_enabled?;
        let action = (!self.pending).then(|| Message::SetNetworkingPower {
            owner: owner.clone(),
            enabled: !enabled,
        });
        Some((enabled, action))
    }

    pub(crate) fn status_changed(&mut self, update: Snapshot) {
        let same_owner = self.snapshot.owner == update.owner;
        self.snapshot = update;
        if !same_owner || !self.status().wifi_enabled {
            self.prompt = None;
        }
        if self.prompt.as_ref().is_some_and(|prompt| {
            !self.current_target(&prompt.adapter)
                || self.snapshot.networks_for.as_ref() != Some(&prompt.adapter.adapter)
                || !self
                    .snapshot
                    .networks
                    .iter()
                    .any(|point| point.same_target(&prompt.target))
        }) {
            self.prompt = None;
        }
    }

    pub(crate) fn opened(&mut self) {
        self.error = None;
        self.service.set_panel(true, self.preferred_adapter.clone());
    }

    pub(crate) fn closed(&mut self) {
        self.prompt = None;
        self.error = None;
        self.service.set_panel(false, None);
    }

    fn adapter(&self) -> Option<&Adapter> {
        self.preferred_adapter
            .as_ref()
            .and_then(|id| {
                self.snapshot
                    .adapters
                    .iter()
                    .find(|adapter| adapter.id == *id)
            })
            .or_else(|| {
                self.snapshot
                    .adapters
                    .iter()
                    .find(|adapter| adapter.active_connection.is_some())
            })
            .or_else(|| self.snapshot.adapters.first())
    }

    fn current_target(&self, target: &Target) -> bool {
        self.snapshot.owner.as_ref() == Some(&target.owner)
            && self
                .adapter()
                .is_some_and(|adapter| adapter.id == target.adapter)
    }

    pub(crate) fn update(&mut self, message: Message) -> Task<Message> {
        if let Message::Finished(revision, result) = message {
            if revision == self.revision {
                self.pending = false;
                self.error = result.err();
                self.service.refresh();
            }
            return Task::none();
        }

        let operation = match message {
            Message::ChooseAdapter(id)
                if self
                    .snapshot
                    .adapters
                    .iter()
                    .any(|adapter| adapter.id == id) =>
            {
                self.preferred_adapter = Some(id.clone());
                self.prompt = None;
                self.error = None;
                self.service.set_panel(true, Some(id));
                return Task::none();
            }
            Message::Password(revision, password) => {
                if let Some(prompt) = &mut self.prompt
                    && prompt.revision == revision
                    && password.0.len() <= 64
                {
                    prompt.password = password;
                }
                return Task::none();
            }
            Message::CancelJoin(revision)
                if self
                    .prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.revision == revision) =>
            {
                self.prompt = None;
                self.error = None;
                return Task::none();
            }
            _ if self.pending => return Task::none(),
            Message::SetNetworkingPower { owner, enabled }
                if self.snapshot.owner.as_ref() == Some(&owner)
                    && self.status().networking_enabled == Some(!enabled) =>
            {
                self.prompt = None;
                Operation::NetworkingPower(enabled)
            }
            Message::SetWifiPower { owner, enabled }
                if self.snapshot.owner.as_ref() == Some(&owner)
                    && self.snapshot.wifi_hardware
                    && !self.snapshot.adapters.is_empty()
                    && self.status().wifi_enabled != enabled =>
            {
                self.prompt = None;
                Operation::Power(enabled)
            }
            Message::Scan(target) if self.status().wifi_enabled && self.current_target(&target) => {
                Operation::Scan(target.adapter)
            }
            Message::Disconnect(target, connection)
                if self.current_target(&target)
                    && self
                        .adapter()
                        .and_then(|adapter| adapter.active_connection.as_ref())
                        == Some(&connection) =>
            {
                Operation::Disconnect(target.adapter, connection)
            }
            Message::Choose(target, point) if self.current_target(&target) => {
                let Some(adapter) = self.adapter() else {
                    return Task::none();
                };
                if self.snapshot.networks_for.as_ref() != Some(&adapter.id)
                    || adapter.active_ap.as_ref() == Some(&point.id)
                    || !self.snapshot.networks.iter().any(|current| {
                        current.same_target(&point) && current.profile == point.profile
                    })
                {
                    return Task::none();
                }
                if point.profile.is_some() || point.security == Security::Open {
                    Operation::Join {
                        adapter: target.adapter,
                        point,
                        password: None,
                    }
                } else if point.security.new_key_management().is_some() {
                    self.revision = self.revision.wrapping_add(1);
                    self.prompt = Some(Prompt {
                        revision: self.revision,
                        adapter: target,
                        target: point,
                        password: Secret::new(String::new()),
                    });
                    self.error = None;
                    return iced::widget::operation::focus(view::PASSWORD_FIELD);
                } else {
                    return Task::none();
                }
            }
            Message::Join(revision)
                if self
                    .prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.revision == revision) =>
            {
                let Some(prompt) = self.prompt.take() else {
                    return Task::none();
                };
                if !prompt.password.valid_for(prompt.target.security) {
                    self.prompt = Some(prompt);
                    self.error = Some("Enter a valid Wi-Fi password.");
                    return Task::none();
                }
                if !self.current_target(&prompt.adapter)
                    || self.snapshot.networks_for.as_ref() != Some(&prompt.adapter.adapter)
                {
                    return Task::none();
                }
                Operation::Join {
                    adapter: prompt.adapter.adapter,
                    point: prompt.target,
                    password: Some(prompt.password),
                }
            }
            _ => return Task::none(),
        };
        let Some(owner) = self.snapshot.owner.clone() else {
            return Task::none();
        };
        self.error = None;
        self.pending = true;
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        Task::perform(dbus::operate(owner, operation), move |result| {
            Message::Finished(revision, result)
        })
    }

    pub(crate) fn view<'a>(&'a self, theme: &'a Theme) -> Element<'a, Message> {
        view::view(self, theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networking_switch_works_without_wifi_and_checks_the_service_owner() {
        let mut panel = Panel::new();
        panel.status_changed(Snapshot {
            status: Status {
                available: true,
                networking_enabled: Some(false),
                ..Status::default()
            },
            owner: Some(":1.10".into()),
            ..Snapshot::default()
        });
        assert!(matches!(panel.status().icon().0, Icon::NetworkOff));
        drop(panel.update(Message::SetNetworkingPower {
            owner: ":1.9".into(),
            enabled: true,
        }));
        assert!(!panel.pending);
        let (enabled, action) = panel.networking_power().unwrap();
        assert!(!enabled);
        drop(panel.update(action.unwrap()));
        assert!(panel.pending);
        assert!(panel.networking_power().unwrap().1.is_none());
    }

    #[test]
    fn stale_radio_and_adapter_actions_do_not_operate_on_the_new_status() {
        let mut panel = Panel::new();
        let id = Id("/org/freedesktop/NetworkManager/Devices/2".into());
        let connection = Id("/org/freedesktop/NetworkManager/ActiveConnection/2".into());
        let owner = ":1.7".to_owned();
        panel.status_changed(Snapshot {
            status: Status {
                available: true,
                wifi_enabled: true,
                ..Status::default()
            },
            owner: Some(owner.clone()),
            wifi_hardware: true,
            adapters: vec![Adapter {
                id: id.clone(),
                name: "wlan1".into(),
                active_connection: Some(connection),
                active_ap: None,
            }],
            ..Snapshot::default()
        });
        let previous = Target {
            owner: owner.clone(),
            adapter: Id("/org/freedesktop/NetworkManager/Devices/1".into()),
        };
        let stale_owner = Target {
            owner: ":1.6".into(),
            adapter: id.clone(),
        };
        let current = Target {
            owner: owner.clone(),
            adapter: id,
        };
        drop(panel.update(Message::Scan(previous)));
        drop(panel.update(Message::Scan(stale_owner)));
        drop(panel.update(Message::Disconnect(
            current,
            Id("/org/freedesktop/NetworkManager/ActiveConnection/1".into()),
        )));
        drop(panel.update(Message::SetWifiPower {
            owner,
            enabled: true,
        }));
        assert!(!panel.pending);
    }
}
