#!/usr/bin/env python3
"""D17 gate tests. Run with python3 scripts/test_merge_gate.py."""

import contextlib
import io
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import merge_gate as gate
import verify_ledger as ledger
from test_verify_ledger import render, row


class Scoreboard(unittest.TestCase):
    def test_each_regression_and_loss_of_a_measurement(self):
        old = row(corpus_n="12", matched="10", mismatched="2")
        for key, value in (("corpus_n", "11"), ("matched", "9"), ("mismatched", "3")):
            for bad in (value, "-"):
                with self.subTest(key=key, bad=bad):
                    errors = gate.row_regressions({"x": old}, {"x": {**old, key: bad}})
                    self.assertIn(f"x: {key}", errors[0])
        self.assertIn("row disappeared", gate.row_regressions({"x": old}, {})[0])
        for status in ("FAIL", "UNVERIFIED", "INACTIVE"):
            errors = gate.row_regressions({"x": row(status="PASS")}, {"x": row(status=status)})
            self.assertEqual(errors, [f"x: PASS -> {status}"])
        self.assertEqual(gate.row_regressions({"x": old}, {
            "x": row(corpus_n="13", matched="12", mismatched="1"),
            "new": row(status="FAIL"), "other": row(),
        }), [])

    def test_verified_share_is_per_subsystem_and_not_rounded(self):
        before = {"a": {"loc": 100000, "debt_loc": 1}, "b": {"loc": 10, "debt_loc": 9}}
        after = {"a": {"loc": 100000, "debt_loc": 2}, "b": {"loc": 10, "debt_loc": 0}}
        self.assertEqual(gate.share_regressions(before, after),
                         ["a: verified LOC share 99999/100000 -> 99998/100000"])
        self.assertEqual(gate.share_regressions(before, before), [])
        self.assertTrue(gate.share_regressions(before, {}))

    def test_only_unmeasured_pre_full_rows_can_be_dormant(self):
        for rid in ("generated-full", "hash.diff"):
            dormant = row(id=rid, status="INACTIVE", corpus_n="-")
            self.assertEqual(ledger.validate(render(dormant)), [])
            for field in ("corpus_n", "matched", "mismatched", "unavailable", "last_verified_commit"):
                with self.subTest(rid=rid, field=field):
                    errors = ledger.validate_structure(render({**dormant, field: "0"}))
                    self.assertIn(f"{rid}: INACTIVE with a recorded {field}", errors)
            for status in ("PASS", "FAIL", "UNVERIFIED"):
                with self.subTest(rid=rid, status=status):
                    before = {rid: dict(dormant, status=status)}
                    self.assertIn(f"{rid}: {status} -> INACTIVE",
                                  gate.row_regressions(before, {rid: dormant}))
        self.assertTrue(ledger.validate(render(row(id="hash.paper", status="INACTIVE"))))

    def test_live_verdict_cannot_hide_selected_unported_or_regressed_rows(self):
        rid = "op.example.live"
        rows = {rid: row(corpus_n="2"), "op.example.recorded": row(corpus_n="2")}
        fresh = dict(op="example", mode="recorded-vs-live", declared=2, executed=2,
                     status="PASS", matched=2, negative_detected=True)
        live = dict(fresh, mode="live")
        unported = dict(live, status="UNVERIFIED", matched=0, executed=0, unavailable=2,
                        negative_detected=False)

        def check(*reports, selected=True):
            steps = {"op:example"} if selected else set()
            with contextlib.redirect_stdout(io.StringIO()):
                gate.check_ops(rows, steps, map(json.dumps, reports))

        check(fresh, live)
        check(fresh, unported, selected=False)
        for reports in ((fresh,), (live,), (fresh, live, live), (fresh, unported),
                        (fresh, dict(live, declared=1)), (fresh, dict(live, negative_detected=False)),
                        (fresh, dict(live, executed=0)), (dict(fresh, status="FAIL"), live)):
            with self.subTest(reports=reports), self.assertRaises(ValueError):
                check(*reports)
        rows[rid].update(status="PASS", matched="2")
        with self.assertRaisesRegex(ValueError, "fewer matches"):
            check(fresh, dict(live, matched=1), selected=False)
        with self.assertRaisesRegex(ValueError, "did not pass"):
            check(fresh, unported, selected=False)


class Selection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = ledger.load_results(ledger.OUTPUT)

    def select(self, *paths):
        with contextlib.redirect_stderr(io.StringIO()):
            return gate.select(set(paths), self.rows, self.rows)

    def test_each_real_row_has_an_execution_path_or_an_explicit_blocker(self):
        for rid, surface in self.rows.items():
            with self.subTest(rid=rid):
                if rid == "junit.census":
                    with self.assertRaisesRegex(ValueError, "requires the JVM adapter"):
                        gate.runner(surface)
                else:
                    self.assertTrue(gate.runner(surface))
        self.assertEqual(self.select(), {"workspace", "reference"})
        self.assertEqual(self.select("docs/VERIFICATION.md"), self.select())

    def test_all_matching_rows_are_selected_even_with_an_unknown_path(self):
        steps = self.select("crates/rivet-world/src/block/bubble_column_block.rs",
                            "crates/rivet-server/src/server/network/nested/message.rs",
                            "crates/rivet-world/src/levelgen/x.rs",
                            "crates/rivet-registry/src/generated/table.rs", "build.rs")
        self.assertTrue({"arena", "probe:run_bubble_column_probe", "scenarios",
                         "generated", "hash", "codegen", "full"}.issubset(steps))
        self.assertIn("full", self.select("crates/rivet-nbt/src/new_unmapped.rs"))
        self.assertIn("fixtures", self.select("crates/rivet-nbt/src/nbt_io.rs"))
        self.assertIn("op:nbt.decode", self.select("crates/rivet-nbt/src/nbt_io.rs"))
        self.assertIn("scenarios", self.select("crates/rivet-server/src/server/network/x\ny.rs"))
        self.assertIn("anvil", self.select("crates/rivet-world/src/chunk/storage/region_file.rs"))
        level = self.select("crates/rivet-server/src/server/level/new.rs")
        self.assertTrue({"hash", "generated"}.issubset(level))
        with self.assertRaisesRegex(ValueError, "junit.census"):
            self.select("crates/rivet-ffi/src/lib.rs")

    def test_producer_inputs_and_output_ownership(self):
        for path in ("tools/rivet-oracle/scripts/run_bubble_column_probe.sh",
                     "tools/rivet-oracle/src/java/BubbleColumnProbe.java",
                     "tools/rivet-oracle/fixtures/bubble-column.jsonl"):
            self.assertIn("probe:run_bubble_column_probe", self.select(path))
        self.assertIn("probe:rivet-reference-oracle",
                      self.select("tools/rivet-reference-oracle/fixtures/ops/corpus/snbt.parse.jsonl"))
        self.assertIn("regen", self.select(ledger.PROBES_TSV))
        with self.assertRaisesRegex(ValueError, "no producer"):
            self.select("tools/rivet-oracle/fixtures/orphan.tsv")

    def test_unknown_runner_and_missing_selected_fixture_are_fatal(self):
        for rid, message in (("unknown", "no executable"), ("anvil.v1a", "missing tracked fixture")):
            rows = {rid: row(id=rid, rust_globs="src/**", fixtures="absent.json")}
            with self.assertRaisesRegex(ValueError, message):
                gate.select({"src/a.rs"}, rows, rows)
        rid = "oracle-kind.text"
        rows = {rid: row(id=rid, rust_globs="src/**", fixtures="scripts")}
        with self.assertRaisesRegex(ValueError, "scripts/manifest.json"):
            gate.select({"src/a.rs"}, rows, rows)


def write(path, text="", *, executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if executable:
        path.chmod(0o755)


def git(repo, *args):
    return subprocess.check_output(["git", *args], cwd=repo, text=True).strip()


def commit(repo):
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "fixture")
    return git(repo, "rev-parse", "HEAD")


class Gate(unittest.TestCase):
    """Real Git, worktrees, gate, selector and debt accounting. No builds or JVMs."""

    src = "crates/rivet-nbt/src/"
    runtime = "tools/rivet-oracle/work/run/versions/26.2/paper-26.2.jar"
    jars = "working/Paper/paper-server/build/libs/"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.repo = self.root / "main"
        scripts = self.repo / "scripts"
        scripts.mkdir(parents=True)
        git(self.repo, "init", "-q")
        for name in ("gate.sh", "cargo-target-dir.sh", "with-build-lock.sh", "merge_gate.py",
                     "verify_ledger.py", "verify_debt.py", "coverage_ledger.py", "check_markers.py",
                     "analyze_graph.py", "rust_scan.py", "java_scan.py"):
            shutil.copy(ledger.REPO / "scripts" / name, scripts)
        write(scripts / "test_analyze_graph.py")
        write(scripts / "test_check_markers.py")
        write(scripts / "ledger_check.sh", 'echo ledger >> "$LOG"\n')
        write(self.repo / "MANIFEST.tsv", "id\n")
        write(self.repo / ".gitignore", "work/\nworking/\n__pycache__/\ncargo-build.lock\n")
        write(self.repo / "README.md")
        write(self.repo / "tools/rivet-reference-oracle/run.sh",
              'echo "$@" >> "$LOG"\necho \'{"ok":true}\'\nexit "$SELF_TEST_RC"\n')
        write(self.repo / "tools/rivet-client/run-scenario.sh",
              '#!/bin/bash\necho "scenario $*" >> "$LOG"\n', executable=True)
        write(self.repo / "tools/paper-junit-baseline/test_stub.py",
              "import unittest\nclass Stub(unittest.TestCase):\n    def test_stub(self): pass\n")
        write(self.repo / "tools/paper-junit-baseline/validate.py")
        manifest = "tools/rivet-oracle/fixtures/chunk-hash/paper/manifest.json"
        write(self.repo / manifest, (ledger.REPO / manifest).read_text())
        generated = "tools/rivet-oracle/fixtures/generated-full"
        for name in ("contract.json", "server-normal-full.properties"):
            write(self.repo / generated / name, (ledger.REPO / generated / name).read_text())
        write(self.repo / ledger.PROBES_TSV, "script\tmode\targs\tenv\toutputs\tnote\n"
              "tools/rivet-oracle/scripts/run_example_probe.sh\tstdout\t-\t-\tf.tsv\t-\n")
        write(self.repo / "f.tsv", "fixture\n")
        write(self.repo / "tools/rivet-oracle/scripts/run_example_probe.sh")
        write(self.repo / self.runtime)
        (self.repo / "tools/rivet-oracle/work/run/libraries").mkdir()
        write(self.repo / self.jars / "paper-server-example.jar")
        write(self.repo / self.src / "lib.rs", "struct Vec3;\n")
        self.rows = [row(id="parity.idem", rust_globs=self.src + "lib.rs",
                         status="PASS", last_verified_commit="base", matched="1", mismatched="0")]
        for name, rid in (("old", "arena.harness"), ("new/item", "probe.example"),
                          ("hash", "hash.diff"), ("generated", "generated-full"),
                          ("codegen", "codegen.probe-block-states"), ("client", "scenario.join.both")):
            write(self.repo / self.src / (name + ".rs"), "fn original() {}\n")
            glob = self.src + ("new/**" if rid == "probe.example" else name + ".rs")
            self.rows.append(row(id=rid, rust_globs=glob,
                                 mechanism="probe:tools/rivet-oracle/scripts/run_example_probe.sh"))
        self.worldgen = {r["id"]: r for r in self.rows if r["id"] in ("hash.diff", "generated-full")}
        for rid, fixture in (("hash.diff", str(Path(manifest).parent)), ("generated-full", generated)):
            self.worldgen[rid].update(status="INACTIVE", corpus_n="-", fixtures=fixture)
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        self.base = commit(self.repo)
        git(self.repo, "update-ref", "refs/remotes/origin/main", self.base)
        self.bin = self.root / ".cargo/bin"
        write(self.bin / "cargo", """#!/bin/bash
set -eu
test "$RIVET_BUILD_LOCK_HELD" = 1
test "$CARGO_TARGET_DIR" = "$PWD/target"
[[ " $* " == *" --locked "* ]]
echo "$*" >> "$LOG"
if [[ -n "$FAIL_COMMAND" && "$*" == *"$FAIL_COMMAND"* ]]; then exit 3; fi
if [[ "$DIRTY" == 1 ]]; then echo dirty > README.md; fi
""", executable=True)
        for tool in ("cargo-nextest", "cargo-machete"):
            write(self.bin / tool, "#!/bin/bash\nexit 0\n", executable=True)
        write(self.bin / "javac", "#!/bin/bash\necho 'javac 25'\n", executable=True)
        write(self.bin / "java", "#!/bin/bash\necho 'openjdk version \"25\"'\n", executable=True)

    def gate(self, *args, rc=0, **extra):
        log = self.root / "log"
        write(log)
        env = {"HOME": str(self.root), "PATH": f"{Path(sys.executable).parent}:/usr/bin:/bin",
               "LOG": str(log), "RIVET_JAVA_HOME": str(self.bin.parent),
               "SELF_TEST_RC": "0", "FAIL_COMMAND": "", "DIRTY": "0", **extra}
        if (self.bin / "client").exists():
            env["RIVET_CLIENT_BIN"] = str(self.bin / "client")
        run = subprocess.run(["scripts/gate.sh", *args], cwd=self.repo, env=env,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.assertEqual(run.returncode, rc, run.stdout)
        if "==> gate timing" in run.stdout:
            verdict = run.stdout.split("==> gate timing")[-1]
            for rid, surface in self.worldgen.items():
                self.assertIn(f"{rid} {surface['status']}", verdict)
        if rc:
            self.assertNotIn("GATE GREEN", run.stdout)
        self.calls = log.read_text()
        return run.stdout

    def test_explicit_tiers_and_invalid_combinations(self):
        for args in (("--tier",), ("--tier", "other"), ("--tier", "scoped"),
                     ("--tier", "merge", "--fast"), ("--tier", "merge", "--tier", "full"),
                     ("--tier", "nightly", "rivet-nbt"), ("--tier", "merge", "rivet-nbt")):
            self.assertIn("ERROR:", self.gate(*args, rc=1))
        self.assertIn("crate scope", self.gate("--tier", "merge", rc=1, SCOPE="rivet-nbt"))
        for args, tier in (((), "full"), (("--tier", "full"), "full"),
                           (("--tier", "nightly"), "nightly"), (("--nightly",), "nightly")):
            out = self.gate(*args, "--require-oracle", rc=1)
            self.assertIn("trusted rivet-client", out)
            self.assertIn(f"gate timing ({tier} tier", out)
        self.gate("--tier", "scoped", "crates/rivet-nbt")
        self.assertIn("nextest run -p rivet-nbt", self.calls)
        self.assertNotIn("ops live", self.calls)

    def test_merge_always_runs_workspace_codegen_and_live_reference(self):
        out = self.gate("--tier", "merge")
        self.assertIn("MERGE GATE GREEN", out)
        for command in ("fmt --all --check", "clippy --workspace", "nextest run --workspace",
                        "ledger", "nextest run --manifest-path tools/rivet-codegen/Cargo.toml",
                        "--self-test", "--require-oracle", "ops live"):
            self.assertIn(command, self.calls)
        self.assertNotIn("rivet-capture", self.calls)
        self.assertNotIn("regen --check", self.calls)
        for failure in ("--require-oracle", "ops live", "nextest run --manifest-path"):
            self.gate("--tier", "merge", rc=1, FAIL_COMMAND=failure)
            self.assertIn(failure, self.calls)
        self.assertIn("UNVERIFIED", self.gate("--tier", "merge", rc=1, SELF_TEST_RC="3"))
        (self.repo / self.runtime).unlink()
        self.assertIn("[MISSING] materialized runtime jar", self.gate("--tier", "merge", rc=1))

    def test_legacy_and_explicit_workspace_tiers_run_the_same_commands(self):
        write(self.bin / "client")
        write(self.repo / self.jars / "paper-paperclip-example.jar")
        write(self.repo / self.jars / "paper-bundler-26.2.local-SNAPSHOT.jar")
        self.gate()
        full = self.calls
        for check in ("probe-feature-data", "verify --m2 --expect-fail", "rivet-capture",
                      "scenario join --server both", "scenario loaded-world", "scenario recenter"):
            self.assertIn(check, full)
        self.assertNotIn("regen --check", full)
        self.gate("--tier", "full")
        self.assertEqual(self.calls, full)
        self.gate("--nightly")
        nightly = self.calls
        self.assertIn("regen --check", nightly)
        self.gate("--tier", "nightly")
        self.assertEqual(self.calls, nightly)
        self.gate("--fast")
        self.assertNotIn("--self-test", self.calls)
        self.assertNotIn("ops live", self.calls)
        write(self.repo / "new-build-input")
        commit(self.repo)
        self.gate("--tier", "merge")
        self.assertIn("scenario loaded-world", self.calls)
        self.assertIn("rivet-arena-trace -- check", self.calls)

    def test_diverged_main_worktree_rename_and_changed_glob(self):
        main = self.repo
        self.repo = self.root / "linked checkout"
        git(main, "worktree", "add", "-q", "--detach", str(self.repo))
        write(main / "unknown-on-main")
        git(main, "update-ref", "refs/remotes/origin/main", commit(main))
        git(self.repo, "mv", self.src + "old.rs", self.src + "new/file with spaces.rs")
        self.rows[1]["rust_globs"] = self.src + "lib.rs"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        head = commit(self.repo)
        self.assertIn(f"{self.base}..{head}", self.gate("--tier", "merge", RIVET_ARENA_TRACE="0"))
        self.assertIn("rivet-arena-trace -- check", self.calls)
        self.assertIn("regen --check --only run_example_probe*", self.calls)
        self.assertFalse((self.repo / "working/Paper").is_symlink())
        self.gate("--tier", "merge", rc=1, FAIL_COMMAND="regen --check")
        self.assertIn("regen --check", self.calls)
        self.assertFalse((self.repo / "working/Paper").is_symlink())
        (self.repo / "working/Paper").symlink_to(main / "working/Paper")
        self.gate("--tier", "merge")
        self.assertTrue((self.repo / "working/Paper").is_symlink())

    def test_selected_live_op_must_report_even_on_cli_success(self):
        self.rows.append(row(id="op.nbt.decode.live", rust_globs=self.src + "lib.rs"))
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        write(self.repo / self.src / "lib.rs", "pub struct Vec3;\n")
        commit(self.repo)
        result = self.gate("--tier", "merge", rc=1)
        self.assertIn("op.nbt.decode.live: missing live report", result)
        self.assertIn("ops live", self.calls)

    def test_missing_history_unknown_paths_and_changing_checkout(self):
        self.assertIn("clean checkout", self.gate("--tier", "merge", rc=1, DIRTY="1"))
        self.assertIn("clean checkout", self.gate("--tier", "merge", rc=1))
        write(self.repo / "unknown path\nwith newline")
        commit(self.repo)
        recheck = subprocess.run([sys.executable, "scripts/merge_gate.py", "--check-range",
                                  f"{self.base}..{self.base}"], cwd=self.repo, capture_output=True)
        self.assertNotEqual(recheck.returncode, 0)
        self.assertIn(b"moved during the gate", recheck.stderr)
        out = self.gate("--tier", "merge", rc=1)
        self.assertIn("unknown impact", out)
        self.assertIn("trusted rivet-client", out)
        git(self.repo, "update-ref", "-d", "refs/remotes/origin/main")
        self.assertIn("origin/main", self.gate("--tier", "merge", rc=1))

    def test_deleted_input_keeps_the_old_obligation(self):
        (self.repo / self.src / "old.rs").unlink()
        self.rows[1]["rust_globs"] = "-"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        commit(self.repo)
        self.gate("--tier", "merge", rc=1, FAIL_COMMAND="rivet-arena-trace -- check")
        self.assertIn("rivet-arena-trace -- check", self.calls)

    def test_selected_prerequisites_and_milestone_flags_are_mandatory(self):
        for name, message in (("client", "trusted rivet-client"), ("codegen", "require the Paper bundler"),
                              ("generated", "generated-full Paper/Rivet provenance"),
                              ("hash", "hash.diff requires RIVET_HASH_DIR")):
            write(self.repo / self.src / (name + ".rs"), "fn changed() {}\n")
            if name in ("generated", "hash"):
                rid = "generated-full" if name == "generated" else "hash.diff"
                self.worldgen[rid]["status"] = "UNVERIFIED"
                write(self.repo / "VERIFY.tsv", render(*self.rows))
            head = commit(self.repo)
            out = self.gate("--tier", "merge", rc=1, FAIL_COMMAND="verify-generated-full",
                            RIVET_GENERATED_FULL="0")
            self.assertIn(message, out)
            git(self.repo, "update-ref", "refs/remotes/origin/main", head)

    def test_pre_full_globs_preserve_paper_checks_and_print_both_gaps_on_every_exit(self):
        for name in ("generated", "hash"):
            write(self.repo / self.src / (name + ".rs"), "fn changed() {}\n")
        commit(self.repo)
        self.gate("--tier", "merge", RIVET_GENERATED_FULL="0")
        self.assertIn("-- hash-self-check", self.calls)
        self.assertIn("-- hash-paper", self.calls)
        self.assertNotIn("-- hash-diff", self.calls)
        self.assertNotIn("-- verify-generated-full", self.calls)
        self.gate("--tier", "merge", rc=1, FAIL_COMMAND="hash-paper")
        self.assertIn("-- hash-paper", self.calls)
        contract = self.repo / self.worldgen["generated-full"]["fixtures"] / "contract.json"
        contract.unlink()
        commit(self.repo)
        self.assertIn("missing tracked fixture", self.gate("--tier", "merge", rc=1))

    def test_explicit_comparisons_are_strict_even_without_a_path_hit(self):
        self.assertIn("hash.diff requires RIVET_HASH_DIR",
                      self.gate("--tier", "merge", rc=1, RIVET_HASH_DIR=str(self.root / "absent")))
        config = {"RIVET_HASH_DIR": str(self.root), "RIVET_GENERATED_FULL": "1"}
        self.gate("--tier", "merge", **config)
        success = self.calls
        for command in ("-- verify-generated-full --tamper all", "-- hash-diff --expect-fail"):
            self.assertIn(command, success)
            self.gate("--tier", "merge", rc=1, FAIL_COMMAND=command, **config)
            self.assertIn(command, self.calls)

    def test_ledger_only_promotion_and_attempted_demotion(self):
        self.worldgen["generated-full"]["status"] = "UNVERIFIED"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        head = commit(self.repo)
        self.gate("--tier", "merge", RIVET_GENERATED_FULL="0")
        self.assertIn("-- verify-generated-full --tamper all", self.calls)
        git(self.repo, "update-ref", "refs/remotes/origin/main", head)
        self.worldgen["generated-full"]["status"] = "INACTIVE"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        commit(self.repo)
        self.assertIn("generated-full: UNVERIFIED -> INACTIVE", self.gate("--tier", "merge", rc=1))
        self.worldgen["generated-full"]["status"] = "UNVERIFIED"
        self.worldgen["hash.diff"]["status"] = "UNVERIFIED"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        commit(self.repo)
        for tier in ("merge", "full", "nightly"):
            self.assertIn("hash.diff requires RIVET_HASH_DIR", self.gate("--tier", tier, rc=1))

    def test_regressions_are_measured_against_the_base(self):
        write(self.repo / self.src / "extra.rs", "pub struct Vec3;\n")
        commit(self.repo)
        out = self.gate("--tier", "merge", rc=1)
        self.assertIn("verified LOC share", out)
        self.assertIn("duplicate definition", out)
        self.assertIn("duplicate definition", self.gate("--tier", "scoped", "rivet-nbt", rc=1))
        self.rows[0]["matched"] = "0"
        write(self.repo / "VERIFY.tsv", render(*self.rows))
        commit(self.repo)
        self.assertIn("matched 1 -> 0", self.gate("--tier", "merge", rc=1))
        write(self.repo / "VERIFY.tsv", render(*self.rows, self.rows[0]))
        commit(self.repo)
        self.assertIn("duplicate id", self.gate("--tier", "merge", rc=1))


if __name__ == "__main__":
    unittest.main()
