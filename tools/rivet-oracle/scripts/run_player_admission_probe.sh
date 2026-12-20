#!/usr/bin/env bash
set -euo pipefail
exec python3 -B "$(dirname "$0")/player_admission_probe.py" "$@"
