use std::time::Duration;

use tokio::sync::watch;

use crate::config::{IdleInhibitor, IdleRule};

mod mpris;
mod pipewire;
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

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
                pipewire::observe(&updates).await;
            }
        },
        async {
            if media_enabled {
                mpris::observe(&updates).await;
            }
        },
    );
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

#[cfg(test)]
mod tests {
    use super::*;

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
