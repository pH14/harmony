#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Run one cargo-mutants shard and compare its survivors with the committed
# baseline of known survivors (scripts/mutants_baseline.py). A shard fails
# when it has a survivor the baseline does not list. Retry only when the run
# itself failed: a surviving or timed-out mutant is a real result and must not
# be retried away. MUTANTS_RECORD=1 records survivors without failing on them.
# MUTANTS_CONTAIN_MEMORY runs cargo-mutants as the first process of its own PID
# namespace, with its own /proc, inside a systemd scope with that memory limit.
# A mutant that signals every process it can see, or allocates without bound,
# then kills only its own tests instead of the runner agent, which would lose
# the shard and its logs. The first process of a PID namespace is immune to
# signals from inside it, so cargo-mutants survives and records the killed
# test run as a failure, which is not a survivor.
set -uo pipefail

if [[ $# -lt 2 ]]; then
    printf 'usage: run-mutants.sh <family> <output-directory> [cargo-mutants arguments...]\n' >&2
    exit 2
fi

family=$1
output=$2
shift 2
mkdir -p "${output}"

shard=0/1
arguments=("$@")
for ((i = 0; i < ${#arguments[@]}; i++)); do
    case ${arguments[i]} in
        --shard) shard=${arguments[i + 1]:-} ;;
        --shard=*) shard=${arguments[i]#--shard=} ;;
    esac
done

record=()
if [[ ${MUTANTS_RECORD:-0} == 1 ]]; then
    record=(--record)
fi

mutants=(cargo mutants)
if [[ -n ${MUTANTS_CONTAIN_MEMORY:-} ]]; then
    mutants=(sudo --preserve-env systemd-run --scope --quiet -p "MemoryMax=${MUTANTS_CONTAIN_MEMORY}"
        -p MemorySwapMax=0 -p OOMPolicy=continue unshare --pid --fork --mount-proc
        setpriv --reuid="$(id -u)" --regid="$(id -g)" --init-groups
        env "PATH=${PATH}" "HOME=${HOME}" cargo-mutants mutants)
fi

for attempt in 1 2; do
    "${mutants[@]}" --output "${output}" "$@"
    rc=$?
    if [[ ${rc} -eq 0 || ${rc} -eq 2 || ${rc} -eq 3 ]]; then
        exec python3 "$(dirname "$0")/mutants_baseline.py" shard --family "${family}" \
            --shard "${shard}" --mutants-out "${output}/mutants.out" --out "${output}" ${record[@]+"${record[@]}"}
    fi
    printf '::warning::cargo-mutants could not complete (exit %s), attempt %s of 2\n' "${rc}" "${attempt}"
    sleep 15
done

printf '::error::cargo-mutants could not complete after two attempts (exit %s)\n' "${rc}"
exit "${rc}"
