"""Runtime event normalization is safe enough to accept resolver/proxy producer input."""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def test_network_event_producer_attributes_dns_and_strips_sensitive_detail(tmp_path):
    spool = tmp_path / "events.ndjson"
    source = {"component": "coredns", "category": "dns", "outcome": "resolved", "host": "api.example.test",
              "message": "answer", "detail": {"rcode": "NOERROR", "authorization": "secret", "body": "private"}}
    result = subprocess.run(
        ["python3", str(ROOT / "scripts" / "record-network-event.py")], input=json.dumps(source), text=True,
        env={**os.environ, "NESTBOX_TELEMETRY_SPOOL": str(spool)}, capture_output=True, check=False,
    )
    assert result.returncode == 0, result.stderr
    event = json.loads(spool.read_text())
    assert event["feature"] == "dns"
    assert event["detail"] == {"rcode": "NOERROR"}
