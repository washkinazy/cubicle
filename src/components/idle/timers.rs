use std::io;

use tokio::sync::watch;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::ExtIdleNotificationV1, ext_idle_notifier_v1::ExtIdleNotifierV1,
};

use crate::{compositor::Discovery, config::IdleTimers};

use super::{logind, wayland::State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Blank,
    Lock,
    Suspend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Desired {
    revision: u64,
    asleep: bool,
    blank: bool,
    lock: bool,
    suspend: bool,
}

pub(super) struct Schedule {
    config: IdleTimers,
    notifications: [Option<ExtIdleNotificationV1>; 3],
    desired: Desired,
    requests: watch::Sender<Desired>,
}

impl Schedule {
    pub(super) fn new(config: IdleTimers, requests: watch::Sender<Desired>) -> Self {
        Self {
            config,
            notifications: [None, None, None],
            desired: Desired::default(),
            requests,
        }
    }

    pub(super) fn sync(
        &mut self,
        notifier: &ExtIdleNotifierV1,
        seat: &WlSeat,
        q: &QueueHandle<State>,
        blanked: Option<u64>,
    ) {
        let lock_seconds = self.config.lock_seconds.or_else(|| {
            self.config
                .lock_after_blank_seconds
                .filter(|_| self.desired.blank && blanked == Some(self.desired.revision))
        });
        for (index, (stage, delay)) in [
            (Stage::Blank, self.config.blank_seconds),
            (Stage::Lock, lock_seconds),
            (Stage::Suspend, self.config.suspend_seconds),
        ]
        .into_iter()
        .enumerate()
        {
            if self.notifications[index].is_none()
                && let Some(seconds) = delay
            {
                self.notifications[index] =
                    Some(notifier.get_idle_notification(seconds * 1000, seat, q, stage));
            }
        }
        self.publish();
    }

    pub(super) fn event(
        &mut self,
        stage: Stage,
        notification: &ExtIdleNotificationV1,
        idle: bool,
    ) -> bool {
        if self.notifications[stage as usize].as_ref() != Some(notification) {
            return false;
        }
        if idle {
            match stage {
                Stage::Blank => self.desired.blank = true,
                Stage::Lock => self.desired.lock = true,
                Stage::Suspend => self.desired.suspend = true,
            }
        } else {
            // Every active stage is also a resume notification. Retire every
            // timer before starting the next cycle, including the lock delay.
            self.reset(false);
        }
        true
    }

    pub(super) fn reset(&mut self, asleep: bool) {
        if self.notifications.iter().any(Option::is_some) || self.desired.asleep != asleep {
            for notification in &mut self.notifications {
                if let Some(notification) = notification.take() {
                    notification.destroy();
                }
            }
            self.desired = Desired {
                revision: self.desired.revision.wrapping_add(1),
                asleep,
                ..Desired::default()
            };
            self.publish();
        }
    }

    pub(super) fn disarm(&mut self) {
        self.reset(self.desired.asleep);
    }

    fn publish(&self) {
        self.requests.send_if_modified(|desired| {
            if *desired == self.desired {
                return false;
            }
            *desired = self.desired;
            true
        });
    }
}

#[derive(Default)]
struct Progress {
    revision: u64,
    blanked: Option<bool>,
    lock_attempted: bool,
    suspended: bool,
}

impl Progress {
    fn next(&self, config: &IdleTimers, desired: Desired) -> Option<Stage> {
        let blank_due = desired.blank && self.blanked.is_none();
        let lock_due = desired.lock && !self.lock_attempted;
        let suspend_due = desired.suspend && !self.suspended;

        if config.lock_after_blank_seconds.is_some() {
            if blank_due {
                return Some(Stage::Blank);
            }
            self.blanked?;
            if lock_due {
                return Some(Stage::Lock);
            }
            // Preserve the relative lock delay for existing configurations.
            // A failed blank cannot start that delay, but suspend can still
            // acquire a secure lock at its own deadline.
            return (suspend_due && (self.blanked == Some(false) || self.lock_attempted))
                .then_some(Stage::Suspend);
        }

        // Several notifications can arrive before the worker sees the update.
        // Run the earliest due stage first, with blanking first on equal deadlines.
        [
            (Stage::Blank, config.blank_seconds, blank_due),
            (Stage::Lock, config.lock_seconds, lock_due),
            (Stage::Suspend, config.suspend_seconds, suspend_due),
        ]
        .into_iter()
        .filter_map(|(stage, seconds, due)| seconds.filter(|_| due).map(|seconds| (seconds, stage)))
        .min_by_key(|(seconds, _)| *seconds)
        .map(|(_, stage)| stage)
    }
}

pub(super) async fn run(
    config: IdleTimers,
    discovery: Discovery,
    locker: Option<logind::Locker>,
    requests: watch::Receiver<Desired>,
    blanked: watch::Sender<Option<u64>>,
) {
    let discovery = &discovery;
    let locker = locker.as_ref();
    run_actions(
        &config,
        requests,
        blanked,
        |powered| discovery.set_outputs_powered(powered),
        || async {
            let Some(locker) = locker else {
                return false;
            };
            match logind::lock(locker).await {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("cubicle: idle lock could not be confirmed: {error}");
                    false
                }
            }
        },
        || async {
            if let Err(error) = logind::request_suspend().await {
                eprintln!("cubicle: idle suspend failed: {error}");
            }
        },
    )
    .await;
}

async fn run_actions<Power, PowerResult, Lock, LockResult, Suspend, SuspendResult>(
    config: &IdleTimers,
    mut requests: watch::Receiver<Desired>,
    blanked: watch::Sender<Option<u64>>,
    mut power: Power,
    mut lock: Lock,
    mut suspend: Suspend,
) where
    Power: FnMut(bool) -> PowerResult,
    PowerResult: Future<Output = io::Result<()>>,
    Lock: FnMut() -> LockResult,
    LockResult: Future<Output = bool>,
    Suspend: FnMut() -> SuspendResult,
    SuspendResult: Future<Output = ()>,
{
    let mut progress = Progress::default();
    let mut display_owner = None;
    loop {
        let desired = *requests.borrow_and_update();
        if requests.has_changed().is_err() {
            break;
        }
        if requests.borrow().revision != desired.revision {
            continue;
        }
        if !desired.asleep {
            if display_owner.is_some_and(|revision| revision != desired.revision) {
                display_owner = None;
                if let Err(error) = power(true).await {
                    eprintln!("cubicle: could not restore displays after idle: {error}");
                }
                // A new cycle may have started while the compositor processed
                // the wake. Read the newest state before issuing another action.
                continue;
            }
            if progress.revision != desired.revision {
                progress = Progress {
                    revision: desired.revision,
                    ..Progress::default()
                };
            }
            match progress.next(config, desired) {
                Some(Stage::Blank) => {
                    // Never cancel an issued off command. An acknowledgement
                    // can arrive after resume, in which case the next pass
                    // sends on before attempting another off.
                    let success = match power(false).await {
                        Ok(()) => {
                            display_owner = Some(desired.revision);
                            blanked.send_replace(Some(desired.revision));
                            true
                        }
                        Err(error) => {
                            // A lost response or partial multi-output failure
                            // can still leave some outputs powered off.
                            if !matches!(
                                error.kind(),
                                io::ErrorKind::Unsupported
                                    | io::ErrorKind::NotFound
                                    | io::ErrorKind::ConnectionRefused
                            ) {
                                display_owner = Some(desired.revision);
                            }
                            eprintln!("cubicle: could not blank displays while idle: {error}");
                            false
                        }
                    };
                    progress.blanked = Some(success);
                    continue;
                }
                Some(stage @ (Stage::Lock | Stage::Suspend)) => {
                    let confirmed = tokio::select! {
                        biased;
                        _ = wait_for_reset(&mut requests, desired.revision) => continue,
                        confirmed = lock() => confirmed,
                    };
                    if matches!(stage, Stage::Lock) {
                        progress.lock_attempted = true;
                    } else {
                        progress.suspended = true;
                        if confirmed
                            && requests.has_changed().is_ok()
                            && requests.borrow().revision == desired.revision
                        {
                            suspend().await;
                        }
                    }
                    continue;
                }
                None => {}
            }
        }
        if requests.changed().await.is_err() {
            break;
        }
    }
    if display_owner.is_some()
        && let Err(error) = power(true).await
    {
        eprintln!("cubicle: could not restore displays after stopping idle timers: {error}");
    }
}

async fn wait_for_reset(requests: &mut watch::Receiver<Desired>, revision: u64) {
    while requests.borrow().revision == revision {
        if requests.changed().await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use tokio::{
        sync::{Notify, mpsc},
        time::timeout,
    };

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Effect {
        Power(bool),
        Lock,
        Suspend,
    }

    async fn effect(events: &mut mpsc::UnboundedReceiver<Effect>, expected: Effect) {
        assert_eq!(
            timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn independent_timers_choose_due_actions_in_deadline_order() {
        let config = IdleTimers {
            blank_seconds: Some(8),
            lock_seconds: Some(5),
            suspend_seconds: Some(3),
            ..IdleTimers::default()
        };
        let mut progress = Progress::default();

        assert_eq!(
            progress.next(
                &config,
                Desired {
                    suspend: true,
                    ..Desired::default()
                },
            ),
            Some(Stage::Suspend)
        );
        assert_eq!(
            progress.next(
                &config,
                Desired {
                    lock: true,
                    ..Desired::default()
                },
            ),
            Some(Stage::Lock)
        );

        let all_due = Desired {
            blank: true,
            lock: true,
            suspend: true,
            ..Desired::default()
        };
        assert_eq!(progress.next(&config, all_due), Some(Stage::Suspend));
        progress.suspended = true;
        assert_eq!(progress.next(&config, all_due), Some(Stage::Lock));

        let equal_deadlines = IdleTimers {
            blank_seconds: config.lock_seconds,
            ..config
        };
        assert_eq!(progress.next(&equal_deadlines, all_due), Some(Stage::Blank));
    }

    #[tokio::test]
    async fn suspend_waits_for_post_blank_lock_notification_and_reconfirms_lock() {
        let config = IdleTimers {
            blank_seconds: Some(5),
            lock_after_blank_seconds: Some(3),
            suspend_seconds: Some(8),
            ..IdleTimers::default()
        };
        let (request, requests) = watch::channel(Desired::default());
        let (report, mut blanked) = watch::channel(None);
        let (send, mut events) = mpsc::unbounded_channel();
        let worker = tokio::spawn(async move {
            run_actions(
                &config,
                requests,
                report,
                |power| {
                    let send = &send;
                    async move {
                        send.send(Effect::Power(power)).unwrap();
                        Ok(())
                    }
                },
                || async {
                    send.send(Effect::Lock).unwrap();
                    true
                },
                || async { send.send(Effect::Suspend).unwrap() },
            )
            .await
        });

        request.send_replace(Desired {
            blank: true,
            suspend: true,
            ..Desired::default()
        });
        effect(&mut events, Effect::Power(false)).await;
        blanked.changed().await.unwrap();
        assert_eq!(*blanked.borrow(), Some(0));
        assert!(
            events.try_recv().is_err(),
            "lock ran before its idle notification"
        );

        request.send_modify(|desired| desired.lock = true);
        effect(&mut events, Effect::Lock).await;
        effect(&mut events, Effect::Lock).await;
        effect(&mut events, Effect::Suspend).await;

        drop(request);
        effect(&mut events, Effect::Power(true)).await;
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn an_in_flight_blank_is_restored_after_activity_resumes() {
        let config = IdleTimers {
            blank_seconds: Some(1),
            ..IdleTimers::default()
        };
        let (request, requests) = watch::channel(Desired::default());
        let (report, _blanked) = watch::channel(None);
        let (send, mut events) = mpsc::unbounded_channel();
        let finished = Arc::new(Notify::new());
        let worker = tokio::spawn({
            let finished = finished.clone();
            async move {
                run_actions(
                    &config,
                    requests,
                    report,
                    |power| {
                        let finished = &finished;
                        let send = &send;
                        async move {
                            if !power {
                                send.send(Effect::Power(false)).unwrap();
                                finished.notified().await;
                            } else {
                                send.send(Effect::Power(true)).unwrap();
                            }
                            Ok(())
                        }
                    },
                    || async { panic!("unexpected lock") },
                    || async { panic!("unexpected suspend") },
                )
                .await
            }
        });

        request.send_modify(|desired| desired.blank = true);
        effect(&mut events, Effect::Power(false)).await;
        request.send_replace(Desired {
            revision: 1,
            ..Desired::default()
        });
        assert!(
            events.try_recv().is_err(),
            "wake ran before the off acknowledgement"
        );
        finished.notify_one();
        effect(&mut events, Effect::Power(true)).await;
        drop(request);
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn sleep_preserves_blanking_until_wake() {
        let config = IdleTimers {
            blank_seconds: Some(1),
            ..IdleTimers::default()
        };
        let (request, requests) = watch::channel(Desired::default());
        let (report, mut blanked) = watch::channel(None);
        let (send, mut events) = mpsc::unbounded_channel();
        let worker = tokio::spawn(async move {
            run_actions(
                &config,
                requests,
                report,
                |power| {
                    let send = &send;
                    async move {
                        send.send(Effect::Power(power)).unwrap();
                        Ok(())
                    }
                },
                || async { panic!("unexpected lock") },
                || async { panic!("unexpected suspend") },
            )
            .await
        });

        request.send_modify(|desired| desired.blank = true);
        effect(&mut events, Effect::Power(false)).await;
        blanked.changed().await.unwrap();
        request.send_replace(Desired {
            revision: 1,
            asleep: true,
            ..Desired::default()
        });
        tokio::task::yield_now().await;
        assert!(events.try_recv().is_err(), "outputs restored before wake");
        request.send_replace(Desired {
            revision: 2,
            ..Desired::default()
        });
        effect(&mut events, Effect::Power(true)).await;
        drop(request);
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn suspend_never_runs_when_lock_fails_or_idle_ends_during_confirmation() {
        for lock_fails in [true, false] {
            let config = IdleTimers {
                suspend_seconds: Some(1),
                ..IdleTimers::default()
            };
            let (request, requests) = watch::channel(Desired::default());
            let (report, _blanked) = watch::channel(None);
            let (send, mut events) = mpsc::unbounded_channel();
            let pending_lock = Arc::new(Notify::new());
            let worker = tokio::spawn({
                let pending_lock = pending_lock.clone();
                async move {
                    run_actions(
                        &config,
                        requests,
                        report,
                        |_| async { panic!("unexpected display power action") },
                        || async {
                            send.send(Effect::Lock).unwrap();
                            if !lock_fails {
                                pending_lock.notified().await;
                            }
                            !lock_fails
                        },
                        || async { panic!("suspend ran without permission") },
                    )
                    .await
                }
            });

            request.send_modify(|desired| desired.suspend = true);
            effect(&mut events, Effect::Lock).await;
            request.send_replace(Desired {
                revision: 1,
                ..Desired::default()
            });
            pending_lock.notify_one();
            drop(request);
            worker.await.unwrap();
        }
    }
}
