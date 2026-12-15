use std::{io, process::Stdio, time::Duration};

use futures::SinkExt;
use iced::{futures::Stream, stream};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    time::{sleep, timeout},
};

use super::Event;

const RETRY_DELAY: Duration = Duration::from_secs(3);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LINE: u64 = 1024;
const MAX_OUTPUT: u64 = 16 * 1024;
const DEFAULT_SINK: &str = "@DEFAULT_SINK@";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Volume {
    percent: u16,
    muted: bool,
}

pub(super) fn subscribe() -> impl Stream<Item = Event> {
    stream::channel(8, async |mut sender| {
        loop {
            if let Ok(mut child) = pactl().arg("subscribe").spawn()
                && let Some(stdout) = child.stdout.take()
            {
                let mut events = BufReader::new(stdout);
                let mut previous = read_volume().await.ok();

                while let Ok(Some(line)) = read_event(&mut events).await {
                    if !is_sink_event(&line) {
                        continue;
                    }
                    let Ok(current) = read_volume().await else {
                        continue;
                    };
                    if previous.replace(current).is_some_and(|old| old != current)
                        && sender
                            .send(Event::Volume {
                                percent: current.percent,
                                muted: current.muted,
                            })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
            }

            if sender.is_closed() {
                return;
            }
            sleep(RETRY_DELAY).await;
        }
    })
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

async fn query(operation: &str) -> io::Result<String> {
    timeout(QUERY_TIMEOUT, async {
        let mut child = pactl().args([operation, DEFAULT_SINK]).spawn()?;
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

async fn read_volume() -> io::Result<Volume> {
    let (volume, mute) = tokio::try_join!(query("get-sink-volume"), query("get-sink-mute"))?;
    parse_volume(&volume, &mute).ok_or_else(|| io::Error::other("invalid pactl volume"))
}

fn parse_volume(volume: &str, mute: &str) -> Option<Volume> {
    let channels = volume
        .lines()
        .next()?
        .strip_prefix("Volume:")?
        .split_ascii_whitespace()
        .filter_map(|word| word.strip_suffix('%')?.parse::<u16>().ok());

    let (sum, count) = channels.fold((0u32, 0u32), |(sum, count), value| {
        (sum + u32::from(value), count + 1)
    });
    let percent = ((sum + count / 2).checked_div(count)?) as u16;
    let muted = match mute.trim() {
        "Mute: yes" => true,
        "Mute: no" => false,
        _ => return None,
    };
    Some(Volume { percent, muted })
}

async fn read_event<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    let size = reader.take(MAX_LINE + 1).read_line(&mut line).await?;
    if size as u64 > MAX_LINE {
        return Err(io::Error::other("pactl event exceeds size limit"));
    }
    Ok((size != 0).then_some(line))
}

fn is_sink_event(line: &str) -> bool {
    let mut words = line.split_ascii_whitespace();
    matches!(
        (words.next(), words.next(), words.next(), words.next()),
        (
            Some("Event"),
            Some("'change'" | "'new'" | "'remove'"),
            Some("on"),
            Some("sink" | "server")
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_balanced_and_multichannel_volume_with_mute() {
        let stereo = "Volume: front-left: 32768 /  50% / -18.06 dB, front-right: 32768 / 50% / -18.06 dB\n        balance 0.00\n";
        assert_eq!(
            parse_volume(stereo, "Mute: no\n"),
            Some(Volume {
                percent: 50,
                muted: false,
            })
        );

        let multichannel = "Volume: front-left: 65536 / 100% / 0.00 dB, front-right: 72090 / 110% / +2.48 dB, rear-left: 78643 / 120% / +4.75 dB\n";
        assert_eq!(
            parse_volume(multichannel, "Mute: yes\n"),
            Some(Volume {
                percent: 110,
                muted: true,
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
    async fn accepts_sink_and_server_events_and_bounds_frames() {
        let text = b"Event 'change' on sink #1\nEvent 'new' on server #2\nEvent 'remove' on sink #1\nEvent 'change' on sink-input #4\nEvent 'change' on source #4\n";
        let mut events = BufReader::new(text.as_slice());
        for expected in [true, true, true, false, false] {
            let line = read_event(&mut events).await.unwrap().unwrap();
            assert_eq!(is_sink_event(&line), expected, "{line}");
        }
        assert_eq!(read_event(&mut events).await.unwrap(), None);
        assert!(!is_sink_event("Event 'unknown' on sink #1"));
        assert!(!is_sink_event("pactl connection refused"));

        let oversized = vec![b'x'; MAX_LINE as usize + 1];
        let mut events = BufReader::new(oversized.as_slice());
        assert!(read_event(&mut events).await.is_err());
    }
}
