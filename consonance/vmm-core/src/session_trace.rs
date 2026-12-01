// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{self, Write};

use sha2::{Digest, Sha256};

use crate::virtual_time::{
    LiveVirtualTimeTrace, LogDivergence, NormalizedLog, PlacementViolation, ScheduledInterrupt,
    check_delivery_placement, compare_normalized_logs,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTraceStart {
    InitialBoot,
    RecoveryBoot,
    Branch { snapshot: u64 },
    Replay { snapshot: u64 },
}

impl SessionTraceStart {
    fn encode(self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::InitialBoot => write!(out, "initial"),
            Self::RecoveryBoot => write!(out, "recovery"),
            Self::Branch { snapshot } => write!(out, "branch:{snapshot}"),
            Self::Replay { snapshot } => write!(out, "replay:{snapshot}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTraceSegment {
    start: SessionTraceStart,
    normalized: NormalizedLog,
    schedule: Vec<ScheduledInterrupt>,
}

impl SessionTraceSegment {
    pub(crate) fn capture(start: SessionTraceStart, trace: &LiveVirtualTimeTrace) -> Self {
        Self {
            start,
            normalized: trace.normalized_log().clone(),
            schedule: trace.schedule().to_vec(),
        }
    }

    pub fn start(&self) -> SessionTraceStart {
        self.start
    }

    pub fn normalized_log(&self) -> &NormalizedLog {
        &self.normalized
    }

    pub fn schedule(&self) -> &[ScheduledInterrupt] {
        &self.schedule
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionVirtualTimeTrace {
    segments: Vec<SessionTraceSegment>,
}

impl SessionVirtualTimeTrace {
    pub(crate) fn from_segments(segments: Vec<SessionTraceSegment>) -> Self {
        Self { segments }
    }

    pub fn segments(&self) -> &[SessionTraceSegment] {
        &self.segments
    }

    pub fn event_count(&self) -> usize {
        self.segments
            .iter()
            .map(|segment| segment.normalized.events.len())
            .sum()
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut body = Vec::new();
        self.write_body(&mut body)
            .expect("writing session trace to Vec cannot fail");
        let mut hasher = Sha256::new();
        hasher.update(b"consonance.session-prescriptive-log.v1\0");
        hasher.update(body);
        hasher.finalize().into()
    }

    pub fn write_text(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "format consonance.session-prescriptive-log.v1")?;
        writeln!(out, "digest {}", hex(&self.digest()))?;
        self.write_body(&mut out)
    }

    fn write_body(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "segments {}", self.segments.len())?;
        for (segment_index, segment) in self.segments.iter().enumerate() {
            write!(out, "segment {segment_index} start=")?;
            segment.start.encode(&mut out)?;
            writeln!(
                out,
                " events={} schedules={}",
                segment.normalized.events.len(),
                segment.schedule.len()
            )?;
            for event in &segment.normalized.events {
                writeln!(
                    out,
                    "event {segment_index}:{} class={:?} payload={} vns={} interrupts={:?} state_hash={}",
                    event.event_index,
                    event.class,
                    hex(&event.payload_digest),
                    event.vns_after,
                    event.interrupts,
                    event
                        .state_hash
                        .as_ref()
                        .map_or_else(|| "-".to_string(), |hash| hex(hash)),
                )?;
            }
            for scheduled in &segment.schedule {
                writeln!(
                    out,
                    "schedule {segment_index}:{} deadline_vns={} armed_for_event={} canceled_at_event={:?} interrupt_id={}",
                    scheduled.schedule_index,
                    scheduled.deadline_vns,
                    scheduled.armed_for_event,
                    scheduled.canceled_at_event,
                    scheduled.interrupt_id,
                )?;
            }
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionTraceDivergence {
    #[error("session trace segment count differs: left {left}, right {right}")]
    SegmentCount { left: usize, right: usize },
    #[error("session trace segment {segment_index} start differs")]
    Start { segment_index: usize },
    #[error("session trace segment {segment_index}: {divergence}")]
    Log {
        segment_index: usize,
        divergence: LogDivergence,
    },
    #[error("session trace segment {segment_index} schedule differs")]
    Schedule { segment_index: usize },
}

pub fn compare_session_traces(
    left: &SessionVirtualTimeTrace,
    right: &SessionVirtualTimeTrace,
) -> Result<(), SessionTraceDivergence> {
    for (segment_index, (a, b)) in left.segments.iter().zip(&right.segments).enumerate() {
        if a.start != b.start {
            return Err(SessionTraceDivergence::Start { segment_index });
        }
        compare_normalized_logs(&a.normalized, &b.normalized).map_err(|divergence| {
            SessionTraceDivergence::Log {
                segment_index,
                divergence,
            }
        })?;
        if a.schedule != b.schedule {
            return Err(SessionTraceDivergence::Schedule { segment_index });
        }
    }
    if left.segments.len() != right.segments.len() {
        return Err(SessionTraceDivergence::SegmentCount {
            left: left.segments.len(),
            right: right.segments.len(),
        });
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("session trace segment {segment_index}: {violation}")]
pub struct SessionPlacementViolation {
    pub segment_index: usize,
    pub violation: PlacementViolation,
}

pub fn check_session_delivery_placement(
    trace: &SessionVirtualTimeTrace,
) -> Result<(), SessionPlacementViolation> {
    for (segment_index, segment) in trace.segments.iter().enumerate() {
        check_delivery_placement(&segment.schedule, &segment.normalized).map_err(|violation| {
            SessionPlacementViolation {
                segment_index,
                violation,
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtual_time::{LogField, NormalizedEvent, NormalizedEventClass};

    fn segment(start: SessionTraceStart, vns: u64) -> SessionTraceSegment {
        SessionTraceSegment {
            start,
            normalized: NormalizedLog {
                events: vec![NormalizedEvent {
                    event_index: 0,
                    class: NormalizedEventClass::TimeRead,
                    payload_digest: [3; 32],
                    vns_after: vns,
                    interrupts: Vec::new(),
                    state_hash: Some([5; 32]),
                }],
            },
            schedule: Vec::new(),
        }
    }

    #[test]
    fn comparator_accepts_an_identical_restore_aware_sequence() {
        let trace = SessionVirtualTimeTrace::from_segments(vec![
            segment(SessionTraceStart::InitialBoot, 10),
            segment(SessionTraceStart::Replay { snapshot: 1 }, 4),
            segment(SessionTraceStart::Branch { snapshot: 2 }, 7),
        ]);
        assert_eq!(compare_session_traces(&trace, &trace.clone()), Ok(()));
        assert_eq!(check_session_delivery_placement(&trace), Ok(()));
        assert_eq!(trace.event_count(), 3);
        assert_eq!(trace.segments()[0].normalized_log().events.len(), 1);
        assert!(trace.segments()[0].schedule().is_empty());

        let mut text = Vec::new();
        trace.write_text(&mut text).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains("segment 0 start=initial events=1 schedules=0"));
        assert!(text.contains("segment 1 start=replay:1 events=1 schedules=0"));
        assert!(text.contains("segment 2 start=branch:2 events=1 schedules=0"));
        assert_eq!(hex(&[0x00, 0xab, 0xff]), "00abff");
    }

    #[test]
    fn schedule_count_text_and_placement_are_not_vacuous() {
        let mut scheduled = segment(SessionTraceStart::InitialBoot, 10);
        scheduled.schedule.push(ScheduledInterrupt {
            deadline_vns: 10,
            schedule_index: 0,
            armed_for_event: 0,
            canceled_at_event: None,
            interrupt_id: 27,
        });
        let trace = SessionVirtualTimeTrace::from_segments(vec![scheduled]);
        assert_eq!(trace.segments()[0].schedule().len(), 1);
        assert_eq!(trace.segments()[0].schedule()[0].interrupt_id, 27);
        assert!(matches!(
            check_session_delivery_placement(&trace),
            Err(SessionPlacementViolation {
                segment_index: 0,
                ..
            })
        ));
        let mut text = Vec::new();
        trace.write_text(&mut text).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.starts_with("format consonance.session-prescriptive-log.v1\ndigest "));
        assert!(text.contains("schedule 0:0 deadline_vns=10"));
    }

    #[test]
    fn comparator_rejects_a_planted_middle_segment_increment() {
        let left = SessionVirtualTimeTrace::from_segments(vec![
            segment(SessionTraceStart::InitialBoot, 10),
            segment(SessionTraceStart::Replay { snapshot: 1 }, 4),
            segment(SessionTraceStart::Branch { snapshot: 2 }, 7),
        ]);
        let mut right = left.clone();
        right.segments[1].normalized.events[0].vns_after += 1;
        assert_eq!(
            compare_session_traces(&left, &right),
            Err(SessionTraceDivergence::Log {
                segment_index: 1,
                divergence: LogDivergence {
                    event_index: 0,
                    field: LogField::VnsAfter,
                },
            })
        );
        assert_ne!(left.digest(), right.digest());
    }

    #[test]
    fn segment_boundaries_permit_real_vtime_rewinds() {
        let trace = SessionVirtualTimeTrace::from_segments(vec![
            segment(SessionTraceStart::InitialBoot, 100),
            segment(SessionTraceStart::Replay { snapshot: 1 }, 10),
        ]);
        assert_eq!(check_session_delivery_placement(&trace), Ok(()));
    }
}
