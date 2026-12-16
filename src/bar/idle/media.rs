use std::{collections::HashSet, process::Stdio, time::Duration};

use futures::{StreamExt, stream};
use serde_json::Value;
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::watch,
    time::{MissedTickBehavior, interval, timeout},
};
use zbus::{Connection, fdo::DBusProxy, zvariant::OwnedValue};

use crate::config::{IdleInhibitor, IdleRule};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DUMP_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MPRIS_PLAYERS: usize = 32;
const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Activity {
    playback: Option<bool>,
    recording: Option<bool>,
    media: Option<bool>,
}

impl Activity {
    pub fn blocks(self, rule: &IdleRule) -> bool {
        rule.inhibit_when.iter().any(|inhibitor| {
            let active = match inhibitor {
                IdleInhibitor::Playback => self.playback,
                IdleInhibitor::Recording => self.recording,
                IdleInhibitor::Media => self.media,
            };
            // Keep protected rules disarmed until their observers can confirm inactivity.
            active != Some(false)
        })
    }
}

pub(super) async fn observe(rules: Vec<IdleRule>, updates: watch::Sender<Activity>) {
    let pipewire_enabled = rules.iter().any(|rule| {
        rule.inhibit_when
            .iter()
            .any(|source| matches!(source, IdleInhibitor::Playback | IdleInhibitor::Recording))
    });
    let media_enabled = rules
        .iter()
        .any(|rule| rule.inhibit_when.contains(&IdleInhibitor::Media));
    if !pipewire_enabled && !media_enabled {
        return;
    }

    let mut ticker = interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut bus = None;
    let mut observer_health = [None; 2];
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = updates.closed() => return,
        }

        let (audio, media) = tokio::join!(
            async {
                if pipewire_enabled {
                    Some(timeout(QUERY_TIMEOUT, pipewire()).await.ok().flatten())
                } else {
                    None
                }
            },
            async {
                if !media_enabled {
                    return None;
                }
                let current = timeout(QUERY_TIMEOUT, mpris(&mut bus)).await.ok().flatten();
                if current.is_none() {
                    bus = None;
                }
                Some(current)
            }
        );
        let health = [
            audio.map(|value| value.is_some()),
            media.map(|value| value.is_some()),
        ];
        for (index, source) in ["PipeWire", "MPRIS"].into_iter().enumerate() {
            if health[index] != observer_health[index] {
                if health[index] == Some(true) {
                    eprintln!("cubicle: {source} idle protection ready");
                } else if health[index] == Some(false) {
                    eprintln!(
                        "cubicle: {source} idle protection unavailable; affected rules are paused"
                    );
                }
            }
        }
        observer_health = health;
        let audio = audio.flatten();
        updates.send_if_modified(|old| {
            let current = Activity {
                playback: audio.map(|(playback, _)| playback),
                recording: audio.map(|(_, recording)| recording),
                media: media.flatten(),
            };
            let changed = *old != current;
            *old = current;
            changed
        });
    }
}

async fn pipewire() -> Option<(bool, bool)> {
    let mut child = Command::new("pw-dump")
        .arg("--no-colors")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut output = Vec::new();
    child
        .stdout
        .take()?
        .take(MAX_DUMP_BYTES + 1)
        .read_to_end(&mut output)
        .await
        .ok()?;
    if output.len() as u64 > MAX_DUMP_BYTES || !child.wait().await.ok()?.success() {
        return None;
    }
    parse_pipewire(&serde_json::from_slice(&output).ok()?)
}

fn parse_pipewire(snapshot: &Value) -> Option<(bool, bool)> {
    let objects = snapshot.as_array()?;
    let mut linked = HashSet::new();
    for object in objects {
        let info = &object["info"];
        if object["type"] == "PipeWire:Interface:Link" && info["state"] == "active" {
            linked.extend(
                ["input-node-id", "output-node-id"]
                    .into_iter()
                    .filter_map(|key| info[key].as_u64()),
            );
        }
    }

    let (mut playback, mut recording) = (false, false);
    for object in objects {
        let info = &object["info"];
        if object["type"] != "PipeWire:Interface:Node"
            || info["state"] != "running"
            || !object["id"].as_u64().is_some_and(|id| linked.contains(&id))
        {
            continue;
        }
        let properties = &info["props"];
        let is_monitor =
            properties["stream.monitor"] == true || properties["stream.monitor"] == "true";
        let is_dummy = [
            "application.name",
            "application.process.binary",
            "node.name",
        ]
        .into_iter()
        .filter_map(|key| properties[key].as_str())
        .any(|name| matches!(name, "speech-dispatcher-dummy" | "sd_dummy"));
        if is_monitor || is_dummy {
            continue;
        }

        match properties["media.class"].as_str() {
            Some("Stream/Input/Audio") => recording = true,
            Some("Stream/Output/Audio") => {
                let muted = info["params"]["Props"]
                    .as_array()
                    .is_some_and(|params| params.iter().any(|prop| prop["mute"] == true));
                playback |= !muted;
            }
            _ => {}
        }
    }
    Some((playback, recording))
}

async fn mpris(bus: &mut Option<Connection>) -> Option<bool> {
    if bus.is_none() {
        *bus = Some(Connection::session().await.ok()?);
    }
    let bus = bus.as_ref()?;
    let players: Vec<_> = DBusProxy::new(bus)
        .await
        .ok()?
        .list_names()
        .await
        .ok()?
        .into_iter()
        .filter(|name| name.as_str().starts_with(MPRIS_PREFIX))
        .take(MAX_MPRIS_PLAYERS + 1)
        .collect();
    if players.len() > MAX_MPRIS_PLAYERS {
        return None;
    }

    let mut results = stream::iter(players)
        .map(|name| async move {
            let response = bus
                .call_method(
                    Some(name),
                    "/org/mpris/MediaPlayer2",
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.mpris.MediaPlayer2.Player", "PlaybackStatus"),
                )
                .await
                .ok()?;
            let body = response.body();
            if body.len() > 1024 {
                return None;
            }
            let value: OwnedValue = body.deserialize().ok()?;
            match String::try_from(value).ok()?.as_str() {
                "Playing" => Some(true),
                "Paused" | "Stopped" => Some(false),
                _ => None,
            }
        })
        .buffer_unordered(8);
    let mut known = true;
    while let Some(result) = results.next().await {
        match result {
            Some(true) => return Some(true),
            Some(false) => {}
            None => known = false,
        }
    }
    known.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: u64, state: &str, class: &str, name: &str, muted: bool) -> Value {
        json!({
            "id": id,
            "type": "PipeWire:Interface:Node",
            "info": {
                "state": state,
                "props": {"media.class": class, "node.name": name},
                "params": {"Props": [{"mute": muted}]}
            }
        })
    }

    fn link(input: u64, output: u64, state: &str) -> Value {
        json!({
            "type": "PipeWire:Interface:Link",
            "info": {"state": state, "input-node-id": input, "output-node-id": output}
        })
    }

    #[test]
    fn pipewire_recognizes_linked_playback_and_recording() {
        let player = node(10, "running", "Stream/Output/Audio", "player", false);
        let recorder = node(11, "running", "Stream/Input/Audio", "recorder", true);
        let playback_link = link(20, 10, "active");
        let recording_link = link(11, 21, "active");

        assert_eq!(
            parse_pipewire(&json!([player, playback_link])),
            Some((true, false))
        );
        assert_eq!(
            parse_pipewire(&json!([recorder, recording_link])),
            Some((false, true))
        );
        assert_eq!(
            parse_pipewire(&json!([player, playback_link, recorder, recording_link])),
            Some((true, true))
        );
    }

    #[test]
    fn pipewire_ignores_inactive_and_background_audio() {
        let mut monitor = node(15, "running", "Stream/Input/Audio", "monitor", false);
        monitor["info"]["props"]["stream.monitor"] = json!("true");
        let snapshot = json!([
            node(10, "running", "Stream/Output/Audio", "muted", true),
            link(20, 10, "active"),
            node(11, "running", "Stream/Output/Audio", "sd_dummy", false),
            link(20, 11, "active"),
            node(12, "idle", "Stream/Output/Audio", "idle", false),
            link(20, 12, "active"),
            node(13, "running", "Stream/Input/Audio", "unlinked", false),
            node(14, "running", "Stream/Output/Audio", "paused", false),
            link(20, 14, "paused"),
            monitor,
            link(15, 21, "active")
        ]);
        assert_eq!(parse_pipewire(&snapshot), Some((false, false)));
        assert_eq!(parse_pipewire(&json!({})), None);
    }

    #[test]
    fn rules_only_check_their_selected_safeguards() {
        use IdleInhibitor::{Media, Playback, Recording};

        let activity = Activity {
            playback: Some(true),
            recording: Some(false),
            media: None,
        };
        let blocks = |activity: Activity, safeguards: &[IdleInhibitor]| {
            activity.blocks(&IdleRule {
                seconds: 60,
                command: vec![],
                action: Some(crate::config::IdleAction::Suspend),
                resume: vec![],
                inhibit_when: safeguards.to_vec(),
            })
        };

        assert!(!blocks(activity, &[]));
        assert!(blocks(activity, &[Playback]));
        assert!(!blocks(activity, &[Recording]));
        assert!(blocks(activity, &[Media]));
        assert!(blocks(activity, &[Recording, Media]));
        assert!(!blocks(
            Activity {
                media: Some(false),
                ..activity
            },
            &[Recording, Media]
        ));
        assert!(blocks(Activity::default(), &[Recording]));
    }
}
