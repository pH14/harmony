#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
import json
import pathlib
import sys

STEPS = [
    "step 1: write A and fsync: ok",
    "step 3: write B and fdatasync: input/output error",
    "step 4: the read finds pattern B",
    "step 5: fdatasync: ok",
]
EXPECTED = {
    "write": {
        "failed": "the 1st plain write: WRITE ",
        "messages": STEPS + ["after the restart the read finds pattern A"],
    },
    "flush": {
        "failed": "the 1st flush: ",
        "messages": STEPS + ["after the restart the read finds pattern B"],
    },
}


def lines(replay, text):
    return [
        line.strip()
        for step in replay["timeline"]
        for line in step["console"].splitlines()
        if text in line
    ]


def check(directory, class_name, expected):
    report = json.loads((directory / class_name / "report.json").read_text())
    replays = report["replays"]
    problems = []
    if len(replays) != 2:
        problems.append(f"{len(replays)} replays instead of 2")
    seen = []
    for replay in replays:
        run = replay["run"]
        failed = lines(replay, "fail-once disk")
        seen.append((failed, sorted(replay["sometimes"])))
        print(f"{class_name} replay {run}: state {replay['state_hash']}")
        for line in failed:
            print(f"  {line}")
        for message in sorted(replay["sometimes"]):
            print(f"  sometimes: {message}")
        if replay["violations"]:
            problems.append(f"replay {run} violations: {replay['violations']}")
        if len(failed) != 1 or "failed request" not in failed[0] or expected["failed"] not in failed[0]:
            problems.append(f"replay {run} fail-once lines: {failed}")
        remounted = lines(replay, "failed disk remounted")
        if remounted:
            problems.append(f"replay {run} remounted the disk: {remounted}")
        missing = [message for message in expected["messages"] if message not in replay["sometimes"]]
        if missing:
            problems.append(f"replay {run} is missing {missing}")
    if len(seen) == 2 and seen[0] != seen[1]:
        problems.append("the replays differ in the fail-once line or the messages")
    return problems


def main():
    if len(sys.argv) != 2:
        print("usage: check.py OUTPUT_DIR", file=sys.stderr)
        return 2
    directory = pathlib.Path(sys.argv[1])
    problems = []
    for class_name, expected in EXPECTED.items():
        problems += [f"{class_name}: {problem}" for problem in check(directory, class_name, expected)]
    for problem in problems:
        print(f"FAIL {problem}")
    if not problems:
        print("PASS")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
