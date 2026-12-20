#!/usr/bin/env bash
# Usage: run_region_survival_probe.sh [output-directory]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/fixtures/region-survival}"
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
source_file="$root/src/java/RegionSurvivalProbe.java"
revision=0a993450f129c4942c2a9ed45ba047412b4667cf

if [[ ! -f "$runtime" || ! -d "$libraries" ]]; then
    echo "Missing materialized Paper runtime: $runtime or $libraries" >&2
    exit 1
fi
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
if [[ "$commit" != "${revision:0:7}" && "$commit" != "$revision" ]]; then
    echo "Expected Paper $revision, got '$commit'" >&2
    exit 1
fi

stage="$(mktemp -d "${TMPDIR:-/tmp}/region-survival.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
classpath="$runtime"
find "$libraries" -name '*.jar' -print0 | sort -z > "$stage/libraries"
while IFS= read -r -d '' jar; do
    classpath="$classpath:$jar"
done < "$stage/libraries"

"${java_home:+$java_home/bin/}javac" -cp "$classpath" -d "$stage" "$source_file"
"${java_home:+$java_home/bin/}java" --enable-native-access=ALL-UNNAMED -cp "$stage:$classpath" \
    RegionSurvivalProbe "$stage/cases.jsonl" "$stage/lighting.jsonl"

source "$root/scripts/write_fixture_manifest.sh"
probe_sha="$(shasum -a 256 "$source_file" | awk '{print $1}')"
write_fixture_manifest "$stage" "region-survival" "26.2-DEV-main@${revision:0:7}" \
    "BlockState.canSurvive on Paper $revision via RegionSurvivalProbe.java (SHA-256 $probe_sha)" \
    "$stage/cases.jsonl" "$stage/lighting.jsonl"
mkdir -p "$out"
mv "$stage/cases.jsonl" "$stage/lighting.jsonl" "$stage/manifest.json" "$out/"
