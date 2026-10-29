#!/usr/bin/env python3
"""Fail-closed pre-egress hook for an OpenShell sandbox proxy.

The proxy invokes this program synchronously, immediately before a cloud model or
document upload. It receives one JSON object on stdin and writes the redacted
payload/decision to stdout. Exit 42 means *do not connect upstream*.

Required environment: NESTBOX_MASTER_URL, NESTBOX_NODE_STATE. The node-state
file is created by node-agent.py and must be mode 0600.
"""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


def main() -> int:
    master = os.environ.get("NESTBOX_MASTER_URL", "").rstrip("/")
    state_path = Path(os.environ.get("NESTBOX_NODE_STATE", "/var/lib/nestbox/node-agent.json"))
    if not master or not state_path.exists():
        print(json.dumps({"permitted": False, "reason": "privacy_gate_not_configured"}))
        return 42
    try:
        state = json.loads(state_path.read_text(encoding="utf-8"))
        event = json.load(sys.stdin)
        event["node"] = state["name"]
        body = json.dumps(event).encode()
        request = Request(
            f"{master}/api/v1/privacy/agent-inspect/", data=body,
            headers={"Content-Type": "application/json", "Authorization": f"Bearer {state['agent_token']}"},
        )
        with urlopen(request, timeout=10) as response:  # noqa: S310
            decision = json.loads(response.read().decode())
    except (HTTPError, URLError, OSError, ValueError, KeyError) as exc:
        print(json.dumps({"permitted": False, "reason": "privacy_gate_unavailable", "detail": str(exc)}))
        return 42
    print(json.dumps(decision))
    return 0 if decision.get("permitted") else 42


if __name__ == "__main__":
    raise SystemExit(main())
