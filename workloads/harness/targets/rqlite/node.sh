#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
set -eu

name=${1:?missing node name}
http_port=${2:?missing HTTP port}
raft_port=${3:?missing Raft port}
nodes=${4:-3}
case "${nodes}" in
  1|3) ;;
  *) echo "bad node count ${nodes}: want 1 or 3" >&2; exit 2 ;;
esac
index=${name#n}
address="10.77.0.${index}"
joins='10.77.0.1:4002,10.77.0.2:4004,10.77.0.3:4006'

set --
while read -r flag value; do
  set -- "$@" "${flag}" "${value}"
done </opt/harmony/rqlited-flags

# A lone node bootstraps itself, and naming peers would make it wait for them.
cluster=""
if [ "${nodes}" -gt 1 ]; then
  cluster="-bootstrap-expect ${nodes} -join ${joins}"
fi

exec /opt/harmony/harness-net exec "${index}" -- /opt/rqlite/rqlited "$@" \
  -node-id "${name}" \
  -http-addr "${address}:${http_port}" \
  -raft-addr "${address}:${raft_port}" \
  ${cluster} \
  "/tmp/rqlite/${name}" \
  >>"/tmp/rqlite/${name}.log" 2>&1
