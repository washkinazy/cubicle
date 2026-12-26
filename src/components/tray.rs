//! StatusNotifier watcher and host for the desktop session bus.

mod dbusmenu;
mod events;

pub use dbusmenu::{MenuEntry, Toggle};
pub use events::{Update, subscribe};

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
use tokio::{task::JoinHandle, time::timeout};
use zbus::{
    Connection, ObjectPath, OwnedObjectPath, OwnedVariant,
    connection::Builder,
    fdo::{self, DBusProxy, NameOwnerChangedStream, RequestNameFlags},
    message::Header,
    names::{BusName, OwnedUniqueName, UniqueName},
    object_server::SignalEmitter,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MAX_ITEMS: usize = 128;
const ITEM_RPC_TIMEOUT: Duration = Duration::from_millis(650);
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
    pub menu: Option<OwnedObjectPath>,
    target: ItemTarget,
}

impl Item {
    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.target == other.target && self.menu == other.menu
    }

    #[cfg(test)]
    pub(crate) fn pixmap_fixture(index: u32, pixmap: Pixmap) -> Self {
        let service = format!("org.example.TrayFixture{index}");
        Self {
            address: service.clone(),
            title: String::new(),
            icon_name: String::new(),
            icon_path: None,
            pixmap: Some(pixmap),
            menu_only: false,
            menu: None,
            target: ItemTarget {
                service,
                owner: format!(":1.{index}").try_into().unwrap(),
                path: ITEM_PATH.try_into().unwrap(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemTarget {
    service: String,
    owner: OwnedUniqueName,
    path: OwnedObjectPath,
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
    identities: Arc<Mutex<events::Identities>>,
    icons: Mutex<HashMap<String, Option<PathBuf>>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.owner_monitor.abort();
    }
}

struct Inventory {
    items: Vec<Item>,
    degraded: bool,
}

impl Tray {
    async fn connect(identities: Arc<Mutex<events::Identities>>) -> zbus::Result<Self> {
        let bus = Builder::session()
            .method_timeout(Duration::from_millis(750))
            .serve_at(WATCHER_PATH, Watcher::default())
            .build()
            .await?;
        let host_name = format!(
            "org.kde.StatusNotifierHost-{}-{}",
            std::process::id(),
            HOST_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        bus.request_name_with_flags(host_name.as_str(), RequestNameFlags::DO_NOT_QUEUE)
            .await?;

        // The watcher drains ownership signals on a different connection from
        // its method calls and the host's item RPCs.
        let tracking_bus = Builder::session()
            .method_timeout(Duration::from_millis(750))
            .build()
            .await?;
        let owner_changes = DBusProxy::new(&tracking_bus)
            .await?
            .receive_name_owner_changed()
            .await?;
        let dbus = DBusProxy::new(&bus).await?;
        match bus
            .request_name_with_flags(WATCHER, RequestNameFlags::DO_NOT_QUEUE)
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
        identities.lock().unwrap().watcher = Some(watcher_owner.clone());
        Ok(Self(Arc::new(Host {
            bus,
            watcher_owner,
            owner_monitor,
            identities,
            icons: Mutex::new(HashMap::new()),
        })))
    }

    async fn items(&self) -> zbus::Result<Inventory> {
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
        let addresses: OwnedVariant = bounded_body(&reply, MAX_ADDRESSES_BODY)?;
        let addresses = Vec::<String>::try_from(addresses)?;
        let addresses: Vec<_> = addresses
            .into_iter()
            .filter(|address| address.len() <= MAX_ITEM_ADDRESS)
            .take(MAX_ITEMS)
            .filter_map(|address| {
                let (name, path) = parse_address(&address).ok()?;
                Some((address, name, path))
            })
            .collect();
        // Track even empty names. An external watcher can retain a registration
        // until its next update, and a name gained in that interval matters.
        self.0.identities.lock().unwrap().registered =
            addresses.iter().map(|(_, name, _)| name.clone()).collect();

        let dbus = DBusProxy::new(bus).await?;
        let mut resolving = stream::iter(addresses)
            .map(|(address, service, path)| {
                let dbus = &dbus;
                async move {
                    let owner = match BusName::try_from(service.as_str()) {
                        Ok(name) => timeout(ITEM_RPC_TIMEOUT, dbus.get_name_owner(name)).await,
                        Err(error) => Ok(Err(error.into())),
                    };
                    (address, service, path, owner)
                }
            })
            .buffered(16);
        let mut degraded = false;
        let mut targets = Vec::new();
        while let Some((address, service, path, owner)) = resolving.next().await {
            match owner {
                Ok(Ok(owner)) => targets.push((
                    address,
                    ItemTarget {
                        service,
                        owner,
                        path,
                    },
                )),
                Ok(Err(error)) => degraded |= retryable(&error.into()),
                Err(_) => degraded = true,
            }
        }
        // Include passive items so their NewStatus signal can make them visible.
        // Register targets before GetAll to observe changes racing that query.
        self.0.identities.lock().unwrap().items =
            targets.iter().map(|(_, target)| target.clone()).collect();
        let mut reading = stream::iter(targets)
            .map(|(address, target)| timeout(ITEM_RPC_TIMEOUT, read_item(&self.0, address, target)))
            .buffered(16);
        let mut items = Vec::new();
        while let Some(result) = reading.next().await {
            match result {
                Ok(Ok(Some(item))) => items.push(item),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => degraded |= retryable(&error),
                Err(_) => degraded = true,
            }
        }
        Ok(Inventory { items, degraded })
    }

    async fn verify_target(&self, target: &ItemTarget) -> zbus::Result<()> {
        let owner = DBusProxy::new(&self.0.bus)
            .await?
            .get_name_owner(BusName::try_from(target.service.as_str())?)
            .await?;
        if owner != target.owner {
            return Err(zbus::Error::Failure("tray item changed owner".into()));
        }
        Ok(())
    }

    pub async fn activate(&self, item: &Item, action: Action) -> zbus::Result<()> {
        self.verify_target(&item.target).await?;
        let method = match action {
            Action::Activate => "Activate",
            Action::ContextMenu => "ContextMenu",
            Action::SecondaryActivate => "SecondaryActivate",
        };
        // Layer-shell clients have no global pointer coordinates.
        self.0
            .bus
            .call_method(
                Some(item.target.owner.as_str()),
                item.target.path.as_str(),
                Some(ITEM),
                method,
                &(0i32, 0i32),
            )
            .await?;
        Ok(())
    }

    pub async fn menu(&self, item: &Item, parent: i32) -> zbus::Result<Vec<MenuEntry>> {
        self.verify_target(&item.target).await?;
        dbusmenu::fetch(&self.0.bus, item, parent).await
    }

    pub async fn menu_click(&self, item: &Item, id: i32) -> zbus::Result<()> {
        self.verify_target(&item.target).await?;
        dbusmenu::click(&self.0.bus, item, id).await
    }
}

fn bounded_body<T>(reply: &zbus::Message, max_bytes: usize) -> zbus::Result<T>
where
    T: serde::de::DeserializeOwned + zbus::Type,
{
    let body = reply.body();
    if body.len() > max_bytes {
        return Err(zbus::Error::Failure(
            "tray D-Bus response exceeds size limit".into(),
        ));
    }
    body.deserialize()
}

fn parse_address(address: &str) -> zbus::Result<(String, OwnedObjectPath)> {
    let (service, suffix) = address.split_once('/').unwrap_or((address, ""));
    let path = if address.contains('/') {
        format!("/{suffix}")
    } else {
        ITEM_PATH.to_owned()
    };
    BusName::try_from(service)?;
    Ok((service.to_owned(), OwnedObjectPath::try_from(path)?))
}

fn retryable(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::InputOutput(_) => true,
        zbus::Error::FDO(error) => match error.as_ref() {
            fdo::Error::ZBus(error) => retryable(error),
            fdo::Error::NoReply(_)
            | fdo::Error::Timeout(_)
            | fdo::Error::TimedOut(_)
            | fdo::Error::IOError(_)
            | fdo::Error::LimitsExceeded(_)
            | fdo::Error::Disconnected(_) => true,
            _ => false,
        },
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.NoReply"
                | "org.freedesktop.DBus.Error.Timeout"
                | "org.freedesktop.DBus.Error.TimedOut"
                | "org.freedesktop.DBus.Error.IOError"
                | "org.freedesktop.DBus.Error.LimitsExceeded"
                | "org.freedesktop.DBus.Error.Disconnected"
        ),
        _ => false,
    }
}

async fn read_item(host: &Host, address: String, target: ItemTarget) -> zbus::Result<Option<Item>> {
    let bus = &host.bus;
    let reply = bus
        .call_method(
            Some(target.owner.as_str()),
            target.path.as_str(),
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
        menu: property::<OwnedObjectPath>(&mut props, "Menu")
            .filter(|path| path.as_str() != "/" && path.as_str().len() <= MAX_ITEM_ADDRESS),
        target,
    }))
}

fn property<T: TryFrom<OwnedVariant>>(
    properties: &mut HashMap<String, OwnedVariant>,
    key: &str,
) -> Option<T> {
    T::try_from(properties.remove(key)?).ok()
}

fn read_icon_name(properties: &mut HashMap<String, OwnedVariant>, key: &str) -> String {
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
    find_themed_icon(&icon_paths, &filenames).or_else(|| {
        data_paths
            .into_iter()
            .find_map(|path| first_icon(&path.join("pixmaps"), &filenames))
    })
}

fn find_themed_icon(icon_paths: &[PathBuf], filenames: &[String]) -> Option<PathBuf> {
    for theme in [
        "hicolor",
        "Adwaita",
        "AdwaitaLegacy",
        "breeze-dark",
        "breeze",
    ] {
        for path in icon_paths {
            let theme_path = path.join(theme);
            for size in ["scalable", "symbolic", "24", "22", "32", "48", "16"] {
                for category in ["status", "apps", "panel", "actions", "devices"] {
                    let icon = if matches!(size, "scalable" | "symbolic") {
                        first_icon(&theme_path.join(size).join(category), filenames)
                    } else {
                        first_icon(
                            &theme_path.join(format!("{size}x{size}")).join(category),
                            filenames,
                        )
                        .or_else(|| {
                            // Breeze uses directories such as devices/22.
                            first_icon(&theme_path.join(category).join(size), filenames)
                        })
                    };
                    if icon.is_some() {
                        return icon;
                    }
                }
            }
        }
    }
    None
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
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

    use super::*;
    use zbus::{Proxy, Variant};

    #[test]
    fn finds_udiskie_device_icons_in_breeze_layout() {
        let icons = tempfile::tempdir().unwrap();
        let filename = "drive-removable-media-usb-pendrive.svg";
        let light = icons.path().join("breeze/devices/22").join(filename);
        let dark = icons.path().join("breeze-dark/devices/22").join(filename);
        for icon in [&light, &dark] {
            std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
            std::fs::write(icon, "<svg/>").unwrap();
        }
        assert_eq!(
            find_themed_icon(&[icons.path().to_owned()], &[filename.to_owned()]),
            Some(dark)
        );
    }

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
        let tray = Tray::connect(Arc::default()).await.unwrap();
        assert!(tray.items().await.unwrap().items.is_empty());

        let activations = Arc::new(AtomicUsize::new(0));
        let registered_path = "/CubicleTestItem";
        let producer = Builder::session()
            .serve_at(registered_path, TestItem(activations.clone()))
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

        let items = tray.items().await.unwrap().items;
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
        tray.activate(&items[0], Action::Activate).await.unwrap();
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
            .serve_at(WATCHER_PATH, Watcher::default())
            .name(WATCHER)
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
        let _new_host = Tray::connect(Arc::default()).await.unwrap();
        assert!(
            replacement_proxy
                .get_property::<bool>("IsStatusNotifierHostRegistered")
                .await
                .unwrap()
        );
    }

    const EVENT_ITEM_PATH: &str = "/CubicleEventItem";
    const EVENT_MENU_PATH: &str = "/CubicleEventMenu";

    #[derive(Default)]
    struct ItemState {
        delay_properties: AtomicBool,
        active: AtomicBool,
        renamed: AtomicBool,
        menu_requested: AtomicI32,
        clicked: AtomicI32,
    }

    struct EventItem(Arc<ItemState>);

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl EventItem {
        #[zbus(property)]
        async fn title(&self) -> &str {
            if self.0.delay_properties.swap(false, Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if self.0.renamed.load(Ordering::Relaxed) {
                "Renamed"
            } else {
                "Event fixture"
            }
        }

        #[zbus(property)]
        fn status(&self) -> &str {
            if self.0.active.load(Ordering::Relaxed) {
                "Active"
            } else {
                "Passive"
            }
        }

        #[zbus(property)]
        fn menu(&self) -> OwnedObjectPath {
            EVENT_MENU_PATH.try_into().unwrap()
        }

        #[zbus(signal)]
        async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    struct EventMenu(Arc<ItemState>);

    type FixtureLayout = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

    #[zbus::interface(name = "com.canonical.dbusmenu")]
    impl EventMenu {
        fn about_to_show(&self, parent: i32) -> bool {
            self.0.menu_requested.store(parent + 1, Ordering::Relaxed);
            true
        }

        fn get_layout(
            &self,
            parent: i32,
            depth: i32,
            properties: Vec<String>,
        ) -> zbus::fdo::Result<(u32, FixtureLayout)> {
            if depth != 1 || !properties.iter().any(|name| name == "label") {
                return Err(zbus::fdo::Error::InvalidArgs(
                    "expected a one-level request for labels".into(),
                ));
            }
            let (id, label) = match parent {
                0 => (11_i32, "_Options"),
                11 => (12, "_Mute"),
                _ => return Err(zbus::fdo::Error::InvalidArgs("unknown parent".into())),
            };
            let mut props = HashMap::from([("label", Variant::from(label))]);
            if parent == 0 {
                props.insert("children-display", Variant::from("submenu"));
            } else {
                props.insert("toggle-type", Variant::from("checkmark"));
                props.insert("toggle-state", Variant::from(1_i32));
            }
            let child = Variant::new((id, props, Vec::<OwnedVariant>::new()))
                .try_to_owned()
                .unwrap();
            Ok((1, (parent, HashMap::new(), vec![child])))
        }

        fn event(&self, id: i32, event_id: &str, data: Variant<'_>, timestamp: u32) {
            if event_id == "clicked" && i32::try_from(data) == Ok(0) && timestamp == 0 {
                self.0.clicked.store(id, Ordering::Relaxed);
            }
        }
    }

    async fn wait_tray(
        updates: &mut (impl futures::Stream<Item = Update> + Unpin),
        matches: impl Fn(&Tray, &[Item]) -> bool,
    ) -> (Tray, Vec<Item>) {
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(update) = updates.next().await {
                if let Update::Ready(tray, items) = update
                    && matches(&tray, &items)
                {
                    return (tray, items);
                }
            }
            panic!("tray update stream ended");
        })
        .await
        .expect("timed out waiting for tray update")
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn event_driven_tray_round_trip() {
        assert_eq!(env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(), Ok("1"));
        let mut updates = Box::pin(subscribe());
        wait_tray(&mut updates, |_, items| items.is_empty()).await;

        let state = Arc::new(ItemState::default());
        state.delay_properties.store(true, Ordering::Relaxed);
        state.active.store(true, Ordering::Relaxed);
        let producer = Builder::session()
            .serve_at(EVENT_ITEM_PATH, EventItem(state.clone()))
            .serve_at(EVENT_MENU_PATH, EventMenu(state.clone()))
            .build()
            .await
            .unwrap();
        {
            let watcher = watcher(&producer).await;
            watcher
                .call::<_, _, ()>("RegisterStatusNotifierItem", &EVENT_ITEM_PATH)
                .await
                .unwrap();
        }

        let address = format!("{}{EVENT_ITEM_PATH}", producer.unique_name().unwrap());
        wait_tray(&mut updates, |tray, items| {
            items.is_empty()
                && tray
                    .0
                    .identities
                    .lock()
                    .unwrap()
                    .items
                    .iter()
                    .any(|target| target.path.as_str() == EVENT_ITEM_PATH)
        })
        .await;

        // The first GetAll times out. The registered item must appear on a
        // bounded retry without requiring the producer to emit another signal.
        wait_tray(&mut updates, |_, items| {
            items.first().is_some_and(|item| item.address == address)
        })
        .await;

        let emitter = SignalEmitter::new(&producer, EVENT_ITEM_PATH).unwrap();
        state.active.store(false, Ordering::Relaxed);
        EventItem::new_status(&emitter, "Passive").await.unwrap();
        wait_tray(&mut updates, |_, items| items.is_empty()).await;

        state.active.store(true, Ordering::Relaxed);
        EventItem::new_status(&emitter, "Active").await.unwrap();
        let (tray, _) = wait_tray(&mut updates, |_, items| {
            items
                .first()
                .is_some_and(|item| item.address == address && item.title == "Event fixture")
        })
        .await;

        state.renamed.store(true, Ordering::Relaxed);
        EventItem::new_title(&emitter).await.unwrap();
        let (_, items) = wait_tray(&mut updates, |_, items| {
            items.first().is_some_and(|item| item.title == "Renamed")
        })
        .await;
        let item = &items[0];
        assert_eq!(item.menu.as_ref().unwrap().as_str(), EVENT_MENU_PATH);
        let entries = tray.menu(item, 0).await.unwrap();
        assert_eq!(state.menu_requested.load(Ordering::Relaxed), 1);
        assert_eq!(entries[0].label, "Options");
        assert!(entries[0].submenu);
        let children = tray.menu(item, entries[0].id).await.unwrap();
        assert_eq!(state.menu_requested.load(Ordering::Relaxed), 12);
        assert_eq!(children[0].label, "Mute");
        assert_eq!(children[0].toggle, Some(Toggle::Check(1)));
        tray.menu_click(item, children[0].id).await.unwrap();
        assert_eq!(state.clicked.load(Ordering::Relaxed), 12);

        drop(emitter);
        producer.close().await.unwrap();
        wait_tray(&mut updates, |_, items| items.is_empty()).await;

        tray.0.bus.release_name(WATCHER).await.unwrap();
        let successor = Builder::session()
            .serve_at(WATCHER_PATH, Watcher::default())
            .name(WATCHER)
            .build()
            .await
            .unwrap();
        wait_tray(&mut updates, |tray, items| {
            items.is_empty()
                && tray.0.watcher_owner.as_str() == successor.unique_name().unwrap().as_str()
        })
        .await;
    }
}
