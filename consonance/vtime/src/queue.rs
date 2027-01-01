// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Debug)]
pub struct TimerToken(pub u64);

#[derive(Debug, Clone, Default)]
pub struct TimerQueue {
    entries: BTreeMap<(u64, u64), TimerToken>,
    index: BTreeMap<TimerToken, (u64, u64)>,
    next_seq: u64,
}

impl TimerQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn schedule_oneshot(&mut self, deadline_vns: u64, token: TimerToken) {
        if let Some(old_key) = self.index.remove(&token) {
            self.entries.remove(&old_key);
        }
        let key = (deadline_vns, self.next_seq);
        self.next_seq += 1;
        self.entries.insert(key, token);
        self.index.insert(token, key);
    }

    pub fn peek_next(&self) -> Option<(u64, TimerToken)> {
        self.entries
            .first_key_value()
            .map(|(&(deadline, _), &token)| (deadline, token))
    }

    pub fn pop_due(&mut self, now_vns: u64) -> Vec<(u64, TimerToken)> {
        let mut fired = Vec::new();
        while let Some((&key, &token)) = self.entries.first_key_value() {
            let (deadline, _seq) = key;
            if deadline > now_vns {
                break;
            }
            self.entries.remove(&key);
            self.index.remove(&token);
            fired.push((deadline, token));
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_queue() {
        let mut q = TimerQueue::new();
        assert_eq!(q.peek_next(), None);
        assert_eq!(q.pop_due(u64::MAX), vec![]);
    }

    #[test]
    fn oneshot_fires_once() {
        let mut q = TimerQueue::new();
        q.schedule_oneshot(100, TimerToken(1));
        assert_eq!(q.peek_next(), Some((100, TimerToken(1))));
        assert_eq!(q.pop_due(99), vec![]);
        assert_eq!(q.pop_due(100), vec![(100, TimerToken(1))]);
        assert_eq!(q.peek_next(), None);
    }

    #[test]
    fn reschedule_replaces() {
        let mut q = TimerQueue::new();
        q.schedule_oneshot(100, TimerToken(1));
        q.schedule_oneshot(200, TimerToken(1));
        assert_eq!(q.peek_next(), Some((200, TimerToken(1))));
        assert_eq!(q.pop_due(u64::MAX), vec![(200, TimerToken(1))]);
    }
}
