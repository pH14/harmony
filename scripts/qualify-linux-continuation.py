#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Retain one Linux continuation artifact, export a cut, and qualify its imports."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

SPEC = importlib.util.spec_from_file_location("qualification", Path(__file__).with_name("qualify-consonance.py"))
Q = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(Q)
ROOT = Q.ROOT
REGISTRY = ROOT / "scripts/qualification/linux-continuation.json"
EXECUTABLE = "linux_snapshot_continuation"
TEST = "composed_linux_snapshot_continuation"
CUT_FILES = ("memory.bin", "state.bin", "observation.txt", "host-class.txt", "oracles.txt", "portable.bin", "control-oracles.txt")
FILES = (EXECUTABLE, "bzImage", "initramfs-continuation.cpio.gz")
VERSION = 4
VENDORS = ("GenuineIntel", "AuthenticAMD")
IMPORT_OUTCOMES = ("matched", "refused-host-core-class-unchanged", "refused-host-vendor-unchanged")
ORACLES = ['uninterrupted', 'capture-neutral', 'fresh-restore', 'cache-pressure', 'reused-after-detour-or-explicit-amd-refusal', 'corrupt-ram-negative', 'omitted-simd-negative', 'cross-host-fresh-restore', 'cross-vendor-refusal', 'whole-vmm-checkpoints', 'ordered-control-history', 'bounded-conformance', 'seed-sensitivity', 'latent-memory-negative', 'terminal-history', 'after-done-history-negative']


def cell():
    value = Q.read(REGISTRY)
    Q.fields(value, "version cell")
    result = value["cell"]
    Q.fields(result, "id host_class backend test scope oracles unsupported minimum_import_hosts minimum_same_vendor_matches seeds")
    if (value["version"] != VERSION or result["test"] != TEST or result["minimum_import_hosts"] < 2
            or result["minimum_same_vendor_matches"] < 1 or result["oracles"] != ORACLES
            or result["seeds"] != ["0028c0ffee5eedc0", "0028c0ffee5fedc0"]):
        raise ValueError("unsupported or vacuous Linux continuation cell")
    return result


def source():
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()


def hashes(directory, names):
    return {name: Q.digest(directory / name) for name in names}


def identity(directory):
    value = Q.read(directory / "identity.json")
    Q.fields(value, "version source files registry_sha256 contract_sha256")
    if value != {"version": VERSION, "source": source(), "files": hashes(directory, FILES),
                 "registry_sha256": Q.digest(REGISTRY),
                 "contract_sha256": Q.digest(ROOT / "consonance/vmm-core/contracts/x86/guest.toml")}:
        raise ValueError("Linux continuation artifact identity mismatch")
    return value


def bundle(directory, kernel, initramfs):
    cell()
    if subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=ROOT):
        raise ValueError("commit source before retaining an executable")
    result = subprocess.run(["cargo", "test", "--locked", "--release", "-p", "vmm-core", "--test", EXECUTABLE,
                             "--target", "x86_64-unknown-linux-musl", "--no-run", "--message-format=json"],
                            cwd=ROOT, text=True, stdout=subprocess.PIPE, check=True)
    binaries = [record["executable"] for line in result.stdout.splitlines()
                if (record := json.loads(line)).get("reason") == "compiler-artifact"
                and record.get("executable") and record["target"]["name"] == EXECUTABLE]
    if len(binaries) != 1:
        raise ValueError("expected one retained Linux continuation executable")
    directory.mkdir(parents=True, exist_ok=False)
    for original, name in zip((Path(binaries[0]), kernel, initramfs), FILES):
        shutil.copy2(original, directory / name)
    Q.write(directory / "identity.json", {"version": VERSION, "source": source(), "files": hashes(directory, FILES),
            "registry_sha256": Q.digest(REGISTRY),
            "contract_sha256": Q.digest(ROOT / "consonance/vmm-core/contracts/x86/guest.toml")})


def marker(log, key, pattern):
    matches = re.findall(rf"(?:^|\.\.\. )X3_{key}=({pattern})$", log, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"missing or duplicate X3 {key}")
    return matches[0]


def execution_oracles(log):
    result = {name + "_state": marker(log, name.upper() + "_STATE", r"[0-9a-f]{64}")
              for name in ("ready", "done", "terminal")}
    result["terminal"] = marker(log, "TERMINAL", "guest-poweroff-idle")
    control = {key: marker(log, "CONTROL_" + key.upper(), r"[0-9a-f]{64}")
               for key in ("ready_state", "done_state", "terminal_state")}
    for name in ("ready", "done", "terminal"):
        count, digest = marker(log, "CONTROL_" + name.upper() + "_HISTORY", r"[0-9]+:[0-9a-f]{64}").split(":")
        control[name + "_history"] = {"count": int(count), "digest": digest}
        for prefix, target in (("", result), ("CONTROL_", control)):
            target[name + "_vns"] = int(marker(log, prefix + name.upper() + "_TIME", r"[0-9]+"))
            if not 0 <= target[name + "_vns"] <= (1 << 64) - 1:
                raise ValueError("oversized checkpoint V-time")
    for key, start, end in (("work", "ready", "done"), ("shutdown_work", "done", "terminal")):
        for prefix, target in (("", result), ("CONTROL_", control)):
            target[key] = work(marker(log, prefix + key.upper(), r"[0-9]+:[0-9]+"))
            if target[end + "_vns"] - target[start + "_vns"] != target[key]["vns"]:
                raise ValueError("checkpoint V-time/work mismatch")
        before, after = control[start + "_history"]["count"], control[end + "_history"]["count"]
        if not 0 < before < after <= (1 << 64) - 1 or after - before != control[key]["events"]:
            raise ValueError("nonvacuous control history/work mismatch")
        if result[key] != control[key]:
            raise ValueError("raw and composed continuation work differs")
    result["control"] = control
    return result


def work(text):
    events, vns = map(int, text.split(":"))
    if not 0 < events <= (1 << 64) - 1 or not 0 < vns <= (1 << 64) - 1:
        raise ValueError("zero or oversized continuation work")
    return {"events": events, "vns": vns}


def seed_oracles(log):
    words = marker(log, "O3", r"(?:[0-9a-f]{16}:){4}(?:[0-9]+:){3}[0-9]+").split(":")
    if words[:2] != cell()["seeds"] or words[0] == words[1]:
        raise ValueError("seed sensitivity requires the declared distinct seeds")
    if words[2] == words[3]:
        raise ValueError("seed sensitivity requires different entropy observations")
    first, second = work(words[4] + ":" + words[6]), work(words[5] + ":" + words[7])
    if first != second:
        raise ValueError("seed sensitivity work is not stable")
    shutdown = marker(log, "O3_SHUTDOWN_WORK", r"(?:[0-9]+:){3}[0-9]+").split(":")
    shutdown_first, shutdown_second = work(shutdown[0] + ":" + shutdown[2]), work(shutdown[1] + ":" + shutdown[3])
    if shutdown_first != shutdown_second:
        raise ValueError("seed sensitivity shutdown work is not stable")
    return {"seeds": words[:2], "entropy": words[2:4], "work": first, "shutdown_work": shutdown_first,
            "repeat": marker(log, "O3_REPEAT", "matched"), "pure": marker(log, "O3_PURE", "matched"),
            "terminal": marker(log, "O3_TERMINAL", "guest-poweroff-idle")}

def evidence(log, kind):
    if not re.search(r"test result: ok\. 1 passed; 0 failed; 0 ignored;", log):
        raise ValueError("incomplete or failed Linux continuation execution")
    if kind == "import":
        status = marker(log, "IMPORT", "|".join(IMPORT_OUTCOMES))
        classes = {key: marker(log, key.upper(), r"None|Some\(Performance\)|Some\(Efficiency\)") for key in ("source_class", "target_class")}
        vendors = {key: marker(log, key.upper(), "|".join(VENDORS)) for key in ("source_vendor", "target_vendor")}
        if vendors["source_vendor"] != vendors["target_vendor"]:
            admitted = "refused-host-vendor-unchanged"
        elif classes["source_class"] != classes["target_class"]:
            admitted = "refused-host-core-class-unchanged"
        else:
            admitted = "matched"
        if status != admitted:
            raise ValueError("import admission outcome does not match the retained host CPU vendors and core classes")
        return {"import": status, **classes, **vendors, "observation": marker(log, "OBSERVATION", r"X3_RESULT(?: [0-9a-f]{16}){7} ?") if status == "matched" else None, "oracles": execution_oracles(log) if status == "matched" else None}
    observed = marker(log, "OBSERVATION", r"X3_RESULT(?: [0-9a-f]{16}){7} ?")
    if observed.split()[1:5] != ["3cde4754b47ec325", "3141592653589793", "2384626433832795", "400921fb54442d18"]:
        raise ValueError("bounded O2 conformance golden mismatch")
    result = {
        "observation": marker(log, "OBSERVATION", r"X3_RESULT(?: [0-9a-f]{16}){7} ?"),
        "reused": marker(log, "REUSED", "matched|refused-amd-unchanged-usable"),
        "negative": marker(log, "RAM_NEGATIVE", "detected"),
        "cpu_negative": marker(log, "CPU_NEGATIVE", "detected"),
        "local": marker(log, "LOCAL", "uninterrupted,capture-neutral,fresh,pressure,reused-or-refused"),
        "oracles": execution_oracles(log), "seeds": seed_oracles(log),
        "conformance": marker(log, "O2", "ram-simd-x87-goldens"),
        "latent_negative": marker(log, "O1_NEGATIVE", "detected-output-equal"),
        "shutdown_negative": marker(log, "SHUTDOWN_NEGATIVE", "detected-state-output-equal"),
    }
    negative_count, negative_digest = marker(log, "SHUTDOWN_NEGATIVE_HISTORY", r"[0-9]+:[0-9a-f]{64}").split(":")
    result["shutdown_negative_history"] = {"count": int(negative_count), "digest": negative_digest}
    terminal_history = result["oracles"]["control"]["terminal_history"]
    if int(negative_count) != terminal_history["count"] or negative_digest == terminal_history["digest"]:
        raise ValueError("after-DONE control requires equal work and distinct terminal history")
    if any(result["seeds"][key] != result["oracles"][key] for key in ("work", "shutdown_work")) or result["seeds"]["entropy"][0] != observed.split()[7]:
        raise ValueError("seed evidence does not match baseline continuation")
    return result


def checked_receipt(path, artifact, kind):
    record = Q.read(path)
    Q.fields(record, "version cell artifact kind host log_sha256 evidence cut")
    Q.fields(record["host"], "instance_id hostname kernel vendor cpuinfo")
    Q.host_instance_id(record["host"]["instance_id"])
    if record["host"]["vendor"] not in VENDORS:
        raise ValueError("unknown x86 host vendor")
    if set(re.findall(r"^vendor_id\s*:\s*(\S+)", record["host"]["cpuinfo"], re.MULTILINE)) != {record["host"]["vendor"]}:
        raise ValueError("receipt vendor does not match retained CPU inventory")
    if record["version"] != VERSION or record["cell"] != cell() or record["artifact"] != artifact or record["kind"] != kind:
        raise ValueError("mismatched Linux continuation receipt")
    log = path.parent / "execution.log"
    if Q.digest(log) != record["log_sha256"] or evidence(log.read_text(), kind) != record["evidence"]:
        raise ValueError("receipt does not match retained execution log")
    if kind == "import" and record["evidence"]["target_vendor"] != record["host"]["vendor"]:
        raise ValueError("import target vendor does not match retained CPU inventory")
    Q.fields(record["cut"], " ".join(CUT_FILES))
    if any(not isinstance(value, str) or not re.fullmatch("[0-9a-f]{64}", value) for value in record["cut"].values()):
        raise ValueError("invalid snapshot identities")
    if kind == "local":
        expected_reused = "refused-amd-unchanged-usable" if record["host"]["vendor"] == "AuthenticAMD" else "matched"
        if record["evidence"]["reused"] != expected_reused:
            raise ValueError("reused restore outcome does not match the host vendor contract")
        if hashes(path.parent / "cut", CUT_FILES) != record["cut"]:
            raise ValueError("snapshot identity mismatch")
        if (path.parent / "cut/observation.txt").read_text() != record["evidence"]["observation"]:
            raise ValueError("snapshot expected observation mismatch")
        for name, oracles in (("oracles.txt", record["evidence"]["oracles"]), ("control-oracles.txt", record["evidence"]["oracles"]["control"])):
            words = (path.parent / "cut" / name).read_text().split()
            if len(words) != 16:
                raise ValueError("snapshot oracle schema mismatch")
            for role, index in (("ready", 0), ("done", 4), ("terminal", 10)):
                if words[index] != oracles[role + "_state"] or int(words[index + 3]) != oracles[role + "_vns"]:
                    raise ValueError("snapshot whole-state/time oracle mismatch")
                if name == "control-oracles.txt" and {"count": int(words[index + 1]), "digest": words[index + 2]} != oracles[role + "_history"]:
                    raise ValueError("snapshot normalized-history oracle mismatch")
            if any(work(words[index] + ":" + words[index + 1]) != oracles[key]
                   for key, index in (("work", 8), ("shutdown_work", 14))):
                raise ValueError("snapshot work oracle mismatch")
    return record


def host_summary(cpuinfo):
    first = lambda key: (re.findall(rf"^{key}\s*:\s*(.*)$", cpuinfo, re.MULTILINE) or ["unknown"])[0]
    return (f"X3 host: {first('vendor_id')} {first('model name')} family {first('cpu family')} "
            f"model {first('model')} stepping {first('stepping')} microcode {first('microcode')} "
            f"kernel {platform.release()}")


def execute(command, environment, log, tail=40):
    try:
        with log.open("w") as stream:
            subprocess.run(command, env=environment, stdout=stream, stderr=subprocess.STDOUT, timeout=1800, check=True)
    except subprocess.SubprocessError:
        lines = log.read_text(errors="replace").splitlines()[-tail:] if log.exists() else []
        print("\n".join([f"Last {len(lines)} lines of {log}:", *lines]), file=sys.stderr, flush=True)
        raise


def run(directory, output, host_id_file, exported=None):
    artifact = identity(directory)
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise ValueError("unrun: Linux x86-64 KVM required")
    cpuinfo = Path("/proc/cpuinfo").read_text()
    vendors = set(re.findall(r"^vendor_id\s*:\s*(\S+)", cpuinfo, re.MULTILINE))
    if len(vendors) != 1:
        raise ValueError("missing or inconsistent host vendor")
    kind = "import" if exported else "local"
    prior = checked_receipt(exported / "receipt.json", artifact, "local") if exported else None
    output.mkdir(parents=True, exist_ok=False)
    executable = directory / EXECUTABLE
    executable.chmod(executable.stat().st_mode | 0o111)
    environment = {key: value for key, value in os.environ.items() if not key.startswith("X3_")}
    environment["X3_ARTIFACTS"] = str(directory.resolve())
    environment["X3_IMPORT" if exported else "X3_EXPORT"] = str((exported / "cut" if exported else output / "cut").resolve())
    log = output / "execution.log"
    print(host_summary(cpuinfo), flush=True)
    execute([str(executable.resolve()), TEST, "--ignored", "--exact", "--nocapture", "--test-threads=1"],
            environment, log)
    Q.write(output / "receipt.json", {"version": VERSION, "cell": cell(), "artifact": artifact, "kind": kind,
        "host": {"instance_id": Q.host_instance_id(host_id_file.read_text().strip()), "hostname": platform.node(),
                 "kernel": platform.release(), "vendor": vendors.pop(), "cpuinfo": cpuinfo},
        "log_sha256": Q.digest(log), "evidence": evidence(log.read_text(), kind),
        "cut": prior["cut"] if prior else hashes(output / "cut", CUT_FILES)})


class Inconclusive(ValueError):
    pass


def compare(directory, exported, receipts, output):
    verdict = {"version": VERSION, "cell": None, "outcome": "failed", "imports": []}
    try:
        verdict["cell"] = cell()
        artifact = identity(directory)
        original = checked_receipt(exported, artifact, "local")
        source_class = (exported.parent / "cut/host-class.txt").read_text()
        source_vendor = original["host"]["vendor"]
        seen = {original["host"]["instance_id"]}
        same_vendor_matches = 0
        for path in receipts:
            imported = checked_receipt(path, artifact, "import")
            host, evidence = imported["host"], imported["evidence"]
            if host["instance_id"] in seen or imported["cut"] != original["cut"]:
                raise ValueError("duplicate host or substituted snapshot")
            seen.add(host["instance_id"])
            status = evidence["import"]
            if evidence["source_class"] != source_class:
                raise ValueError("import source class differs from retained snapshot source")
            if evidence["source_vendor"] != source_vendor:
                raise ValueError("import source vendor differs from the exporting host")
            if (host["vendor"] != source_vendor) != (status == "refused-host-vendor-unchanged"):
                raise ValueError("cross-vendor import did not end in the host CPU vendor refusal")
            if status == "matched" and evidence["observation"] != original["evidence"]["observation"]:
                verdict["outcome"] = "diverged"
                raise ValueError("cross-host guest observation contradiction")
            if status == "matched" and evidence["oracles"] != original["evidence"]["oracles"]:
                verdict["outcome"] = "diverged"
                raise ValueError("cross-host whole-state/history contradiction")
            same_vendor_matches += status == "matched"
            verdict["imports"].append({"host": host, "outcome": status})
        if len(receipts) < verdict["cell"]["minimum_import_hosts"]:
            raise ValueError("fewer distinct import hosts than the registry requires")
        required = verdict["cell"]["minimum_same_vendor_matches"]
        if same_vendor_matches < required:
            verdict["outcome"] = "inconclusive"
            raise Inconclusive(f"{same_vendor_matches} same-vendor imports matched; {required} required")
        verdict.update(outcome="matched", artifact=artifact, exporter=original["host"], cut=original["cut"])
    except (ValueError, OSError) as error:
        verdict["reason"] = str(error)
        raise
    finally:
        Q.write(output, verdict)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("bundle")
    build.add_argument("directory", type=Path)
    build.add_argument("--kernel", type=Path, required=True)
    build.add_argument("--initramfs", type=Path, required=True)
    execute = commands.add_parser("run")
    execute.add_argument("directory", type=Path)
    execute.add_argument("output", type=Path)
    execute.add_argument("--host-id-file", type=Path, required=True)
    execute.add_argument("--import-from", type=Path)
    execute.add_argument("--ignored", action="store_true", required=True)
    execute.add_argument("--test", choices=[f"{EXECUTABLE}::{TEST}"], required=True)
    check = commands.add_parser("compare")
    check.add_argument("directory", type=Path)
    check.add_argument("exported", type=Path)
    check.add_argument("output", type=Path)
    check.add_argument("receipts", type=Path, nargs="+")
    args = parser.parse_args()
    try:
        if args.command == "bundle":
            bundle(args.directory, args.kernel, args.initramfs)
        elif args.command == "run":
            run(args.directory, args.output, args.host_id_file, args.import_from)
        else:
            compare(args.directory, args.exported, args.receipts, args.output)
    except Inconclusive as error:
        print(f"Linux continuation qualification inconclusive: {error}", file=sys.stderr)
        return 2
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print(f"Linux continuation qualification refused: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
