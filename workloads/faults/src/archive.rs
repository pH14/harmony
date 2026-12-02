// SPDX-License-Identifier: AGPL-3.0-or-later

use std::{
    collections::BTreeMap,
    error::Error,
    num::{NonZeroU16, NonZeroUsize},
};

use serde::{Deserialize, Serialize};

use fault_policy::ParkTarget;
use searcher::search::{
    archive::{ArchiveEntryReport, ProgressPoint, SelectorAccounting, entries_by_suffix},
    assertion::{AssertionKey, StageFalls},
    campaign::{ArchiveFormat, ArchiveFormatName, ArchiveReportFormat},
    draw_tables::DrawView,
    rand::RomuDuoJrRand,
};

use crate::assertion::Assertions;
use crate::bundle::{FaultKind, FaultVocabulary};
use crate::target::{FaultAction, FaultObservations, FaultOperation, SUPERVISOR_TICK_MICROS};

pub use searcher::search::archive::MAX_ARCHIVE_ENTRIES;

pub const REPLACEMENT_IDENTIFIER: &str = "fewest_planned_ticks";

pub const ACTION_HOST_TICKS: u64 = 256;
pub const DURATION_IDENTIFIER: &str = "adaptive_action_ticks_v4";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultMilestones {
    pub sometimes: u32,
    pub hooks_finished: u64,
    pub bug: bool,
}

#[must_use]
pub fn milestones(observations: &FaultObservations) -> FaultMilestones {
    FaultMilestones {
        sometimes: observations.assertions.key().count,
        hooks_finished: observations.hooks_finished,
        bug: observations.is_bug(),
    }
}

pub fn merge_milestones(into: &mut FaultMilestones, from: FaultMilestones) {
    into.sometimes = into.sometimes.max(from.sometimes);
    into.hooks_finished = into.hooks_finished.max(from.hooks_finished);
    into.bug |= from.bug;
}

#[must_use]
pub fn milestone_key(value: FaultMilestones) -> (u32, u64) {
    (value.sometimes, value.hooks_finished)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct FaultProgressWatermark {
    pub sometimes_sites: u32,
    pub hooks_finished: u64,
    pub ticks: u64,
}

pub fn merge_progress_watermark(
    watermark: &mut FaultProgressWatermark,
    observations: &[FaultObservations],
) {
    for observation in observations {
        *watermark = (*watermark).max(FaultProgressWatermark {
            sometimes_sites: observation.assertions.key().count,
            hooks_finished: observation.hooks_finished,
            ticks: observation.ticks,
        });
    }
}

#[must_use]
pub fn action_cost(action: &FaultAction) -> u64 {
    crate::target::action_ticks(action).saturating_add(ACTION_HOST_TICKS)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawProfile {
    pub kinds: u64,
    pub wait_weight: usize,
    pub wait_draws_hooks: bool,
}

pub const QUIET_WEIGHT_EXPONENTS: usize = 7;

const WAIT_DRAWS_HOOKS_BIT: u32 = 63;

const HOOK_ALTERNATIVE: usize = 4;

impl DrawProfile {
    pub const EVERY_KIND: Self = Self {
        kinds: u64::MAX,
        wait_weight: 1,
        wait_draws_hooks: false,
    };

    pub fn draw(
        rand: &mut RomuDuoJrRand,
        vocabulary: &FaultVocabulary,
    ) -> Result<Self, Box<dyn Error>> {
        let kinds = rand.next_u64();
        let exponent = rand
            .below(NonZeroUsize::new(QUIET_WEIGHT_EXPONENTS).ok_or("empty quiet weight range")?);
        Ok(Self {
            kinds,
            wait_weight: 1 << exponent,
            wait_draws_hooks: vocabulary.hooks_replace_waits()
                && kinds >> WAIT_DRAWS_HOOKS_BIT == 1,
        })
    }
}

pub fn sample_action(
    rand: &mut RomuDuoJrRand,
    vocabulary: &FaultVocabulary,
    event_ready: u64,
    ticks: NonZeroU16,
    view: Option<DrawView<'_, FaultAction>>,
) -> Result<FaultAction, Box<dyn Error>> {
    sample_profiled_action(
        rand,
        vocabulary,
        event_ready,
        ticks,
        view,
        DrawProfile::EVERY_KIND,
    )
}

pub fn sample_profiled_action(
    rand: &mut RomuDuoJrRand,
    vocabulary: &FaultVocabulary,
    event_ready: u64,
    ticks: NonZeroU16,
    view: Option<DrawView<'_, FaultAction>>,
    profile: DrawProfile,
) -> Result<FaultAction, Box<dyn Error>> {
    let pick = |rand: &mut RomuDuoJrRand, len: usize| -> Result<usize, Box<dyn Error>> {
        Ok(rand.below(NonZeroUsize::new(len).ok_or("empty fault vocabulary alternative")?))
    };
    let node = u16::try_from(pick(rand, usize::from(vocabulary.nodes()))?)?;
    let node_mask = u64::MAX >> (64 - vocabulary.nodes());
    let event_ready = event_ready & node_mask;
    let several = vocabulary.nodes() > 1;
    let disks = !vocabulary.disks().is_empty();
    let events = vocabulary.instrumented_events() && event_ready != 0;
    let offered = [
        (FaultKind::Kill, 1, true),
        (FaultKind::Pause, 2, true),
        (FaultKind::Restart, 3, true),
        (
            FaultKind::Hook,
            HOOK_ALTERNATIVE,
            !vocabulary.hooks().is_empty(),
        ),
        (FaultKind::KillAll, 7, several),
        (FaultKind::PowerLoss, 8, disks),
        (FaultKind::DiskError, 10, disks),
        (FaultKind::DiskStall, 11, disks),
        (
            FaultKind::DiskCorrupt,
            12,
            !vocabulary.checksummed().is_empty(),
        ),
        (FaultKind::DiskFailOnce, 15, disks),
        (FaultKind::PowerLossAll, 9, disks && several),
        (FaultKind::Clock, 13, vocabulary.clock_faults()),
        (
            FaultKind::ClockAll,
            14,
            vocabulary.clock_faults() && several,
        ),
        (FaultKind::EventKill, 5, events),
        (FaultKind::EventPark, 6, events),
    ]
    .into_iter()
    .filter(|&(kind, _, offered)| offered && vocabulary.draws(kind))
    .map(|(_, alternative, _)| alternative)
    .collect::<Vec<_>>();
    let kept = offered
        .iter()
        .copied()
        .filter(|&alternative| profile.kinds & (1 << alternative) != 0)
        .collect::<Vec<_>>();
    let quiet = if profile.wait_draws_hooks && offered.contains(&HOOK_ALTERNATIVE) {
        HOOK_ALTERNATIVE
    } else {
        0
    };
    let faults = if kept.is_empty() { offered } else { kept };
    let drawn = pick(rand, profile.wait_weight + faults.len())?;
    let alternative = drawn
        .checked_sub(profile.wait_weight)
        .map_or(quiet, |index| faults[index]);
    let event_node = |rand: &mut RomuDuoJrRand| -> Result<u16, Box<dyn Error>> {
        let index = pick(rand, event_ready.count_ones() as usize)?;
        let mut bits = event_ready;
        for _ in 0..index {
            bits &= bits - 1;
        }
        Ok(u16::try_from(bits.trailing_zeros())?)
    };
    let disk = |rand: &mut RomuDuoJrRand| -> Result<u16, Box<dyn Error>> {
        Ok(vocabulary.disks()[pick(rand, vocabulary.disks().len())?])
    };
    let checksummed = |rand: &mut RomuDuoJrRand| -> Result<u16, Box<dyn Error>> {
        Ok(vocabulary.checksummed()[pick(rand, vocabulary.checksummed().len())?])
    };
    let action = match alternative {
        0 => FaultOperation::Wait(ticks),
        1 => FaultOperation::Kill(node, ticks),
        2 => FaultOperation::Pause(
            if vocabulary.role_pauses() {
                process_proto::ROLE_NODE
            } else {
                node
            },
            ticks,
        ),
        3 => FaultOperation::Restart(node, ticks),
        HOOK_ALTERNATIVE => FaultOperation::Hook(
            vocabulary.hooks()[pick(rand, vocabulary.hooks().len())?],
            ticks,
        ),
        7 => FaultOperation::KillAll(ticks),
        8 => FaultOperation::PowerLoss(disk(rand)?, ticks),
        9 => FaultOperation::PowerLossAll(ticks),
        10 => FaultOperation::DiskError(disk(rand)?, ticks),
        11 => FaultOperation::DiskStall(disk(rand)?, ticks),
        12 => FaultOperation::DiskCorrupt(checksummed(rand)?, ticks),
        15 => FaultOperation::DiskFailOnce(disk(rand)?, ticks),
        13 => {
            let (offset_ms, rate_ppm) = clock_shift(rand)?;
            FaultOperation::Clock {
                node,
                offset_ms,
                rate_ppm,
                ticks,
            }
        }
        14 => {
            let (offset_ms, rate_ppm) = clock_shift(rand)?;
            FaultOperation::ClockAll {
                offset_ms,
                rate_ppm,
                ticks,
            }
        }
        5 => FaultOperation::EventKill {
            node: event_node(rand)?,
            rarity: u8::try_from(pick(rand, 64)?)?,
            ticks,
        },
        _ => {
            let node = event_node(rand)?;
            let target = match view {
                Some(view) => park_target(rand, view)?,
                None => None,
            };
            FaultOperation::EventPark {
                node,
                edges: if target.is_some() {
                    1
                } else {
                    park_edges(rand)?
                },
                hold_us: park_hold_us(rand, ticks)?,
                ticks,
                target,
            }
        }
    };
    let quantum = searcher::search::duration::DurationPolicy::draw_without_history(
        rand,
        std::num::NonZeroU64::new(u64::from(u16::MAX)).unwrap(),
    );
    let action = FaultAction::new(action, NonZeroU16::new(u16::try_from(quantum)?).unwrap())
        .with_choice(rand.next_u64());
    Ok(if vocabulary.draws(FaultKind::PowerLoss) {
        action
    } else {
        action.without_power_loss()
    })
}

const PARK_EDGE_EXPONENTS: u32 = 14;

const CLOCK_OFFSET_EXPONENTS: u32 = 19;

const CLOCK_RATE_EXPONENTS: u32 = 13;

const CLOCK_RATE_UNIT_PPM: i32 = 1_000;

fn clock_shift(rand: &mut RomuDuoJrRand) -> Result<(i32, i32), Box<dyn Error>> {
    let mut below = |len: u32| -> Result<u32, Box<dyn Error>> {
        Ok(u32::try_from(rand.below(
            NonZeroUsize::new(usize::try_from(len)?).ok_or("empty clock range")?,
        ))?)
    };
    let rate = below(2)? == 1;
    let negative = below(2)? == 1;
    let magnitude = if rate {
        CLOCK_RATE_UNIT_PPM << below(CLOCK_RATE_EXPONENTS)?
    } else {
        1_i32 << below(CLOCK_OFFSET_EXPONENTS)?
    };
    let signed = if negative { -magnitude } else { magnitude };
    Ok(if rate {
        (0, signed.max(fault_policy::CLOCK_RATE_STOPPED_PPM))
    } else {
        (signed, 0)
    })
}

const PARK_TARGET_LEVELS: usize = 8;

const PARK_TARGET_RADIUS_SHIFT: u32 = 5;

fn park_target(
    rand: &mut RomuDuoJrRand,
    view: DrawView<'_, FaultAction>,
) -> Result<Option<ParkTarget>, Box<dyn Error>> {
    if view.feedback.is_empty() || rand.below(NonZeroUsize::MIN.saturating_add(1)) == 0 {
        return Ok(None);
    }
    let Some(site) = view.pick_feedback(rand)? else {
        return Ok(None);
    };
    let level = u32::try_from(
        rand.below(NonZeroUsize::new(PARK_TARGET_LEVELS).ok_or("empty park target levels")?),
    )?;
    let radius = if level == 0 {
        0
    } else {
        1_u64 << (level + PARK_TARGET_RADIUS_SHIFT)
    };
    Ok(ParkTarget::new(
        site.saturating_sub(radius),
        site.saturating_add(radius).saturating_add(1),
    ))
}

fn park_edges(rand: &mut RomuDuoJrRand) -> Result<u32, Box<dyn Error>> {
    let exponent = u32::try_from(
        rand.below(
            NonZeroUsize::new(usize::try_from(PARK_EDGE_EXPONENTS)?)
                .ok_or("empty edge exponent range")?,
        ),
    )?;
    let low = 1_u32 << exponent;
    let offset = u32::try_from(
        rand.below(NonZeroUsize::new(usize::try_from(low)?).ok_or("empty edge range")?),
    )?;
    Ok(low + offset)
}

fn park_hold_us(rand: &mut RomuDuoJrRand, ticks: NonZeroU16) -> Result<u32, Box<dyn Error>> {
    let window = u32::from(ticks.get());
    let exponent = u32::try_from(
        rand.below(
            NonZeroUsize::new(usize::try_from(window.ilog2() + 1)?)
                .ok_or("empty hold exponent range")?,
        ),
    )?;
    let low = 1_u32 << exponent;
    let high = window.min((low << 1) - 1);
    let offset = u32::try_from(
        rand.below(NonZeroUsize::new(usize::try_from(high - low + 1)?).ok_or("empty hold range")?),
    )?;
    Ok((low + offset).saturating_mul(u32::try_from(SUPERVISOR_TICK_MICROS)?))
}

const RESUME_PARK_EXPONENTS: usize = 11;

pub fn parked_pause(
    rand: &mut RomuDuoJrRand,
    node: u16,
    sites: &[u64],
    ticks: NonZeroU16,
) -> Result<FaultOperation, Box<dyn Error>> {
    let (edges, target) = if sites.is_empty() {
        let exponent = rand.below(
            NonZeroUsize::new(RESUME_PARK_EXPONENTS).ok_or("empty resume park exponent range")?,
        );
        (1_u32 << exponent, None)
    } else {
        let site = sites[rand.below(NonZeroUsize::new(sites.len()).ok_or("no resume park site")?)];
        (
            1,
            Some(
                ParkTarget::new(site, site.saturating_add(1))
                    .ok_or("resume park site overflows")?,
            ),
        )
    };
    Ok(FaultOperation::PauseParked {
        node,
        edges,
        hold_us: park_hold_us(rand, ticks)?,
        ticks,
        target,
    })
}

pub type FaultProgressPoint = ProgressPoint<FaultMilestones, FaultProgressWatermark>;
pub type FaultArchiveEntryReport = ArchiveEntryReport<FaultAction, AssertionKey, FaultMilestones>;
pub type FaultInput = searcher::search::archive::Input<FaultAction>;

pub const MAX_RECORDED_BUGS: usize = 64;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultBugRecord {
    pub execution: u64,
    pub input: FaultInput,
    pub observations: FaultObservations,
}

pub const MAX_RECORDED_HANGS: usize = 64;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultHangRecord {
    pub execution: u64,
    pub input: FaultInput,
}

pub const MAX_RECORDED_FAILURES: usize = 64;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultFailureRecord {
    pub execution: u64,
    pub input: FaultInput,
}

#[must_use]
pub fn bug_outcome(bugs: &[FaultBugRecord]) -> (u64, Option<u64>) {
    (
        bugs.len() as u64,
        bugs.iter().map(|bug| bug.execution).min(),
    )
}

pub const ARCHIVE_FORMAT: &str = "faults-archive-v3";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FaultArchive;

impl ArchiveFormatName for FaultArchive {
    const FORMAT: &'static str = ARCHIVE_FORMAT;
}

impl ArchiveReportFormat for FaultArchiveReport {
    const FORMAT: Option<&'static str> = Some(ARCHIVE_FORMAT);
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultArchiveReport {
    pub format: ArchiveFormat<FaultArchive>,
    pub seed: u64,
    pub root_seal: u64,
    pub executions: u64,
    pub milestones: FaultMilestones,
    pub progress_watermark: FaultProgressWatermark,
    pub champion_input: FaultInput,
    #[serde(with = "entries_by_suffix")]
    pub entries: Vec<FaultArchiveEntryReport>,
    pub progress_curve: Vec<FaultProgressPoint>,
    pub retained: u64,
    pub rejected: u64,
    pub deaths: u64,
    #[serde(default)]
    pub watchdog_cutoffs: u64,
    pub bugs: Vec<FaultBugRecord>,
    #[serde(default)]
    pub hangs: Vec<FaultHangRecord>,
    #[serde(default)]
    pub failures: Vec<FaultFailureRecord>,
    #[serde(default)]
    pub selector: SelectorAccounting,
    #[serde(default)]
    pub assertions: Assertions,
    #[serde(default)]
    pub park_sites: BTreeMap<u64, u64>,
    #[serde(default)]
    pub park_reads: BTreeMap<u64, u64>,
    #[serde(default)]
    pub park_thresholds: BTreeMap<u32, ParkThresholds>,
    #[serde(default)]
    pub park_aims: ParkAims,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub site_incidence: BTreeMap<u64, u64>,
    #[serde(default)]
    pub site_actions: u64,
    #[serde(default)]
    pub undecided_checks: UndecidedChecks,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stage_falls: Vec<StageFalls>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parked_pauses: BTreeMap<String, u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ParkThresholds {
    pub armed: u64,
    pub fired: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ParkAims {
    pub armed: u64,
    pub landings: u64,
    pub sites: BTreeMap<u64, u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct UndecidedChecks {
    pub executions: u64,
    pub keys: u64,
}

#[must_use]
pub fn park_threshold_bucket(edges: u64) -> u32 {
    edges.max(1).ilog2()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::assertion::{AssertionKind, AssertionOutcome};
    use crate::target::FaultStop;
    use searcher::search::{
        draw_tables::{DEFAULT_DRAW_TABLE_PARAMETERS, DrawTables},
        empirical_steps::EmpiricalStepParameters,
    };

    fn endpoint(sometimes: &[u32], hooks_finished: u64, alive: u64) -> FaultObservations {
        let mut assertions = Assertions::default();
        for id in sometimes {
            assertions.record(
                id.to_string(),
                AssertionOutcome {
                    kind: AssertionKind::Sometimes,
                    message: id.to_string(),
                    location: String::new(),
                    passed: true,
                    failed: false,
                    holds: Some(true),
                    failure_details: None,
                },
            );
        }
        FaultObservations {
            assertions,
            hooks_finished,
            alive,
            ..FaultObservations::default()
        }
    }

    #[test]
    fn park_thresholds_bucket_by_power_of_two() {
        assert_eq!(park_threshold_bucket(0), 0);
        assert_eq!(park_threshold_bucket(1), 0);
        assert_eq!(park_threshold_bucket(3), 1);
        assert_eq!(park_threshold_bucket(4), 2);
        assert_eq!(
            park_threshold_bucket(u64::from(fault_policy::EVENT_PARK_EDGE_LIMIT)),
            24
        );
    }

    #[test]
    fn milestones_union_the_sites_and_latch_the_bug() {
        let mut aggregate = milestones(&endpoint(&[0], 1, 1));
        merge_milestones(&mut aggregate, milestones(&endpoint(&[3], 5, 1)));
        assert_eq!(aggregate.sometimes, 1);
        assert_eq!(aggregate.hooks_finished, 5);
        assert!(!aggregate.bug);
        let bug = FaultObservations {
            stop: FaultStop::Crash,
            ..FaultObservations::default()
        };
        merge_milestones(&mut aggregate, milestones(&bug));
        assert!(aggregate.bug);
        assert_eq!(aggregate.hooks_finished, 5, "a bug never lowers a rung");
        assert!(milestone_key(aggregate) > milestone_key(FaultMilestones::default()));
    }

    #[test]
    fn the_watermark_keeps_the_strongest_of_every_endpoint() {
        let mut watermark = FaultProgressWatermark::default();
        merge_progress_watermark(
            &mut watermark,
            &[endpoint(&[0, 1, 2], 1, 1), endpoint(&[0], 7, 1)],
        );
        assert_eq!(watermark.sometimes_sites, 3);
        assert_eq!(
            watermark.hooks_finished, 1,
            "the watermark is lexicographic"
        );
    }

    const TICKS: NonZeroU16 = NonZeroU16::new(50).unwrap();

    fn vocabulary() -> FaultVocabulary {
        FaultVocabulary::new(1, vec![1, 2]).expect("vocabulary")
    }

    #[test]
    fn the_vocabulary_only_draws_declared_nodes_and_hooks() {
        let vocabulary = vocabulary();
        let mut rand = RomuDuoJrRand::with_seed(11);
        let mut kinds = BTreeSet::new();
        let kind = |action: &FaultAction| match &action.operation {
            FaultOperation::Wait(_) => 0,
            FaultOperation::Kill(..) => 1,
            FaultOperation::Pause(..) => 2,
            FaultOperation::Restart(..) => 3,
            FaultOperation::Hook(..) => 4,
            FaultOperation::EventKill { .. } => 5,
            FaultOperation::EventPark { .. } => 6,
            FaultOperation::KillAll(_) => 7,
            FaultOperation::PowerLoss(..) => 8,
            FaultOperation::PowerLossAll(_) => 9,
            FaultOperation::DiskError(..) => 10,
            FaultOperation::DiskStall(..) => 11,
            FaultOperation::DiskCorrupt(..) => 12,
            FaultOperation::Clock { .. } => 13,
            FaultOperation::ClockAll { .. } => 14,
            FaultOperation::EndFaults(_) => 15,
            FaultOperation::PauseParked { .. } => 16,
            FaultOperation::DiskFailOnce(..) => 17,
        };
        for _ in 0..2_000 {
            let action =
                sample_action(&mut rand, &vocabulary, 0, TICKS, None).expect("draw an action");
            kinds.insert(kind(&action));
            assert_eq!(action.ticks(), u64::from(TICKS.get()));
            match action.operation {
                FaultOperation::Wait(_)
                | FaultOperation::KillAll(_)
                | FaultOperation::PowerLossAll(_) => {}
                FaultOperation::PowerLoss(node, _)
                | FaultOperation::DiskError(node, _)
                | FaultOperation::DiskStall(node, _)
                | FaultOperation::DiskFailOnce(node, _) => {
                    assert!(vocabulary.disks().contains(&node));
                }
                FaultOperation::DiskCorrupt(node, _) => {
                    assert!(vocabulary.checksummed().contains(&node));
                }
                FaultOperation::EventKill { node, rarity, .. } => {
                    assert!(vocabulary.instrumented_events());
                    assert!(node < vocabulary.nodes());
                    assert!(rarity < 64);
                }
                FaultOperation::EventPark {
                    node,
                    edges,
                    hold_us,
                    ..
                } => {
                    assert!(vocabulary.instrumented_events());
                    assert!(node < vocabulary.nodes());
                    assert!((1..1 << PARK_EDGE_EXPONENTS).contains(&edges));
                    assert!(
                        (SUPERVISOR_TICK_MICROS..=u64::from(TICKS.get()) * SUPERVISOR_TICK_MICROS)
                            .contains(&u64::from(hold_us))
                    );
                }
                FaultOperation::Kill(node, _)
                | FaultOperation::Restart(node, _)
                | FaultOperation::Pause(node, _) => {
                    assert!(node < vocabulary.nodes());
                }
                FaultOperation::Hook(id, _) => assert!(vocabulary.hooks().contains(&id)),
                FaultOperation::Clock { .. } | FaultOperation::ClockAll { .. } => {
                    panic!("a vocabulary without clock faults drew one")
                }
                FaultOperation::EndFaults(_) => panic!("a vocabulary drew the end of faults"),
                FaultOperation::PauseParked { .. } => {
                    panic!("a vocabulary drew a parked pause")
                }
            }
        }
        assert_eq!(kinds.len(), 5, "every available action kind is reachable");
    }

    #[test]
    fn a_role_vocabulary_aims_every_pause_at_the_role_and_draws_the_rest_alike() {
        let indexed = FaultVocabulary::new(3, vec![1]).unwrap();
        let role = indexed.clone().with_role_pauses(true);
        let mut by_index = RomuDuoJrRand::with_seed(23);
        let mut by_role = RomuDuoJrRand::with_seed(23);
        let mut pauses = 0;
        for _ in 0..500 {
            let plain = sample_action(&mut by_index, &indexed, 0, TICKS, None).unwrap();
            let aimed = sample_action(&mut by_role, &role, 0, TICKS, None).unwrap();
            match (plain.operation, aimed.operation) {
                (
                    FaultOperation::Pause(node, ticks),
                    FaultOperation::Pause(target, aimed_ticks),
                ) => {
                    assert!(node < 3);
                    assert_eq!(target, process_proto::ROLE_NODE);
                    assert_eq!(ticks, aimed_ticks);
                    pauses += 1;
                }
                (plain_operation, aimed_operation) => {
                    assert_eq!(plain_operation, aimed_operation);
                }
            }
            assert_eq!(plain.choice, aimed.choice);
        }
        assert!(pauses > 0);
    }

    #[test]
    fn event_actions_only_select_nodes_whose_runtime_announced_readiness() {
        let vocabulary = FaultVocabulary::new(3, vec![])
            .unwrap()
            .with_instrumented_events(true);
        let mut rand = RomuDuoJrRand::with_seed(19);
        let mut events = 0;
        for _ in 0..2000 {
            match sample_action(&mut rand, &vocabulary, 0b010, TICKS, None)
                .unwrap()
                .operation
            {
                FaultOperation::EventKill { node, .. } | FaultOperation::EventPark { node, .. } => {
                    assert_eq!(node, 1);
                    events += 1;
                }
                _ => {}
            }
            assert!(!matches!(
                sample_action(&mut rand, &vocabulary, 0, TICKS, None)
                    .unwrap()
                    .operation,
                FaultOperation::EventKill { .. } | FaultOperation::EventPark { .. }
            ));
        }
        assert!(events > 0);
    }

    #[test]
    fn half_the_parks_aim_at_a_weighted_site_once_feedback_exists() {
        let vocabulary = FaultVocabulary::new(1, Vec::new())
            .expect("vocabulary")
            .with_instrumented_events(true);
        let mut tables = DrawTables::<FaultAction>::new(EmpiricalStepParameters {
            update_every_records: 1,
            ..DEFAULT_DRAW_TABLE_PARAMETERS
        })
        .expect("draw tables");
        let parks = |tables: &DrawTables<FaultAction>| {
            let mut rand = RomuDuoJrRand::with_seed(31);
            tables
                .draw(None, false, |view| {
                    Ok((0..4_000)
                        .map(|_| sample_action(&mut rand, &vocabulary, 1, TICKS, Some(view)))
                        .collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .filter_map(|action| match action.operation {
                            FaultOperation::EventPark { edges, target, .. } => {
                                Some((edges, target))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>())
                })
                .expect("draw parks")
        };
        assert!(parks(&tables).iter().all(|(_, target)| target.is_none()));
        tables
            .finish_record_with_feedback(&[], || BTreeMap::from([(0x8000, 1), (0x20, 1)]))
            .expect("set feedback");
        let drawn = parks(&tables);
        let aimed = drawn
            .iter()
            .filter_map(|(edges, target)| target.map(|target| (*edges, target)))
            .collect::<Vec<_>>();
        assert!(aimed.len() * 3 > drawn.len() && aimed.len() * 3 < drawn.len() * 2);
        let mut widths = BTreeSet::new();
        for (edges, target) in aimed {
            assert_eq!(edges, 1);
            let width = target.end - target.start;
            let site = if target.start <= 0x20 && 0x20 < target.end {
                0x20
            } else {
                0x8000
            };
            assert!(target.start <= site && site < target.end);
            if site == 0x8000 {
                assert_eq!(width % 2, 1);
                assert_eq!(site - target.start, target.end - 1 - site);
                widths.insert(width);
            }
        }
        assert_eq!(
            widths,
            [1, 129, 257, 513, 1025, 2049, 4097, 8193]
                .into_iter()
                .collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn park_edge_counts_cover_every_power_of_two_below_the_draw_limit() {
        let mut rand = RomuDuoJrRand::with_seed(23);
        let mut exponents = BTreeSet::new();
        for _ in 0..5_000 {
            let edges = park_edges(&mut rand).unwrap();
            assert!((1..1 << PARK_EDGE_EXPONENTS).contains(&edges));
            exponents.insert(edges.ilog2());
        }
        assert_eq!(exponents, (0..PARK_EDGE_EXPONENTS).collect::<BTreeSet<_>>());
    }

    #[test]
    fn park_holds_cover_every_power_of_two_tick_count_up_to_the_window() {
        let mut rand = RomuDuoJrRand::with_seed(29);
        let mut exponents = BTreeSet::new();
        for _ in 0..5_000 {
            let hold = u64::from(park_hold_us(&mut rand, TICKS).unwrap());
            assert!(hold.is_multiple_of(SUPERVISOR_TICK_MICROS));
            let hold_ticks = hold / SUPERVISOR_TICK_MICROS;
            assert!((1..=u64::from(TICKS.get())).contains(&hold_ticks));
            exponents.insert(hold_ticks.ilog2());
        }
        assert_eq!(
            exponents,
            (0..=u32::from(TICKS.get()).ilog2()).collect::<BTreeSet<_>>()
        );
        let one = NonZeroU16::MIN;
        assert_eq!(
            park_hold_us(&mut rand, one).unwrap(),
            u32::try_from(SUPERVISOR_TICK_MICROS).unwrap()
        );
    }

    #[test]
    fn a_wider_bundle_widens_the_node_range() {
        let wide = FaultVocabulary::new(3, vec![9]).expect("vocabulary");
        let mut rand = RomuDuoJrRand::with_seed(3);
        let mut seen = BTreeSet::new();
        for _ in 0..2_000 {
            if let FaultOperation::Kill(node, _) = sample_action(&mut rand, &wide, 0, TICKS, None)
                .expect("draw")
                .operation
            {
                seen.insert(node);
            }
        }
        assert_eq!(seen, BTreeSet::from([0, 1, 2]));
    }

    #[test]
    fn only_a_bundle_with_several_nodes_draws_a_whole_cluster_kill() {
        let count = |nodes| {
            let vocabulary = FaultVocabulary::new(nodes, Vec::new()).expect("vocabulary");
            let mut rand = RomuDuoJrRand::with_seed(8);
            (0..2_000)
                .filter(|_| {
                    matches!(
                        sample_action(&mut rand, &vocabulary, 0, TICKS, None)
                            .expect("draw")
                            .operation,
                        FaultOperation::KillAll(_)
                    )
                })
                .count()
        };
        assert_eq!(count(1), 0);
        assert!(count(3) > 0);
    }

    #[test]
    fn only_a_node_with_a_disk_draws_a_disk_fault() {
        let draws = |nodes, disks: Vec<u16>| {
            let checksummed = disks.clone();
            let vocabulary = FaultVocabulary::new(nodes, Vec::new())
                .and_then(|vocabulary| vocabulary.with_disks(disks))
                .and_then(|vocabulary| vocabulary.with_checksummed(checksummed))
                .expect("vocabulary");
            let mut rand = RomuDuoJrRand::with_seed(9);
            (0..2_000)
                .map(|_| {
                    sample_action(&mut rand, &vocabulary, 0, TICKS, None)
                        .expect("draw")
                        .operation
                })
                .collect::<Vec<_>>()
        };
        let disk_node = |operation: &FaultOperation| match *operation {
            FaultOperation::PowerLoss(node, _) => Some((0, node)),
            FaultOperation::DiskError(node, _) => Some((1, node)),
            FaultOperation::DiskStall(node, _) => Some((2, node)),
            FaultOperation::DiskCorrupt(node, _) => Some((3, node)),
            FaultOperation::DiskFailOnce(node, _) => Some((4, node)),
            _ => None,
        };
        let none = draws(3, Vec::new());
        assert!(!none.iter().any(|operation| disk_node(operation).is_some()
            || matches!(operation, FaultOperation::PowerLossAll(_))));
        let some = draws(3, vec![1, 2]);
        let drawn = some.iter().filter_map(disk_node).collect::<BTreeSet<_>>();
        assert_eq!(
            drawn,
            (0..5)
                .flat_map(|kind| [(kind, 1), (kind, 2)])
                .collect::<BTreeSet<_>>()
        );
        assert!(
            some.iter()
                .any(|operation| matches!(operation, FaultOperation::PowerLossAll(_)))
        );
        assert!(
            !draws(1, vec![0])
                .iter()
                .any(|operation| matches!(operation, FaultOperation::PowerLossAll(_)))
        );
    }

    fn draw_operations(vocabulary: &FaultVocabulary, seed: u64) -> Vec<FaultOperation> {
        let mut rand = RomuDuoJrRand::with_seed(seed);
        (0..2_000)
            .map(|_| {
                sample_action(&mut rand, vocabulary, 0b111, TICKS, None)
                    .expect("draw")
                    .operation
            })
            .collect()
    }

    #[test]
    fn only_a_checksummed_disk_draws_a_corruption() {
        let vocabulary = |checksummed: Vec<u16>| {
            FaultVocabulary::new(3, Vec::new())
                .and_then(|vocabulary| vocabulary.with_disks(vec![0, 1, 2]))
                .and_then(|vocabulary| vocabulary.with_checksummed(checksummed))
                .expect("vocabulary")
        };
        let corrupted = |operations: &[FaultOperation]| {
            operations
                .iter()
                .filter_map(|operation| match *operation {
                    FaultOperation::DiskCorrupt(node, _) => Some(node),
                    _ => None,
                })
                .collect::<BTreeSet<_>>()
        };
        let plain = draw_operations(&vocabulary(Vec::new()), 12);
        assert!(corrupted(&plain).is_empty());
        for wanted in [
            |operation: &FaultOperation| matches!(operation, FaultOperation::DiskError(..)),
            |operation: &FaultOperation| matches!(operation, FaultOperation::DiskStall(..)),
            |operation: &FaultOperation| matches!(operation, FaultOperation::PowerLoss(..)),
        ] {
            assert!(plain.iter().any(wanted));
        }
        assert_eq!(
            corrupted(&draw_operations(&vocabulary(vec![1]), 12)),
            BTreeSet::from([1])
        );
    }

    #[test]
    fn only_a_node_with_a_disk_draws_a_fail_once() {
        let failed = |disks: Vec<u16>| {
            let vocabulary = FaultVocabulary::new(3, Vec::new())
                .and_then(|vocabulary| vocabulary.with_disks(disks))
                .expect("vocabulary");
            draw_operations(&vocabulary, 12)
                .iter()
                .filter_map(|operation| match *operation {
                    FaultOperation::DiskFailOnce(node, _) => Some(node),
                    _ => None,
                })
                .collect::<BTreeSet<_>>()
        };
        assert!(failed(Vec::new()).is_empty());
        assert_eq!(failed(vec![0, 2]), BTreeSet::from([0, 2]));
    }

    #[test]
    fn half_the_drawn_fail_once_actions_end_in_a_power_loss_unless_power_loss_is_excluded() {
        let full = FaultVocabulary::new(3, Vec::new())
            .and_then(|vocabulary| vocabulary.with_disks(vec![0, 2]))
            .expect("vocabulary");
        let forms = |vocabulary: &FaultVocabulary| {
            let mut rand = RomuDuoJrRand::with_seed(31);
            let mut gaps = BTreeSet::new();
            let (mut plain, mut compound) = (0_u32, 0_u32);
            for _ in 0..8_000 {
                let action =
                    sample_action(&mut rand, vocabulary, 0, TICKS, None).expect("draw an action");
                if !matches!(action.operation, FaultOperation::DiskFailOnce(..)) {
                    assert_eq!(action.power_loss_gap(), None);
                    continue;
                }
                match action.power_loss_gap() {
                    Some(gap) => {
                        compound += 1;
                        gaps.insert(gap);
                    }
                    None => plain += 1,
                }
            }
            (plain, compound, gaps)
        };
        let (plain, compound, gaps) = forms(&full);
        assert!(
            plain > 200 && compound > 200,
            "{plain} plain, {compound} compound"
        );
        assert!(plain.abs_diff(compound) * 5 < plain + compound);
        assert_eq!(
            gaps,
            (0..8)
                .map(|exponent| 64 << exponent)
                .collect::<BTreeSet<u64>>()
        );
        let (plain, compound, _) = forms(&full.clone().excluding(&[FaultKind::PowerLoss]));
        assert!(plain > 200);
        assert_eq!(
            compound, 0,
            "no power loss reaches a search that excludes it"
        );
        let (plain, compound, _) = forms(&full.excluding(&[FaultKind::DiskFailOnce]));
        assert_eq!((plain, compound), (0, 0));
    }

    #[test]
    fn a_bundle_without_a_disk_draws_what_it_drew_before_disk_fail_once() {
        use sha2::{Digest, Sha256};

        let vocabulary = FaultVocabulary::new(3, vec![1])
            .expect("vocabulary")
            .with_instrumented_events(true)
            .with_clock_faults(true);
        let mut rand = RomuDuoJrRand::with_seed(29);
        let mut digest = Sha256::new();
        for _ in 0..2_000 {
            let action = sample_action(&mut rand, &vocabulary, 0b111, TICKS, None).expect("draw");
            digest.update(postcard::to_allocvec(&action).expect("encode"));
        }
        assert_eq!(
            format!("{:x}", digest.finalize()),
            "903f674725c6517f3538dd51064571539d84b983a0d490384fc609d8b1b451eb"
        );
    }

    #[test]
    fn an_excluded_fault_kind_is_never_drawn() {
        let full = FaultVocabulary::new(3, vec![1])
            .and_then(|vocabulary| vocabulary.with_disks(vec![0, 1, 2]))
            .and_then(|vocabulary| vocabulary.with_checksummed(vec![0, 1, 2]))
            .expect("vocabulary")
            .with_instrumented_events(true)
            .with_clock_faults(true);
        let kind = |operation: &FaultOperation| match operation {
            FaultOperation::Wait(_) | FaultOperation::EndFaults(_) => None,
            FaultOperation::Kill(..) => Some(FaultKind::Kill),
            FaultOperation::KillAll(_) => Some(FaultKind::KillAll),
            FaultOperation::Pause(..) | FaultOperation::PauseParked { .. } => {
                Some(FaultKind::Pause)
            }
            FaultOperation::Restart(..) => Some(FaultKind::Restart),
            FaultOperation::Hook(..) => Some(FaultKind::Hook),
            FaultOperation::PowerLoss(..) => Some(FaultKind::PowerLoss),
            FaultOperation::PowerLossAll(_) => Some(FaultKind::PowerLossAll),
            FaultOperation::DiskError(..) => Some(FaultKind::DiskError),
            FaultOperation::DiskStall(..) => Some(FaultKind::DiskStall),
            FaultOperation::DiskCorrupt(..) => Some(FaultKind::DiskCorrupt),
            FaultOperation::DiskFailOnce(..) => Some(FaultKind::DiskFailOnce),
            FaultOperation::EventKill { .. } => Some(FaultKind::EventKill),
            FaultOperation::EventPark { .. } => Some(FaultKind::EventPark),
            FaultOperation::Clock { .. } => Some(FaultKind::Clock),
            FaultOperation::ClockAll { .. } => Some(FaultKind::ClockAll),
        };
        let drawn = |vocabulary: &FaultVocabulary| {
            draw_operations(vocabulary, 13)
                .iter()
                .filter_map(kind)
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(drawn(&full), BTreeSet::from(FaultKind::ALL));
        for excluded in FaultKind::ALL {
            let mut expected = BTreeSet::from(FaultKind::ALL);
            expected.remove(&excluded);
            assert_eq!(drawn(&full.clone().excluding(&[excluded])), expected);
        }
        let only_waits = full.excluding(&FaultKind::ALL);
        assert!(
            draw_operations(&only_waits, 14)
                .iter()
                .all(|operation| matches!(operation, FaultOperation::Wait(_)))
        );
    }

    #[test]
    fn only_a_vocabulary_with_clock_faults_draws_a_clock_shift() {
        let draws = |nodes, clock| {
            let vocabulary = FaultVocabulary::new(nodes, Vec::new())
                .expect("vocabulary")
                .with_clock_faults(clock);
            let mut rand = RomuDuoJrRand::with_seed(12);
            (0..4_000)
                .map(|_| {
                    sample_action(&mut rand, &vocabulary, 0, TICKS, None)
                        .expect("draw")
                        .operation
                })
                .collect::<Vec<_>>()
        };
        let shifts = |operations: &[FaultOperation]| {
            operations
                .iter()
                .filter_map(|operation| match *operation {
                    FaultOperation::Clock {
                        offset_ms,
                        rate_ppm,
                        ..
                    }
                    | FaultOperation::ClockAll {
                        offset_ms,
                        rate_ppm,
                        ..
                    } => Some((offset_ms, rate_ppm)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(shifts(&draws(3, false)).is_empty());
        let single = draws(1, true);
        assert!(
            !single
                .iter()
                .any(|operation| matches!(operation, FaultOperation::ClockAll { .. }))
        );
        assert!(!shifts(&single).is_empty());
        let several = draws(3, true);
        assert!(
            several
                .iter()
                .any(|operation| matches!(operation, FaultOperation::ClockAll { .. }))
        );
        let shifts = shifts(&several);
        for &(offset_ms, rate_ppm) in &shifts {
            assert!((offset_ms == 0) != (rate_ppm == 0));
            assert!(offset_ms.unsigned_abs() < 1 << CLOCK_OFFSET_EXPONENTS);
            assert!(rate_ppm >= fault_policy::CLOCK_RATE_STOPPED_PPM);
        }
        assert!(shifts.iter().any(|&(offset, _)| offset < 0));
        assert!(shifts.iter().any(|&(offset, _)| offset > 0));
        assert!(
            shifts
                .iter()
                .any(|&(_, rate)| rate == fault_policy::CLOCK_RATE_STOPPED_PPM)
        );
        assert!(shifts.iter().any(|&(_, rate)| rate > 0));
    }

    #[test]
    fn a_profile_draws_only_its_kinds_and_weights_waits() {
        let vocabulary = FaultVocabulary::new(3, vec![1]).expect("vocabulary");
        let draw = |profile| {
            let mut rand = RomuDuoJrRand::with_seed(17);
            (0..4_000)
                .map(|_| {
                    sample_profiled_action(&mut rand, &vocabulary, 0, TICKS, None, profile)
                        .expect("draw")
                        .operation
                })
                .collect::<Vec<_>>()
        };
        let kill_only = draw(DrawProfile {
            kinds: 1 << 1,
            wait_weight: 4,
            wait_draws_hooks: false,
        });
        assert!(kill_only.iter().all(|operation| matches!(
            operation,
            FaultOperation::Wait(_) | FaultOperation::Kill(..)
        )));
        let waits = kill_only
            .iter()
            .filter(|operation| matches!(operation, FaultOperation::Wait(_)))
            .count();
        assert!((3_000..3_400).contains(&waits));
        let none_kept = draw(DrawProfile {
            kinds: 0,
            wait_weight: 1,
            wait_draws_hooks: false,
        });
        assert_eq!(
            none_kept,
            draw(DrawProfile::EVERY_KIND),
            "a profile that keeps no offered kind draws every kind"
        );
        let mut rand = RomuDuoJrRand::with_seed(5);
        let weights = (0..2_000)
            .map(|_| {
                DrawProfile::draw(&mut rand, &vocabulary)
                    .unwrap()
                    .wait_weight
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            weights,
            (0..QUIET_WEIGHT_EXPONENTS)
                .map(|exponent| 1 << exponent)
                .collect()
        );
    }

    fn count_kinds(operations: &[FaultOperation]) -> (usize, usize, usize, usize) {
        operations
            .iter()
            .fold((0, 0, 0, 0), |(w, k, p, h), operation| match operation {
                FaultOperation::Wait(_) => (w + 1, k, p, h),
                FaultOperation::Kill(..) => (w, k + 1, p, h),
                FaultOperation::Pause(..) => (w, k, p + 1, h),
                FaultOperation::Hook(..) => (w, k, p, h + 1),
                other => panic!("unexpected kind {other:?}"),
            })
    }

    #[test]
    fn with_hooks_replacing_waits_half_of_drawn_profiles_give_their_wait_weight_to_hooks() {
        let plain = FaultVocabulary::new(3, vec![1, 4]).expect("vocabulary");
        let replacing = plain.clone().with_hooks_replace_waits(true);
        let mut flagged = 0;
        for seed in 0..4_000 {
            let profile =
                DrawProfile::draw(&mut RomuDuoJrRand::with_seed(seed), &replacing).unwrap();
            let off = DrawProfile::draw(&mut RomuDuoJrRand::with_seed(seed), &plain).unwrap();
            let mut reference = RomuDuoJrRand::with_seed(seed);
            let kinds = reference.next_u64();
            let exponent = reference.below(NonZeroUsize::new(QUIET_WEIGHT_EXPONENTS).unwrap());
            assert_eq!(profile.kinds, kinds);
            assert_eq!(profile.wait_weight, 1 << exponent);
            assert_eq!(profile.wait_draws_hooks, kinds >> 63 == 1);
            assert_eq!(
                off,
                DrawProfile {
                    wait_draws_hooks: false,
                    ..profile
                }
            );
            flagged += usize::from(profile.wait_draws_hooks);
        }
        assert!((1_800..2_200).contains(&flagged));
        const { assert!(!DrawProfile::EVERY_KIND.wait_draws_hooks) };
    }

    #[test]
    fn a_profile_whose_wait_draws_hooks_keeps_every_other_kind_at_its_rate() {
        let vocabulary = FaultVocabulary::new(3, vec![1, 4]).expect("vocabulary");
        let draw = |wait_draws_hooks| {
            let mut rand = RomuDuoJrRand::with_seed(23);
            let operations = (0..6_000)
                .map(|_| {
                    sample_profiled_action(
                        &mut rand,
                        &vocabulary,
                        0,
                        TICKS,
                        None,
                        DrawProfile {
                            kinds: (1 << 1) | (1 << 2),
                            wait_weight: 4,
                            wait_draws_hooks,
                        },
                    )
                    .expect("draw")
                    .operation
                })
                .collect::<Vec<_>>();
            count_kinds(&operations)
        };
        let (waits, kills, pauses, hooks) = draw(false);
        assert_eq!(hooks, 0);
        assert!((3_800..4_200).contains(&waits));
        assert!((850..1_150).contains(&kills) && (850..1_150).contains(&pauses));
        let (waits, kills, pauses, hooks) = draw(true);
        assert_eq!(waits, 0);
        assert!((3_800..4_200).contains(&hooks));
        assert!((850..1_150).contains(&kills) && (850..1_150).contains(&pauses));
    }

    #[test]
    fn wait_draws_hooks_changes_nothing_when_no_hook_is_offered() {
        let hookless = FaultVocabulary::new(3, Vec::new()).expect("vocabulary");
        let excluded = FaultVocabulary::new(3, vec![1])
            .expect("vocabulary")
            .excluding(&[FaultKind::Hook]);
        for vocabulary in [hookless, excluded] {
            let draw = |wait_draws_hooks| {
                let mut rand = RomuDuoJrRand::with_seed(29);
                (0..2_000)
                    .map(|_| {
                        sample_profiled_action(
                            &mut rand,
                            &vocabulary,
                            0,
                            TICKS,
                            None,
                            DrawProfile {
                                kinds: (1 << 1) | (1 << 4),
                                wait_weight: 8,
                                wait_draws_hooks,
                            },
                        )
                        .expect("draw")
                    })
                    .collect::<Vec<_>>()
            };
            let plain = draw(false);
            assert_eq!(draw(true), plain);
            assert!(
                plain
                    .iter()
                    .any(|action| matches!(action.operation, FaultOperation::Wait(_)))
            );
        }
    }

    #[test]
    fn a_bundle_with_no_hook_never_draws_one() {
        let hookless = FaultVocabulary::new(1, Vec::new()).expect("vocabulary");
        let mut rand = RomuDuoJrRand::with_seed(4);
        for _ in 0..2_000 {
            let action = sample_action(&mut rand, &hookless, 0, TICKS, None).expect("draw");
            assert!(!matches!(action.operation, FaultOperation::Hook(..)));
        }
    }

    #[test]
    fn the_vocabulary_is_a_function_of_the_seed() {
        let draw = |seed| {
            let mut rand = RomuDuoJrRand::with_seed(seed);
            (0..64)
                .map(|_| sample_action(&mut rand, &vocabulary(), 0, TICKS, None).expect("draw"))
                .collect::<Vec<_>>()
        };
        assert_eq!(draw(5), draw(5));
        assert_ne!(draw(5), draw(6));
    }

    #[test]
    fn the_outcome_counts_the_bugs_and_dates_the_first() {
        assert_eq!(bug_outcome(&[]), (0, None));
        let bug = |execution| FaultBugRecord {
            execution,
            input: FaultInput::default(),
            observations: FaultObservations {
                stop: FaultStop::Crash,
                ..FaultObservations::default()
            },
        };
        assert_eq!(bug_outcome(&[bug(9), bug(4)]), (2, Some(4)));
    }

    #[test]
    fn coverage_quanta_cover_the_log_uniform_power_of_two_support() {
        let mut rand = RomuDuoJrRand::with_seed(23);
        let mut seen = BTreeSet::new();
        for _ in 0..2_000 {
            let action = sample_action(&mut rand, &vocabulary(), 0, TICKS, None).unwrap();
            let quantum = action.coverage_quantum.get();
            assert!(quantum.is_power_of_two());
            seen.insert(quantum);
        }
        assert_eq!(seen, (0..16).map(|exponent| 1_u16 << exponent).collect());
    }

    #[test]
    fn action_costs_charge_the_recorded_guest_duration_and_the_host_work_per_action() {
        assert_eq!(
            action_cost(&FaultOperation::Wait(std::num::NonZeroU16::MIN).into()),
            1 + ACTION_HOST_TICKS
        );
        assert_eq!(
            action_cost(&FaultOperation::Kill(4, TICKS).into()),
            50 + ACTION_HOST_TICKS
        );
        assert_eq!(
            action_cost(&FaultOperation::Wait(std::num::NonZeroU16::new(8192).unwrap()).into()),
            8192 + ACTION_HOST_TICKS
        );
    }

    #[test]
    fn an_archive_without_this_format_name_is_refused() {
        use searcher::search::campaign::ArchiveSource;
        let refused = |text: &str| {
            ArchiveSource::<FaultArchiveReport>::from_bytes(text.as_bytes())
                .err()
                .expect("the archive is refused")
                .to_string()
        };
        for text in [
            "{}",
            "{\"entries\":[{\"key\":{\"hand_written\":1}}],\"format\":null}",
            "{\"entries\":[{\"key\":{\"hand_written\":1}}]}",
        ] {
            let missing = refused(text);
            assert_eq!(
                missing, "archive names no format; this build reads faults-archive-v3",
                "{text}"
            );
            let streamed = ArchiveSource::<FaultArchiveReport>::from_reader(text.as_bytes())
                .err()
                .expect("the archive is refused")
                .to_string();
            assert_eq!(streamed, missing);
        }
        let other = refused("{\"format\":\"faults-archive-v0\"}");
        assert!(
            other.contains(
                "archive format is faults-archive-v0; this build reads faults-archive-v3"
            ),
            "{other}"
        );
    }
}
