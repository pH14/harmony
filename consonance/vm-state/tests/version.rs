// SPDX-License-Identifier: AGPL-3.0-or-later

mod common;

use common::fully_populated;
use vm_state::{VM_STATE_VERSION, VmState, VmStateError};

#[test]
fn future_version_is_rejected() {
    let mut blob = fully_populated().encode().unwrap();
    let future = VM_STATE_VERSION + 1;
    blob[4..6].copy_from_slice(&future.to_le_bytes());
    assert_eq!(
        VmState::decode(&blob),
        Err(VmStateError::UnsupportedVersion(future))
    );
}

#[test]
fn current_version_round_trips() {
    let state = fully_populated();
    let blob = state.encode().unwrap();
    assert_eq!(
        u16::from_le_bytes(blob[4..6].try_into().unwrap()),
        VM_STATE_VERSION
    );
    assert_eq!(VmState::decode(&blob), Ok(state));
}
