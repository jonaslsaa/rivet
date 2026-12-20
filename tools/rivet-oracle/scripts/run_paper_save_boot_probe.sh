#!/usr/bin/env bash
# Fresh pinned Paper save and scratch VanillaWorldMigration cases. The only
# argument is the output directory (rivet-oracle regen mode "dir").
set -euo pipefail
unset JDK_JAVA_OPTIONS
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/fixtures/paper-save-boot}"
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
if [[ -n "$java_home" ]]; then java_home="$(realpath "$java_home")"; fi
probe="$root/src/java/PaperSaveBootProbe.java"
pin=0a993450f129c4942c2a9ed45ba047412b4667cf
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
[[ "$commit" == "${pin:0:7}" ]] || { echo "Expected Paper $pin, got $commit" >&2; exit 1; }

stage="$(mktemp -d "${TMPDIR:-/tmp}/paper-save-boot.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
classpath="$(realpath "$runtime")"
while IFS= read -r -d '' library; do
    classpath="$classpath:$library"
done < <(find "$(realpath "$libraries")" -name '*.jar' -print0)
"${java_home:+$java_home/bin/}javac" -cp "$classpath" -d "$stage" "$probe"
mkdir "$stage/config"
cp "$root/fixtures/"{paper-global,paper-world-defaults}.yml "$stage/config/"
sed -e 's/^level-seed=.*/level-seed=9110734097863663269/' \
    -e 's/^server-ip=.*/server-ip=127.0.0.1/' -e 's/^server-port=.*/server-port=0/' \
    "$root/fixtures/server-normal.properties" > "$stage/server.properties"
echo eula=true > "$stage/eula.txt"

# Wait for the console to have a live world before submitting commands.
(
    cd "$stage"
    java="${java_home:+$java_home/bin/}java"
    python3 - "$java" "$classpath" <<'PY'
import subprocess, sys
command = ["perl", "-e", "alarm 180; exec @ARGV", sys.argv[1], "-Xms512M", "-Xmx2G",
           "--enable-native-access=ALL-UNNAMED", "-cp", sys.argv[2], "org.bukkit.craftbukkit.Main", "nogui", "--nojline"]
with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.STDOUT, text=True) as server:
    transcript = []
    for line in server.stdout:
        transcript.append(line)
        if "Done (" in line and "For help" in line:
            server.stdin.write("forceload add -112 -144 159 63\nsave-all flush\nstop\n")
            server.stdin.flush()
    log = "".join(transcript)
    if server.wait() or "Marked 221 chunks" not in log or "Saved the game" not in log or \
            "[MoonriseCommon] Paper is using 1 worker threads, 1 I/O threads" not in log:
        sys.exit(log + "\nFailed to capture pinned Paper save")
PY
    perl -e 'alarm 120; exec @ARGV' "$java" --enable-native-access=ALL-UNNAMED -Dpaper.disableMigrationDelay=true -Xmx1G \
        -cp "$stage:$classpath" PaperSaveBootProbe >&2
)

. "$root/scripts/write_fixture_manifest.sh"
probe_sha="$(shasum -a 256 "$probe" | awk '{print $1}')"
note="PaperSaveBootProbe.java (sha256 $probe_sha) on Paper $pin. Fresh normal world with 221 forced chunks. Inputs captured before migration, results from configurePackRepository, migrateStartupWorld and readExistingSavedData."
write_fixture_manifest "$stage" paper-save-boot "26.2-DEV-main@$commit" "$note" \
    "$stage/bukkit-pack.json" "$stage/boot.jsonl" >/dev/null
mkdir -p "$out"
mv "$stage"/{bukkit-pack.json,boot.jsonl,manifest.json} "$out/"
