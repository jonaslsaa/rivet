#!/usr/bin/env bash
# Boot Paper with the DamagePipelineProbe plugin built from DamagePipelineProbe.java.
# rivet-oracle invokes this producer twice and compares both scratch directories.
set -euo pipefail
output="${1:?usage: run_damage_pipeline_probe.sh <output-dir> <producer-dir>}"
producer="${2:?missing damage pipeline producer directory}"
exec python3 "$producer/regen.py" --output-dir "$output"
