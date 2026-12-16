use std::{collections::HashSet, process::Stdio, time::Duration};

use serde_json::Value;
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::watch,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::config::{IdleInhibitor, IdleRule};

mod mpris;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DUMP_BYTES: u64 = 8 * 1024 * 1024;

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
    tokio::join!(
        async {
            if pipewire_enabled {
                observe_pipewire(&updates).await;
            }
        },
        async {
            if media_enabled {
                mpris::observe(&updates).await;
            }
        },
    );
}

async fn observe_pipewire(updates: &watch::Sender<Activity>) {
    let mut ticker = interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut health = None;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = updates.closed() => return,
        }
        let audio = timeout(QUERY_TIMEOUT, pipewire()).await.ok().flatten();
        report_health("PipeWire", &mut health, audio.is_some());
        let (playback, recording) = audio.unzip();
        updates.send_if_modified(|activity| {
            let changed = (activity.playback, activity.recording) != (playback, recording);
            activity.playback = playback;
            activity.recording = recording;
            changed
        });
    }
}

fn report_health(source: &str, health: &mut Option<bool>, ready: bool) {
    if Some(ready) != *health {
        if ready {
            eprintln!("cubicle: {source} idle protection ready");
        } else {
            eprintln!("cubicle: {source} idle protection unavailable; affected rules are paused");
        }
        *health = Some(ready);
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
