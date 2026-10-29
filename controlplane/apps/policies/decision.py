"""Deterministic sandbox policy evaluation used by gateways and diagnostic tooling."""
from __future__ import annotations

import uuid

from apps.api.errors import NotFound
from apps.network.telemetry import effective_mode, record_event


def evaluate_connection(*, sandbox_name: str, host: str, port: int, protocol: str,
                        feature: str = "egress_firewall", correlation_id: str = "") -> dict:
    """Evaluate the first matching network rule and persist a fully attributed decision.

    This is deliberately side-effect limited: a review/observe setting does not alter the strict
    decision; it records it and returns the permitted diagnostic outcome explicitly.
    """
    from apps.sandboxes.models import Sandbox

    sandbox = Sandbox.objects.select_related("policy", "node").filter(name=sandbox_name).first()
    if sandbox is None:
        raise NotFound(f"Nest {sandbox_name!r} does not exist.", code="sandbox.not_found")
    correlation_id = correlation_id or uuid.uuid4().hex
    policy = sandbox.policy
    match = None
    if policy is not None and policy.is_active:
        match = next(
            (
                rule for rule in policy.network_rules.order_by("position", "pk")
                if rule.endpoint_host == host and rule.endpoint_port == port and rule.protocol == protocol
            ),
            None,
        )
    strict_outcome = "allow" if match and match.access == "allow" else "deny"
    reason = (
        f"Matched {policy.name} rule {match.pk}." if match else
        "No active sandbox policy rule matched; default deny applies."
    )
    mode = effective_mode(sandbox=sandbox, feature=feature)
    event = record_event(
        sandbox=sandbox,
        category="policy",
        severity="info" if strict_outcome == "allow" else "error",
        correlation_id=correlation_id,
        component="policy_evaluator",
        feature=feature,
        feature_mode=mode,
        outcome=strict_outcome,
        host=host,
        port=port,
        protocol=protocol,
        policy_name=policy.name if policy else "",
        policy_version=policy.version if policy else None,
        policy_rule_id=match.pk if match else None,
        message=reason,
        detail={"strict_outcome": strict_outcome, "matched": bool(match)},
    )
    return {
        "sandbox": sandbox.name,
        "correlation_id": correlation_id,
        "strict_outcome": strict_outcome,
        "outcome": event.outcome,
        "permitted": event.outcome in {"allow", "would_block", "observed"},
        "feature": feature,
        "feature_mode": event.feature_mode,
        "policy": policy.name if policy else None,
        "policy_version": policy.version if policy else None,
        "rule_id": match.pk if match else None,
        "reason": reason,
        "event_id": event.pk,
    }
