use std::{collections::VecDeque, fmt, sync::Arc};

pub(super) const MAX_ITEM_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: u64,
    pub contents: Arc<str>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub(super) struct History {
    entries: VecDeque<Entry>,
    next: u64,
    limit: usize,
    bytes: usize,
}

impl History {
    pub fn new(limit: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            next: 0,
            limit,
            bytes: 0,
        }
    }

    pub fn insert(&mut self, value: String) {
        if value.trim().is_empty() || value.as_bytes().contains(&0) || value.len() > MAX_ITEM_BYTES
        {
            return;
        }
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| *entry.contents == value)
        {
            let entry = self.entries.remove(index).expect("matched history entry");
            self.entries.push_front(entry);
            return;
        }
        self.next = self.next.wrapping_add(1);
        self.bytes += value.len();
        self.entries.push_front(Entry {
            id: self.next,
            contents: value.into(),
        });
        while self.entries.len() > self.limit || self.bytes > MAX_TOTAL_BYTES {
            if let Some(oldest) = self.entries.pop_back() {
                self.bytes -= oldest.contents.len();
            }
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.iter().cloned().collect()
    }

    pub fn get(&self, id: u64) -> Option<Arc<str>> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| Arc::clone(&entry.contents))
    }

    pub fn remove(&mut self, id: u64) {
        if let Some(index) = self.entries.iter().position(|entry| entry.id == id)
            && let Some(entry) = self.entries.remove(index)
        {
            self.bytes -= entry.contents.len();
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

#[derive(Default)]
pub(super) struct OfferTypes {
    sensitive: bool,
    own: bool,
    preferred: Option<(u8, String)>,
    count: usize,
}

pub(super) const OWN_MIME: &str = "application/x-cubicle-clipboard-history-v1";
pub(super) const UTF8_MIME: &str = "text/plain;charset=utf-8";
pub(super) const UTF8_STRING: &str = "UTF8_STRING";
const PLAIN: &str = "text/plain";

impl OfferTypes {
    pub fn add(&mut self, mime: &str) {
        self.count = self.count.saturating_add(1);
        if [
            "x-kde-passwordManagerHint",
            "application/x-kde-passwordManagerHint",
            "application/x-keepassxc",
            "application/x-cliphist-sensitive",
        ]
        .iter()
        .any(|marker| mime.eq_ignore_ascii_case(marker))
        {
            self.sensitive = true;
        } else if mime.eq_ignore_ascii_case(OWN_MIME) {
            self.own = true;
        } else {
            let rank = [UTF8_MIME, UTF8_STRING, PLAIN]
                .iter()
                .position(|candidate| mime.eq_ignore_ascii_case(candidate));
            if let Some(rank) = rank
                && self
                    .preferred
                    .as_ref()
                    .is_none_or(|(best, _)| rank < usize::from(*best))
            {
                self.preferred = Some((rank as u8, mime.to_owned()));
            }
        }
    }

    pub fn allowed(&self) -> Option<&str> {
        if self.sensitive || self.own || self.count > 64 {
            None
        } else {
            self.preferred.as_ref().map(|(_, mime)| mime.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_history_applies_count_size_and_validity_limits() {
        let mut history = History::new(2);
        history.insert("first".into());
        let first_id = history.entries()[0].id;
        history.insert("second".into());
        history.insert("first".into());
        history.insert("third".into());
        for invalid in [
            " \n".into(),
            "contains\0nul".into(),
            "x".repeat(MAX_ITEM_BYTES + 1),
        ] {
            history.insert(invalid);
        }
        assert_eq!(
            history
                .entries()
                .iter()
                .map(|entry| &*entry.contents)
                .collect::<Vec<_>>(),
            vec!["third", "first"]
        );
        assert_eq!(history.get(first_id).as_deref(), Some("first"));
        history.remove(first_id);
        assert!(history.get(first_id).is_none());
        history.clear();
        assert!(history.entries().is_empty());
        assert_eq!(history.bytes, 0);

        let mut history = History::new(100);
        for index in 0..40 {
            history.insert(format!("{index:02}{}", "x".repeat(MAX_ITEM_BYTES - 2)));
        }
        assert_eq!(history.entries().len(), MAX_TOTAL_BYTES / MAX_ITEM_BYTES);
        assert_eq!(history.bytes, MAX_TOTAL_BYTES);
        assert!(history.entries()[0].contents.starts_with("39"));
    }

    #[test]
    fn clipboard_actions_keep_their_entry_identity_through_reorder_and_eviction() {
        let mut history = History::new(2);
        history.insert("first".into());
        let pressed = history.entries()[0].id;
        history.insert("second".into());
        assert_ne!(history.entries()[0].id, pressed);
        assert_eq!(history.get(pressed).as_deref(), Some("first"));

        history.insert("third".into());
        assert!(history.get(pressed).is_none());
        history.remove(pressed);
        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.entries()[0].contents.as_ref(), "third");
    }

    #[test]
    fn clipboard_offer_prioritizes_utf8_and_rejects_sensitive_or_self_owned_data() {
        let mut offer = OfferTypes::default();
        for mime in ["image/png", "text/plain", "UTF8_STRING", UTF8_MIME] {
            offer.add(mime);
        }
        assert_eq!(offer.allowed(), Some(UTF8_MIME));
        offer.add("X-KDE-PASSWORDMANAGERHINT");
        assert_eq!(offer.allowed(), None);

        let mut own = OfferTypes::default();
        own.add(UTF8_MIME);
        own.add(OWN_MIME);
        assert_eq!(own.allowed(), None);

        let mut overloaded = OfferTypes::default();
        overloaded.add(UTF8_MIME);
        for _ in 0..64 {
            overloaded.add("image/png");
        }
        assert_eq!(overloaded.allowed(), None);
    }
}
