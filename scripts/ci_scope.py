#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Select bounded workload checks and API checks from changed repository paths.

Each name is one registered job's change-selection kind; `ci_contract.SCOPE_KINDS`
maps it to the workflows that use it.
"""

import fnmatch
import sys


SCENARIOS = (
    "dissonance_stb",
    "harmony_oci",
    "harmony_languages",
    "harmony_harness",
    "harmony_faults",
    "consonance_platform",
    "consonance_kvm",
)
GLOBAL = (
    "Cargo.toml", "Cargo.lock", "**/Cargo.toml", "**/Cargo.lock",
    "rust-toolchain*", "flake.nix", "flake.lock", ".cargo/**",
    ".github/workflows/dissonance-workloads-nes-checks.yml",
    ".github/workflows/harmony-workloads-oci-checks.yml",
    ".github/workflows/consonance-checks.yml",
    ".github/actions/platform-runtime/**",
    ".github/workflows/harmony-workloads-languages-checks.yml",
    "scripts/ci_scope.py", "scripts/test_ci_scope.py",
    "scripts/ci_contract.py", "scripts/test_ci_contract.py",
    ".github/actions/ci-scope/**", "scripts/ci-job-scope.py", "scripts/test_ci_job_scope.py",
)


def selected(paths):
    result = dict.fromkeys(SCENARIOS, False)
    for path in paths:
        path = path.strip()
        if not path or path.endswith(".md"):
            continue
        if any(fnmatch.fnmatchcase(path, pattern) for pattern in GLOBAL):
            return dict.fromkeys(result, True)
        if path in ("scripts/qualify-packaged-host.py", "scripts/test_ci_packaged_host_qualification.py",
                    "scripts/qualification/packaged-host.json", ".github/workflows/release.yml",
                    "workloads/guest-images/oci-package.py") or path.startswith("dissonance/searcher/"):
            result["harmony_languages"] = True
        if path.startswith(("dissonance/", "cli/", "workloads/nes/", "workloads/nes-games/", "workloads/nes-machine/", "workloads/nes-protocol/", "workloads/nes-guest/")):
            result["dissonance_stb"] = True
        if path in ("scripts/build-quicknes-core.sh", "scripts/quicknes-translate.py"):
            result["dissonance_stb"] = True
        if path.startswith((".github/actions/stb-evaluation/", ".github/actions/apt-packages/")):
            result["dissonance_stb"] = True
        if path.startswith(("workloads/fault-policy/", "workloads/faults/", "workloads/bugs/historical/postgres-cic-corruption/", "scripts/historical-")):
            result["harmony_oci"] = True
        if path in (".github/workflows/harmony-workloads-historical-bugs.yml", "scripts/render-historical-bugs.py"):
            result["harmony_oci"] = True
        if path.startswith(("cli/", "consonance/", "workloads/languages/", "workloads/faults/", "workloads/bugs/historical/etcd-3.5-inconsistency/image/patches/")):
            result["harmony_languages"] = True
        if path.startswith("workloads/harness/"):
            result["harmony_harness"] = True
        if path.startswith(("workloads/faults/", "workloads/fault-policy/", "consonance/harmony-linux/supervisor/",
                            "consonance/harmony-linux/linux/", "consonance/process-proto/", "cli/src/adapters/faults/")) \
                or path in ("workloads/harness/image/go-env.sh", "workloads/languages/reviewed/bookworm-x86_64.txt"):
            result["harmony_faults"] = True
        if path.startswith("cli/"):
            result["harmony_oci"] = result["consonance_platform"] = True
        if path.startswith("consonance/"):
            result["consonance_platform"] = True
        if path.startswith(("consonance/vmm-backend/", "consonance/vmm-core/", "consonance/vm-state/", "consonance/vtime/")):
            result["consonance_kvm"] = True
        if path.startswith(("consonance/execution-proto/", "consonance/process-proto/", "consonance/oci/", "consonance/client/")):
            result["harmony_oci"] = True
    return result


if __name__ == "__main__":
    for key, value in selected(sys.stdin).items():
        print(f"{key}={str(value).lower()}")
