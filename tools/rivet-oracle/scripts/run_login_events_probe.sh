#!/usr/bin/env bash
# LoginEventsProbe observes Paper events at MONITOR priority on the pinned JVM.
set -euo pipefail
exec python3 -B "$(dirname "$0")/login_events_probe.py"
