#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 0 && $# != 2 ]]; then
    echo "usage: $0 [owners.tsv faces.tsv]" >&2
    exit 2
fi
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
classes="$root/.cache/update-shape-java"
mkdir -p "$classes"
classpath="$runtime"
while IFS= read -r -d '' library; do
    classpath="$classpath:$library"
done < <(find "$libraries" -name '*.jar' -print0)
"$javac_cmd" -cp "$classpath" -d "$classes" "$root/src/java/BlockUpdateShapeProbe.java"
write_shapes() {
    if [[ $# == 0 ]]; then
        sed -n '/^UPDATE_OWNER\t/p; /^EDGE_FACE\t/p'
        return
    fi
    awk -v owners="$1" -v faces="$2" '
        BEGIN {
            print "# Paper 0a993450f129c4942c2a9ed45ba047412b4667cf BlockUpdateShapeProbe" > owners
            print "# Paper 0a993450f129c4942c2a9ed45ba047412b4667cf; filled=(0,0,0),(0,0,1),(2,1,2)" > faces
        }
        sub(/^UPDATE_OWNER\t/, "") { print > owners; next }
        sub(/^EDGE_FACE\t/, "") { print > faces }
    '
}
"$java_cmd" --enable-native-access=ALL-UNNAMED -cp "$classes:$classpath" BlockUpdateShapeProbe | write_shapes "$@"
