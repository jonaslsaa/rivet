#!/usr/bin/env python3
"""D17 merge preflight. Emit a pinned Git range and gate.sh runner names.

Both ledgers participate in selection: deleting/renaming a path or moving a
glob must not remove its old obligations. Only runner names go to stdout.
"""
import argparse
import json
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

import coverage_ledger
import rust_scan
import verify_debt as debt
import verify_ledger as ledger


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], cwd=ledger.REPO).decode("utf-8")


def git_range() -> str:
    if git("status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none"):
        raise ValueError("expected a clean checkout at the exact commit under test")
    head = git("rev-parse", "--verify", "HEAD^{commit}").strip()
    bases = git("merge-base", "--all", "refs/remotes/origin/main", head).splitlines()
    if len(bases) != 1:
        raise ValueError("expected one merge base with origin/main")
    return f"{bases[0]}..{head}"


def changed_paths(span: str) -> set[str]:
    # Deliberately present renames as a deletion and an addition. --name-only
    # with rename detection enabled would omit the old path (and its rows).
    data = git("diff", "--no-renames", "--no-ext-diff", "--ignore-submodules=none",
               "--name-only", "-z", span, "--")
    return set(data.split("\0")[:-1])


def read_rows(rev: str) -> dict[str, dict]:
    text = git("show", f"{rev}:VERIFY.tsv")
    errors = ledger.validate_structure(text)
    if errors:
        raise ValueError(f"{rev}:VERIFY.tsv: " + "\n".join(errors))
    rows = [dict(zip(ledger.COLUMNS, line.split("\t"))) for line in text.splitlines()[1:]]
    if not rows or any(not r["id"] for r in rows):
        raise ValueError(f"{rev}:VERIFY.tsv: empty ledger or row id")
    return {r["id"]: r for r in rows}


def row_regressions(before: dict, after: dict) -> list[str]:
    errors = []
    for rid, old in before.items():
        if rid not in after:
            errors.append(f"{rid}: row disappeared")
            continue
        new = after[rid]
        if ((old["status"] == "PASS" and new["status"] != "PASS")
                or (old["status"] != "INACTIVE" and new["status"] == "INACTIVE")):
            errors.append(f"{rid}: {old['status']} -> {new['status']}")
        for key in ("corpus_n", "matched", "mismatched"):
            a, b = old[key], new[key]
            # A first measurement is welcome. Losing a measurement hides
            # regressions, including replacing a known zero with '-'.
            if a == "-":
                continue
            if b == "-" or (int(b) > int(a) if key == "mismatched" else int(b) < int(a)):
                errors.append(f"{rid}: {key} {a} -> {b}")
    return errors


def share_regressions(before: dict, after: dict) -> list[str]:
    # D19 defines no machine-readable registration for an owning issue yet.
    # Do not grant an implicit allowance for newly uncovered lines.
    errors = []
    for name, old in before.items():
        if name == "TOTAL":
            continue
        new = after.get(name, {"loc": 0, "debt_loc": 0})
        a = old["loc"] - old["debt_loc"]
        b = new["loc"] - new["debt_loc"]
        if b * old["loc"] < a * max(new["loc"], 1):
            errors.append(f"{name}: verified LOC share {a}/{old['loc']} -> {b}/{new['loc']}")
    return errors


def check_ops(rows: dict, steps: set[str], stream) -> None:
    """Require actual live execution for triggered and ledger-PASS ops.

    ops live deliberately excludes fully unported handlers from its process
    verdict. The JSON Lines reports distinguish those from executed rows.
    """
    reports = {}
    for line in stream:
        print(line, end="")
        report = json.loads(line)
        key = report["op"], report["mode"]
        if key in reports:
            raise ValueError(f"duplicate op result: {key}")
        reports[key] = report
    for rid, row in rows.items():
        op = ledger.OP_ROW_RE.match(rid)
        if not op:
            continue
        mode = "live" if op[2] == "live" else "recorded-vs-live"
        result = reports.get((op[1], mode))
        if not result or str(result["declared"]) != row["corpus_n"]:
            raise ValueError(f"{rid}: missing {mode} report or wrong input count")
        if (mode == "live" and row["status"] != "PASS" and f"op:{op[1]}" not in steps
                and row["matched"] in ("-", "0")
                and result["status"] == "UNVERIFIED" and result["executed"] == 0
                and result["unavailable"] == result["declared"]):
            # Respect the ops CLI's exception only for fully unported,
            # unselected rows. Freshness of their Paper answers is mandatory.
            continue
        if result["status"] != "PASS" or result["executed"] <= 0 or not result["negative_detected"]:
            raise ValueError(f"{rid}: {mode} did not pass with executed inputs and a negative control")
        if mode == "live" and row["matched"] != "-" and result["matched"] < int(row["matched"]):
            raise ValueError(f"{rid}: fewer matches than the committed ledger")


HUBS = {coverage_ledger.norm(Path(p).stem) for p in coverage_ledger.HUBS}
DEFINITION = re.compile(r"\b(?:struct|enum|union|trait)\s+(?:r#)?(\w+)")


def hub_definitions(files: dict, read) -> Counter:
    """The merge base is the shrinking allow-list for duplicate Appendix A types."""
    definitions = Counter()
    for path in files:
        code = rust_scan.strip_test_code(rust_scan.blank_comments_and_strings(read(path)))
        for name in DEFINITION.findall(code):
            key = coverage_ledger.norm(name)
            if key in HUBS:
                definitions[key, path] += 1
    return definitions


def source_regressions(base: str, changed: set[str], before: dict | None = None,
                       after: dict | None = None) -> list[str]:
    """T0 checks hub definitions. T1 also compares debt with each revision's own ledger."""
    if "VERIFY.tsv" not in changed and not any(
            p.startswith("crates/") and p.endswith(".rs") for p in changed):
        return []

    def current(p):
        return (ledger.REPO / p).read_text(encoding="utf-8", errors="replace")

    def previous(p):
        # Unchanged files at this clean HEAD are also the base bytes. Read
        # changed/deleted ones from Git, never check out or execute base code.
        return git("show", f"{base}:{p}") if p in changed else current(p)

    def measure(tracked, read, rows):
        files = debt.production_files(tracked, read)
        hubs = hub_definitions(files, read)
        if rows is None:
            return {}, hubs
        live, thin, dead = debt.allocate(list(rows.values()), files, set(tracked))
        if dead:
            raise ValueError("unmatched rust_globs: " + ", ".join(dead))
        return debt.table(files, live, thin), hubs

    old_files = git("ls-tree", "-r", "-z", "--name-only", base).split("\0")[:-1]
    old, allowed = measure(old_files, previous, before)
    new, definitions = measure(ledger.git_files(), current, after)
    errors = share_regressions(old, new)
    counts = Counter(name for name, _ in definitions.elements())
    for name, path in sorted(definitions - allowed):
        if counts[name] > 1:
            errors.append(f"{path}: new duplicate definition of hub {name}")
    return errors


# Named gate steps, never a command from a ledger cell. The workspace test
# pass includes the T0 goldens, recorded ops and ignored release replays.
RUNNERS = {
    "anvil.v1a": "anvil", "arena.harness": "arena", "capture.join": "capture",
    "generated-full": "generated", "hash.diff": "hash", "hash.paper": "hash",
    "hash.selftest": "hash", "reference.selftest": "reference", "regen.probes": "regen",
    "scenario.join.paper": "scenarios", "scenario.join.both": "scenarios",
    "scenario.move.both": "scenarios", "scenario.dwell": "full", "scenario.kick": "full",
    "scenario.loaded-world": "loaded-world", "scenario.recenter": "recenter",
    "scenario.generated-world": "generated-world",
    **{f"oracle.verify.{kind}": "verify" for kind in ("all-kinds", "m0", "m2", "full")},
    **{f"parity.{op}": "reference" for op in (
        "component.json", "idem", "nbt.decode", "nbt.encode", "snbt.parse")},
    **{f"codegen.probe-{name}": "codegen" for name in (
        "biomes-tags", "block-behaviors", "block-states", "feature-data", "worldgen")},
}


def probe_runner(script: str) -> str:
    if script == "tools/rivet-reference-oracle/run.sh":
        return "probe:rivet-reference-oracle"
    if not re.fullmatch(r"tools/rivet-oracle/scripts/run_[a-z0-9_]+\.sh", script):
        raise ValueError(f"unknown probe script {script}")
    return "probe:" + Path(script).stem


def runner(row: dict) -> str:
    rid = row["id"]
    if rid in RUNNERS:
        return RUNNERS[rid]
    if rid.startswith("arena.") and row["mechanism"] == ledger.ARENA_MECHANISM:
        return "arena"
    if rid.startswith("probe.") and row["mechanism"].startswith("probe:"):
        return probe_runner(row["mechanism"].removeprefix("probe:"))
    if rid.startswith("oracle-kind.") and rid[12:] in ledger.ORACLE_KINDS:
        return "fixtures"
    if rid.startswith("golden.") and rid[7:] in ledger.GOLDENS:
        return "workspace"
    op = ledger.OP_ROW_RE.match(rid)
    if op and op[1] in ledger.OP_SURFACES:
        return f"op:{op[1]}"
    if rid == "junit.census":
        raise ValueError("junit.census: Paper JUnit requires the JVM adapter (INACTIVE)")
    raise ValueError(f"{rid}: no executable merge runner for {row['mechanism']}")


def probe_impacts(paths: set[str], steps: set[str]) -> set[str]:
    """Include producer inputs even when no Rust source changed."""
    if ledger.PROBES_TSV in paths:
        steps.add("regen")
    java = {p for p in paths if p.endswith(".java")}
    covered = set()
    for row in ledger.probe_table():
        script = row["script"]
        inputs = [a.rstrip("/") + "/" for a in row["args"].split() if "/" in a]
        hits = paths.intersection([script, *row["outputs"].split(",")])
        hits.update(p for p in paths if any(p.startswith(prefix) for prefix in inputs))
        if java:
            text = (ledger.REPO / script).read_text(encoding="utf-8")
            hits.update(p for p in java if Path(p).name in text)
        if hits:
            steps.add(probe_runner(script))
            covered.update(hits)
    return covered


def select(paths: set[str], before: dict, after: dict) -> set[str]:
    steps = {"reference", "workspace"}
    covered = probe_impacts(paths, steps)
    tracked = ledger.git_files()
    for rid, row in after.items():
        hits = set()
        for version in (before.get(rid, row), row):
            for glob in version["rust_globs"].split(";"):
                if glob != "-":
                    hits.update(filter(debt.glob_regex(glob).match, paths))
            for fixture in version["fixtures"].split(";"):
                if fixture != "-":
                    hits.update(p for p in paths if p == fixture or p.startswith(fixture + "/"))
        if not hits:
            continue
        step = runner(row)
        fixtures = row["fixtures"].split(";")
        if rid == "generated-full":
            fixtures.extend(f"{fixtures[0]}/{name}" for name in
                            ("contract.json", "server-normal-full.properties"))
        if rid in ("hash.paper", "hash.diff"):
            fixtures.append(f"{fixtures[0]}/manifest.json")
        if step == "fixtures" and rid != "oracle-kind.m0-chunks":
            # The generic oracle discovers each kind by its manifest. A
            # surviving directory with no manifest would disappear silently.
            fixtures.append(f"{fixtures[0]}/manifest.json")
        for fixture in fixtures:
            if fixture != "-" and (not ledger.is_tracked(fixture, tracked)
                                   or not (ledger.REPO / fixture).exists()):
                raise ValueError(f"{rid}: missing tracked fixture {fixture}")
        print(f"  {rid} -> {step} ({', '.join(sorted(hits))})", file=sys.stderr)
        steps.add(step)
        covered.update(hits)

    for path in paths:
        if path == ledger.PROBES_TSV or path in ("COVERAGE.tsv", "VERIFY.tsv"):
            continue
        if path.startswith(("tools/rivet-reference-oracle/fixtures/ops/",
                            "tools/rivet-reference-oracle/src/")):
            steps.add("probe:rivet-reference-oracle")
        elif path.startswith("tools/rivet-codegen/") and path.endswith((".java", ".rs")):
            steps.add("codegen")
        elif path.startswith("tools/rivet-oracle/arenas/"):
            steps.add("arena")
        elif path.startswith("tools/rivet-oracle/fixtures/") and path not in covered:
            raise ValueError(f"{path}: no producer or verification row for fixture")
        elif path in covered or path == "README.md" or re.fullmatch(r"docs/[^/]+\.md", path):
            continue
        else:
            print(f"  {path}: unknown impact, requiring the full gate", file=sys.stderr)
            steps.add("full")
    return steps


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-range", help="confirm that the tested Git range is still current")
    mode.add_argument("--check-ops", help="validate live-op execution against the merge plan")
    mode.add_argument("--hubs-only", action="store_true", help="T0 single-definition check")
    args = parser.parse_args()
    if args.check_ops is not None:
        check_ops(read_rows("HEAD"), set(args.check_ops.split()), sys.stdin)
        return
    span = git_range()
    if args.check_range is not None:
        if args.check_range != span:
            raise ValueError("merge base or HEAD moved during the gate")
        return
    base, head = span.split("..")
    print(f"origin/main...HEAD = {span}", file=sys.stderr)
    paths = changed_paths(span)
    if args.hubs_only:
        errors = source_regressions(base, paths)
        if errors:
            raise ValueError("\n".join(errors))
        return
    before, after = read_rows(base), read_rows(head)
    errors = row_regressions(before, after)
    errors.extend(source_regressions(base, paths, before, after))
    if errors:
        raise ValueError("\n".join(errors))
    steps = select(paths, before, after)
    print(span, *sorted(steps))


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, KeyError, TypeError, ValueError) as error:
        sys.exit(f"merge: {error}")
