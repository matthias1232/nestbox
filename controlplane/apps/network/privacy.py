"""Privacy/DLP evaluation with redacted, durable evidence only."""
from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass

from django.db.models import Q
from django.utils import timezone

from apps.network.models import ChatTrace, DataPrivacyPolicy, PrivacyAllowlist, PrivacyIncident
from apps.network.telemetry import record_event

DEFAULT_DETECTORS = [
    "credentials", "api_keys", "email_addresses", "person_names", "ip_addresses", "hostnames",
    "financial_data", "iban", "credit_cards", "national_ids", "phone_numbers",
]
PATTERNS = {
    "credentials": re.compile(r"(?i)\b(?:password|passwd|pwd)\s*[:=]\s*([^\s,;]+)"),
    "api_keys": re.compile(r"\b(?:sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{20,}|AIza[\w-]{20,})\b"),
    "email_addresses": re.compile(r"\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b", re.I),
    "ip_addresses": re.compile(r"\b(?:\d{1,3}\.){3}\d{1,3}\b"),
    "hostnames": re.compile(r"\b(?=.{1,253}\b)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}\b", re.I),
    "person_names": re.compile(r"\b[A-ZÄÖÜ][a-zäöüß]+\s+[A-ZÄÖÜ][a-zäöüß]+\b"),
    "financial_data": re.compile(r"(?i)\b(?:salary|revenue|turnover|profit|invoice|iban|budget)\s*[:=]?\s*[€$£]?\s*\d[\d.,]*\b"),
    "iban": re.compile(r"\b[A-Z]{2}\d{2}[A-Z0-9]{11,30}\b"),
    "credit_cards": re.compile(r"\b(?:\d[ -]*?){13,19}\b"),
    "national_ids": re.compile(r"\b\d{3}-?\d{2}-?\d{4}\b"),
    "phone_numbers": re.compile(r"\+?\d[\d ()/-]{7,}\d\b"),
}

DEFAULT_ACTIONS = {detector: "replace" for detector in DEFAULT_DETECTORS}
DEFAULT_ACTIONS.update({"credentials": "block", "api_keys": "block", "credit_cards": "block", "iban": "block", "national_ids": "block"})


@dataclass(frozen=True)
class Finding:
    detector: str
    value: str

    @property
    def placeholder(self) -> str:
        return f"<{self.detector.upper()}_{fingerprint(self.value)[:8]}>"


def effective_policy(sandbox) -> DataPrivacyPolicy | None:  # noqa: ANN001
    try:
        return sandbox.data_privacy_policy
    except DataPrivacyPolicy.DoesNotExist:
        return DataPrivacyPolicy.objects.filter(sandbox__isnull=True).first()


def ensure_sandbox_policy(sandbox) -> DataPrivacyPolicy:  # noqa: ANN001
    """Make pre-egress DLP a sandbox default, never an opt-in after deployment."""
    policy, _ = DataPrivacyPolicy.objects.get_or_create(
        sandbox=sandbox,
        defaults={
            "name": f"{sandbox.name} privacy baseline",
            "mode": "strict",
            "enabled_detectors": DEFAULT_DETECTORS,
            "detector_actions": DEFAULT_ACTIONS,
            "block_cloud_egress": True,
            "local_review_enabled": False,
        },
    )
    return policy


def mask(value: str) -> str:
    if len(value) <= 4:
        return "*" * len(value)
    return f"{value[:2]}{'*' * min(12, len(value) - 4)}{value[-2:]}"


def fingerprint(value: str) -> str:
    return hashlib.sha256(value.encode("utf-8")).hexdigest()


def find(text: str, detectors: list[str]) -> list[Finding]:
    findings: list[Finding] = []
    for detector in detectors:
        pattern = PATTERNS.get(detector)
        if not pattern:
            continue
        for match in pattern.finditer(text):
            value = match.group(1) if detector == "credentials" else match.group(0)
            findings.append(Finding(detector, value))
    return findings


def action_for(*, finding: Finding, policy: DataPrivacyPolicy | None, sandbox, destination: str) -> str:
    allowed = PrivacyAllowlist.objects.filter(sandbox=sandbox, detector=finding.detector)
    allowed = allowed.filter(Q(expires_at__isnull=True) | Q(expires_at__gt=timezone.now()))
    allowed = allowed.filter(Q(destination="") | Q(destination=destination))
    if allowed.filter(Q(value_fingerprint="") | Q(value_fingerprint=fingerprint(finding.value))).exists():
        return "allow"
    if policy:
        configured = policy.detector_actions.get(finding.detector)
        if configured in {"block", "redact", "replace", "allow"}:
            return configured
    return DEFAULT_ACTIONS[finding.detector]


def inspect_and_record(*, sandbox, gateway=None, correlation_id: str, direction: str,
                       content: str, destination: str = "", policy: DataPrivacyPolicy | None = None) -> dict:
    """Inspect a message before egress and persist only a redacted trace and findings."""
    policy = policy or effective_policy(sandbox)
    detectors = (policy.enabled_detectors if policy and policy.enabled_detectors else DEFAULT_DETECTORS)
    findings = find(content, detectors)
    transformations = []
    transformed = content
    blocks = False
    for finding in findings:
        action = action_for(finding=finding, policy=policy, sandbox=sandbox, destination=destination)
        if action == "block" and policy and policy.mode == "strict" and policy.block_cloud_egress:
            blocks = True
        replacement = finding.placeholder if action == "replace" else f"[{finding.detector.upper()}_REDACTED]"
        if action != "allow":
            transformed = transformed.replace(finding.value, replacement)
        transformations.append({"detector": finding.detector, "action": action, "masked_value": mask(finding.value), "replacement": replacement})
        PrivacyIncident.objects.create(
            sandbox=sandbox, gateway=gateway, correlation_id=correlation_id,
            detector=finding.detector, action="blocked" if action == "block" and blocks else "redacted",
            masked_value=mask(finding.value), value_fingerprint=fingerprint(finding.value),
            destination=destination, cloud_delivery=False if blocks else direction != "user_to_agent",
            evidence={"mode": policy.mode if policy else "strict", "review": bool(policy and policy.local_review_enabled)},
            occurred_at=timezone.now(),
        )
    ChatTrace.objects.create(
        sandbox=sandbox, gateway=gateway, correlation_id=correlation_id, direction=direction,
        destination=destination, content_fingerprint=fingerprint(content), redacted_preview=transformed[:500],
        cloud_delivery=False if blocks else direction == "agent_to_cloud", occurred_at=timezone.now(),
    )
    # Make the privacy gate part of the same sandbox topology as DNS, firewall and OpenShell.
    # Only detector names and counts travel here; originals stay out of telemetry too.
    record_event(
        sandbox=sandbox,
        category="policy",
        severity="error" if blocks else ("warning" if findings else "info"),
        correlation_id=correlation_id,
        component="privacy_gate",
        feature="privacy",
        outcome="blocked" if blocks else ("transformed" if findings else "allow"),
        host=destination,
        protocol="content",
        message="Privacy gate blocked cloud delivery." if blocks else (
            "Privacy gate transformed content before cloud delivery." if findings else "Privacy gate allowed content."
        ),
        detail={"detectors": sorted({finding.detector for finding in findings}), "finding_count": len(findings)},
    )
    return {"permitted": not blocks, "action": "blocked" if blocks else ("transformed" if findings else "allowed"),
            "findings": transformations, "transformed_content": transformed,
            "cloud_content": "[not sent: blocked]" if blocks else transformed}
