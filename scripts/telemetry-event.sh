#!/usr/bin/env bash
# Write one runtime event for the local Node Agent to forward. Never put credentials or request
# bodies in the event; the controller performs a second redaction pass before persistence.
set -euo pipefail

SPOOL="${NESTBOX_TELEMETRY_SPOOL:-/var/lib/nestbox/telemetry.ndjson}"
mkdir -p "$(dirname "$SPOOL")"
if [ "$#" -ne 1 ]; then
  echo "usage: telemetry-event.sh '<json event>'" >&2
  exit 2
fi
python3 - "$1" <<'PY' >>"$SPOOL"
import json
import sys
event = json.loads(sys.argv[1])
required = {"category", "correlation_id", "message"}
missing = required - set(event)
if missing:
    raise SystemExit("missing: " + ", ".join(sorted(missing)))
print(json.dumps(event, separators=(",", ":")))
PY
