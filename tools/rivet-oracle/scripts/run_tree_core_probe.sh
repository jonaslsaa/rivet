#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
java_cmd="${java_home:+$java_home/bin/}java"
javac_cmd="${java_home:+$java_home/bin/}javac"
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
if [[ "$commit" != "0a99345" ]]; then
    echo "Expected pinned Paper commit 0a99345; got $commit" >&2
    exit 1
fi
classes="$root/.cache/tree-core-java"
mkdir -p "$classes"
classpath="$runtime"
while IFS= read -r -d '' library; do
    classpath="$classpath:$library"
done < <(find "$libraries" -name '*.jar' -print0)
"$javac_cmd" -cp "$classpath" -d "$classes" "$root/src/java/TreeCoreProbe.java"
echo '# Pinned Paper 26.2 commit 0a99345; run_tree_core_probe.sh; actual TreeFeature private methods, vanilla tags loaded.'
echo '# clearance name height obstacleX relativeY obstacleZ block ignoreVines expectedHeight; origin=(0,1,0), size=TwoLayers(1,0,1).'
echo '# leaves name maxX distances(x0..8,-=no DISTANCE) filledX; line y1,z0,log x0,leaves x1..8; exceptions encoded by case name.'
"$java_cmd" --enable-native-access=ALL-UNNAMED -cp "$classes:$classpath" TreeCoreProbe |
    sed -n 's/^TREE_CORE\t//p'
