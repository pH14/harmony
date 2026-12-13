// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod bundle;
pub mod disk;
pub mod evidence;
pub mod kernel_log;
pub mod memory;
pub mod page;
pub mod process;
pub mod reconcile;
pub mod recovery;
pub mod regs;
pub mod role;
pub mod supervise;

pub use bundle::{Bundle, BundleError, HookSpec, NodeSpec, parse_bundle};
pub use evidence::CheckEvidence;
pub use reconcile::{
    ActiveWindows, ClockShift, CutWindow, EventKillWindow, EventPark, HookWindow, NodeActions,
    StallWindow, Standing,
};
pub use recovery::{RecoveryError, RecoveryReadiness};
pub use supervise::{Action, Counters, ProcessSupervisor, RemountCheck, Supervisor};

pub const TICK_NANOS: u64 = 10_000_000;
pub const READY_TICKS: u32 = 6_000;
pub const ANTITHESIS_OUTPUT_DIR: &str = "/run/antithesis";
pub const CHECK_NODES_PATH: &str = "/tmp/harmony-check-nodes";

#[cfg(target_os = "linux")]
pub mod debug;

#[cfg(target_os = "linux")]
pub mod blockdev;
