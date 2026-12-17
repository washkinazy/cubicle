use std::time::Duration;

use tokio::sync::watch;

mod pipewire;

const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Activity {
    pub playback: Option<bool>,
    pub recording: Option<bool>,
}

pub(super) async fn observe(updates: watch::Sender<Activity>) {
    pipewire::observe(&updates).await;
}

fn report_health(source: &str, health: &mut Option<bool>, ready: bool) {
    if Some(ready) != *health {
        if ready {
            eprintln!("cubicle: {source} idle protection ready");
        } else {
            eprintln!("cubicle: {source} idle protection unavailable. Affected timers are paused");
        }
        *health = Some(ready);
    }
}
