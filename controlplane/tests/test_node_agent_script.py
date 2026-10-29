"""Node Agent source contracts that can be proven without a remote Docker host."""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def test_telemetry_spool_writer_accepts_minimal_event(tmp_path):
    spool = tmp_path / "telemetry.ndjson"
    env = {**os.environ, "NESTBOX_TELEMETRY_SPOOL": str(spool)}
    event = {"category": "dns", "correlation_id": "dns-1", "message": "resolved", "feature": "dns"}
    result = subprocess.run(
        [str(ROOT / "scripts" / "telemetry-event.sh"), json.dumps(event)],
        env=env, check=False, capture_output=True, text=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(spool.read_text()) == event


def test_node_agent_keeps_outbound_enrollment_and_telemetry_contracts():
    source = (ROOT / "scripts" / "node-agent.py").read_text(encoding="utf-8")
    assert "/api/v1/nodes/enroll/" in source
    assert "/api/v1/telemetry/ingest/" in source
    assert "forward_spool" in source
    assert "agent_token" in source
