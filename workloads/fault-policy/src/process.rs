// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::Span;
use crate::catalog::Fault;
use process_proto::{ProcessAction, decode_target, encode_target};

#[must_use]
pub fn process_target(node: u16, fault: &Fault) -> Vec<u8> {
    encode_target(node, &to_process_action(fault))
}

#[must_use]
pub fn decode_process_target(b: &[u8]) -> Option<(u16, Fault)> {
    let (node, action) = decode_target(b)?;
    Some((node, from_process_action(action)?))
}

fn to_process_action(fault: &Fault) -> ProcessAction {
    match fault {
        Fault::ProcPause(Span(nanos)) => ProcessAction::Pause(*nanos),
        Fault::ProcKill => ProcessAction::Kill,
        Fault::ProcRestart => ProcessAction::Restart,
        Fault::RunHook(id) => ProcessAction::RunHook(*id),
        Fault::ProcEventKill { rarity } => ProcessAction::EventKill { rarity: *rarity },
        Fault::ProcEventPark {
            edges,
            hold,
            target,
            at_resume,
        } => ProcessAction::EventPark {
            edges: *edges,
            hold_nanos: hold.0,
            target: *target,
            at_resume: *at_resume,
        },
        Fault::ProcPowerLoss { choice } => ProcessAction::PowerLoss { choice: *choice },
        Fault::ProcDiskError => ProcessAction::DiskError,
        Fault::ProcDiskStall(hold) => ProcessAction::DiskStall { hold_nanos: hold.0 },
        Fault::ProcDiskCorrupt { choice } => ProcessAction::DiskCorrupt { choice: *choice },
        Fault::ProcDiskFailOnce { choice } => ProcessAction::DiskFailOnce { choice: *choice },
        Fault::ProcClock {
            offset,
            rate_ppm,
            spread,
        } => ProcessAction::Clock {
            offset_nanos: *offset,
            rate_ppm: *rate_ppm,
            spread: *spread,
        },
        _ => unreachable!("process_target received a non-process fault"),
    }
}

fn from_process_action(action: ProcessAction) -> Option<Fault> {
    Some(match action {
        ProcessAction::Pause(nanos) => Fault::ProcPause(Span(nanos)),
        ProcessAction::Kill => Fault::ProcKill,
        ProcessAction::Restart => Fault::ProcRestart,
        ProcessAction::RunHook(id) => Fault::RunHook(id),
        ProcessAction::EventKill { rarity } => Fault::ProcEventKill { rarity },
        ProcessAction::EventPark {
            edges,
            hold_nanos,
            target,
            at_resume,
        } => Fault::ProcEventPark {
            edges,
            hold: Span(hold_nanos),
            target,
            at_resume,
        },
        ProcessAction::PowerLoss { choice } => Fault::ProcPowerLoss { choice },
        ProcessAction::DiskError => Fault::ProcDiskError,
        ProcessAction::DiskStall { hold_nanos } => Fault::ProcDiskStall(Span(hold_nanos)),
        ProcessAction::DiskCorrupt { choice } => Fault::ProcDiskCorrupt { choice },
        ProcessAction::DiskFailOnce { choice } => Fault::ProcDiskFailOnce { choice },
        ProcessAction::Clock {
            offset_nanos,
            rate_ppm,
            spread,
        } => Fault::ProcClock {
            offset: offset_nanos,
            rate_ppm,
            spread,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Span;

    #[test]
    fn round_trips_every_process_fault() {
        for f in [
            Fault::ProcKill,
            Fault::ProcRestart,
            Fault::ProcPause(Span(1234)),
            Fault::RunHook(7),
            Fault::ProcEventKill { rarity: 0 },
            Fault::ProcEventPark {
                edges: 3,
                hold: Span(2_000_000),
                target: None,
                at_resume: false,
            },
            Fault::ProcEventPark {
                edges: 1,
                hold: Span(2_000_000),
                target: crate::ParkTarget::new(0x1000, 0x1004),
                at_resume: false,
            },
            Fault::ProcEventPark {
                edges: 7,
                hold: Span(2_000_000),
                target: None,
                at_resume: true,
            },
            Fault::ProcPowerLoss { choice: 9 },
            Fault::ProcDiskError,
            Fault::ProcDiskStall(Span(3_000_000)),
            Fault::ProcDiskCorrupt { choice: 11 },
            Fault::ProcDiskFailOnce { choice: 13 },
            Fault::ProcClock {
                offset: -5_000_000_000,
                rate_ppm: crate::CLOCK_RATE_STOPPED_PPM,
                spread: 9,
            },
        ] {
            let bytes = process_target(3, &f);
            assert_eq!(decode_process_target(&bytes), Some((3, f)));
        }
    }

    #[test]
    fn rejects_truncated_and_trailing() {
        let bytes = process_target(0, &Fault::ProcKill);
        assert_eq!(decode_process_target(&bytes[..bytes.len() - 1]), None);
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(decode_process_target(&extra), None);
    }

    #[test]
    fn a_retired_tag_does_not_decode() {
        assert_eq!(decode_process_target(&[0, 0, 18]), None);
    }

    #[test]
    fn an_event_park_with_no_hold_does_not_decode() {
        let bytes = [0, 0, 21, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(decode_process_target(&bytes), None);
    }

    #[test]
    fn event_selectors_outside_their_ranges_do_not_decode() {
        let kill = process_target(0, &Fault::ProcEventKill { rarity: 64 });
        assert_eq!(decode_process_target(&kill), None);
        for edges in [0, crate::EVENT_PARK_EDGE_LIMIT + 1] {
            let park = process_target(
                0,
                &Fault::ProcEventPark {
                    edges,
                    hold: Span(1),
                    target: None,
                    at_resume: false,
                },
            );
            assert_eq!(decode_process_target(&park), None);
        }
    }
}
