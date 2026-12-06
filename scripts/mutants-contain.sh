#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Contain cargo-mutants and the tests it runs (docs/WORKFLOWS.md, Mutation
# testing). `mutants-contain.sh --scope MEMORY ARGS...` runs cargo-mutants in a
# systemd scope with that memory limit and names this script as its cargo.
# cargo-mutants then calls this script for every build and test, and each call
# runs the real cargo, MUTANTS_CARGO, in a PID namespace of its own with its
# own /proc, under scripts/mutants_init.py as process 1. A mutant that signals
# every process it can see kills only that cargo run, never cargo-mutants or
# the runner agent, and the namespace's end kills and reaps whatever it left.
# sudo and the setuid loader drop variables such as TMPDIR and reset USER, so
# both steps pass the whole exported environment again after dropping back to
# the invoking user.
set -euo pipefail

scripts=$(cd "$(dirname "$0")" && pwd)

as_invoker() {
    local environment=() name user
    while IFS= read -r name; do
        environment+=("${name}=${!name}")
    done < <(compgen -e)
    user=$(id -un)
    environment+=("USER=${user}" "LOGNAME=${user}")
    local privileged=()
    if [[ $(id -u) -ne 0 ]]; then
        privileged=(sudo)
    fi
    local command=()
    while [[ $1 != -- ]]; do
        command+=("$1")
        shift
    done
    shift
    exec ${privileged[@]+"${privileged[@]}"} "${command[@]}" \
        setpriv --reuid="$(id -u)" --regid="$(id -g)" --init-groups env -i "${environment[@]}" "$@"
}

if [[ ${1:-} == --scope ]]; then
    memory=$2
    shift 2
    MUTANTS_CARGO=$(command -v cargo)
    CARGO=${scripts}/mutants-contain.sh
    export MUTANTS_CARGO CARGO
    as_invoker systemd-run --scope --quiet -p "MemoryMax=${memory}" -p MemorySwapMax=0 -p OOMPolicy=continue \
        -- cargo-mutants mutants "$@"
fi

as_invoker unshare --pid --fork --kill-child --mount-proc \
    -- python3 "${scripts}/mutants_init.py" "${MUTANTS_CARGO:?}" "$@"
