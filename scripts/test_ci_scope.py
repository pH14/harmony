#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Examples pin the PR fan-out contract across component and composition boundaries."""

import unittest

import ci_contract
from ci_scope import SCENARIOS, selected


class ScopeTests(unittest.TestCase):
    def active(self, *paths):
        return {key for key, value in selected(paths).items() if value}

    def test_every_scenario_is_a_registered_change_selection_kind(self):
        for scenario in SCENARIOS:
            with self.subTest(scenario=scenario):
                self.assertIn(scenario, ci_contract.SCOPE_KINDS)
        registered = {kind
                      for workflow in ci_contract.WORKFLOWS
                      for job in workflow.jobs
                      for kind in (job.scope, job.select, *job.selects)
                      if kind}
        self.assertEqual(set(SCENARIOS) | {"kani", "miri", "miri_matrix", "rust_checks"}, registered)

    def test_a_searcher_change_runs_both_public_search_compositions(self):
        self.assertEqual(self.active("dissonance/searcher/src/search/archive.rs"),
                         {"dissonance_stb", "harmony_languages"})

    def test_stb_changes_select_the_stb_check(self):
        for path in ("workloads/nes-games/src/stb/target.rs", "workloads/nes/src/bin/stb-probe.rs",
                     "workloads/nes/scripts/build-stb-rom.sh",
                     ".github/actions/stb-evaluation/action.yml",
                     ".github/actions/apt-packages/action.yml"):
            with self.subTest(path=path):
                self.assertEqual(self.active(path), {"dissonance_stb"})

    def test_fault_changes_select_the_oci_composition(self):
        self.assertEqual(self.active("workloads/faults/src/target.rs"),
                         {"harmony_oci", "harmony_languages", "harmony_faults"})
        self.assertIn("harmony_languages", self.active("workloads/bugs/historical/etcd-3.5-inconsistency/image/patches/antithesis-sdk-go-v0.8.0-linux-arm64.patch"))

    def test_disk_fault_inputs_select_the_disk_fail_once_check(self):
        for path in ("workloads/faults/tests/disk-fail-once/run.sh",
                     "workloads/fault-policy/src/lib.rs",
                     "consonance/harmony-linux/supervisor/src/disk.rs",
                     "consonance/harmony-linux/linux/patches/vm/0002-harmony-once-device-mapper-target.patch",
                     "consonance/process-proto/src/events.rs",
                     "cli/src/adapters/faults/config.rs",
                     "workloads/harness/image/go-env.sh",
                     "workloads/languages/reviewed/bookworm-x86_64.txt"):
            with self.subTest(path=path):
                self.assertIn("harmony_faults", self.active(path))
        for path in ("consonance/vmm-core/src/lib.rs", "cli/src/main.rs",
                     "workloads/harness/image/other.sh", "workloads/languages/build-runtime.sh",
                     "workloads/faults/tests/disk-fail-once/README.md"):
            with self.subTest(path=path):
                self.assertNotIn("harmony_faults", self.active(path))

    def test_harness_changes_select_only_the_harness_kit(self):
        for path in ("workloads/harness/kit/family/log.go", "workloads/harness/targets/nats/go.mod",
                     "workloads/harness/native.py"):
            with self.subTest(path=path):
                self.assertEqual(self.active(path), {"harmony_harness"})
        self.assertFalse(self.active("workloads/harness/README.md"))

    def test_historical_publisher_and_report_select_the_oci_composition(self):
        for path in (".github/workflows/harmony-workloads-historical-bugs.yml",
                     "scripts/render-historical-bugs.py"):
            with self.subTest(path=path):
                self.assertEqual(self.active(path), {"harmony_oci"})

    def test_backend_changes_select_both_execution_scenarios(self):
        self.assertEqual(self.active("consonance/vmm-backend/src/kvm.rs"),
                         {"consonance_platform", "consonance_kvm", "harmony_languages"})

    def test_the_shared_process_protocol_selects_its_consumers(self):
        self.assertEqual(self.active("consonance/process-proto/src/events.rs"),
                         {"consonance_platform", "harmony_oci", "harmony_languages", "harmony_faults"})

    def test_the_nes_guest_selects_the_nes_composition(self):
        self.assertEqual(self.active("workloads/nes-guest/src/agent.rs"),
                         {"dissonance_stb"})

    def test_docs_and_report_tooling_start_no_scenario(self):
        self.assertFalse(self.active("consonance/vmm-core/README.md", "docs/WORKFLOWS.md",
                                     "benchmarks/search/eval.py"))

    def test_dependency_and_selector_changes_expand_conservatively(self):
        for path in ("Cargo.lock", "workloads/nes/Cargo.toml", "scripts/ci_scope.py",
                     "scripts/ci_contract.py", ".github/actions/platform-runtime/action.yml",
                     ".github/workflows/consonance-checks.yml"):
            with self.subTest(path=path):
                self.assertEqual(self.active(path), set(SCENARIOS))

    def test_publication_and_packaged_adapter_changes_select_the_real_consumer(self):
        for path in (".github/workflows/release.yml", "scripts/qualify-packaged-host.py",
                     "scripts/test_ci_packaged_host_qualification.py", "scripts/qualification/packaged-host.json",
                     "workloads/guest-images/oci-package.py"):
            with self.subTest(path=path):
                self.assertEqual(self.active(path), {"harmony_languages"})
        self.assertEqual(self.active("dissonance/searcher/src/search/campaign.rs"),
                         {"dissonance_stb", "harmony_languages"})

    def test_the_shared_emulator_build_selects_every_source_built_game(self):
        self.assertEqual(self.active("scripts/build-quicknes-core.sh"),
                         {"dissonance_stb"})
        self.assertEqual(self.active("scripts/quicknes-translate.py"),
                         {"dissonance_stb"})


if __name__ == "__main__":
    unittest.main()
