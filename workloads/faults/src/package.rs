// SPDX-License-Identifier: AGPL-3.0-or-later

use std::{collections::BTreeMap, error::Error, fs, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::assertion::FailureDetails;
use crate::guest::{ActionChoice, GuestAnswer};
use crate::target::{FaultAction, FaultObservations, FaultOperation, FaultStop};

pub const PACKAGE: &str = "faults";
pub const REPORT_FORMAT: &str = "faults-report-v4";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReportFormat;

impl Serialize for ReportFormat {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REPORT_FORMAT)
    }
}

impl<'de> Deserialize<'de> for ReportFormat {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            Some(format) if format == REPORT_FORMAT => Ok(Self),
            Some(format) => Err(serde::de::Error::custom(format!(
                "faults report format is {format}; this build reads {REPORT_FORMAT}"
            ))),
            None => Err(serde::de::Error::custom(format!(
                "faults report names no format; this build reads {REPORT_FORMAT}"
            ))),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub seed: u64,
    pub executions: u64,
    pub ram_mib: u32,
    pub knobs: Vec<String>,
    pub wall_seconds: Option<u64>,
    pub output: PathBuf,
    pub uml_profile: Option<(PathBuf, String)>,
    pub root: Option<Arc<Vec<u8>>>,
    pub checkpoint_owner: Option<String>,
    pub boot_cache: Option<PathBuf>,
    pub key: crate::key::KeyRequest,
    pub answers: Vec<GuestAnswer>,
    pub hold_hooks: bool,
    pub vocabulary: Option<crate::bundle::FaultVocabulary>,
}

impl Options {
    pub fn validate(&self) -> Result<(), Box<dyn Error>> {
        if self.executions == 0 {
            return Err("--executions must be positive".into());
        }
        if self.ram_mib == 0 {
            return Err("--ram-mib must be positive".into());
        }
        if [
            "report.json",
            "stream.jsonl",
            "progress.jsonl",
            "campaign-summary.json",
            "campaign-invalidation.json",
        ]
        .iter()
        .any(|name| self.output.join(name).exists())
        {
            return Err("search output directory must be empty; choose a new --out path".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BugSummary {
    pub execution: u64,
    pub actions: Vec<FaultAction>,
    pub stop: FaultStop,
    pub violations: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub violation_details: BTreeMap<String, FailureDetails>,
    pub sometimes: Vec<String>,
    pub state_hash: String,
    #[serde(default)]
    pub state_hash_encoding: StateHashEncoding,
    pub confirmed: bool,
    pub replay: Option<ReplaySummary>,
    pub timeline: Option<TimelineFile>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimelineFile {
    pub file: String,
    pub sha256: String,
}

impl TimelineFile {
    #[must_use]
    pub fn name(bug: u64) -> String {
        format!("{}{bug}-timeline.json", crate::report::BUG_REPORT_STEM)
    }

    fn path(&self, directory: &std::path::Path) -> Result<PathBuf, Box<dyn Error>> {
        let relative = std::path::Path::new(&self.file);
        let mut components = relative.components();
        if !matches!(
            (components.next(), components.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) {
            return Err(format!(
                "finding timeline file name {:?} is not a plain file name",
                self.file
            )
            .into());
        }
        Ok(directory.join(relative))
    }

    pub fn write(
        directory: &std::path::Path,
        bug: u64,
        timeline: &[ReplayStep],
    ) -> Result<Self, Box<dyn Error>> {
        let file = Self::name(bug);
        let bytes = serde_json::to_vec(timeline)?;
        crate::report::replace_file(&directory.join(&file), &bytes)?;
        Ok(Self {
            file,
            sha256: sha256_hex(&bytes),
        })
    }

    pub fn read(&self, directory: &std::path::Path) -> Result<Vec<ReplayStep>, Box<dyn Error>> {
        let path = self.path(directory)?;
        let bytes = fs::read(&path).map_err(|error| {
            format!(
                "finding timeline {} cannot be read: {error}",
                path.display()
            )
        })?;
        if sha256_hex(&bytes) != self.sha256 {
            return Err(format!(
                "finding timeline {} differs from the digest its report records",
                path.display()
            )
            .into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn link(
        &self,
        earlier: &std::path::Path,
        directory: &std::path::Path,
        bug: u64,
    ) -> Result<Self, Box<dyn Error>> {
        let linked = Self {
            file: Self::name(bug),
            sha256: self.sha256.clone(),
        };
        let destination = directory.join(&linked.file);
        crate::report::link_or_copy(&self.path(earlier)?, &destination)?;
        if let Err(error) = linked.read(directory) {
            fs::remove_file(&destination)?;
            return Err(error);
        }
        Ok(linked)
    }
}

impl BugSummary {
    pub fn witness(
        &self,
        directory: &std::path::Path,
    ) -> Result<Option<ReplaySummary>, Box<dyn Error>> {
        let Some(replay) = &self.replay else {
            return Ok(None);
        };
        let timeline = self
            .timeline
            .as_ref()
            .ok_or("this finding's replay lists no timeline file")?;
        let mut witness = replay.clone();
        witness.timeline = timeline.read(directory)?;
        Ok(Some(witness))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateHashEncoding {
    EnginePageDigest,
    EngineDigest,
    Unavailable,
    #[default]
    LegacySha256OfDigest,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReplayStep {
    pub step: u64,
    pub action: Option<FaultAction>,
    pub observation: FaultObservations,
    pub console: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub console_dropped: u64,
    pub settlement: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub choices: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReplaySummary {
    pub run: u32,
    pub bug: bool,
    pub stop: FaultStop,
    pub state_hash: String,
    #[serde(default)]
    pub state_hash_encoding: StateHashEncoding,
    pub violations: Vec<String>,
    pub sometimes: Vec<String>,
    pub actions_applied: u64,
    pub settle_actions: u64,
    pub settle_ticks: u64,
    pub guest_horizons: u64,
    pub event_kill_fires: u64,
    pub event_park_fires: u64,
    pub check: Option<crate::target::CheckEvidence>,
    pub timeline: Vec<ReplayStep>,
    #[serde(skip)]
    pub choices: Vec<ActionChoice>,
}

#[cfg(any(
    test,
    all(
        feature = "consonance",
        any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            all(target_os = "macos", target_arch = "aarch64")
        ),
        not(miri)
    )
))]
pub(crate) const REPLAY_SETTLE_TICKS: [u16; 13] =
    [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1_024, 2_048, 4_096];

#[cfg(any(
    test,
    all(
        feature = "consonance",
        any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            all(target_os = "macos", target_arch = "aarch64")
        ),
        not(miri)
    )
))]
fn replay_needs_settle(observation: &FaultObservations) -> bool {
    observation.check.as_ref().is_some_and(|check| {
        check.run == 0
            || check.start_generation != check.disturbance_generation
            || check.end_generation != check.disturbance_generation
            || check.pending_faults != 0
    })
}

impl ReplaySummary {
    #[must_use]
    pub fn from_observation(
        observation: &FaultObservations,
        state_digest: Option<[u8; 32]>,
        actions_applied: u64,
        guest_horizons: u64,
    ) -> Self {
        Self {
            run: 1,
            bug: observation.is_bug(),
            stop: observation.stop,
            state_hash: state_digest
                .as_ref()
                .map(state_digest_hex)
                .unwrap_or_default(),
            state_hash_encoding: if state_digest.is_some() {
                StateHashEncoding::EnginePageDigest
            } else {
                StateHashEncoding::Unavailable
            },
            violations: observation.violations().into_iter().collect(),
            sometimes: observation.sometimes().into_iter().collect(),
            actions_applied,
            settle_actions: 0,
            settle_ticks: 0,
            guest_horizons,
            event_kill_fires: observation.event_kill_fires,
            event_park_fires: observation.event_park_fires,
            check: observation.check.clone(),
            timeline: Vec::new(),
            choices: Vec::new(),
        }
    }
}

impl ReplaySummary {
    #[must_use]
    pub fn console_through(&self, step: u64) -> String {
        let mut console = String::new();
        for entry in self.timeline.iter().take_while(|entry| entry.step <= step) {
            if entry.console_dropped > 0 {
                if !console.is_empty() && !console.ends_with('\n') {
                    console.push('\n');
                }
                console.push_str(&format!(
                    "[{} console bytes not kept]\n",
                    entry.console_dropped
                ));
            }
            console.push_str(&entry.console);
        }
        console
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConsoleCursor {
    offset: u64,
    pending: Vec<u8>,
}

impl ConsoleCursor {
    pub fn take(&mut self, start: u64, bytes: &[u8]) -> (String, u64) {
        let mut dropped = start.saturating_sub(self.offset);
        let mut joined = std::mem::take(&mut self.pending);
        if start != self.offset {
            if dropped > 0 {
                dropped = dropped.saturating_add(joined.len() as u64);
            }
            joined.clear();
        }
        joined.extend_from_slice(bytes);
        let whole = joined.len() - incomplete_suffix(&joined);
        self.pending = joined.split_off(whole);
        self.offset = start.saturating_add(bytes.len() as u64);
        (String::from_utf8_lossy(&joined).into_owned(), dropped)
    }

    pub fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned()
    }

    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

fn incomplete_suffix(bytes: &[u8]) -> usize {
    (1..=bytes.len().min(3))
        .find(|&length| {
            matches!(
                std::str::from_utf8(&bytes[bytes.len() - length..]),
                Err(error) if error.valid_up_to() == 0 && error.error_len().is_none()
            )
        })
        .unwrap_or(0)
}

#[must_use]
pub fn replay_confirms_bug(
    recorded_stop: FaultStop,
    recorded_violations: &[String],
    replay: &ReplaySummary,
) -> bool {
    replay.bug
        && recorded_violations
            .iter()
            .all(|point| replay.violations.contains(point))
        && (!recorded_violations.is_empty() || replay.stop == recorded_stop)
}

#[cfg(any(
    test,
    all(
        feature = "consonance",
        any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            all(target_os = "macos", target_arch = "aarch64")
        ),
        not(miri)
    )
))]
fn carried_bug<'a>(
    previous: Option<&'a Report>,
    bug: &crate::report::BugReport,
    violations: &[String],
    sometimes: &[String],
) -> Option<&'a BugSummary> {
    previous?.bugs.iter().find(|carried| {
        carried.execution == bug.execution
            && carried.actions == bug.actions
            && carried.stop == bug.observations.stop
            && carried.violations == violations
            && carried.sometimes == sometimes
            && carried.replay.as_ref().is_some_and(|witness| {
                carried.confirmed == replay_confirms_bug(carried.stop, violations, witness)
            })
    })
}

#[cfg(any(
    test,
    all(
        feature = "consonance",
        any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            all(target_os = "macos", target_arch = "aarch64")
        ),
        not(miri)
    )
))]
fn bug_summaries(
    written: &[crate::report::BugReport],
    previous: Option<&PreviousReport>,
    current: &Report,
    uml: bool,
    directory: &std::path::Path,
    mut replay: impl FnMut(&[FaultAction]) -> Result<ReplaySummary, Box<dyn Error>>,
) -> Result<Vec<BugSummary>, Box<dyn Error>> {
    let previous = previous.filter(|previous| {
        let earlier = &previous.report;
        earlier.package == current.package
            && earlier.mode == current.mode
            && earlier.identity == current.identity
            && earlier.image_sha256 == current.image_sha256
            && earlier.kernel_sha256 == current.kernel_sha256
            && earlier.ram_mib == current.ram_mib
    });
    written
        .iter()
        .map(|bug| {
            let violations: Vec<String> = bug.observations.violations().into_iter().collect();
            let sometimes: Vec<String> = bug.observations.sometimes().into_iter().collect();
            let violation_details = bug.observations.assertions.violation_details();
            if let Some(previous) = previous
                && let Some(carried) =
                    carried_bug(Some(&previous.report), bug, &violations, &sometimes)
            {
                match carried
                    .timeline
                    .as_ref()
                    .ok_or_else(|| Box::<dyn Error>::from("it lists no timeline file"))
                    .and_then(|timeline| timeline.link(&previous.directory, directory, bug.bug))
                {
                    Ok(timeline) => {
                        return Ok(BugSummary {
                            violation_details,
                            timeline: Some(timeline),
                            ..carried.clone()
                        });
                    }
                    Err(error) => eprintln!(
                        "bug {} is replayed again because its earlier timeline is unusable: {error}",
                        bug.bug
                    ),
                }
            }
            let mut witness = match replay(&bug.actions) {
                Ok(summary) => Some(summary),
                Err(error) => {
                    eprintln!("bug {} did not replay: {error}", bug.bug);
                    None
                }
            };
            let confirmed = witness.as_ref().is_some_and(|witness| {
                replay_confirms_bug(bug.observations.stop, &violations, witness)
            });
            if !confirmed {
                eprintln!(
                    "bug {} was not confirmed by replay and is reported unconfirmed",
                    bug.bug
                );
            }
            let timeline = witness
                .as_mut()
                .map(|witness| {
                    TimelineFile::write(directory, bug.bug, &std::mem::take(&mut witness.timeline))
                })
                .transpose()?;
            Ok(BugSummary {
                execution: bug.execution,
                actions: bug.actions.clone(),
                stop: bug.observations.stop,
                violations,
                violation_details,
                sometimes,
                state_hash: witness
                    .as_ref()
                    .map(|witness| witness.state_hash.clone())
                    .unwrap_or_default(),
                state_hash_encoding: witness.as_ref().map_or_else(
                    || {
                        if uml {
                            StateHashEncoding::Unavailable
                        } else {
                            StateHashEncoding::default()
                        }
                    },
                    |witness| witness.state_hash_encoding,
                ),
                confirmed,
                replay: witness,
                timeline,
            })
        })
        .collect()
}

#[must_use]
pub fn first_confirmed_bug(bugs: &[BugSummary]) -> Option<u64> {
    bugs.iter()
        .filter(|bug| bug.confirmed)
        .map(|bug| bug.execution)
        .min()
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Report {
    pub format: ReportFormat,
    pub package: String,
    pub mode: String,
    pub image_sha256: String,
    pub kernel_sha256: String,
    pub identity: String,
    pub seed: u64,
    pub workers: u32,
    pub ram_mib: u32,
    pub executions: u64,
    pub bug_found: bool,
    pub first_bug_execution: Option<u64>,
    pub bugs: Vec<BugSummary>,
    #[serde(default)]
    pub never_satisfied: Vec<String>,
    #[serde(default)]
    pub undecided_checks: crate::archive::UndecidedChecks,
    #[serde(default)]
    pub park_aims: crate::archive::ParkAims,
    pub replays: Vec<ReplaySummary>,
    pub execution_ticks: u64,
    #[serde(default)]
    pub parent_rebuild_ticks: u64,
    pub wall_seconds: u64,
    #[serde(default)]
    pub watchdog_cutoffs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hang_reports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_reports: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hang_stop: Option<String>,
    pub execution_failures: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub jobs_cancelled: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Report {
    #[must_use]
    pub fn new(
        mode: &str,
        artifacts: &Artifacts,
        identity: String,
        options: &Options,
        workers: u32,
    ) -> Self {
        Self {
            format: ReportFormat,
            package: PACKAGE.to_owned(),
            mode: mode.to_owned(),
            image_sha256: sha256_hex(&artifacts.initramfs),
            kernel_sha256: sha256_hex(&artifacts.kernel),
            identity,
            seed: options.seed,
            workers,
            ram_mib: options.ram_mib,
            executions: 0,
            bug_found: false,
            first_bug_execution: None,
            bugs: Vec::new(),
            never_satisfied: Vec::new(),
            undecided_checks: crate::archive::UndecidedChecks::default(),
            park_aims: crate::archive::ParkAims::default(),
            replays: Vec::new(),
            execution_ticks: 0,
            parent_rebuild_ticks: 0,
            wall_seconds: 0,
            watchdog_cutoffs: 0,
            hang_reports: Vec::new(),
            failure_reports: Vec::new(),
            hang_stop: None,
            execution_failures: 0,
            jobs_cancelled: 0,
            interrupted: false,
        }
    }

    pub fn count_guest_ticks(
        &mut self,
        execution_work: u64,
        telemetry: &searcher::search::telemetry::CampaignTelemetry,
        summary: &mut serde_json::Value,
    ) {
        self.execution_ticks = execution_work;
        self.parent_rebuild_ticks = telemetry.parent_rebuild.work;
        summary["execution_ticks"] = self.execution_ticks.into();
        summary["parent_rebuild_ticks"] = self.parent_rebuild_ticks.into();
    }

    pub fn write(&self, directory: &std::path::Path) -> Result<(), Box<dyn Error>> {
        fs::create_dir_all(directory)?;
        serde_json::to_writer_pretty(fs::File::create(directory.join("report.json"))?, self)?;
        if self.replays.iter().any(|replay| !replay.choices.is_empty()) {
            let mut lines = Vec::new();
            for replay in &self.replays {
                for choice in &replay.choices {
                    let mut line = serde_json::to_value(choice)?;
                    line["run"] = replay.run.into();
                    serde_json::to_writer(&mut lines, &line)?;
                    lines.push(b'\n');
                }
            }
            fs::write(directory.join("choices.jsonl"), lines)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub enum SearchStart {
    #[default]
    Genesis,
    Actions(Vec<FaultAction>),
    Checkpoint {
        checkpoint: searcher::search::checkpoint::PinnedCheckpoint,
        previous: Option<Box<PreviousReport>>,
    },
}

#[derive(Clone, Debug)]
pub struct PreviousReport {
    pub report: Report,
    pub directory: PathBuf,
}

pub struct Artifacts {
    pub kernel: Vec<u8>,
    pub initramfs: Vec<u8>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum RecordedInput {
    Actions(Vec<FaultAction>),
    Report {
        actions: Vec<FaultAction>,
        #[serde(default)]
        answers: Vec<GuestAnswer>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordedActions {
    pub actions: Vec<FaultAction>,
    pub answers: Vec<GuestAnswer>,
}

pub fn recorded_input(
    actions: &[FaultAction],
    answers: &[GuestAnswer],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let answers = crate::guest::answers_through(answers, actions.len());
    Ok(if answers.is_empty() {
        serde_json::to_vec_pretty(actions)?
    } else {
        serde_json::to_vec_pretty(&serde_json::json!({ "actions": actions, "answers": answers }))?
    })
}

pub fn parse_recorded_input(text: &str) -> Result<RecordedActions, Box<dyn Error>> {
    let (actions, answers) = match serde_json::from_str::<RecordedInput>(text)? {
        RecordedInput::Actions(actions) => (actions, Vec::new()),
        RecordedInput::Report { actions, answers } => (actions, answers),
    };
    crate::guest::GuestAnswers::new(&answers)?;
    if actions.is_empty() {
        return Err("the recorded input names no actions".into());
    }
    for action in &actions {
        match &action.operation {
            FaultOperation::EventKill { rarity, .. } if *rarity >= 64 => {
                return Err("event rarity exceeds the runtime hash width".into());
            }
            FaultOperation::EventPark { edges, .. } | FaultOperation::PauseParked { edges, .. }
                if *edges == 0 || *edges > fault_policy::EVENT_PARK_EDGE_LIMIT =>
            {
                return Err("event park edge count is outside the runtime range".into());
            }
            FaultOperation::EventPark { hold_us: 0, .. }
            | FaultOperation::PauseParked { hold_us: 0, .. } => {
                return Err("event park hold must be positive".into());
            }
            FaultOperation::EventPark { hold_us, ticks, .. }
            | FaultOperation::PauseParked { hold_us, ticks, .. }
                if u64::from(*hold_us)
                    > u64::from(ticks.get()) * crate::target::SUPERVISOR_TICK_MICROS =>
            {
                return Err("event park hold must fit its window".into());
            }
            FaultOperation::Clock { rate_ppm, .. } | FaultOperation::ClockAll { rate_ppm, .. }
                if *rate_ppm < fault_policy::CLOCK_RATE_STOPPED_PPM =>
            {
                return Err("a clock cannot run slower than stopped".into());
            }
            _ => {}
        }
    }
    Ok(RecordedActions { actions, answers })
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn state_digest_hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(all(
    feature = "consonance",
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ),
    not(miri)
))]
mod live {
    use std::{
        error::Error,
        io::{BufWriter, Write},
        sync::Arc,
        time::Instant,
    };

    use consonance_client::{
        cache::{CacheIndex, LocalIndex, MemoryNeeds, plan_memory, segments},
        placement::{CorePool, Placement, pin_current_thread},
        session::WorkerLauncher,
    };
    use searcher::search::{
        archive::{Input, MAX_ARCHIVE_ENTRIES, RetentionPolicy},
        campaign::{CampaignOrigin, PlacedThread, ThreadPlacement},
        draw::DrawMixture,
        shrink::{ShrinkConfig, ShrinkEvent, ShrinkOutcome},
    };
    use serde_json::json;

    use super::{
        Artifacts, Options, REPLAY_SETTLE_TICKS, ReplaySummary, Report, first_confirmed_bug,
        replay_needs_settle,
    };

    use crate::{
        bundle::FaultVocabulary,
        campaign::{
            FaultCampaignConfig, FaultCampaignRun, FaultWorkload, nodes::row as node_row,
            run_fault_campaign_with_plan,
        },
        consonance::{FaultConfig, FaultTarget, GuestBackend, UmlGuest, identity},
        key::FaultKeys,
        report::{
            BugReport, FailureReport, HangReport, distinct_reports, violation_classes,
            write_bug_reports, write_failure_reports, write_hang_reports,
        },
        target::{ActionWindows, FaultAction, FaultOperation},
    };

    const MEMORY_BUDGET_MIB: usize = 512;
    const WORKER_OVERHEAD_MIB: u64 = 256;
    #[cfg(target_os = "macos")]
    const VM_WORKER_LIMIT: usize = 4;

    #[derive(Clone, Debug)]
    pub struct Resources {
        pub placement: Placement,
        pub topology: Vec<consonance_client::placement::CpuTopology>,
        pub budget: usize,
    }

    fn memory_needs(ram_mib: u32) -> MemoryNeeds {
        let guest = u64::from(ram_mib) << 20;
        MemoryNeeds {
            coordinator: (MEMORY_BUDGET_MIB as u64) << 20,
            worker: guest.saturating_add(WORKER_OVERHEAD_MIB << 20),
            store_floor: guest,
            transient: guest,
        }
    }

    pub fn resources(options: &Options) -> Result<Resources, String> {
        let pool = CorePool::detect()?;
        let cores = pool.max_workers();
        #[cfg(target_os = "macos")]
        let cores = cores.min(VM_WORKER_LIMIT);
        let memory = plan_memory(cores, memory_needs(options.ram_mib))?;
        let workers = u32::try_from(memory.workers).map_err(|error| error.to_string())?;
        let placement = pool.plan(workers)?;
        eprintln!(
            "{workers} workers on {} cores, {} MiB for the snapshot cache and worker stores",
            pool.cpus().len(),
            memory.budget >> 20
        );
        Ok(Resources {
            placement,
            topology: pool.topology().to_vec(),
            budget: memory.budget,
        })
    }

    fn pinned(plan: Placement) -> ThreadPlacement {
        ThreadPlacement::new(move |thread| {
            let cpus = match thread {
                PlacedThread::Coordinator => plan.coordinator.into_iter().collect(),
                PlacedThread::Worker(worker) => plan
                    .workers
                    .get(worker as usize)
                    .cloned()
                    .unwrap_or_default(),
            };
            if cpus.is_empty() {
                Ok(())
            } else {
                pin_current_thread(&cpus)
            }
        })
    }

    fn config(options: &Options) -> Result<FaultConfig, String> {
        let backend = match &options.uml_profile {
            None => GuestBackend::Vm,
            Some((profile, expected)) => {
                let guest = UmlGuest::load(profile, options.output.join("uml-work"))?;
                if guest.profile_identity_sha256 != *expected {
                    return Err("recorded UML profile changed during load".into());
                }
                GuestBackend::Uml(Box::new(guest))
            }
        };
        Ok(FaultConfig {
            knobs: options.knobs.clone(),
            ram_mib: options.ram_mib,
            backend,
            root: options.root.clone(),
            boot_cache: options.boot_cache.clone(),
            answers: options.answers.clone(),
            hold_hooks: options.hold_hooks,
        })
    }

    pub fn prepare_debug(
        artifacts: &Artifacts,
        actions: &[FaultAction],
        options: &Options,
    ) -> Result<FaultTarget, Box<dyn Error>> {
        let mut target =
            FaultTarget::fresh(&artifacts.kernel, &artifacts.initramfs, &config(options)?)?;
        for action in actions {
            target.apply_replayed(*action);
        }
        if target.actions().len() != actions.len() || target.failed() {
            return Err("selected prefix could not be reconstructed".into());
        }
        Ok(target)
    }

    pub fn search(
        artifacts: &Artifacts,
        vocabulary: &FaultVocabulary,
        options: &Options,
        resources: &Resources,
        session_worker: Option<WorkerLauncher>,
        start: &super::SearchStart,
        interrupt: Option<&'static std::sync::atomic::AtomicBool>,
    ) -> Result<Report, Box<dyn Error>> {
        options.validate()?;
        if options.hold_hooks != vocabulary.hold_hooks() {
            return Err(
                "the search's hold_hooks option differs from its fault vocabulary's".into(),
            );
        }
        let keys = FaultKeys::requested(&options.key, vocabulary.nodes())?;
        let workers = u32::try_from(resources.placement.workers.len())?;
        let config = config(options)?;
        #[cfg(target_os = "linux")]
        if let GuestBackend::Uml(guest) = &config.backend {
            let cpu = resources
                .placement
                .coordinator
                .ok_or("User-mode Linux search needs an admitted coordinator host processor")?;
            guest.verify_processor(cpu)?;
        }
        let identity = identity(&artifacts.kernel, &artifacts.initramfs, &config)?;
        let mut report = Report::new("search", artifacts, identity, options, workers);
        std::fs::create_dir_all(&options.output)?;
        segments::raise_descriptor_limit();
        let needs = memory_needs(options.ram_mib);
        let cache: Arc<dyn CacheIndex> = Arc::new(LocalIndex::measured(
            resources.budget,
            resources.placement.workers.len(),
            needs.transient,
            needs.store_floor,
        ));
        let game = FaultWorkload::new(&artifacts.kernel, &artifacts.initramfs, &config, keys)?
            .with_snapshot_cache(Some(Arc::clone(&cache)))
            .with_session_worker(session_worker);
        let campaign = FaultCampaignConfig {
            campaign_seed: options.seed,
            vocabulary: vocabulary.clone(),
            workers,
            execution_budget: options.executions,
            host: hostname(),
            wall_budget: options.wall_seconds.map(std::time::Duration::from_secs),
            archive_entry_limit: MAX_ARCHIVE_ENTRIES,
            memory_budget_mib: Some(MEMORY_BUDGET_MIB),
            materialize_final_artifacts: true,
            retention: RetentionPolicy::Unprobed,
            mixture: DrawMixture::AlphabetOnly,
            objective_witness_path: Some(options.output.join("first-bug-input.json")),
            placement: Some(pinned(resources.placement.clone())),
        };
        #[allow(clippy::disallowed_methods)]
        let started = Instant::now();
        let mut stream =
            BufWriter::new(std::fs::File::create(options.output.join("stream.jsonl"))?);
        let mut progress = std::fs::File::create(options.output.join("progress.jsonl"))?;
        use searcher::search::campaign::{
            CampaignCheckpoint, Reporting, SnapshotCheckpoint, SnapshotCheckpointEntry,
        };
        let origin = match start {
            super::SearchStart::Genesis => CampaignOrigin::Genesis,
            super::SearchStart::Checkpoint { checkpoint, .. } => CampaignOrigin::SearchCheckpoint {
                path: checkpoint.path.clone(),
                expected_sha256: Some(checkpoint.sha256.clone()),
            },
            super::SearchStart::Actions(actions) => {
                let mut target = game.fresh_target()?;
                let snapshot = crate::campaign::capture_replayed_prefix(&mut target, actions)?;
                let snapshots = SnapshotCheckpoint {
                    format: game.checkpoint_format().into(),
                    entries: vec![SnapshotCheckpointEntry { id: 0, snapshot }],
                };
                let digest = super::sha256_hex(&snapshots.to_bytes()?);
                CampaignOrigin::SnapshotRoot {
                    checkpoint: CampaignCheckpoint {
                        path: "branch-input".into(),
                        file_sha256: digest,
                        snapshots,
                    },
                }
            }
        };
        let campaign_result = run_fault_campaign_with_plan(
            &game,
            &campaign,
            &origin,
            &mut stream,
            Some(&mut progress),
            searcher::search::campaign::CampaignExecutionOptions {
                checkpoints: Some(searcher::search::checkpoint::CheckpointPlan {
                    directory: options.output.join("checkpoints"),
                    every: std::num::NonZeroU64::new(100),
                    on_marks: false,
                    on_top_progress: false,
                    on_stall: false,
                    checkpoint_owner: options.checkpoint_owner.clone(),
                    max_image_bytes: 64 << 20,
                }),
                interrupt,
                job_host_path: Some(options.output.join("job-host.jsonl")),
                ..Default::default()
            },
        );
        if let Err(error) = stream.flush() {
            if cache.verify_integrity().is_ok() {
                return Err(error.into());
            }
            eprintln!("flushing the invalidated campaign stream failed: {error}");
        }
        let (campaign_report, _checkpoint) = finish_campaign_result(
            campaign_result,
            cache.as_ref(),
            artifacts,
            options,
            game.image_identity(),
        )?;
        let archive = &campaign_report.campaign.archive;
        let windows = ActionWindows {
            root_seal: archive.root_seal,
            hold_hooks: options.hold_hooks,
        };
        let inherited = config
            .root
            .as_ref()
            .map(|root| crate::consonance::root_standing(root))
            .transpose()?
            .unwrap_or_default();
        let previous = match start {
            super::SearchStart::Checkpoint { previous, .. } => previous.as_deref(),
            _ => None,
        };
        let written = write_bug_reports(
            windows,
            &inherited,
            &options.answers,
            &archive.bugs,
            &options.output,
            previous.map(|previous| previous.directory.as_path()),
        )?;
        let classes = violation_classes(&written);
        let hangs = write_hang_reports(
            windows,
            &inherited,
            &options.answers,
            &archive.hangs,
            &options.output,
        )?;
        for hang in &hangs {
            eprintln!(
                "hung job at execution {} saved to {}",
                hang.execution,
                options.output.join(hang.file_name()).display()
            );
        }
        let failures = write_failure_reports(
            windows,
            &inherited,
            &options.answers,
            &archive.failures,
            &options.output,
        )?;
        for failure in &failures {
            eprintln!(
                "failed execution {} saved to {}",
                failure.execution,
                options.output.join(failure.file_name()).display()
            );
        }
        if let Some(first) = written.first() {
            std::fs::write(
                options.output.join("first-bug-input.json"),
                super::recorded_input(&first.actions, &options.answers)?,
            )?;
        }
        let mut summary = json!({
            "mode": "faultlab_campaign",
            "physical_placement": {
                "requested": resources.placement,
                "cpu_topology": resources.topology,
                "memory_policy": "inherited"
            },
            "image": game.image_identity(),
            "root_seal": archive.root_seal,
            "vocabulary": vocabulary.identifier(),
            "campaign_seed": campaign_report.campaign.campaign_seed,
            "workers": campaign_report.campaign.telemetry.workers.len(),
            "execution_budget": campaign_report.campaign.execution_budget,
            "executions": campaign_report.campaign.executions_completed,
            "stream_sha256": campaign_report.campaign.stream_sha256,
            "archive_entries": archive.entries.len(),
            "progress": archive.progress_watermark,
            "milestones": archive.milestones,
            "assertions": archive.assertions,
            "never_satisfied": archive.assertions.never_satisfied(),
            "undecided_checks": archive.undecided_checks,
            "park_sites": archive.park_sites,
            "park_reads": archive.park_reads,
            "park_thresholds": archive.park_thresholds,
            "park_aims": archive.park_aims,
            "site_actions": archive.site_actions,
            "site_incidence": archive.site_incidence,
            "bugs_found": campaign_report.bugs_found,
            "executions_to_first_bug": campaign_report.executions_to_first_bug,
            "bug_reports": written.iter().map(BugReport::file_name).collect::<Vec<_>>(),
            "distinct_reports": distinct_reports(&written),
            "violation_class_count": classes.len(),
            "violation_classes": classes,
            "watchdog_cutoffs": archive.watchdog_cutoffs,
            "hung_jobs": campaign_report.campaign.hung_jobs,
            "hang_reports": hangs.iter().map(HangReport::file_name).collect::<Vec<_>>(),
            "hang_stop": campaign_report.campaign.hang_stop,
            "jobs_cancelled": campaign_report.campaign.jobs_cancelled,
            "interrupted": campaign_report.campaign.interrupted,
            "execution_failures": campaign_report.campaign.execution_failures,
            "failure_reports": failures.iter().map(FailureReport::file_name).collect::<Vec<_>>(),
            "telemetry": campaign_report.campaign.telemetry,
            "snapshot_cache_locks": cache.lock_counters().into_iter().collect::<std::collections::BTreeMap<_, _>>(),
            "snapshot_cache": cache
                .stats()
                .counters()
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
        });
        if !archive.stage_falls.is_empty() {
            summary["stage_falls"] = json!(archive.stage_falls);
        }
        if !archive.parked_pauses.is_empty() {
            summary["parked_pauses"] = json!(archive.parked_pauses);
        }
        report.count_guest_ticks(
            campaign_report.campaign.execution_work,
            &campaign_report.campaign.telemetry,
            &mut summary,
        );
        std::fs::write(
            options.output.join("campaign-summary.json"),
            serde_json::to_vec_pretty(&summary)?,
        )?;
        report.never_satisfied = archive.assertions.never_satisfied().into_iter().collect();
        for id in &report.never_satisfied {
            eprintln!("FAIL: assertion never satisfied: {id}");
        }
        report.undecided_checks = archive.undecided_checks;
        report.park_aims = archive.park_aims.clone();
        report.executions = campaign_report.campaign.executions_completed;
        report.bugs = super::bug_summaries(
            &written,
            previous,
            &report,
            config.uml().is_some(),
            &options.output,
            |actions| {
                replay_once(
                    artifacts,
                    &config,
                    Some(vocabulary),
                    actions,
                    true,
                    &mut |_, _| Ok(()),
                )
            },
        )?;
        report.first_bug_execution = first_confirmed_bug(&report.bugs);
        report.bug_found = report.first_bug_execution.is_some();
        if let Some(first) = report.bugs.iter().find(|bug| bug.confirmed) {
            std::fs::write(
                options.output.join("first-bug-input.json"),
                super::recorded_input(&first.actions, &options.answers)?,
            )?;
        }
        report.wall_seconds = started.elapsed().as_secs();
        report.watchdog_cutoffs = archive.watchdog_cutoffs;
        report.hang_reports = hangs.iter().map(HangReport::file_name).collect();
        report.failure_reports = failures.iter().map(FailureReport::file_name).collect();
        report
            .hang_stop
            .clone_from(&campaign_report.campaign.hang_stop);
        report.execution_failures = campaign_report.campaign.execution_failures;
        report.jobs_cancelled = campaign_report.campaign.jobs_cancelled;
        report.interrupted = campaign_report.campaign.interrupted;
        report.write(&options.output)?;
        if let Some(stop) = &report.hang_stop {
            eprintln!("{stop}");
        }
        Ok(report)
    }

    pub fn replay(
        artifacts: &Artifacts,
        actions: &[FaultAction],
        repeat: u32,
        options: &Options,
    ) -> Result<Report, Box<dyn Error>> {
        execute_actions(artifacts, actions, repeat, options, true)
    }

    pub fn execute_actions(
        artifacts: &Artifacts,
        actions: &[FaultAction],
        repeat: u32,
        options: &Options,
        settle: bool,
    ) -> Result<Report, Box<dyn Error>> {
        if repeat == 0 {
            return Err("--repeat must be positive".into());
        }
        let config = config(options)?;
        let identity = identity(&artifacts.kernel, &artifacts.initramfs, &config)?;
        let mut report = Report::new("replay", artifacts, identity, options, 1);
        #[allow(clippy::disallowed_methods)]
        let started = Instant::now();
        for run in 1..=repeat {
            let mut summary = replay_once(
                artifacts,
                &config,
                options.vocabulary.as_ref(),
                actions,
                settle,
                &mut |_, _| Ok(()),
            )?;
            summary.run = run;
            report.execution_ticks = report
                .execution_ticks
                .saturating_add(replayed_ticks(actions, &summary));
            report.bug_found |= summary.bug;
            report.replays.push(summary);
        }
        report.wall_seconds = started.elapsed().as_secs();
        report.write(&options.output)?;
        Ok(report)
    }

    pub type Visit<'a> = dyn FnMut(u64, &mut FaultTarget) -> Result<(), Box<dyn Error>> + 'a;

    pub fn execute_visiting(
        artifacts: &Artifacts,
        actions: &[FaultAction],
        options: &Options,
        settle: bool,
        visit: &mut Visit<'_>,
    ) -> Result<ReplaySummary, Box<dyn Error>> {
        let mut summary = replay_once(
            artifacts,
            &config(options)?,
            options.vocabulary.as_ref(),
            actions,
            settle,
            visit,
        )?;
        summary.run = 1;
        Ok(summary)
    }

    const SHRINK_WINDOW: usize = 1;

    pub struct Shrunk {
        pub outcome: ShrinkOutcome<FaultAction>,
        pub workers: usize,
    }

    pub fn shrink(
        artifacts: &Artifacts,
        options: &Options,
        run: FaultCampaignRun,
        incumbent: &[FaultAction],
        jobs: usize,
        observe: impl FnMut(ShrinkEvent<'_, FaultAction>) -> Result<(), Box<dyn Error>> + Send,
    ) -> Result<Shrunk, Box<dyn Error>> {
        if !options.answers.is_empty() {
            return Err(
                "a run with guest answers cannot be shrunk, because each answer names a step of its action list"
                    .into(),
            );
        }
        let config = config(options)?;
        let needs = memory_needs(options.ram_mib);
        let memory = plan_memory(jobs.max(1), needs)?;
        segments::raise_descriptor_limit();
        let cache: Arc<dyn CacheIndex> = Arc::new(LocalIndex::measured(
            memory.budget,
            memory.workers,
            needs.transient,
            needs.store_floor,
        ));
        let keys = FaultKeys::requested(&options.key, run.vocabulary.nodes())?;
        let workload = FaultWorkload::new(&artifacts.kernel, &artifacts.initramfs, &config, keys)?
            .with_snapshot_cache(Some(Arc::clone(&cache)));
        let workers = memory.workers;
        let mut settings = ShrinkConfig::new(run, options.seed);
        settings.workers = workers;
        settings.window = Some(SHRINK_WINDOW);
        settings.until_shortcuts_exhausted = true;
        settings.primary_shortcuts = true;
        settings.ordinary = false;
        settings.shortcut_snapshots = true;
        let outcome = searcher::search::shrink::shrink(
            &workload,
            &settings,
            &Input {
                actions: incumbent.to_vec(),
            },
            observe,
        )?;
        cache.verify_integrity()?;
        Ok(Shrunk { outcome, workers })
    }

    fn replayed_ticks(actions: &[FaultAction], summary: &ReplaySummary) -> u64 {
        actions
            .iter()
            .take(summary.actions_applied as usize)
            .map(crate::target::action_ticks)
            .sum::<u64>()
            .saturating_add(summary.settle_ticks)
    }

    fn replay_once(
        artifacts: &Artifacts,
        config: &FaultConfig,
        vocabulary: Option<&FaultVocabulary>,
        actions: &[FaultAction],
        settle: bool,
        visit: &mut Visit<'_>,
    ) -> Result<ReplaySummary, Box<dyn Error>> {
        let mut target =
            FaultTarget::fresh(&artifacts.kernel, &artifacts.initramfs, config)?.linear();
        replay_on(
            &mut target,
            config.uml().is_some(),
            vocabulary,
            actions,
            settle,
            visit,
        )
    }

    fn replay_on(
        target: &mut FaultTarget,
        uml: bool,
        vocabulary: Option<&FaultVocabulary>,
        actions: &[FaultAction],
        settle: bool,
        visit: &mut Visit<'_>,
    ) -> Result<ReplaySummary, Box<dyn Error>> {
        let mut cursor = super::ConsoleCursor::default();
        let mut console = |target: &FaultTarget| -> Result<(String, u64), String> {
            let since = target.console_since(cursor.offset())?;
            Ok(cursor.take(since.start(), &since.bytes))
        };
        let (output, dropped) = console(&*target)?;
        let mut timeline = vec![super::ReplayStep {
            step: 0,
            action: None,
            observation: target.observation().clone(),
            console: output,
            console_dropped: dropped,
            settlement: false,
            choices: 0,
        }];
        let mut choices = Vec::new();
        visit(0, target)?;
        for (index, action) in actions.iter().enumerate() {
            let step = index as u64 + 1;
            let moment = target.observation().moment;
            target.apply_replayed(*action);
            let host = vocabulary
                .filter(|_| target.actions().len() == index + 1)
                .and_then(|vocabulary| node_row(vocabulary, step, moment, &action.operation));
            choices.extend(host);
            choices.extend_from_slice(target.last_action_choices());
            let (output, dropped) = console(&*target)?;
            timeline.push(super::ReplayStep {
                step,
                action: Some(*action),
                observation: target.observation().clone(),
                console: output,
                console_dropped: dropped,
                settlement: false,
                choices: target.last_action_choices().len() as u64,
            });
            if target.actions().len() != index + 1 {
                break;
            }
            visit(index as u64 + 1, target)?;
        }
        let actions_applied = target.actions().len() as u64;
        let mut settle_actions = 0_u64;
        let mut settle_ticks = 0_u64;
        for ticks in REPLAY_SETTLE_TICKS.into_iter().filter(|_| settle) {
            if target.failed() || !replay_needs_settle(target.observation()) {
                break;
            }
            let before = target.actions().len();
            let action = FaultAction::new(
                FaultOperation::Wait(std::num::NonZeroU16::new(ticks).expect("settle duration")),
                actions
                    .last()
                    .map_or(std::num::NonZeroU16::MIN, |action| action.coverage_quantum),
            );
            target.apply_replayed(action);
            choices.extend_from_slice(target.last_action_choices());
            let (output, dropped) = console(&*target)?;
            timeline.push(super::ReplayStep {
                step: target.actions().len() as u64,
                action: Some(action),
                observation: target.observation().clone(),
                console: output,
                console_dropped: dropped,
                settlement: true,
                choices: target.last_action_choices().len() as u64,
            });
            if target.actions().len() == before {
                break;
            }
            visit(target.actions().len() as u64, target)?;
            settle_actions = settle_actions.saturating_add(1);
            settle_ticks = settle_ticks.saturating_add(u64::from(ticks));
        }
        if target.failed() {
            return Err(format!(
                "the replay failed after {actions_applied} of {} input actions and {settle_actions} settlement actions",
                actions.len(),
            )
            .into());
        }
        let observation = target.observation();
        let mut summary = ReplaySummary::from_observation(
            observation,
            if uml {
                None
            } else {
                Some(target.state_hash()?)
            },
            actions_applied,
            target.guest_horizons_run(),
        );
        if let Some(last) = timeline.last_mut() {
            last.console.push_str(&cursor.finish());
        }
        summary.timeline = timeline;
        summary.choices = choices;
        summary.settle_actions = settle_actions;
        summary.settle_ticks = settle_ticks;
        Ok(summary)
    }

    fn copy_evidence_file(
        source: &std::path::Path,
        destination: &std::path::Path,
        relative: &str,
    ) -> Result<serde_json::Value, Box<dyn Error>> {
        use sha2::{Digest, Sha256};
        use std::io::Read;

        std::fs::copy(source, destination)?;
        let mut file = std::fs::File::open(destination)?;
        let mut digest = Sha256::new();
        let mut bytes = 0u64;
        let mut buffer = [0; 65536];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
            bytes += count as u64;
        }
        Ok(json!({"path": relative, "sha256": format!("{:x}", digest.finalize()), "bytes": bytes}))
    }

    fn persist_host_executable(
        directory: &std::path::Path,
        reported_path: &std::path::Path,
    ) -> Result<serde_json::Value, Box<dyn Error>> {
        #[cfg(target_os = "linux")]
        let source = std::path::Path::new("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let source = reported_path;
        let mut record = copy_evidence_file(
            source,
            &directory.join("host-executable"),
            "determinism-witnesses/host-executable",
        )?;
        record["original_path"] = json!(reported_path);
        Ok(record)
    }

    #[derive(Debug)]
    struct EvidencePersistenceError {
        campaign: Box<dyn Error>,
        persistence: Box<dyn Error>,
    }

    impl std::fmt::Display for EvidencePersistenceError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                f,
                "{}; saving determinism witnesses failed: {}",
                self.campaign, self.persistence
            )
        }
    }

    impl Error for EvidencePersistenceError {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(self.campaign.as_ref())
        }
    }

    fn finish_campaign_result<T>(
        result: Result<T, Box<dyn Error>>,
        cache: &dyn CacheIndex,
        artifacts: &Artifacts,
        options: &Options,
        image_identity: &str,
    ) -> Result<T, Box<dyn Error>> {
        let divergences = cache.divergences();
        if divergences.is_empty() {
            return result;
        }
        let campaign = match result {
            Err(error) => error,
            Ok(_) => cache.verify_integrity().unwrap_err().into(),
        };
        let persist = || -> Result<(), Box<dyn Error>> {
            let marker = options.output.join("campaign-invalidation.json");
            let mut manifest = json!({
                "format": "faultlab-determinism-violation-v1",
                "verdict": "invalidated",
                "evidence_complete": false,
                "error": campaign.to_string(),
                "image_identity": image_identity,
                "campaign_stream": "stream.jsonl",
                "campaign_seed": options.seed,
                "ram_mib": options.ram_mib,
                "knobs": options.knobs,
                "uml_profile": options.uml_profile,
                "restore_basis": "sparse extents relative to setup; rebuild setup from retained artifacts and require its recorded identity",
                "divergences": [],
            });
            std::fs::write(&marker, serde_json::to_vec_pretty(&manifest)?)?;
            let directory = options.output.join("determinism-witnesses");
            std::fs::create_dir(&directory)?;
            let mut records = Vec::new();
            for (number, divergence) in divergences.iter().enumerate() {
                let mut witnesses = serde_json::Map::new();
                for (name, witness) in [
                    ("existing", &divergence.existing),
                    ("published", &divergence.published),
                ] {
                    let mut chain = Vec::new();
                    for (depth, extent) in witness.chain.iter().enumerate() {
                        let name = format!("{number}-{name}-{depth}.extent");
                        std::fs::write(directory.join(&name), extent.bytes())?;
                        chain.push(json!({"path": format!("determinism-witnesses/{name}"), "sha256": super::sha256_hex(extent.bytes()), "bytes": extent.bytes().len()}));
                    }
                    witnesses.insert(
                        name.to_owned(),
                        json!({"target_commitment": witness.target_commitment, "chain": chain}),
                    );
                }
                records.push(json!({"namespace": divergence.namespace.as_bytes(), "action_prefix": divergence.key, "witnesses": witnesses}));
            }
            manifest["divergences"] = json!(records);
            std::fs::write(&marker, serde_json::to_vec_pretty(&manifest)?)?;
            let mut artifact_manifest = Vec::new();
            for (name, bytes) in [
                ("kernel", artifacts.kernel.as_slice()),
                ("initramfs", artifacts.initramfs.as_slice()),
            ] {
                std::fs::write(directory.join(name), bytes)?;
                artifact_manifest.push(json!({"path": format!("determinism-witnesses/{name}"), "sha256": super::sha256_hex(bytes), "bytes": bytes.len()}));
            }
            if let Some(root) = &options.root {
                std::fs::write(directory.join("root"), root.as_slice())?;
                artifact_manifest.push(json!({"path": "determinism-witnesses/root", "sha256": super::sha256_hex(root), "bytes": root.len()}));
            }
            if let Some((profile_directory, expected)) = &options.uml_profile {
                let bytes = std::fs::read(profile_directory.join("profile.json"))?;
                let profile: uml::Profile = serde_json::from_slice(&bytes)?;
                if super::sha256_hex(&serde_json::to_vec(&profile)?) != *expected {
                    return Err("the UML profile changed before witness export".into());
                }
                std::fs::create_dir(directory.join("uml-profile"))?;
                std::fs::write(directory.join("uml-profile/profile.json"), &bytes)?;
                artifact_manifest.push(json!({"path": "determinism-witnesses/uml-profile/profile.json", "sha256": super::sha256_hex(&bytes), "profile_identity_sha256": expected, "bytes": bytes.len()}));
                for artifact in [&profile.executable, &profile.config, &profile.rootfs] {
                    if !matches!(
                        std::path::Path::new(&artifact.name)
                            .components()
                            .collect::<Vec<_>>()
                            .as_slice(),
                        [std::path::Component::Normal(_)]
                    ) {
                        return Err("invalid UML witness artifact name".into());
                    }
                    let relative = format!("determinism-witnesses/uml-profile/{}", artifact.name);
                    let record = copy_evidence_file(
                        &profile_directory.join(&artifact.name),
                        &options.output.join(&relative),
                        &relative,
                    )?;
                    if record["sha256"].as_str() != Some(artifact.sha256.as_str()) {
                        return Err(format!(
                            "UML witness artifact {} changed before export",
                            artifact.name
                        )
                        .into());
                    }
                    artifact_manifest.push(record);
                }
            }
            let executable = std::env::current_exe()?;
            manifest["artifacts"] = json!(artifact_manifest);
            manifest["host_executable"] = persist_host_executable(&directory, &executable)?;
            manifest["evidence_complete"] = json!(true);
            std::fs::write(&marker, serde_json::to_vec_pretty(&manifest)?)?;
            Ok(())
        };
        if let Err(persistence) = persist() {
            return Err(Box::new(EvidencePersistenceError {
                campaign,
                persistence,
            }));
        }
        Err(campaign)
    }

    fn hostname() -> String {
        std::env::var("HOSTNAME").unwrap_or_else(|_| "unknown".to_owned())
    }

    #[cfg(test)]
    mod integrity_tests {
        use super::*;
        use consonance_client::cache::{CacheError, Namespace};

        #[cfg(target_os = "linux")]
        #[test]
        fn executable_evidence_uses_the_live_proc_handle_for_deleted_memfd_paths() {
            let output = tempfile::tempdir().unwrap();
            let reported = std::path::Path::new("/memfd:harmony-sealed-host (deleted)");
            let record = persist_host_executable(output.path(), reported).unwrap();
            let bytes = std::fs::read(output.path().join("host-executable")).unwrap();
            assert_eq!(bytes, std::fs::read("/proc/self/exe").unwrap());
            assert_eq!(record["sha256"], super::super::sha256_hex(&bytes));
            assert_eq!(record["original_path"], json!(reported));
        }

        #[test]
        fn disputed_result_is_invalidated_and_both_exact_witnesses_are_saved() {
            let output = tempfile::tempdir().unwrap();
            let options = Options {
                output: output.path().to_owned(),
                ..super::super::tests::options()
            };
            let cache = LocalIndex::new(1 << 20);
            let namespace = Namespace::new(&[b"persistence"]);
            let mut first = cache.extent(1).unwrap();
            first.bytes_mut()[0] = 11;
            let lease = cache
                .publish(namespace, b"prefix", None, first, [1; 32], 0)
                .unwrap();
            let mut second = cache.extent(1).unwrap();
            second.bytes_mut()[0] = 22;
            let error = cache
                .publish(namespace, b"prefix", None, second, [2; 32], 0)
                .unwrap_err();
            cache.release(lease);
            let artifacts = Artifacts {
                kernel: b"kernel".to_vec(),
                initramfs: b"initramfs".to_vec(),
            };
            let result = finish_campaign_result::<()>(
                Err(Box::new(error)),
                &cache,
                &artifacts,
                &options,
                "identity",
            );
            assert!(matches!(
                result.unwrap_err().downcast_ref::<CacheError>(),
                Some(CacheError::DivergentDuplicate { .. })
            ));
            drop(cache);
            let manifest: serde_json::Value = serde_json::from_slice(
                &std::fs::read(output.path().join("campaign-invalidation.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(manifest["verdict"], "invalidated");
            assert_eq!(manifest["evidence_complete"], true);
            assert_eq!(
                manifest["divergences"][0]["action_prefix"],
                json!(b"prefix")
            );
            for (name, expected) in [("existing", 11), ("published", 22)] {
                let record = &manifest["divergences"][0]["witnesses"][name]["chain"][0];
                let bytes =
                    std::fs::read(output.path().join(record["path"].as_str().unwrap())).unwrap();
                assert_eq!(bytes[0], expected);
                assert_eq!(record["sha256"], super::super::sha256_hex(&bytes));
            }
            assert!(!output.path().join("campaign-summary.json").exists());
        }
    }
}

#[cfg(all(
    feature = "consonance",
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ),
    not(miri)
))]
pub use live::{
    Resources, Shrunk, Visit, execute_actions, execute_visiting, prepare_debug, replay, resources,
    search, shrink,
};

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn options() -> Options {
        Options {
            seed: 7,
            executions: 10,
            ram_mib: 1024,
            knobs: Vec::new(),
            wall_seconds: None,
            output: PathBuf::from("unused"),
            uml_profile: None,
            root: None,
            checkpoint_owner: None,
            boot_cache: None,
            key: crate::key::KeyRequest::default(),
            answers: Vec::new(),
            hold_hooks: false,
            vocabulary: None,
        }
    }

    #[test]
    fn replay_settlement_waits_for_current_quiescent_check_evidence() {
        let current = crate::target::CheckEvidence {
            disturbance_generation: 7,
            run: 3,
            start_generation: 7,
            end_generation: 7,
            points: ids(&[11]),
            undecided_keys: 0,
            pending_faults: 0,
        };
        let observation = |check| FaultObservations {
            check: Some(check),
            ..FaultObservations::default()
        };
        assert!(!replay_needs_settle(&observation(current.clone())));
        for stale in [
            crate::target::CheckEvidence {
                run: 0,
                ..current.clone()
            },
            crate::target::CheckEvidence {
                start_generation: 6,
                ..current.clone()
            },
            crate::target::CheckEvidence {
                end_generation: 6,
                ..current.clone()
            },
            crate::target::CheckEvidence {
                pending_faults: 1,
                ..current
            },
        ] {
            assert!(replay_needs_settle(&observation(stale)));
        }
        assert!(!replay_needs_settle(&FaultObservations::default()));
        assert_eq!(REPLAY_SETTLE_TICKS.first(), Some(&1));
        assert_eq!(REPLAY_SETTLE_TICKS.last(), Some(&4_096));
        assert!(
            REPLAY_SETTLE_TICKS
                .windows(2)
                .all(|pair| pair[1] == pair[0] * 2)
        );
    }

    #[test]
    fn zero_bounds_are_refused_before_a_guest_boots() {
        for broken in [
            Options {
                executions: 0,
                ..options()
            },
            Options {
                ram_mib: 0,
                ..options()
            },
        ] {
            assert!(broken.validate().is_err());
        }
    }

    #[test]
    fn a_non_empty_output_directory_is_refused() {
        let directory = tempfile::tempdir().expect("temp dir");
        let options = Options {
            output: directory.path().to_path_buf(),
            ..options()
        };
        assert!(options.validate().is_ok(), "an empty directory is accepted");
        std::fs::write(directory.path().join("report.json"), b"{}").expect("write");
        assert!(options.validate().is_err());
    }

    #[test]
    fn checked_in_historical_inputs_use_the_current_action_encoding() {
        for text in [
            include_str!("../../bugs/historical/postgres-cic-corruption/probe.json"),
            include_str!("../../bugs/historical/postgres-cic-corruption/samples/quiet-wait.json"),
        ] {
            let input = parse_recorded_input(text).unwrap();
            assert!(
                input
                    .actions
                    .iter()
                    .any(|action| matches!(action.operation, FaultOperation::Wait(_)))
            );
            assert!(input.actions.iter().all(|action| match action.operation {
                FaultOperation::Wait(ticks) => ticks.get() == 50,
                _ => true,
            }));
        }
    }

    #[test]
    fn a_recorded_input_reads_as_a_bug_report_or_a_bare_action_list() {
        let ticks = std::num::NonZeroU16::new(50).unwrap();
        let actions = vec![
            FaultOperation::Hook(1, ticks).into(),
            FaultOperation::Kill(0, ticks).into(),
        ];
        let bare = serde_json::to_string(&actions).expect("serialize");
        assert_eq!(
            parse_recorded_input(&bare).expect("bare"),
            RecordedActions {
                actions: actions.clone(),
                answers: Vec::new(),
            }
        );
        let report = serde_json::json!({ "bug": 1, "actions": actions }).to_string();
        assert_eq!(
            parse_recorded_input(&report).expect("report").actions,
            actions
        );
        let answered = serde_json::json!({
            "actions": actions,
            "answers": [{"step": 2, "choice": 5, "label": 3}, {"step": 1, "choice": 0}],
        })
        .to_string();
        assert_eq!(
            parse_recorded_input(&answered).expect("answers").answers,
            vec![
                GuestAnswer {
                    step: 2,
                    choice: 5,
                    label: Some(3),
                },
                GuestAnswer {
                    step: 1,
                    choice: 0,
                    label: None,
                },
            ]
        );
        let root_step = serde_json::json!({
            "actions": actions,
            "answers": [{"step": 0, "choice": 0, "label": 1}],
        })
        .to_string();
        assert!(parse_recorded_input(&root_step).is_err());
        let kept = GuestAnswer {
            step: 2,
            choice: 0,
            label: Some(1),
        };
        let beyond = GuestAnswer {
            step: 3,
            choice: 0,
            label: None,
        };
        let written = recorded_input(&actions, &[kept, beyond]).expect("write");
        assert_eq!(
            parse_recorded_input(std::str::from_utf8(&written).unwrap()).expect("written"),
            RecordedActions {
                actions: actions.clone(),
                answers: vec![kept],
            }
        );
        assert_eq!(
            recorded_input(&actions, &[beyond]).expect("bare"),
            serde_json::to_vec_pretty(&actions).unwrap()
        );
        assert!(parse_recorded_input(r#"[{"Kill":0}]"#).is_err());
        assert!(parse_recorded_input("[]").is_err());
        assert!(parse_recorded_input("{}").is_err());
        let park = |hold_us| {
            serde_json::to_string(&[FaultAction::from(FaultOperation::EventPark {
                node: 0,
                edges: 1,
                hold_us,
                ticks: std::num::NonZeroU16::new(2).unwrap(),
                target: None,
            })])
            .expect("serialize")
        };
        assert!(parse_recorded_input(&park(20_000)).is_ok());
        assert!(parse_recorded_input(&park(20_001)).is_err());
        assert!(parse_recorded_input(&park(0)).is_err());
        let parked = |edges, hold_us| {
            serde_json::to_string(&[FaultAction::from(FaultOperation::PauseParked {
                node: 0,
                edges,
                hold_us,
                ticks: std::num::NonZeroU16::new(2).unwrap(),
                target: None,
            })])
            .expect("serialize")
        };
        assert!(parse_recorded_input(&parked(1, 20_000)).is_ok());
        assert!(parse_recorded_input(&parked(1, 20_001)).is_err());
        assert!(parse_recorded_input(&parked(1, 0)).is_err());
        assert!(parse_recorded_input(&parked(0, 1)).is_err());
        let clock = |rate_ppm| {
            serde_json::to_string(&[FaultAction::from(FaultOperation::ClockAll {
                offset_ms: 0,
                rate_ppm,
                ticks,
            })])
            .expect("serialize")
        };
        assert!(parse_recorded_input(&clock(fault_policy::CLOCK_RATE_STOPPED_PPM)).is_ok());
        assert!(parse_recorded_input(&clock(fault_policy::CLOCK_RATE_STOPPED_PPM - 1)).is_err());
    }

    fn ids(values: &[u32]) -> Vec<String> {
        values.iter().map(u32::to_string).collect()
    }

    fn replay_summary(bug: bool, stop: FaultStop, violations: &[u32]) -> ReplaySummary {
        ReplaySummary {
            check: None,
            timeline: Vec::new(),
            choices: Vec::new(),
            run: 1,
            bug,
            stop,
            state_hash: "hash".to_owned(),
            state_hash_encoding: StateHashEncoding::LegacySha256OfDigest,
            violations: ids(violations),
            sometimes: ids(&[24]),
            actions_applied: 3,
            settle_actions: 0,
            settle_ticks: 0,
            guest_horizons: 3,
            event_kill_fires: 0,
            event_park_fires: 0,
        }
    }

    fn bug_summary(execution: u64, confirmed: bool) -> BugSummary {
        BugSummary {
            execution,
            actions: vec![FaultOperation::Hook(3, std::num::NonZeroU16::new(50).unwrap()).into()],
            stop: FaultStop::Assertion { point: 2 },
            violations: ids(&[2]),
            violation_details: BTreeMap::new(),
            sometimes: ids(&[24]),
            state_hash: "hash".to_owned(),
            state_hash_encoding: StateHashEncoding::LegacySha256OfDigest,
            confirmed,
            replay: None,
            timeline: None,
        }
    }

    #[test]
    fn a_replay_confirms_a_bug_only_by_reproducing_its_evidence() {
        let violated = FaultStop::Assertion { point: 2 };
        assert!(
            replay_confirms_bug(violated, &ids(&[2]), &replay_summary(true, violated, &[2])),
            "the recorded assertion fired again"
        );
        assert!(
            !replay_confirms_bug(
                violated,
                &ids(&[2]),
                &replay_summary(false, FaultStop::Deadline, &[])
            ),
            "a clean replay confirms nothing"
        );
        assert!(
            !replay_confirms_bug(
                violated,
                &ids(&[2]),
                &replay_summary(true, FaultStop::Crash, &[])
            ),
            "a crash is not the assertion the campaign recorded"
        );
        assert!(
            !replay_confirms_bug(
                violated,
                &ids(&[2]),
                &replay_summary(true, FaultStop::Assertion { point: 7 }, &[7])
            ),
            "another assertion is another bug"
        );
    }

    #[test]
    fn missing_full_state_digest_keeps_observation_confirmation_but_is_explicit() {
        let stop = FaultStop::Assertion { point: 2 };
        let observation = FaultObservations {
            stop,
            ..FaultObservations::default()
        };
        let mut replay = ReplaySummary::from_observation(&observation, None, 1, 1);
        replay.bug = true;
        replay.violations = ids(&[2]);
        assert!(replay_confirms_bug(stop, &ids(&[2]), &replay));
        assert!(replay.state_hash.is_empty());
        assert_eq!(replay.state_hash_encoding, StateHashEncoding::Unavailable);
        let value = serde_json::to_value(&replay).unwrap();
        assert_eq!(value["state_hash_encoding"], "unavailable");
        assert_eq!(
            serde_json::from_value::<ReplaySummary>(value).unwrap(),
            replay
        );
    }

    #[test]
    fn a_stop_only_bug_is_confirmed_by_the_same_stop() {
        assert!(replay_confirms_bug(
            FaultStop::Crash,
            &ids(&[]),
            &replay_summary(true, FaultStop::Crash, &[])
        ));
        assert!(
            !replay_confirms_bug(
                FaultStop::Crash,
                &ids(&[]),
                &replay_summary(true, FaultStop::Assertion { point: 2 }, &[2])
            ),
            "a crash and an assertion are different evidence"
        );
    }

    #[test]
    fn a_campaign_hit_no_replay_reproduced_is_not_a_rediscovery() {
        assert_eq!(first_confirmed_bug(&[]), None);
        assert_eq!(
            first_confirmed_bug(&[bug_summary(4, false), bug_summary(9, false)]),
            None,
            "unconfirmed hits leave the run with nothing to report"
        );
        assert_eq!(
            first_confirmed_bug(&[bug_summary(9, true), bug_summary(4, false)]),
            Some(9),
            "the first hit is the earliest confirmed one, not the earliest recorded"
        );
        assert_eq!(
            first_confirmed_bug(&[bug_summary(9, true), bug_summary(4, true)]),
            Some(4)
        );
    }

    fn crash_report(bug: u64, execution: u64, kill: u16) -> crate::report::BugReport {
        crate::report::BugReport {
            bug,
            execution,
            root_seal: 0,
            actions: vec![
                FaultOperation::Kill(kill, std::num::NonZeroU16::new(50).unwrap()).into(),
            ],
            answers: Vec::new(),
            standing: String::new(),
            observations: FaultObservations {
                stop: FaultStop::Crash,
                ..FaultObservations::default()
            },
        }
    }

    fn search_report(identity: &str) -> Report {
        let artifacts = Artifacts {
            kernel: b"kernel".to_vec(),
            initramfs: b"initramfs".to_vec(),
        };
        Report::new("search", &artifacts, identity.to_owned(), &options(), 1)
    }

    fn console_steps(outputs: &[&[u8]], cap: usize) -> Vec<ReplayStep> {
        let mut serial = Vec::new();
        let mut cursor = ConsoleCursor::default();
        let mut steps: Vec<ReplayStep> = outputs
            .iter()
            .enumerate()
            .map(|(step, output)| {
                serial.extend_from_slice(output);
                let start = usize::try_from(cursor.offset())
                    .unwrap()
                    .min(serial.len())
                    .max(serial.len().saturating_sub(cap));
                let (console, console_dropped) = cursor.take(start as u64, &serial[start..]);
                ReplayStep {
                    step: step as u64,
                    action: None,
                    observation: FaultObservations::default(),
                    console,
                    console_dropped,
                    settlement: false,
                    choices: 0,
                }
            })
            .collect();
        if let Some(last) = steps.last_mut() {
            last.console.push_str(&cursor.finish());
        }
        steps
    }

    #[test]
    fn replay_steps_store_only_the_console_since_the_previous_step() {
        let outputs: [&[u8]; 4] = [b"boot\nready\n", b"ready\n", b"ready\n", b"ready\nready\n"];
        let summary = ReplaySummary {
            timeline: console_steps(&outputs, 1 << 16),
            ..ReplaySummary::from_observation(&FaultObservations::default(), None, 0, 0)
        };
        let stored: Vec<&str> = summary
            .timeline
            .iter()
            .map(|step| step.console.as_str())
            .collect();
        assert_eq!(
            stored,
            ["boot\nready\n", "ready\n", "ready\n", "ready\nready\n"]
        );
        assert_eq!(summary.console_through(0), "boot\nready\n");
        assert_eq!(summary.console_through(2), "boot\nready\nready\nready\n");
        assert_eq!(
            summary.console_through(3),
            String::from_utf8(outputs.concat()).unwrap()
        );
        assert!(
            summary
                .timeline
                .iter()
                .all(|step| step.console_dropped == 0)
        );
    }

    #[test]
    fn a_step_larger_than_the_bound_keeps_its_newest_bytes_and_counts_the_rest() {
        let outputs: [&[u8]; 3] = [b"boot\n", b"0123456789", b"end\n"];
        let steps = console_steps(&outputs, 4);
        assert_eq!(steps[0].console, "oot\n");
        assert_eq!(steps[0].console_dropped, 1);
        assert_eq!(steps[1].console, "6789");
        assert_eq!(steps[1].console_dropped, 6);
        assert_eq!(steps[2].console, "end\n");
        assert_eq!(steps[2].console_dropped, 0);
    }

    #[test]
    fn a_step_that_ends_inside_a_character_leaves_it_for_the_next_step() {
        let text = "caf\u{e9} na\u{ef}ve";
        let bytes = text.as_bytes();
        let split = text.find('\u{e9}').unwrap() + 1;
        let outputs: [&[u8]; 2] = [&bytes[..split], &bytes[split..]];
        let steps = console_steps(&outputs, 1 << 16);
        assert_eq!(steps[0].console, "caf");
        assert_eq!(steps[1].console, "\u{e9} na\u{ef}ve");
        assert_eq!(
            steps
                .iter()
                .map(|step| step.console.as_str())
                .collect::<String>(),
            text
        );
    }

    #[test]
    fn an_invalid_byte_before_a_split_character_keeps_the_character_whole() {
        let outputs: [&[u8]; 2] = [b"x\xff\xc3", b"\xa9!"];
        let steps = console_steps(&outputs, 1 << 16);
        assert_eq!(steps[0].console, "x\u{fffd}");
        assert_eq!(steps[1].console, "\u{e9}!");
    }

    #[test]
    fn the_last_step_keeps_an_unfinished_character() {
        let outputs: [&[u8]; 2] = [b"ok\n", b"end\xe2\x82"];
        let steps = console_steps(&outputs, 1 << 16);
        assert_eq!(steps[1].console, "end\u{fffd}");
    }

    #[test]
    fn a_held_back_byte_is_not_read_again() {
        let mut cursor = ConsoleCursor::default();
        let (first, _) = cursor.take(0, b"caf\xc3");
        assert_eq!(first, "caf");
        assert_eq!(cursor.offset(), 4);
        let (second, dropped) = cursor.take(4, b"\xa9");
        assert_eq!(second, "\u{e9}");
        assert_eq!(dropped, 0);
    }

    #[test]
    fn the_rebuilt_console_marks_where_bytes_were_not_kept() {
        let outputs: [&[u8]; 2] = [b"result: ", b"0123456789OK\nmore!"];
        let summary = ReplaySummary {
            timeline: console_steps(&outputs, 8),
            ..ReplaySummary::from_observation(&FaultObservations::default(), None, 0, 0)
        };
        assert_eq!(summary.timeline[0].console, "result: ");
        assert_eq!(summary.timeline[1].console, "OK\nmore!");
        assert_eq!(summary.timeline[1].console_dropped, 10);
        assert_eq!(
            summary.console_through(1),
            "result: \n[10 console bytes not kept]\nOK\nmore!"
        );
        assert!(!summary.console_through(1).contains("result: OK"));
    }

    #[test]
    fn a_report_of_another_format_is_refused() {
        let mut value = serde_json::to_value(search_report("identity")).unwrap();
        value["format"] = serde_json::json!("faults-report-v1");
        let error = serde_json::from_value::<Report>(value.clone())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "faults report format is faults-report-v1; this build reads faults-report-v4"
            ),
            "{error}"
        );
        value.as_object_mut().unwrap().remove("format");
        let error = serde_json::from_value::<Report>(value)
            .unwrap_err()
            .to_string();
        assert!(error.contains("faults report names no format"), "{error}");
    }

    #[test]
    fn the_written_report_carries_the_park_aims() {
        let mut report = search_report("identity");
        report.park_aims = crate::archive::ParkAims {
            armed: 3,
            landings: 2,
            sites: std::collections::BTreeMap::from([(0x40, 2)]),
        };
        let directory = tempfile::tempdir().expect("temp dir");
        report.write(directory.path()).expect("write the report");
        let written: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("report.json")).expect("read the report"),
        )
        .expect("report is JSON");
        assert_eq!(
            written["park_aims"],
            serde_json::json!({"armed": 3, "landings": 2, "sites": {"64": 2}})
        );
    }

    #[test]
    fn the_report_and_summary_carry_parent_rebuild_ticks_beside_execution_ticks() {
        let mut report = search_report("identity");
        let telemetry = searcher::search::telemetry::CampaignTelemetry {
            parent_rebuild: searcher::search::telemetry::HostRuns {
                actions: 2,
                work: 8,
                ns: 1_000,
            },
            ..Default::default()
        };
        let mut summary = serde_json::json!({"executions": 3});
        report.count_guest_ticks(18, &telemetry, &mut summary);
        let directory = tempfile::tempdir().expect("temp dir");
        report.write(directory.path()).expect("write the report");
        let written: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("report.json")).expect("read the report"),
        )
        .expect("report is JSON");
        for figures in [&written, &summary] {
            assert_eq!(figures["execution_ticks"], 18);
            assert_eq!(figures["parent_rebuild_ticks"], 8);
        }
        assert_eq!(summary["executions"], 3);
    }

    #[test]
    fn a_report_entry_names_the_details_of_each_violated_assertion() {
        let (id, outcome) = crate::assertion::decode_json_event(
            br#"{"antithesis_assert":{"assert_type":"always","id":"highest","message":"highest","hit":true,"condition":false,"details":{"node":"n1","highest":482,"answer":333}}}"#,
        )
        .and_then(|event| event.assertion)
        .unwrap();
        let mut violated = crash_report(1, 4, 0);
        violated.observations.stop = FaultStop::Assertion { point: 2 };
        violated.observations.assertions.record(id, outcome);
        let directory = tempfile::tempdir().unwrap();
        let mut report = search_report("identity");
        report.bugs = bug_summaries(
            &[violated, crash_report(2, 9, 1)],
            None,
            &report,
            false,
            directory.path(),
            |_| Ok(with_console(replay_summary(true, FaultStop::Crash, &[]))),
        )
        .unwrap();
        report.write(directory.path()).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.path().join("report.json")).unwrap())
                .unwrap();
        assert_eq!(
            written["bugs"][0]["violation_details"],
            serde_json::json!({"highest": r#"{"answer":333,"highest":482,"node":"n1"}"#})
        );
        assert!(
            written["bugs"][1]
                .as_object()
                .unwrap()
                .get("violation_details")
                .is_none()
        );
        assert_eq!(
            serde_json::from_value::<Report>(written).unwrap().bugs,
            report.bugs
        );
    }

    fn with_console(mut witness: ReplaySummary) -> ReplaySummary {
        witness.timeline = vec![ReplayStep {
            step: 0,
            action: None,
            observation: FaultObservations::default(),
            console: "boot\n".to_owned(),
            console_dropped: 0,
            settlement: false,
            choices: 0,
        }];
        witness
    }

    fn earlier_run(
        mut replay: impl FnMut(&[FaultAction]) -> Result<ReplaySummary, Box<dyn Error>>,
    ) -> (tempfile::TempDir, PreviousReport) {
        let directory = tempfile::tempdir().unwrap();
        let mut earlier = search_report("identity");
        earlier.bugs = bug_summaries(
            &[crash_report(1, 4, 0)],
            None,
            &earlier,
            false,
            directory.path(),
            |actions| replay(actions).map(with_console),
        )
        .unwrap();
        let previous = PreviousReport {
            report: serde_json::from_value(serde_json::to_value(&earlier).unwrap()).unwrap(),
            directory: directory.path().to_path_buf(),
        };
        (directory, previous)
    }

    fn resumed_into(
        directory: &std::path::Path,
        previous: Option<&PreviousReport>,
        identity: &str,
    ) -> (Vec<BugSummary>, Vec<u16>) {
        let mut replayed = Vec::new();
        let bugs = bug_summaries(
            &[crash_report(1, 4, 0), crash_report(2, 9, 1)],
            previous,
            &search_report(identity),
            false,
            directory,
            |actions| {
                let FaultOperation::Kill(node, _) = actions[0].operation else {
                    panic!("unexpected action");
                };
                replayed.push(node);
                Ok(with_console(replay_summary(true, FaultStop::Crash, &[])))
            },
        )
        .unwrap();
        (bugs, replayed)
    }

    fn resumed_run(
        previous: Option<&PreviousReport>,
        identity: &str,
    ) -> (Vec<BugSummary>, Vec<u16>) {
        resumed_into(tempfile::tempdir().unwrap().path(), previous, identity)
    }

    #[test]
    fn a_resumed_search_carries_an_inherited_replay_and_replays_only_its_new_finding() {
        let (_earlier, earlier) = earlier_run(|_| {
            let mut witness = replay_summary(true, FaultStop::Crash, &[]);
            witness.state_hash = "earlier".to_owned();
            Ok(witness)
        });
        assert!(earlier.report.bugs[0].confirmed);
        let (bugs, replayed) = resumed_run(Some(&earlier), "identity");
        assert_eq!(replayed, vec![1], "only the new finding is replayed");
        assert_eq!(bugs[0], earlier.report.bugs[0]);
        assert_eq!(bugs[0].state_hash, "earlier");
        assert!(bugs[1].confirmed);
        assert_eq!(bugs[1].state_hash, "hash");
    }

    #[cfg(unix)]
    #[test]
    fn a_carried_timeline_is_the_earlier_file_and_outlives_the_earlier_chunk() {
        use std::os::unix::fs::MetadataExt;
        let (earlier_directory, earlier) =
            earlier_run(|_| Ok(replay_summary(true, FaultStop::Crash, &[])));
        let directory = tempfile::tempdir().unwrap();
        let (bugs, replayed) = resumed_into(directory.path(), Some(&earlier), "identity");
        assert_eq!(replayed, vec![1]);
        let inode = |path: std::path::PathBuf| {
            let metadata = fs::metadata(path).unwrap();
            (metadata.dev(), metadata.ino())
        };
        assert_eq!(
            inode(earlier_directory.path().join("bug-1-timeline.json")),
            inode(directory.path().join("bug-1-timeline.json"))
        );
        drop(earlier_directory);
        let witness = bugs[0].witness(directory.path()).unwrap().unwrap();
        assert_eq!(witness.console_through(0), "boot\n");
        assert!(bugs[0].replay.as_ref().unwrap().timeline.is_empty());
        assert!(!serde_json::to_string(&bugs).unwrap().contains("boot"));
    }

    #[test]
    fn a_carried_finding_whose_earlier_timeline_is_unusable_is_replayed_again() {
        let (earlier_directory, earlier) =
            earlier_run(|_| Ok(replay_summary(true, FaultStop::Crash, &[])));
        let path = earlier_directory.path().join("bug-1-timeline.json");
        fs::write(&path, b"[]").unwrap();
        assert_eq!(resumed_run(Some(&earlier), "identity").1, vec![0, 1]);
        fs::remove_file(&path).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (bugs, replayed) = resumed_into(directory.path(), Some(&earlier), "identity");
        assert_eq!(replayed, vec![0, 1]);
        assert_eq!(
            bugs[0]
                .witness(directory.path())
                .unwrap()
                .unwrap()
                .console_through(0),
            "boot\n"
        );
    }

    #[test]
    fn a_finding_timeline_is_refused_when_missing_changed_or_outside_the_run() {
        let (directory, earlier) = earlier_run(|_| Ok(replay_summary(true, FaultStop::Crash, &[])));
        let bug = &earlier.report.bugs[0];
        let path = directory.path().join("bug-1-timeline.json");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"[]").unwrap();
        let changed = bug.witness(directory.path()).unwrap_err().to_string();
        assert!(
            changed.contains("bug-1-timeline.json") && changed.contains("differs"),
            "{changed}"
        );
        fs::remove_file(&path).unwrap();
        let missing = bug.witness(directory.path()).unwrap_err().to_string();
        assert!(
            missing.contains("bug-1-timeline.json") && missing.contains("cannot be read"),
            "{missing}"
        );
        fs::write(&path, original).unwrap();
        assert!(bug.witness(directory.path()).unwrap().is_some());
        let mut escaped = bug.clone();
        escaped.timeline.as_mut().unwrap().file = "../bug-1-timeline.json".to_owned();
        assert!(
            escaped
                .witness(directory.path())
                .unwrap_err()
                .to_string()
                .contains("plain file name")
        );
        let mut unlisted = bug.clone();
        unlisted.timeline = None;
        assert!(unlisted.witness(directory.path()).is_err());
    }

    #[test]
    fn an_inherited_finding_that_replayed_without_confirming_stays_unconfirmed() {
        let (_earlier, earlier) =
            earlier_run(|_| Ok(replay_summary(false, FaultStop::Deadline, &[])));
        assert!(!earlier.report.bugs[0].confirmed);
        assert!(earlier.report.bugs[0].replay.is_some());
        let (bugs, replayed) = resumed_run(Some(&earlier), "identity");
        assert_eq!(replayed, vec![1]);
        assert_eq!(bugs[0], earlier.report.bugs[0]);
        assert!(!bugs[0].confirmed);
    }

    #[test]
    fn an_inherited_finding_whose_replay_failed_is_replayed_again() {
        let (_earlier, earlier) = earlier_run(|_| Err("worker killed".into()));
        assert!(!earlier.report.bugs[0].confirmed);
        assert!(earlier.report.bugs[0].replay.is_none());
        assert!(earlier.report.bugs[0].timeline.is_none());
        let (bugs, replayed) = resumed_run(Some(&earlier), "identity");
        assert_eq!(replayed, vec![0, 1]);
        assert!(bugs[0].confirmed);
    }

    #[test]
    fn an_inherited_replay_is_used_only_for_the_same_finding_and_runtime() {
        let (_earlier, earlier) = earlier_run(|_| Ok(replay_summary(true, FaultStop::Crash, &[])));
        assert_eq!(resumed_run(None, "identity").1, vec![0, 1]);
        assert_eq!(resumed_run(Some(&earlier), "other").1, vec![0, 1]);
        let mut moved = earlier.clone();
        moved.report.bugs[0].execution = 5;
        assert_eq!(resumed_run(Some(&moved), "identity").1, vec![0, 1]);
        let mut edited = earlier.clone();
        edited.report.bugs[0].actions[0] =
            FaultOperation::Kill(2, std::num::NonZeroU16::new(50).unwrap()).into();
        assert_eq!(resumed_run(Some(&edited), "identity").1, vec![0, 1]);
        let mut inconsistent = earlier;
        inconsistent.report.bugs[0].confirmed = false;
        assert_eq!(resumed_run(Some(&inconsistent), "identity").1, vec![0, 1]);
    }

    #[test]
    fn a_report_pins_every_artifact_and_round_trips_through_json() {
        let artifacts = Artifacts {
            kernel: b"kernel".to_vec(),
            initramfs: b"initramfs".to_vec(),
        };
        let report = Report::new("search", &artifacts, "identity".to_owned(), &options(), 2);
        assert_eq!((report.package.as_str(), report.workers), (PACKAGE, 2));
        assert_eq!(report.kernel_sha256, sha256_hex(b"kernel"));
        assert_eq!(report.image_sha256, sha256_hex(b"initramfs"));
        assert_eq!(report.first_bug_execution, None);
        let text = serde_json::to_string(&report).expect("serialize");
        assert!(text.contains("\"first_bug_execution\":null"));
        let decoded: Report = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(decoded, report);
    }

    #[test]
    fn a_report_is_written_into_the_output_directory() {
        let directory = tempfile::tempdir().expect("temp dir");
        let artifacts = Artifacts {
            kernel: Vec::new(),
            initramfs: Vec::new(),
        };
        let report = Report::new("replay", &artifacts, String::new(), &options(), 1);
        report.write(directory.path()).expect("write");
        let text = std::fs::read_to_string(directory.path().join("report.json")).expect("read");
        assert_eq!(
            serde_json::from_str::<Report>(&text).expect("decode"),
            report
        );
    }

    #[test]
    fn a_replay_report_serializes_the_engine_digest_without_hashing_it_again() {
        let state_digest = [
            0x14, 0xbc, 0xef, 0x45, 0x9b, 0x6a, 0x75, 0x95, 0x9b, 0x50, 0x36, 0x70, 0x94, 0xbf,
            0x7f, 0x48, 0x2b, 0x55, 0xd5, 0x34, 0xbd, 0xb7, 0x94, 0xfd, 0x79, 0x0f, 0x37, 0xab,
            0x70, 0xcc, 0x5c, 0x96,
        ];
        let observation = FaultObservations {
            event_kill_fires: 2,
            event_park_fires: 3,
            check: Some(crate::target::CheckEvidence {
                run: 3,
                points: ids(&[7, 11]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let summary = ReplaySummary::from_observation(&observation, Some(state_digest), 1, 1);
        assert_eq!(summary.check, observation.check);
        assert_eq!((summary.event_kill_fires, summary.event_park_fires), (2, 3));
        assert_eq!((summary.settle_actions, summary.settle_ticks), (0, 0));
        let artifacts = Artifacts {
            kernel: Vec::new(),
            initramfs: Vec::new(),
        };
        let mut report = Report::new("replay", &artifacts, String::new(), &options(), 1);
        report.replays.push(summary);

        let expected = "14bcef459b6a75959b50367094bf7f482b55d534bdb794fd790f37ab70cc5c96";
        assert_eq!(report.replays[0].state_hash, expected);
        assert_eq!(
            report.replays[0].state_hash_encoding,
            StateHashEncoding::EnginePageDigest
        );
        assert_ne!(report.replays[0].state_hash, sha256_hex(&state_digest));

        let directory = tempfile::tempdir().expect("temp dir");
        report.write(directory.path()).expect("write");
        let text = std::fs::read_to_string(directory.path().join("report.json")).expect("read");
        let decoded: Report = serde_json::from_str(&text).expect("decode");
        assert_eq!(decoded.replays[0].state_hash, expected);
        assert_eq!(
            decoded.replays[0].state_hash_encoding,
            StateHashEncoding::EnginePageDigest
        );
    }

    #[test]
    fn a_legacy_replay_report_without_encoding_marker_stays_legacy() {
        let artifacts = Artifacts {
            kernel: Vec::new(),
            initramfs: Vec::new(),
        };
        let mut report = Report::new("replay", &artifacts, String::new(), &options(), 1);
        report.bugs.push(bug_summary(1, false));
        report
            .replays
            .push(replay_summary(false, FaultStop::Deadline, &[]));
        let legacy_hash = "4218d5589ba8e154820f48e72ff2e82ddd26078f11b6c09da4d3b6e4bce7a079";
        report.bugs[0].state_hash = legacy_hash.to_owned();
        report.replays[0].state_hash = legacy_hash.to_owned();
        let mut value = serde_json::to_value(&report).expect("serialize");
        value["bugs"][0]
            .as_object_mut()
            .expect("bug object")
            .remove("state_hash_encoding");
        value["replays"][0]
            .as_object_mut()
            .expect("replay object")
            .remove("state_hash_encoding");

        let decoded: Report = serde_json::from_value(value).expect("decode legacy report");
        assert_eq!(decoded.bugs[0].state_hash, legacy_hash);
        assert_eq!(
            decoded.bugs[0].state_hash_encoding,
            StateHashEncoding::LegacySha256OfDigest
        );
        assert_eq!(decoded.replays[0].state_hash, legacy_hash);
        assert_eq!(
            decoded.replays[0].state_hash_encoding,
            StateHashEncoding::LegacySha256OfDigest
        );
    }
}
