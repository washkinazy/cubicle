use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{Stream, StreamExt, stream};
use tokio::{
    sync::watch,
    time::{Instant, sleep, timeout, timeout_at},
};
use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedVariant,
    connection::Builder,
    fdo::DBusProxy,
    message::Type,
    names::{BusName, OwnedUniqueName},
};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PLAYER_NAME: &str = "org.mpris.MediaPlayer2";
const PLAYER_PREFIX: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const MAX_PLAYERS: usize = 32;
const MAX_SIGNAL_BYTES: usize = 64 * 1024;
const MAX_NAMES_BYTES: usize = 128 * 1024;
const MAX_METADATA_BYTES: usize = 64 * 1024;
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const METADATA_TIMEOUT: Duration = Duration::from_millis(350);
const RETRY: Duration = Duration::from_secs(2);
const COALESCE: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum PauseReason {
    Video,
    Media,
}

impl PauseReason {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Video => "Video playback",
            Self::Media => "Media playback",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Activity {
    pub(crate) playing: Option<bool>,
    pub(crate) pause: Option<PauseReason>,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    activity: watch::Sender<Activity>,
    classify: bool,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub(crate) fn new(classify: bool) -> Self {
        Self(Arc::new(Setup {
            activity: watch::channel(Activity::default()).0,
            classify,
        }))
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Activity> {
        self.0.activity.subscribe()
    }

    pub(crate) fn stream(&self) -> impl Stream<Item = ()> + use<> {
        let setup = self.0.clone();
        stream::once(async move { observe(&setup.activity, setup.classify).await })
    }
}

async fn observe(updates: &watch::Sender<Activity>, classify: bool) {
    let mut health = None;
    loop {
        tokio::select! {
            _ = updates.closed() => return,
            _ = session(updates, &mut health, classify) => {}
        }
        publish(updates, &mut health, Activity::default());
        tokio::select! {
            _ = updates.closed() => return,
            _ = sleep(RETRY) => {}
        }
    }
}

async fn session(
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
    classify: bool,
) -> zbus::Result<()> {
    let (rpc, signals) = timeout(QUERY_TIMEOUT, connect())
        .await
        .map_err(|_| zbus::Error::Failure("MPRIS bus connection timed out".into()))??;
    let (changed, mut changes) = watch::channel(());
    let players = Mutex::new(HashSet::new());
    tokio::select! {
        _ = drain(signals, &players, changed, classify) => Ok(()),
        _ = refresh(&rpc, &players, &mut changes, updates, health, classify) => Ok(()),
    }
}

async fn connect() -> zbus::Result<(Connection, [MessageStream; 2])> {
    let signal_bus = Connection::session().await?;
    let owners = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(BUS)
        .path(BUS_PATH)
        .interface(BUS)
        .member("NameOwnerChanged")
        .arg0ns(PLAYER_NAME)
        .build()?;
    let properties = MatchRule::builder()
        .msg_type(Type::Signal)
        .path(PLAYER_PATH)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .arg(0, PLAYER)
        .build()?;
    let owners = MessageStream::for_match_rule(owners, &signal_bus, NonZeroUsize::new(64)).await?;
    let properties =
        MessageStream::for_match_rule(properties, &signal_bus, NonZeroUsize::new(64)).await?;
    let rpc = Builder::session()
        .method_timeout(QUERY_TIMEOUT)
        .build()
        .await?;
    Ok((rpc, [owners, properties]))
}

async fn drain(
    [mut owners, mut properties]: [MessageStream; 2],
    players: &Mutex<HashSet<OwnedUniqueName>>,
    changes: watch::Sender<()>,
    classify: bool,
) {
    loop {
        let changed = tokio::select! {
            biased;
            pair = owners.next() => match pair {
                Some(Ok(message)) => {
                    if let Ok((_, previous, _)) = message.body().deserialize::<(&str, &str, &str)>()
                        && !previous.is_empty()
                    {
                        players.lock().unwrap().retain(|owner| owner.as_str() != previous);
                    }
                    true
                },
                _ => return,
            },
            pair = properties.next() => match pair {
                Some(Ok(message)) => {
                    let header = message.header();
                    header.sender().is_some_and(|sender| {
                        players.lock().unwrap().iter().any(|owner| owner.as_str() == sender.as_str())
                    }) && playback_changed(&message, classify)
                },
                _ => return,
            },
        };
        if changed && changes.send(()).is_err() {
            return;
        }
    }
}

fn playback_changed(message: &Message, classify: bool) -> bool {
    let body = message.body();
    if body.len() > MAX_SIGNAL_BYTES {
        // It could include PlaybackStatus or Metadata. Use bounded Get calls instead.
        return true;
    }
    body.deserialize::<(&str, HashMap<&str, OwnedVariant>, Vec<&str>)>()
        .map(|(interface, changed, invalidated)| {
            interface == PLAYER
                && (changed.contains_key("PlaybackStatus")
                    || invalidated.contains(&"PlaybackStatus")
                    || (classify
                        && (changed.contains_key("Metadata") || invalidated.contains(&"Metadata"))))
        })
        .unwrap_or(true)
}

async fn refresh(
    rpc: &Connection,
    players: &Mutex<HashSet<OwnedUniqueName>>,
    changes: &mut watch::Receiver<()>,
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
    classify: bool,
) {
    loop {
        // The drainer coalesces property and name changes. A superseded
        // refresh must never publish the result from an older generation.
        changes.mark_unchanged();
        let current = tokio::select! {
            biased;
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                invalidate(updates);
                sleep(COALESCE).await;
                continue;
            }
            current = snapshot(rpc, players, classify) => current.unwrap_or_default(),
        };
        if changes.has_changed().unwrap_or(true) {
            invalidate(updates);
            sleep(COALESCE).await;
            continue;
        }
        publish(updates, health, current);
        if current.playing.is_none() {
            tokio::select! {
                _ = sleep(RETRY) => {}
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        } else {
            if changes.changed().await.is_err() {
                return;
            }
            // Until the new state is confirmed the dependent idle rules must
            // stay paused. This is a normal transition, not observer failure.
            invalidate(updates);
        }
    }
}

fn publish(updates: &watch::Sender<Activity>, health: &mut Option<bool>, current: Activity) {
    let ready = current.playing.is_some();
    if Some(ready) != *health {
        if ready {
            eprintln!("cubicle: MPRIS activity ready");
        } else {
            eprintln!("cubicle: MPRIS activity unavailable");
        }
        *health = Some(ready);
    }
    updates.send_if_modified(|activity| {
        let changed = *activity != current;
        *activity = current;
        changed
    });
}

fn invalidate(updates: &watch::Sender<Activity>) {
    updates.send_if_modified(|activity| {
        // Idle is conservative while a refresh is pending. Night Light retains
        // the last confirmed suppression until the new inventory arrives.
        activity.playing.take().is_some()
    });
}

async fn player_owners(bus: &Connection) -> Option<(Vec<(String, OwnedUniqueName)>, bool)> {
    let dbus = DBusProxy::new(bus).await.ok()?;
    let reply = bus
        .call_method(Some(BUS), BUS_PATH, Some(BUS), "ListNames", &())
        .await
        .ok()?;
    let body = reply.body();
    if body.len() > MAX_NAMES_BYTES {
        return None;
    }
    let names: Vec<String> = body.deserialize().ok()?;
    let names: Vec<_> = names
        .into_iter()
        .filter(|name| name.starts_with(PLAYER_PREFIX))
        .take(MAX_PLAYERS + 1)
        .collect();
    if names.len() > MAX_PLAYERS {
        return None;
    }

    let name_count = names.len();
    let owners: Vec<_> = stream::iter(names)
        .map(|name| {
            let dbus = &dbus;
            async move {
                let owner = dbus
                    .get_name_owner(BusName::try_from(name.as_str()).ok()?)
                    .await
                    .ok()?;
                Some((name, owner))
            }
        })
        .buffer_unordered(8)
        .filter_map(|owner| async { owner })
        .collect()
        .await;
    let complete = owners.len() == name_count;
    Some((owners, complete))
}

async fn snapshot(
    bus: &Connection,
    players: &Mutex<HashSet<OwnedUniqueName>>,
    classify: bool,
) -> Option<Activity> {
    let deadline = Instant::now() + QUERY_TIMEOUT;
    let (owners, mut all_known) = timeout_at(deadline, player_owners(bus)).await.ok()??;
    // Authenticate incoming signals as soon as the owners are known. Status
    // is fetched afterward, covering signals received before this install.
    // The name stream was already subscribed, so it invalidates a snapshot
    // if any owner changes while these two phases are in flight.
    *players.lock().unwrap() = owners.iter().map(|(_, owner)| owner.clone()).collect();
    let mut activity = Activity::default();
    let mut results = stream::iter(owners)
        .map(|(name, owner)| async move {
            if Instant::now() >= deadline {
                return None;
            }
            let playing = timeout_at(deadline, playback_status(bus, owner.as_str()))
                .await
                .ok()??;
            let pause = if playing && classify {
                classify_player(bus, &name, owner.as_str(), deadline).await
            } else {
                None
            };
            Some((playing, pause))
        })
        .buffer_unordered(8);
    // Each request shares the snapshot deadline. Keep the successful
    // results even when a different player fails to answer in time.
    while let Some(result) = results.next().await {
        match result {
            Some((true, pause)) => {
                activity.playing = Some(true);
                activity.pause = activity.pause.or(pause);
                if pause == Some(PauseReason::Video) {
                    activity.pause = pause;
                }
                if !classify || activity.pause == Some(PauseReason::Video) {
                    return Some(activity);
                }
            }
            Some((false, _)) => {}
            None => all_known = false,
        }
    }
    if activity.playing.is_none() && all_known {
        activity.playing = Some(false);
    }
    Some(activity)
}

async fn classify_player(
    bus: &Connection,
    name: &str,
    owner: &str,
    deadline: Instant,
) -> Option<PauseReason> {
    let now = Instant::now();
    let response = if now < deadline {
        timeout_at(
            deadline.min(now + METADATA_TIMEOUT),
            bus.call_method(
                Some(owner),
                PLAYER_PATH,
                Some(PROPERTIES),
                "Get",
                &(PLAYER, "Metadata"),
            ),
        )
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };
    let url = response.and_then(|response| {
        let body = response.body();
        if body.len() > MAX_METADATA_BYTES {
            return None;
        }
        let value: OwnedVariant = body.deserialize().ok()?;
        let mut metadata: HashMap<String, OwnedVariant> = value.try_into().ok()?;
        String::try_from(metadata.remove("xesam:url")?).ok()
    });
    let reason = classify_url(url.as_deref());
    reason.filter(|&reason| reason != PauseReason::Media || !audio_player(name))
}

fn audio_player(name: &str) -> bool {
    let name = name.strip_prefix(PLAYER_PREFIX).unwrap_or(name);
    name.split('.').next().is_some_and(|prefix| {
        [
            "spotify",
            "rhythmbox",
            "audacious",
            "clementine",
            "strawberry",
        ]
        .iter()
        .any(|player| prefix.eq_ignore_ascii_case(player))
    })
}

fn classify_url(url: Option<&str>) -> Option<PauseReason> {
    let Some(url) = url else {
        return Some(PauseReason::Media);
    };
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let path = path.split_once("://").map_or(path, |(_, hierarchical)| {
        hierarchical.split_once('/').map_or("", |(_, path)| path)
    });
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map_or("", |(_, suffix)| suffix);
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    if scheme.eq_ignore_ascii_case("spotify")
        || [
            "aac", "aiff", "alac", "flac", "m4a", "mp3", "oga", "opus", "wav", "wma",
        ]
        .iter()
        .any(|audio| extension.eq_ignore_ascii_case(audio))
    {
        return None;
    }
    if [
        "avi", "m4v", "mkv", "mov", "mp4", "mpeg", "ogv", "webm", "wmv",
    ]
    .iter()
    .any(|video| extension.eq_ignore_ascii_case(video))
    {
        return Some(PauseReason::Video);
    }
    Some(PauseReason::Media)
}

async fn playback_status(bus: &Connection, owner: &str) -> Option<bool> {
    let response = bus
        .call_method(
            Some(owner),
            PLAYER_PATH,
            Some(PROPERTIES),
            "Get",
            &(PLAYER, "PlaybackStatus"),
        )
        .await
        .ok()?;
    let body = response.body();
    if body.len() > 1024 {
        return None;
    }
    let value: OwnedVariant = body.deserialize().ok()?;
    match String::try_from(value).ok()?.as_str() {
        "Playing" => Some(true),
        "Paused" | "Stopped" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use super::*;
    use zbus::Variant;

    fn status_signal(changed: HashMap<&str, Variant<'_>>, invalidated: Vec<&str>) -> Message {
        Message::signal(PLAYER_PATH, PROPERTIES, "PropertiesChanged")
            .build(&(PLAYER, changed, invalidated))
            .unwrap()
    }

    #[test]
    fn relevant_property_changes_require_an_inventory() {
        assert!(playback_changed(
            &status_signal(
                HashMap::from([("PlaybackStatus", Variant::from("Playing"))]),
                vec![],
            ),
            true
        ));
        assert!(playback_changed(
            &status_signal(HashMap::new(), vec!["PlaybackStatus"]),
            true
        ));
        assert!(!playback_changed(
            &status_signal(HashMap::from([("Position", Variant::from(42_i64))]), vec![],),
            true
        ));
    }

    #[test]
    fn media_classification_distinguishes_known_audio_video_and_untyped_sources() {
        assert_eq!(classify_url(None), Some(PauseReason::Media));
        assert_eq!(
            classify_url(Some("https://video.example/watch?v=42")),
            Some(PauseReason::Media)
        );
        assert_eq!(
            classify_url(Some("file:///video/clip.MKV?download=true")),
            Some(PauseReason::Video)
        );
        assert_eq!(
            classify_url(Some("https://audio.example/track.opus#t=45")),
            None
        );
        assert_eq!(classify_url(Some("spotify:track:42")), None);
        assert_eq!(
            classify_url(Some("https://track.mp3")),
            Some(PauseReason::Media)
        );
        assert!(audio_player("org.mpris.MediaPlayer2.spotify.instance1"));
        assert!(!audio_player("org.mpris.MediaPlayer2.playerspotify"));
    }

    struct TestPlayer {
        status: Arc<AtomicUsize>,
        audio: Arc<AtomicBool>,
        slow: Option<SlowProperty>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SlowProperty {
        PlaybackStatus,
        Metadata,
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl TestPlayer {
        #[zbus(property)]
        async fn playback_status(&self) -> &'static str {
            if self.slow == Some(SlowProperty::PlaybackStatus) {
                std::future::pending::<()>().await;
            }
            match self.status.load(Ordering::Relaxed) {
                0 => "Stopped",
                1 => "Paused",
                2 => "Playing",
                _ => "Unrecognized status",
            }
        }

        #[zbus(property)]
        async fn metadata(&self) -> HashMap<&'static str, OwnedVariant> {
            if self.slow == Some(SlowProperty::Metadata) {
                std::future::pending::<()>().await;
            }
            let url = if self.audio.load(Ordering::Relaxed) {
                "file:///fixture/track.flac"
            } else {
                "file:///fixture/clip.webm"
            };
            HashMap::from([("xesam:url", Variant::from(url).try_into().unwrap())])
        }
    }

    async fn test_player(
        name: &str,
        status: Arc<AtomicUsize>,
        audio: Arc<AtomicBool>,
        slow: Option<SlowProperty>,
    ) -> Connection {
        Builder::session()
            .serve_at(
                PLAYER_PATH,
                TestPlayer {
                    status,
                    audio,
                    slow,
                },
            )
            .name(name)
            .build()
            .await
            .unwrap()
    }

    async fn wait_media(
        activity: &mut watch::Receiver<Activity>,
        playing: Option<bool>,
        pause: Option<PauseReason>,
    ) {
        let _ = timeout(
            Duration::from_secs(8),
            activity.wait_for(|activity| *activity == Activity { playing, pause }),
        )
        .await
        .expect("timed out waiting for MPRIS activity")
        .expect("MPRIS observer stopped");
    }

    async fn signal_playback(
        player: &Connection,
        changed: HashMap<&str, Variant<'_>>,
        invalidated: Vec<&str>,
    ) {
        player
            .emit_signal(
                None::<&str>,
                PLAYER_PATH,
                PROPERTIES,
                "PropertiesChanged",
                &(PLAYER, changed, invalidated),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn mpris_signal_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1")
        );
        let primary_status = Arc::new(AtomicUsize::new(2));
        let primary_audio = Arc::new(AtomicBool::new(false));
        let primary = test_player(
            "org.mpris.MediaPlayer2.CubiclePrimary",
            primary_status.clone(),
            primary_audio.clone(),
            None,
        )
        .await;
        let (activity_tx, mut activity) = watch::channel(Activity::default());
        let observer = tokio::spawn(async move { observe(&activity_tx, true).await });

        // The initial inventory finds an owner present before signal subscription.
        wait_media(&mut activity, Some(true), Some(PauseReason::Video)).await;
        // A type change while the player is still playing updates both consumers.
        primary_audio.store(true, Ordering::Relaxed);
        signal_playback(&primary, HashMap::new(), vec!["Metadata"]).await;
        wait_media(&mut activity, Some(true), None).await;
        primary_status.store(1, Ordering::Relaxed);
        signal_playback(
            &primary,
            HashMap::from([("PlaybackStatus", Variant::from("Paused"))]),
            vec![],
        )
        .await;
        wait_media(&mut activity, Some(false), None).await;

        // A peer without an MPRIS name cannot invalidate a known state.
        let forger = Connection::session().await.unwrap();
        primary_status.store(2, Ordering::Relaxed);
        signal_playback(&forger, HashMap::new(), vec!["PlaybackStatus"]).await;
        assert!(
            timeout(Duration::from_millis(200), activity.changed())
                .await
                .is_err(),
            "unowned sender invalidated the MPRIS state",
        );
        assert_eq!(activity.borrow().playing, Some(false));
        primary_status.store(1, Ordering::Relaxed);
        forger.close().await.unwrap();

        // A newly owned player becomes visible without polling a healthy bus.
        let second_status = Arc::new(AtomicUsize::new(2));
        let second = test_player(
            "org.mpris.MediaPlayer2.CubicleSecond",
            second_status.clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .await;
        wait_media(&mut activity, Some(true), Some(PauseReason::Video)).await;
        second.close().await.unwrap();
        wait_media(&mut activity, Some(false), None).await;

        // Invalidation causes another bounded Get, including unknown-state recovery.
        primary_status.store(3, Ordering::Relaxed);
        signal_playback(&primary, HashMap::new(), vec!["PlaybackStatus"]).await;
        wait_media(&mut activity, None, None).await;
        primary_status.store(0, Ordering::Relaxed);
        signal_playback(&primary, HashMap::new(), vec!["PlaybackStatus"]).await;
        wait_media(&mut activity, Some(false), None).await;
        primary.close().await.unwrap();

        // An unanswered PlaybackStatus must not discard the other player's
        // confirmed Playing state, even if its Metadata also times out.
        let stalled = test_player(
            "org.mpris.MediaPlayer2.CubicleStalled",
            Arc::new(AtomicUsize::new(2)),
            Arc::new(AtomicBool::new(false)),
            Some(SlowProperty::PlaybackStatus),
        )
        .await;
        let browser = test_player(
            "org.mpris.MediaPlayer2.CubicleBrowser",
            Arc::new(AtomicUsize::new(2)),
            Arc::new(AtomicBool::new(false)),
            Some(SlowProperty::Metadata),
        )
        .await;
        wait_media(&mut activity, Some(true), Some(PauseReason::Media)).await;
        browser.close().await.unwrap();
        stalled.close().await.unwrap();
        wait_media(&mut activity, Some(false), None).await;
        observer.abort();
    }
}
