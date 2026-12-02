#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
set -euo pipefail

if (( $# != 4 )); then
    echo 'usage: run.sh HARMONY KERNEL INITRAMFS OUTPUT_DIR' >&2
    exit 2
fi
harmony=$(realpath -- "$1")
kernel=$(realpath -- "$2")
initramfs=$(realpath -- "$3")
out=$(realpath -m -- "$4")
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../.." && pwd)
tool=${HARMONY_CONTAINER_TOOL:-podman}
tag=localhost/harmony-disk-fail-once
runtime=()
case "$(uname -m)" in
    x86_64) platform=linux/amd64 ;;
    aarch64)
        platform=linux/arm64
        runtime_tag=$(HARMONY_CONTAINER_TOOL="$tool" "$repo/workloads/languages/build-runtime.sh")
        runtime=(--build-arg "HARMONY_RUNTIME_IMAGE=$runtime_tag")
        ;;
    *) echo "unsupported host architecture: $(uname -m)" >&2; exit 2 ;;
esac

mkdir -p "$out"
"$tool" build --pull=never --network=none --format docker --platform="$platform" "${runtime[@]}" \
    --file "$here/Dockerfile" --tag "$tag" "$repo"
rm -f "$out/image.oci"
"$tool" save --format oci-archive --output "$out/image.oci" "$tag"

cat >"$out/harmony.toml" <<EOF
[runner]
backend = "kvm"
[runner.options]
kernel = "$kernel"
base_initramfs = "$initramfs"
ram_mib = 1024
[workload]
package = "faults"
EOF

for input in write flush commit then-power-loss; do
    rm -rf "${out:?}/$input"
    "$harmony" debug run "$out/image.oci" --config "$out/harmony.toml" --seed 1 \
        --actions "$here/$input.json" --repeat 2 --out "$out/$input"
done
python3 "$here/check.py" "$out"
