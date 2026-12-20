"""Regenerate the isolated damage pipeline fixture from two fresh Paper boots."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile


ORACLE = Path(__file__).resolve().parents[1]
SOURCE = ORACLE / "src/java/DamagePipelineProbe.java"
FIXTURES = ORACLE / "fixtures/damage-pipeline"
PAPER = "0a99345"
RUN = ORACLE / "work/run"
RUNTIME = Path(os.environ.get("RIVET_PAPER_RUNTIME_JAR", RUN / "versions/26.2/paper-26.2.jar"))
LIBRARIES = Path(os.environ.get("RIVET_PAPER_LIBRARIES", RUN / "libraries"))


def jdk(tool):
    home = os.environ.get("RIVET_JAVA_HOME") or os.environ.get("JAVA_HOME")
    return str(Path(home) / "bin" / tool) if home else tool


def boot(work, classpath, plugin):
    (work / "plugins").mkdir(parents=True)
    (work / "config").mkdir()
    shutil.copy(plugin, work / "plugins")
    for name in ("paper-global.yml", "paper-world-defaults.yml"):
        shutil.copy(ORACLE / "fixtures" / name, work / "config")
    properties = (ORACLE / "arenas/server.properties").read_text().splitlines()
    properties = [s for s in properties if not s.startswith("server-port=")]
    properties.extend(["server-ip=127.0.0.1", "server-port=0"])
    (work / "server.properties").write_text("\n".join(properties) + "\n")
    (work / "eula.txt").write_text("eula=true\n")
    run = subprocess.run(
        [jdk("java"), "-Xmx2G", "--enable-native-access=ALL-UNNAMED", "-cp", classpath,
         "org.bukkit.craftbukkit.Main", "nogui"],
        cwd=work, timeout=240, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    output = work / "hurt.jsonl"
    if run.returncode or not output.is_file() or not output.stat().st_size:
        raise SystemExit(f"Paper failed to record the damage probe\n{run.stdout}")
    return output.read_bytes()


def generate(work, *, repeat):
    with zipfile.ZipFile(RUNTIME) as jar:
        manifest = jar.read("META-INF/MANIFEST.MF").decode().splitlines()
    if f"Git-Commit: {PAPER}" not in manifest or not any(
        s.startswith("Specification-Version: 26.2") for s in manifest
    ):
        raise SystemExit(f"Expected Paper 26.2 at {PAPER}")
    classpath = os.pathsep.join(str(p.resolve()) for p in [RUNTIME, *sorted(LIBRARIES.rglob("*.jar"))])
    classes = work / "classes"
    subprocess.run(
        [jdk("javac"), "--release", "25", "-cp", classpath, "-d", classes, SOURCE], check=True
    )
    (classes / "plugin.yml").write_text(
        "name: RivetDamagePipeline\nversion: 1\nmain: rivet.damage.DamagePipelineProbe\n"
        "api-version: '1.21'\nload: POSTWORLD\n"
    )
    plugin = work / "probe.jar"
    subprocess.run([jdk("jar"), "cf", plugin, "-C", classes, "."], check=True)
    output = boot(work / "one", classpath, plugin)
    if repeat and boot(work / "two", classpath, plugin) != output:
        raise SystemExit("Paper damage probe differs between boots")
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--output-dir", type=Path,
                      help="Produce one run in a scratch directory for rivet-oracle's two-run check")
    args = parser.parse_args()
    destination = args.output_dir or FIXTURES
    with tempfile.TemporaryDirectory() as scratch:
        output = generate(Path(scratch), repeat=args.output_dir is None)
    manifest = {
        "paper": f"26.2@{PAPER}",
        "source": SOURCE.name,
        "source_sha256": hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
        "output_sha256": hashlib.sha256(output).hexdigest(),
        "rows": len(output.splitlines()),
    }
    files = {"hurt.jsonl": output, "manifest.json": (json.dumps(manifest, indent=2) + "\n").encode()}
    if not args.check:
        destination.mkdir(parents=True, exist_ok=True)
    for name, data in files.items():
        if args.check:
            if (destination / name).read_bytes() != data:
                raise SystemExit(f"Stale damage probe {name}")
        else:
            (destination / name).write_bytes(data)
    if args.output_dir is None:
        print(f"Paper {PAPER}: {manifest['rows']} damage cases identical on both boots")


if __name__ == "__main__":
    main()
