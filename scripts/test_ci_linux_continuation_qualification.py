# SPDX-License-Identifier: AGPL-3.0-or-later
from contextlib import redirect_stderr
import copy
import importlib.util
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("linux_qualification", Path(__file__).with_name("qualify-linux-continuation.py"))
L = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(L)
Q = L.Q
OBSERVATION = "X3_RESULT 3cde4754b47ec325 3141592653589793 2384626433832795 400921fb54442d18 0000000000000000 000000000d4be140 6cc923008c36a02f "
ORACLES = ("a" * 64 + " 10 " + "c" * 64 + " 100\n" + "b" * 64 + " 20 " + "d" * 64 + " 130 10 30 " + "e" * 64 + " 25 " + "f" * 64 + " 145 5 15\n")
ORACLE_LOG = "\n".join(["X3_READY_STATE=" + "a" * 64, "X3_DONE_STATE=" + "b" * 64,
    "X3_TERMINAL_STATE=" + "e" * 64, "X3_CONTROL_TERMINAL_STATE=" + "e" * 64,
    "X3_WORK=10:30", "X3_SHUTDOWN_WORK=5:15", "X3_TERMINAL=guest-poweroff-idle",  # pragma: allowlist secret
    "X3_CONTROL_READY_STATE=" + "a" * 64, "X3_CONTROL_DONE_STATE=" + "b" * 64,
    "X3_CONTROL_READY_HISTORY=10:" + "c" * 64, "X3_CONTROL_DONE_HISTORY=20:" + "d" * 64,
    "X3_CONTROL_TERMINAL_HISTORY=25:" + "f" * 64, "X3_CONTROL_WORK=10:30", "X3_CONTROL_SHUTDOWN_WORK=5:15",
    "X3_READY_TIME=100", "X3_DONE_TIME=130", "X3_TERMINAL_TIME=145",
    "X3_CONTROL_READY_TIME=100", "X3_CONTROL_DONE_TIME=130", "X3_CONTROL_TERMINAL_TIME=145"]) + "\n"
SEED_LOG = "X3_O3=0028c0ffee5eedc0:0028c0ffee5fedc0:6cc923008c36a02f:b4173303b56c9b75:10:10:30:30\nX3_O3_SHUTDOWN_WORK=5:5:15:15\nX3_O3_REPEAT=matched\nX3_O3_PURE=matched\nX3_O3_TERMINAL=guest-poweroff-idle\nX3_O2=ram-simd-x87-goldens\nX3_O1_NEGATIVE=detected-output-equal\nX3_SHUTDOWN_NEGATIVE=detected-state-output-equal\nX3_SHUTDOWN_NEGATIVE_HISTORY=25:" + "9" * 64 + "\n"


class ContinuationQualificationTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.artifact = {"source": "fixed-source", "files": {name: "a" * 64 for name in L.FILES}}
        self.exported = self.root / "exported"
        (self.exported / "cut").mkdir(parents=True)
        for name in L.CUT_FILES:
            (self.exported / "cut" / name).write_text(OBSERVATION if name == "observation.txt" else "None" if name == "host-class.txt" else ORACLES if name in ("oracles.txt", "control-oracles.txt") else name)
        self.cut = L.hashes(self.exported / "cut", L.CUT_FILES)
        self.original = self.receipt(self.exported, 1, "AuthenticAMD", "local")
        self.imports = [self.receipt(self.root / "2", 2, "AuthenticAMD", "import"),
                        self.receipt(self.root / "3", 3, "GenuineIntel", "import", "refused-host-vendor-unchanged")]
        self.output = self.root / "verdict.json"
        identity = patch.object(L, "identity", return_value=self.artifact)
        identity.start()
        self.addCleanup(identity.stop)

    def receipt(self, directory, number, vendor, kind, status="matched", observation=OBSERVATION, source_vendor="AuthenticAMD", target_vendor=None):
        directory.mkdir(exist_ok=True)
        if kind == "local":
            log = f"X3_REUSED=refused-amd-unchanged-usable\nX3_RAM_NEGATIVE=detected\nX3_CPU_NEGATIVE=detected\nX3_OBSERVATION={observation}\nX3_LOCAL=uninterrupted,capture-neutral,fresh,pressure,reused-or-refused\n"
        else:
            target_class = "Some(Performance)" if status == "refused-host-core-class-unchanged" else "None"
            log = (f"X3_SOURCE_CLASS=None\nX3_TARGET_CLASS={target_class}\nX3_SOURCE_VENDOR={source_vendor}\n"
                   f"X3_TARGET_VENDOR={target_vendor or vendor}\nX3_IMPORT={status}\n" + (f"X3_OBSERVATION={observation}\n" if status == "matched" else ""))
        if kind == "local" or status == "matched":
            log += ORACLE_LOG
        if kind == "local":
            log += SEED_LOG
        log += "test result: ok. 1 passed; 0 failed; 0 ignored;\n"
        (directory / "execution.log").write_text(log)
        Q.write(directory / "receipt.json", {"version": L.VERSION, "cell": L.cell(), "artifact": self.artifact,
            "kind": kind, "host": {"instance_id": f"12345678-1234-1234-1234-{number:012d}",
                "hostname": "reused-runner-name", "kernel": "linux", "vendor": vendor, "cpuinfo": f"vendor_id : {vendor}\n"},
            "log_sha256": Q.digest(directory / "execution.log"), "evidence": L.evidence(log, kind), "cut": self.cut})
        return directory / "receipt.json"

    def compare(self, imports=None):
        L.compare(self.root, self.original, self.imports if imports is None else imports, self.output)

    def alter(self, path, field, value):
        record = Q.read(path)
        record[field] = value
        Q.write(path, record)

    def test_same_vendor_match_and_cross_vendor_refusal_qualify(self):
        self.compare()
        verdict = Q.read(self.output)
        self.assertEqual(verdict["outcome"], "matched")
        self.assertEqual([entry["outcome"] for entry in verdict["imports"]], ["matched", "refused-host-vendor-unchanged"])

    def test_same_vendor_matches_alone_qualify(self):
        self.compare([self.imports[0], self.receipt(self.root / "amd", 4, "AuthenticAMD", "import")])
        self.assertEqual(Q.read(self.output)["outcome"], "matched")

    def test_cross_vendor_import_must_end_in_vendor_refusal(self):
        evidence = (self.imports[1].parent / "execution.log").read_text()
        for status in ("matched", "refused-host-core-class-unchanged"):
            with self.subTest(status=status), self.assertRaisesRegex(ValueError, "admission outcome"):
                L.evidence(evidence.replace("refused-host-vendor-unchanged", status), "import")
        admitted = self.receipt(self.root / "admitted", 4, "GenuineIntel", "import", source_vendor="GenuineIntel")
        with self.assertRaisesRegex(ValueError, "source vendor"):
            self.compare([self.imports[0], admitted])
        self.assertEqual(Q.read(self.output)["outcome"], "failed")

    def test_same_vendor_import_cannot_claim_vendor_refusal(self):
        refused = self.receipt(self.root / "refused", 4, "AuthenticAMD", "import", "refused-host-vendor-unchanged",
                               source_vendor="GenuineIntel")
        with self.assertRaisesRegex(ValueError, "source vendor"):
            self.compare([self.imports[0], refused])
        self.assertEqual(Q.read(self.output)["outcome"], "failed")
        log = (self.imports[0].parent / "execution.log").read_text()
        with self.assertRaisesRegex(ValueError, "admission outcome"):
            L.evidence(log.replace("X3_IMPORT=matched", "X3_IMPORT=refused-host-vendor-unchanged"), "import")

    def test_target_vendor_must_match_cpu_inventory(self):
        relabeled = self.receipt(self.root / "relabeled", 4, "AuthenticAMD", "import", "refused-host-vendor-unchanged",
                                 target_vendor="GenuineIntel")
        with self.assertRaisesRegex(ValueError, "target vendor does not match retained CPU inventory"):
            self.compare([self.imports[0], relabeled])
        self.assertEqual(Q.read(self.output)["outcome"], "failed")

    def test_vendor_markers_are_required_and_known(self):
        log = (self.imports[0].parent / "execution.log").read_text()
        for key in ("X3_SOURCE_VENDOR", "X3_TARGET_VENDOR"):
            changed = "\n".join(line for line in log.splitlines() if not line.startswith(key))
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "missing"):
                L.evidence(changed, "import")
        with self.assertRaisesRegex(ValueError, "SOURCE_VENDOR"):
            L.evidence(log.replace("X3_SOURCE_VENDOR=AuthenticAMD", "X3_SOURCE_VENDOR=HygonGenuine"), "import")

    def test_no_same_vendor_match_is_inconclusive_not_failed(self):
        class_refused = self.receipt(self.root / "class", 4, "AuthenticAMD", "import", "refused-host-core-class-unchanged")
        other = self.receipt(self.root / "intel", 5, "GenuineIntel", "import", "refused-host-vendor-unchanged")
        for imports in ([self.imports[1], other], [class_refused, self.imports[1]]):
            with self.subTest(imports=imports), self.assertRaises(L.Inconclusive):
                self.compare(imports)
            verdict = Q.read(self.output)
            self.assertEqual(verdict["outcome"], "inconclusive")
            self.assertIn("same-vendor", verdict["reason"])
        self.assertEqual(verdict["imports"][0]["outcome"], "refused-host-core-class-unchanged")
        arguments = ["compare", str(self.root), str(self.original), str(self.output), str(self.imports[1]), str(other)]
        with patch.object(sys, "argv", ["qualify-linux-continuation.py", *arguments]), redirect_stderr(io.StringIO()) as stderr:
            self.assertEqual(L.main(), 2)
        self.assertIn("inconclusive", stderr.getvalue())
        with patch.object(sys, "argv", ["qualify-linux-continuation.py", *arguments[:4], str(self.imports[0])]), redirect_stderr(io.StringIO()) as stderr:
            self.assertEqual(L.main(), 1)
        self.assertIn("refused", stderr.getvalue())

    def test_missing_and_repeated_hosts_fail(self):
        for imports in ([], self.imports[:1], [self.imports[0], self.imports[0]], [self.original]):
            with self.subTest(imports=imports), self.assertRaises(ValueError) as raised:
                self.compare(imports)
            self.assertNotIsInstance(raised.exception, L.Inconclusive)
            self.assertEqual(Q.read(self.output)["outcome"], "failed")

    def test_different_binary_or_kernel_cannot_share_evidence(self):
        for name in L.FILES:
            changed = copy.deepcopy(self.artifact)
            changed["files"][name] = "b" * 64
            self.alter(self.imports[0], "artifact", changed)
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "mismatched"):
                self.compare()

    def test_snapshot_substitution_and_corruption_refuse(self):
        self.alter(self.imports[0], "cut", {**self.cut, "memory.bin": "b" * 64})
        with self.assertRaisesRegex(ValueError, "substituted"):
            self.compare()
        self.alter(self.imports[0], "cut", self.cut)
        (self.exported / "cut/state.bin").write_text("changed")
        with self.assertRaisesRegex(ValueError, "snapshot identity"):
            self.compare()

    def test_changed_guest_observation_is_divergent(self):
        self.imports[0] = self.receipt(self.root / "different", 6, "AuthenticAMD", "import", observation=OBSERVATION.replace("1", "2"))
        with self.assertRaisesRegex(ValueError, "contradiction"):
            self.compare()
        self.assertEqual(Q.read(self.output)["outcome"], "diverged")

    def test_no_capture_neutral_or_negative_control_is_not_success(self):
        log = (self.exported / "execution.log").read_text()
        for key in ("X3_LOCAL", "X3_RAM_NEGATIVE", "X3_CPU_NEGATIVE", "X3_REUSED", "X3_OBSERVATION", "X3_READY_STATE", "X3_DONE_STATE", "X3_WORK", "X3_TERMINAL", "X3_CONTROL_", "X3_O3", "X3_O2", "X3_O1_NEGATIVE", "X3_SHUTDOWN_NEGATIVE", "X3_SHUTDOWN_NEGATIVE_HISTORY", "X3_CONTROL_TERMINAL_HISTORY", "X3_SHUTDOWN_WORK", "X3_CONTROL_SHUTDOWN_WORK", "X3_TERMINAL_TIME", "X3_CONTROL_TERMINAL_TIME"):
            changed = "\n".join(line for line in log.splitlines() if not line.startswith(key))
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "missing"):
                L.evidence(changed, "local")
        with self.assertRaises(ValueError):
            L.evidence(log.replace("1 passed", "0 passed"), "local")
        with self.assertRaises(ValueError):
            L.evidence(log + log, "local")

    def test_changed_latent_state_or_history_is_divergent_with_equal_output(self):
        for key in ("DONE_STATE", "CONTROL_DONE_STATE", "TERMINAL_STATE", "CONTROL_TERMINAL_STATE", "CONTROL_DONE_HISTORY", "CONTROL_TERMINAL_HISTORY"):
            changed = self.receipt(self.root / key, 8, "AuthenticAMD", "import")
            log = changed.parent / "execution.log"
            lines = log.read_text().splitlines()
            lines = [line[:-1] + ("f" if line[-1] != "f" else "e") if line.startswith("X3_" + key + "=") else line for line in lines]
            log.write_text("\n".join(lines) + "\n")
            record = Q.read(changed)
            record.update(log_sha256=Q.digest(log), evidence=L.evidence(log.read_text(), "import"))
            Q.write(changed, record)
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "whole-state/history contradiction"):
                self.compare([changed, self.imports[1]])
            self.assertEqual(Q.read(self.output)["outcome"], "diverged")

    def test_seed_oracles_reject_same_seed_same_entropy_and_unstable_or_zero_work(self):
        for old, new in (("=5:5:15:15", "=0:0:0:0"), ("=5:5:15:15", "=5:6:15:15"), ("=5:5:15:15", "=5:5:15:16"), ("0028c0ffee5fedc0", "0028c0ffee5eedc0"),
                         ("b4173303b56c9b75", "6cc923008c36a02f"),
                         (":10:10:30:30", ":0:0:30:30"),
                         (":10:10:30:30", ":10:11:30:30"),
                         (":10:10:30:30", ":10:10:30:31")):
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                L.seed_oracles(SEED_LOG.replace(old, new))
        with self.assertRaisesRegex(ValueError, "zero"):
            L.execution_oracles(ORACLE_LOG.replace("=10:30", "=0:0"))
        with self.assertRaisesRegex(ValueError, "history/work"):
            L.execution_oracles(ORACLE_LOG.replace("HISTORY=20:", "HISTORY=21:"))

    def test_terminal_progress_and_legacy_schema_cannot_qualify(self):
        for old, new in (("HISTORY=25:", "HISTORY=20:"), ("HISTORY=25:", "HISTORY=26:"),
                         ("=5:15", "=0:0"), ("TERMINAL_TIME=145", "TERMINAL_TIME=130"),
                         ("TERMINAL_TIME=145", "TERMINAL_TIME=146")):
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                L.execution_oracles(ORACLE_LOG.replace(old, new))
        record = Q.read(self.original)
        record["version"] = L.VERSION - 1
        Q.write(self.original, record)
        with self.assertRaisesRegex(ValueError, "mismatched"):
            self.compare()

    def test_after_done_negative_requires_equal_count_and_distinct_history(self):
        log = (self.exported / "execution.log").read_text()
        for old, new in (("NEGATIVE_HISTORY=25:", "NEGATIVE_HISTORY=26:"), ("9" * 64, "f" * 64)):
            with self.subTest(new=new), self.assertRaisesRegex(ValueError, "after-DONE"):
                L.evidence(log.replace(old, new), "local")

    def test_export_terminal_oracles_cannot_be_substituted(self):
        path = self.exported / "cut/control-oracles.txt"
        original = path.read_text()
        for index in (10, 11, 12, 13, 14, 15):
            words = original.split()
            words[index] = "0" * 64 if index in (10, 12) else str(int(words[index]) + 1)
            path.write_text(" ".join(words))
            record = Q.read(self.original)
            record["cut"] = L.hashes(self.exported / "cut", L.CUT_FILES)
            Q.write(self.original, record)
            with self.subTest(index=index), self.assertRaises(ValueError):
                self.compare()
        path.write_text(" ".join(original.split()[:9]))
        record["cut"] = L.hashes(self.exported / "cut", L.CUT_FILES)
        Q.write(self.original, record)
        with self.assertRaisesRegex(ValueError, "schema"):
            self.compare()

    def test_bounded_conformance_goldens_are_required(self):
        log = (self.exported / "execution.log").read_text()
        with self.assertRaisesRegex(ValueError, "conformance golden"):
            L.evidence(log.replace("3cde4754b47ec325", "0" * 16), "local")

    def test_receipt_does_not_override_actual_log(self):
        self.alter(self.imports[0], "evidence", {"import": "matched", "observation": "fabricated"})
        with self.assertRaisesRegex(ValueError, "execution log"):
            self.compare()
        self.alter(self.imports[0], "evidence", L.evidence((self.imports[0].parent / "execution.log").read_text(), "import"))
        (self.imports[0].parent / "execution.log").write_text("changed")
        with self.assertRaisesRegex(ValueError, "execution log"):
            self.compare()

    def test_unknown_host_and_unknown_refusal_do_not_count(self):
        host = Q.read(self.imports[0])["host"]
        self.alter(self.imports[0], "host", {**host, "vendor": "unknown"})
        with self.assertRaisesRegex(ValueError, "vendor"):
            self.compare()
        with self.assertRaisesRegex(ValueError, "IMPORT"):
            L.evidence("X3_IMPORT=some-error\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n", "import")

    def test_vendor_cannot_be_substituted_for_same_vendor_credit(self):
        host = Q.read(self.imports[1])["host"]
        self.alter(self.imports[1], "host", {**host, "vendor": "AuthenticAMD"})
        with self.assertRaisesRegex(ValueError, "CPU inventory"):
            self.compare()

    def test_invalid_identity_replaces_an_earlier_passing_verdict(self):
        self.compare()
        with patch.object(L, "identity", side_effect=ValueError("identity mismatch")), self.assertRaises(ValueError):
            self.compare()
        self.assertEqual(Q.read(self.output)["outcome"], "failed")

    def test_registry_rejects_unknown_or_duplicate_oracles(self):
        registry = Q.read(L.REGISTRY)
        for replacement in ("unreviewed", registry["cell"]["oracles"][0]):
            changed = copy.deepcopy(registry)
            changed["cell"]["oracles"][-1] = replacement
            with patch.object(Q, "read", return_value=changed), self.subTest(replacement=replacement), self.assertRaisesRegex(ValueError, "vacuous"):
                L.cell()

    def test_invalid_registry_replaces_an_earlier_passing_verdict(self):
        self.compare()
        with patch.object(L, "cell", side_effect=ValueError("invalid registry")), self.assertRaises(ValueError):
            self.compare()
        self.assertEqual(Q.read(self.output)["outcome"], "failed")

    def test_failed_execution_reports_log_tail_and_keeps_log(self):
        log = self.root / "execution.log"
        command = [sys.executable, "-c", "import sys; print('\\n'.join(f'line {i}' for i in range(50))); print('raw continuation whole state'); sys.exit(101)"]
        stderr = io.StringIO()
        with redirect_stderr(stderr), self.assertRaises(subprocess.CalledProcessError):
            L.execute(command, {}, log)
        self.assertIn("raw continuation whole state", log.read_text())
        self.assertIn("line 0\n", log.read_text())
        self.assertIn("raw continuation whole state", stderr.getvalue())
        self.assertIn("line 49", stderr.getvalue())
        self.assertNotIn("line 0\n", stderr.getvalue())

    def test_successful_execution_prints_nothing(self):
        stderr = io.StringIO()
        with redirect_stderr(stderr):
            L.execute([sys.executable, "-c", "print('ok')"], {}, self.root / "execution.log")
        self.assertEqual(stderr.getvalue(), "")
        self.assertEqual((self.root / "execution.log").read_text(), "ok\n")

    def test_host_summary_names_cpu_model_and_microcode(self):
        cpuinfo = "vendor_id\t: GenuineIntel\ncpu family\t: 6\nmodel\t\t: 173\nmodel name\t: Intel(R) Xeon(R) 6975P-C\nstepping\t: 1\nmicrocode\t: 0x1000434\n"
        summary = L.host_summary(cpuinfo)
        self.assertTrue(summary.startswith("X3 host: GenuineIntel Intel(R) Xeon(R) 6975P-C family 6 model 173 stepping 1 microcode 0x1000434 kernel "))

    def test_workflow_uses_one_bundle_for_export_and_import(self):
        import yaml
        jobs = yaml.safe_load((L.ROOT / ".github/workflows/consonance-hardware-qualification.yml").read_text())["jobs"]
        self.assertEqual(jobs["x3-artifact"]["needs"], "guest-image")
        self.assertEqual(jobs["x3-export"]["needs"], "x3-artifact")
        self.assertIn("x3-export", jobs["x3-import"]["needs"])
        for name in ("x3-export", "x3-import"):
            steps = str(jobs[name]["steps"])
            self.assertIn("x3-executable", steps)
            self.assertNotIn("cargo", steps)
        self.assertIn("--import-from x3-export", str(jobs["x3-import"]["steps"]))
        self.assertEqual(jobs["x3-import"]["strategy"]["matrix"]["replica"], list(range(1, 11)))
        self.assertIn("x3-compare", jobs["check"]["needs"])


if __name__ == "__main__":
    unittest.main()
