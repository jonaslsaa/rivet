#!/usr/bin/env bash
# [--record <dir>] records a Paper-only trace. Always run the live interop tests.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
runtime="${RIVET_PAPER_RUNTIME_JAR:-$root/work/run/versions/26.2/paper-26.2.jar}"
libraries="${RIVET_PAPER_LIBRARIES:-$root/work/run/libraries}"
java_home="${RIVET_JAVA_HOME:-${JAVA_HOME:-}}"
commit="$(unzip -p "$runtime" META-INF/MANIFEST.MF | tr -d '\r' | sed -n 's/^Git-Commit: //p')"
[[ "$commit" == "0a99345" ]] || { echo "Expected Paper 0a99345, got $commit" >&2; exit 1; }
classes="$root/.cache/directory-lock-java"
mkdir -p "$classes"
classpath="$runtime"
while IFS= read -r -d '' library; do classpath="$classpath:$library"; done < <(find "$libraries" -name '*.jar' -print0)
[[ "$classpath" != "$runtime" ]] || { echo "no library jars under $libraries" >&2; exit 1; }
"${java_home:+$java_home/bin/}javac" -cp "$classpath" -d "$classes" "$root/src/java/DirectoryLockProbe.java"
if [[ "${1:-}" == --record ]]; then
    out="${2:?usage: run_directory_lock_probe.sh --record <dir>}"
    mkdir -p "$out"
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    "${java_home:+$java_home/bin/}java" -cp "$classes:$classpath" DirectoryLockProbe trace "$scratch/world" > "$out/directory-lock.txt"
    source "$root/scripts/write_fixture_manifest.sh"
    sha="$(shasum -a 256 "$root/src/java/DirectoryLockProbe.java" | awk '{print $1}')"
    write_fixture_manifest "$out" directory-lock "26.2-DEV-main@$commit" \
        "DirectoryLockProbe.java (SHA-256 $sha), lock lifecycle and two-JVM contention." "$out/directory-lock.txt"
fi
cd "$root/../.."
RIVET_LOCK_JAVA="${java_home:+$java_home/bin/}java" \
RIVET_LOCK_CLASSPATH="$classes:$classpath" \
CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 \
cargo test -p rivet-server --lib directory_lock -- --include-ignored
