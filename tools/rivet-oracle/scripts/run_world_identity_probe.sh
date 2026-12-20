#!/usr/bin/env bash
# Print the codec trace, or write it and its manifest with --record <dir>.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
[[ "$commit" == "0a99345" ]] || { echo "Expected Paper 0a99345, got $commit" >&2; exit 1; }
classes="$root/.cache/world-identity-java"
mkdir -p "$classes"
classpath="$runtime"
while IFS= read -r -d '' library; do classpath="$classpath:$library"; done < <(find "$libraries" -name '*.jar' -print0)
[[ "$classpath" != "$runtime" ]] || { echo "no library jars under $libraries" >&2; exit 1; }
"${java_home:+$java_home/bin/}javac" -cp "$classpath" -d "$classes" "$root/src/java/WorldIdentityProbe.java"
probe=(perl -e 'alarm 60; exec @ARGV' "${java_home:+$java_home/bin/}java" -Xmx256M -cp "$classes:$classpath" WorldIdentityProbe)
if [[ "${1:-}" != --record ]]; then
    exec "${probe[@]}"
fi
out="${2:?usage: run_world_identity_probe.sh --record <dir>}"
mkdir -p "$out"
"${probe[@]}" > "$out/world-identity.txt"
source "$root/scripts/write_fixture_manifest.sh"
sha="$(shasum -a 256 "$root/src/java/WorldIdentityProbe.java" | awk '{print $1}')"
write_fixture_manifest "$out" world-identity "26.2-DEV-main@$commit" \
    "WorldIdentityProbe.java (SHA-256 $sha), PaperWorldMetadata UUIDs and codec diagnostics." "$out/world-identity.txt"
