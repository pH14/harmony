// SPDX-License-Identifier: AGPL-3.0-or-later

use vtime::{TimerQueue, TimerToken};

#[test]
fn replay_produces_identical_firing_sequence() {
    let build = || {
        let mut q = TimerQueue::new();
        q.schedule_oneshot(1_000, TimerToken(1));
        q.schedule_oneshot(1_000, TimerToken(2));
        q.schedule_oneshot(500, TimerToken(3));
        q.schedule_oneshot(2_400, TimerToken(4));
        q.schedule_oneshot(99, TimerToken(5));
        q.schedule_oneshot(1_000, TimerToken(6));
        q.schedule_oneshot(500, TimerToken(3));
        q
    };
    let schedule = [
        0u64, 99, 100, 1_000, 1_001, 2_399, 2_400, 5_000, 5_000, 9_999,
    ];
    let drive = |mut q: TimerQueue| -> Vec<(u64, TimerToken)> {
        let mut all = Vec::new();
        for now in schedule {
            all.extend(q.pop_due(now));
        }
        all
    };

    let a = drive(build());
    let b = drive(build());
    assert_eq!(a, b, "same ops + same schedule must fire identically");
    assert!(!a.is_empty());

    assert!(a.windows(2).all(|w| w[0].0 <= w[1].0));
}

#[test]
fn fifo_tie_break_for_equal_deadlines() {
    let mut q = TimerQueue::new();
    q.schedule_oneshot(100, TimerToken(10));
    q.schedule_oneshot(100, TimerToken(11));
    q.schedule_oneshot(100, TimerToken(12));
    q.schedule_oneshot(100, TimerToken(13));
    assert_eq!(q.peek_next(), Some((100, TimerToken(10))));
    assert_eq!(
        q.pop_due(100),
        vec![
            (100, TimerToken(10)),
            (100, TimerToken(11)),
            (100, TimerToken(12)),
            (100, TimerToken(13)),
        ]
    );
    assert_eq!(q.peek_next(), None);
}

#[test]
fn reschedule_moves_to_back_of_fifo_class() {
    let mut q = TimerQueue::new();
    q.schedule_oneshot(100, TimerToken(1));
    q.schedule_oneshot(100, TimerToken(2));
    q.schedule_oneshot(100, TimerToken(1));
    assert_eq!(
        q.pop_due(100),
        vec![(100, TimerToken(2)), (100, TimerToken(1))]
    );
}

#[test]
fn nothing_due_pops_nothing() {
    let mut q = TimerQueue::new();
    q.schedule_oneshot(500, TimerToken(1));
    assert_eq!(q.pop_due(499), vec![]);
    assert_eq!(q.peek_next(), Some((500, TimerToken(1))));
}
