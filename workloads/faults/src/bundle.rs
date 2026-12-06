// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

pub const VOCABULARY_FORMAT: &str = "faultlab_bundle_v12";
pub const MAX_NODES: u16 = 64;
pub const CHECKSUMMED: &str = "checksummed";
pub const HOOKS_REPLACE_WAITS: &str = "hooks_replace_waits";
pub const HOLD_HOOKS: &str = "hold_hooks";
pub const UNTRIED_FIRST_NODES: &str = "untried_first_nodes";
pub const ROLE_PAUSES: &str = "role_pauses";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    Kill,
    KillAll,
    Pause,
    Restart,
    Hook,
    PowerLoss,
    PowerLossAll,
    DiskError,
    DiskStall,
    DiskCorrupt,
    DiskFailOnce,
    EventKill,
    EventPark,
    Clock,
    ClockAll,
}

impl FaultKind {
    pub const ALL: [Self; 15] = [
        Self::Kill,
        Self::KillAll,
        Self::Pause,
        Self::Restart,
        Self::Hook,
        Self::PowerLoss,
        Self::PowerLossAll,
        Self::DiskError,
        Self::DiskStall,
        Self::DiskCorrupt,
        Self::DiskFailOnce,
        Self::EventKill,
        Self::EventPark,
        Self::Clock,
        Self::ClockAll,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Kill => "kill",
            Self::KillAll => "kill_all",
            Self::Pause => "pause",
            Self::Restart => "restart",
            Self::Hook => "hook",
            Self::PowerLoss => "power_loss",
            Self::PowerLossAll => "power_loss_all",
            Self::DiskError => "disk_error",
            Self::DiskStall => "disk_stall",
            Self::DiskCorrupt => "disk_corrupt",
            Self::DiskFailOnce => "disk_fail_once",
            Self::EventKill => "event_kill",
            Self::EventPark => "event_park",
            Self::Clock => "clock",
            Self::ClockAll => "clock_all",
        }
    }

    pub fn from_name(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or_else(|| {
                format!(
                    "unknown fault kind {name:?}; expected one of {}",
                    Self::ALL.map(Self::name).join(", ")
                )
            })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FaultVocabulary {
    nodes: u16,
    hooks: Vec<u32>,
    #[serde(default)]
    disks: Vec<u16>,
    #[serde(default)]
    checksummed: Vec<u16>,
    instrumented_events: bool,
    clock_faults: bool,
    #[serde(default)]
    excluded: Vec<FaultKind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hooks_replace_waits: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hold_hooks: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    untried_first_nodes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    role_pauses: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume_park: Option<Vec<u64>>,
}

impl FaultVocabulary {
    pub fn new(nodes: u16, hooks: Vec<u32>) -> Result<Self, String> {
        if nodes == 0 {
            return Err("a fault bundle must declare at least one node".to_owned());
        }
        if nodes > MAX_NODES {
            return Err(format!(
                "a fault bundle declares {nodes} nodes; the platform supervisor supervises at most {MAX_NODES}"
            ));
        }
        let mut sorted = hooks.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != hooks.len() {
            return Err("a fault bundle declares a duplicate hook id".to_owned());
        }
        Ok(Self {
            nodes,
            hooks: sorted,
            disks: Vec::new(),
            checksummed: Vec::new(),
            instrumented_events: false,
            clock_faults: false,
            excluded: Vec::new(),
            hooks_replace_waits: false,
            hold_hooks: false,
            untried_first_nodes: false,
            role_pauses: false,
            resume_park: None,
        })
    }

    pub fn with_disks(mut self, disks: Vec<u16>) -> Result<Self, String> {
        let mut sorted = disks.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != disks.len() {
            return Err("a fault bundle declares two disks for one node".to_owned());
        }
        if sorted.last().is_some_and(|&node| node >= self.nodes) {
            return Err("a fault bundle declares a disk for an undeclared node".to_owned());
        }
        self.disks = sorted;
        Ok(self)
    }

    pub fn with_checksummed(mut self, checksummed: Vec<u16>) -> Result<Self, String> {
        let mut sorted = checksummed.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != checksummed.len() {
            return Err("a fault bundle marks one disk checksummed twice".to_owned());
        }
        if sorted.iter().any(|node| !self.disks.contains(node)) {
            return Err("a fault bundle marks a node without a disk checksummed".to_owned());
        }
        self.checksummed = sorted;
        Ok(self)
    }

    #[must_use]
    pub fn excluding(mut self, kinds: &[FaultKind]) -> Self {
        self.excluded.extend_from_slice(kinds);
        self.excluded.sort_unstable();
        self.excluded.dedup();
        self
    }

    pub fn with_resume_park(mut self, sites: Option<Vec<u64>>) -> Result<Self, String> {
        let Some(mut sites) = sites else {
            self.resume_park = None;
            return Ok(self);
        };
        if !self.instrumented_events {
            return Err(
                "resume_park needs an image whose nodes run the instrumented event runtime"
                    .to_owned(),
            );
        }
        if !self.draws(FaultKind::Pause) {
            return Err("resume_park parks after a pause, and pause is excluded".to_owned());
        }
        if sites.contains(&u64::MAX) {
            return Err("a resume_park site must be below u64::MAX".to_owned());
        }
        sites.sort_unstable();
        sites.dedup();
        self.resume_park = Some(sites);
        Ok(self)
    }

    #[must_use]
    pub fn with_hooks_replace_waits(mut self, enabled: bool) -> Self {
        self.hooks_replace_waits = enabled;
        self
    }

    #[must_use]
    pub fn with_hold_hooks(mut self, enabled: bool) -> Self {
        self.hold_hooks = enabled;
        self
    }

    #[must_use]
    pub fn with_untried_first_nodes(mut self, enabled: bool) -> Self {
        self.untried_first_nodes = enabled;
        self
    }

    #[must_use]
    pub fn with_role_pauses(mut self, enabled: bool) -> Self {
        self.role_pauses = enabled;
        self
    }

    #[must_use]
    pub(crate) fn with_instrumented_events(mut self, enabled: bool) -> Self {
        self.instrumented_events = enabled;
        self
    }

    #[must_use]
    pub fn with_clock_faults(mut self, enabled: bool) -> Self {
        self.clock_faults = enabled;
        self
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut nodes = 0_u16;
        let mut names = Vec::new();
        let mut disk_names = Vec::new();
        let mut log_names = Vec::new();
        let mut hooks = Vec::new();
        let mut heal = None;
        let mut lifecycle = std::collections::BTreeSet::new();
        let mut park_page = false;
        let mut role = false;
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let keyword = fields.next().unwrap_or_default();
            let line_number = number.saturating_add(1);
            match keyword {
                "node" => {
                    let Some(name) = fields.next() else {
                        return Err(format!("bundle line {line_number}: node has no name"));
                    };
                    names.push(name.to_owned());
                    nodes = nodes
                        .checked_add(1)
                        .ok_or("a fault bundle declares more nodes than a node id holds")?;
                }
                "hook" => {
                    let id = fields
                        .next()
                        .ok_or_else(|| format!("bundle line {line_number}: hook has no id"))?;
                    hooks.push(id.parse::<u32>().map_err(|error| {
                        format!("bundle line {line_number}: hook id {id:?} is not a u32: {error}")
                    })?);
                }
                "heal" => {
                    let (Some(id), None) = (fields.next(), fields.next()) else {
                        return Err(format!("bundle line {line_number}: heal needs one hook id"));
                    };
                    let id = id.parse::<u32>().map_err(|error| {
                        format!("bundle line {line_number}: heal id {id:?} is not a u32: {error}")
                    })?;
                    if heal.replace((line_number, id)).is_some() {
                        return Err(format!("bundle line {line_number}: duplicate heal"));
                    }
                }
                "disk" => {
                    let (Some(node), Some(_path), Some(_size), flag, None) = (
                        fields.next(),
                        fields.next(),
                        fields.next(),
                        fields.next(),
                        fields.next(),
                    ) else {
                        return Err(format!(
                            "bundle line {line_number}: disk needs a node, a path, a size and an optional {CHECKSUMMED} flag"
                        ));
                    };
                    let checksummed = match flag {
                        None => false,
                        Some(CHECKSUMMED) => true,
                        Some(other) => {
                            return Err(format!(
                                "bundle line {line_number}: disk flag {other:?} is not {CHECKSUMMED:?}"
                            ));
                        }
                    };
                    disk_names.push((line_number, node.to_owned(), checksummed));
                }
                "log" => {
                    let (Some(node), Some(_path), None) =
                        (fields.next(), fields.next(), fields.next())
                    else {
                        return Err(format!(
                            "bundle line {line_number}: log needs a node and a path"
                        ));
                    };
                    log_names.push((line_number, node.to_owned()));
                }
                "park-page" => {
                    if fields.next().is_some() {
                        return Err(format!(
                            "bundle line {line_number}: park-page takes no words"
                        ));
                    }
                    if std::mem::replace(&mut park_page, true) {
                        return Err(format!("bundle line {line_number}: duplicate park-page"));
                    }
                }
                "role" => {
                    if fields.next().is_none() {
                        return Err(format!("bundle line {line_number}: role has no command"));
                    }
                    if std::mem::replace(&mut role, true) {
                        return Err(format!("bundle line {line_number}: duplicate role"));
                    }
                }
                "ready" | "setup" | "workload" | "check" => {
                    if fields.next().is_none() {
                        return Err(format!(
                            "bundle line {line_number}: {keyword} has no command"
                        ));
                    }
                    if !lifecycle.insert(keyword) {
                        return Err(format!("bundle line {line_number}: duplicate {keyword}"));
                    }
                }
                other => {
                    return Err(format!(
                        "bundle line {line_number}: unknown keyword {other:?}"
                    ));
                }
            }
        }
        let disks = disk_names
            .into_iter()
            .map(|(line_number, name, checksummed)| {
                names
                    .iter()
                    .position(|node| *node == name)
                    .and_then(|index| u16::try_from(index).ok())
                    .map(|node| (node, checksummed))
                    .ok_or_else(|| {
                        format!("bundle line {line_number}: disk names undeclared node {name:?}")
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((line_number, name)) = log_names
            .into_iter()
            .find(|(_, name)| !names.contains(name))
        {
            return Err(format!(
                "bundle line {line_number}: log names undeclared node {name:?}"
            ));
        }
        if let Some((line_number, id)) = heal
            && !hooks.contains(&id)
        {
            return Err(format!(
                "bundle line {line_number}: heal names undeclared hook {id}"
            ));
        }
        let checksummed = disks
            .iter()
            .filter(|(_, checksummed)| *checksummed)
            .map(|(node, _)| *node)
            .collect();
        Ok(Self::new(nodes, hooks)?
            .with_disks(disks.into_iter().map(|(node, _)| node).collect())?
            .with_checksummed(checksummed)?
            .with_role_pauses(role))
    }

    #[must_use]
    pub fn nodes(&self) -> u16 {
        self.nodes
    }

    #[must_use]
    pub fn hooks(&self) -> &[u32] {
        &self.hooks
    }

    #[must_use]
    pub fn disks(&self) -> &[u16] {
        &self.disks
    }

    #[must_use]
    pub fn checksummed(&self) -> &[u16] {
        &self.checksummed
    }

    #[must_use]
    pub fn instrumented_events(&self) -> bool {
        self.instrumented_events
    }

    #[must_use]
    pub fn clock_faults(&self) -> bool {
        self.clock_faults
    }

    #[must_use]
    pub fn excluded(&self) -> &[FaultKind] {
        &self.excluded
    }

    #[must_use]
    pub fn resume_park(&self) -> Option<&[u64]> {
        self.resume_park.as_deref()
    }

    #[must_use]
    pub fn draws(&self, kind: FaultKind) -> bool {
        !self.excluded.contains(&kind)
    }

    #[must_use]
    pub fn hooks_replace_waits(&self) -> bool {
        self.hooks_replace_waits
    }

    #[must_use]
    pub fn hold_hooks(&self) -> bool {
        self.hold_hooks
    }

    #[must_use]
    pub fn untried_first_nodes(&self) -> bool {
        self.untried_first_nodes
    }

    #[must_use]
    pub fn role_pauses(&self) -> bool {
        self.role_pauses
    }

    fn options(&self) -> Option<String> {
        let names = [
            (self.hooks_replace_waits, HOOKS_REPLACE_WAITS),
            (self.hold_hooks, HOLD_HOOKS),
            (self.untried_first_nodes, UNTRIED_FIRST_NODES),
            (self.role_pauses, ROLE_PAUSES),
        ]
        .into_iter()
        .filter_map(|(enabled, name)| enabled.then_some(name))
        .collect::<Vec<_>>();
        (!names.is_empty()).then(|| names.join(","))
    }

    #[must_use]
    pub fn identifier(&self) -> String {
        let hooks = self
            .hooks
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let list = |nodes: &[u16]| {
            nodes
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        let disks = list(&self.disks);
        let checksummed = list(&self.checksummed);
        let events = if self.instrumented_events {
            "antithesis"
        } else {
            "none"
        };
        let excluded = self
            .excluded
            .iter()
            .map(|kind| kind.name())
            .collect::<Vec<_>>()
            .join(",");
        let clock = if self.clock_faults {
            "time_namespace"
        } else {
            "none"
        };
        let resume_park = self
            .resume_park
            .as_ref()
            .map(|sites| {
                let sites = sites
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                format!(";resume_park={sites}")
            })
            .unwrap_or_default();
        let options = self
            .options()
            .map(|options| format!(";options={options}"))
            .unwrap_or_default();
        format!(
            "{VOCABULARY_FORMAT};nodes={};hooks={hooks};disks={disks};checksummed={checksummed};events={events};clock={clock};exclude={excluded}{options}{resume_park}",
            self.nodes,
        )
    }

    pub fn from_identifier(identifier: &str) -> Result<Self, String> {
        let mut fields = identifier.split(';');
        if fields.next() != Some(VOCABULARY_FORMAT) {
            return Err(format!(
                "fault vocabulary {identifier:?} is not {VOCABULARY_FORMAT}"
            ));
        }
        let nodes = fields
            .next()
            .and_then(|field| field.strip_prefix("nodes="))
            .ok_or("fault vocabulary has no node count")?
            .parse::<u16>()
            .map_err(|error| format!("fault vocabulary node count: {error}"))?;
        let hooks = fields
            .next()
            .and_then(|field| field.strip_prefix("hooks="))
            .ok_or("fault vocabulary has no hook list")?;
        let disks = fields
            .next()
            .and_then(|field| field.strip_prefix("disks="))
            .ok_or("fault vocabulary has no disk list")?;
        let checksummed = fields
            .next()
            .and_then(|field| field.strip_prefix("checksummed="))
            .ok_or("fault vocabulary has no checksummed disk list")?;
        let instrumented_events = match fields
            .next()
            .and_then(|field| field.strip_prefix("events="))
            .ok_or("fault vocabulary has no instrumented-event capability")?
        {
            "none" => false,
            "antithesis" => true,
            _ => return Err("fault vocabulary has an unknown event capability".to_owned()),
        };
        let clock_faults = match fields
            .next()
            .and_then(|field| field.strip_prefix("clock="))
            .ok_or("fault vocabulary has no clock capability")?
        {
            "none" => false,
            "time_namespace" => true,
            _ => return Err("fault vocabulary has an unknown clock capability".to_owned()),
        };
        let excluded = fields
            .next()
            .and_then(|field| field.strip_prefix("exclude="))
            .ok_or("fault vocabulary has no excluded fault list")?;
        let mut field = fields.next();
        let options = match field.and_then(|field| field.strip_prefix("options=")) {
            Some(options) => {
                field = fields.next();
                Some(options)
            }
            None => None,
        };
        let resume_park = field
            .map(|field| {
                let sites = field
                    .strip_prefix("resume_park=")
                    .ok_or("fault vocabulary has an unknown trailing field")?;
                if sites.is_empty() {
                    return Ok(Vec::new());
                }
                sites
                    .split(',')
                    .map(|site| {
                        site.parse::<u64>()
                            .map_err(|error| format!("fault vocabulary resume park site: {error}"))
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()?;
        if fields.next().is_some() {
            return Err("fault vocabulary has trailing fields".to_owned());
        }
        let (mut hooks_replace_waits, mut hold_hooks, mut untried_first_nodes, mut role_pauses) =
            (false, false, false, false);
        for name in options.into_iter().flat_map(|options| options.split(',')) {
            match name {
                HOOKS_REPLACE_WAITS => hooks_replace_waits = true,
                HOLD_HOOKS => hold_hooks = true,
                UNTRIED_FIRST_NODES => untried_first_nodes = true,
                ROLE_PAUSES => role_pauses = true,
                _ => return Err(format!("fault vocabulary has an unknown option {name:?}")),
            }
        }
        let hooks = if hooks.is_empty() {
            Vec::new()
        } else {
            hooks
                .split(',')
                .map(|id| {
                    id.parse::<u32>()
                        .map_err(|error| format!("fault vocabulary hook id: {error}"))
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let nodes_of = |list: &str| {
            if list.is_empty() {
                Ok(Vec::new())
            } else {
                list.split(',')
                    .map(|id| {
                        id.parse::<u16>()
                            .map_err(|error| format!("fault vocabulary disk node: {error}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            }
        };
        let excluded = if excluded.is_empty() {
            Vec::new()
        } else {
            excluded
                .split(',')
                .map(FaultKind::from_name)
                .collect::<Result<Vec<_>, _>>()?
        };
        let vocabulary = Self::new(nodes, hooks)?
            .with_disks(nodes_of(disks)?)?
            .with_checksummed(nodes_of(checksummed)?)?
            .with_instrumented_events(instrumented_events)
            .with_clock_faults(clock_faults)
            .excluding(&excluded)
            .with_hooks_replace_waits(hooks_replace_waits)
            .with_hold_hooks(hold_hooks)
            .with_untried_first_nodes(untried_first_nodes)
            .with_role_pauses(role_pauses)
            .with_resume_park(resume_park.clone())?;
        if vocabulary.excluded != excluded {
            return Err("fault vocabulary lists excluded fault kinds out of order".to_owned());
        }
        if vocabulary.options().as_deref() != options {
            return Err("fault vocabulary lists its options out of order or twice".to_owned());
        }
        if vocabulary.resume_park != resume_park {
            return Err("fault vocabulary lists resume park sites out of order".to_owned());
        }
        Ok(vocabulary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETCD: &str = "\
setup /bin/sh -c \"mkdir -p /tmp/etcd\"
node etcd /usr/bin/etcd --data-dir /tmp/etcd
hook 1 /hooks/put-batch
hook 2 /hooks/read-back
ready /usr/bin/etcdctl endpoint health
";

    const POSTGRES: &str = "\
# CREATE INDEX CONCURRENTLY workload
node postgres /usr/local/pgsql/bin/postgres -D /pgdata

hook 1 /hooks/churn
hook 2 /hooks/cic-round
hook 3 /hooks/amcheck
hook 4 /hooks/vacuum
ready /usr/local/pgsql/bin/pg_isready
";

    #[test]
    fn a_park_page_line_leaves_the_vocabulary_unchanged_and_is_declared_once() {
        let plain = FaultVocabulary::parse("node a /a\n").unwrap();
        assert_eq!(
            FaultVocabulary::parse("node a /a\npark-page\n").unwrap(),
            plain
        );
        for bad in [
            "node a /a\npark-page 1\n",
            "node a /a\npark-page\npark-page\n",
        ] {
            assert!(FaultVocabulary::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn workload_and_check_commands_are_lifecycle_not_search_actions() {
        let vocabulary =
            FaultVocabulary::parse("node a /a\nworkload /load\ncheck /check\n").unwrap();
        assert_eq!(vocabulary.nodes(), 1);
        assert!(vocabulary.hooks().is_empty());
        for extra in [
            "check",
            "workload",
            "check /one\ncheck /two",
            "workload /one\nworkload /two",
        ] {
            assert!(FaultVocabulary::parse(&format!("node a /a\n{extra}\n")).is_err());
        }
    }

    #[test]
    fn a_disk_line_gives_its_node_disk_faults() {
        let vocabulary = FaultVocabulary::parse(
            "node a /a\nnode b /b\ndisk b /data/b 64M\nnode c /c\ndisk a /data/a 16M\n",
        )
        .expect("parse");
        assert_eq!(vocabulary.nodes(), 3);
        assert_eq!(vocabulary.disks(), [0, 1]);
        let identifier = vocabulary.identifier();
        assert!(vocabulary.checksummed().is_empty());
        assert_eq!(
            identifier,
            "faultlab_bundle_v12;nodes=3;hooks=;disks=0,1;checksummed=;events=none;clock=none;exclude="
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&identifier).expect("resolve"),
            vocabulary
        );
        for bad in [
            "node a /a\ndisk z /data 16M\n",
            "node a /a\ndisk a /data\n",
            "node a /a\ndisk a /data 16M extra\n",
            "node a /a\ndisk a /data 16M checksummed extra\n",
            "node a /a\ndisk a /one 16M\ndisk a /two 16M\n",
        ] {
            assert!(FaultVocabulary::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_checksummed_flag_marks_only_its_own_disk() {
        let vocabulary = FaultVocabulary::parse(
            "node a /a\nnode b /b\nnode c /c\ndisk a /data 16M\ndisk c /data 64M checksummed\n",
        )
        .expect("parse");
        assert_eq!(vocabulary.disks(), [0, 2]);
        assert_eq!(vocabulary.checksummed(), [2]);
        let identifier = vocabulary.identifier();
        assert_eq!(
            identifier,
            "faultlab_bundle_v12;nodes=3;hooks=;disks=0,2;checksummed=2;events=none;clock=none;exclude="
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&identifier).expect("resolve"),
            vocabulary
        );
        assert!(
            FaultVocabulary::new(2, Vec::new())
                .and_then(|vocabulary| vocabulary.with_disks(vec![0]))
                .and_then(|vocabulary| vocabulary.with_checksummed(vec![1]))
                .is_err()
        );
    }

    #[test]
    fn excluded_fault_kinds_are_pinned_in_the_identifier() {
        let vocabulary = FaultVocabulary::parse(ETCD).expect("parse").excluding(&[
            FaultKind::Pause,
            FaultKind::Kill,
            FaultKind::Pause,
        ]);
        assert_eq!(vocabulary.excluded(), [FaultKind::Kill, FaultKind::Pause]);
        assert!(!vocabulary.draws(FaultKind::Kill));
        assert!(vocabulary.draws(FaultKind::Restart));
        let identifier = vocabulary.identifier();
        assert_eq!(
            identifier,
            "faultlab_bundle_v12;nodes=1;hooks=1,2;disks=;checksummed=;events=none;clock=none;exclude=kill,pause"
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&identifier).expect("resolve"),
            vocabulary
        );
        for kind in FaultKind::ALL {
            assert_eq!(FaultKind::from_name(kind.name()), Ok(kind));
            assert_eq!(
                serde_json::to_string(&kind).expect("serialize"),
                format!("\"{}\"", kind.name())
            );
        }
        assert!(FaultKind::from_name("wait").is_err());
    }

    #[test]
    fn a_role_line_aims_pauses_by_role_and_is_pinned_in_the_identifier() {
        let indexed = FaultVocabulary::parse("node a /a\nnode b /b\n").expect("parse");
        assert!(!indexed.role_pauses());
        let role = FaultVocabulary::parse("node a /a\nnode b /b\nrole /leader\n").expect("parse");
        assert!(role.role_pauses());
        assert_eq!(role.nodes(), 2);
        let identifier = role.identifier();
        assert!(identifier.ends_with(";options=role_pauses"), "{identifier}");
        assert_eq!(
            FaultVocabulary::from_identifier(&identifier).expect("resolve"),
            role
        );
        assert!(FaultVocabulary::parse("node a /a\nrole\n").is_err());
        assert!(FaultVocabulary::parse("node a /a\nrole /x\nrole /y\n").is_err());
    }

    #[test]
    fn hook_options_are_pinned_in_the_identifier_only_when_on() {
        let off = FaultVocabulary::parse(ETCD).expect("parse");
        let base = "faultlab_bundle_v12;nodes=1;hooks=1,2;disks=;checksummed=;events=none;clock=none;exclude=";
        assert_eq!(off.identifier(), base);
        assert_eq!(
            serde_json::to_value(&off).expect("serialize"),
            serde_json::json!({
                "nodes": 1,
                "hooks": [1, 2],
                "disks": [],
                "checksummed": [],
                "instrumented_events": false,
                "clock_faults": false,
                "excluded": [],
            })
        );
        for (waits, hold, options) in [
            (true, false, ";options=hooks_replace_waits"),
            (false, true, ";options=hold_hooks"),
            (true, true, ";options=hooks_replace_waits,hold_hooks"),
        ] {
            let vocabulary = off
                .clone()
                .with_hooks_replace_waits(waits)
                .with_hold_hooks(hold);
            assert_eq!(
                (vocabulary.hooks_replace_waits(), vocabulary.hold_hooks()),
                (waits, hold)
            );
            let identifier = vocabulary.identifier();
            assert_eq!(identifier, format!("{base}{options}"));
            assert_eq!(
                FaultVocabulary::from_identifier(&identifier).expect("resolve"),
                vocabulary
            );
            let json = serde_json::to_vec(&vocabulary).expect("serialize");
            assert_eq!(
                serde_json::from_slice::<FaultVocabulary>(&json).expect("deserialize"),
                vocabulary
            );
        }
        for bad in [
            ";options=",
            ";options=hold",
            ";options=hold_hooks,hooks_replace_waits",
            ";options=hold_hooks,hold_hooks",
            ";options=hold_hooks;options=hold_hooks",
            ";hold_hooks",
        ] {
            assert!(
                FaultVocabulary::from_identifier(&format!("{base}{bad}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn resume_park_sites_are_pinned_in_the_identifier_only_when_on() {
        let etcd = FaultVocabulary::parse(ETCD).expect("parse");
        assert!(etcd.clone().with_resume_park(Some(Vec::new())).is_err());
        let events = etcd.with_instrumented_events(true);
        assert!(
            events
                .clone()
                .excluding(&[FaultKind::Pause])
                .with_resume_park(Some(Vec::new()))
                .is_err()
        );
        let off = events.clone().with_resume_park(None).expect("off");
        assert_eq!(off, events);
        assert_eq!(off.resume_park(), None);
        assert!(!serde_json::to_string(&off).unwrap().contains("resume_park"));
        let anywhere = events
            .clone()
            .with_resume_park(Some(Vec::new()))
            .expect("on");
        let sited = events
            .clone()
            .with_resume_park(Some(vec![228_994, 7, 228_994]))
            .expect("on");
        assert_eq!(anywhere.resume_park(), Some(&[][..]));
        assert_eq!(sited.resume_park(), Some(&[7, 228_994][..]));
        assert_eq!(
            sited.identifier(),
            format!("{};resume_park=7,228994", events.identifier())
        );
        assert_eq!(
            anywhere.identifier(),
            format!("{};resume_park=", events.identifier())
        );
        for vocabulary in [&off, &anywhere, &sited] {
            assert_eq!(
                &FaultVocabulary::from_identifier(&vocabulary.identifier()).expect("resolve"),
                vocabulary
            );
            assert_eq!(
                &serde_json::from_str::<FaultVocabulary>(
                    &serde_json::to_string(vocabulary).unwrap()
                )
                .unwrap(),
                vocabulary
            );
        }
        assert!(
            FaultVocabulary::from_identifier(&format!(
                "{};resume_park=228994,7",
                events.identifier()
            ))
            .is_err()
        );
        assert!(
            FaultVocabulary::from_identifier(&format!("{};parks=1", events.identifier())).is_err()
        );
        let held = sited.clone().with_hold_hooks(true);
        assert_eq!(
            held.identifier(),
            format!(
                "{};options=hold_hooks;resume_park=7,228994",
                events.identifier()
            )
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&held.identifier()).expect("resolve"),
            held
        );
        assert!(
            FaultVocabulary::from_identifier(&format!(
                "{};resume_park=7;options=hold_hooks",
                events.identifier()
            ))
            .is_err()
        );
        assert!(events.with_resume_park(Some(vec![u64::MAX])).is_err());
    }

    #[test]
    fn log_lines_leave_the_alphabet_unchanged() {
        let plain = FaultVocabulary::parse("node a /a\nnode b /b\n").expect("parse");
        let logged =
            FaultVocabulary::parse("log b /tmp/b.log\nnode a /a\nnode b /b\n").expect("parse");
        assert_eq!(logged, plain);
        for bad in [
            "node a /a\nlog z /z.log\n",
            "node a /a\nlog a\n",
            "node a /a\nlog a /a.log extra\n",
        ] {
            assert!(FaultVocabulary::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_heal_line_leaves_the_alphabet_unchanged() {
        let plain = FaultVocabulary::parse("node a /a\nhook 4 /heal\n").expect("parse");
        let healed = FaultVocabulary::parse("node a /a\nhook 4 /heal\nheal 4\n").expect("parse");
        assert_eq!(healed, plain);
        for bad in [
            "node a /a\nhook 4 /heal\nheal 3\n",
            "node a /a\nhook 4 /heal\nheal\n",
            "node a /a\nhook 4 /heal\nheal 4 4\n",
            "node a /a\nhook 4 /heal\nheal 4\nheal 4\n",
        ] {
            assert!(FaultVocabulary::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_setup_line_declares_no_node_or_hook() {
        let vocabulary = FaultVocabulary::parse("setup /bin/prep\nnode a /a\n").expect("parse");
        assert_eq!(vocabulary.nodes(), 1);
        assert!(vocabulary.hooks().is_empty());
    }

    #[test]
    fn the_etcd_bundle_admits_one_node_and_two_hooks() {
        let vocabulary = FaultVocabulary::parse(ETCD).expect("parse");
        assert_eq!(vocabulary.nodes(), 1);
        assert_eq!(vocabulary.hooks(), [1, 2]);
    }

    #[test]
    fn the_postgres_bundle_admits_one_node_and_four_hooks() {
        let vocabulary = FaultVocabulary::parse(POSTGRES).expect("parse");
        assert_eq!(vocabulary.nodes(), 1);
        assert_eq!(vocabulary.hooks(), [1, 2, 3, 4]);
    }

    #[test]
    fn node_ids_follow_the_order_of_the_node_lines() {
        let vocabulary =
            FaultVocabulary::parse("node a /a\nhook 7 /h\nnode b /b\nnode c /c\nready /r\n")
                .expect("parse");
        assert_eq!(vocabulary.nodes(), 3, "ids 0, 1 and 2 are addressable");
        assert_eq!(vocabulary.hooks(), [7]);
    }

    #[test]
    fn a_bundle_past_the_supervisor_node_limit_is_refused() {
        let nodes = |count: u16| {
            (0..count)
                .map(|index| format!("node n{index} /bin/true\n"))
                .chain(std::iter::once("ready /bin/true\n".to_owned()))
                .collect::<String>()
        };
        assert_eq!(
            FaultVocabulary::parse(&nodes(MAX_NODES))
                .expect("the limit itself is accepted")
                .nodes(),
            MAX_NODES
        );
        assert!(FaultVocabulary::parse(&nodes(MAX_NODES + 1)).is_err());
        assert!(FaultVocabulary::new(MAX_NODES + 1, Vec::new()).is_err());
    }

    #[test]
    fn a_bundle_with_no_node_is_refused() {
        assert!(FaultVocabulary::parse("hook 1 /h\nready /r\n").is_err());
        assert!(FaultVocabulary::parse("").is_err());
    }

    #[test]
    fn a_malformed_bundle_is_loud_rather_than_silently_narrowing_the_alphabet() {
        assert!(FaultVocabulary::parse("node a /a\nhook x /h\n").is_err());
        assert!(FaultVocabulary::parse("node a /a\nhook\n").is_err());
        assert!(FaultVocabulary::parse("node\n").is_err());
        assert!(FaultVocabulary::parse("node a /a\nservice s /s\n").is_err());
        assert!(FaultVocabulary::new(1, vec![1, 1]).is_err());
    }

    #[test]
    fn the_identifier_pins_the_alphabet_and_round_trips() {
        for text in [ETCD, POSTGRES] {
            let vocabulary = FaultVocabulary::parse(text).expect("parse");
            let identifier = vocabulary.identifier();
            assert_eq!(
                FaultVocabulary::from_identifier(&identifier).expect("resolve"),
                vocabulary
            );
        }
        let etcd = FaultVocabulary::parse(ETCD).expect("parse");
        let postgres = FaultVocabulary::parse(POSTGRES).expect("parse");
        assert_ne!(
            etcd.identifier(),
            postgres.identifier(),
            "two workloads never record the same alphabet"
        );
        assert_eq!(
            etcd.identifier(),
            "faultlab_bundle_v12;nodes=1;hooks=1,2;disks=;checksummed=;events=none;clock=none;exclude="
        );
        assert_ne!(
            etcd.identifier(),
            etcd.clone().with_instrumented_events(true).identifier()
        );
        let clocked = etcd.clone().with_clock_faults(true);
        assert_eq!(
            clocked.identifier(),
            "faultlab_bundle_v12;nodes=1;hooks=1,2;disks=;checksummed=;events=none;clock=time_namespace;exclude="
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&clocked.identifier()).expect("resolve"),
            clocked
        );
        let both = clocked.with_disks(vec![0]).expect("disks");
        assert_eq!(
            both.identifier(),
            "faultlab_bundle_v12;nodes=1;hooks=1,2;disks=0;checksummed=;events=none;clock=time_namespace;exclude="
        );
        assert_eq!(
            FaultVocabulary::from_identifier(&both.identifier()).expect("resolve"),
            both
        );
    }

    #[test]
    fn an_unrecognized_identifier_is_refused() {
        for identifier in [
            "faultlab_bundle_v0;nodes=1;hooks=1",
            "faultlab_bundle_v1;nodes=1;hooks=1",
            "faultlab_bundle_v2;nodes=1",
            "faultlab_bundle_v5;nodes=1;hooks=1;events=none;interrupts=enabled",
            "faultlab_bundle_v7;nodes=1;hooks=1;events=none",
            "faultlab_bundle_v8;nodes=1;hooks=1;disks=;events=none",
            "faultlab_bundle_v8;nodes=1;hooks=1;events=none;clock=none",
            "faultlab_bundle_v9;nodes=1;hooks=1;disks=;events=none",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;events=none",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;events=none;clock=none",
            "faultlab_bundle_v12;nodes=0;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=x;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=other;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=none;clock=other;exclude=",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=;extra=2",
            "faultlab_bundle_v12;nodes=1;hooks=one;disks=;checksummed=;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=1;checksummed=;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=2;hooks=1;disks=0,0;checksummed=;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=2;hooks=1;disks=0;checksummed=1;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=2;hooks=1;disks=0;checksummed=0,0;events=none;clock=none;exclude=",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=wait",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=kill,kill",
            "faultlab_bundle_v12;nodes=1;hooks=1;disks=;checksummed=;events=none;clock=none;exclude=pause,kill",
        ] {
            assert!(
                FaultVocabulary::from_identifier(identifier).is_err(),
                "{identifier} must be refused"
            );
        }
        let no_hooks = FaultVocabulary::from_identifier(
            "faultlab_bundle_v12;nodes=2;hooks=;disks=;checksummed=;events=antithesis;clock=none;exclude=",
        )
        .expect("resolve");
        assert_eq!(no_hooks.nodes(), 2);
        assert!(no_hooks.hooks().is_empty());
        assert!(no_hooks.instrumented_events());
    }
}
