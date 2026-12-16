use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::SinkExt;
use iced::{futures::Stream, stream};
use tokio::time::{MissedTickBehavior, interval};

use super::{Event, LockKey};

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const RESCAN_TICKS: usize = 10;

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
    ticks: usize,
}

pub(super) fn subscribe(sources: &Sources) -> impl Stream<Item = Event> + use<> {
    let sources = *sources;
    stream::channel(8, async move |mut sender| {
        let mut timer = interval(POLL_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut monitor = Monitor::default();
        loop {
            timer.tick().await;
            let task = tokio::task::spawn_blocking(move || {
                let events = monitor.poll(sources, Path::new("/sys/class"));
                (monitor, events)
            });
            let Ok((next_monitor, events)) = task.await else {
                return;
            };
            monitor = next_monitor;
            for event in events {
                if sender.send(event).await.is_err() {
                    return;
                }
            }
            if sender.is_closed() {
                return;
            }
        }
    })
}

impl Monitor {
    fn poll(&mut self, sources: Sources, class_dir: &Path) -> Vec<Event> {
        if self.ticks == 0 {
            self.devices = discover(sources, class_dir);
        }
        self.ticks = (self.ticks + 1) % RESCAN_TICKS;

        let mut readings = BTreeMap::new();
        let mut events = Vec::new();
        for (path, device) in &self.devices {
            let Some(current) = read_device(path, *device) else {
                continue;
            };
            if let Some(&old) = self.readings.get(path)
                && current != old
            {
                let event = match device {
                    Device::Backlight => Event::Brightness(current),
                    Device::Lock(key) => Event::Lock {
                        key: *key,
                        enabled: current != 0,
                    },
                };
                if !events.contains(&event) {
                    events.push(event);
                }
            }
            readings.insert(path.clone(), current);
        }
        self.readings = readings;
        events
    }
}

fn discover(sources: Sources, class_dir: &Path) -> BTreeMap<PathBuf, Device> {
    let mut devices = BTreeMap::new();

    if sources.brightness
        && let Ok(entries) = fs::read_dir(class_dir.join("backlight"))
    {
        devices.extend(
            entries
                .flatten()
                .map(|entry| (entry.path(), Device::Backlight)),
        );
    }
    if sources.lock_keys
        && let Ok(entries) = fs::read_dir(class_dir.join("leds"))
    {
        devices.extend(entries.flatten().filter_map(|entry| {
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
        assert!(monitor.poll(SOURCES, root).is_empty());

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
            monitor.poll(SOURCES, root),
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
        assert!(monitor.poll(SOURCES, root).is_empty());
    }

    #[test]
    fn hotplug_ignores_new_devices_until_their_second_valid_reading() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut monitor = Monitor::default();
        assert!(monitor.poll(SOURCES, root).is_empty());

        let device = write_device(root, "backlight/panel", "2");
        fs::write(device.join("max_brightness"), "0").unwrap();
        for _ in 0..RESCAN_TICKS {
            assert!(monitor.poll(SOURCES, root).is_empty());
        }

        fs::write(device.join("max_brightness"), "4").unwrap();
        assert!(monitor.poll(SOURCES, root).is_empty());
        fs::write(device.join("brightness"), "4").unwrap();
        assert_eq!(monitor.poll(SOURCES, root), vec![Event::Brightness(100)]);

        fs::remove_file(device.join("brightness")).unwrap();
        assert!(monitor.poll(SOURCES, root).is_empty());
    }
}
