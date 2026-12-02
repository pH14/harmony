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
FAILED_WRITE = "disk: a fail-once window failed a plain write"
FAILED_FLUSH = "disk: a fail-once window failed a flush"
STEP_TOLERANCE_SECONDS = 0.05
EXPECTED = {
    "write": {
        "failed": "the 1st plain write: WRITE ",
        "remounts": 0,
        "messages": STEPS + ["after the restart the read finds pattern A"],
        "disk": {FAILED_WRITE},
        "power_loss_step": 5,
    },
    "flush": {
        "failed": "the 1st flush: WRITE|PREFLUSH ",
        "remounts": 0,
        "messages": STEPS + ["after the restart the read finds pattern B"],
        "disk": {FAILED_FLUSH},
        "power_loss_step": 5,
    },
    "commit": {
        "failed": "the 1st flush: WRITE|FUA|META ",
        "remounts": 1,
        "messages": [
            "step 1: write A and fsync: ok",
            "step 3: write B and fsync: input/output error",
            "step 4: the read finds pattern B",
            "step 5: fdatasync: ok",
            "after the restart the read finds pattern B",
        ],
        "disk": {FAILED_FLUSH},
        "power_loss_step": 5,
    },
    "then-power-loss": {
        "failed": "the 1st plain write: WRITE ",
        "remounts": 0,
        "messages": STEPS + ["after the restart the read finds pattern A"],
        "disk": {FAILED_WRITE},
        "power_loss_step": 3,
        "failed_step": 3,
        "step_seconds": (3, (300 + 256 + 300) / 100),
    },
}


def step_lines(replay, text):
    return [
        (step["step"], line.strip())
        for step in replay["timeline"]
        for line in step["console"].splitlines()
        if text in line
    ]


def lines(replay, text):
    return [line for _, line in step_lines(replay, text)]


def check(directory, input_name, expected):
    report = json.loads((directory / input_name / "report.json").read_text())
    replays = report["replays"]
    problems = []
    if len(replays) != 2:
        problems.append(f"{len(replays)} replays instead of 2")
    seen = []
    for replay in replays:
        run = replay["run"]
        failed = lines(replay, "fail-once disk")
        seen.append((failed, sorted(replay["sometimes"])))
        print(f"{input_name} replay {run}: state {replay['state_hash']}")
        for line in failed:
            print(f"  {line}")
        for message in sorted(replay["sometimes"]):
            print(f"  sometimes: {message}")
        if replay["violations"]:
            problems.append(f"replay {run} violations: {replay['violations']}")
        if len(failed) != 1 or "failed request" not in failed[0] or expected["failed"] not in failed[0]:
            problems.append(f"replay {run} fail-once lines: {failed}")
        remounted = lines(replay, "failed disk remounted")
        for line in remounted:
            print(f"  {line}")
        if len(remounted) != expected["remounts"]:
            problems.append(f"replay {run} remounted the disk {len(remounted)} times: {remounted}")
        ordered = lines(replay, "node 0 ")
        if failed and remounted and ordered.index(failed[0]) > ordered.index(remounted[0]):
            problems.append(f"replay {run} logged the remount before the failed request")
        cuts = step_lines(replay, "power loss node 0")
        for step, line in cuts:
            print(f"  step {step}: {line}")
        if [step for step, _ in cuts] != [expected["power_loss_step"]]:
            problems.append(f"replay {run} power losses {cuts}, expected one in step {expected['power_loss_step']}")
        elif failed and ordered.index(failed[0]) > ordered.index(cuts[0][1]):
            problems.append(f"replay {run} cut the power before the fail-once table left")
        if "failed_step" in expected:
            steps = [step for step, _ in step_lines(replay, "fail-once disk")]
            if steps != [expected["failed_step"]]:
                problems.append(f"replay {run} logged the failed request in steps {steps}")
        if "step_seconds" in expected:
            step, seconds = expected["step_seconds"]
            moments = {entry["step"]: entry["observation"]["moment"] for entry in replay["timeline"]}
            took = (moments[step] - moments[step - 1]) / 1e9
            print(f"  step {step} took {took:.3f} s")
            if abs(took - seconds) > STEP_TOLERANCE_SECONDS:
                problems.append(f"replay {run} step {step} took {took:.3f} s instead of {seconds:.2f} s")
        missing = [message for message in expected["messages"] if message not in replay["sometimes"]]
        if missing:
            problems.append(f"replay {run} is missing {missing}")
        disk = {message for message in replay["sometimes"] if message.startswith("disk: ")}
        if disk != expected["disk"]:
            problems.append(f"replay {run} disk assertions {sorted(disk)}, expected {sorted(expected['disk'])}")
    if len(seen) == 2 and seen[0] != seen[1]:
        problems.append("the replays differ in the fail-once line or the messages")
    if len(replays) == 2 and replays[0]["state_hash"] != replays[1]["state_hash"]:
        problems.append("the replays end in different states")
    return problems


def main():
    if len(sys.argv) != 2:
        print("usage: check.py OUTPUT_DIR", file=sys.stderr)
        return 2
    directory = pathlib.Path(sys.argv[1])
    problems = []
    for input_name, expected in EXPECTED.items():
        problems += [f"{input_name}: {problem}" for problem in check(directory, input_name, expected)]
    for problem in problems:
        print(f"FAIL {problem}")
    if not problems:
        print("PASS")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
