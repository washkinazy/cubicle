use std::{
    hash::{Hash, Hasher},
    io,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use futures::SinkExt;
use iced::{futures::Stream, stream};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::watch,
    time::{sleep, timeout},
};

const RETRY_DELAY: Duration = Duration::from_secs(3);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LINE: u64 = 1024;
const MAX_OUTPUT: u64 = 16 * 1024;
const MAX_DEVICE_NAME: usize = 255;
const MAX_CHANNELS: usize = 32;
const NOMINAL_VOLUME: u32 = 65_536;

#[derive(Clone, Copy)]
pub(crate) struct Sources {
    pub output: bool,
    pub microphone: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    Sink,
    Source,
    Server,
    Ignored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Volume {
    pub percent: u16,
    pub muted: bool,
    pub channels: Vec<u32>,
}

impl Volume {
    pub fn can_raise(&self) -> bool {
        self.percent < 100 && self.channels.iter().all(|&value| value < NOMINAL_VOLUME)
    }

    fn adjusted_channels(&self, percent: u16) -> Vec<u32> {
        let target = u64::from(percent.min(100)) * u64::from(NOMINAL_VOLUME) / 100;
        let sum = self
            .channels
            .iter()
            .map(|&value| u64::from(value))
            .sum::<u64>();
        let Some(highest) = self
            .channels
            .iter()
            .copied()
            .max()
            .filter(|&value| value > 0)
        else {
            return vec![target as u32; self.channels.len()];
        };
        let desired = target * self.channels.len() as u64;
        let (numerator, denominator) =
            if desired * u64::from(highest) > u64::from(NOMINAL_VOLUME) * sum {
                (u64::from(NOMINAL_VOLUME), u64::from(highest))
            } else {
                (desired, sum)
            };
        self.channels
            .iter()
            .map(|&value| ((u64::from(value) * numerator + denominator / 2) / denominator) as u32)
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Device<T> {
    pub name: Arc<str>,
    pub state: T,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub output: Option<Device<Volume>>,
    pub microphone: Option<Device<bool>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Update {
    pub snapshot: Snapshot,
    pub confirmation: Option<u64>,
}

impl Snapshot {
    async fn refresh(&mut self, sources: Sources, trigger: Trigger) {
        let refresh_output = sources.output && matches!(trigger, Trigger::Server | Trigger::Sink);
        let refresh_microphone =
            sources.microphone && matches!(trigger, Trigger::Server | Trigger::Source);
        let (output, microphone) = tokio::join!(
            async {
                if refresh_output {
                    read_output().await.ok()
                } else {
                    None
                }
            },
            async {
                if refresh_microphone {
                    read_microphone().await.ok()
                } else {
                    None
                }
            },
        );
        if refresh_output {
            self.output = output;
        }
        if refresh_microphone {
            self.microphone = microphone;
        }
    }
}

struct Setup {
    sources: Sources,
    refresh: watch::Sender<Option<u64>>,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub fn new(sources: Sources) -> Option<Self> {
        (sources.output || sources.microphone).then(|| {
            Self(Arc::new(Setup {
                sources,
                refresh: watch::channel(None).0,
            }))
        })
    }

    pub fn confirm(&self, sequence: u64) {
        self.0.refresh.send_replace(Some(sequence));
    }

    pub fn stream(&self) -> impl Stream<Item = Update> + use<> {
        let sources = self.0.sources;
        let mut refresh = self.0.refresh.subscribe();
        stream::channel(8, async move |mut sender| {
            let mut snapshot = Snapshot::default();
            loop {
                let requested = if refresh.has_changed().unwrap_or(false) {
                    *refresh.borrow_and_update()
                } else {
                    None
                };
                if let Some(sequence) = requested
                    && !refresh_snapshot(&mut snapshot, &mut sender, sources, Some(sequence)).await
                {
                    return;
                }
                if let Ok(mut child) = pactl().arg("subscribe").spawn()
                    && let Some(stdout) = child.stdout.take()
                {
                    let mut events = BufReader::new(stdout);
                    let mut trigger = Trigger::Server;

                    loop {
                        let previous = snapshot.clone();
                        snapshot.refresh(sources, trigger).await;
                        if previous != snapshot
                            && sender
                                .send(Update {
                                    snapshot: snapshot.clone(),
                                    confirmation: None,
                                })
                                .await
                                .is_err()
                        {
                            return;
                        }

                        // Preserve the pending read while handling a command
                        // confirmation. A cancelled read_line can lose input.
                        let mut read = std::pin::pin!(read_event(&mut events));
                        let next = loop {
                            tokio::select! {
                                biased;
                                request = refresh.changed(), if refresh.has_changed().is_ok() => {
                                    if request.is_ok() {
                                        let sequence = *refresh.borrow_and_update();
                                        if !refresh_snapshot(&mut snapshot, &mut sender, sources, sequence).await {
                                            return;
                                        }
                                    }
                                }
                                event = &mut read => break event,
                            }
                        };
                        let Ok(Some(line)) = next else {
                            break;
                        };
                        trigger = event_trigger(&line).unwrap_or(Trigger::Ignored);
                    }
                }

                if snapshot != Snapshot::default() {
                    snapshot = Snapshot::default();
                    if sender
                        .send(Update {
                            snapshot: snapshot.clone(),
                            confirmation: None,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                if sender.is_closed() {
                    return;
                }
                sleep(RETRY_DELAY).await;
            }
        })
    }
}

async fn refresh_snapshot(
    snapshot: &mut Snapshot,
    sender: &mut futures::channel::mpsc::Sender<Update>,
    sources: Sources,
    confirmation: Option<u64>,
) -> bool {
    snapshot.refresh(sources, Trigger::Server).await;
    sender
        .send(Update {
            snapshot: snapshot.clone(),
            confirmation,
        })
        .await
        .is_ok()
}

#[derive(Clone, Debug)]
pub(crate) enum Action {
    OutputVolume {
        target: Device<Volume>,
        percent: u16,
    },
    OutputMute(Device<Volume>),
    MicrophoneMute(Device<bool>),
}

impl Action {
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::OutputVolume { target, .. } | Self::OutputMute(target) => {
                snapshot.output.as_ref() == Some(target)
            }
            Self::MicrophoneMute(target) => snapshot.microphone.as_ref() == Some(target),
        }
    }

    pub async fn apply(self) -> io::Result<()> {
        let (operation, device, values) = match self {
            Self::OutputVolume { target, percent } => {
                verify_device(&target, read_output().await?)?;
                let values = target
                    .state
                    .adjusted_channels(percent)
                    .into_iter()
                    .map(|value| value.to_string())
                    .collect();
                ("set-sink-volume", target.name, values)
            }
            Self::OutputMute(target) => {
                verify_device(&target, read_output().await?)?;
                (
                    "set-sink-mute",
                    target.name,
                    vec![mute_arg(target.state.muted)],
                )
            }
            Self::MicrophoneMute(target) => {
                verify_device(&target, read_microphone().await?)?;
                ("set-source-mute", target.name, vec![mute_arg(target.state)])
            }
        };
        let status = timeout(
            QUERY_TIMEOUT,
            pactl()
                .stdout(Stdio::null())
                .args([operation, &device])
                .args(values)
                .status(),
        )
        .await??;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("pactl rejected the audio change"))
        }
    }
}

fn mute_arg(previous: bool) -> String {
    u8::from(!previous).to_string()
}

fn verify_device<T: PartialEq>(target: &Device<T>, current: Device<T>) -> io::Result<()> {
    if target == &current {
        Ok(())
    } else {
        Err(io::Error::other("audio device changed"))
    }
}

fn pactl() -> Command {
    let mut command = Command::new("pactl");
    command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the child runs only syscall wrappers and constructs any errors
    // from raw OS codes between fork and exec. Checking the parent after
    // installing the signal covers the race where the parent already exited.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) == -1
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
    command
}

async fn query(operation: &str, device: Option<&str>) -> io::Result<String> {
    timeout(QUERY_TIMEOUT, async {
        let mut child = pactl().arg(operation).args(device).spawn()?;
        let Some(stdout) = child.stdout.take() else {
            return Err(io::Error::other("pactl stdout unavailable"));
        };
        let mut output = Vec::new();
        stdout.take(MAX_OUTPUT + 1).read_to_end(&mut output).await?;
        if output.len() as u64 > MAX_OUTPUT || !child.wait().await?.success() {
            return Err(io::Error::other("invalid pactl response"));
        }
        String::from_utf8(output).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    })
    .await?
}

async fn read_output() -> io::Result<Device<Volume>> {
    let name = default_device("get-default-sink").await?;
    let (volume, mute) = tokio::try_join!(
        query("get-sink-volume", Some(&name)),
        query("get-sink-mute", Some(&name)),
    )?;
    let state =
        parse_volume(&volume, &mute).ok_or_else(|| io::Error::other("invalid pactl volume"))?;
    Ok(Device { name, state })
}

async fn read_microphone() -> io::Result<Device<bool>> {
    let name = default_device("get-default-source").await?;
    let mute = query("get-source-mute", Some(&name)).await?;
    let state = parse_mute(&mute).ok_or_else(|| io::Error::other("invalid pactl mute"))?;
    Ok(Device { name, state })
}

async fn default_device(operation: &str) -> io::Result<Arc<str>> {
    let value = query(operation, None).await?;
    parse_device_name(&value).ok_or_else(|| io::Error::other("invalid default audio device name"))
}

fn parse_device_name(value: &str) -> Option<Arc<str>> {
    let value = value.trim();
    (value.len() <= MAX_DEVICE_NAME
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && value.bytes().any(|byte| !byte.is_ascii_digit()))
    .then(|| Arc::from(value))
}

fn parse_volume(volume: &str, mute: &str) -> Option<Volume> {
    let mut channels = Vec::new();
    let mut sum = 0u32;
    for channel in volume.lines().next()?.strip_prefix("Volume:")?.split(',') {
        let (_, values) = channel.split_once(':')?;
        let mut values = values.split('/');
        let raw = values.next()?.trim().parse::<u32>().ok()?;
        let percent = values
            .next()?
            .trim()
            .strip_suffix('%')?
            .parse::<u16>()
            .ok()?;
        if channels.len() == MAX_CHANNELS || raw > u32::MAX / 2 {
            return None;
        }
        sum += u32::from(percent);
        channels.push(raw);
    }
    let count = channels.len() as u32;
    let percent = ((sum + count / 2).checked_div(count)?) as u16;
    let muted = parse_mute(mute)?;
    Some(Volume {
        percent,
        muted,
        channels,
    })
}

fn parse_mute(mute: &str) -> Option<bool> {
    match mute.trim() {
        "Mute: yes" => Some(true),
        "Mute: no" => Some(false),
        _ => None,
    }
}

async fn read_event<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    let size = reader.take(MAX_LINE + 1).read_line(&mut line).await?;
    if size as u64 > MAX_LINE {
        return Err(io::Error::other("pactl event exceeds size limit"));
    }
    Ok((size != 0).then_some(line))
}

fn event_trigger(line: &str) -> Option<Trigger> {
    let mut words = line.split_ascii_whitespace();
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("Event"), Some("'change'" | "'new'" | "'remove'"), Some("on"), Some(target)) => {
            match target {
                "sink" => Some(Trigger::Sink),
                "source" => Some(Trigger::Source),
                "server" => Some(Trigger::Server),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_are_literal_and_cannot_resolve_as_aliases_or_options() {
        assert_eq!(
            parse_device_name("alsa_input.pci_00-1\n").as_deref(),
            Some("alsa_input.pci_00-1")
        );
        for invalid in [
            "",
            "5",
            "@DEFAULT_SOURCE@",
            "-foo",
            "a b",
            "source1\nsource2",
        ] {
            assert_eq!(parse_device_name(invalid), None);
        }
    }

    #[test]
    fn raising_volume_preserves_channel_ratios_with_a_per_channel_limit() {
        let volume = Volume {
            percent: 75,
            muted: false,
            channels: vec![32_768, 65_536],
        };
        assert!(!volume.can_raise());
        assert_eq!(volume.adjusted_channels(100), vec![32_768, 65_536]);
        let quieter = Volume {
            percent: 38,
            muted: false,
            channels: vec![16_384, 32_768],
        };
        assert!(quieter.can_raise());
        assert_eq!(quieter.adjusted_channels(75), vec![32_768, 65_536]);
        assert_eq!(mute_arg(false), "1");
        assert_eq!(mute_arg(true), "0");
    }

    #[test]
    fn changed_default_microphone_invalidates_action_and_preflight() {
        let old = Device {
            name: Arc::from("fixture_input"),
            state: true,
        };
        let other = Device {
            name: Arc::from("other_input"),
            state: true,
        };
        let action = Action::MicrophoneMute(old.clone());
        assert!(action.matches(&Snapshot {
            output: None,
            microphone: Some(old.clone())
        }));
        assert!(!action.matches(&Snapshot {
            output: None,
            microphone: Some(other.clone())
        }));
        assert!(verify_device(&old, other).is_err());
    }

    #[test]
    fn parses_balanced_and_multichannel_volume_with_mute() {
        let stereo = "Volume: front-left: 32768 /  50% / -18.06 dB, front-right: 32768 / 50% / -18.06 dB\n        balance 0.00\n";
        assert_eq!(
            parse_volume(stereo, "Mute: no\n"),
            Some(Volume {
                percent: 50,
                muted: false,
                channels: vec![32768, 32768],
            })
        );

        let multichannel = "Volume: front-left: 65536 / 100% / 0.00 dB, front-right: 72090 / 110% / +2.48 dB, rear-left: 78643 / 120% / +4.75 dB\n";
        assert_eq!(
            parse_volume(multichannel, "Mute: yes\n"),
            Some(Volume {
                percent: 110,
                muted: true,
                channels: vec![65536, 72090, 78643],
            })
        );

        let unbalanced =
            "Volume: front-left: 32768 / 50% / -18 dB, front-right: 33423 / 51% / -17 dB\n";
        assert_eq!(parse_volume(unbalanced, "Mute: no").unwrap().percent, 51);
    }

    #[test]
    fn rejects_missing_volume_or_unrecognized_mute() {
        assert_eq!(
            parse_volume("Volume: mono: unavailable\n", "Mute: no"),
            None
        );
        assert_eq!(parse_volume("Volume: mono: 25%\n", "Mute: unknown"), None);
        assert_eq!(parse_volume("Balance: 25%\n", "Mute: no"), None);
    }

    #[tokio::test]
    async fn routes_audio_events_and_bounds_frames() {
        let text = b"Event 'change' on sink #1\nEvent 'new' on server #2\nEvent 'remove' on sink #1\nEvent 'change' on sink-input #4\nEvent 'change' on source #4\n";
        let mut events = BufReader::new(text.as_slice());
        for expected in [
            Some(Trigger::Sink),
            Some(Trigger::Server),
            Some(Trigger::Sink),
            None,
            Some(Trigger::Source),
        ] {
            let line = read_event(&mut events).await.unwrap().unwrap();
            assert_eq!(event_trigger(&line), expected, "{line}");
        }
        assert_eq!(read_event(&mut events).await.unwrap(), None);
        assert_eq!(event_trigger("Event 'unknown' on sink #1"), None);
        assert_eq!(event_trigger("Event 'change' on source-output #4"), None);
        assert_eq!(event_trigger("pactl connection refused"), None);

        let oversized = vec![b'x'; MAX_LINE as usize + 1];
        let mut events = BufReader::new(oversized.as_slice());
        assert!(read_event(&mut events).await.is_err());
    }
}
