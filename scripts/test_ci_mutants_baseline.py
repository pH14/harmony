#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""A mutation shard fails only on survivors the committed baseline does not list."""

import collections
import contextlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import mutants_baseline as mb

SCRIPTS = Path(__file__).resolve().parent


def mutant(summary, file, line, description, function="Thing::run"):
    return {
        "scenario": {"Mutant": {
            "name": f"{file}:{line}:9: {description}",
            "file": file,
            "function": None if function is None else {"function_name": function},
        }},
        "summary": summary,
    }


def outcomes(*items, total=None, baseline="Success"):
    return {
        "outcomes": [{"scenario": "Baseline", "summary": baseline}, *items],
        "total_mutants": len(items) if total is None else total,
    }


MISSED = mutant("MissedMutant", "a/src/lib.rs", 10, "replace == with != in Thing::run")
MISSED_MOVED = mutant("MissedMutant", "a/src/lib.rs", 42, "replace == with != in Thing::run")
TIMEOUT = mutant("Timeout", "a/src/lib.rs", 10, "replace == with != in Thing::run")
CAUGHT = mutant("CaughtMutant", "a/src/lib.rs", 11, "replace < with <= in Thing::run")
CONST = mutant("MissedMutant", "a/src/lib.rs", 3, "replace | with &", function=None)
OTHER = mutant("MissedMutant", "b/src/lib.rs", 7, "replace f -> bool with true", function="f")
OTHER_TIMEOUT = mutant("Timeout", "b/src/lib.rs", 9, "replace f -> bool with false", function="f")


class Workspace:
    def __init__(self, directory):
        self.root = Path(directory)

    def shard(self, name, data):
        out = self.root / name
        (out / "mutants.out").mkdir(parents=True)
        (out / "mutants.out" / "outcomes.json").write_text(json.dumps(data))
        return out

    def baseline(self, *data):
        survivors = sum((read_outcomes_from(item) for item in data), collections.Counter())
        path = self.root / "baseline.tsv"
        path.write_text(mb.format_entries(survivors))
        return path


def read_outcomes_from(data):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "outcomes.json"
        path.write_text(json.dumps(data))
        return mb.read_outcomes(path)[0]



def run(argv):
    with contextlib.redirect_stdout(io.StringIO()) as output, \
            mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": ""}):
        code = mb.main(argv)
    return code, output.getvalue()


def check_shard(out, baseline, shard="0/2", family="harmony", record=False):
    argv = ["shard", "--family", family, "--shard", shard, "--mutants-out", str(out / "mutants.out"),
            "--out", str(out), "--baseline", str(baseline)]
    return run(argv + (["--record"] if record else []))


class KeyTests(unittest.TestCase):
    def test_a_moved_mutant_keeps_its_key_and_repeats_count(self):
        survivors = read_outcomes_from(outcomes(MISSED, MISSED_MOVED, CAUGHT))
        self.assertEqual(survivors, {("a/src/lib.rs", "Thing::run", "replace == with != in Thing::run"): 2})

    def test_a_timeout_shares_the_key_of_the_same_missed_mutant(self):
        self.assertEqual(read_outcomes_from(outcomes(TIMEOUT)), read_outcomes_from(outcomes(MISSED)))

    def test_module_level_mutants_have_no_function(self):
        self.assertEqual(set(read_outcomes_from(outcomes(CONST))), {("a/src/lib.rs", "-", "replace | with &")})

    def test_a_killed_test_run_is_not_a_survivor(self):
        killed = mutant("Failure", "a/src/lib.rs", 20, "replace && with || in Thing::run")
        self.assertEqual(read_outcomes_from(outcomes(killed, CAUGHT)), collections.Counter())

    def test_baseline_text_round_trips_sorted(self):
        survivors = read_outcomes_from(outcomes(OTHER, MISSED, MISSED_MOVED, TIMEOUT))
        text = mb.format_entries(survivors)
        self.assertEqual(text.splitlines()[0].split("\t")[:2], ["3", "a/src/lib.rs"])
        self.assertEqual(mb.parse_baseline(text), survivors)
        self.assertEqual(mb.format_entries(mb.parse_baseline(text)), text)

    def test_malformed_or_duplicate_baseline_lines_are_rejected(self):
        line = "1\ta.rs\tf\treplace f -> bool with true\n"
        for text in ("a.rs\tf\tx\n", "0" + line[1:], "1\tmissed\ta.rs\tf\tx\n", "1\ta.rs\t\tx\n", line + line):
            with self.subTest(text=text), self.assertRaises(ValueError):
                mb.parse_baseline(text)


class ShardTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.space = Workspace(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_known_survivors_pass_and_are_written_for_the_aggregate(self):
        baseline = self.space.baseline(outcomes(MISSED, MISSED_MOVED, OTHER))
        out = self.space.shard("s0", outcomes(MISSED_MOVED, CAUGHT))
        self.assertEqual(check_shard(out, baseline)[0], 0)
        meta = json.loads((out / mb.SHARD_FILE).read_text())
        self.assertEqual(meta, {"family": "harmony", "shard": 0, "shards": 2, "mutants": 2})
        self.assertEqual(mb.parse_baseline((out / mb.SURVIVOR_FILE).read_text()),
                         read_outcomes_from(outcomes(MISSED)))

    def test_a_listed_mutant_that_times_out_instead_passes(self):
        baseline = self.space.baseline(outcomes(MISSED))
        self.assertEqual(check_shard(self.space.shard("s0", outcomes(TIMEOUT)), baseline)[0], 0)

    def test_a_new_survivor_a_higher_count_or_a_new_timeout_fails(self):
        baseline = self.space.baseline(outcomes(MISSED))
        for name, data in (("new", outcomes(MISSED, OTHER)), ("count", outcomes(MISSED, MISSED_MOVED)),
                           ("timeout", outcomes(OTHER_TIMEOUT))):
            with self.subTest(name=name):
                code, output = check_shard(self.space.shard(name, data), baseline)
                self.assertEqual(code, 1)
                self.assertIn("not in the baseline", output)

    def test_record_mode_reports_but_does_not_fail(self):
        out = self.space.shard("s0", outcomes(OTHER))
        code, output = check_shard(out, self.space.root / "absent.tsv", record=True)
        self.assertEqual(code, 0)
        self.assertIn("Record mode", output)
        self.assertTrue((out / mb.SHARD_FILE).exists())

    def test_an_absent_baseline_lists_nothing(self):
        out = self.space.shard("s0", outcomes(OTHER))
        self.assertEqual(check_shard(out, self.space.root / "absent.tsv")[0], 1)

    def test_an_incomplete_shard_fails_and_leaves_no_result(self):
        baseline = self.space.baseline(outcomes(MISSED))
        for name, data in (("short", outcomes(MISSED, total=5)),
                           ("baseline", outcomes(baseline="Failure")),
                           ("empty", outcomes())):
            with self.subTest(name=name):
                out = self.space.shard(name, data)
                code, output = check_shard(out, baseline, record=True)
                self.assertEqual(code, 1)
                self.assertIn("Incomplete", output)
                self.assertFalse((out / mb.SHARD_FILE).exists())
        missing = self.space.root / "missing"
        self.assertEqual(check_shard(missing, baseline)[0], 1)


class AggregateTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.space = Workspace(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def shards(self, *data, count=2):
        for index, item in enumerate(data):
            check_shard(self.space.shard(f"art-{index}", item), self.space.root / "absent.tsv",
                        shard=f"{index}/{count}", record=True)

    def aggregate(self, baseline, shards, record=False):
        written = self.space.root / "recorded.tsv"
        argv = ["aggregate", "--family", "harmony", "--shards", str(shards),
                "--shard-glob", str(self.space.root / "art-*" / mb.SHARD_FILE),
                "--baseline", str(baseline), "--write", str(written)]
        code, output = run(argv + (["--record"] if record else []))
        return code, output, written

    def test_complete_run_passes_and_lists_entries_that_can_be_removed(self):
        baseline = self.space.baseline(outcomes(MISSED, OTHER, TIMEOUT))
        self.shards(outcomes(MISSED, CAUGHT), outcomes(OTHER))
        code, output, written = self.aggregate(baseline, 2)
        self.assertEqual(code, 0)
        self.assertIn("can be removed", output)
        self.assertIn("1 a/src/lib.rs Thing::run: replace == with != in Thing::run", output)
        self.assertEqual(mb.parse_baseline(written.read_text()), read_outcomes_from(outcomes(MISSED, OTHER)))

    def test_a_key_split_across_shards_is_compared_by_total_count(self):
        baseline = self.space.baseline(outcomes(MISSED))
        self.shards(outcomes(MISSED), outcomes(MISSED_MOVED))
        code, output, _ = self.aggregate(baseline, 2)
        self.assertEqual(code, 1)
        self.assertIn("1 survivors are not in the baseline", output)

    def test_a_lost_shard_fails_even_in_record_mode_and_hides_removals(self):
        baseline = self.space.baseline(outcomes(MISSED, OTHER))
        self.shards(outcomes(MISSED))
        for record in (False, True):
            with self.subTest(record=record):
                code, output, _ = self.aggregate(baseline, 2, record=record)
                self.assertEqual(code, 1)
                self.assertIn("no complete result from shard 1", output)
                self.assertNotIn("can be removed", output)

    def test_shards_that_are_not_a_round_robin_split_fail_and_record_nothing(self):
        self.shards(outcomes(MISSED), outcomes(OTHER, CAUGHT))
        code, output, written = self.aggregate(self.space.root / "absent.tsv", 2, record=True)
        self.assertEqual(code, 1)
        self.assertIn("not a round-robin split of 3 mutants", output)
        self.assertFalse(written.exists())

    def test_an_incomplete_record_run_writes_no_baseline(self):
        self.shards(outcomes(MISSED))
        code, _, written = self.aggregate(self.space.root / "absent.tsv", 2, record=True)
        self.assertEqual(code, 1)
        self.assertFalse(written.exists())

    def test_record_mode_writes_the_merged_baseline_without_failing(self):
        self.shards(outcomes(MISSED, TIMEOUT), outcomes(OTHER, MISSED_MOVED))
        code, _, written = self.aggregate(self.space.root / "absent.tsv", 2, record=True)
        self.assertEqual(code, 0)
        self.assertEqual(mb.parse_baseline(written.read_text()),
                         read_outcomes_from(outcomes(MISSED, MISSED_MOVED, TIMEOUT, OTHER)))


class RunnerTests(unittest.TestCase):
    def test_run_mutants_hands_a_finished_shard_to_the_baseline_check(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            fake = bin_dir / "cargo"
            fake.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, sys\n"
                "args = sys.argv[1:]\n"
                "out = args[args.index('--output') + 1]\n"
                "os.makedirs(out + '/mutants.out', exist_ok=True)\n"
                f"open(out + '/mutants.out/outcomes.json', 'w').write({json.dumps(json.dumps(outcomes(OTHER)))})\n"
                "sys.exit(2)\n")
            fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
            env = {name: value for name, value in os.environ.items()
                   if name not in ("MUTANTS_CONTAIN_MEMORY", "MUTANTS_RECORD")}
            env.update(PATH=f"{bin_dir}:{os.environ['PATH']}", GITHUB_STEP_SUMMARY="")
            output = root / "out"
            command = [str(SCRIPTS / "run-mutants.sh"), "harmony", str(output), "--shard", "1/4"]
            failed = subprocess.run(command, env=env, capture_output=True, text=True)
            self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
            self.assertIn("not in the baseline", failed.stdout)
            recorded = subprocess.run(command, env=dict(env, MUTANTS_RECORD="1"), capture_output=True, text=True)
            self.assertEqual(recorded.returncode, 0, recorded.stdout + recorded.stderr)
            meta = json.loads((output / mb.SHARD_FILE).read_text())
            self.assertEqual((meta["shard"], meta["shards"]), (1, 4))


def executable(path, text):
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IEXEC)


SKIP_OPTIONS = """#!/usr/bin/env bash
while [[ $1 == -* ]]; do
    case $1 in -p) shift 2 ;; --) shift; break ;; *) shift ;; esac
done
exec "$@"
"""

ORPHAN = """
import os, sys, time
orphan_path = sys.argv[1]
if os.fork() == 0:
    grandchild = os.fork()
    if grandchild == 0:
        time.sleep(0.2)
        os._exit(0)
    open(orphan_path, "w").write(str(grandchild))
    os._exit(0)
os.wait()
time.sleep(0.8)
pid = open(orphan_path).read()
try:
    state = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0]
except FileNotFoundError:
    state = "reaped"
open(orphan_path, "w").write(state)
"""

INNER = ("TMPDIR", "HOME", "USER", "LOGNAME", "PATH", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN",
         "CARGO_INCREMENTAL", "CARGO_TERM_COLOR", "HARMONY_RUST_TOOLCHAIN")


class ContainedRunTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()

    def tearDown(self):
        self.directory.cleanup()

    def fakes(self):
        executable(self.bin / "sudo", f"""#!/usr/bin/env bash
while [[ $1 == -* ]]; do shift; done
exec env -i PATH={self.bin}:/usr/bin:/bin HOME=/root USER=root LOGNAME=root "$@"
""")
        for name in ("systemd-run", "unshare", "setpriv"):
            executable(self.bin / name, SKIP_OPTIONS)
        executable(self.bin / "cargo-mutants", f"""#!/usr/bin/env python3
import json, os, subprocess, sys
json.dump(dict(os.environ), open({str(self.root / "outer.json")!r}, "w"))
status = subprocess.call([os.environ["CARGO"], "nextest", "run"])
args = sys.argv[1:]
out = args[args.index("--output") + 1]
os.makedirs(out + "/mutants.out", exist_ok=True)
open(out + "/mutants.out/outcomes.json", "w").write({json.dumps(json.dumps(outcomes(OTHER)))})
sys.exit(2 if status == 7 else 1)
""")
        executable(self.bin / "cargo", f"""#!/usr/bin/env python3
import json, os, sys
json.dump({{"argv": sys.argv[1:], "environment": dict(os.environ)}}, open({str(self.root / "inner.json")!r}, "w"))
sys.argv = ["orphan", {str(self.root / "orphan")!r}]
exec({ORPHAN!r})
sys.exit(7)
""")

    def test_the_contained_run_keeps_the_environment_and_reaps_orphans(self):
        self.fakes()
        expected = {name: f"/{name.lower()}-value" for name in INNER}
        expected["PATH"] = f"{self.bin}:{os.environ['PATH']}"
        expected["USER"] = expected["LOGNAME"] = subprocess.check_output(["id", "-un"], text=True).strip()
        env = dict(os.environ, **expected, MUTANTS_CONTAIN_MEMORY="13G", GITHUB_STEP_SUMMARY="")
        env.pop("MUTANTS_RECORD", None)
        output = self.root / "out"
        result = subprocess.run([str(SCRIPTS / "run-mutants.sh"), "harmony", str(output), "--shard", "0/4"],
                                env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("not in the baseline", result.stdout)
        self.assertIn("builds under /tmpdir-value", result.stdout)
        inner = json.loads((self.root / "inner.json").read_text())
        self.assertEqual(inner["argv"], ["nextest", "run"])
        for name, value in expected.items():
            with self.subTest(name=name):
                self.assertEqual(inner["environment"].get(name), value)
        outer = json.loads((self.root / "outer.json").read_text())
        self.assertEqual(outer["CARGO"], str(SCRIPTS / "mutants-contain.sh"))
        self.assertEqual(outer["TMPDIR"], "/tmpdir-value")
        if sys.platform == "linux":
            self.assertEqual((self.root / "orphan").read_text(), "reaped")


class InitTests(unittest.TestCase):
    def init(self, *command):
        return subprocess.run([sys.executable, str(SCRIPTS / "mutants_init.py"), *command],
                              capture_output=True, text=True)

    def test_the_command_status_passes_through(self):
        self.assertEqual(self.init("sh", "-c", "exit 7").returncode, 7)
        self.assertEqual(self.init("sh", "-c", "kill -9 $$").returncode, 128 + 9)

    @unittest.skipUnless(sys.platform == "linux", "child subreapers are a Linux feature")
    def test_an_orphaned_child_is_reaped(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "orphan"
            result = self.init(sys.executable, "-c", ORPHAN, str(path))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(path.read_text(), "reaped")


class CommittedBaselineTests(unittest.TestCase):
    def test_committed_baselines_parse_and_are_in_canonical_order(self):
        for family in mb.FAMILIES:
            path = mb.BASELINE_DIR / f"{family}.tsv"
            if not path.exists():
                continue
            with self.subTest(family=family):
                text = path.read_text()
                self.assertEqual(mb.format_entries(mb.parse_baseline(text, str(path))), text)


if __name__ == "__main__":
    unittest.main()
