"""Nests: OpenShell sandboxes and their templates."""
from __future__ import annotations

import uuid

from django.db import models

SANDBOX_STATES = [
    ("pending", "pending"),
    ("starting", "starting"),
    ("running", "running"),
    ("stopped", "stopped"),
    ("failed", "failed"),
    ("deleted", "deleted"),
]

RUNTIME_TRUTHS = [
    ("unknown", "unknown"),
    ("simulated", "simulated"),
    ("probed", "probed"),
    ("degraded", "degraded"),
]

SANDBOX_ENFORCEMENT_MODES = [
    ("observe", "observe"),
    ("review", "review"),
    ("strict", "strict"),
]

FEATURE_KEYS = [
    ("openshell", "openshell"),
    ("supervisor", "supervisor"),
    ("dns", "dns"),
    ("egress_firewall", "egress_firewall"),
    ("network", "network"),
    ("gateway", "gateway"),
    ("policy", "policy"),
    ("privacy", "privacy"),
    ("runtime", "runtime"),
]

ZERO = 0


class SandboxTemplate(models.Model):
    """A reusable blueprint: agent pack plus resources and a policy profile."""

    name = models.CharField(max_length=100, unique=True)
    slug = models.SlugField(max_length=100, unique=True)
    agent_pack_key = models.CharField(max_length=60)
    description = models.TextField(blank=True)
    cpu = models.DecimalField(max_digits=5, decimal_places=2, default=2)
    memory_mb = models.PositiveIntegerField(default=4096)
    gpu = models.PositiveSmallIntegerField(default=ZERO)
    policy_profile = models.CharField(max_length=60, default="coding-agent")
    is_builtin = models.BooleanField(default=False)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["name"]

    def __str__(self) -> str:
        return self.name


class Sandbox(models.Model):
    """A running nest.

    ``openshell_id`` is the gateway's identifier; ``name`` is the human/URL-safe name used in
    ``https://<name>.apps.<domain>``.
    """

    name = models.SlugField(max_length=63, unique=True)
    openshell_id = models.CharField(max_length=120, blank=True, db_index=True)
    workspace = models.CharField(max_length=120, default="default")
    node = models.ForeignKey(
        "core.Node", null=True, blank=True, on_delete=models.SET_NULL, related_name="sandboxes"
    )
    model_endpoint = models.ForeignKey(
        "core.ModelEndpoint", null=True, blank=True, on_delete=models.SET_NULL, related_name="consumer_sandboxes"
    )
    template = models.ForeignKey(
        SandboxTemplate, null=True, blank=True, on_delete=models.SET_NULL, related_name="sandboxes"
    )
    agent_pack_key = models.CharField(max_length=60, blank=True)
    state = models.CharField(max_length=20, choices=SANDBOX_STATES, default="pending")
    port = models.PositiveIntegerField(
        default=0, help_text="Published port for this nest; 0 means the gateway assigns one."
    )
    spec = models.JSONField(
        default=dict,
        blank=True,
        help_text="Werte der aktiven Module, z. B. Netzwerk-Defaults und Policy-Zuordnung.",
    )
    configuration = models.JSONField(
        default=dict,
        blank=True,
        help_text="Pack configuration selected for this nest. Mounts are not supported.",
    )
    policy = models.ForeignKey(
        "policies.Policy",
        null=True,
        blank=True,
        on_delete=models.SET_NULL,
        related_name="assigned_sandboxes",
        help_text="Policy that must be applied before this nest can be started.",
    )
    overlay_ip = models.GenericIPAddressField(protocol="IPv4", null=True, blank=True)
    image = models.CharField(max_length=300, blank=True)
    last_error = models.CharField(max_length=500, blank=True)
    runtime_truth = models.CharField(max_length=20, choices=RUNTIME_TRUTHS, default="unknown")
    runtime_health = models.CharField(max_length=30, default="unknown")
    enforcement_mode = models.CharField(
        max_length=20, choices=SANDBOX_ENFORCEMENT_MODES, default="strict"
    )
    created_by = models.ForeignKey(
        "auth.User", null=True, blank=True, on_delete=models.SET_NULL, related_name="sandboxes"
    )
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["name"]
        indexes = [models.Index(fields=["state"])]

    def __str__(self) -> str:
        return self.name

    @property
    def url_host(self) -> str:
        host = f"{self.name}.apps.localhost"
        return f"{host}:{self.port}" if self.port else host


class PersistentVolume(models.Model):
    """A named workspace or data volume belonging to one sandbox."""

    sandbox = models.ForeignKey(Sandbox, on_delete=models.CASCADE, related_name="persistent_volumes")
    node = models.ForeignKey("core.Node", null=True, blank=True, on_delete=models.SET_NULL)
    name = models.SlugField(max_length=100)
    kind = models.CharField(max_length=20, default="workspace")
    size_bytes = models.BigIntegerField(default=0)
    state = models.CharField(max_length=30, default="attached")
    metadata = models.JSONField(default=dict, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["sandbox", "name"]
        constraints = [models.UniqueConstraint(fields=["sandbox", "name"], name="uniq_volume_sandbox")]


class VolumeSnapshot(models.Model):
    """Immutable metadata for a portable workspace snapshot."""

    volume = models.ForeignKey(PersistentVolume, on_delete=models.CASCADE, related_name="snapshots")
    source_node = models.ForeignKey("core.Node", null=True, blank=True, on_delete=models.SET_NULL)
    state = models.CharField(max_length=20, default="ready")
    checksum = models.CharField(max_length=128, blank=True)
    size_bytes = models.BigIntegerField(default=0)
    storage_ref = models.CharField(max_length=500, blank=True)
    metadata = models.JSONField(default=dict, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-created_at"]


class SandboxMigration(models.Model):
    """Health-gated snapshot/restore move with an explicit rollback window."""

    sandbox = models.ForeignKey(Sandbox, on_delete=models.CASCADE, related_name="migrations")
    source_node = models.ForeignKey("core.Node", null=True, blank=True, on_delete=models.SET_NULL,
                                    related_name="outgoing_sandbox_migrations")
    target_node = models.ForeignKey("core.Node", on_delete=models.PROTECT,
                                    related_name="incoming_sandbox_migrations")
    state = models.CharField(max_length=30, default="planned")
    progress = models.PositiveSmallIntegerField(default=0)
    reason = models.CharField(max_length=300)
    details = models.JSONField(default=dict, blank=True)
    rollback_until = models.DateTimeField(null=True, blank=True)
    requested_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-created_at"]


class SandboxFeatureControl(models.Model):
    """Per-sandbox feature switch with an explicit temporary review/observe override."""

    sandbox = models.ForeignKey(Sandbox, on_delete=models.CASCADE, related_name="feature_controls")
    feature = models.CharField(max_length=30, choices=FEATURE_KEYS)
    mode = models.CharField(max_length=20, choices=SANDBOX_ENFORCEMENT_MODES, default="strict")
    enabled = models.BooleanField(default=True)
    expires_at = models.DateTimeField(null=True, blank=True)
    reason = models.CharField(max_length=300, blank=True)
    updated_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["feature"]
        constraints = [models.UniqueConstraint(fields=["sandbox", "feature"], name="uniq_feature_control")]

    @property
    def effective_mode(self) -> str:
        from django.utils import timezone

        if self.expires_at and self.expires_at <= timezone.now():
            return "strict"
        return "observe" if not self.enabled else self.mode


class SandboxOperation(models.Model):
    """Durable, audited operation state for sandbox lifecycle and migration work."""

    sandbox = models.ForeignKey(Sandbox, on_delete=models.CASCADE, related_name="operations")
    kind = models.CharField(max_length=40)
    state = models.CharField(max_length=20, default="queued")
    reason = models.CharField(max_length=300, blank=True)
    details = models.JSONField(default=dict, blank=True)
    requested_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-created_at"]


TERMINAL_SESSION_STATES = [
    ("active", "active"),
    ("closed", "closed"),
    ("failed", "failed"),
]


class TerminalSession(models.Model):
    """A persistent operator terminal backed by a named runtime tmux session."""

    sandbox = models.ForeignKey(Sandbox, on_delete=models.CASCADE, related_name="terminal_sessions")
    session_key = models.UUIDField(default=uuid.uuid4, unique=True, editable=False)
    shell_name = models.SlugField(max_length=80, unique=True)
    title = models.CharField(max_length=120, default="Terminal")
    state = models.CharField(max_length=20, choices=TERMINAL_SESSION_STATES, default="active")
    transcript = models.TextField(blank=True)
    last_error = models.CharField(max_length=500, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)
    last_active_at = models.DateTimeField(auto_now=True)
    closed_at = models.DateTimeField(null=True, blank=True)

    class Meta:
        ordering = ["-last_active_at"]
        indexes = [models.Index(fields=["sandbox", "state", "-last_active_at"])]
