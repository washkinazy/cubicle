//! StatusNotifier watcher and host for the desktop session bus.

use std::{
    collections::{BTreeMap, HashMap},
    env,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::{StreamExt, stream};
use tokio::task::JoinHandle;
use zbus::{
    Connection, Proxy,
    connection::Builder,
    fdo::{self, DBusProxy, NameOwnerChangedStream, RequestNameFlags},
    message::Header,
    names::{BusName, OwnedUniqueName, UniqueName},
    object_server::SignalEmitter,
    zvariant::{ObjectPath, OwnedValue},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MAX_ITEMS: usize = 128;
const MAX_ITEM_ADDRESS: usize = 512;
const MAX_ICON_NAME: usize = 128;
const MAX_ADDRESSES_BODY: usize = 128 * 1024;
const MAX_PROPERTIES_BODY: usize = 2 * 1024 * 1024;
const MAX_ICON_EDGE: i32 = 512;
const RENDERED_ICON_EDGE: u32 = 64;
static HOST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
type RawPixmap = (i32, i32, Vec<u8>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub address: String,
    pub title: String,
    pub icon_name: String,
    pub icon_path: Option<PathBuf>,
    pub pixmap: Option<Pixmap>,
    pub menu_only: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Activate,
    ContextMenu,
    SecondaryActivate,
}

#[derive(Clone, Debug)]
pub struct Tray(Arc<Host>);

#[derive(Debug)]
struct Host {
    bus: Connection,
    watcher_owner: OwnedUniqueName,
    owner_monitor: JoinHandle<()>,
    icons: Mutex<HashMap<String, Option<PathBuf>>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.owner_monitor.abort();
    }
}

impl Tray {
    pub async fn connect() -> zbus::Result<Self> {
        let bus = Builder::session()?
            .method_timeout(Duration::from_millis(750))
            .serve_at(WATCHER_PATH, Watcher::default())?
            .build()
            .await?;
        let host_name = format!(
            "org.kde.StatusNotifierHost-{}-{}",
            std::process::id(),
            HOST_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        bus.request_name_with_flags(host_name.as_str(), RequestNameFlags::DoNotQueue.into())
            .await?;

        let dbus = DBusProxy::new(&bus).await?;
        let owner_changes = dbus.receive_name_owner_changed().await?;
        match bus
            .request_name_with_flags(WATCHER, RequestNameFlags::DoNotQueue.into())
            .await
        {
            Ok(_) | Err(zbus::Error::NameTaken) => (),
            Err(error) => return Err(error),
        }
        let watcher_owner = dbus.get_name_owner(BusName::try_from(WATCHER)?).await?;
        bus.call_method(
            Some(watcher_owner.as_str()),
            WATCHER_PATH,
            Some(WATCHER),
            "RegisterStatusNotifierHost",
            &host_name,
        )
        .await?;

        let owner_monitor = tokio::spawn(track_owners(bus.clone(), owner_changes));
        Ok(Self(Arc::new(Host {
            bus,
            watcher_owner,
            owner_monitor,
            icons: Mutex::new(HashMap::new()),
        })))
    }

    pub async fn items(&self) -> zbus::Result<Vec<Item>> {
        let bus = &self.0.bus;
        let owner = DBusProxy::new(bus)
            .await?
            .get_name_owner(BusName::try_from(WATCHER)?)
            .await?;
        if owner != self.0.watcher_owner {
            return Err(zbus::Error::Failure("tray watcher changed owner".into()));
        }
        let reply = bus
            .call_method(
                Some(owner.as_str()),
                WATCHER_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER, "RegisteredStatusNotifierItems"),
            )
            .await?;
        let addresses: OwnedValue = bounded_body(&reply, MAX_ADDRESSES_BODY)?;
        let addresses = Vec::<String>::try_from(addresses)?;
        // Bound concurrent calls and preserve watcher order across refreshes.
        let addresses = addresses
            .into_iter()
            .filter(|address| address.len() <= MAX_ITEM_ADDRESS)
            .take(MAX_ITEMS);
        let items = stream::iter(addresses)
            .map(|address| read_item(&self.0, address))
            .buffered(4)
            .filter_map(|item| async { item.ok().flatten() })
            .collect()
            .await;
        Ok(items)
    }

    pub async fn activate(&self, address: &str, action: Action) -> zbus::Result<()> {
        let method = match action {
            Action::Activate => "Activate",
            Action::ContextMenu => "ContextMenu",
            Action::SecondaryActivate => "SecondaryActivate",
        };
        // Layer-shell clients have no global pointer coordinates.
        item_proxy(&self.0.bus, address)
            .await?
            .call(method, &(0i32, 0i32))
            .await
    }
}

fn bounded_body<T>(reply: &zbus::Message, max_bytes: usize) -> zbus::Result<T>
where
    T: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let body = reply.body();
    if body.len() > max_bytes {
        return Err(zbus::Error::Failure(
            "tray D-Bus response exceeds size limit".into(),
        ));
    }
    body.deserialize()
}

async fn item_proxy<'a>(bus: &'a Connection, address: &'a str) -> zbus::Result<Proxy<'a>> {
    let (name, suffix) = address.split_once('/').unwrap_or((address, ""));
    let path = if address.contains('/') {
        format!("/{suffix}")
    } else {
        ITEM_PATH.to_owned()
    };
    Proxy::new(bus, name, path, ITEM).await
}

async fn read_item(host: &Host, address: String) -> zbus::Result<Option<Item>> {
    let bus = &host.bus;
    let proxy = item_proxy(bus, &address).await?;
    let reply = bus
        .call_method(
            Some(proxy.destination()),
            proxy.path(),
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &ITEM,
        )
        .await?;
    let mut props = bounded_body(&reply, MAX_PROPERTIES_BODY)?;

    let status = property::<String>(&mut props, "Status");
    if status.as_deref() == Some("Passive") {
        return Ok(None);
    }
    let icon_name = read_icon_name(&mut props, "IconName");
    let (icon_name, raw_pixmaps) = if status.as_deref() == Some("NeedsAttention") {
        let attention_name = read_icon_name(&mut props, "AttentionIconName");
        let attention_pixmaps =
            property::<Vec<RawPixmap>>(&mut props, "AttentionIconPixmap").unwrap_or_default();
        if attention_name.is_empty() && attention_pixmaps.is_empty() {
            (
                icon_name,
                property(&mut props, "IconPixmap").unwrap_or_default(),
            )
        } else {
            (attention_name, attention_pixmaps)
        }
    } else {
        (
            icon_name,
            property(&mut props, "IconPixmap").unwrap_or_default(),
        )
    };

    let title = ["Title", "Id"]
        .into_iter()
        .find_map(|key| {
            property::<String>(&mut props, key).filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| address.split('/').next().unwrap_or(&address).to_owned())
        .chars()
        .take(128)
        .filter(|character| !character.is_control())
        .collect();
    let icon_path = resolve_icon(host, &icon_name);
    let pixmap = if icon_path.is_none() {
        best_pixmap(raw_pixmaps)
    } else {
        None
    };

    Ok(Some(Item {
        address,
        title,
        icon_name,
        icon_path,
        pixmap,
        menu_only: property(&mut props, "ItemIsMenu").unwrap_or(false),
    }))
}

fn property<T: TryFrom<OwnedValue>>(
    properties: &mut HashMap<String, OwnedValue>,
    key: &str,
) -> Option<T> {
    T::try_from(properties.remove(key)?).ok()
}

fn read_icon_name(properties: &mut HashMap<String, OwnedValue>, key: &str) -> String {
    property::<String>(properties, key)
        .filter(|name| name.len() <= MAX_ICON_NAME)
        .unwrap_or_default()
}

fn best_pixmap(pixmaps: Vec<RawPixmap>) -> Option<Pixmap> {
    let (width, height, mut rgba) = pixmaps
        .into_iter()
        .filter(|(width, height, data)| {
            (1..=MAX_ICON_EDGE).contains(width)
                && (1..=MAX_ICON_EDGE).contains(height)
                && data.len() == (width * height * 4) as usize
        })
        .min_by_key(|(width, height, _)| (width.max(height) - 24).abs())?;

    // StatusNotifier sends ARGB32 in network byte order. Iced takes RGBA bytes.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.rotate_left(1);
    }
    let (width, height) = (width as u32, height as u32);
    if width.max(height) <= RENDERED_ICON_EDGE {
        return Some(Pixmap {
            width,
            height,
            rgba,
        });
    }
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
    let thumbnail = image::DynamicImage::ImageRgba8(image)
        .thumbnail(RENDERED_ICON_EDGE, RENDERED_ICON_EDGE)
        .into_rgba8();
    Some(Pixmap {
        width: thumbnail.width(),
        height: thumbnail.height(),
        rgba: thumbnail.into_raw(),
    })
}

fn resolve_icon(host: &Host, name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.len() > MAX_ICON_NAME
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    let mut icons = host.icons.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(path) = icons.get(name) {
        return path.clone();
    }
    let path = find_icon(name);
    if icons.len() >= MAX_ITEMS * 4 {
        icons.clear();
    }
    icons.insert(name.to_owned(), path.clone());
    path
}

fn find_icon(name: &str) -> Option<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let data_paths: Vec<_> = data_home
        .into_iter()
        .chain(env::split_paths(&data_dirs).filter(|path| path.is_absolute()))
        .collect();
    let icon_paths: Vec<_> = home
        .into_iter()
        .map(|home| home.join(".icons"))
        .chain(data_paths.iter().map(|path| path.join("icons")))
        .collect();

    let filenames = [format!("{name}.svg"), format!("{name}.png")];
    for theme in ["hicolor", "Adwaita", "breeze", "breeze-dark"] {
        for path in &icon_paths {
            for size in [
                "scalable", "symbolic", "24x24", "22x22", "32x32", "48x48", "16x16",
            ] {
                for category in ["status", "apps", "panel", "actions"] {
                    if let Some(icon) =
                        first_icon(&path.join(theme).join(size).join(category), &filenames)
                    {
                        return Some(icon);
                    }
                }
            }
        }
    }
    data_paths
        .into_iter()
        .find_map(|path| first_icon(&path.join("pixmaps"), &filenames))
}

fn first_icon(directory: &Path, filenames: &[String]) -> Option<PathBuf> {
    filenames
        .iter()
        .map(|name| directory.join(name))
        .find(|path| path.is_file())
}

#[derive(Default)]
struct Watcher {
    items: BTreeMap<String, String>,
    hosts: BTreeMap<String, String>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &mut self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = sender(&header)?;
        if service.len() > MAX_ITEM_ADDRESS {
            return Err(fdo::Error::InvalidArgs(
                "tray item address is too long".into(),
            ));
        }
        let (name, path) = if service.starts_with('/') {
            ObjectPath::try_from(service)
                .map_err(|error| fdo::Error::InvalidArgs(error.to_string()))?;
            (sender.as_str(), service)
        } else {
            check_owner(bus, service, sender).await?;
            (service, ITEM_PATH)
        };

        if name.len() + path.len() > MAX_ITEM_ADDRESS {
            return Err(fdo::Error::InvalidArgs(
                "tray item address is too long".into(),
            ));
        }
        let address = format!("{name}{path}");
        if self
            .items
            .get(&address)
            .is_some_and(|owner| owner == sender.as_str())
        {
            return Ok(());
        }
        if self.items.len() >= MAX_ITEMS && !self.items.contains_key(&address) {
            return Err(fdo::Error::LimitsExceeded("tray is full".into()));
        }
        self.items.insert(address.clone(), sender.to_string());
        Self::status_notifier_item_registered(&emitter, &address).await?;
        self.registered_status_notifier_items_changed(&emitter)
            .await?;
        Ok(())
    }

    async fn register_status_notifier_host(
        &mut self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = sender(&header)?;
        check_owner(bus, service, sender).await?;
        let had_host = self.is_status_notifier_host_registered();
        if self
            .hosts
            .insert(service.to_owned(), sender.to_string())
            .is_none()
        {
            Self::status_notifier_host_registered(&emitter).await?;
            if !had_host {
                self.is_status_notifier_host_registered_changed(&emitter)
                    .await?;
            }
        }
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.keys().cloned().collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        !self.hosts.is_empty()
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        address: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        address: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

async fn track_owners(bus: Connection, mut changes: NameOwnerChangedStream) {
    let Ok(interface) = bus
        .object_server()
        .interface::<_, Watcher>(WATCHER_PATH)
        .await
    else {
        return;
    };
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else { continue };
        let Some(previous_owner) = args.old_owner.as_ref() else {
            continue;
        };
        let name = args.name.as_str();
        let emitter = interface.signal_emitter();
        let mut watcher = interface.get_mut().await;
        let mut removed = Vec::new();
        watcher.items.retain(|address, owner| {
            let departing = owner == previous_owner.as_str()
                && (name == owner
                    || address
                        .split_once('/')
                        .is_some_and(|(service, _)| service == name));
            if departing {
                removed.push(address.clone());
            }
            !departing
        });
        for address in &removed {
            let _ = Watcher::status_notifier_item_unregistered(emitter, address).await;
        }
        if !removed.is_empty() {
            let _ = watcher
                .registered_status_notifier_items_changed(emitter)
                .await;
        }

        let had_host = watcher.is_status_notifier_host_registered();
        let count = watcher.hosts.len();
        watcher.hosts.retain(|service, owner| {
            owner != previous_owner.as_str() || (service != name && owner != name)
        });
        if count != watcher.hosts.len() {
            let _ = Watcher::status_notifier_host_unregistered(emitter).await;
            if had_host && !watcher.is_status_notifier_host_registered() {
                let _ = watcher
                    .is_status_notifier_host_registered_changed(emitter)
                    .await;
            }
        }
    }
}

fn sender<'a>(header: &'a Header<'a>) -> fdo::Result<&'a UniqueName<'a>> {
    header
        .sender()
        .ok_or_else(|| fdo::Error::AccessDenied("missing D-Bus sender".into()))
}

async fn check_owner(bus: &Connection, service: &str, sender: &UniqueName<'_>) -> fdo::Result<()> {
    let name =
        BusName::try_from(service).map_err(|error| fdo::Error::InvalidArgs(error.to_string()))?;
    let owner = DBusProxy::new(bus).await?.get_name_owner(name).await?;
    if owner.as_str() != sender.as_str() {
        return Err(fdo::Error::AccessDenied(
            "sender does not own the registered D-Bus service".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn pixmap_conversion_rejects_invalid_dimensions_and_payloads() {
        assert_eq!(
            best_pixmap(vec![
                (-1, 2, vec![]),
                (i32::MAX, i32::MAX, vec![]),
                (24, 24, vec![0; 24]),
                (1, 1, vec![0x80, 0x12, 0x34, 0x56]),
            ]),
            Some(Pixmap {
                width: 1,
                height: 1,
                rgba: vec![0x12, 0x34, 0x56, 0x80],
            })
        );
    }

    #[test]
    fn oversized_dbus_payload_is_rejected_before_decoding() {
        let message = zbus::Message::method_call("/Test", "Test")
            .unwrap()
            .build(&[0u8; 32].as_slice())
            .unwrap();
        assert!(bounded_body::<Vec<u8>>(&message, 16).is_err());
        assert_eq!(bounded_body::<Vec<u8>>(&message, 64).unwrap(), vec![0; 32]);
    }

    async fn watcher(bus: &Connection) -> Proxy<'_> {
        Proxy::new(bus, WATCHER, WATCHER_PATH, WATCHER)
            .await
            .unwrap()
    }

    struct TestItem(Arc<AtomicUsize>);

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl TestItem {
        #[zbus(property)]
        fn title(&self) -> &str {
            "Test item"
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<RawPixmap> {
            vec![(1, 1, vec![255, 1, 2, 3])]
        }

        fn activate(&self, x: i32, y: i32) {
            if (x, y) == (0, 0) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn status_notifier_round_trip() {
        assert!(env::var_os("CUBICLE_TEST_PRIVATE_BUS").is_some());
        let tray = Tray::connect().await.unwrap();
        assert!(tray.items().await.unwrap().is_empty());

        let activations = Arc::new(AtomicUsize::new(0));
        let registered_path = "/CubicleTestItem";
        let producer = Builder::session()
            .unwrap()
            .serve_at(registered_path, TestItem(activations.clone()))
            .unwrap()
            .build()
            .await
            .unwrap();
        let producer_name = producer.unique_name().unwrap().to_string();
        let watcher = watcher(&producer).await;
        let oversized_address = format!("/{}", "a".repeat(MAX_ITEM_ADDRESS));
        assert!(
            watcher
                .call::<_, _, ()>("RegisterStatusNotifierItem", &oversized_address)
                .await
                .is_err()
        );
        assert!(
            watcher
                .get_property::<bool>("IsStatusNotifierHostRegistered")
                .await
                .unwrap()
        );
        watcher
            .call::<_, _, ()>("RegisterStatusNotifierItem", &registered_path)
            .await
            .unwrap();

        let items = tray.items().await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].address,
            format!("{producer_name}{registered_path}")
        );
        assert_eq!(items[0].title, "Test item");
        assert_eq!(
            items[0].pixmap,
            Some(Pixmap {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255]
            })
        );
        tray.activate(&items[0].address, Action::Activate)
            .await
            .unwrap();
        assert_eq!(activations.load(Ordering::Relaxed), 1);

        drop(watcher);
        producer.close().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            // Check the watcher inventory directly. The host skips unreachable item services.
            let observer = Connection::session().await.unwrap();
            loop {
                let proxy = self::watcher(&observer).await;
                let registered: Vec<String> = proxy
                    .get_property("RegisteredStatusNotifierItems")
                    .await
                    .unwrap();
                if registered.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        tray.0.bus.release_name(WATCHER).await.unwrap();
        let replacement = Builder::session()
            .unwrap()
            .serve_at(WATCHER_PATH, Watcher::default())
            .unwrap()
            .name(WATCHER)
            .unwrap()
            .build()
            .await
            .unwrap();
        assert!(tray.items().await.is_err());
        let replacement_proxy = self::watcher(&replacement).await;
        assert!(
            !replacement_proxy
                .get_property::<bool>("IsStatusNotifierHostRegistered")
                .await
                .unwrap()
        );
        let _new_host = Tray::connect().await.unwrap();
        assert!(
            replacement_proxy
                .get_property::<bool>("IsStatusNotifierHostRegistered")
                .await
                .unwrap()
        );
    }
}
