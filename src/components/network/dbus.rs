use std::{collections::HashMap, num::NonZeroUsize, time::Duration};

use futures::{FutureExt, SinkExt, StreamExt, channel::mpsc, stream};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{
    Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant, connection,
    fdo::DBusProxy,
    message::Type,
    names::{BusName, OwnedUniqueName},
    proxy,
};

use super::{
    AccessPoint, Adapter, Connectivity, Id, Kind, Monitor, Operation, Security, Snapshot, Status,
    display_text,
};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIFI: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const WLAN_SETTING: &str = "802-11-wireless";
const SECURITY_SETTING: &str = "802-11-wireless-security";
const TIMEOUT: Duration = Duration::from_secs(4);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REPLY: usize = 128 * 1024;
const MAX_DEVICES: usize = 24;
const MAX_APS: usize = 64;
const MAX_PROFILES: usize = 48;
const DEVICE_WIFI: u32 = 2;

type Properties = HashMap<String, OwnedVariant>;
type Settings = HashMap<String, Properties>;

fn read<T: for<'a> TryFrom<&'a OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?).ok()
}

fn owned<T: TryFrom<OwnedVariant>>(properties: &mut Properties, name: &str) -> Option<T> {
    T::try_from(properties.remove(name)?).ok()
}

fn nested_path(path: OwnedObjectPath, prefix: &str) -> Option<Id> {
    let suffix = path.as_str().strip_prefix(prefix)?;
    (!suffix.is_empty() && suffix.len() <= 20 && suffix.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| Id(path.to_string()))
}

fn device(path: OwnedObjectPath) -> Option<Id> {
    nested_path(path, "/org/freedesktop/NetworkManager/Devices/")
}

fn ap(path: OwnedObjectPath) -> Option<Id> {
    nested_path(path, "/org/freedesktop/NetworkManager/AccessPoint/")
}

fn profile(path: OwnedObjectPath) -> Option<Id> {
    nested_path(path, "/org/freedesktop/NetworkManager/Settings/")
}

fn active(path: OwnedObjectPath) -> Option<Id> {
    nested_path(path, "/org/freedesktop/NetworkManager/ActiveConnection/")
}

fn path(id: Id) -> zbus::Result<OwnedObjectPath> {
    OwnedObjectPath::try_from(id.0)
}

async fn owner(bus: &Connection) -> Result<Option<OwnedUniqueName>, zbus::fdo::Error> {
    let dbus = DBusProxy::new(bus).await?;
    match dbus
        .get_name_owner(BusName::try_from(SERVICE).expect("valid service name"))
        .await
    {
        Ok(name) => Ok(Some(name)),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn object<'a>(
    bus: &Connection,
    owner: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<proxy::Proxy<'a>> {
    proxy::Builder::new(bus)
        .destination(owner.to_owned())
        .path(path.to_owned())
        .interface(interface.to_owned())
        .cache_properties(proxy::CacheProperties::No)
        .build()
        .await
}

async fn properties(
    bus: &Connection,
    owner: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<Properties> {
    let proxy = object(bus, owner, path, PROPERTIES).await?;
    let reply = proxy.call_method("GetAll", &(interface,)).await?;
    if reply.body().len() > MAX_REPLY {
        return Err(zbus::Error::Failure(
            "NetworkManager property reply was too large".into(),
        ));
    }
    reply.body().deserialize()
}

fn security(flags: u32, wpa: u32, rsn: u32) -> Security {
    const PRIVATE: u32 = 1;
    const PSK: u32 = 0x0100;
    const SAE: u32 = 0x0400;
    match ((wpa | rsn) & PSK != 0, rsn & SAE != 0) {
        // Open requires that all advertised security flags are empty. A
        // private or unsupported network must never be activated as open.
        _ if flags & PRIVATE == 0 && wpa == 0 && rsn == 0 => Security::Open,
        (true, true) => Security::Transition,
        (true, false) => Security::Psk,
        (false, true) => Security::Sae,
        _ => Security::Other,
    }
}

async fn access_point(
    bus: &Connection,
    owner: &str,
    id: Id,
) -> Option<(AccessPoint, Option<String>)> {
    let mut fields = properties(bus, owner, &id.0, AP).await.ok()?;
    let ssid: Vec<u8> = owned(&mut fields, "Ssid")?;
    if ssid.is_empty() || ssid.len() > 32 || read::<u32>(&fields, "Mode")? != 2 {
        return None;
    }
    let strength = read::<u8>(&fields, "Strength").unwrap_or(0).min(100);
    let security = security(
        read(&fields, "Flags")?,
        read(&fields, "WpaFlags")?,
        read(&fields, "RsnFlags")?,
    );
    let bssid = owned::<String>(&mut fields, "HwAddress").filter(|address| address.len() == 17);
    Some((
        AccessPoint {
            id,
            ssid,
            strength,
            security,
            profile: None,
        },
        bssid,
    ))
}

struct SavedProfile {
    id: Id,
    ssid: Vec<u8>,
    key: Option<String>,
    bssid: Option<Vec<u8>>,
}

impl SavedProfile {
    fn matches(&self, point: &AccessPoint, bssid: Option<&str>) -> bool {
        let matches_security = matches!(
            (point.security, self.key.as_deref()),
            (Security::Open, None)
                | (Security::Psk | Security::Transition, Some("wpa-psk"))
                | (Security::Sae | Security::Transition, Some("sae"))
        );
        self.ssid == point.ssid
            && matches_security
            && self
                .bssid
                .as_ref()
                .is_none_or(|expected| bssid.and_then(decode_bssid).as_ref() == Some(expected))
    }
}

fn decode_bssid(input: &str) -> Option<Vec<u8>> {
    let bytes: Vec<_> = input
        .split(':')
        .map(|field| {
            (field.len() == 2)
                .then(|| u8::from_str_radix(field, 16).ok())
                .flatten()
        })
        .collect::<Option<_>>()?;
    (bytes.len() == 6).then_some(bytes)
}

async fn get_profile(bus: &Connection, owner: &str, id: Id) -> Option<SavedProfile> {
    let proxy = object(bus, owner, &id.0, PROFILE).await.ok()?;
    let reply = proxy.call_method("GetSettings", &()).await.ok()?;
    if reply.body().len() > MAX_REPLY {
        return None;
    }
    // GetSettings omits secrets. Cubicle never reads or writes saved keys.
    let mut settings: Settings = reply.body().deserialize().ok()?;
    let mut wlan = settings.remove(WLAN_SETTING)?;
    let ssid: Vec<u8> = owned(&mut wlan, "ssid")?;
    if ssid.is_empty() || ssid.len() > 32 {
        return None;
    }
    let bssid = wlan
        .remove("bssid")
        .map(Vec::<u8>::try_from)
        .transpose()
        .ok()?;
    let key = match settings.remove(SECURITY_SETTING) {
        Some(mut setting) => Some(owned::<String>(&mut setting, "key-mgmt")?),
        None => None,
    };
    Some(SavedProfile {
        id,
        ssid,
        key,
        bssid,
    })
}

async fn available_devices(
    bus: &Connection,
    owner: &str,
    devices: Vec<OwnedObjectPath>,
) -> Vec<Adapter> {
    let mut adapters: Vec<_> =
        stream::iter(devices.into_iter().take(MAX_DEVICES).filter_map(device))
            .map(|id| async move {
                let mut fields = properties(bus, owner, &id.0, DEVICE).await.ok()?;
                if read::<u32>(&fields, "DeviceType")? != DEVICE_WIFI
                    || !read::<bool>(&fields, "Managed")?
                {
                    return None;
                }
                let name = display_text(&owned::<String>(&mut fields, "Interface")?, 24);
                let active_connection = owned(&mut fields, "ActiveConnection").and_then(active);
                let active_ap = match active_connection {
                    Some(_) => properties(bus, owner, &id.0, WIFI)
                        .await
                        .ok()
                        .and_then(|mut fields| owned(&mut fields, "ActiveAccessPoint"))
                        .and_then(ap),
                    None => None,
                };
                Some(Adapter {
                    id,
                    name,
                    active_connection,
                    active_ap,
                })
            })
            .buffer_unordered(8)
            .filter_map(|item| async { item })
            .collect()
            .await;
    adapters.sort_unstable_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    adapters
}

async fn access_point_ids(
    bus: &Connection,
    owner: &str,
    adapter: &Id,
) -> zbus::Result<Vec<OwnedObjectPath>> {
    let device = object(bus, owner, &adapter.0, WIFI).await?;
    let reply = device.call_method("GetAccessPoints", &()).await?;
    if reply.body().len() > MAX_REPLY {
        return Err(zbus::Error::Failure(
            "NetworkManager access point list was too large".into(),
        ));
    }
    reply.body().deserialize()
}

async fn nearby(bus: &Connection, owner: &str, adapter: &Adapter) -> Vec<AccessPoint> {
    let Ok(ids) = access_point_ids(bus, owner, &adapter.id).await else {
        return Vec::new();
    };
    let profiles = async {
        properties(bus, owner, &adapter.id.0, DEVICE)
            .await
            .ok()
            .and_then(|mut fields| {
                owned::<Vec<OwnedObjectPath>>(&mut fields, "AvailableConnections")
            })
            .unwrap_or_default()
    };
    let points = stream::iter(
        adapter.active_ap.iter().cloned().chain(
            ids.into_iter()
                .take(MAX_APS)
                .filter_map(ap)
                .filter(|id| Some(id) != adapter.active_ap.as_ref()),
        ),
    )
    .map(|id| access_point(bus, owner, id))
    .buffer_unordered(8)
    .filter_map(|item| async { item })
    .collect::<Vec<_>>();
    let (points, profiles) = tokio::join!(points, profiles);
    let profiles: Vec<_> =
        stream::iter(profiles.into_iter().take(MAX_PROFILES).filter_map(profile))
            .map(|id| get_profile(bus, owner, id))
            .buffer_unordered(8)
            .filter_map(|item| async { item })
            .collect()
            .await;
    let mut points: Vec<_> = points
        .into_iter()
        .map(|(mut point, bssid)| {
            point.profile = profiles
                .iter()
                .filter(|profile| profile.matches(&point, bssid.as_deref()))
                .map(|profile| &profile.id)
                .min()
                .cloned();
            point
        })
        .collect();
    points.sort_unstable_by(|a, b| {
        let priority = |point: &AccessPoint| {
            (
                Some(&point.id) == adapter.active_ap.as_ref(),
                point.profile.is_some(),
                point.strength,
            )
        };
        priority(b).cmp(&priority(a)).then(a.id.cmp(&b.id))
    });
    // The order above preserves the active AP, then usable saved profiles,
    // when several access points advertise the same raw SSID and security.
    let mut seen = std::collections::BTreeSet::new();
    points.retain(|point| seen.insert((point.ssid.clone(), point.security)));
    points
}

async fn snapshot(bus: &Connection, owner: &str, monitor: &Monitor) -> zbus::Result<Snapshot> {
    let mut root = properties(bus, owner, ROOT, SERVICE).await?;
    let mut status = Status {
        available: true,
        networking_enabled: read(&root, "NetworkingEnabled"),
        wifi_enabled: read(&root, "WirelessEnabled").unwrap_or(false),
        connectivity: match read(&root, "Connectivity") {
            Some(1_u32) => Connectivity::None,
            Some(2) => Connectivity::Portal,
            Some(3) => Connectivity::Limited,
            Some(4) => Connectivity::Internet,
            _ => Connectivity::Unknown,
        },
        ..Status::default()
    };
    let wifi_hardware = read(&root, "WirelessHardwareEnabled").unwrap_or(false);
    let active = owned(&mut root, "PrimaryConnection").and_then(active);
    status.kind = if active.is_some() {
        match owned::<String>(&mut root, "PrimaryConnectionType").as_deref() {
            Some("802-3-ethernet") => Kind::Ethernet,
            Some(WLAN_SETTING) => Kind::Wifi,
            _ => Kind::Other,
        }
    } else {
        Kind::Down
    };
    let adapters =
        available_devices(bus, owner, owned(&mut root, "Devices").unwrap_or_default()).await;
    let active_wifi = adapters.iter().find(|adapter| {
        adapter.active_ap.is_some() && (active.is_none() || adapter.active_connection == active)
    });
    if status.kind == Kind::Down
        && (active_wifi.is_some()
            || read::<u32>(&root, "State").is_some_and(|state| (50..=70).contains(&state)))
    {
        status.kind = if active_wifi.is_some() {
            Kind::Wifi
        } else {
            Kind::Other
        };
    }
    if status.kind == Kind::Wifi
        && let Some(adapter) = active_wifi
        && let Some(ap) = &adapter.active_ap
        && let Some((point, _)) = access_point(bus, owner, ap.clone()).await
    {
        status.ssid = Some(point.label());
        status.strength = Some(point.strength);
    }
    let selected = monitor
        .opened
        .then(|| {
            monitor
                .adapter
                .as_ref()
                .and_then(|id| adapters.iter().find(|adapter| &adapter.id == id))
                .or_else(|| {
                    adapters
                        .iter()
                        .find(|adapter| adapter.active_connection.is_some())
                })
                .or_else(|| adapters.first())
        })
        .flatten();
    let (networks, networks_for) = match selected {
        Some(adapter) if status.wifi_enabled => {
            (nearby(bus, owner, adapter).await, Some(adapter.id.clone()))
        }
        _ => (Vec::new(), None),
    };
    Ok(Snapshot {
        status,
        owner: Some(owner.to_owned()),
        wifi_hardware,
        adapters,
        networks_for,
        networks,
    })
}

pub(super) async fn observe(
    mut monitor: watch::Receiver<Monitor>,
    mut output: mpsc::Sender<Snapshot>,
) {
    let mut previous = Snapshot::default();
    loop {
        let result = timeout(
            TIMEOUT,
            connection::Builder::system()
                .method_timeout(TIMEOUT)
                .build(),
        )
        .await;
        if let Ok(Ok(bus)) = result {
            observe_bus(&bus, &mut monitor, &mut output, &mut previous).await;
        }
        if previous != Snapshot::default() {
            previous = Snapshot::default();
            if output.send(previous.clone()).await.is_err() {
                break;
            }
        }
        tokio::select! {
            changed = monitor.changed() => {
                if changed.is_err() { break; }
            }
            _ = sleep(Duration::from_secs(5)) => {}
        }
    }
}

async fn observe_bus(
    bus: &Connection,
    monitor: &mut watch::Receiver<Monitor>,
    output: &mut mpsc::Sender<Snapshot>,
    previous: &mut Snapshot,
) {
    let Ok(Ok((mut signals, mut owner_changes))) = timeout(TIMEOUT, matches(bus)).await else {
        return;
    };
    loop {
        let scope = monitor.borrow_and_update().clone();
        let snapshot = timeout(TIMEOUT, async {
            let Some(owner) = owner(bus).await? else {
                return Ok(Snapshot::default());
            };
            snapshot(bus, owner.as_str(), &scope).await
        })
        .await;
        // Omit outdated panel inventories if the selected device changed
        // while a refresh was in flight.
        if monitor.has_changed().unwrap_or(false) {
            continue;
        }
        let failed = !matches!(snapshot, Ok(Ok(_)));
        let next = snapshot.ok().and_then(Result::ok).unwrap_or_default();
        if *previous != next {
            *previous = next;
            if output.send(previous.clone()).await.is_err() {
                return;
            }
        }
        let retry = sleep(Duration::from_secs(5));
        tokio::pin!(retry);
        let signal = loop {
            tokio::select! {
                changed = monitor.changed() => {
                    if changed.is_err() { return; }
                    break false;
                }
                signal = owner_changes.next() => {
                    if !matches!(signal, Some(Ok(_))) { return; }
                    break true;
                }
                signal = signals.next() => {
                    let Some(Ok(signal)) = signal else { return };
                    if relevant_signal(&signal, previous, scope.opened) {
                        break true;
                    }
                }
                _ = &mut retry, if failed => break false,
            }
        };
        if signal {
            sleep(Duration::from_millis(120)).await;
            // Drain a bounded burst before taking a new consistent snapshot.
            for _ in 0..32 {
                match signals.next().now_or_never() {
                    Some(Some(Ok(_))) => {}
                    None => break,
                    _ => return,
                }
            }
        }
    }
}

fn relevant_signal(signal: &zbus::Message, previous: &Snapshot, opened: bool) -> bool {
    let header = signal.header();
    if header
        .sender()
        .is_none_or(|sender| Some(sender.as_str()) != previous.owner.as_deref())
    {
        return false;
    }
    let Some(path) = header.path() else {
        return false;
    };
    let path = path.as_str();
    if path == ROOT || opened {
        return true;
    }
    // Off-panel, only the primary route, adapter identity and active AP
    // can change what the bar displays. Ignore background AP RSSI churn.
    previous.adapters.iter().any(|adapter| {
        adapter.id.0 == path || adapter.active_ap.as_ref().is_some_and(|ap| ap.0 == path)
    })
}

async fn matches(bus: &Connection) -> zbus::Result<(MessageStream, MessageStream)> {
    let signals = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVICE)
        .path_namespace(ROOT)
        .build()?;
    let owner = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")
        .path("/org/freedesktop/DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg(0, SERVICE)
        .build()?;
    Ok((
        MessageStream::for_match_rule(signals, bus, NonZeroUsize::new(64)).await?,
        MessageStream::for_match_rule(owner, bus, NonZeroUsize::new(8)).await?,
    ))
}

const CHANGED: &str = "The selected connection changed. Try again.";
const UNAVAILABLE: &str = "NetworkManager unavailable.";

pub(super) async fn operate(
    expected_owner: String,
    operation: Operation,
) -> Result<(), &'static str> {
    let bus = timeout(
        TIMEOUT,
        connection::Builder::system()
            .method_timeout(MUTATION_TIMEOUT)
            .build(),
    )
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?;
    operate_on(&bus, expected_owner, operation).await
}

async fn operate_on(
    bus: &Connection,
    expected_owner: String,
    operation: Operation,
) -> Result<(), &'static str> {
    let owner = timeout(TIMEOUT, owner(bus))
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)?;
    if owner.as_str() != expected_owner {
        return Err(CHANGED);
    }
    let manager = object(bus, owner.as_str(), ROOT, SERVICE)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let request =
        async {
            match operation {
            Operation::NetworkingPower(enabled) => manager
                .call::<_, _, ()>("Enable", &(enabled,))
                .await
                .map_err(|_| "Could not change networking. Check NetworkManager permissions."),
            Operation::Power(enabled) => manager
                .set_property("WirelessEnabled", enabled)
                .await
                .map_err(
                    |_| "Could not change Wi-Fi power. Check the hardware switch and permissions.",
                ),
            Operation::Scan(id) => {
                validate_device(bus, owner.as_str(), &id).await?;
                let wifi = object(bus, owner.as_str(), &id.0, WIFI)
                    .await
                    .map_err(|_| CHANGED)?;
                wifi.call::<_, _, ()>("RequestScan", &(HashMap::<&str, Variant<'_>>::new(),))
                    .await
                    .map_err(|_| "Could not scan. Wait a moment and try again.")
            }
            Operation::Disconnect(id, connection) => {
                let mut fields = validate_device(bus, owner.as_str(), &id).await?;
                if owned(&mut fields, "ActiveConnection")
                    .and_then(active)
                    .as_ref()
                    != Some(&connection)
                {
                    return Err(CHANGED);
                }
                let device = object(bus, owner.as_str(), &id.0, DEVICE)
                    .await
                    .map_err(|_| CHANGED)?;
                device.call::<_, _, ()>("Disconnect", &()).await
                    .map_err(|_| "Could not disconnect the selected Wi-Fi connection.")
            }
            Operation::Join {
                adapter,
                point,
                password,
            } => join(bus, owner.as_str(), &manager, adapter, point, password).await,
        }
        };
    timeout(MUTATION_TIMEOUT, request)
        .await
        .map_err(|_| "Network operation timed out.")?
}

async fn validate_device(
    bus: &Connection,
    owner: &str,
    id: &Id,
) -> Result<Properties, &'static str> {
    let fields = properties(bus, owner, &id.0, DEVICE)
        .await
        .map_err(|_| CHANGED)?;
    if read::<u32>(&fields, "DeviceType") != Some(DEVICE_WIFI)
        || read::<bool>(&fields, "Managed") != Some(true)
    {
        return Err(CHANGED);
    }
    Ok(fields)
}

async fn join(
    bus: &Connection,
    owner: &str,
    manager: &proxy::Proxy<'_>,
    adapter: Id,
    point: AccessPoint,
    password: Option<super::Secret>,
) -> Result<(), &'static str> {
    let mut fields = validate_device(bus, owner, &adapter).await?;
    let ids = access_point_ids(bus, owner, &adapter)
        .await
        .map_err(|_| CHANGED)?;
    if !ids.into_iter().filter_map(ap).any(|id| id == point.id) {
        return Err(CHANGED);
    }
    let (fresh, bssid) = access_point(bus, owner, point.id.clone())
        .await
        .ok_or(CHANGED)?;
    if !fresh.same_target(&point) {
        return Err(CHANGED);
    }
    let device = path(adapter).map_err(|_| CHANGED)?;
    let access_point = path(point.id.clone()).map_err(|_| CHANGED)?;
    if let Some(profile) = point.profile.clone() {
        let ids =
            owned::<Vec<OwnedObjectPath>>(&mut fields, "AvailableConnections").unwrap_or_default();
        if !ids
            .into_iter()
            .filter_map(self::profile)
            .any(|id| id == profile)
            || get_profile(bus, owner, profile.clone())
                .await
                .is_none_or(|candidate| !candidate.matches(&point, bssid.as_deref()))
        {
            return Err(CHANGED);
        }
        let connection = manager
            .call::<_, _, OwnedObjectPath>(
                "ActivateConnection",
                &(path(profile).map_err(|_| CHANGED)?, device, access_point),
            )
            .await
            .map_err(|_| "Could not activate the saved Wi-Fi connection.")?;
        return wait_for_activation(bus, owner, connection).await;
    }
    let ssid_label = point.label();
    let settings = new_settings(&point, &ssid_label, password.as_ref())?;
    let options = HashMap::from([("persist", Variant::from("volatile"))]);
    // AddAndActivateConnection defaults to saving to disk. Never fall back
    // to that call if temporary profiles are unsupported.
    let (_, connection, _) = manager
        .call::<_, _, (OwnedObjectPath, OwnedObjectPath, Properties)>(
            "AddAndActivateConnection2",
            &(settings, device, access_point, options),
        )
        .await
        .map_err(|_| "Could not connect. Check the password and NetworkManager permissions.")?;
    // The password is no longer needed once the activation request has been sent.
    drop(password);
    wait_for_activation(bus, owner, connection).await
}

async fn wait_for_activation(
    bus: &Connection,
    owner: &str,
    connection: OwnedObjectPath,
) -> Result<(), &'static str> {
    const FAILED: &str = "Wi-Fi connection failed. Check the password and try again.";
    let connection = active(connection).ok_or(FAILED)?;
    let active = object(bus, owner, &connection.0, ACTIVE)
        .await
        .map_err(|_| FAILED)?;
    let mut changes = active
        .receive_signal("StateChanged")
        .await
        .map_err(|_| FAILED)?;
    let mut state: u32 = active.get_property("State").await.map_err(|_| FAILED)?;
    loop {
        match state {
            2 => return Ok(()),
            3 | 4 => return Err(FAILED),
            _ => {}
        }
        let signal = changes.next().await.ok_or(FAILED)?;
        let (next, _) = signal
            .body()
            .deserialize::<(u32, u32)>()
            .map_err(|_| FAILED)?;
        state = next;
    }
}

fn new_settings<'a>(
    point: &AccessPoint,
    label: &'a str,
    password: Option<&'a super::Secret>,
) -> Result<HashMap<&'static str, HashMap<&'static str, Variant<'a>>>, &'static str> {
    let mut settings = HashMap::from([
        (
            "connection",
            HashMap::from([
                (
                    "id",
                    Variant::from(if label.is_empty() { "Wi-Fi" } else { label }),
                ),
                ("type", Variant::from(WLAN_SETTING)),
                ("autoconnect", Variant::from(false)),
            ]),
        ),
        (
            WLAN_SETTING,
            HashMap::from([
                ("ssid", Variant::from(point.ssid.clone())),
                ("mode", Variant::from("infrastructure")),
            ]),
        ),
    ]);
    if point.security != Security::Open {
        let key_mode = point
            .security
            .new_key_management()
            .ok_or("This Wi-Fi security type is unavailable.")?;
        let password = password
            .filter(|secret| secret.valid_for(point.security))
            .ok_or("Enter a valid Wi-Fi password.")?;
        settings.insert(
            SECURITY_SETTING,
            HashMap::from([
                ("key-mgmt", Variant::from(key_mode)),
                ("psk", Variant::from(password.0.as_str())),
            ]),
        );
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::network::Secret;

    fn point(security: Security) -> AccessPoint {
        AccessPoint {
            id: Id(format!("{ROOT}/AccessPoint/1")),
            ssid: vec![b'A', 0xff],
            strength: 58,
            security,
            profile: None,
        }
    }

    #[test]
    fn recognizes_personal_and_refuses_to_treat_other_security_as_open() {
        assert_eq!(security(0, 0, 0), Security::Open);
        assert_eq!(security(1, 0, 0), Security::Other);
        assert_eq!(security(0, 0, 0x0200), Security::Other);
        assert_eq!(security(1, 0, 0x0800), Security::Other);
        assert_eq!(security(1, 0x0100, 0), Security::Psk);
        assert_eq!(security(1, 0, 0x0400), Security::Sae);
        assert_eq!(security(1, 0, 0x0500), Security::Transition);
    }

    #[test]
    fn saved_profiles_match_raw_ssid_security_and_pinned_bssid() {
        let mut profile = SavedProfile {
            id: Id(format!("{ROOT}/Settings/1")),
            ssid: vec![b'A', 0xff],
            key: Some("wpa-psk".into()),
            bssid: decode_bssid("00:01:02:03:04:05"),
        };
        assert!(profile.matches(&point(Security::Psk), Some("00:01:02:03:04:05")));
        assert!(!profile.matches(&point(Security::Sae), Some("00:01:02:03:04:05")));
        assert!(!profile.matches(&point(Security::Psk), Some("00:01:02:03:04:06")));
        assert!(!profile.matches(&point(Security::Open), Some("00:01:02:03:04:05")));
        profile.ssid = vec![b'A', 0xfe];
        assert!(!profile.matches(&point(Security::Psk), Some("00:01:02:03:04:05")));
    }

    #[test]
    fn new_connections_require_matching_security_and_do_not_auto_connect() {
        let open = point(Security::Open);
        let settings = new_settings(&open, "fixture", None).unwrap();
        assert!(!settings.contains_key(SECURITY_SETTING));
        assert_eq!(settings["connection"]["autoconnect"], Variant::from(false));
        assert!(new_settings(&point(Security::Other), "fixture", None).is_err());
        assert!(new_settings(&point(Security::Sae), "fixture", None).is_err());
        let password = Secret::new("fixture-password".into());
        let sae = point(Security::Sae);
        let settings = new_settings(&sae, "fixture", Some(&password)).unwrap();
        assert_eq!(settings[SECURITY_SETTING]["key-mgmt"], Variant::from("sae"));
        assert_eq!(format!("{password:?}"), "[redacted]");
    }
}
