//! Bounded, on-demand DBusMenu requests for an authenticated StatusNotifier item.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use tokio::time::timeout;
use zbus::{Array, Connection, Dict, OwnedVariant, Variant};

use super::{Item, bounded_body};

const MENU: &str = "com.canonical.dbusmenu";
const MAX_BODY: usize = 256 * 1024;
const MAX_ROWS: usize = 96;
const MAX_LABEL_CHARS: usize = 160;
const ABOUT_TIMEOUT: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(750);
const PROPS: [&str; 7] = [
    "label",
    "enabled",
    "visible",
    "type",
    "toggle-type",
    "toggle-state",
    "children-display",
];

type RawLayout = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Check(i32),
    Radio(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub submenu: bool,
    pub toggle: Option<Toggle>,
}

pub(super) async fn fetch(
    bus: &Connection,
    item: &Item,
    parent: i32,
) -> zbus::Result<Vec<MenuEntry>> {
    let path = item
        .menu
        .as_ref()
        .ok_or(zbus::Error::MissingParameter("tray menu object path"))?;
    let owner = item.target.owner.as_str();
    // Some implementations expose GetLayout without AboutToShow. Try it with
    // a short deadline so one client cannot slow the shell's menu indefinitely.
    let _ = timeout(
        ABOUT_TIMEOUT,
        bus.call_method(
            Some(owner),
            path.as_str(),
            Some(MENU),
            "AboutToShow",
            &(parent,),
        ),
    )
    .await;
    let reply = timeout(
        REQUEST_TIMEOUT,
        bus.call_method(
            Some(owner),
            path.as_str(),
            Some(MENU),
            "GetLayout",
            &(parent, 1_i32, PROPS.as_slice()),
        ),
    )
    .await
    .map_err(|_| zbus::Error::Failure("tray menu request timed out".into()))??;
    let (_, (returned_parent, _, children)): (u32, RawLayout) = bounded_body(&reply, MAX_BODY)?;
    if returned_parent != parent || children.len() > MAX_ROWS {
        return Err(zbus::Error::Failure("invalid tray menu page".into()));
    }
    entries(&children, parent)
}

pub(super) async fn click(bus: &Connection, item: &Item, id: i32) -> zbus::Result<()> {
    let path = item
        .menu
        .as_ref()
        .ok_or(zbus::Error::MissingParameter("tray menu object path"))?;
    timeout(
        REQUEST_TIMEOUT,
        bus.call_method(
            Some(item.target.owner.as_str()),
            path.as_str(),
            Some(MENU),
            "Event",
            &(id, "clicked", Variant::from(0_i32), 0_u32),
        ),
    )
    .await
    .map_err(|_| zbus::Error::Failure("tray menu action timed out".into()))??;
    Ok(())
}

fn entries(children: &[OwnedVariant], parent: i32) -> zbus::Result<Vec<MenuEntry>> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for child in children {
        let Some(entry) = entry(child) else { continue };
        if entry.id == parent || !seen.insert(entry.id) {
            return Err(zbus::Error::Failure("ambiguous tray menu IDs".into()));
        }
        if entry.separator
            && entries
                .last()
                .is_none_or(|entry: &MenuEntry| entry.separator)
        {
            continue;
        }
        entries.push(entry);
    }
    if entries.last().is_some_and(|entry| entry.separator) {
        entries.pop();
    }
    Ok(entries)
}

fn entry(mut value: &Variant<'_>) -> Option<MenuEntry> {
    // Each GetLayout child is a variant containing (ia{sv}av).
    if let Variant::Variant(inner) = value {
        value = inner;
    }
    let Variant::Structure(node) = value else {
        return None;
    };
    let [id, props, children] = node.fields() else {
        return None;
    };
    let id = i32::try_from(id).ok()?;
    let props = <&Dict<'_, '_>>::try_from(props).ok()?;
    if !read_bool(props, "visible", true) || id < 0 {
        return None;
    }
    let separator = read_string(props, "type") == Some("separator");
    let label = if separator {
        String::new()
    } else {
        clean_label(read_string(props, "label")?)
    };
    if label.is_empty() && !separator {
        return None;
    }
    let toggle_state = property(props, "toggle-state")
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(-1);
    let toggle = match read_string(props, "toggle-type") {
        Some("checkmark") => Some(Toggle::Check(toggle_state)),
        Some("radio") => Some(Toggle::Radio(toggle_state)),
        _ => None,
    };
    let submenu = read_string(props, "children-display") == Some("submenu")
        || <&Array<'_>>::try_from(children).is_ok_and(|children| !children.is_empty());
    Some(MenuEntry {
        id,
        label,
        enabled: !separator && read_bool(props, "enabled", true),
        separator,
        submenu,
        toggle,
    })
}

fn property<'a>(props: &'a Dict<'_, '_>, key: &str) -> Option<&'a Variant<'a>> {
    let (_, value) = props
        .iter()
        .find(|(name, _)| <&str>::try_from(*name) == Ok(key))?;
    if let Variant::Variant(value) = value {
        Some(value)
    } else {
        Some(value)
    }
}

fn read_string<'a>(props: &'a Dict<'_, '_>, key: &str) -> Option<&'a str> {
    <&str>::try_from(property(props, key)?).ok()
}

fn read_bool(props: &Dict<'_, '_>, key: &str, default: bool) -> bool {
    property(props, key).map_or(default, |value| bool::try_from(value).unwrap_or(false))
}

fn clean_label(label: &str) -> String {
    let mut characters = label.chars().peekable();
    let mut result = String::new();
    let mut length = 0;
    while let Some(character) = characters.next() {
        if character == '_' && characters.next_if_eq(&'_').is_none() {
            continue;
        }
        if !character.is_control() {
            result.push(character);
            length += 1;
            if length == MAX_LABEL_CHARS {
                break;
            }
        }
    }
    result.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_drop_mnemonics_and_are_bounded() {
        assert_eq!(clean_label("_Next__track\n"), "Next_track");
        assert_eq!(
            clean_label(&"é".repeat(200)).chars().count(),
            MAX_LABEL_CHARS
        );
    }

    fn row(id: i32, properties: HashMap<&str, Variant<'_>>) -> OwnedVariant {
        Variant::new((id, properties, Vec::<OwnedVariant>::new()))
            .try_to_owned()
            .unwrap()
    }

    #[test]
    fn resolves_visible_rows_and_rejects_ambiguous_ids() {
        let rows = [
            row(1, HashMap::from([("type", Variant::from("separator"))])),
            row(
                2,
                HashMap::from([
                    ("label", Variant::from("Hidden")),
                    ("visible", Variant::from(false)),
                ]),
            ),
            row(
                3,
                HashMap::from([
                    ("label", Variant::from("_Play")),
                    ("enabled", Variant::from(false)),
                    ("toggle-type", Variant::from("checkmark")),
                    ("toggle-state", Variant::from(1_i32)),
                ]),
            ),
            row(
                4,
                HashMap::from([
                    ("label", Variant::from("Options")),
                    ("children-display", Variant::from("submenu")),
                ]),
            ),
        ];
        let parsed = entries(&rows, 0).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].label, "Play");
        assert_eq!(parsed[0].toggle, Some(Toggle::Check(1)));
        assert!(!parsed[0].enabled);
        assert!(parsed[1].submenu);
        assert!(
            entries(
                &[row(4, HashMap::from([("label", Variant::from("Invalid"))]))],
                4
            )
            .is_err()
        );
    }
}
