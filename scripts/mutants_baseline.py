#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Compare cargo-mutants survivors with the committed baseline of known survivors.

A survivor is a missed or timed-out mutant. Its key is the source file, the
enclosing function as cargo-mutants names it and the mutation description,
without line, column or whether it was missed or timed out, so a mutant that
flips between the two under load keeps its key. A baseline line is
`count<TAB>file<TAB>function<TAB>mutation`; `count` is how many survivors share
the key. `docs/WORKFLOWS.md` describes the rule.
"""

from __future__ import annotations

import argparse
import collections
import glob
import json
import os
import re
import sys
from pathlib import Path
from typing import Iterable

ROOT = Path(__file__).resolve().parent.parent
BASELINE_DIR = ROOT / ".cargo" / "mutants-baseline"
FAMILIES = ("consonance", "sdk", "harmony")
SURVIVORS = ("MissedMutant", "Timeout")
LOCATION = re.compile(r"^(?P<file>.+?):\d+:\d+: ")
SHARD_FILE = "shard.json"
SURVIVOR_FILE = "survivors.tsv"

Key = tuple[str, str, str]


class Incomplete(Exception):
    pass


def escape(text: str) -> str:
    return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n")


def survivor_key(outcome: dict) -> Key | None:
    scenario = outcome.get("scenario")
    if outcome.get("summary") not in SURVIVORS or not isinstance(scenario, dict) or "Mutant" not in scenario:
        return None
    mutant = scenario["Mutant"]
    name = mutant["name"]
    match = LOCATION.match(name)
    if not match or match["file"] != mutant["file"]:
        raise ValueError(f"unexpected mutant name {name!r}")
    function = (mutant.get("function") or {}).get("function_name") or "-"
    return (escape(mutant["file"]), escape(function), escape(name[match.end():]))


def read_outcomes(path: Path) -> tuple[collections.Counter, int]:
    try:
        data = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        raise Incomplete(f"{path}: {error}") from error
    outcomes = data.get("outcomes", [])
    baseline = [item for item in outcomes if item.get("scenario") == "Baseline"]
    if baseline and baseline[0].get("summary") != "Success":
        raise Incomplete(f"{path}: the unmutated baseline did not pass")
    mutants = [item for item in outcomes
               if isinstance(item.get("scenario"), dict) and "Mutant" in item["scenario"]]
    total = data.get("total_mutants")
    if total != len(mutants):
        raise Incomplete(f"{path}: {len(mutants)} of {total} mutants have an outcome")
    if not mutants:
        raise Incomplete(f"{path}: the shard tested no mutants")
    survivors = collections.Counter()
    for item in mutants:
        key = survivor_key(item)
        if key is not None:
            survivors[key] += 1
    return survivors, total


def parse_baseline(text: str, source: str = "baseline") -> collections.Counter:
    entries = collections.Counter()
    for number, line in enumerate(text.splitlines(), 1):
        if not line:
            continue
        fields = line.split("\t")
        if len(fields) != 4 or not fields[0].isdigit() or int(fields[0]) < 1 or not all(fields[1:]):
            raise ValueError(f"{source}:{number}: expected count, file, function and mutation")
        key = (fields[1], fields[2], fields[3])
        if key in entries:
            raise ValueError(f"{source}:{number}: duplicate entry")
        entries[key] = int(fields[0])
    return entries


def read_baseline(path: Path) -> collections.Counter:
    if not path.exists():
        return collections.Counter()
    return parse_baseline(path.read_text(), str(path))


def format_entries(entries: collections.Counter) -> str:
    lines = [f"{count}\t" + "\t".join(key)
             for key, count in sorted(entries.items())
             if count > 0]
    return "".join(line + "\n" for line in lines)


def excess(survivors: collections.Counter, baseline: collections.Counter) -> collections.Counter:
    return collections.Counter({key: count - baseline[key]
                                for key, count in survivors.items() if count > baseline[key]})


def describe(entries: collections.Counter) -> list[str]:
    return [f"{count} {key[0]} {key[1]}: {key[2]}" for key, count in sorted(entries.items())]


def summarize(lines: Iterable[str]) -> None:
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    text = "\n".join(lines) + "\n"
    print(text, end="")
    if summary:
        with open(summary, "a") as handle:
            handle.write(text)


def shard_command(args: argparse.Namespace) -> int:
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    index, count = (int(part) for part in args.shard.split("/"))
    survivors, total = read_outcomes(Path(args.mutants_out) / "outcomes.json")
    (out / SURVIVOR_FILE).write_text(format_entries(survivors))
    (out / SHARD_FILE).write_text(json.dumps(
        {"family": args.family, "shard": index, "shards": count, "mutants": total}) + "\n")
    baseline = read_baseline(Path(args.baseline))
    new = excess(survivors, baseline)
    title = f"### Mutation testing: {args.family} shard {index}/{count}"
    if not new:
        summarize([title, f"{total} mutants; every survivor is in the baseline."])
        return 0
    lines = [title, f"{sum(new.values())} survivors are not in the baseline:", "```",
             *describe(new), "```"]
    if args.record:
        summarize(lines + ["Record mode: not failing."])
        return 0
    summarize(lines)
    return 1


def aggregate_command(args: argparse.Namespace) -> int:
    merged = collections.Counter()
    seen: dict[int, Path] = {}
    tested: dict[int, int] = {}
    problems = []
    for path in sorted(Path(p) for p in glob.glob(args.shard_glob)):
        directory = path.parent
        try:
            meta = json.loads(path.read_text())
            if meta["family"] != args.family or meta["shards"] != args.shards:
                problems.append(f"{directory}: belongs to {meta['family']} {meta['shards']} shards")
                continue
            if meta["shard"] in seen:
                problems.append(f"{directory}: shard {meta['shard']} reported twice")
                continue
            merged.update(parse_baseline((directory / SURVIVOR_FILE).read_text(), str(directory)))
            seen[meta["shard"]] = directory
            tested[meta["shard"]] = meta["mutants"]
        except (OSError, ValueError, KeyError) as error:
            problems.append(f"{directory}: {error}")
    missing = sorted(set(range(args.shards)) - set(seen))
    if missing:
        problems.append("no complete result from shard " + ", ".join(map(str, missing)))
    else:
        problems += uneven(tested)
    if args.write and not problems:
        Path(args.write).parent.mkdir(parents=True, exist_ok=True)
        Path(args.write).write_text(format_entries(merged))
    baseline = read_baseline(Path(args.baseline))
    new = excess(merged, baseline)
    lines = [f"## Mutation testing: {args.family}"]
    failed = False
    if problems:
        failed = True
        lines += ["The run is incomplete, so it cannot pass:", *[f"- {item}" for item in problems]]
    if new:
        failed = failed or not args.record
        lines += [f"{sum(new.values())} survivors are not in the baseline:", "```", *describe(new), "```"]
    if not problems:
        removable = excess(baseline, merged)
        if removable:
            lines += [f"{sum(removable.values())} baseline entries were not reproduced and can be removed:",
                      "```", *describe(removable), "```"]
    if not problems and not new:
        lines.append(f"All {args.shards} shards completed; every survivor is in the baseline.")
    if args.record:
        lines.append("Record mode: the merged survivors are the recorded baseline.")
    summarize(lines)
    return 1 if failed else 0


def uneven(tested: dict[int, int]) -> list[str]:
    """Round-robin sharding deals mutant i to shard i mod N, so the shard sizes
    of one complete run differ by at most one and the larger shards come first.
    Any other split means the shards did not test the same mutant list."""
    total, shards = sum(tested.values()), len(tested)
    expected = {index: total // shards + (index < total % shards) for index in tested}
    if tested == expected:
        return []
    return [f"shard sizes {[tested[i] for i in sorted(tested)]} are not a round-robin split of {total} mutants"]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    shard = sub.add_parser("shard", help="check one shard's survivors against the baseline")
    shard.add_argument("--family", choices=FAMILIES, required=True)
    shard.add_argument("--shard", required=True, help="the cargo-mutants shard, as K/N")
    shard.add_argument("--mutants-out", required=True, help="the mutants.out directory")
    shard.add_argument("--out", required=True, help="where to write the shard's survivors")
    shard.add_argument("--baseline")
    shard.add_argument("--record", action="store_true")
    aggregate = sub.add_parser("aggregate", help="merge every shard and compare with the baseline")
    aggregate.add_argument("--family", choices=FAMILIES, required=True)
    aggregate.add_argument("--shards", type=int, required=True)
    aggregate.add_argument("--shard-glob", required=True, help=f"glob matching each shard's {SHARD_FILE}")
    aggregate.add_argument("--baseline")
    aggregate.add_argument("--write", help="write the merged survivors in baseline format")
    aggregate.add_argument("--record", action="store_true")
    args = parser.parse_args(argv)
    if args.baseline is None:
        args.baseline = str(BASELINE_DIR / f"{args.family}.tsv")
    try:
        if args.command == "shard":
            return shard_command(args)
        return aggregate_command(args)
    except Incomplete as error:
        summarize([f"### Mutation testing: {args.family}", f"Incomplete result: {error}"])
        return 1


if __name__ == "__main__":
    sys.exit(main())
