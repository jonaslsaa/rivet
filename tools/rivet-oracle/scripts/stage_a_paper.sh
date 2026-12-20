#!/usr/bin/env bash
# One new JVM and fresh normal world per run. The Rust harness verifies twins,
# status coverage and FULL region payloads after this process exits.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:?usage: stage_a_paper.sh <new output directory> <seed> <x,z[;x,z...]>}"
seed="${2:?missing seed}"
matrix="${3:?missing matrix}"
[[ "$seed" =~ ^-?[0-9]+$ ]] || { echo "invalid seed" >&2; exit 1; }
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
java="${java_home:+$java_home/bin/}java"
javac="${java_home:+$java_home/bin/}javac"
jar="${java_home:+$java_home/bin/}jar"
[[ -f "$runtime" && -d "$libraries" ]] || { echo "UNVERIFIED: missing Paper runtime or libraries" >&2; exit 2; }
[[ "$("$java" -XshowSettings:properties -version 2>&1 | sed -n 's/^ *java\.specification\.version = //p')" == 25 ]] \
    || { echo "UNVERIFIED: Java 25 required" >&2; exit 2; }
runtime="$(realpath "$runtime")"
libraries="$(realpath "$libraries")"
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
[[ "$commit" == 0a99345 ]] || { echo "Expected Paper 0a99345, got $commit" >&2; exit 1; }
classpath="$runtime"
while IFS= read -r -d '' library; do classpath="$classpath:$library"; done < <(find "$libraries" -name '*.jar' -print0 | sort -z)

mkdir "$out"
cd "$out"
mkdir -p agent classes plugins config
"$javac" -d agent "$root/src/java/stage_a/StageAAgent.java"
echo 'Premain-Class: rivet.stagea.StageAAgent' > agent.mf
"$jar" cfm observer.jar agent.mf -C agent .
"$javac" -nowarn -cp "$classpath:observer.jar" -d classes "$root/src/java/stage_a/StageAProbe.java"
cp "$root/src/java/stage_a/plugin.yml" classes/plugin.yml
"$jar" cf plugins/RivetStageA.jar -C classes .
sed -e "s/^level-seed=.*/level-seed=$seed/" -e 's/^server-ip=.*/server-ip=127.0.0.1/' \
    "$root/fixtures/generated-full/server-normal-full.properties" > server.properties
echo 'eula=true' > eula.txt
cp "$root/fixtures/paper-global.yml" "$root/fixtures/paper-world-defaults.yml" config/
timeout --kill-after=20 600 "$java" -Xms512M -Xmx3G --enable-native-access=ALL-UNNAMED \
    -javaagent:observer.jar -Drivet.seed="$seed" -Drivet.matrix="$matrix" \
    -cp "$classpath" org.bukkit.craftbukkit.Main nogui \
    < /dev/null > server.log 2>&1 || { echo "Paper failed, see $out/server.log" >&2; exit 1; }
grep -q 'RIVET_STAGE_A_COMPLETE' server.log || { echo "No Stage A completion, see $out/server.log" >&2; exit 1; }
