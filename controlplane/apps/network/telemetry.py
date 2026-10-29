"""Telemetry ingestion, redaction and least-privilege policy draft helpers."""
from __future__ import annotations

import re
from collections.abc import Mapping
from typing import Any

from django.utils import timezone

from apps.api.errors import Conflict, NotFound
from apps.network.models import AccessChangeRequest, TelemetryEvent

_SENSITIVE_KEY = re.compile(r"(authorization|cookie|password|secret|token|api[_-]?key)", re.I)
_SENSITIVE_VALUE = re.compile(r"\b(sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{20,}|Bearer\s+\S+|-----BEGIN [A-Z ]+-----)\b")


def redact(value: Any) -> Any:
    """Remove common credentials before telemetry ever reaches persistent storage."""
    if isinstance(value, Mapping):
        return {str(key): "[redacted]" if _SENSITIVE_KEY.search(str(key)) else redact(item)
                for key, item in value.items()}
    if isinstance(value, list):
        return [redact(item) for item in value]
    if isinstance(value, str):
        return _SENSITIVE_VALUE.sub("[redacted]", value)
    return value


def effective_mode(*, sandbox, feature: str = "") -> str:
    """Resolve the feature override first, then the sandbox-wide enforcement mode."""
    if sandbox is None:
        return "strict"
    # Ingest workers keep sandbox instances briefly; enforcement changes must take effect for the
    # very next event rather than after that worker happens to reload its cache.
    sandbox.refresh_from_db(fields=["enforcement_mode"])
    if feature:
        control = sandbox.feature_controls.filter(feature=feature).first()
        if control is not None:
            return control.effective_mode
    return sandbox.enforcement_mode or "strict"


def record_event(*, sandbox=None, node=None, category: str, correlation_id: str, message: str,
                 severity: str = "info", component: str = "", outcome: str = "", host: str = "",
                 port: int | None = None, protocol: str = "", detail: dict | None = None,
                 occurred_at=None, feature: str = "", feature_mode: str = "", policy_name: str = "",
                 policy_version: int | None = None, policy_rule_id: int | None = None) -> TelemetryEvent:
    """Persist one redacted event; callers cannot accidentally store credentials."""
    resolved_mode = feature_mode or effective_mode(sandbox=sandbox, feature=feature)
    original_outcome = outcome
    # Review and observe never silently change evidence. They permit the attempt but preserve the
    # exact strict-mode decision in durable telemetry, so an operator can prepare policies first.
    if outcome in {"deny", "blocked", "default_deny"} and resolved_mode == "review":
        outcome = "would_block"
        detail = {**(detail or {}), "strict_outcome": original_outcome, "permitted_by": "review_mode"}
    elif outcome in {"deny", "blocked", "default_deny"} and resolved_mode == "observe":
        outcome = "observed"
        detail = {**(detail or {}), "strict_outcome": original_outcome, "permitted_by": "observe_mode"}
    return TelemetryEvent.objects.create(
        sandbox=sandbox,
        node=node or getattr(sandbox, "node", None),
        category=category,
        severity=severity,
        correlation_id=correlation_id,
        component=component,
        feature=feature,
        feature_mode=resolved_mode,
        policy_name=policy_name,
        policy_version=policy_version,
        policy_rule_id=policy_rule_id,
        outcome=outcome,
        host=host,
        port=port,
        protocol=protocol,
        message=message[:500],
        detail=redact(detail or {}),
        occurred_at=occurred_at or timezone.now(),
    )


def create_minimal_draft(*, sandbox_name: str, source_event_id: int | None, user, reason: str = "") -> AccessChangeRequest:
    """Turn a deny event into the narrowest host/port/protocol policy proposal."""
    from apps.sandboxes.models import Sandbox

    sandbox = Sandbox.objects.filter(name=sandbox_name).first()
    if sandbox is None:
        raise NotFound(f"Nest {sandbox_name!r} does not exist.", code="sandbox.not_found")
    event = None
    if source_event_id is not None:
        event = TelemetryEvent.objects.filter(pk=source_event_id, sandbox=sandbox).first()
        if event is None:
            raise NotFound("The source telemetry event does not belong to this sandbox.", code="telemetry.not_found")
        if event.outcome not in {"deny", "blocked", "default_deny", "would_block", "observed"}:
            raise Conflict("Only denied events can create an access draft.", code="access_request.not_denied")
    host = (event.host if event else "").strip()
    if not host:
        raise Conflict("A host is required for a minimal access draft.", code="access_request.host_required")
    return AccessChangeRequest.objects.create(
        sandbox=sandbox,
        source_event=event,
        host=host,
        port=event.port or 443,
        protocol=event.protocol or "https",
        reason=reason[:300],
        created_by=user,
    )
