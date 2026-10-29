"""Certificates, DNS records, proxy routes and the network profile."""
from __future__ import annotations

from django.db import models

TELEMETRY_CATEGORIES = [
    ("dns", "dns"),
    ("connection", "connection"),
    ("policy", "policy"),
    ("runtime", "runtime"),
    ("node", "node"),
]

TELEMETRY_SEVERITIES = [
    ("info", "info"),
    ("warning", "warning"),
    ("error", "error"),
]

PRIVACY_MODES = [
    ("observe", "observe"),
    ("review", "review"),
    ("strict", "strict"),
]

PRIVACY_DIRECTIONS = [
    ("user_to_agent", "user_to_agent"),
    ("agent_to_cloud", "agent_to_cloud"),
    ("tool_to_agent", "tool_to_agent"),
    ("cloud_to_agent", "cloud_to_agent"),
]

PRIVACY_ACTIONS = [
    ("block", "block"),
    ("redact", "redact"),
    ("replace", "replace"),
    ("allow", "allow"),
]

DNS_TYPES = [
    ("A", "A"),
    ("AAAA", "AAAA"),
    ("CNAME", "CNAME"),
    ("TXT", "TXT"),
]

CERT_STATUS = [
    ("valid", "valid"),
    ("expiring", "expiring"),
    ("expired", "expired"),
    ("revoked", "revoked"),
    ("pending", "pending"),
    ("failed", "failed"),
]

CERT_SOURCES = [
    ("internal_ca", "internal_ca"),
    ("letsencrypt", "letsencrypt"),
    ("upload", "upload"),
]

NETWORK_MODES = [
    ("dhcp", "dhcp"),
    ("static", "static"),
]


class Certificate(models.Model):
    """A certificate pair. The private key is stored encrypted."""

    fqdn = models.CharField(max_length=255, unique=True)
    cert_pem = models.TextField(blank=True)
    chain_pem = models.TextField(blank=True)
    key_pem_encrypted = models.TextField(blank=True)
    source = models.CharField(max_length=20, choices=CERT_SOURCES, default="internal_ca")
    issuer = models.CharField(max_length=120, blank=True)
    status = models.CharField(max_length=10, choices=CERT_STATUS, default="pending")
    expires_at = models.DateTimeField(null=True, blank=True)
    last_error = models.CharField(max_length=400, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["fqdn"]

    def __str__(self) -> str:
        return self.fqdn


class DnsRecord(models.Model):
    zone = models.CharField(max_length=255)
    name = models.CharField(max_length=255)
    rtype = models.CharField(max_length=10, choices=DNS_TYPES, default="A")
    value = models.CharField(max_length=500)
    ttl = models.PositiveIntegerField(default=300)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["zone", "name"]
        constraints = [
            models.UniqueConstraint(fields=["zone", "name", "rtype"], name="uniq_dns_record"),
        ]

    def __str__(self) -> str:
        return f"{self.name}.{self.zone} {self.rtype}"


class ProxyRoute(models.Model):
    match = models.CharField(max_length=255, help_text="Host or path prefix, e.g. hermes-01.apps.lab")
    target = models.CharField(max_length=300, help_text="Upstream, e.g. 100.100.0.12:8080")
    tls_profile = models.CharField(max_length=60, default="default")
    is_active = models.BooleanField(default=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["match"]

    def __str__(self) -> str:
        return f"{self.match} -> {self.target}"


class NetworkProfile(models.Model):
    """Desired host network state.

    Changes are applied through a safe-apply service that reverts automatically when the
    controller stops answering, because a wrong address or gateway makes the box unreachable.
    """

    name = models.CharField(max_length=100, unique=True)
    mode = models.CharField(max_length=10, choices=NETWORK_MODES, default="dhcp")
    interface = models.CharField(max_length=40, default="all-en")
    address = models.CharField(max_length=64, blank=True)
    gateway = models.CharField(max_length=64, blank=True)
    dns_servers = models.JSONField(default=list, blank=True)
    dns_domain = models.CharField(max_length=255, blank=True)
    dns_search = models.JSONField(default=list, blank=True)
    ntp_enabled = models.BooleanField(default=True)
    ntp_servers = models.JSONField(default=list, blank=True)
    is_active = models.BooleanField(default=True)
    last_applied_at = models.DateTimeField(null=True, blank=True)
    last_good_yaml = models.TextField(blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["name"]

    def __str__(self) -> str:
        return self.name


class TelemetryEvent(models.Model):
    """Redacted, immutable runtime evidence for a sandbox connection path."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", null=True, blank=True, on_delete=models.CASCADE,
                                related_name="telemetry_events")
    node = models.ForeignKey("core.Node", null=True, blank=True, on_delete=models.SET_NULL,
                             related_name="telemetry_events")
    category = models.CharField(max_length=20, choices=TELEMETRY_CATEGORIES)
    severity = models.CharField(max_length=10, choices=TELEMETRY_SEVERITIES, default="info")
    correlation_id = models.CharField(max_length=80, db_index=True)
    component = models.CharField(max_length=80, blank=True)
    feature = models.CharField(max_length=40, blank=True, default="")
    feature_mode = models.CharField(max_length=20, blank=True, default="")
    policy_name = models.CharField(max_length=100, blank=True)
    policy_version = models.PositiveIntegerField(null=True, blank=True)
    policy_rule_id = models.PositiveIntegerField(null=True, blank=True)
    outcome = models.CharField(max_length=40, blank=True)
    host = models.CharField(max_length=255, blank=True)
    port = models.PositiveIntegerField(null=True, blank=True)
    protocol = models.CharField(max_length=30, blank=True)
    message = models.CharField(max_length=500)
    detail = models.JSONField(default=dict, blank=True)
    occurred_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-occurred_at", "-id"]
        indexes = [
            models.Index(fields=["sandbox", "-occurred_at"]),
            models.Index(fields=["correlation_id", "occurred_at"]),
            models.Index(fields=["category", "outcome"]),
        ]


class DataPrivacyPolicy(models.Model):
    """Content controls evaluated before an agent request can leave a sandbox.

    This is deliberately metadata-only: policy configuration and evidence never
    contain the original chat text or a credential value.
    """

    sandbox = models.OneToOneField(
        "sandboxes.Sandbox", null=True, blank=True, on_delete=models.CASCADE,
        related_name="data_privacy_policy",
        help_text="Leave empty for the organisation-wide default.",
    )
    name = models.CharField(max_length=100, default="Organisation privacy baseline")
    mode = models.CharField(max_length=20, choices=PRIVACY_MODES, default="strict")
    enabled_detectors = models.JSONField(default=list, blank=True)
    detector_actions = models.JSONField(default=dict, blank=True)
    block_cloud_egress = models.BooleanField(default=True)
    local_review_enabled = models.BooleanField(default=False)
    retention_days = models.PositiveSmallIntegerField(default=30)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["sandbox__name", "name"]

    def __str__(self) -> str:
        return self.name if self.sandbox_id is None else f"{self.sandbox}: {self.name}"


class PrivacyAllowlist(models.Model):
    """Time-bounded exception for a detector or a single non-secret fingerprint."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", on_delete=models.CASCADE, related_name="privacy_allowlists")
    detector = models.CharField(max_length=40)
    value_fingerprint = models.CharField(max_length=64, blank=True)
    destination = models.CharField(max_length=255, blank=True)
    expires_at = models.DateTimeField(null=True, blank=True)
    reason = models.CharField(max_length=300)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-created_at"]


class PrivacyIncident(models.Model):
    """Immutable, redacted evidence that the privacy boundary made a decision."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", on_delete=models.CASCADE, related_name="privacy_incidents")
    gateway = models.ForeignKey("openshell.Gateway", null=True, blank=True, on_delete=models.SET_NULL,
                                related_name="privacy_incidents")
    correlation_id = models.CharField(max_length=80, db_index=True)
    detector = models.CharField(max_length=40)
    action = models.CharField(max_length=20, choices=[("detected", "detected"), ("blocked", "blocked"), ("redacted", "redacted")])
    severity = models.CharField(max_length=10, choices=TELEMETRY_SEVERITIES, default="warning")
    masked_value = models.CharField(max_length=300)
    value_fingerprint = models.CharField(max_length=64, db_index=True)
    destination = models.CharField(max_length=255, blank=True)
    cloud_delivery = models.BooleanField(default=False)
    evidence = models.JSONField(default=dict, blank=True)
    occurred_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-occurred_at", "-id"]
        indexes = [models.Index(fields=["sandbox", "-occurred_at"]), models.Index(fields=["detector", "-occurred_at"])]


class ChatTrace(models.Model):
    """Redacted request/response lineage for later local-only privacy review."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", on_delete=models.CASCADE, related_name="chat_traces")
    gateway = models.ForeignKey("openshell.Gateway", null=True, blank=True, on_delete=models.SET_NULL,
                                related_name="privacy_chat_traces")
    correlation_id = models.CharField(max_length=80, db_index=True)
    direction = models.CharField(max_length=20, choices=PRIVACY_DIRECTIONS)
    destination = models.CharField(max_length=255, blank=True)
    content_fingerprint = models.CharField(max_length=64)
    redacted_preview = models.CharField(max_length=500, blank=True)
    cloud_delivery = models.BooleanField(default=False)
    filter_version = models.CharField(max_length=40, default="v1")
    occurred_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-occurred_at", "-id"]
        indexes = [models.Index(fields=["sandbox", "-occurred_at"]), models.Index(fields=["correlation_id", "occurred_at"])]


class PrivacyReport(models.Model):
    """Saved, shareable aggregate report; never an export of message content."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", null=True, blank=True, on_delete=models.SET_NULL,
                                related_name="privacy_reports")
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    period_start = models.DateTimeField()
    period_end = models.DateTimeField()
    summary = models.JSONField(default=dict)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-created_at"]


class AccessChangeRequest(models.Model):
    """Least-privilege policy draft generated from a blocked connection."""

    sandbox = models.ForeignKey("sandboxes.Sandbox", on_delete=models.CASCADE, related_name="access_requests")
    source_event = models.ForeignKey(TelemetryEvent, null=True, blank=True, on_delete=models.SET_NULL)
    host = models.CharField(max_length=255)
    port = models.PositiveIntegerField(default=443)
    protocol = models.CharField(max_length=30, default="https")
    scope = models.CharField(max_length=30, default="sandbox")
    state = models.CharField(max_length=20, default="draft")
    expires_at = models.DateTimeField(null=True, blank=True)
    reason = models.CharField(max_length=300, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL,
                                   related_name="access_change_requests")
    approved_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL,
                                    related_name="approved_access_change_requests")
    applied_rule = models.ForeignKey(
        "policies.NetworkRule", null=True, blank=True, on_delete=models.SET_NULL,
        related_name="access_change_requests",
    )
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-created_at"]
