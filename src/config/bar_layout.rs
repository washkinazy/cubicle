use std::collections::BTreeSet;

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
pub enum BarItem {
    Launcher,
    Workspaces,
    Clock,
    ControlCenter,
    Audio,
    Bluetooth,
    Network,
    SystemTray,
    SessionMenu,
    Wallpaper,
    Clipboard,
    Notifications,
    KeepAwake,
    NightLight,
    #[serde(rename = "|")]
    Divider,
}

impl BarItem {
    fn name(self) -> &'static str {
        match self {
            Self::Launcher => "launcher",
            Self::Workspaces => "workspaces",
            Self::Clock => "clock",
            Self::ControlCenter => "control-center",
            Self::Audio => "audio",
            Self::Bluetooth => "bluetooth",
            Self::Network => "network",
            Self::SystemTray => "system-tray",
            Self::SessionMenu => "session-menu",
            Self::Wallpaper => "wallpaper",
            Self::Clipboard => "clipboard",
            Self::Notifications => "notifications",
            Self::KeepAwake => "keep-awake",
            Self::NightLight => "night-light",
            Self::Divider => "|",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarLayout {
    pub left: Vec<BarItem>,
    pub middle: Vec<BarItem>,
    pub right: Vec<BarItem>,
}

impl Default for BarLayout {
    fn default() -> Self {
        use BarItem::*;
        Self {
            left: vec![Workspaces],
            middle: vec![Clock],
            right: vec![
                ControlCenter,
                Audio,
                Bluetooth,
                Network,
                Clipboard,
                Notifications,
                SystemTray,
                Divider,
                SessionMenu,
            ],
        }
    }
}

impl BarLayout {
    pub fn contains(&self, item: BarItem) -> bool {
        self.left.contains(&item) || self.middle.contains(&item) || self.right.contains(&item)
    }

    pub(super) fn validate(&self) -> super::Result<()> {
        let mut seen = BTreeSet::new();
        for (region, items) in [
            ("left", &self.left),
            ("middle", &self.middle),
            ("right", &self.right),
        ] {
            if items.len() > 32 {
                return Err(format!("bar.{region} accepts up to 32 items").into());
            }
            for &item in items {
                if item != BarItem::Divider && !seen.insert(item) {
                    return Err(format!("place the bar module '{}' only once", item.name()).into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn from_legacy(modules: LegacyModules) -> Self {
        use BarItem::*;
        let mut left = vec![Launcher];
        left.extend(modules.workspaces.then_some(Workspaces));
        let middle = modules.clock.then_some(Clock).into_iter().collect();
        let mut right = if modules.control_center {
            vec![ControlCenter, Clipboard, Notifications]
        } else {
            vec![Wallpaper, Clipboard, NightLight, Notifications, KeepAwake]
        };
        right.extend(modules.audio.then_some(Audio));
        right.extend(modules.bluetooth.then_some(Bluetooth));
        right.extend(modules.network.then_some(Network));
        right.extend(modules.tray.then_some(SystemTray));
        right.push(SessionMenu);
        Self {
            left,
            middle,
            right,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct LegacyModules {
    workspaces: bool,
    clock: bool,
    tray: bool,
    network: bool,
    control_center: bool,
    bluetooth: bool,
    audio: bool,
}

impl Default for LegacyModules {
    fn default() -> Self {
        Self {
            workspaces: true,
            clock: true,
            tray: true,
            network: true,
            control_center: true,
            bluetooth: true,
            audio: true,
        }
    }
}
