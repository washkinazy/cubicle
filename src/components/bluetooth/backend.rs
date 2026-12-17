use std::{collections::HashMap, num::NonZeroUsize, time::Duration};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};
use zbus::{
    Connection, MatchRule, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy,
    fdo::DBusProxy,
    message::Type,
    names::{BusName, OwnedUniqueName},
};

use super::{Adapter, Device, Failure, Snapshot};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";
const MAX_INVENTORY_BYTES: usize = 1024 * 1024;
const ADAPTER_LIMIT: usize = 16;
const DEVICE_LIMIT: usize = 96;
const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const ACTION_TIMEOUT: Duration = Duration::from_secs(12);
const SCAN_DURATION: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub(super) struct Client {
    connection: Connection,
    pub(super) owner: OwnedUniqueName,
}

#[derive(Clone)]
pub(super) enum Action {
    SetPower { adapter: String, enabled: bool },
    Connect(String),
    Disconnect(String),
    Forget { adapter: String, device: String },
}

pub(super) fn observe() -> impl Stream<Item = Snapshot> {
    let (mut send, receive) = mpsc::channel(1);
    let worker = stream::once(async move {
        loop {
            if let Ok(Ok(connection)) = timeout(QUERY_TIMEOUT, Connection::system()).await {
                let _ = watch(connection, &mut send).await;
            }
            if send.send(Snapshot::default()).await.is_err() {
                break;
            }
            sleep(Duration::from_secs(4)).await;
        }
    });
    stream::select(receive, worker.filter_map(|()| async { None }))
}

async fn watch(connection: Connection, send: &mut mpsc::Sender<Snapshot>) -> zbus::Result<()> {
    // Subscribe before inventory so a change during a read always invalidates it.
    let owner_rule = MatchRule::builder()
        .sender(DBUS)
        .path("/org/freedesktop/DBus")
        .interface(DBUS)
        .member("NameOwnerChanged")
        .msg_type(Type::Signal)
        .arg(0, BLUEZ)
        .build()?;
    let properties_rule = MatchRule::builder()
        .sender(BLUEZ)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .msg_type(Type::Signal)
        .build()?;
    let objects_rule = MatchRule::builder()
        .sender(BLUEZ)
        .interface(OBJECT_MANAGER)
        .msg_type(Type::Signal)
        .build()?;
    let (owners, properties, objects) = timeout(QUERY_TIMEOUT, async {
        Ok::<_, zbus::Error>((
            MessageStream::for_match_rule(owner_rule, &connection, NonZeroUsize::new(16)).await?,
            MessageStream::for_match_rule(properties_rule, &connection, NonZeroUsize::new(32))
                .await?,
            MessageStream::for_match_rule(objects_rule, &connection, NonZeroUsize::new(32)).await?,
        ))
    })
    .await
    .map_err(|_| zbus::Error::Failure("Bluetooth signal subscription timed out".into()))??;
    let properties = properties.filter(|event| {
        futures::future::ready(event.as_ref().is_ok_and(|message| {
            let body = message.body();
            body.len() < 16 * 1024
                && body
                    .deserialize::<(&str, HashMap<&str, OwnedVariant>, Vec<&str>)>()
                    .is_ok_and(|(interface, properties, invalid)| {
                        matches!(interface, ADAPTER | DEVICE)
                            && ["Powered", "Alias", "Name", "Connected", "Paired", "Bonded"]
                                .iter()
                                .any(|key| properties.contains_key(key) || invalid.contains(key))
                    })
        }))
    });
    let mut changes = Box::pin(stream::select(owners, stream::select(properties, objects)));
    let mut previous = Snapshot::default();
    loop {
        let current = timeout(QUERY_TIMEOUT, snapshot(&connection)).await;
        let retry = !matches!(&current, Ok(Ok(_)));
        let current = match current {
            Ok(Ok(snapshot)) => snapshot,
            _ => Snapshot::default(),
        };
        if current != previous {
            previous = current.clone();
            if send.send(current).await.is_err() {
                return Ok(());
            }
        }
        if retry {
            tokio::select! {
                event = changes.next() => if event.transpose()?.is_none() { return Ok(()) },
                _ = sleep(Duration::from_secs(4)) => {},
            }
        } else if changes.next().await.transpose()?.is_none() {
            return Ok(());
        }
        // BlueZ can emit several events for one adapter/device transition.
        // Debounce refreshes and drain the bounded pending queues in one pass.
        sleep(Duration::from_millis(100)).await;
        for _ in 0..80 {
            use futures::FutureExt;
            match changes.next().now_or_never() {
                Some(Some(event)) => {
                    event?;
                }
                Some(None) => return Ok(()),
                None => break,
            }
        }
    }
}

pub(super) async fn daemon_owner(connection: &Connection) -> zbus::Result<Option<OwnedUniqueName>> {
    match DBusProxy::new(connection)
        .await?
        .get_name_owner(BusName::try_from(BLUEZ).expect("valid Bluetooth service name"))
        .await
    {
        Ok(owner) => Ok(Some(owner)),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

type Properties = HashMap<String, OwnedVariant>;
type Interfaces = HashMap<String, Properties>;
type Inventory = HashMap<OwnedObjectPath, Interfaces>;

async fn snapshot(connection: &Connection) -> zbus::Result<Snapshot> {
    let Some(owner) = daemon_owner(connection).await? else {
        return Ok(Snapshot::default());
    };
    let response = connection
        .call_method(
            Some(owner.as_str()),
            "/",
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await?;
    let body = response.body();
    if body.len() > MAX_INVENTORY_BYTES {
        return Err(zbus::Error::Failure(
            "Bluetooth inventory exceeds size limit".into(),
        ));
    }
    let inventory = body.deserialize::<Inventory>()?;
    if daemon_owner(connection).await?.as_ref() != Some(&owner) {
        return Err(zbus::Error::Failure(
            "Bluetooth service changed owners".into(),
        ));
    }
    let (adapters, devices) = decode(inventory);
    Ok(Snapshot {
        client: Some(Client {
            connection: connection.clone(),
            owner,
        }),
        adapters,
        devices,
    })
}

fn property<T: TryFrom<OwnedVariant>>(properties: &mut Properties, key: &str) -> Option<T> {
    properties
        .remove(key)
        .and_then(|value| value.try_into().ok())
}

fn label(properties: &mut Properties, fallback: &str) -> String {
    let name = property::<String>(properties, "Alias")
        .or_else(|| property(properties, "Name"))
        .or_else(|| property(properties, "Address"))
        .unwrap_or_else(|| fallback.to_owned());
    let safe: String = name
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(70)
        .collect();
    if safe.trim().is_empty() {
        fallback.to_owned()
    } else {
        safe
    }
}

fn decode(inventory: Inventory) -> (Vec<Adapter>, Vec<Device>) {
    let mut adapters = Vec::new();
    let mut devices = Vec::new();
    for (path, mut interfaces) in inventory {
        if let Some(mut properties) = interfaces.remove(ADAPTER) {
            adapters.push(Adapter {
                id: path.to_string(),
                label: label(&mut properties, "Bluetooth adapter"),
                powered: property::<bool>(&mut properties, "Powered").unwrap_or(false),
            });
        } else if let Some(mut properties) = interfaces.remove(DEVICE)
            && let Some(adapter) = property::<OwnedObjectPath>(&mut properties, "Adapter")
        {
            let paired = property::<bool>(&mut properties, "Paired").unwrap_or(false);
            let bonded = property::<bool>(&mut properties, "Bonded").unwrap_or(false);
            devices.push(Device {
                id: path.to_string(),
                adapter: adapter.to_string(),
                label: label(&mut properties, "Bluetooth device"),
                paired: paired || bonded,
                connected: property::<bool>(&mut properties, "Connected").unwrap_or(false),
            });
        }
    }
    adapters.sort_by(|left, right| {
        right
            .powered
            .cmp(&left.powered)
            .then(left.id.cmp(&right.id))
    });
    adapters.truncate(ADAPTER_LIMIT);
    devices.retain(|device| adapters.iter().any(|adapter| adapter.id == device.adapter));
    devices.sort_by(|left, right| {
        right
            .connected
            .cmp(&left.connected)
            .then(right.paired.cmp(&left.paired))
            .then(left.label.cmp(&right.label))
            .then(left.id.cmp(&right.id))
    });
    devices.truncate(DEVICE_LIMIT);
    (adapters, devices)
}

pub(super) async fn owned(connection: &Connection, owner: &OwnedUniqueName) -> Result<(), Failure> {
    match timeout(QUERY_TIMEOUT, daemon_owner(connection)).await {
        Ok(Ok(Some(current))) if &current == owner => Ok(()),
        _ => Err(Failure::Unavailable),
    }
}

async fn call_action(client: Client, action: Action) -> zbus::Result<()> {
    let connection = &client.connection;
    let owner = client.owner.as_str();
    match action {
        Action::SetPower { adapter, enabled } => {
            Proxy::new(connection, owner, adapter.as_str(), ADAPTER)
                .await?
                .set_property("Powered", enabled)
                .await?;
        }
        Action::Connect(device) => {
            let proxy = Proxy::new(connection, owner, device.as_str(), DEVICE).await?;
            if !proxy.get_property::<bool>("Paired").await.unwrap_or(false)
                && !proxy.get_property::<bool>("Bonded").await.unwrap_or(false)
            {
                return Err(zbus::Error::Failure(
                    "Bluetooth device pairing changed".into(),
                ));
            }
            proxy.call::<_, _, ()>("Connect", &()).await?;
        }
        Action::Disconnect(device) => {
            Proxy::new(connection, owner, device.as_str(), DEVICE)
                .await?
                .call::<_, _, ()>("Disconnect", &())
                .await?;
        }
        Action::Forget { adapter, device } => {
            let device = ObjectPath::try_from(device.as_str())?;
            Proxy::new(connection, owner, adapter.as_str(), ADAPTER)
                .await?
                .call::<_, _, ()>("RemoveDevice", &(device,))
                .await?;
        }
    }
    Ok(())
}

pub(super) async fn apply(client: Client, action: Action) -> Result<(), Failure> {
    owned(&client.connection, &client.owner).await?;
    wait(ACTION_TIMEOUT, call_action(client, action)).await
}

pub(super) async fn wait<T>(
    duration: Duration,
    action: impl Future<Output = zbus::Result<T>>,
) -> Result<T, Failure> {
    match timeout(duration, action).await {
        Ok(result) => result.map_err(|error| match error {
            zbus::Error::MethodError(name, _, _) => match name.as_str() {
                "org.bluez.Error.NotAuthorized" | "org.freedesktop.DBus.Error.AccessDenied" => {
                    Failure::Denied
                }
                "org.bluez.Error.AuthenticationRejected"
                | "org.bluez.Error.AuthenticationCanceled" => Failure::Canceled,
                "org.bluez.Error.AuthenticationFailed" => Failure::Authentication,
                "org.bluez.Error.NotReady" => Failure::NotReady,
                "org.bluez.Error.InProgress" => Failure::Busy,
                _ => Failure::CouldNotComplete,
            },
            _ => Failure::CouldNotComplete,
        }),
        Err(_) => Err(Failure::TimedOut),
    }
}

pub(super) async fn scan(
    owner: OwnedUniqueName,
    adapter: String,
    cancel: oneshot::Receiver<()>,
) -> Result<(), Failure> {
    // The connection owns only our discovery session. Closing it also releases
    // discovery if StartDiscovery took effect but its reply timed out.
    let connection = wait(QUERY_TIMEOUT, Connection::system()).await?;
    let result = discover(&connection, &owner, &adapter, cancel).await;
    let _ = timeout(QUERY_TIMEOUT, connection.close()).await;
    result
}

async fn discover(
    connection: &Connection,
    owner: &OwnedUniqueName,
    adapter: &str,
    mut cancel: oneshot::Receiver<()>,
) -> Result<(), Failure> {
    owned(connection, owner).await?;
    let proxy = wait(
        QUERY_TIMEOUT,
        Proxy::new(connection, owner.as_str(), adapter, ADAPTER),
    )
    .await?;
    tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        start = wait(QUERY_TIMEOUT, proxy.call::<_, _, ()>("StartDiscovery", &())) => start?,
    }
    tokio::select! {
        _ = &mut cancel => {},
        _ = sleep(SCAN_DURATION) => {},
    }
    wait(QUERY_TIMEOUT, proxy.call::<_, _, ()>("StopDiscovery", &())).await
}
