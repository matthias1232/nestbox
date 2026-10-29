"""Reversible evidence-based policy assistant proposals.

The assistant deliberately does not apply rules itself. A selected local model may later enrich a
proposal, but the deterministic evidence grouping remains the safety baseline and is auditable.
"""
from __future__ import annotations

from collections import defaultdict

from django.db import transaction
from django.utils import timezone

from apps.api.errors import Conflict, NotFound
from apps.network.models import TelemetryEvent
from apps.policies.models import NetworkRule


def build_recommendations(*, sandbox, model_endpoint=None, prompt: str = "", user=None) -> dict:
    """Group blocked evidence into least-privilege candidate rules without mutating policy."""
    events = TelemetryEvent.objects.filter(
        sandbox=sandbox, outcome__in=["deny", "blocked", "default_deny", "would_block", "observed"]
    ).exclude(host="").order_by("host", "port", "protocol", "-occurred_at")
    candidates: dict[tuple[str, int, str], list[int]] = defaultdict(list)
    for event in events:
        candidates[(event.host, event.port or 443, event.protocol or "https")].append(event.pk)
    return {
        "sandbox": sandbox.name,
        "model_endpoint": getattr(model_endpoint, "name", None),
        "analysis_method": "evidence_grouping",
        "prompt": prompt[:2000],
        "generated_at": timezone.now().isoformat(),
        "requires_operator_approval": True,
        "recommendations": [
            {
                "host": host,
                "port": port,
                "protocol": protocol,
                "scope": "sandbox",
                "event_ids": ids,
                "reason": "Observed default-deny or blocked traffic; no wildcard expansion proposed.",
            }
            for (host, port, protocol), ids in candidates.items()
        ],
    }


@transaction.atomic
def apply_recommendations(*, sandbox, recommendations: list[dict], user, reason: str) -> dict:
    """Apply explicitly selected recommendations and record enough information for rollback."""
    if not reason.strip():
        raise Conflict("A reason is required before applying policy recommendations.", code="policy_assistant.reason_required")
    policy = sandbox.policy
    if policy is None:
        raise Conflict("Assign a sandbox policy before applying recommendations.", code="sandbox.policy_required")
    if policy.yaml_source != "structured":
        raise Conflict("The assigned policy must use structured mode.", code="policy_assistant.structured_required")
    created = []
    for item in recommendations:
        host = str(item.get("host", "")).strip()
        port = item.get("port", 443)
        protocol = str(item.get("protocol", "https")).strip()
        if not host or not isinstance(port, int) or not 1 <= port <= 65535 or not protocol:
            raise Conflict("Each recommendation needs a host, valid port and protocol.", code="policy_assistant.invalid_recommendation")
        rule = NetworkRule.objects.create(
            policy=policy,
            block="assistant-approved",
            endpoint_host=host,
            endpoint_port=port,
            protocol=protocol,
            access="allow",
            enforcement="enforced",
            position=policy.network_rules.count(),
        )
        created.append(rule.pk)
    from apps.policies.services import save_policy

    save_policy(policy, user=user, note=f"assistant recommendations: {reason}", source="structured")
    return {"policy": policy.pk, "created_rule_ids": created, "policy_version": policy.version}


@transaction.atomic
def rollback_recommendations(*, sandbox, rule_ids: list[int], user, reason: str) -> dict:
    """Remove rules created by an accepted assistant proposal and republish the policy."""
    if not reason.strip():
        raise Conflict("A reason is required before rolling back recommendations.", code="policy_assistant.reason_required")
    policy = sandbox.policy
    if policy is None or policy.yaml_source != "structured":
        raise Conflict("A structured assigned policy is required for rollback.", code="policy_assistant.structured_required")
    rules = NetworkRule.objects.filter(policy=policy, pk__in=rule_ids, block="assistant-approved")
    found = list(rules.values_list("pk", flat=True))
    if not found:
        raise NotFound("No assistant-created rules were found for rollback.", code="policy_assistant.rules_not_found")
    rules.delete()
    from apps.policies.services import save_policy

    save_policy(policy, user=user, note=f"rollback assistant recommendations: {reason}", source="structured")
    return {"policy": policy.pk, "deleted_rule_ids": found, "policy_version": policy.version}
