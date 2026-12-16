use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::{SinkExt, channel::mpsc};
use iced::{futures::Stream, stream};
use rustix::net::{self, AddressFamily, RecvFlags, SocketFlags, SocketType, netlink};
use tokio::{
    io::{Interest, unix::AsyncFd},
    time::{Instant, sleep, sleep_until},
};

use super::{Event, LockKey};

const CLASS_DIR: &str = "/sys/class";
const LOCK_INTERVAL: Duration = Duration::from_millis(200);
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(10);
const BACKLIGHT_FALLBACK: Duration = Duration::from_secs(1);
const MAX_DEVICES: usize = 512;
const MAX_UEVENT_BYTES: usize = 8192;
const LOCK_KEYS: [LockKey; 3] = [LockKey::Caps, LockKey::Num, LockKey::Scroll];

#[derive(Clone, Copy, Debug, Hash)]
pub(super) struct Sources {
    pub brightness: bool,
    pub lock_keys: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Device {
    Backlight,
    Lock(LockKey),
}

#[derive(Default)]
struct Monitor {
    devices: BTreeMap<PathBuf, Device>,
    readings: BTreeMap<PathBuf, u16>,
    locks: [Option<bool>; LOCK_KEYS.len()],
}

#[derive(Clone, Copy, Default)]
struct LockReadings {
    counts: [usize; 2],
    changed: [bool; 2],
    continuous: bool,
}

impl LockReadings {
    fn observe(&mut self, current: u16, previous: Option<u16>) {
        let state = usize::from(current != 0);
        self.counts[state] += 1;
        self.changed[state] |= previous.is_some_and(|previous| previous != current);
        self.continuous |= previous.is_some();
    }

    fn resolve(self, previous: Option<bool>) -> Option<bool> {
        // A new group establishes a silent majority baseline. After that, an
        // agreeing change can come from a single working LED among stale mirrors.
        match (previous, self.counts, self.changed) {
            (Some(previous), _, [false, false]) => Some(previous),
            (Some(_), _, [true, false]) => Some(false),
            (Some(_), _, [false, true]) => Some(true),
            (_, [off, on], _) if off != on => Some(on > off),
            _ => previous,
        }
    }
}

pub(super) fn subscribe(sources: &Sources) -> impl Stream<Item = Event> + use<> {
    let sources = *sources;
    stream::channel(8, async move |sender| {
        let backlight = async {
            if sources.brightness {
                observe_backlight(sender.clone()).await;
            }
        };
        let locks = async {
            if sources.lock_keys {
                observe_locks(sender.clone()).await;
            }
        };
        tokio::join!(backlight, locks);
    })
}

async fn observe_backlight(mut sender: mpsc::Sender<Event>) {
    let sources = Sources {
        brightness: true,
        lock_keys: false,
    };
    let mut monitor = Monitor::default();
    // Subscribe before reading the baseline so a coincident change is queued.
    let mut events = backlight_events().ok();
    loop {
        let Some(next) = refresh(&mut sender, monitor, sources, true).await else {
            return;
        };
        monitor = next;
        if let Some(watcher) = &events {
            if wait_for_backlight(watcher).await.is_err() {
                events = None;
            }
        } else {
            // A blocked or unavailable netlink subscriber falls back to sysfs.
            let delay = if monitor.readings.is_empty() {
                DISCOVERY_INTERVAL
            } else {
                BACKLIGHT_FALLBACK
            };
            sleep(delay).await;
            events = backlight_events().ok();
        }
    }
}

async fn observe_locks(mut sender: mpsc::Sender<Event>) {
    let sources = Sources {
        brightness: false,
        lock_keys: true,
    };
    let mut monitor = Monitor::default();
    let mut rescan_at = Instant::now();
    loop {
        let now = Instant::now();
        let rescan = now >= rescan_at;
        if rescan {
            rescan_at = now + DISCOVERY_INTERVAL;
        }
        let Some(next) = refresh(&mut sender, monitor, sources, rescan).await else {
            return;
        };
        monitor = next;
        if monitor.readings.is_empty() {
            sleep_until(rescan_at).await;
        } else {
            sleep_until((now + LOCK_INTERVAL).min(rescan_at)).await;
        }
    }
}

async fn refresh(
    sender: &mut mpsc::Sender<Event>,
    mut monitor: Monitor,
    sources: Sources,
    rescan: bool,
) -> Option<Monitor> {
    let (monitor, events) = tokio::task::spawn_blocking(move || {
        let events = monitor.poll(sources, Path::new(CLASS_DIR), rescan);
        (monitor, events)
    })
    .await
    .ok()?;
    for event in events {
        sender.send(event).await.ok()?;
    }
    (!sender.is_closed()).then_some(monitor)
}

fn backlight_events() -> io::Result<AsyncFd<OwnedFd>> {
    let fd = net::socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(netlink::KOBJECT_UEVENT),
    )?;
    // Group 1 carries kernel-generated notifications. Let the kernel allocate
    // a port ID so this socket can coexist with other netlink consumers.
    net::bind(&fd, &netlink::SocketAddrNetlink::new(0, 1))?;
    crate::local_fd::register(fd, Interest::READABLE)
}

async fn wait_for_backlight(events: &AsyncFd<OwnedFd>) -> io::Result<()> {
    let mut bytes = [0; MAX_UEVENT_BYTES];
    loop {
        let mut ready = events.readable().await?;
        let received = ready.try_io(|fd| {
            net::recvfrom(fd.get_ref(), &mut bytes[..], RecvFlags::TRUNC).map_err(io::Error::from)
        });
        let Ok(result) = received else {
            continue;
        };
        let (used, length, source) = result?;
        let kernel = source
            .and_then(|address| netlink::SocketAddrNetlink::try_from(address).ok())
            .is_some_and(|address| address.pid() == 0);
        if kernel && (length > bytes.len() || is_backlight_event(&bytes[..used])) {
            return Ok(());
        }
    }
}

fn is_backlight_event(payload: &[u8]) -> bool {
    let fields = || payload.split(|byte| *byte == 0).skip(1);
    fields().any(|field| field == b"SUBSYSTEM=backlight")
        && fields().any(|field| {
            matches!(
                field,
                b"ACTION=add" | b"ACTION=remove" | b"ACTION=change" | b"ACTION=move"
            )
        })
}

impl Monitor {
    fn poll(&mut self, sources: Sources, class_dir: &Path, rescan: bool) -> Vec<Event> {
        if rescan {
            self.devices = discover(sources, class_dir);
        }
        let mut readings = BTreeMap::new();
        let mut events = Vec::new();
        let mut locks = [LockReadings::default(); LOCK_KEYS.len()];
        for (path, device) in &self.devices {
            let Some(current) = read_device(path, *device) else {
                continue;
            };
            let previous = self.readings.get(path).copied();
            match device {
                Device::Backlight if previous.is_some_and(|old| old != current) => {
                    let event = Event::Brightness(current);
                    if !events.contains(&event) {
                        events.push(event);
                    }
                }
                Device::Lock(key) => locks[*key as usize].observe(current, previous),
                _ => {}
            }
            readings.insert(path.clone(), current);
        }
        for key in LOCK_KEYS {
            let index = key as usize;
            let previous = self.locks[index].filter(|_| locks[index].continuous);
            let current = locks[index].resolve(previous);
            if let (Some(previous), Some(enabled)) = (previous, current)
                && previous != enabled
            {
                events.push(Event::Lock { key, enabled });
            }
            self.locks[index] = current;
        }
        self.readings = readings;
        events
    }
}

pub(crate) fn backlight_available() -> bool {
    discover(
        Sources {
            brightness: true,
            lock_keys: false,
        },
        Path::new(CLASS_DIR),
    )
    .into_iter()
    .any(|(path, device)| read_device(&path, device).is_some())
}

fn discover(sources: Sources, class_dir: &Path) -> BTreeMap<PathBuf, Device> {
    let mut devices = BTreeMap::new();

    if sources.brightness
        && let Ok(entries) = fs::read_dir(class_dir.join("backlight"))
    {
        devices.extend(
            entries
                .flatten()
                .take(MAX_DEVICES)
                .map(|entry| (entry.path(), Device::Backlight)),
        );
    }
    if sources.lock_keys
        && let Ok(entries) = fs::read_dir(class_dir.join("leds"))
    {
        devices.extend(entries.flatten().take(MAX_DEVICES).filter_map(|entry| {
            let key = lock_key(entry.file_name().to_str()?)?;
            Some((entry.path(), Device::Lock(key)))
        }));
    }

    devices
}

fn lock_key(name: &str) -> Option<LockKey> {
    let (input, lock) = name.split_once("::")?;
    let input = input.strip_prefix("input")?;
    if input.is_empty() || !input.bytes().all(|character| character.is_ascii_digit()) {
        return None;
    }
    match lock {
        "capslock" => Some(LockKey::Caps),
        "numlock" => Some(LockKey::Num),
        "scrolllock" => Some(LockKey::Scroll),
        _ => None,
    }
}

fn read_device(path: &Path, device: Device) -> Option<u16> {
    let brightness = read_number(&path.join("brightness"))?;
    match device {
        Device::Backlight => {
            let maximum = u64::from(read_number(&path.join("max_brightness"))?);
            let brightness = u64::from(brightness).min(maximum);
            Some(((brightness * 100 + maximum / 2).checked_div(maximum)?) as u16)
        }
        Device::Lock(_) => Some(u16::from(brightness != 0)),
    }
}

fn read_number(path: &Path) -> Option<u32> {
    const MAX_FILE: usize = 32;
    let mut value = Vec::new();
    fs::File::open(path)
        .ok()?
        .take((MAX_FILE + 1) as u64)
        .read_to_end(&mut value)
        .ok()?;
    if value.len() > MAX_FILE {
        return None;
    }
    std::str::from_utf8(&value).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCES: Sources = Sources {
        brightness: true,
        lock_keys: true,
    };

    fn write_device(class_dir: &Path, name: &str, brightness: &str) -> PathBuf {
        let device = class_dir.join(name);
        fs::create_dir_all(&device).unwrap();
        fs::write(device.join("brightness"), brightness).unwrap();
        device
    }

    #[test]
    fn observes_backlight_and_lock_transitions_after_silent_baseline() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let display = write_device(root, "backlight/panel", "2\n");
        fs::write(display.join("max_brightness"), "8\n").unwrap();

        let caps = write_device(root, "leds/input1::capslock", "0\n");
        let caps_mirror = write_device(root, "leds/input2::capslock", "0");
        let num = write_device(root, "leds/input3::numlock", "1");
        let scroll = write_device(root, "leds/input4::scrolllock", "0");
        let unrelated = write_device(root, "leds/input5::kbd_backlight", "0");
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        for (device, value) in [
            (&display, "5\n"),
            (&caps, "1"),
            (&caps_mirror, "1"),
            (&num, "0"),
            (&scroll, "1"),
            (&unrelated, "1"),
        ] {
            fs::write(device.join("brightness"), value).unwrap();
        }
        assert_eq!(
            monitor.poll(SOURCES, root, false),
            vec![
                Event::Brightness(63),
                Event::Lock {
                    key: LockKey::Caps,
                    enabled: true,
                },
                Event::Lock {
                    key: LockKey::Num,
                    enabled: false,
                },
                Event::Lock {
                    key: LockKey::Scroll,
                    enabled: true,
                },
            ]
        );
        assert!(monitor.poll(SOURCES, root, false).is_empty());
    }

    #[test]
    fn first_caps_lock_transition_is_not_replaced_by_a_num_lock_mirror_catching_up() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let caps = write_device(root, "leds/input1::capslock", "0");
        let num = write_device(root, "leds/input1::numlock", "1");
        let num_mirror = write_device(root, "leds/input2::numlock", "1");
        let stale_num = write_device(root, "leds/input3::numlock", "0");
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        fs::write(caps.join("brightness"), "1").unwrap();
        fs::write(stale_num.join("brightness"), "1").unwrap();
        assert_eq!(
            monitor.poll(SOURCES, root, false),
            vec![Event::Lock {
                key: LockKey::Caps,
                enabled: true,
            }]
        );

        for device in [num, num_mirror, stale_num] {
            fs::write(device.join("brightness"), "0").unwrap();
        }
        assert_eq!(
            monitor.poll(SOURCES, root, false),
            vec![Event::Lock {
                key: LockKey::Num,
                enabled: false,
            }]
        );
    }

    #[test]
    fn one_changing_lock_led_stays_responsive_with_a_lagging_mirror() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let caps = write_device(root, "leds/input1::capslock", "0");
        let caps_mirror = write_device(root, "leds/input2::capslock", "0");
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        let toggle = |monitor: &mut Monitor, enabled: bool| {
            fs::write(caps.join("brightness"), if enabled { "1" } else { "0" }).unwrap();
            assert_eq!(
                monitor.poll(SOURCES, root, false),
                vec![Event::Lock {
                    key: LockKey::Caps,
                    enabled,
                }]
            );
        };
        toggle(&mut monitor, true);
        toggle(&mut monitor, false);
        toggle(&mut monitor, true);

        fs::write(caps_mirror.join("brightness"), "1").unwrap();
        assert!(monitor.poll(SOURCES, root, false).is_empty());
        toggle(&mut monitor, false);
    }

    #[test]
    fn lock_led_hotplug_and_conflicting_deltas_stay_silent() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let num = write_device(root, "leds/input1::numlock", "0");
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        let mirror = write_device(root, "leds/input2::numlock", "1");
        assert!(monitor.poll(SOURCES, root, true).is_empty());
        fs::write(num.join("brightness"), "1").unwrap();
        fs::write(mirror.join("brightness"), "0").unwrap();
        assert!(monitor.poll(SOURCES, root, false).is_empty());

        fs::remove_dir_all(mirror).unwrap();
        assert!(monitor.poll(SOURCES, root, true).is_empty());
        fs::remove_dir_all(num).unwrap();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        let replacement = write_device(root, "leds/input3::numlock", "1");
        assert!(monitor.poll(SOURCES, root, true).is_empty());
        fs::write(replacement.join("brightness"), "0").unwrap();
        assert_eq!(
            monitor.poll(SOURCES, root, false),
            vec![Event::Lock {
                key: LockKey::Num,
                enabled: false,
            }]
        );
    }

    #[test]
    fn accepts_only_backlight_changes_or_hotplug_fields() {
        assert!(is_backlight_event(
            b"change@/devices/panel\0ACTION=change\0SUBSYSTEM=backlight\0"
        ));
        assert!(is_backlight_event(
            b"remove@/devices/panel\0ACTION=remove\0SUBSYSTEM=backlight\0"
        ));
        assert!(!is_backlight_event(
            b"change@/devices/leds\0ACTION=change\0SUBSYSTEM=leds\0"
        ));
        assert!(!is_backlight_event(
            b"change@/devices/panel\0SUBSYSTEM=backlight\0"
        ));
    }

    #[test]
    fn hotplug_ignores_new_devices_until_their_second_valid_reading() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        let device = write_device(root, "backlight/panel", "2");
        fs::write(device.join("max_brightness"), "0").unwrap();
        assert!(monitor.poll(SOURCES, root, true).is_empty());

        fs::write(device.join("max_brightness"), "4").unwrap();
        assert!(monitor.poll(SOURCES, root, false).is_empty());
        fs::write(device.join("brightness"), "4").unwrap();
        assert_eq!(
            monitor.poll(SOURCES, root, false),
            vec![Event::Brightness(100)]
        );

        fs::remove_file(device.join("brightness")).unwrap();
        assert!(monitor.poll(SOURCES, root, false).is_empty());
    }
}
