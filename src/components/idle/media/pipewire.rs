use std::{
    collections::{HashMap, HashSet},
    io,
    process::Stdio,
    time::Duration,
};

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::Command,
    sync::watch,
    time::{sleep, timeout},
};

use super::{Activity, QUERY_TIMEOUT, report_health};

const MAX_DUMP_BYTES: usize = 8 * 1024 * 1024;
const MAX_OBJECTS: usize = 8192;
const RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(30);

pub(super) async fn observe(updates: &watch::Sender<Activity>) {
    let mut health = None;
    let mut retry = RETRY;
    loop {
        tokio::select! {
            _ = updates.closed() => return,
            _ = monitor(updates, &mut health, &mut retry) => {}
        }
        publish(updates, &mut health, None);
        tokio::select! {
            _ = updates.closed() => return,
            _ = sleep(retry) => {}
        }
        retry = (retry * 2).min(MAX_RETRY);
    }
}

async fn monitor(
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
    retry: &mut Duration,
) -> io::Result<()> {
    let mut command = Command::new("pw-dump");
    command
        .args(["--monitor", "--no-colors"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    crate::local_process::terminate_with_parent(&mut command);
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("pw-dump stdout unavailable"))?;

    tokio::select! {
        // A descendant accidentally inheriting stdout must not leave stale state
        // behind after the actual observer exits.
        biased;
        _ = child.wait() => Err(io::Error::other("pw-dump exited")),
        result = observe_stream(stdout, updates, health, retry) => result,
    }
}

async fn observe_stream(
    input: impl AsyncRead + Unpin,
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
    retry: &mut Duration,
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    let mut graph = Graph::default();
    timeout(QUERY_TIMEOUT, async {
        while !graph.ready {
            graph.apply(&read_batch(&mut reader).await?)?;
        }
        Ok::<(), io::Error>(())
    })
    .await??;

    *retry = RETRY;
    publish(updates, health, Some(graph.activity()));
    loop {
        if graph.apply(&read_batch(&mut reader).await?)? {
            publish(updates, health, Some(graph.activity()));
        }
    }
}

fn publish(
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
    audio: Option<(bool, bool)>,
) {
    report_health("PipeWire", health, audio.is_some());
    let (playback, recording) = audio.unzip();
    updates.send_if_modified(|activity| {
        let changed = (activity.playback, activity.recording) != (playback, recording);
        activity.playback = playback;
        activity.recording = recording;
        changed
    });
}

async fn read_batch(reader: &mut BufReader<impl AsyncRead + Unpin>) -> io::Result<Vec<Value>> {
    let mut whitespace = 0;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match available
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
        {
            Some(start) if available[start] == b'[' => {
                reader.consume(start + 1);
                break;
            }
            Some(_) => return Err(invalid_graph()),
            None => {
                let length = available.len();
                whitespace += length;
                if whitespace > MAX_DUMP_BYTES {
                    return Err(invalid_graph());
                }
                reader.consume(length);
            }
        }
    }
    // Healthy monitors may sit idle indefinitely between arrays. Once a frame
    // starts, bound both its size and the time spent holding a partial graph.
    let frame = timeout(QUERY_TIMEOUT, read_array(reader, MAX_DUMP_BYTES)).await??;
    serde_json::from_slice(&frame).map_err(io::Error::from)
}

async fn read_array(
    reader: &mut BufReader<impl AsyncRead + Unpin>,
    limit: usize,
) -> io::Result<Vec<u8>> {
    let (mut depth, mut quoted, mut escaped) = (1_usize, false, false);
    let mut frame = vec![b'['];
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }

        let mut consumed = 0;
        for byte in available.iter().copied() {
            consumed += 1;
            if frame.len() + consumed > limit {
                return Err(invalid_graph());
            }
            match (quoted, escaped, byte) {
                (true, true, _) => escaped = false,
                (true, false, b'\\') => escaped = true,
                (_, _, b'"') => quoted = !quoted,
                (false, _, b'[') => depth += 1,
                (false, _, b']') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        frame.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if depth == 0 {
            return Ok(frame);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object {
    Audio { recording: bool },
    Link { input: u64, output: u64 },
}

#[derive(Default)]
struct Graph {
    objects: HashMap<u64, Object>,
    ready: bool,
}

impl Graph {
    fn apply(&mut self, batch: &[Value]) -> io::Result<bool> {
        let mut changed = false;
        for value in batch {
            let id = value["id"].as_u64().ok_or_else(invalid_graph)?;
            let object = match value["type"].as_str() {
                Some("PipeWire:Interface:Core") if id == 0 => {
                    self.ready = value["info"].is_object();
                    if !self.ready {
                        return Err(invalid_graph());
                    }
                    None
                }
                Some("PipeWire:Interface:Node") => audio_node(&value["info"])?,
                Some("PipeWire:Interface:Link") => link(&value["info"])?,
                Some(_) => None,
                None if value.get("info") == Some(&Value::Null)
                    || value.get("props") == Some(&Value::Null)
                    || value.as_object().is_some_and(|fields| fields.len() == 1) =>
                {
                    if id == 0 && self.ready {
                        return Err(invalid_graph());
                    }
                    None
                }
                None => return Err(invalid_graph()),
            };
            changed |= match object {
                Some(object) => {
                    let previous = self.objects.insert(id, object);
                    previous != Some(object)
                }
                None => self.objects.remove(&id).is_some(),
            };
            if self.objects.len() > MAX_OBJECTS {
                return Err(invalid_graph());
            }
        }
        Ok(changed)
    }

    fn activity(&self) -> (bool, bool) {
        let linked: HashSet<_> = self
            .objects
            .values()
            .filter_map(|object| match object {
                Object::Link { input, output } => Some([*input, *output]),
                Object::Audio { .. } => None,
            })
            .flatten()
            .collect();
        let (mut playback, mut recording) = (false, false);
        for id in linked {
            if let Some(Object::Audio { recording: input }) = self.objects.get(&id) {
                playback |= !input;
                recording |= input;
                if playback && recording {
                    break;
                }
            }
        }
        (playback, recording)
    }
}

fn audio_node(info: &Value) -> io::Result<Option<Object>> {
    if info["state"].as_str().ok_or_else(invalid_graph)? != "running" {
        return Ok(None);
    }
    let properties = &info["props"];
    let is_monitor = properties["stream.monitor"] == true || properties["stream.monitor"] == "true";
    let is_dummy = [
        "application.name",
        "application.process.binary",
        "node.name",
    ]
    .into_iter()
    .filter_map(|key| properties[key].as_str())
    .any(|name| matches!(name, "speech-dispatcher-dummy" | "sd_dummy"));
    if is_monitor || is_dummy {
        return Ok(None);
    }

    let muted = info["params"]["Props"]
        .as_array()
        .is_some_and(|params| params.iter().any(|prop| prop["mute"] == true));
    Ok(match properties["media.class"].as_str() {
        Some("Stream/Input/Audio") => Some(Object::Audio { recording: true }),
        Some("Stream/Output/Audio") if !muted => Some(Object::Audio { recording: false }),
        _ => None,
    })
}

fn link(info: &Value) -> io::Result<Option<Object>> {
    if info["state"].as_str().ok_or_else(invalid_graph)? != "active" {
        return Ok(None);
    }
    Ok(Some(Object::Link {
        input: info["input-node-id"].as_u64().ok_or_else(invalid_graph)?,
        output: info["output-node-id"].as_u64().ok_or_else(invalid_graph)?,
    }))
}

fn invalid_graph() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or oversized PipeWire graph",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn core() -> Value {
        json!({"id": 0, "type": "PipeWire:Interface:Core", "info": {}})
    }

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

    fn active_link(id: u64, input: u64, output: u64) -> Value {
        json!({
            "id": id,
            "type": "PipeWire:Interface:Link",
            "info": {"state": "active", "input-node-id": input, "output-node-id": output}
        })
    }

    #[test]
    fn pipewire_reconciles_activity_from_replacements_and_removals() {
        let playback = |muted| node(10, "running", "Stream/Output/Audio", "player", muted);
        let recorder = node(11, "running", "Stream/Input/Audio", "recorder", true);
        let mut graph = Graph::default();
        // A removal can be emitted before the first synchronized snapshot.
        graph.apply(&[json!({"id": 20, "info": null})]).unwrap();
        assert!(!graph.ready);
        graph
            .apply(&[core(), playback(false), recorder, active_link(12, 14, 10)])
            .unwrap();
        assert!(graph.ready);
        assert_eq!(graph.activity(), (true, false));

        graph
            .apply(&[playback(true), active_link(13, 11, 15)])
            .unwrap();
        assert_eq!(graph.activity(), (false, true));
        graph
            .apply(&[playback(false), json!({"id": 13, "info": null})])
            .unwrap();
        assert_eq!(graph.activity(), (true, false));
        graph.apply(&[json!({"id": 10, "props": null})]).unwrap();
        assert_eq!(graph.activity(), (false, false));
        assert!(!graph.apply(&[json!({"id": 200})]).unwrap());
    }

    #[test]
    fn pipewire_filters_muted_idle_unlinked_monitor_and_dummy_streams() {
        let mut monitor = node(15, "running", "Stream/Input/Audio", "monitor", false);
        monitor["info"]["props"]["stream.monitor"] = json!("true");
        let mut graph = Graph::default();
        graph
            .apply(&[
                core(),
                node(10, "running", "Stream/Output/Audio", "muted", true),
                active_link(30, 20, 10),
                node(11, "running", "Stream/Output/Audio", "sd_dummy", false),
                active_link(31, 20, 11),
                node(12, "idle", "Stream/Output/Audio", "idle", false),
                active_link(32, 20, 12),
                node(13, "running", "Stream/Input/Audio", "unlinked", false),
                monitor,
                active_link(33, 15, 21),
            ])
            .unwrap();
        assert_eq!(graph.activity(), (false, false));
    }

    #[tokio::test]
    async fn pipewire_frames_concatenated_arrays_and_rejects_invalid_input() {
        let fixture = br#"
        [
          {"id": 1, "type": "other ] \" [", "props": {"a": ["nested"]}}
        ][{"id": 1,"props": null}]
        ["#;
        let mut reader = BufReader::with_capacity(5, &fixture[..]);
        assert_eq!(read_batch(&mut reader).await.unwrap().len(), 1);
        assert_eq!(
            read_batch(&mut reader).await.unwrap(),
            [json!({"id": 1, "props": null})],
        );
        assert_eq!(
            read_batch(&mut reader).await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );

        let mut reader = BufReader::new(&b"1, 2, 3]"[..]);
        assert_eq!(
            read_array(&mut reader, 6).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData,
        );
        let mut reader = BufReader::new(&b"[invalid]"[..]);
        assert_eq!(
            read_batch(&mut reader).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData,
        );
    }
}
