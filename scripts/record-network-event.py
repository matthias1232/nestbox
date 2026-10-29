#!/usr/bin/env python3
"""Normalize DNS/proxy/firewall runtime observations into Node Agent telemetry spool events.

Resolvers and proxies can call this with one JSON object on stdin. It intentionally records only
connection metadata and decision evidence, never request bodies, credentials or full URLs.
"""
from __future__ import annotations

import json
import os
import sys
import uuid
from pathlib import Path

FEATURE_BY_COMPONENT = {
    "coredns": "dns",
    "dnsmasq": "dns",
    "envoy": "egress_firewall",
    "firewall": "egress_firewall",
    "openshell": "openshell",
    "gateway": "gateway",
}


def normalize(raw: dict) -> dict:
    component = str(raw.get("component", "")).lower()
    category = str(raw.get("category", "connection"))
    if category not in {"dns", "connection", "policy", "runtime", "node"}:
        raise ValueError("unsupported category")
    event = {
        "category": category,
        "severity": raw.get("severity", "info"),
        "correlation_id": str(raw.get("correlation_id") or uuid.uuid4().hex),
        "component": component[:80],
        "feature": raw.get("feature") or FEATURE_BY_COMPONENT.get(component, "network"),
        "outcome": str(raw.get("outcome", "observed"))[:40],
        "host": str(raw.get("host", ""))[:255],
        "port": raw.get("port"),
        "protocol": str(raw.get("protocol", ""))[:30],
        "message": str(raw.get("message") or "runtime network observation")[:500],
        "detail": {
            key: value for key, value in (raw.get("detail") or {}).items()
            if str(key).lower() not in {"authorization", "cookie", "body", "password", "token", "api_key"}
        },
    }
    if event["port"] is not None and (not isinstance(event["port"], int) or not 1 <= event["port"] <= 65535):
        raise ValueError("port must be a valid integer")
    return event


def main() -> int:
    raw = json.load(sys.stdin)
    event = normalize(raw)
    spool = Path(os.environ.get("NESTBOX_TELEMETRY_SPOOL", "/var/lib/nestbox/telemetry.ndjson"))
    spool.parent.mkdir(parents=True, exist_ok=True)
    with spool.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(event, separators=(",", ":")) + "\n")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, json.JSONDecodeError) as exc:
        print(f"invalid network observation: {exc}", file=sys.stderr)
        raise SystemExit(2)
