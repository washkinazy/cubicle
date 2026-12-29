use std::{collections::VecDeque, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use zbus::names::OwnedUniqueName;

use crate::config;

const MAX_ACTIVE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseReason {
    Expired = 1,
    Dismissed = 2,
    ClosedByCall = 3,
    Undefined = 4,
}

#[derive(Debug)]
pub(super) enum Signal {
    Closed(OwnedUniqueName, u32, CloseReason),
    Action(OwnedUniqueName, u32, String),
}

#[derive(Clone, Copy, Debug, Deserialize, Hash, PartialEq, Eq, Serialize)]
pub(super) struct Token {
    pub id: u32,
    pub revision: u64,
}

#[derive(Debug)]
pub(super) struct NewNotice {
    pub owner: OwnedUniqueName,
    pub replaces_id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub critical: bool,
    pub resident: bool,
    pub actions: Vec<(String, String)>,
    pub expire_timeout: i32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Notice {
    pub token: Token,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub critical: bool,
    pub actions: Vec<(String, String)>,
}

struct Active {
    owner: OwnedUniqueName,
    notice: Arc<Notice>,
    deadline: Option<Instant>,
    resident: bool,
    show_toast: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub notice: Arc<Notice>,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) enum Availability {
    Starting,
    Ready,
    NameTaken,
    Disconnected,
}

#[derive(Clone, Debug)]
pub(super) struct Snapshot {
    pub availability: Availability,
    pub do_not_disturb: bool,
    pub open_request: u64,
    pub toast: Option<Arc<Notice>>,
    pub history: Vec<Entry>,
}

impl Snapshot {
    pub fn starting(do_not_disturb: bool) -> Self {
        Self {
            availability: Availability::Starting,
            do_not_disturb,
            open_request: 0,
            toast: None,
            history: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) enum UiCommand {
    Dismiss(Token),
    Invoke(Token, String),
    ClearHistory,
    ToggleDoNotDisturb,
    OpenHistory,
}

pub(super) struct Model {
    config: config::Notifications,
    active: Vec<Active>,
    history: VecDeque<Arc<Notice>>,
    next_id: u32,
    next_revision: u64,
    do_not_disturb: bool,
    open_request: u64,
}

impl Model {
    pub fn new(config: config::Notifications) -> Self {
        Self {
            config,
            active: Vec::new(),
            history: VecDeque::new(),
            next_id: 1,
            next_revision: 1,
            do_not_disturb: config.do_not_disturb,
            open_request: 0,
        }
    }

    pub fn receive(
        &mut self,
        incoming: NewNotice,
        now: Instant,
        signals: &mut Vec<Signal>,
    ) -> Option<u32> {
        let replacement = self.active.iter().position(|active| {
            active.notice.token.id == incoming.replaces_id && active.owner == incoming.owner
        });
        let id = if let Some(index) = replacement {
            self.active.remove(index).notice.token.id
        } else {
            let id = self.next_id;
            self.next_id = id.checked_add(1)?;
            if self.active.len() == MAX_ACTIVE {
                let evicted = self.active.remove(0);
                signals.push(Signal::Closed(
                    evicted.owner,
                    evicted.notice.token.id,
                    CloseReason::Undefined,
                ));
            }
            id
        };
        let notice = Arc::new(Notice {
            token: Token {
                id,
                revision: self.next_revision,
            },
            app_name: incoming.app_name,
            summary: incoming.summary,
            body: incoming.body,
            critical: incoming.critical,
            actions: incoming.actions,
        });
        self.next_revision = self.next_revision.wrapping_add(1);
        let deadline = match incoming.expire_timeout {
            0 => None,
            -1 => Some(now + Duration::from_millis(self.config.timeout_ms)),
            delay => Some(now + Duration::from_millis(delay.clamp(1, 3_600_000) as u64)),
        };
        self.active.push(Active {
            owner: incoming.owner,
            notice: Arc::clone(&notice),
            deadline,
            resident: incoming.resident,
            show_toast: !self.do_not_disturb || incoming.critical,
        });
        self.history.retain(|entry| entry.token.id != id);
        self.history.push_front(notice);
        self.history.truncate(self.config.history_limit);
        Some(id)
    }

    pub fn close(&mut self, owner: &OwnedUniqueName, id: u32, signals: &mut Vec<Signal>) -> bool {
        let Some(index) = self
            .active
            .iter()
            .position(|active| active.notice.token.id == id && &active.owner == owner)
        else {
            return false;
        };
        self.remove(index, CloseReason::ClosedByCall, signals);
        true
    }

    pub fn ui(&mut self, action: UiCommand, signals: &mut Vec<Signal>) {
        match action {
            UiCommand::Dismiss(token) => {
                if let Some(index) = self.find(token) {
                    self.remove(index, CloseReason::Dismissed, signals);
                }
            }
            UiCommand::Invoke(token, key) => {
                let Some(index) = self.find(token) else {
                    return;
                };
                let active = &self.active[index];
                if active.notice.actions.iter().any(|(id, _)| id == &key) {
                    signals.push(Signal::Action(active.owner.clone(), token.id, key));
                    if !active.resident {
                        self.remove(index, CloseReason::Dismissed, signals);
                    }
                }
            }
            UiCommand::ClearHistory => self.history.clear(),
            UiCommand::ToggleDoNotDisturb => {
                self.do_not_disturb = !self.do_not_disturb;
                if self.do_not_disturb {
                    for active in &mut self.active {
                        active.show_toast &= active.notice.critical;
                    }
                }
            }
            UiCommand::OpenHistory => self.open_request = self.open_request.wrapping_add(1),
        }
    }

    pub fn disconnect(&mut self) {
        self.active.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.active
            .iter()
            .filter_map(|active| active.deadline)
            .min()
    }

    pub fn expire(&mut self, now: Instant, signals: &mut Vec<Signal>) {
        self.active.retain(|active| {
            let due = active.deadline.is_some_and(|deadline| deadline <= now);
            if due {
                signals.push(Signal::Closed(
                    active.owner.clone(),
                    active.notice.token.id,
                    CloseReason::Expired,
                ));
            }
            !due
        });
    }

    pub fn snapshot(&self, availability: Availability) -> Snapshot {
        Snapshot {
            availability,
            do_not_disturb: self.do_not_disturb,
            open_request: self.open_request,
            toast: self
                .active
                .iter()
                .rev()
                .find(|active| active.show_toast)
                .map(|active| Arc::clone(&active.notice)),
            history: self
                .history
                .iter()
                .map(|notice| Entry {
                    notice: Arc::clone(notice),
                    active: self.find(notice.token).is_some(),
                })
                .collect(),
        }
    }

    fn find(&self, token: Token) -> Option<usize> {
        self.active
            .iter()
            .position(|active| active.notice.token == token)
    }

    fn remove(&mut self, index: usize, reason: CloseReason, signals: &mut Vec<Signal>) {
        let active = self.active.remove(index);
        signals.push(Signal::Closed(active.owner, active.notice.token.id, reason));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(critical: bool, expire_timeout: i32) -> NewNotice {
        NewNotice {
            owner: OwnedUniqueName::try_from(":1.20").unwrap(),
            replaces_id: 0,
            app_name: "Test".into(),
            summary: "Activity".into(),
            body: String::new(),
            critical,
            resident: false,
            actions: vec![("open".into(), "Open".into())],
            expire_timeout,
        }
    }

    #[test]
    fn do_not_disturb_keeps_history_and_shows_critical_notifications() {
        let mut model = Model::new(config::Notifications {
            do_not_disturb: true,
            ..Default::default()
        });
        let mut signals = Vec::new();
        let now = Instant::now();
        let ordinary = model.receive(notice(false, 0), now, &mut signals).unwrap();
        let snapshot = model.snapshot(Availability::Ready);
        assert!(snapshot.toast.is_none());
        assert_eq!(snapshot.history[0].notice.token.id, ordinary);

        let critical = model.receive(notice(true, 0), now, &mut signals).unwrap();
        let snapshot = model.snapshot(Availability::Ready);
        assert_eq!(snapshot.toast.unwrap().token.id, critical);
        assert_eq!(snapshot.history.len(), 2);

        model.ui(UiCommand::ClearHistory, &mut signals);
        let snapshot = model.snapshot(Availability::Ready);
        assert!(snapshot.history.is_empty());
        assert_eq!(snapshot.toast.unwrap().token.id, critical);
        assert!(signals.is_empty());
    }

    #[test]
    fn replacement_invalidates_previous_action_token_and_restarts_expiry() {
        let mut model = Model::new(config::Notifications::default());
        let mut signals = Vec::new();
        let now = Instant::now();
        let id = model.receive(notice(false, 10), now, &mut signals).unwrap();
        let before = model.snapshot(Availability::Ready).toast.unwrap().token;

        let mut updated = notice(false, 50);
        updated.replaces_id = id;
        let replacement_time = now + Duration::from_millis(5);
        assert_eq!(
            model.receive(updated, replacement_time, &mut signals),
            Some(id)
        );
        let after = model.snapshot(Availability::Ready).toast.unwrap().token;
        assert_ne!(before, after);
        model.ui(UiCommand::Invoke(before, "open".into()), &mut signals);
        model.ui(UiCommand::Invoke(after, "absent".into()), &mut signals);
        model.expire(now + Duration::from_millis(10), &mut signals);
        assert!(signals.is_empty());
        assert_eq!(model.deadline(), Some(now + Duration::from_millis(55)));

        model.ui(UiCommand::Invoke(after, "open".into()), &mut signals);
        assert!(matches!(
            signals.as_slice(),
            [Signal::Action(_, action_id, key), Signal::Closed(_, close_id, CloseReason::Dismissed)]
                if *action_id == id && *close_id == id && key == "open"
        ));
        model.expire(now + Duration::from_millis(55), &mut signals);
        assert_eq!(signals.len(), 2);
        assert!(!model.snapshot(Availability::Ready).history[0].active);

        signals.clear();
        let pending = model.receive(notice(false, 0), now, &mut signals).unwrap();
        let pending_token = model.snapshot(Availability::Ready).toast.unwrap().token;
        model.ui(UiCommand::ToggleDoNotDisturb, &mut signals);
        model.disconnect();
        let disconnected = model.snapshot(Availability::Disconnected);
        assert!(disconnected.do_not_disturb);
        assert!(disconnected.toast.is_none());
        assert!(
            disconnected
                .history
                .iter()
                .any(|entry| entry.notice.token.id == pending)
        );
        assert!(disconnected.history.iter().all(|entry| !entry.active));

        let mut replacement = notice(false, 0);
        replacement.replaces_id = pending;
        assert_ne!(model.receive(replacement, now, &mut signals), Some(pending));
        model.ui(
            UiCommand::Invoke(pending_token, "open".into()),
            &mut signals,
        );
        assert!(signals.is_empty());
    }

    #[test]
    fn active_notices_and_archived_history_have_independent_limits() {
        let mut model = Model::new(config::Notifications {
            history_limit: 2,
            ..Default::default()
        });
        let mut signals = Vec::new();
        let now = Instant::now();
        let first = model.receive(notice(false, 0), now, &mut signals).unwrap();
        for _ in 0..MAX_ACTIVE {
            model.receive(notice(false, 0), now, &mut signals).unwrap();
        }
        assert!(matches!(
            signals.as_slice(),
            [Signal::Closed(_, id, CloseReason::Undefined)] if *id == first
        ));
        assert_eq!(model.active.len(), MAX_ACTIVE);
        let snapshot = model.snapshot(Availability::Ready);
        assert_eq!(snapshot.history.len(), 2);
        assert!(snapshot.history.iter().all(|entry| entry.active));
    }
}
