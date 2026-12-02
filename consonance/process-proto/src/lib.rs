// SPDX-License-Identifier: AGPL-3.0-or-later

use core::fmt;

pub mod debug;
pub mod events;

pub mod registers {
    pub const SUPERVISOR_REGISTER_BASE: u32 = 0x00ff_f000;
    pub const TICKS: u32 = SUPERVISOR_REGISTER_BASE;
    pub const ALIVE: u32 = SUPERVISOR_REGISTER_BASE + 1;
    pub const HOOKS_STARTED: u32 = SUPERVISOR_REGISTER_BASE + 2;
    pub const HOOKS_FINISHED: u32 = SUPERVISOR_REGISTER_BASE + 3;
    pub const UNEXPECTED_DEATHS: u32 = SUPERVISOR_REGISTER_BASE + 4;
    pub const RESTARTS: u32 = SUPERVISOR_REGISTER_BASE + 5;
    pub const EVENT_KILL_FIRES: u32 = SUPERVISOR_REGISTER_BASE + 6;
    pub const EVENT_KILL_SITE: u32 = SUPERVISOR_REGISTER_BASE + 7;
    pub const EVENT_PARK_FIRES: u32 = SUPERVISOR_REGISTER_BASE + 8;
    pub const WORKLOAD_STARTED: u32 = SUPERVISOR_REGISTER_BASE + 9;
    pub const WORKLOAD_FINISHED: u32 = SUPERVISOR_REGISTER_BASE + 10;
    pub const CHECKS_STARTED: u32 = SUPERVISOR_REGISTER_BASE + 11;
    pub const CHECKS_FINISHED: u32 = SUPERVISOR_REGISTER_BASE + 12;
    pub const INFRASTRUCTURE_ERROR: u32 = SUPERVISOR_REGISTER_BASE + 13;
    pub const EVENT_READY: u32 = SUPERVISOR_REGISTER_BASE + 14;
    pub const DISTURBANCE_GENERATION: u32 = SUPERVISOR_REGISTER_BASE + 15;
    pub const CHECK_ENABLED: u32 = SUPERVISOR_REGISTER_BASE + 16;
    pub const COMPLETED_CHECK_PID: u32 = SUPERVISOR_REGISTER_BASE + 17;
    pub const COMPLETED_CHECK_START_GENERATION: u32 = SUPERVISOR_REGISTER_BASE + 18;
    pub const COMPLETED_CHECK_END_GENERATION: u32 = SUPERVISOR_REGISTER_BASE + 19;
    pub const COMPLETED_CHECK_RUN: u32 = SUPERVISOR_REGISTER_BASE + 20;
    pub const PENDING_FAULTS: u32 = SUPERVISOR_REGISTER_BASE + 21;
    pub const EDGE_CROSSINGS: u32 = SUPERVISOR_REGISTER_BASE + 22;
    pub const EDGE_DIGEST: u32 = SUPERVISOR_REGISTER_BASE + 23;
    pub const EVENT_PARK_HELD: u32 = SUPERVISOR_REGISTER_BASE + 24;
    pub const EVENT_KILL_ARMED: u32 = SUPERVISOR_REGISTER_BASE + 25;
    pub const FAULT_FREE_CHECKS_STARTED: u32 = SUPERVISOR_REGISTER_BASE + 26;
    pub const FAULT_FREE_CHECKS_FINISHED: u32 = SUPERVISOR_REGISTER_BASE + 27;
    pub const FAULTS_IN_FORCE: u32 = SUPERVISOR_REGISTER_BASE + 28;
    pub const RECOVERY_PENDING: u32 = SUPERVISOR_REGISTER_BASE + 29;
    pub const FAULT_FREE_CHECK_PASSED: u32 = SUPERVISOR_REGISTER_BASE + 30;
}

pub const PROCESS_CLASS: u16 = 6;
pub const STANDING_NAMESPACE: u16 = 9;

const PAUSE: u8 = 9;
const KILL: u8 = 10;
const RESTART: u8 = 11;
const RUN_HOOK: u8 = 17;
const EVENT_KILL: u8 = 20;
const EVENT_PARK: u8 = 21;
const POWER_LOSS: u8 = 22;
const DISK_ERROR: u8 = 23;
const DISK_STALL: u8 = 24;
const DISK_CORRUPT: u8 = 25;
const CLOCK: u8 = 26;
const DISK_FAIL_ONCE: u8 = 27;
const PARK_TARGETED: u8 = 1;
const PARK_AT_RESUME: u8 = 2;
pub const CLOCK_RATE_STOPPED_PPM: i32 = -1_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ProcessAction {
    Pause(u64),
    Kill,
    Restart,
    RunHook(u32),
    EventKill {
        rarity: u8,
    },
    EventPark {
        edges: u32,
        hold_nanos: u64,
        target: Option<events::ParkTarget>,
        at_resume: bool,
    },
    PowerLoss {
        choice: u64,
    },
    DiskError,
    DiskStall {
        hold_nanos: u64,
    },
    DiskCorrupt {
        choice: u64,
    },
    DiskFailOnce {
        choice: u64,
    },
    Clock {
        offset_nanos: i64,
        rate_ppm: i32,
        spread: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum DiskRequestClass {
    Write,
    Flush,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DiskFailure {
    pub class: DiskRequestClass,
    pub skip: u64,
}

impl DiskFailure {
    pub const FLUSH_BIT: u64 = 1 << 63;
    pub const EXPONENT_SHIFT: u32 = 60;
    pub const EXPONENT_MASK: u64 = 0b111;
    pub const MAX_SKIP: u64 = 254;

    #[must_use]
    pub fn from_choice(choice: u64) -> Self {
        let class = if choice & Self::FLUSH_BIT == 0 {
            DiskRequestClass::Write
        } else {
            DiskRequestClass::Flush
        };
        let exponent = (choice >> Self::EXPONENT_SHIFT) & Self::EXPONENT_MASK;
        let span = (1u64 << exponent) - 1;
        Self {
            class,
            skip: span + (choice & span),
        }
    }

    #[must_use]
    pub fn request(self) -> String {
        format!("{} {}", ordinal(self.skip + 1), self.class.noun())
    }
}

impl DiskRequestClass {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Flush => "flush",
        }
    }

    #[must_use]
    pub fn noun(self) -> &'static str {
        match self {
            Self::Write => "plain write",
            Self::Flush => "flush",
        }
    }

    #[must_use]
    pub fn plural(self) -> &'static str {
        match self {
            Self::Write => "plain writes",
            Self::Flush => "flushes",
        }
    }

    #[must_use]
    pub fn fail_once_assertion(self) -> &'static str {
        match self {
            Self::Write => FAIL_ONCE_WRITE_ASSERTION,
            Self::Flush => FAIL_ONCE_FLUSH_ASSERTION,
        }
    }
}

pub const FAIL_ONCE_WRITE_ASSERTION: &str = "disk: a fail-once window failed a plain write";
pub const FAIL_ONCE_FLUSH_ASSERTION: &str = "disk: a fail-once window failed a flush";
pub const FAIL_ONCE_EXIT_ASSERTION: &str = "disk: a node exited after a fail-once request failed";

#[must_use]
pub fn is_fail_once_assertion(id: &str) -> bool {
    matches!(
        id,
        FAIL_ONCE_WRITE_ASSERTION | FAIL_ONCE_FLUSH_ASSERTION | FAIL_ONCE_EXIT_ASSERTION
    )
}

fn ordinal(value: u64) -> String {
    let suffix = match (value % 10, value % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{value}{suffix}")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    pub class: u16,
    pub target: Vec<u8>,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProcessWindow {
    pub node: u16,
    pub action: ProcessAction,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireError {
    Malformed,
    TargetTooLarge,
    TooManyWindows,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Malformed => "malformed process wire data",
            Self::TargetTooLarge => "process target exceeds u16 length",
            Self::TooManyWindows => "process window count exceeds u32",
        };
        f.write_str(text)
    }
}

impl std::error::Error for WireError {}

impl ProcessAction {
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(25);
        write_action(&mut out, self);
        out
    }

    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let action = read_action(&mut reader).ok()?;
        reader.at_end().then_some(action)
    }
}

pub const EVERY_NODE: u16 = u16::MAX;
pub const ROLE_NODE: u16 = u16::MAX - 1;

#[must_use]
pub fn encode_target(node: u16, action: &ProcessAction) -> Vec<u8> {
    let mut out = node.to_le_bytes().to_vec();
    write_action(&mut out, *action);
    out
}

#[must_use]
pub fn decode_target(bytes: &[u8]) -> Option<(u16, ProcessAction)> {
    let mut reader = Reader::new(bytes);
    let node = reader.u16().ok()?;
    let action = read_action(&mut reader).ok()?;
    reader.at_end().then_some((node, action))
}

pub use decode_target as decode_process_target;
pub use encode_target as encode_process_target;

pub fn encode_windows(windows: &[Window]) -> Result<Vec<u8>, WireError> {
    let count = u32::try_from(windows.len()).map_err(|_| WireError::TooManyWindows)?;
    let mut out = Vec::new();
    put_u32(&mut out, count);
    for window in windows {
        write_window(&mut out, window)?;
    }
    Ok(out)
}

pub fn decode_windows(bytes: &[u8]) -> Result<Vec<Window>, WireError> {
    let mut reader = Reader::new(bytes);
    let windows = read_windows(&mut reader)?;
    if reader.at_end() {
        Ok(windows)
    } else {
        Err(WireError::Malformed)
    }
}

pub fn encode_standing(moment: u64, windows: &[Window]) -> Result<Vec<u8>, WireError> {
    let mut out = moment.to_le_bytes().to_vec();
    out.extend(encode_windows(windows)?);
    Ok(out)
}

pub fn decode_standing(bytes: &[u8]) -> Result<(u64, Vec<Window>), WireError> {
    let mut reader = Reader::new(bytes);
    let moment = reader.u64()?;
    let windows = read_windows(&mut reader)?;
    if reader.at_end() {
        Ok((moment, windows))
    } else {
        Err(WireError::Malformed)
    }
}

#[must_use]
pub fn encode_standing_question(after: Option<u64>) -> Vec<u8> {
    after.map_or_else(Vec::new, |after| after.to_le_bytes().to_vec())
}

pub fn decode_standing_question(bytes: &[u8]) -> Result<Option<u64>, WireError> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let bytes: [u8; 8] = bytes.try_into().map_err(|_| WireError::Malformed)?;
    Ok(Some(u64::from_le_bytes(bytes)))
}

pub fn encode_process_windows(
    moment: u64,
    windows: &[ProcessWindow],
) -> Result<Vec<u8>, WireError> {
    let raw = windows
        .iter()
        .map(|window| Window {
            class: PROCESS_CLASS,
            target: encode_target(window.node, &window.action),
            start: window.start,
            end: window.end,
        })
        .collect::<Vec<_>>();
    encode_standing(moment, &raw)
}

pub fn decode_process_windows(bytes: &[u8]) -> Result<(u64, Vec<ProcessWindow>), WireError> {
    let (moment, windows) = decode_standing(bytes)?;
    let mut process = Vec::new();
    for window in windows {
        if window.class != PROCESS_CLASS {
            continue;
        }
        let Some((node, action)) = decode_target(&window.target) else {
            continue;
        };
        process.push(ProcessWindow {
            node,
            action,
            start: window.start,
            end: window.end,
        });
    }
    Ok((moment, process))
}

fn write_action(out: &mut Vec<u8>, action: ProcessAction) {
    match action {
        ProcessAction::Pause(nanos) => {
            out.push(PAUSE);
            put_u64(out, nanos);
        }
        ProcessAction::Kill => out.push(KILL),
        ProcessAction::Restart => out.push(RESTART),
        ProcessAction::RunHook(id) => {
            out.push(RUN_HOOK);
            put_u32(out, id);
        }
        ProcessAction::EventKill { rarity } => {
            out.push(EVENT_KILL);
            out.push(rarity);
        }
        ProcessAction::EventPark {
            edges,
            hold_nanos,
            target,
            at_resume,
        } => {
            out.push(EVENT_PARK);
            put_u32(out, edges);
            put_u64(out, hold_nanos);
            let at_resume = if at_resume { PARK_AT_RESUME } else { 0 };
            match target {
                None => out.push(at_resume),
                Some(target) => {
                    out.push(PARK_TARGETED | at_resume);
                    put_u64(out, target.start);
                    put_u64(out, target.end);
                }
            }
        }
        ProcessAction::PowerLoss { choice } => {
            out.push(POWER_LOSS);
            put_u64(out, choice);
        }
        ProcessAction::DiskError => out.push(DISK_ERROR),
        ProcessAction::DiskStall { hold_nanos } => {
            out.push(DISK_STALL);
            put_u64(out, hold_nanos);
        }
        ProcessAction::DiskCorrupt { choice } => {
            out.push(DISK_CORRUPT);
            put_u64(out, choice);
        }
        ProcessAction::DiskFailOnce { choice } => {
            out.push(DISK_FAIL_ONCE);
            put_u64(out, choice);
        }
        ProcessAction::Clock {
            offset_nanos,
            rate_ppm,
            spread,
        } => {
            out.push(CLOCK);
            out.extend_from_slice(&offset_nanos.to_le_bytes());
            out.extend_from_slice(&rate_ppm.to_le_bytes());
            put_u64(out, spread);
        }
    }
}

fn read_action(reader: &mut Reader<'_>) -> Result<ProcessAction, WireError> {
    match reader.u8()? {
        PAUSE => Ok(ProcessAction::Pause(reader.u64()?)),
        KILL => Ok(ProcessAction::Kill),
        RESTART => Ok(ProcessAction::Restart),
        RUN_HOOK => Ok(ProcessAction::RunHook(reader.u32()?)),
        EVENT_KILL => {
            let rarity = reader.u8()?;
            if rarity >= events::EVENT_RARITY_LIMIT {
                return Err(WireError::Malformed);
            }
            Ok(ProcessAction::EventKill { rarity })
        }
        EVENT_PARK => {
            let edges = reader.u32()?;
            let hold_nanos = reader.u64()?;
            if edges == 0 || edges > events::EVENT_PARK_EDGE_LIMIT || hold_nanos == 0 {
                return Err(WireError::Malformed);
            }
            let flags = reader.u8()?;
            if flags & !(PARK_TARGETED | PARK_AT_RESUME) != 0 {
                return Err(WireError::Malformed);
            }
            let target = if flags & PARK_TARGETED == 0 {
                None
            } else {
                Some(
                    events::ParkTarget::new(reader.u64()?, reader.u64()?)
                        .ok_or(WireError::Malformed)?,
                )
            };
            Ok(ProcessAction::EventPark {
                edges,
                hold_nanos,
                target,
                at_resume: flags & PARK_AT_RESUME != 0,
            })
        }
        POWER_LOSS => Ok(ProcessAction::PowerLoss {
            choice: reader.u64()?,
        }),
        DISK_ERROR => Ok(ProcessAction::DiskError),
        DISK_STALL => {
            let hold_nanos = reader.u64()?;
            if hold_nanos == 0 {
                return Err(WireError::Malformed);
            }
            Ok(ProcessAction::DiskStall { hold_nanos })
        }
        DISK_CORRUPT => Ok(ProcessAction::DiskCorrupt {
            choice: reader.u64()?,
        }),
        DISK_FAIL_ONCE => Ok(ProcessAction::DiskFailOnce {
            choice: reader.u64()?,
        }),
        CLOCK => {
            let offset_nanos = i64::from_le_bytes(reader.u64()?.to_le_bytes());
            let rate_ppm = i32::from_le_bytes(reader.u32()?.to_le_bytes());
            let spread = reader.u64()?;
            if rate_ppm < CLOCK_RATE_STOPPED_PPM {
                return Err(WireError::Malformed);
            }
            Ok(ProcessAction::Clock {
                offset_nanos,
                rate_ppm,
                spread,
            })
        }
        _ => Err(WireError::Malformed),
    }
}

fn write_window(out: &mut Vec<u8>, window: &Window) -> Result<(), WireError> {
    let length = u16::try_from(window.target.len()).map_err(|_| WireError::TargetTooLarge)?;
    put_u16(out, window.class);
    put_u16(out, length);
    out.extend_from_slice(&window.target);
    put_u64(out, window.start);
    put_u64(out, window.end);
    Ok(())
}

fn read_windows(reader: &mut Reader<'_>) -> Result<Vec<Window>, WireError> {
    let count = reader.u32()?;
    let minimum = usize::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(20))
        .ok_or(WireError::Malformed)?;
    if minimum > reader.remaining() {
        return Err(WireError::Malformed);
    }
    let mut windows = Vec::new();
    for _ in 0..count {
        let class = reader.u16()?;
        let length = usize::from(reader.u16()?);
        let target = reader.bytes(length)?.to_vec();
        let start = reader.u64()?;
        let end = reader.u64()?;
        windows.push(Window {
            class,
            target,
            start,
            end,
        });
    }
    Ok(windows)
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn at_end(&self) -> bool {
        self.offset == self.bytes.len()
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], WireError> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or(WireError::Malformed)?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(WireError::Malformed)?;
        self.offset = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        let bytes = self.bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        let bytes = self.bytes(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions() -> [ProcessAction; 13] {
        [
            ProcessAction::Pause(1234),
            ProcessAction::Kill,
            ProcessAction::Restart,
            ProcessAction::RunHook(7),
            ProcessAction::EventKill { rarity: 3 },
            ProcessAction::EventPark {
                edges: 5,
                hold_nanos: 2_000_000,
                target: None,
                at_resume: false,
            },
            ProcessAction::EventPark {
                edges: 1,
                hold_nanos: 2_000_000,
                target: events::ParkTarget::new(0x40, 0x41),
                at_resume: false,
            },
            ProcessAction::PowerLoss { choice: 0x0102 },
            ProcessAction::DiskError,
            ProcessAction::DiskStall {
                hold_nanos: 2_000_000,
            },
            ProcessAction::DiskCorrupt { choice: 0x0304 },
            ProcessAction::DiskFailOnce { choice: 0x0506 },
            ProcessAction::Clock {
                offset_nanos: -2,
                rate_ppm: 500,
                spread: 0x0102,
            },
        ]
    }

    #[test]
    fn lifecycle_register_block_is_pinned() {
        use registers::*;

        assert_eq!(
            [
                TICKS,
                ALIVE,
                HOOKS_STARTED,
                HOOKS_FINISHED,
                UNEXPECTED_DEATHS,
                RESTARTS,
                EVENT_KILL_FIRES,
                EVENT_KILL_SITE,
                EVENT_PARK_FIRES,
                WORKLOAD_STARTED,
                WORKLOAD_FINISHED,
                CHECKS_STARTED,
                CHECKS_FINISHED,
                INFRASTRUCTURE_ERROR,
                EVENT_READY,
                DISTURBANCE_GENERATION,
                CHECK_ENABLED,
                COMPLETED_CHECK_PID,
                COMPLETED_CHECK_START_GENERATION,
                COMPLETED_CHECK_END_GENERATION,
                COMPLETED_CHECK_RUN,
                PENDING_FAULTS,
                EDGE_CROSSINGS,
                EDGE_DIGEST,
                EVENT_PARK_HELD,
                EVENT_KILL_ARMED,
                FAULT_FREE_CHECKS_STARTED,
                FAULT_FREE_CHECKS_FINISHED,
                FAULTS_IN_FORCE,
                RECOVERY_PENDING,
                FAULT_FREE_CHECK_PASSED,
            ],
            core::array::from_fn(|offset| SUPERVISOR_REGISTER_BASE + offset as u32)
        );
    }

    #[test]
    fn process_actions_round_trip_and_keep_the_existing_tags() {
        let expected = [
            vec![9, 0xd2, 0x04, 0, 0, 0, 0, 0, 0],
            vec![10],
            vec![11],
            vec![17, 7, 0, 0, 0],
            vec![20, 3],
            vec![21, 5, 0, 0, 0, 0x80, 0x84, 0x1e, 0, 0, 0, 0, 0, 0],
            vec![
                21, 1, 0, 0, 0, 0x80, 0x84, 0x1e, 0, 0, 0, 0, 0, 1, 0x40, 0, 0, 0, 0, 0, 0, 0,
                0x41, 0, 0, 0, 0, 0, 0, 0,
            ],
            vec![22, 0x02, 0x01, 0, 0, 0, 0, 0, 0],
            vec![23],
            vec![24, 0x80, 0x84, 0x1e, 0, 0, 0, 0, 0],
            vec![25, 0x04, 0x03, 0, 0, 0, 0, 0, 0],
            vec![27, 0x06, 0x05, 0, 0, 0, 0, 0, 0],
            vec![
                26, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xf4, 0x01, 0, 0, 0x02, 0x01,
                0, 0, 0, 0, 0, 0,
            ],
            vec![
                19, 0x86, 0x0e, 0x4b, 0, 0, 0, 0, 0, 28, 0, 0, 0, 0x80, 0x84, 0x1e, 0, 0, 0, 0, 0,
            ],
        ];
        for (action, expected) in actions().into_iter().zip(expected) {
            assert_eq!(action.encode(), expected);
            assert_eq!(ProcessAction::decode(&expected), Some(action));
        }
    }

    #[test]
    fn process_target_preserves_node_prefix_and_rejects_trailing_data() {
        let bytes = encode_target(3, &ProcessAction::RunHook(7));
        assert_eq!(bytes, [3, 0, 17, 7, 0, 0, 0]);
        assert_eq!(decode_target(&bytes), Some((3, ProcessAction::RunHook(7))));
        assert_eq!(decode_target(&bytes[..bytes.len() - 1]), None);
        let mut extra = bytes;
        extra.push(0);
        assert_eq!(decode_target(&extra), None);
    }

    #[test]
    fn event_park_requires_an_edge_count_in_range_and_positive_hold() {
        for (edges, hold_nanos) in [(0, 1), (events::EVENT_PARK_EDGE_LIMIT + 1, 1), (1, 0)] {
            assert_eq!(
                ProcessAction::decode(
                    &ProcessAction::EventPark {
                        edges,
                        hold_nanos,
                        target: None,
                        at_resume: false,
                    }
                    .encode()
                ),
                None
            );
        }
        let longest = ProcessAction::EventPark {
            edges: events::EVENT_PARK_EDGE_LIMIT,
            hold_nanos: 1,
            target: None,
            at_resume: false,
        };
        assert_eq!(ProcessAction::decode(&longest.encode()), Some(longest));
        let empty = ProcessAction::EventPark {
            edges: 1,
            hold_nanos: 1,
            target: Some(events::ParkTarget { start: 9, end: 9 }),
            at_resume: false,
        };
        assert_eq!(ProcessAction::decode(&empty.encode()), None);
        let mut unknown = longest.encode();
        *unknown.last_mut().expect("presence byte") = 4;
        assert_eq!(ProcessAction::decode(&unknown), None);
    }

    #[test]
    fn a_park_at_resume_sets_its_flag_beside_the_target_flag() {
        for (target, flags) in [(None, 2), (events::ParkTarget::new(0x40, 0x41), 3)] {
            let park = ProcessAction::EventPark {
                edges: 1,
                hold_nanos: 2_000_000,
                target,
                at_resume: true,
            };
            let bytes = park.encode();
            assert_eq!(bytes[13], flags);
            assert_eq!(ProcessAction::decode(&bytes), Some(park));
        }
    }

    #[test]
    fn a_disk_stall_requires_a_positive_hold() {
        assert_eq!(
            ProcessAction::decode(&ProcessAction::DiskStall { hold_nanos: 0 }.encode()),
            None
        );
        assert_eq!(ProcessAction::decode(&[23, 0]), None);
    }

    #[test]
    fn a_disk_failure_choice_picks_the_class_from_the_top_bit_and_a_log_uniform_skip() {
        let write = DiskFailure::from_choice(0);
        assert_eq!(write.class, DiskRequestClass::Write);
        assert_eq!(write.skip, 0);
        let flush = DiskFailure::from_choice(DiskFailure::FLUSH_BIT);
        assert_eq!(flush.class, DiskRequestClass::Flush);
        assert_eq!(flush.skip, 0);
        assert_eq!(
            DiskFailure::from_choice(u64::MAX).skip,
            DiskFailure::MAX_SKIP
        );
        assert_eq!(
            DiskFailure::from_choice(u64::MAX).class,
            DiskRequestClass::Flush
        );
        let mut counts = [0u32; 8];
        for exponent in 0..8u64 {
            for low in [0u64, 1, 0x7f, 0xff, 0x0123_4567] {
                let choice = (exponent << DiskFailure::EXPONENT_SHIFT) | low;
                let skip = DiskFailure::from_choice(choice).skip;
                assert!(skip >= (1 << exponent) - 1);
                assert!(skip <= (2 << exponent) - 2);
                counts[usize::try_from((skip + 1).ilog2()).unwrap()] += 1;
            }
        }
        assert_eq!(counts, [5; 8]);
    }

    #[test]
    fn a_disk_failure_names_its_request_by_ordinal_and_class() {
        let request = |choice| DiskFailure::from_choice(choice).request();
        assert_eq!(request(0), "1st plain write");
        assert_eq!(request(DiskFailure::FLUSH_BIT | (1 << 60)), "2nd flush");
        assert_eq!(request(DiskFailure::FLUSH_BIT | (1 << 60) | 1), "3rd flush");
        assert_eq!(request((3 << 60) | 3), "11th plain write");
        assert_eq!(request((3 << 60) | 5), "13th plain write");
        assert_eq!(request((4 << 60) | 6), "22nd plain write");
        assert_eq!(request(u64::MAX), "255th flush");
        assert_eq!(DiskRequestClass::Write.plural(), "plain writes");
        assert_eq!(DiskRequestClass::Flush.plural(), "flushes");
    }

    #[test]
    fn a_clock_rate_below_a_stopped_clock_is_rejected() {
        let stopped = ProcessAction::Clock {
            offset_nanos: i64::MIN,
            rate_ppm: CLOCK_RATE_STOPPED_PPM,
            spread: u64::MAX,
        };
        assert_eq!(ProcessAction::decode(&stopped.encode()), Some(stopped));
        let backward = ProcessAction::Clock {
            offset_nanos: 0,
            rate_ppm: CLOCK_RATE_STOPPED_PPM - 1,
            spread: 0,
        };
        assert_eq!(ProcessAction::decode(&backward.encode()), None);
    }

    #[test]
    fn standing_windows_round_trip_and_filter_process_class() {
        let windows = [
            Window {
                class: PROCESS_CLASS,
                target: encode_target(1, &ProcessAction::Pause(20)),
                start: 5,
                end: 10,
            },
            Window {
                class: 4,
                target: vec![1, 2],
                start: 0,
                end: u64::MAX,
            },
        ];
        let bytes = encode_standing(77, &windows).unwrap();
        assert_eq!(decode_standing(&bytes), Ok((77, windows.to_vec())));
        assert_eq!(
            decode_process_windows(&bytes).unwrap(),
            (
                77,
                vec![ProcessWindow {
                    node: 1,
                    action: ProcessAction::Pause(20),
                    start: 5,
                    end: 10,
                }]
            )
        );
    }

    #[test]
    fn standing_questions_round_trip() {
        assert_eq!(encode_standing_question(None), Vec::<u8>::new());
        assert_eq!(decode_standing_question(&[]), Ok(None));
        let question = encode_standing_question(Some(0x0102_0304_0506_0708));
        assert_eq!(
            decode_standing_question(&question),
            Ok(Some(0x0102_0304_0506_0708))
        );
        assert_eq!(
            decode_standing_question(&question[..7]),
            Err(WireError::Malformed)
        );
    }

    #[test]
    fn malformed_and_trailing_windows_are_rejected() {
        let bytes = encode_standing(
            1,
            &[Window {
                class: PROCESS_CLASS,
                target: vec![1],
                start: 2,
                end: 3,
            }],
        )
        .unwrap();
        for length in 0..bytes.len() {
            assert!(
                decode_standing(&bytes[..length]).is_err(),
                "length {length}"
            );
        }
        let mut extra = bytes;
        extra.push(0);
        assert_eq!(decode_standing(&extra), Err(WireError::Malformed));
        assert_eq!(decode_windows(&[1, 0, 0, 0]), Err(WireError::Malformed));
    }

    #[test]
    fn typed_process_windows_preserve_moment_and_all_actions() {
        let windows: Vec<_> = actions()
            .into_iter()
            .enumerate()
            .map(|(index, action)| ProcessWindow {
                node: u16::try_from(index).unwrap(),
                action,
                start: 42,
                end: 100,
            })
            .collect();
        let encoded = encode_process_windows(99, &windows).unwrap();
        assert_eq!(decode_process_windows(&encoded), Ok((99, windows)));
    }

    #[test]
    fn empty_targets_and_empty_window_lists_are_valid() {
        assert_eq!(decode_windows(&[0, 0, 0, 0]), Ok(Vec::new()));
        let windows = vec![Window {
            class: 4,
            target: Vec::new(),
            start: 0,
            end: 1,
        }];
        assert_eq!(
            decode_windows(&encode_windows(&windows).unwrap()),
            Ok(windows)
        );
    }

    #[test]
    fn wire_errors_describe_the_failed_contract() {
        for (error, expected) in [
            (WireError::Malformed, "malformed process wire data"),
            (
                WireError::TargetTooLarge,
                "process target exceeds u16 length",
            ),
            (
                WireError::TooManyWindows,
                "process window count exceeds u32",
            ),
        ] {
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn a_target_larger_than_u16_is_rejected() {
        let window = Window {
            class: PROCESS_CLASS,
            target: vec![0; usize::from(u16::MAX) + 1],
            start: 0,
            end: 1,
        };
        assert_eq!(encode_windows(&[window]), Err(WireError::TargetTooLarge));
    }
}
