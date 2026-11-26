use std::collections::VecDeque;

use serde::Serialize;

/// A user-facing daemon notice. Notices are intentionally ephemeral: the tray
/// polls them and turns new ones into desktop notifications. The daemon keeps
/// a small ring buffer so a client can catch up after a short reconnect.
#[derive(Debug, Clone, Serialize)]
pub struct Notice {
    pub id: u64,
    pub at: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Default)]
pub struct NoticeStore {
    next_id: u64,
    items: VecDeque<Notice>,
}

impl NoticeStore {
    pub fn push(&mut self, kind: &str, title: &str, body: &str, at: i64) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        let notice = Notice {
            id: self.next_id,
            at,
            kind: kind.to_string(),
            title: title.to_string(),
            body: body.to_string(),
        };
        self.items.push_back(notice);
        while self.items.len() > 100 {
            self.items.pop_front();
        }
        self.next_id
    }

    /// `None` seeds a new client without replaying history. `Some(id)` returns
    /// notices created after that id.
    pub fn since(&self, after: Option<u64>) -> (u64, Vec<Notice>) {
        let notices = match after {
            None => Vec::new(),
            Some(after) => self
                .items
                .iter()
                .filter(|notice| notice.id > after)
                .cloned()
                .collect(),
        };
        (self.next_id, notices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_without_replaying_history() {
        let mut store = NoticeStore::default();
        store.push("server_failover", "t", "b", 10);
        let (last, notices) = store.since(None);
        assert_eq!(last, 1);
        assert!(notices.is_empty());
    }

    #[test]
    fn returns_only_new_notices() {
        let mut store = NoticeStore::default();
        store.push("one", "t1", "b1", 10);
        store.push("two", "t2", "b2", 20);
        let (last, notices) = store.since(Some(1));
        assert_eq!(last, 2);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].kind, "two");
    }

    #[test]
    fn caps_history() {
        let mut store = NoticeStore::default();
        for i in 0..150 {
            store.push("x", "t", "b", i);
        }
        assert_eq!(store.since(None).0, 150);
        assert_eq!(store.since(Some(0)).1.len(), 100);
    }
}
