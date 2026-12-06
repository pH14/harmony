#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Run cargo-mutants and retry only when the run itself failed. A surviving or
# timed-out mutant is a real result and must not be retried away.
# MUTANTS_MEMORY_MAX runs cargo-mutants in its own systemd scope with that
# memory limit, so a mutant that allocates without bound is killed inside the
# scope instead of exhausting the runner and losing the whole shard.
set -uo pipefail

if [[ $# -lt 1 ]]; then
    printf 'usage: run-mutants.sh <output-directory> [cargo-mutants arguments...]\n' >&2
    exit 2
fi

output=$1
shift
mkdir -p "${output}"

bounded=()
if [[ -n ${MUTANTS_MEMORY_MAX:-} ]]; then
    bounded=(sudo --preserve-env systemd-run --scope --quiet -p "MemoryMax=${MUTANTS_MEMORY_MAX}" -p MemorySwapMax=0 -p OOMPolicy=continue
        --uid="$(id -u)" --gid="$(id -g)" env "PATH=${PATH}" "HOME=${HOME}")
fi

for attempt in 1 2; do
    ${bounded[@]+"${bounded[@]}"} cargo mutants --output "${output}" "$@"
    rc=$?
    if [[ ${rc} -eq 0 ]]; then
        exit 0
    fi
    if [[ ${rc} -eq 2 || ${rc} -eq 3 ]]; then
        printf '::error::cargo-mutants reported surviving or timed-out mutants (exit %s)\n' "${rc}"
        exit "${rc}"
    fi
    printf '::warning::cargo-mutants could not complete (exit %s), attempt %s of 2\n' "${rc}" "${attempt}"
    sleep 15
done

printf '::error::cargo-mutants could not complete after two attempts (exit %s)\n' "${rc}"
exit "${rc}"
